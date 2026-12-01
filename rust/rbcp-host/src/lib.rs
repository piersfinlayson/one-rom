// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! `onerom-rbcp-host` — the host side of the [ROM Bus Control
//! Protocol](https://github.com/piersfinlayson/rom-bus-control-protocol), for
//! talking to a One ROM running the host-control plugin.
//!
//! The host's only operation is a ROM read, provided by the caller through
//! [`Bus`]. Commands are sent as the addresses the host reads, and responses
//! are read back as ROM data from the back-channel region.
//!
//! [`Session::enter`] opens a command-response session. Each other method on
//! [`Session`] sends the RBCP command with the same name, apart from
//! [`Session::frame`] and [`Session::send_frame`], which send a frame the
//! caller builds. [`command_mode`] sends frames in command mode.
//!
//! ```ignore
//! let mut session = Session::enter(&mut bus, config)?;
//! let version = session.get_device_version()?;
//! let boot = session.get_boot_slot_info()?;
//! session.restore_and_exit()?;
//! ```
//!
//! # Addresses
//!
//! Every address passed to [`Bus::read`] is a byte offset within the ROM
//! image. A host serving a word-organised ROM as words reads byte N from word
//! N/2, taking D0–D7 for an even N and D8–D15 for an odd one.
//!
//! Command bytes are sent on the address lines the device observes. Where
//! the device doesn't observe the ROM's lowest address lines, consecutive
//! command bytes are further apart. [`Config::unobserved`] is that number of
//! lines, as the specification's "Address Line Presentation" describes.

#![no_std]

/// The response header is 8 bytes. The response data section follows it.
pub const HDR_SIZE: u32 = 8;

/// One ROM's knock. RBCP leaves the knock to the device, and the host uses the
/// same one.
pub const KNOCK: [u8; 6] = *b"!RBCP!";

/// The specification's recommended complete value. Pending is its inverse.
pub const DEFAULT_COMPLETE: u8 = 0xBB;

/// The specification's recommended status-OK value. Failed is its inverse.
pub const DEFAULT_STATUS_OK: u8 = 0xCC;

/// The oldest protocol version this host works with. GET_BOOT_SLOT_INFO and
/// EXIT_CMD_RESP_RESTORE arrived in 0.1.2.
const MIN_PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion {
    major: 0,
    minor: 1,
    patch: 2,
};

const TOKEN_LSB: u32 = 2;
const PROGRESS: u32 = 4;
const RESPONSE: u32 = 5;

/// Length of the GET_DEVICE_TYPE and GET_DEVICE_VERSION responses.
const ASCII_FIELD_LEN: usize = 24;

/// Bytes at the start of the back-channel a session writes: the header and
/// the longest response the crate reads.
const WRITTEN_LEN: usize = HDR_SIZE as usize + ASCII_FIELD_LEN;

/// The longest response data section the crate reads.
const DATA_LEN: usize = WRITTEN_LEN - HDR_SIZE as usize;

/// Length of a device info response's header.
const VALUE_HDR_LEN: usize = 4;

/// Value of a GET_BOOT_SLOT_INFO field where the device loaded no slot or
/// doesn't know which, and of GET_RAM_SLOT_INFO_ALL's active slot where no
/// slot is active.
const NO_SLOT: u8 = 0xFF;

/// A ROM bus the host reads.
pub trait Bus {
    /// Performs one complete ROM read at `addr` and returns the byte served.
    ///
    /// Every chip select is active during the read and inactive afterwards,
    /// or the device doesn't record it.
    fn read(&mut self, addr: u32) -> u8;
}

/// Where the session puts its command page and back-channel, and how long the
/// host waits for the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Value of the address bits above A7 on every command byte in
    /// command-response mode.
    pub command_page: u16,
    /// Start of the back-channel region, as a byte offset within the image.
    /// It must be 4-byte aligned and off the command page.
    pub bch_start: u32,
    /// Size of the back-channel region in bytes, header included.
    pub bch_size: u16,
    /// Low address lines the device doesn't observe.
    pub unobserved: u8,
    /// How many times the host polls the device before it fails. A poll is
    /// one read, or up to 32 while the back-channel is checked after a
    /// restore. The reset sequence's pauses are this many reads.
    pub poll_limit: u32,
}

/// An RBCP protocol version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolVersion {
    pub major: u8,
    pub minor: u8,
    pub patch: u8,
}

impl ProtocolVersion {
    /// Whether a host written against `self` works with a device at `device`,
    /// by the specification's "Versioning and Compatibility" rules.
    fn accepts(self, device: ProtocolVersion) -> bool {
        if device.major != self.major {
            return false;
        }
        if self.major == 0 {
            device.minor == self.minor && device.patch >= self.patch
        } else {
            (device.minor, device.patch) >= (self.minor, self.patch)
        }
    }
}

impl core::fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Why a command didn't succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The token didn't change. The device didn't receive the command or
    /// discarded it.
    NotReceived,
    /// The token changed but progress never reached complete.
    NeverCompleted,
    /// The device completed the command and reported failure.
    Failed,
    /// The device's protocol version isn't one this host works with.
    Version(ProtocolVersion),
    /// The back-channel didn't return to the bytes it held before the session.
    NotRestored,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NotReceived => f.write_str("command not received"),
            Self::NeverCompleted => f.write_str("command received but never completed"),
            Self::Failed => f.write_str("device reported failure"),
            Self::Version(v) => write!(
                f,
                "device implements RBCP {v}, which this host doesn't support (minimum {MIN_PROTOCOL_VERSION})"
            ),
            Self::NotRestored => f.write_str("image not restored"),
        }
    }
}

