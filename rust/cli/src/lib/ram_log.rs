// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! One ROM's serial ports and log, read and written in its RAM.
//!
//! Each serial port's output and input, and One ROM's log in exclusive serial
//! IN mode, is a ring in One ROM's RTT control block. The CLI polls a port's
//! rings with PICOBOOT READ and WRITE:
//!
//! - Over Airfrog, for `console` and `monitor log`. The command holds
//!   Airfrog's claim until it exits, so other clients can't use One ROM
//!   meanwhile.
//! - Over USB, for `monitor log` in exclusive serial IN mode. PICOBOOT is
//!   released between polls so other commands can use the device.
//!
//! Reading a ring consumes it. A USB terminal or debug probe on the same ring
//! consumes it too, so over Airfrog the poller ends the command when another
//! host moves an offset it owns. See `Mode`.

use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use log::debug;
use onerom_fw_parser::ParsedDevice;
use onerom_metadata::{OneromFirmwareFlag, Pointer};
use picoboot::Picoboot;
use tokio::sync::Notify;

use crate::cdc::{READ_TIMEOUT, stream_port};
use crate::device::{Device, Link};
use crate::error::Error;
use crate::usb::{
    AccessError, AccessFailure, IN_USE, check_memory_range, device_error, get_picoboot, usb_in_use,
};

/// The time between polls.
const POLL: Duration = Duration::from_millis(100);

/// The time before the next poll after One ROM was in use elsewhere.
const RETRY: Duration = Duration::from_secs(1);

/// The longest the CLI waits for Airfrog's TARGET to report that One ROM
/// reset, after a poll over Airfrog fails in a way a reset explains. Airfrog
/// checks for a reset every second by default.
#[cfg(feature = "airfrog")]
const TARGET_WAIT: Duration = Duration::from_secs(2);

// SEGGER's RTT control block layout.
const RTT_ID: &[u8] = b"SEGGER RTT\0";
const RTT_MAX_UP_OFFSET: usize = 16;
const RTT_MAX_DOWN_OFFSET: usize = 20;
const RTT_HEADER_LEN: u32 = 24;
const RTT_DESC_LEN: u32 = 24;
const RTT_DESC_BUFFER_OFFSET: usize = 4;
const RTT_DESC_SIZE_OFFSET: usize = 8;
const RTT_DESC_WRITE_OFFSET: u32 = 12;
const RTT_DESC_READ_OFFSET: u32 = 16;

pub fn read_log_from_ram(device: &Device) -> bool {
    device
        .onerom()
        .and_then(ParsedDevice::as_schema)
        .and_then(|onerom| onerom.runtime())
        .is_some_and(|runtime| log_in_up1(runtime.firmware_flags))
}

fn log_in_up1(flags: OneromFirmwareFlag) -> bool {
    flags.log_in_up1 == Some(true)
}

/// Whether `device` is reached over Airfrog, where its serial ports are read
/// in RAM.
pub fn over_airfrog(device: &Device) -> bool {
    match device.link {
        Link::Usb(_) => false,
        #[cfg(feature = "airfrog")]
        Link::Airfrog(_) => true,
    }
}

/// A port the CLI reads in One ROM's RAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Port {
    /// Serial port 1 or 2. Serial port 1's input is written. Serial port 2's
    /// input is in USB DPRAM, which PICOBOOT can't write.
    Serial(u8),
    /// One ROM's log. `in_up1` where it is in `up[1]` in exclusive serial IN
    /// mode, otherwise serial port 1's output.
    Log { in_up1: bool },
}

impl Port {
    /// The up ring of the port's output.
    fn output(self) -> u32 {
        match self {
            Self::Serial(2) => 2,
            Self::Log { in_up1: true } => 1,
            Self::Serial(_) | Self::Log { in_up1: false } => 0,
        }
    }

    /// Whether the port's input, down[0], is written.
    fn input(self) -> bool {
        self == Self::Serial(1)
    }

    /// The port's name in errors.
    fn name(self) -> String {
        match self {
            Self::Serial(port) => format!("serial port {port}"),
            Self::Log { .. } => "log".to_string(),
        }
    }
}