/// A null-terminated ASCII response field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AsciiField([u8; ASCII_FIELD_LEN]);

impl AsciiField {
    /// The bytes before the first null.
    pub fn as_bytes(&self) -> &[u8] {
        let len = self.0.iter().position(|&b| b == 0).unwrap_or(self.0.len());
        &self.0[..len]
    }
}

/// The GET_BOOT_SLOT_INFO response. A field is `None` where the device loaded
/// no slot at boot or doesn't know which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootSlot {
    pub flash_slot: Option<u8>,
    pub ram_slot: Option<u8>,
}

/// A command-response session.
///
/// A session dropped without [`Session::restore_and_exit`], as on a failure,
/// restores the back-channel the same way.
pub struct Session<'b, B: Bus> {
    bus: &'b mut B,
    config: Config,
    complete: u8,
    status_ok: u8,
    protocol_version: ProtocolVersion,
    /// The start of the back-channel as it was before the session.
    original: [u8; WRITTEN_LEN],
    /// Set once the session has ended, so dropping it sends nothing.
    ended: bool,
    /// Set once a command wasn't received or never completed. The device may
    /// have read the host's bytes as different commands from those sent.
    lost: bool,
}

impl<'b, B: Bus> Session<'b, B> {
    /// Resets the device's RBCP state, enters command-response mode and reads
    /// the device's protocol version.
    ///
    /// Where the version check fails, the device leaves command-response mode
    /// and the back-channel isn't restored.
    pub fn enter(bus: &'b mut B, config: Config) -> Result<Self, Error> {
        let mut session = Session {
            bus,
            config,
            complete: DEFAULT_COMPLETE,
            status_ok: DEFAULT_STATUS_OK,
            protocol_version: MIN_PROTOCOL_VERSION,
            original: [0; WRITTEN_LEN],
            ended: false,
            lost: false,
        };
        session.reset();

        for i in 0..session.original_len() {
            session.original[i] = session.bus.read(config.bch_start + i as u32);
        }
        session.open()?;

        session.issue(false, group::READ, read::GET_PROTOCOL_VERSION, &[])?;
        let mut v = [0u8; 3];
        session.read_data(0, &mut v);
        session.protocol_version = ProtocolVersion {
            major: v[0],
            minor: v[1],
            patch: v[2],
        };
        if !MIN_PROTOCOL_VERSION.accepts(session.protocol_version) {
            // The restore uses commands the device may not have, so the device
            // is only taken out of command-response mode.
            session.ended = true;
            session.reset();
            return Err(Error::Version(session.protocol_version));
        }
        Ok(session)
    }

    /// The protocol version the device reported when the session was entered.
    pub fn protocol_version(&self) -> ProtocolVersion {
        self.protocol_version
    }

    pub fn get_device_type(&mut self) -> Result<AsciiField, Error> {
        self.ascii_field(read::GET_DEVICE_TYPE)
    }

    pub fn get_device_version(&mut self) -> Result<AsciiField, Error> {
        self.ascii_field(read::GET_DEVICE_VERSION)
    }

    pub fn get_boot_slot_info(&mut self) -> Result<BootSlot, Error> {
        self.issue(false, group::READ, read::GET_BOOT_SLOT_INFO, &[])?;
        let mut r = [0u8; 2];
        self.read_data(0, &mut r);
        let slot = |s| (s != NO_SLOT).then_some(s);
        Ok(BootSlot {
            flash_slot: slot(r[0]),
            ram_slot: slot(r[1]),
        })
    }

    /// 0 where the One ROM isn't commissioned.
    pub fn get_commissioning_version(&mut self) -> Result<u16, Error> {
        self.issue(
            false,
            group::DEVICE_INFO,
            device_info::GET_COMMISSIONING_VERSION,
            &[],
        )?;
        let mut r = [0u8; 2];
        self.read_data(0, &mut r);
        Ok(u16::from_le_bytes(r))
    }

    /// Returns the value's length, which may exceed `out.len()`.
    pub fn get_commissioning_value(&mut self, key: u16, out: &mut [u8]) -> Result<usize, Error> {
        self.value(
            device_info::GET_COMMISSIONING_VALUE,
            &key.to_le_bytes(),
            out,
        )
    }

    /// Reads the current commissioning instance. Returns its length, which may
    /// exceed `out.len()`.
    pub fn get_commissioning_instance(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        self.value(device_info::GET_COMMISSIONING_INSTANCE, &[], out)
    }

    /// Returns the string's length, which may exceed `out.len()`.
    pub fn get_metadata_str(&mut self, key: u32, out: &mut [u8]) -> Result<usize, Error> {
        self.value(device_info::GET_METADATA_STR, &key.to_le_bytes(), out)
    }

    pub fn get_metadata_uint(&mut self, key: u32) -> Result<u32, Error> {
        self.issue(
            false,
            group::DEVICE_INFO,
            device_info::GET_METADATA_UINT,
            &key.to_le_bytes(),
        )?;
        let mut r = [0u8; 4];
        self.read_data(0, &mut r);
        Ok(u32::from_le_bytes(r))
    }

    /// Returns the number of elements read.
    pub fn get_metadata_array(&mut self, key: u32, out: &mut [u8]) -> Result<usize, Error> {
        let key = key.to_le_bytes();
        let mut read = 0;
        while read < out.len() {
            let index = u8::try_from(read).map_err(|_| Error::Failed)?;
            let count = (out.len() - read).min(DATA_LEN - VALUE_HDR_LEN) as u8;
            let args = [count, index, 1, key[0], key[1], key[2], key[3]];
            self.issue(
                false,
                group::DEVICE_INFO,
                device_info::GET_METADATA_ARRAY,
                &args,
            )?;
            let mut returned = [0u8; 1];
            self.read_data(0, &mut returned);
            let returned = usize::from(returned[0]).min(usize::from(count));
            self.read_data(VALUE_HDR_LEN as u32, &mut out[read..read + returned]);
            read += returned;
            if returned < usize::from(count) {
                break;
            }
        }
        Ok(read)
    }

    /// Puts back the back-channel bytes the session changed, ends the
    /// session and checks the bytes read back as they did before it.
    pub fn restore_and_exit(mut self) -> Result<(), Error> {
        self.ended = true;
        self.restore()
    }

    /// Sends a frame and waits for the device to complete it. `data` receives
    /// the start of the response data where the command succeeds.
    ///
    /// # Panics
    ///
    /// If `frame` is shorter than its group and command.
    pub fn frame(&mut self, frame: &[u8], data: &mut [u8]) -> Result<(), Error> {
        self.issue(false, frame[0], frame[1], &frame[2..])?;
        self.read_data(0, data);
        Ok(())
    }

    /// Sends a frame without waiting for the device, for a command that leaves
    /// command-response mode or switches the RAM slot served.
    ///
    /// # Panics
    ///
    /// If `frame` is shorter than its group and command.
    pub fn send_frame(&mut self, frame: &[u8]) {
        self.send(frame[0], frame[1], &frame[2..]);
    }

    /// Leaves command-response mode with EXIT_CMD_RESP_RESTORE, which puts
    /// back the response header as it was before the session. Response data
    /// past the header stays in the image.
    pub fn restore_header_and_exit(mut self) {
        self.ended = true;
        let args = self.restore_args();
        self.send(group::CONTROL, control::EXIT_CMD_RESP_RESTORE, &args);
    }

    /// Ends the session on the host's side and sends nothing. The device stays
    /// as the last frame left it.
    pub fn leave_open(mut self) {
        self.ended = true;
    }

    /// Sends ENTER_CMD_RESP.
    fn open(&mut self) -> Result<(), Error> {
        // The device reports progress and response by writing these two
        // values, so each has to differ from what the image already holds
        // there.
        self.complete = unlike(self.read_hdr(PROGRESS), DEFAULT_COMPLETE);
        self.status_ok = unlike(self.read_hdr(RESPONSE), DEFAULT_STATUS_OK);

        let page = self.config.command_page.to_le_bytes();
        let start = self.config.bch_start.to_le_bytes();
        let size = self.config.bch_size.to_le_bytes();
        let args = [
            page[0],
            page[1],
            start[0],
            start[1],
            start[2],
            size[0],
            size[1],
            self.complete,
            self.status_ok,
        ];
        self.issue(true, group::CONTROL, control::ENTER_CMD_RESP, &args)
    }

    /// The specification's way of putting back the back-channel: SLOT_POKE for
    /// the bytes past the header, then EXIT_CMD_RESP_RESTORE for the header.
    ///
    /// Where the session is lost, the device is reset and the bytes saved at
    /// the start of the session are put back from a new session. Where that
    /// session is lost too, the device is reset and the error returned.
    fn restore(&mut self) -> Result<(), Error> {
        if !self.lost {
            let data = self.restore_data();
            if !self.lost {
                return self.exit_restore(data);
            }
        }

        // A reset puts the device back in step with the host.
        self.lost = false;
        self.reset();
        let data = self.open().and_then(|()| self.restore_data());
        if self.lost {
            self.reset();
            return data;
        }
        self.exit_restore(data)
    }

    /// Sends EXIT_CMD_RESP_RESTORE with the saved header, even after `data`
    /// failed, and checks the back-channel reads as it did before the session.
    /// Returns `data`'s failure first.
    fn exit_restore(&mut self, data: Result<(), Error>) -> Result<(), Error> {
        let args = self.restore_args();
        self.send(group::CONTROL, control::EXIT_CMD_RESP_RESTORE, &args);
        data?;

        for _ in 0..self.config.poll_limit {
            if (0..self.original_len())
                .all(|i| self.bus.read(self.config.bch_start + i as u32) == self.original[i])
            {
                return Ok(());
            }
        }
        Err(Error::NotRestored)
    }