/// How a poller reaches One ROM.
///
/// Polls behave the same over both, except that over Airfrog a poll that
/// moved bytes is followed at once by another. Over USB each poll opens the
/// device exclusively, so polls back to back would lock out other commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Over Airfrog, holding the claim.
    #[cfg(feature = "airfrog")]
    Airfrog,
    /// Over USB, opening the device for each poll.
    Usb,
}

impl Mode {
    /// The time after a poll that moved `moved` bytes.
    fn delay(self, moved: bool) -> Duration {
        if moved && self != Self::Usb {
            Duration::ZERO
        } else {
            POLL
        }
    }
}

/// The line displayed once while another Airfrog client or an extension holds
/// the claim. `extension` is BUSY's extension name, empty for a client.
pub fn busy_line(extension: &str) -> String {
    if extension.is_empty() {
        "One ROM in use. Waiting.".to_string()
    } else {
        format!("One ROM in use by Airfrog extension \"{extension}\". Waiting.")
    }
}

/// Why a poll didn't complete.
#[derive(Debug)]
pub(crate) enum Failure {
    /// A command failed with INVALID_STATE because One ROM was running a
    /// command from its other PICOBOOT interface, USB or I2C.
    InUse,
    /// Another Airfrog client or an extension holds the claim. Contains BUSY's
    /// extension name, empty for a client.
    #[cfg(feature = "airfrog")]
    Busy(String),
    /// One ROM disconnected or reset.
    Gone,
    /// A transfer failed, as one does while One ROM resets. The next poll
    /// shows whether it did. Contains the error the command ends with if
    /// that poll fails too.
    #[cfg(feature = "airfrog")]
    Lost(Error),
    /// Anything else. The command ends with it.
    Error(Error),
}

/// One ROM's memory as the poller reads and writes it.
pub(crate) trait Memory {
    /// Prepares for a poll. `false` skips it.
    async fn begin(&mut self) -> Result<bool, Failure>;
    async fn read(&mut self, address: u32, length: u32) -> Result<Vec<u8>, Failure>;
    async fn write(&mut self, address: u32, data: &[u8]) -> Result<(), Failure>;
    /// Ends a poll that [`Self::begin()`] started.
    fn end(&mut self);
    /// The error for `failure` while opening the port.
    fn error(&self, failure: Failure) -> Error;
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

/// A ring's descriptor, with offsets at or past its size read as 0, as the
/// firmware reads them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ring {
    buffer: u32,
    size: u32,
    write: u32,
    read: u32,
}

impl Ring {
    fn parse(desc: &[u8]) -> Self {
        let buffer = u32_at(desc, RTT_DESC_BUFFER_OFFSET);
        let size = u32_at(desc, RTT_DESC_SIZE_OFFSET);
        let clamp = |offset| if offset >= size { 0 } else { offset };
        Self {
            buffer,
            size,
            write: clamp(u32_at(desc, RTT_DESC_WRITE_OFFSET as usize)),
            read: clamp(u32_at(desc, RTT_DESC_READ_OFFSET as usize)),
        }
    }

    fn present(&self) -> bool {
        self.buffer != 0 && self.size >= 2
    }

    fn pending(&self) -> u32 {
        if self.write >= self.read {
            self.write - self.read
        } else {
            self.size - self.read + self.write
        }
    }

    /// Bytes that can be written. One is always left free so a full ring
    /// differs from an empty one.
    fn free(&self) -> u32 {
        self.size.saturating_sub(1 + self.pending())
    }

    /// `length` bytes from `offset`, split where they wrap.
    fn spans(&self, offset: u32, length: u32) -> Vec<(u32, u32)> {
        let first = length.min(self.size - offset);
        [(offset, first), (0, length - first)]
            .into_iter()
            .filter(|&(_, len)| len > 0)
            .collect()
    }

    fn advance(&self, offset: u32, length: u32) -> u32 {
        (offset + length) % self.size
    }
}

/// A port's rings in One ROM's RAM, and the offsets the CLI last saw.
#[derive(Debug)]
pub(crate) struct Rings {
    port: Port,
    mode: Mode,
    /// The address of up[0]'s descriptor.
    descs: u32,
    /// The number of up rings in the control block. down[0]'s descriptor
    /// follows the last.
    max_up: u32,
    /// The read_offset the CLI last wrote on the output ring, or the first it
    /// read.
    read_offset: u32,
    /// The write_offset the CLI last wrote on the input ring, or the first it
    /// read.
    write_offset: u32,
    /// The input ring's free bytes at the last poll.
    free: u32,
}

/// What a poll moved.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Moved {
    /// Input bytes written.
    sent: usize,
}

impl Rings {
    /// Opens `port`'s rings in the control block at `cb`. `device` is
    /// displayed where One ROM has no serial port 2.
    pub(crate) async fn open<M: Memory>(
        memory: &mut M,
        mode: Mode,
        cb: u32,
        port: Port,
        device: &str,
    ) -> Result<Self, Error> {
        let not_found = |detail: String| {
            debug!("{detail}");
            Error::PortNotInMemory(port.name())
        };
        let header = Self::read(memory, cb, RTT_HEADER_LEN).await?;
        let max_up = u32_at(&header, RTT_MAX_UP_OFFSET);
        let max_down = u32_at(&header, RTT_MAX_DOWN_OFFSET);
        if !header.starts_with(RTT_ID) || max_up <= port.output() || max_up > 16 || max_down < 1 {
            return Err(not_found(format!(
                "RAM at {cb:#010x} doesn't contain the control block"
            )));
        }

        let mut rings = Self {
            port,
            mode,
            descs: cb + RTT_HEADER_LEN,
            max_up,
            read_offset: 0,
            write_offset: 0,
            free: 0,
        };
        let descs = Self::read(memory, rings.descs, rings.descs_len()).await?;
        let output = rings.output(&descs);
        let input = rings.input(&descs);
        let missing = [Some(output), port.input().then_some(input)]
            .into_iter()
            .flatten()
            .find(|ring| !ring.present());
        if let Some(ring) = missing {
            return Err(match port {
                Port::Serial(2) => Error::SerialPort2NotFound(device.to_string()),
                Port::Serial(_) | Port::Log { .. } => not_found(format!(
                    "The ring has a buffer of {} bytes at {:#010x}",
                    ring.size, ring.buffer
                )),
            });
        }
        rings.read_offset = output.read;
        rings.write_offset = input.write;
        rings.free = input.free();
        Ok(rings)
    }

    /// Reads while opening. INVALID_STATE is retried after [`RETRY`], as a
    /// poll does.
    async fn read<M: Memory>(memory: &mut M, address: u32, length: u32) -> Result<Vec<u8>, Error> {
        loop {
            match memory.read(address, length).await {
                Ok(data) => return Ok(data),
                Err(Failure::InUse) => {
                    debug!("One ROM is in use over another connection, reading again in {RETRY:?}");
                    tokio::time::sleep(RETRY).await;
                }
                Err(failure) => return Err(memory.error(failure)),
            }
        }
    }

    fn descs_len(&self) -> u32 {
        (self.max_up + 1) * RTT_DESC_LEN
    }

    fn desc_addr(&self, index: u32) -> u32 {
        self.descs + index * RTT_DESC_LEN
    }

    fn desc(descs: &[u8], index: u32) -> Ring {
        let at = (index * RTT_DESC_LEN) as usize;
        Ring::parse(&descs[at..at + RTT_DESC_LEN as usize])
    }

    fn output(&self, descs: &[u8]) -> Ring {
        Self::desc(descs, self.port.output())
    }

    fn input(&self, descs: &[u8]) -> Ring {
        Self::desc(descs, self.max_up)
    }

    fn in_use(&self) -> Failure {
        Failure::Error(Error::PortInUse(self.port.name()))
    }