    /// Puts back the bytes past the header with SLOT_POKE, stopping at the
    /// first command that fails.
    fn restore_data(&mut self) -> Result<(), Error> {
        self.issue(false, group::READ, read::GET_RAM_SLOT_INFO_ALL, &[])?;
        let mut info = [0u8; 2];
        self.read_data(0, &mut info);
        let slot = info[1];
        if slot == NO_SLOT {
            return Err(Error::NotRestored);
        }

        for i in HDR_SIZE as usize..self.original_len() {
            let addr = self.config.bch_start + i as u32;
            if self.bus.read(addr) != self.original[i] {
                let a = addr.to_le_bytes();
                let args = [self.original[i], a[0], a[1], a[2], slot];
                self.issue(false, group::MODIFY, modify::SLOT_POKE, &args)?;
            }
        }
        Ok(())
    }

    /// EXIT_CMD_RESP_RESTORE's arguments: the header from before the session
    /// and its length.
    fn restore_args(&self) -> [u8; 9] {
        let count = (HDR_SIZE as usize).min(self.original_len());
        let mut args = [0u8; 9];
        args[..count].copy_from_slice(&self.original[..count]);
        args[8] = count as u8;
        args
    }

    /// How many bytes of `original` are saved: no more than the back-channel
    /// holds.
    fn original_len(&self) -> usize {
        WRITTEN_LEN.min(usize::from(self.config.bch_size))
    }

    fn ascii_field(&mut self, cmd: u8) -> Result<AsciiField, Error> {
        self.issue(false, group::READ, cmd, &[])?;
        let mut field = [0u8; ASCII_FIELD_LEN];
        self.read_data(0, &mut field);
        Ok(AsciiField(field))
    }

    fn value(&mut self, cmd: u8, key: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        let piece = self.value_piece_len();
        let mut offset = 0;
        loop {
            let mut args = [0u8; 7];
            args[0] = piece as u8;
            args[1..3].copy_from_slice(&(offset as u16).to_le_bytes());
            args[3..3 + key.len()].copy_from_slice(key);
            self.issue(false, group::DEVICE_INFO, cmd, &args[..3 + key.len()])?;
            let mut len = [0u8; 2];
            self.read_data(0, &mut len);
            let len = usize::from(u16::from_le_bytes(len));
            let end = len.min(out.len()).min(offset + piece);
            if end > offset {
                self.read_data(VALUE_HDR_LEN as u32, &mut out[offset..end]);
            }
            offset = end;
            if offset >= len.min(out.len()) {
                return Ok(len);
            }
        }
    }

    fn value_piece_len(&self) -> usize {
        let data = usize::from(self.config.bch_size).saturating_sub(HDR_SIZE as usize);
        data.min(DATA_LEN).saturating_sub(VALUE_HDR_LEN).max(1)
    }

    /// The specification's "Host Polling Sequence", with the knock in front
    /// where `knock` is set.
    fn issue(&mut self, knock: bool, group: u8, cmd: u8, args: &[u8]) -> Result<(), Error> {
        let before = self.read_hdr(TOKEN_LSB);
        if knock {
            for b in KNOCK {
                self.send_byte(b);
            }
        }
        self.send(group, cmd, args);

        if !self.poll(TOKEN_LSB, |t| t != before) {
            self.lost = true;
            return Err(Error::NotReceived);
        }
        let complete = self.complete;
        if !self.poll(PROGRESS, |p| p == complete) {
            self.lost = true;
            return Err(Error::NeverCompleted);
        }
        if self.read_hdr(RESPONSE) != self.status_ok {
            return Err(Error::Failed);
        }
        Ok(())
    }

    fn reset(&mut self) {
        reset_device(self.bus, &self.config);
    }

    fn poll(&mut self, offset: u32, mut done: impl FnMut(u8) -> bool) -> bool {
        (0..self.config.poll_limit).any(|_| done(self.read_hdr(offset)))
    }

    fn send(&mut self, group: u8, cmd: u8, args: &[u8]) {
        send(self.bus, &self.config, group, cmd, args);
    }

    fn send_byte(&mut self, byte: u8) {
        send_byte(self.bus, &self.config, byte);
    }

    fn read_hdr(&mut self, offset: u32) -> u8 {
        self.bus.read(self.config.bch_start + offset)
    }

    fn read_data(&mut self, offset: u32, out: &mut [u8]) {
        let base = self.config.bch_start + HDR_SIZE + offset;
        for (addr, b) in (base..).zip(out.iter_mut()) {
            *b = self.bus.read(addr);
        }
    }
}

impl<B: Bus> Drop for Session<'_, B> {
    fn drop(&mut self) {
        if !self.ended {
            let _ = self.restore();
        }
    }
}

/// Resets the device's RBCP state, then sends each frame in command mode, the
/// knock in front of each. The device doesn't respond in command mode.
///
/// The host pauses after each frame, as the reset sequence does, to give the
/// device time to process it, as the specification's "Modes" section asks.
///
/// # Panics
///
/// If a frame is shorter than its group and command.
pub fn command_mode<B: Bus>(bus: &mut B, config: Config, frames: &[&[u8]]) {
    reset_device(bus, &config);
    for frame in frames {
        for b in KNOCK {
            send_byte(bus, &config, b);
        }
        send(bus, &config, frame[0], frame[1], &frame[2..]);
        pause(bus, &config);
    }
}

/// The specification's recommended reset sequence, from "Communication
/// Initiation - Resetting the Device". It leaves the device in command mode.
fn reset_device<B: Bus>(bus: &mut B, config: &Config) {
    for _ in 0..5 {
        send_reset(bus, config);
    }
    pause(bus, config);
    send_reset(bus, config);
    pause(bus, config);
    for b in KNOCK {
        send_byte(bus, config, b);
    }
    send_reset(bus, config);
    pause(bus, config);
}

fn send_reset<B: Bus>(bus: &mut B, config: &Config) {
    send_byte(bus, config, group::RESET);
    send_byte(bus, config, reset::RBCP_RESET);
}

/// Reads the progress byte, which is off the command page and so isn't a
/// command byte. Repeated, it doesn't form a knock.
fn pause<B: Bus>(bus: &mut B, config: &Config) {
    for _ in 0..config.poll_limit {
        bus.read(config.bch_start + PROGRESS);
    }
}

fn send<B: Bus>(bus: &mut B, config: &Config, group: u8, cmd: u8, args: &[u8]) {
    send_byte(bus, config, group);
    send_byte(bus, config, cmd);
    for &a in args {
        send_byte(bus, config, a);
    }
}

fn send_byte<B: Bus>(bus: &mut B, config: &Config, byte: u8) {
    let observed = (u32::from(config.command_page) << 8) | u32::from(byte);
    bus.read(observed << config.unobserved);
}

/// `default`, or its inverse where `current` already holds `default`.
fn unlike(current: u8, default: u8) -> u8 {
    if current == default {
        !default
    } else {
        default
    }
}

// The protocol's command groups and commands, from the specification's
// "Command Reference".

pub mod group {
    pub const CONTROL: u8 = 0x00;
    pub const READ: u8 = 0x01;
    pub const MODIFY: u8 = 0x02;
    pub const NV_STORAGE: u8 = 0x03;
    pub const PIPES: u8 = 0x04;
    pub const AUX: u8 = 0x05;
    pub const LED: u8 = 0x06;
    /// From host-control's EXTENSIONS.md.
    pub const DEVICE_INFO: u8 = 0x80;
    pub const RESET: u8 = 0xAA;
}

pub mod control {
    pub const NOP: u8 = 0x00;
    pub const ENTER_CMD_RESP: u8 = 0x01;
    pub const EXIT_CMD_RESP_ACK: u8 = 0x02;
    pub const EXIT_CMD_RESP_SILENT: u8 = 0x03;
    pub const SWITCH_AND_EXIT: u8 = 0x04;
    pub const LOAD_AND_EXIT: u8 = 0x05;
    pub const EXIT_CMD_RESP_RESTORE: u8 = 0x06;
    pub const REBOOT: u8 = 0x07;
}

pub mod read {
    pub const GET_FLASH_SLOT_COUNT: u8 = 0x00;
    pub const GET_FLASH_SLOT_INFO: u8 = 0x01;
    pub const GET_FLASH_SLOT_INFO_ALL: u8 = 0x02;
    pub const GET_RAM_SLOT_INFO_ALL: u8 = 0x03;
    pub const GET_DEVICE_TYPE: u8 = 0x04;
    pub const GET_DEVICE_VERSION: u8 = 0x05;
    pub const GET_PROTOCOL_VERSION: u8 = 0x06;
    pub const SLOT_PEEK: u8 = 0x07;
    pub const GET_BOOT_SLOT_INFO: u8 = 0x08;
}

pub mod modify {
    pub const SLOT_POKE: u8 = 0x00;
    pub const SWITCH_SLOT: u8 = 0x01;
    pub const LOAD_SLOT: u8 = 0x02;
    pub const SLOT_POKE_ALL_BYTE: u8 = 0x03;
}

pub mod nv {
    pub const GET_NV_CAPABILITY: u8 = 0x00;
    pub const NV_PEEK: u8 = 0x01;
    pub const NV_POKE_BEGIN: u8 = 0x02;
    pub const NV_POKE: u8 = 0x03;
    pub const NV_POKE_COMMIT: u8 = 0x04;
    pub const NV_POKE_DISCARD: u8 = 0x05;
    pub const NV_POKE_COMMIT_BYTE: u8 = 0x06;
}

pub mod pipes {
    pub const GET_PIPE_CAPABILITY: u8 = 0x00;
    pub const GET_PIPE_INFO: u8 = 0x01;
    pub const PIPE_WRITE: u8 = 0x02;
    pub const PIPE_READ: u8 = 0x03;
}

pub mod aux {
    pub const GET_AUX_CAPABILITY: u8 = 0x00;
    pub const GET_AUX_GROUP_INFO: u8 = 0x01;
    pub const GET_AUX_PIN_INFO: u8 = 0x02;
    pub const SET_AUX: u8 = 0x03;
    pub const SET_AUX_AND_EXIT: u8 = 0x04;
    pub const SET_AUX_SWITCH_EXIT: u8 = 0x05;
}

pub mod led {
    pub const GET_LED_CAPABILITY: u8 = 0x00;
    pub const GET_LED_INFO: u8 = 0x01;
    pub const GET_LED_MODE_INFO: u8 = 0x02;
    pub const SET_LED: u8 = 0x03;
}