    /// Moves the output ring's bytes to `output` and up to the input ring's
    /// free bytes from `input`.
    ///
    /// Bytes are added to `output` only once the read_offset that releases
    /// them is written, so a poll that fails part way is read again in full.
    async fn poll<M: Memory>(
        &mut self,
        memory: &mut M,
        input: &[u8],
        output: &mut Vec<u8>,
    ) -> Result<Moved, Failure> {
        let descs = memory.read(self.descs, self.descs_len()).await?;
        let out = self.output(&descs);
        let into = self.port.input().then(|| self.input(&descs));
        // One ROM initialises the control block again when it resets. A poll
        // can run then, before the CLI sees the reset.
        if !out.present() {
            return Err(Failure::Gone);
        }
        let moved = out.read != self.read_offset
            || into.is_some_and(|ring| ring.write != self.write_offset);
        if moved {
            let reset = out.read == 0 && into.is_none_or(|ring| ring.write == 0 && ring.read == 0);
            return Err(if reset { Failure::Gone } else { self.in_use() });
        }

        let mut bytes = Vec::with_capacity(out.pending() as usize);
        for (offset, length) in out.spans(out.read, out.pending()) {
            bytes.extend(memory.read(out.buffer + offset, length).await?);
        }
        if !bytes.is_empty() {
            let at = self.desc_addr(self.port.output()) + RTT_DESC_READ_OFFSET;
            memory.write(at, &out.write.to_le_bytes()).await?;
            self.read_offset = out.write;
            output.extend(bytes);
        }

        let Some(ring) = into else {
            return Ok(Moved::default());
        };
        self.free = ring.free();
        let length = self.free.min(input.len() as u32);
        if length == 0 {
            return Ok(Moved::default());
        }
        let mut from = 0;
        for (offset, span) in ring.spans(ring.write, length) {
            let data = &input[from..from + span as usize];
            memory.write(ring.buffer + offset, data).await?;
            from += span as usize;
        }
        let write = ring.advance(ring.write, length);
        let at = self.desc_addr(self.max_up) + RTT_DESC_WRITE_OFFSET;
        memory.write(at, &write.to_le_bytes()).await?;
        self.write_offset = write;
        self.free -= length;
        Ok(Moved {
            sent: length as usize,
        })
    }
}

/// Typed input waiting for room in the input ring.
pub(crate) struct Input {
    state: Mutex<InputState>,
    changed: Condvar,
    typed: Notify,
}

struct InputState {
    queue: Vec<u8>,
    /// The input ring's free bytes at the last poll.
    room: usize,
    /// The poller has stopped.
    closed: bool,
}

impl Input {
    fn new(room: u32) -> Self {
        Self {
            state: Mutex::new(InputState {
                queue: Vec::new(),
                room: room as usize,
                closed: false,
            }),
            changed: Condvar::new(),
            typed: Notify::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, InputState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn queued(&self) -> Vec<u8> {
        self.state().queue.clone()
    }

    /// Records a poll that wrote `sent` bytes and left `free` bytes.
    fn sent(&self, sent: usize, free: u32) {
        let mut state = self.state();
        state.queue.drain(..sent);
        state.room = free as usize;
        self.changed.notify_all();
    }

    fn close(&self) {
        self.state().closed = true;
        self.changed.notify_all();
    }

    /// Queues as many of `bytes` as the ring has room for. Waits up to
    /// [`READ_TIMEOUT`] for room, then fails with [`ErrorKind::TimedOut`], as
    /// a write to a full serial port does.
    fn take(&self, bytes: &[u8]) -> io::Result<usize> {
        let deadline = Instant::now() + READ_TIMEOUT;
        let mut state = self.state();
        loop {
            let left = state.room.saturating_sub(state.queue.len());
            if left > 0 && !state.closed {
                let length = left.min(bytes.len());
                state.queue.extend_from_slice(&bytes[..length]);
                self.typed.notify_one();
                return Ok(length);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ErrorKind::TimedOut.into());
            }
            state = self
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

/// The output of a port read in RAM. A read waits up to `READ_TIMEOUT`,
/// then fails with [`ErrorKind::TimedOut`], as a serial port's does. It
/// returns 0 once the poller has stopped.
pub struct RingReader {
    output: mpsc::Receiver<Vec<u8>>,
    pending: Vec<u8>,
}

impl Read for RingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pending.is_empty() {
            match self.output.recv_timeout(READ_TIMEOUT) {
                Ok(bytes) => self.pending = bytes,
                Err(mpsc::RecvTimeoutError::Timeout) => return Err(ErrorKind::TimedOut.into()),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
        let length = buf.len().min(self.pending.len());
        buf[..length].copy_from_slice(&self.pending[..length]);
        self.pending.drain(..length);
        Ok(length)
    }
}

/// The input of a port written in RAM. A port whose input isn't written
/// discards it.
pub struct RingWriter {
    input: Option<Arc<Input>>,
}

impl Write for RingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match &self.input {
            Some(input) => input.take(buf),
            None => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Polls a port's rings until stopped.
pub(crate) struct Poller<M> {
    memory: M,
    rings: Rings,
    output: mpsc::Sender<Vec<u8>>,
    input: Option<Arc<Input>>,
}

impl<M: Memory> Poller<M> {
    pub(crate) fn new(memory: M, rings: Rings) -> (Self, RingReader, RingWriter) {
        let (output, received) = mpsc::channel();
        let input = rings.port.input().then(|| Arc::new(Input::new(rings.free)));
        let reader = RingReader {
            output: received,
            pending: Vec::new(),
        };
        let writer = RingWriter {
            input: input.clone(),
        };
        let poller = Self {
            memory,
            rings,
            output,
            input,
        };
        (poller, reader, writer)
    }

    /// Polls until `stop` is set, the reader is dropped or Airfrog no longer
    /// reaches One ROM, which return `Ok`. `busy` is called with BUSY's
    /// extension name once each time another Airfrog client or an extension
    /// holds the claim.
    pub(crate) async fn run(
        mut self,
        stop: &AtomicBool,
        busy: &mut dyn FnMut(&str),
    ) -> Result<(), Error> {
        let result = self.polls(stop, busy).await;
        if let Some(input) = &self.input {
            input.close();
        }
        result
    }

    async fn polls(
        &mut self,
        stop: &AtomicBool,
        #[cfg_attr(not(feature = "airfrog"), allow(unused_variables))] busy: &mut dyn FnMut(&str),
    ) -> Result<(), Error> {
        #[cfg(feature = "airfrog")]
        let mut busy_shown = false;
        #[cfg(feature = "airfrog")]
        let mut lost = false;
        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let typed = self.input.as_ref().map(|i| i.queued()).unwrap_or_default();
            let mut output = Vec::new();
            let result = match self.memory.begin().await {
                Ok(true) => {
                    let moved = self.rings.poll(&mut self.memory, &typed, &mut output).await;
                    self.memory.end();
                    moved.map(Some)
                }
                Ok(false) => Ok(None),
                Err(failure) => Err(failure),
            };
            let output_moved = !output.is_empty();
            if output_moved && self.output.send(output).is_err() {
                return Ok(());
            }

            let mode = self.rings.mode;
            #[cfg(feature = "airfrog")]
            let was_lost = std::mem::take(&mut lost);
            let delay = match result {
                // A poll that fails after Ctrl-C isn't reported.
                Err(Failure::Error(_)) if stop.load(Ordering::Relaxed) => return Ok(()),
                #[cfg(feature = "airfrog")]
                Err(Failure::Lost(_)) if stop.load(Ordering::Relaxed) => return Ok(()),
                Ok(moved) => {
                    #[cfg(feature = "airfrog")]
                    {
                        busy_shown = false;
                    }
                    let sent = moved.map_or(0, |m| m.sent);
                    if let Some(input) = &self.input {
                        input.sent(sent, self.rings.free);
                    }
                    mode.delay(output_moved || sent > 0)
                }
                Err(Failure::InUse) => {
                    debug!("One ROM is in use over another connection, polling again in {RETRY:?}");
                    RETRY
                }
                #[cfg(feature = "airfrog")]
                Err(Failure::Busy(extension)) => {
                    if !busy_shown {
                        busy(&extension);
                        busy_shown = true;
                    }
                    RETRY
                }
                Err(Failure::Gone) => return Ok(()),
                // After a reset the next poll finds the control block
                // initialised again.
                #[cfg(feature = "airfrog")]
                Err(Failure::Lost(e)) if was_lost => return Err(e),
                #[cfg(feature = "airfrog")]
                Err(Failure::Lost(e)) => {
                    debug!("{e}, polling again");
                    lost = true;
                    Duration::ZERO
                }
                Err(Failure::Error(e)) => return Err(e),
            };
            let typed = (delay == POLL).then_some(self.input.as_deref()).flatten();
            wait(delay, stop, typed).await;
        }
    }
}

/// Waits `delay`, or until `stop` is set or input is typed.
async fn wait(delay: Duration, stop: &AtomicBool, input: Option<&Input>) {
    const STOP_CHECK: Duration = Duration::from_millis(50);
    let deadline = tokio::time::Instant::now() + delay;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() || stop.load(Ordering::Relaxed) {
            return;
        }
        let sleep = tokio::time::sleep(remaining.min(STOP_CHECK));
        match input {
            Some(input) => tokio::select! {
                () = sleep => {}
                () = input.typed.notified() => return,
            },
            None => sleep.await,
        }
    }
}

/// One ROM's memory through PICOBOOT.
pub(crate) enum DeviceMemory<'a> {
    /// Over USB, connected for each poll.
    Usb {
        device: &'a Device,
        picoboot: Picoboot,
    },
    /// Over Airfrog, connected, so claimed, until dropped.
    #[cfg(feature = "airfrog")]
    Airfrog {
        device: &'a Device,
        airfrog: airfrog_client::Airfrog,
        picoboot: Picoboot,
    },
}

impl<'a> DeviceMemory<'a> {
    fn device(&self) -> &'a Device {
        match self {
            Self::Usb { device, .. } => device,
            #[cfg(feature = "airfrog")]
            Self::Airfrog { device, .. } => device,
        }
    }

    fn picoboot(&mut self) -> &mut Picoboot {
        match self {
            Self::Usb { picoboot, .. } => picoboot,
            #[cfg(feature = "airfrog")]
            Self::Airfrog { picoboot, .. } => picoboot,
        }
    }

    async fn failure(&self, e: picoboot::Error) -> Failure {
        match self {
            Self::Usb { device, picoboot } => {
                if usb_in_use(&e, picoboot.last_status()) {
                    Failure::InUse
                } else if let Link::Usb(info) = &device.link
                    && !still_present(info).await
                {
                    Failure::Gone
                } else {
                    Failure::Error(device_error(device, e))
                }
            }
            #[cfg(feature = "airfrog")]
            Self::Airfrog {
                device, airfrog, ..
            } => airfrog_failure(device, airfrog, e).await,
        }
    }
}

impl Memory for DeviceMemory<'_> {
    async fn begin(&mut self) -> Result<bool, Failure> {
        let device = self.device();
        let connected = self.picoboot().connect().await.map(|_| ());
        let Err(e) = connected else {
            return Ok(true);
        };
        if let Link::Usb(info) = &device.link
            && AccessError::classify(&e) == AccessFailure::NotOpened
            && still_present(info).await
        {
            debug!("Another program has the device: {e}");
            return Ok(false);
        }
        Err(self.failure(e).await)
    }