pub mod device_info {
    pub const GET_COMMISSIONING_VERSION: u8 = 0x00;
    pub const GET_COMMISSIONING_VALUE: u8 = 0x01;
    pub const GET_METADATA_STR: u8 = 0x02;
    pub const GET_METADATA_UINT: u8 = 0x03;
    pub const GET_METADATA_ARRAY: u8 = 0x04;
    pub const GET_COMMISSIONING_INSTANCE: u8 = 0x05;
}

pub mod reset {
    pub const RBCP_RESET: u8 = 0xAA;
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    #[test]
    fn version_rules() {
        let v = |major, minor, patch| ProtocolVersion {
            major,
            minor,
            patch,
        };
        assert!(MIN_PROTOCOL_VERSION.accepts(v(0, 1, 2)));
        assert!(MIN_PROTOCOL_VERSION.accepts(v(0, 1, 3)));
        assert!(!MIN_PROTOCOL_VERSION.accepts(v(0, 1, 1)));
        assert!(!MIN_PROTOCOL_VERSION.accepts(v(0, 2, 0)));
        assert!(!MIN_PROTOCOL_VERSION.accepts(v(1, 1, 2)));
        assert!(v(1, 2, 0).accepts(v(1, 3, 0)));
        assert!(!v(1, 2, 3).accepts(v(1, 2, 2)));
    }

    #[test]
    fn unlike_avoids_current() {
        assert_eq!(unlike(0x00, DEFAULT_COMPLETE), DEFAULT_COMPLETE);
        assert_eq!(unlike(DEFAULT_COMPLETE, DEFAULT_COMPLETE), 0x44);
        assert_eq!(unlike(DEFAULT_STATUS_OK, DEFAULT_STATUS_OK), 0x33);
    }

    const BCH: usize = 0x100;
    const PAGE: u16 = 0x0F;
    const CONFIG: Config = Config {
        command_page: PAGE,
        bch_start: BCH as u32,
        bch_size: WRITTEN_LEN as u16,
        unobserved: 0,
        poll_limit: 4,
    };

    const RAM_INFO: (u8, u8) = (group::READ, read::GET_RAM_SLOT_INFO_ALL);
    const POKE: (u8, u8) = (group::MODIFY, modify::SLOT_POKE);
    const EXIT: (u8, u8) = (group::CONTROL, control::EXIT_CMD_RESP_RESTORE);
    const BOOT_INFO: (u8, u8) = (group::READ, read::GET_BOOT_SLOT_INFO);
    const SWITCH: (u8, u8) = (group::MODIFY, modify::SWITCH_SLOT);
    const SILENT: (u8, u8) = (group::CONTROL, control::EXIT_CMD_RESP_SILENT);

    /// The image byte at `addr` before any session.
    fn original(addr: usize) -> u8 {
        0x80 | (addr & 0x7F) as u8
    }

    /// A device answering the commands a session and its restore send. It
    /// reports failure for `fail`.
    struct FakeDevice {
        image: Vec<u8>,
        pending: Vec<u8>,
        /// Every command received, group and CMD first.
        frames: Vec<Vec<u8>>,
        cmd_resp: bool,
        complete: u8,
        status_ok: u8,
        fail: Option<(u8, u8)>,
        /// Commands that never complete, each once, in the order received.
        stalls: Vec<(u8, u8)>,
        /// The RAM slot of each SWITCH_SLOT, and whether it arrived in
        /// command-response mode.
        switches: Vec<(u8, bool)>,
    }

    impl FakeDevice {
        fn new(fail: Option<(u8, u8)>) -> Self {
            FakeDevice {
                image: (0..0x1000).map(original).collect(),
                pending: Vec::new(),
                frames: Vec::new(),
                cmd_resp: false,
                complete: 0,
                status_ok: 0,
                fail,
                stalls: Vec::new(),
                switches: Vec::new(),
            }
        }

        fn receive(&mut self, byte: u8) {
            self.pending.push(byte);
            if KNOCK.starts_with(&self.pending) {
                if self.pending.len() == KNOCK.len() {
                    self.pending.clear();
                }
                return;
            }
            let len = match self.pending[..] {
                [g, c, ..] => 2 + arg_count(g, c),
                _ => return,
            };
            if self.pending.len() == len {
                let frame = core::mem::take(&mut self.pending);
                self.execute(&frame);
                self.frames.push(frame);
            }
        }

        fn execute(&mut self, f: &[u8]) {
            match (f[0], f[1]) {
                (group::RESET, _) => self.cmd_resp = false,
                (group::CONTROL, control::ENTER_CMD_RESP) => {
                    self.complete = f[9];
                    self.status_ok = f[10];
                    self.cmd_resp = true;
                    self.respond(f, &[]);
                }
                EXIT => {
                    let count = usize::from(f[10]);
                    self.image[BCH..BCH + count].copy_from_slice(&f[2..2 + count]);
                    self.cmd_resp = false;
                }
                (group::READ, read::GET_PROTOCOL_VERSION) => {
                    self.respond(f, &[0, 1, 2]);
                }
                // One RAM slot, slot 0 active.
                RAM_INFO => {
                    self.respond(f, &[1, 0]);
                }
                // Flash slot 2 into RAM slot 0.
                BOOT_INFO => {
                    self.respond(f, &[2, 0, 0, 0]);
                }
                SWITCH => {
                    self.switches.push((f[2], self.cmd_resp));
                    if self.cmd_resp {
                        self.respond(f, &[]);
                    }
                }
                SILENT => self.cmd_resp = false,
                POKE => {
                    if self.respond(f, &[]) {
                        let addr = u32::from_le_bytes([f[3], f[4], f[5], 0]);
                        self.image[addr as usize] = f[2];
                    }
                }
                _ => unreachable!(),
            }
        }