    async fn read(&mut self, address: u32, length: u32) -> Result<Vec<u8>, Failure> {
        check_memory_range(self.device(), address, length, false, false).map_err(Failure::Error)?;
        let result = match self {
            // As other USB reads, with the interface reset first.
            Self::Usb { picoboot, .. } => picoboot.read(address, length).await,
            #[cfg(feature = "airfrog")]
            Self::Airfrog { picoboot, .. } => connection(picoboot).read(address, length).await,
        };
        match result {
            Ok(data) if data.len() == length as usize => Ok(data),
            Ok(data) => Err(Failure::Error(link_error(
                self.device(),
                format!("read {} of {length} bytes at {address:#010x}", data.len()),
            ))),
            Err(e) => Err(self.failure(e).await),
        }
    }

    async fn write(&mut self, address: u32, data: &[u8]) -> Result<(), Failure> {
        let length = data.len() as u32;
        check_memory_range(self.device(), address, length, true, false).map_err(Failure::Error)?;
        let result = match self {
            Self::Usb { picoboot, .. } => picoboot.write(address, data).await,
            #[cfg(feature = "airfrog")]
            Self::Airfrog { picoboot, .. } => connection(picoboot).write(address, data).await,
        };
        match result {
            Ok(()) => Ok(()),
            Err(e) => Err(self.failure(e).await),
        }
    }

    fn end(&mut self) {
        match self {
            Self::Usb { picoboot, .. } => picoboot.disconnect(),
            #[cfg(feature = "airfrog")]
            Self::Airfrog { .. } => {}
        }
    }

    fn error(&self, failure: Failure) -> Error {
        let reason = match failure {
            Failure::Error(e) => return e,
            #[cfg(feature = "airfrog")]
            Failure::Lost(e) => return e,
            Failure::InUse => IN_USE.to_string(),
            #[cfg(feature = "airfrog")]
            Failure::Busy(extension) => airfrog_client::AirfrogError::Busy(extension).to_string(),
            Failure::Gone => "One ROM disconnected".to_string(),
        };
        link_error(self.device(), reason)
    }
}

/// The error for `reason`, a failure accessing `device`.
fn link_error(device: &Device, reason: String) -> Error {
    match &device.link {
        Link::Usb(_) => Error::Usb(reason),
        #[cfg(feature = "airfrog")]
        Link::Airfrog(airfrog) => Error::Airfrog {
            host: airfrog.host().to_string(),
            reason,
        },
    }
}

/// Whether `target` no longer reaches One ROM's firmware.
#[cfg(feature = "airfrog")]
fn gone(target: &airfrog_client::TargetInfo) -> bool {
    use airfrog_client::{Operation, Service};
    !target.supports(Service::PICOBOOT_ORICP, Operation::PICOBOOT_ORICP_COMMAND)
}

/// The open connection over Airfrog. Commands are sent on it directly, one
/// TARGET_CMD each. [`Picoboot::read()`] and [`Picoboot::write()`] also reset
/// the interface first, which over USB recovers a stalled endpoint. Over
/// Airfrog that isn't needed and costs a round trip.
#[cfg(feature = "airfrog")]
fn connection(picoboot: &mut Picoboot) -> &mut picoboot::Connection {
    picoboot
        .connection()
        .expect("Airfrog's PICOBOOT is connected while the port is open")
}

#[cfg(feature = "airfrog")]
#[allow(clippy::wildcard_enum_match_arm)]
async fn airfrog_failure(
    device: &Device,
    airfrog: &airfrog_client::Airfrog,
    e: picoboot::Error,
) -> Failure {
    use airfrog_client::AirfrogError;
    use picoboot_airfrog::AirfrogTargetError;

    use crate::usb::in_use;

    if let picoboot::Error::PicobootCmdFailure(_, status) = &e
        && in_use(Some(status))
    {
        return Failure::InUse;
    }
    if let picoboot::Error::Transport(t) = &e
        && t.kind() == picoboot::TransportErrorKind::Access
    {
        let extension = std::error::Error::source(t)
            .and_then(|source| source.downcast_ref::<AirfrogTargetError>())
            .and_then(|source| match source {
                AirfrogTargetError::Airfrog(AirfrogError::Busy(extension)) => {
                    Some(extension.clone())
                }
                _ => None,
            });
        return Failure::Busy(extension.unwrap_or_else(|| t.to_string()));
    }
    // A command that fails because One ROM reset can arrive before the TARGET
    // that reports the reset.
    let transport = match &e {
        picoboot::Error::Transport(t) => Some(t),
        _ => None,
    };
    let reset = transport
        .and_then(|t| std::error::Error::source(t))
        .and_then(|source| source.downcast_ref::<AirfrogTargetError>())
        .is_some_and(|source| {
            matches!(
                source,
                AirfrogTargetError::Airfrog(
                    AirfrogError::TransferFailed | AirfrogError::NotOffered
                )
            )
        });
    let wait = if reset { TARGET_WAIT } else { Duration::ZERO };
    match airfrog.wait_for_target(wait, gone).await {
        Ok(Some(_)) => Failure::Gone,
        Ok(None) if reset => Failure::Lost(device_error(device, e)),
        Ok(None) | Err(_) => Failure::Error(device_error(device, e)),
    }
}