        /// The specification's command processing sequence, at once. Returns
        /// whether the command succeeded.
        fn respond(&mut self, f: &[u8], data: &[u8]) -> bool {
            assert!(self.cmd_resp);
            let ok = self.fail != Some((f[0], f[1]));
            self.image[BCH + TOKEN_LSB as usize] =
                self.image[BCH + TOKEN_LSB as usize].wrapping_add(1);
            if ok {
                let start = BCH + HDR_SIZE as usize;
                self.image[start..start + data.len()].copy_from_slice(data);
            }
            self.image[BCH + RESPONSE as usize] = if ok { self.status_ok } else { !self.status_ok };
            let stall = self.stalls.first() == Some(&(f[0], f[1]));
            if stall {
                self.stalls.remove(0);
            }
            self.image[BCH + PROGRESS as usize] =
                if stall { !self.complete } else { self.complete };
            ok
        }

        /// The commands sent after the session was entered.
        fn restore_commands(&self) -> Vec<(u8, u8)> {
            let enter = self
                .frames
                .iter()
                .position(|f| (f[0], f[1]) == (group::READ, read::GET_PROTOCOL_VERSION))
                .unwrap();
            self.frames[enter + 1..]
                .iter()
                .map(|f| (f[0], f[1]))
                .collect()
        }
    }

    fn arg_count(group: u8, cmd: u8) -> usize {
        match (group, cmd) {
            (group::RESET, reset::RBCP_RESET)
            | (group::READ, read::GET_PROTOCOL_VERSION)
            | RAM_INFO
            | BOOT_INFO
            | SILENT => 0,
            (group::CONTROL, control::ENTER_CMD_RESP) | EXIT => 9,
            POKE => 5,
            SWITCH => 1,
            _ => panic!("unexpected command {group:#04x} {cmd:#04x}"),
        }
    }

    impl Bus for FakeDevice {
        fn read(&mut self, addr: u32) -> u8 {
            if addr >> 8 == u32::from(PAGE) {
                self.receive(addr as u8);
            }
            self.image[addr as usize]
        }
    }

    const VERSION: (u8, u8) = (group::READ, read::GET_PROTOCOL_VERSION);
    const ENTER: (u8, u8) = (group::CONTROL, control::ENTER_CMD_RESP);
    const RESET: (u8, u8) = (group::RESET, reset::RBCP_RESET);

    fn restore_with(fail: Option<(u8, u8)>) -> (FakeDevice, Result<(), Error>) {
        let mut dev = FakeDevice::new(fail);
        let result = Session::enter(&mut dev, CONFIG).unwrap().restore_and_exit();
        (dev, result)
    }

    /// The commands `reset` sends.
    fn reset_commands() -> Vec<(u8, u8)> {
        std::vec![RESET; 7]
    }

    /// Whether the back-channel holds the bytes from before the session.
    fn restored(dev: &FakeDevice) -> bool {
        (BCH..BCH + WRITTEN_LEN).all(|addr| dev.image[addr] == original(addr))
    }

    #[test]
    fn restore_puts_back_the_back_channel() {
        let (dev, result) = restore_with(None);
        assert_eq!(result, Ok(()));
        // GET_PROTOCOL_VERSION and GET_RAM_SLOT_INFO_ALL changed 3 data bytes.
        assert_eq!(dev.restore_commands(), [RAM_INFO, POKE, POKE, POKE, EXIT]);
        let expected: Vec<u8> = (BCH..BCH + WRITTEN_LEN).map(original).collect();
        assert_eq!(dev.image[BCH..BCH + WRITTEN_LEN], expected[..]);
    }

    #[test]
    fn restore_puts_back_the_header_after_a_failure() {
        for (fail, sent) in [
            (RAM_INFO, &[RAM_INFO, EXIT][..]),
            (POKE, &[RAM_INFO, POKE, EXIT]),
        ] {
            let (dev, result) = restore_with(Some(fail));
            assert_eq!(result, Err(Error::Failed));
            assert_eq!(dev.restore_commands(), sent);
            let header: Vec<u8> = (BCH..BCH + HDR_SIZE as usize).map(original).collect();
            let exit = dev.frames.last().unwrap();
            assert_eq!(exit[2..10], header[..]);
            assert_eq!(exit[10], HDR_SIZE as u8);
            assert_eq!(dev.image[BCH..BCH + HDR_SIZE as usize], header[..]);
        }
    }

    #[test]
    fn restore_after_a_lost_session_starts_again() {
        let mut dev = FakeDevice::new(None);
        dev.stalls = std::vec![VERSION];
        assert_eq!(
            Session::enter(&mut dev, CONFIG).err(),
            Some(Error::NeverCompleted)
        );
        let mut sent = reset_commands();
        sent.extend([ENTER, RAM_INFO, POKE, POKE, POKE, EXIT]);
        assert_eq!(dev.restore_commands(), sent);
        assert!(restored(&dev));
    }