async fn still_present(info: &nusb::DeviceInfo) -> bool {
    let id = info.id();
    match nusb::list_devices().await {
        Ok(mut devices) => devices.any(|info| info.id() == id),
        Err(e) => {
            debug!("Failed to list USB devices: {e}");
            false
        }
    }
}

/// A port opened in One ROM's RAM.
pub struct RingPort<'a> {
    pub reader: RingReader,
    pub writer: RingWriter,
    pub poller: RingPoller<'a>,
}

/// Polls an open port. See [`RingPoller::run()`].
pub struct RingPoller<'a>(Poller<DeviceMemory<'a>>);

impl RingPoller<'_> {
    /// Polls until `stop` is set, the reader is dropped or One ROM
    /// disconnects from Airfrog. `busy` is called with BUSY's extension name
    /// once each time another Airfrog client or an extension holds the claim.
    pub async fn run(self, stop: &AtomicBool, mut busy: impl FnMut(&str)) -> Result<(), Error> {
        self.0.run(stop, &mut busy).await
    }
}

/// Opens `port` on `device`. Over Airfrog this claims One ROM until the poller
/// is dropped.
pub async fn open(device: &Device, port: Port) -> Result<RingPort<'_>, Error> {
    let rtt = device
        .onerom()
        .and_then(|onerom| onerom.as_schema())
        .and_then(|onerom| onerom.info())
        .map(|info| info.rtt);
    let Some(Pointer::Addr32(cb)) = rtt else {
        debug!("The firmware doesn't provide the control block's address");
        return Err(Error::PortNeedsNewerFirmware(port.name()));
    };
    open_at(device, cb, port).await
}

/// Opens `port` on `device` with the control block at `cb`.
pub(crate) async fn open_at(device: &Device, cb: u32, port: Port) -> Result<RingPort<'_>, Error> {
    let picoboot = get_picoboot(device, false).await?;
    let (mut memory, mode) = match &device.link {
        Link::Usb(_) => (DeviceMemory::Usb { device, picoboot }, Mode::Usb),
        #[cfg(feature = "airfrog")]
        Link::Airfrog(airfrog) => (
            DeviceMemory::Airfrog {
                device,
                airfrog: airfrog.clone(),
                picoboot,
            },
            Mode::Airfrog,
        ),
    };
    let rings = Rings::open(&mut memory, mode, cb, port, &device.to_string()).await?;
    memory.end();
    let (poller, reader, writer) = Poller::new(memory, rings);
    Ok(RingPort {
        reader,
        writer,
        poller: RingPoller(poller),
    })
}

/// Copies `port`'s output to stdout and `capture` until `stop` is set or One
/// ROM disconnects. Returns the number of bytes copied. `stop` is set only by
/// the caller, so it shows which ended the copy.
pub async fn stream(
    device: &Device,
    port: Port,
    capture: Option<&Path>,
    stop: &Arc<AtomicBool>,
) -> Result<u64, Error> {
    copy(open(device, port).await?, capture, stop).await
}

/// [`stream`] on an open port.
async fn copy(
    port: RingPort<'_>,
    capture: Option<&Path>,
    stop: &Arc<AtomicBool>,
) -> Result<u64, Error> {
    let RingPort { reader, poller, .. } = port;
    let capture = capture.map(Path::to_path_buf);
    let reading = stop.clone();
    let ended = AtomicBool::new(false);
    let streamed = async {
        let copied = tokio::task::spawn_blocking(move || {
            stream_port(
                Box::new(reader),
                capture.as_deref(),
                Duration::MAX,
                &reading,
            )
        })
        .await;
        ended.store(true, Ordering::Relaxed);
        copied.map_err(|e| Error::Other(format!("Failed to read the log: {e}")))?
    };
    let busy = |extension: &str| eprintln!("{}", busy_line(extension));
    let (polled, copied) = tokio::join!(poller.run(&ended, busy), streamed);
    polled?;
    copied
}

#[cfg(test)]
mod tests;