    #[test]
    fn restore_starts_again_where_its_own_command_is_lost() {
        let mut dev = FakeDevice::new(None);
        dev.stalls = std::vec![RAM_INFO];
        let result = Session::enter(&mut dev, CONFIG).unwrap().restore_and_exit();
        assert_eq!(result, Ok(()));
        let mut sent = std::vec![RAM_INFO];
        sent.extend(reset_commands());
        sent.extend([ENTER, RAM_INFO, POKE, POKE, POKE, EXIT]);
        assert_eq!(dev.restore_commands(), sent);
        assert!(restored(&dev));
    }

    #[test]
    fn restore_starts_again_once() {
        let mut dev = FakeDevice::new(None);
        dev.stalls = std::vec![RAM_INFO, RAM_INFO];
        let result = Session::enter(&mut dev, CONFIG).unwrap().restore_and_exit();
        assert_eq!(result, Err(Error::NeverCompleted));
        let mut sent = std::vec![RAM_INFO];
        sent.extend(reset_commands());
        sent.extend([ENTER, RAM_INFO]);
        sent.extend(reset_commands());
        assert_eq!(dev.restore_commands(), sent);
        assert!(!dev.cmd_resp);
    }
    #[test]
    fn command_mode_sends_each_frame_after_a_knock() {
        let mut dev = FakeDevice::new(None);
        command_mode(
            &mut dev,
            CONFIG,
            &[&[SWITCH.0, SWITCH.1, 5], &[SWITCH.0, SWITCH.1, 0]],
        );
        let mut sent = reset_commands();
        sent.extend([SWITCH, SWITCH]);
        let frames: Vec<(u8, u8)> = dev.frames.iter().map(|f| (f[0], f[1])).collect();
        assert_eq!(frames, sent);
        assert_eq!(dev.switches, [(5, false), (0, false)]);
        assert!(!dev.cmd_resp);
    }

    #[test]
    fn frame_returns_the_response_data() {
        let mut dev = FakeDevice::new(None);
        let mut session = Session::enter(&mut dev, CONFIG).unwrap();
        let mut data = [0u8; 4];
        assert_eq!(
            session.frame(&[BOOT_INFO.0, BOOT_INFO.1], &mut data),
            Ok(())
        );
        assert_eq!(data, [2, 0, 0, 0]);
        session.leave_open();
        assert_eq!(dev.restore_commands(), [BOOT_INFO]);
        assert!(dev.cmd_resp);
    }

    #[test]
    fn frame_reports_a_failure_and_leaves_data_alone() {
        let mut dev = FakeDevice::new(Some(BOOT_INFO));
        let mut session = Session::enter(&mut dev, CONFIG).unwrap();
        let mut data = [0x55u8; 4];
        assert_eq!(
            session.frame(&[BOOT_INFO.0, BOOT_INFO.1], &mut data),
            Err(Error::Failed)
        );
        assert_eq!(data, [0x55; 4]);
        session.leave_open();
    }

    #[test]
    fn frame_reports_a_command_never_completed() {
        let mut dev = FakeDevice::new(None);
        dev.stalls = std::vec![BOOT_INFO];
        let mut session = Session::enter(&mut dev, CONFIG).unwrap();
        assert_eq!(
            session.frame(&[BOOT_INFO.0, BOOT_INFO.1], &mut []),
            Err(Error::NeverCompleted)
        );
        session.leave_open();
        assert_eq!(dev.restore_commands(), [BOOT_INFO]);
    }

    #[test]
    fn send_frame_doesnt_wait() {
        let mut dev = FakeDevice::new(None);
        let mut session = Session::enter(&mut dev, CONFIG).unwrap();
        session.send_frame(&[SWITCH.0, SWITCH.1, 3]);
        session.send_frame(&[SILENT.0, SILENT.1]);
        session.leave_open();
        assert_eq!(dev.restore_commands(), [SWITCH, SILENT]);
        assert_eq!(dev.switches, [(3, true)]);
        assert!(!dev.cmd_resp);
    }

    #[test]
    fn restore_header_and_exit_puts_back_only_the_header() {
        let mut dev = FakeDevice::new(None);
        let mut session = Session::enter(&mut dev, CONFIG).unwrap();
        session
            .frame(&[BOOT_INFO.0, BOOT_INFO.1], &mut [0u8; 4])
            .unwrap();
        session.restore_header_and_exit();
        assert_eq!(dev.restore_commands(), [BOOT_INFO, EXIT]);
        assert!(!dev.cmd_resp);
        let header: Vec<u8> = (BCH..BCH + HDR_SIZE as usize).map(original).collect();
        assert_eq!(dev.image[BCH..BCH + HDR_SIZE as usize], header[..]);
        let data = BCH + HDR_SIZE as usize;
        assert_eq!(dev.image[data..data + 4], [2, 0, 0, 0]);
    }

    #[test]
    fn leave_open_sends_nothing() {
        let mut dev = FakeDevice::new(None);
        Session::enter(&mut dev, CONFIG).unwrap().leave_open();
        assert!(dev.restore_commands().is_empty());
        assert!(dev.cmd_resp);
    }
}
