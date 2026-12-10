// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use super::*;

#[test]
fn the_log_is_in_ram_only_where_the_flag_is_set() {
    use onerom_config::fw::FirmwareVersion;
    use onerom_metadata::onerom_firmware_flag_t;

    let flag = onerom_firmware_flag_t::FIRMWARE_FLAG_LOG_IN_UP1;
    let v0_8_1 = Some(FirmwareVersion::new(0, 8, 1, 0));
    let v0_8_0 = Some(FirmwareVersion::new(0, 8, 0, 0));
    assert!(log_in_up1(OneromFirmwareFlag::from_raw(flag, v0_8_1)));
    assert!(!log_in_up1(OneromFirmwareFlag::from_raw(0, v0_8_1)));
    // Firmware before v0.8.1 doesn't have the flag.
    assert!(!log_in_up1(OneromFirmwareFlag::from_raw(flag, v0_8_0)));
    assert!(!log_in_up1(OneromFirmwareFlag::from_raw(flag, None)));
}

const CB: u32 = 0x2000_0000;
const UP0: u32 = 0x2000_1000;
const UP0_SIZE: u32 = 16;
const DOWN0: u32 = 0x2000_2000;
const DOWN0_SIZE: u32 = 8;

/// The descriptor of up ring `index`, or of down[0] at index 3.
const fn desc(index: u32) -> u32 {
    CB + RTT_HEADER_LEN + index * RTT_DESC_LEN
}
const DOWN: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Read(u32, u32),
    Write(u32, Vec<u8>),
}

type Hook = Box<dyn FnMut(usize, &Op, &mut BTreeMap<u32, u8>) -> Option<Failure>>;

/// One ROM's RAM with a control block of 3 up and 3 down rings. up[0] and
/// down[0] have buffers.
struct FakeOneRom {
    memory: BTreeMap<u32, u8>,
    ops: Vec<(tokio::time::Instant, Op)>,
    /// Called before each operation with its index. It can change the memory
    /// as One ROM or another host would, and fail the operation.
    hook: Hook,
}

fn put(memory: &mut BTreeMap<u32, u8>, address: u32, bytes: &[u8]) {
    for (a, b) in (address..).zip(bytes) {
        memory.insert(a, *b);
    }
}

fn put_u32(memory: &mut BTreeMap<u32, u8>, address: u32, value: u32) {
    put(memory, address, &value.to_le_bytes());
}

fn get(memory: &BTreeMap<u32, u8>, address: u32, length: u32) -> Vec<u8> {
    (address..address + length)
        .map(|a| *memory.get(&a).unwrap_or(&0))
        .collect()
}

fn get_u32(memory: &BTreeMap<u32, u8>, address: u32) -> u32 {
    u32::from_le_bytes(get(memory, address, 4).try_into().unwrap())
}

fn set_ring(memory: &mut BTreeMap<u32, u8>, index: u32, buffer: u32, size: u32) {
    put_u32(memory, desc(index) + 4, buffer);
    put_u32(memory, desc(index) + 8, size);
}

fn set_offsets(memory: &mut BTreeMap<u32, u8>, index: u32, write: u32, read: u32) {
    put_u32(memory, desc(index) + RTT_DESC_WRITE_OFFSET, write);
    put_u32(memory, desc(index) + RTT_DESC_READ_OFFSET, read);
}

/// Appends `bytes` to up[0] as One ROM's log does.
fn log(memory: &mut BTreeMap<u32, u8>, bytes: &[u8]) {
    let write = get_u32(memory, desc(0) + RTT_DESC_WRITE_OFFSET);
    for (i, b) in bytes.iter().enumerate() {
        memory.insert(UP0 + (write + i as u32) % UP0_SIZE, *b);
    }
    put_u32(
        memory,
        desc(0) + RTT_DESC_WRITE_OFFSET,
        (write + bytes.len() as u32) % UP0_SIZE,
    );
}

impl FakeOneRom {
    fn new() -> Self {
        let mut memory = BTreeMap::new();
        put(&mut memory, CB, b"SEGGER RTT\0");
        put_u32(&mut memory, CB + 16, 3);
        put_u32(&mut memory, CB + 20, 3);
        set_ring(&mut memory, 0, UP0, UP0_SIZE);
        set_ring(&mut memory, DOWN, DOWN0, DOWN0_SIZE);
        Self {
            memory,
            ops: Vec::new(),
            hook: Box::new(|_, _, _| None),
        }
    }

    fn with(mut self, change: impl FnOnce(&mut BTreeMap<u32, u8>)) -> Self {
        change(&mut self.memory);
        self
    }

    fn hook(
        mut self,
        hook: impl FnMut(usize, &Op, &mut BTreeMap<u32, u8>) -> Option<Failure> + 'static,
    ) -> Self {
        self.hook = Box::new(hook);
        self
    }

    fn run(&mut self, op: Op) -> Result<(), Failure> {
        let index = self.ops.len();
        let failure = (self.hook)(index, &op, &mut self.memory);
        self.ops.push((tokio::time::Instant::now(), op));
        failure.map_or(Ok(()), Err)
    }

    fn ops(&self) -> Vec<Op> {
        self.ops.iter().map(|(_, op)| op.clone()).collect()
    }
}

impl Memory for FakeOneRom {
    async fn begin(&mut self) -> Result<bool, Failure> {
        Ok(true)
    }

    async fn read(&mut self, address: u32, length: u32) -> Result<Vec<u8>, Failure> {
        self.run(Op::Read(address, length))?;
        Ok(get(&self.memory, address, length))
    }

    async fn write(&mut self, address: u32, data: &[u8]) -> Result<(), Failure> {
        self.run(Op::Write(address, data.to_vec()))?;
        put(&mut self.memory, address, data);
        Ok(())
    }

    fn end(&mut self) {}

    fn error(&self, failure: Failure) -> Error {
        match failure {
            Failure::Error(e) => e,
            #[cfg(feature = "airfrog")]
            Failure::Lost(e) => e,
            failure @ (Failure::InUse | Failure::Gone) => Error::Other(format!("{failure:?}")),
            #[cfg(feature = "airfrog")]
            failure @ Failure::Busy(_) => Error::Other(format!("{failure:?}")),
        }
    }
}

const DESCS: Op = Op::Read(desc(0), 4 * RTT_DESC_LEN);

/// The mode [`open()`] and [`run()`] use: Airfrog where the build has it.
#[cfg(feature = "airfrog")]
const MODE: Mode = Mode::Airfrog;
#[cfg(not(feature = "airfrog"))]
const MODE: Mode = Mode::Usb;

/// The modes the build has.
const MODES: &[Mode] = &[
    #[cfg(feature = "airfrog")]
    Mode::Airfrog,
    Mode::Usb,
];

/// Opens `port` in [`MODE`]. The hook and the recorded operations start after
/// it.
async fn open(one_rom: &mut FakeOneRom, port: Port) -> Result<Rings, Error> {
    open_in(one_rom, MODE, port).await
}

async fn open_in(one_rom: &mut FakeOneRom, mode: Mode, port: Port) -> Result<Rings, Error> {
    let hook = std::mem::replace(&mut one_rom.hook, Box::new(|_, _, _| None));
    let rings = Rings::open(one_rom, mode, CB, port, "One ROM").await;
    one_rom.hook = hook;
    one_rom.ops.clear();
    rings
}

async fn poll(
    one_rom: &mut FakeOneRom,
    rings: &mut Rings,
    input: &[u8],
) -> (Vec<u8>, Result<Moved, Failure>) {
    let mut output = Vec::new();
    let moved = rings.poll(one_rom, input, &mut output).await;
    (output, moved)
}

#[tokio::test]
async fn output_is_read_then_released() {
    let mut one_rom = FakeOneRom::new().with(|m| log(m, b"hello"));
    let mut rings = open(&mut one_rom, Port::Serial(1)).await.unwrap();
    let (output, moved) = poll(&mut one_rom, &mut rings, &[]).await;
    assert_eq!(output, b"hello");
    assert_eq!(moved.unwrap(), Moved::default());
    assert_eq!(
        one_rom.ops(),
        [
            DESCS,
            Op::Read(UP0, 5),
            Op::Write(desc(0) + RTT_DESC_READ_OFFSET, 5u32.to_le_bytes().to_vec()),
        ]
    );

    // Nothing pending is one READ.
    one_rom.ops.clear();
    let (output, _) = poll(&mut one_rom, &mut rings, &[]).await;
    assert!(output.is_empty());
    assert_eq!(one_rom.ops(), [DESCS]);
}

#[tokio::test]
async fn output_that_wraps_is_read_in_two_parts() {
    let mut one_rom = FakeOneRom::new().with(|m| {
        set_offsets(m, 0, 12, 12);
        log(m, b"0123456");
    });
    let mut rings = open(&mut one_rom, Port::Serial(1)).await.unwrap();
    let (output, _) = poll(&mut one_rom, &mut rings, &[]).await;
    assert_eq!(output, b"0123456");
    assert_eq!(
        one_rom.ops(),
        [
            DESCS,
            Op::Read(UP0 + 12, 4),
            Op::Read(UP0, 3),
            Op::Write(desc(0) + RTT_DESC_READ_OFFSET, 3u32.to_le_bytes().to_vec()),
        ]
    );
}

/// The firmware reads an offset at or past the ring's size as 0.
#[tokio::test]
async fn an_offset_past_the_ring_is_read_as_0() {
    let mut one_rom = FakeOneRom::new().with(|m| {
        log(m, b"abc");
        set_offsets(m, 0, 3, UP0_SIZE);
        set_offsets(m, DOWN, DOWN0_SIZE + 5, 0);
    });
    let mut rings = open(&mut one_rom, Port::Serial(1)).await.unwrap();
    let (output, moved) = poll(&mut one_rom, &mut rings, b"x").await;
    assert_eq!(output, b"abc");
    assert_eq!(moved.unwrap().sent, 1);
    assert_eq!(get(&one_rom.memory, DOWN0, 1), b"x");
    assert_eq!(
        get_u32(&one_rom.memory, desc(DOWN) + RTT_DESC_WRITE_OFFSET),
        1
    );
}

#[tokio::test]
async fn input_is_written_before_its_offset_and_wraps() {
    let mut one_rom = FakeOneRom::new().with(|m| set_offsets(m, DOWN, 6, 6));
    let mut rings = open(&mut one_rom, Port::Serial(1)).await.unwrap();
    let (_, moved) = poll(&mut one_rom, &mut rings, b"abcde").await;
    assert_eq!(moved.unwrap().sent, 5);
    assert_eq!(rings.free, 2);
    assert_eq!(
        one_rom.ops(),
        [
            DESCS,
            Op::Write(DOWN0 + 6, b"ab".to_vec()),
            Op::Write(DOWN0, b"cde".to_vec()),
            Op::Write(
                desc(DOWN) + RTT_DESC_WRITE_OFFSET,
                3u32.to_le_bytes().to_vec()
            ),
        ]
    );
}

#[tokio::test]
async fn input_waits_for_room() {
    // 7 of the 8 bytes are pending, so the ring is full.
    let mut one_rom = FakeOneRom::new().with(|m| set_offsets(m, DOWN, 3, 4));
    let mut rings = open(&mut one_rom, Port::Serial(1)).await.unwrap();
    assert_eq!(rings.free, 0);
    let (_, moved) = poll(&mut one_rom, &mut rings, b"abc").await;
    assert_eq!(moved.unwrap().sent, 0);
    assert_eq!(one_rom.ops(), [DESCS]);

    // host-control reads 2 bytes.
    put_u32(&mut one_rom.memory, desc(DOWN) + RTT_DESC_READ_OFFSET, 6);
    let (_, moved) = poll(&mut one_rom, &mut rings, b"abc").await;
    assert_eq!(moved.unwrap().sent, 2);
    assert_eq!(rings.free, 0);
}

#[tokio::test]
async fn only_serial_port_1s_input_is_written() {
    for port in [Port::Log { in_up1: false }, Port::Serial(2)] {
        let mut one_rom = FakeOneRom::new().with(|m| set_ring(m, 2, 0x5010_0800, 8));
        let mut rings = open(&mut one_rom, port).await.unwrap();
        let (_, moved) = poll(&mut one_rom, &mut rings, b"abc").await;
        assert_eq!(moved.unwrap().sent, 0);
        assert_eq!(one_rom.ops(), [DESCS]);
    }
}

#[tokio::test]
async fn each_port_reads_its_own_ring() {
    for (port, index) in [
        (Port::Serial(1), 0),
        (Port::Log { in_up1: false }, 0),
        (Port::Log { in_up1: true }, 1),
        (Port::Serial(2), 2),
    ] {
        let buffer = 0x5010_0000 + index * 0x100;
        let mut one_rom = FakeOneRom::new().with(|m| {
            set_ring(m, index, buffer, 32);
            set_offsets(m, index, 4, 0);
        });
        let mut rings = open(&mut one_rom, port).await.unwrap();
        let (_, moved) = poll(&mut one_rom, &mut rings, &[]).await;
        moved.unwrap();
        assert_eq!(one_rom.ops()[1], Op::Read(buffer, 4), "{port:?}");
    }
}

fn is_ring_in_use(result: Result<Moved, Failure>) -> bool {
    matches!(result, Err(Failure::Error(Error::PortInUse(_))))
}

/// A USB terminal or debug probe reading the output moves its read_offset.
#[tokio::test]
async fn another_reader_of_the_output_ends_the_poll() {
    let mut one_rom = FakeOneRom::new().with(|m| log(m, b"hello"));
    let mut rings = open(&mut one_rom, Port::Serial(1)).await.unwrap();
    poll(&mut one_rom, &mut rings, &[]).await.1.unwrap();

    log(&mut one_rom.memory, b"more");
    put_u32(&mut one_rom.memory, desc(0) + RTT_DESC_READ_OFFSET, 7);
    let (output, moved) = poll(&mut one_rom, &mut rings, &[]).await;
    assert!(output.is_empty());
    assert!(is_ring_in_use(moved));

    // From the value first read, as well as the value written.
    let mut one_rom = FakeOneRom::new();
    let mut rings = open(&mut one_rom, Port::Log { in_up1: false })
        .await
        .unwrap();
    log(&mut one_rom.memory, b"abc");
    put_u32(&mut one_rom.memory, desc(0) + RTT_DESC_READ_OFFSET, 3);
    assert!(is_ring_in_use(poll(&mut one_rom, &mut rings, &[]).await.1));
}

/// The USB plugin writes a USB terminal's input to down[0].
#[tokio::test]
async fn another_writer_of_the_input_ends_the_poll() {
    let mut one_rom = FakeOneRom::new();
    let mut rings = open(&mut one_rom, Port::Serial(1)).await.unwrap();
    poll(&mut one_rom, &mut rings, b"ab").await.1.unwrap();
    put_u32(&mut one_rom.memory, desc(DOWN) + RTT_DESC_WRITE_OFFSET, 4);
    assert!(is_ring_in_use(poll(&mut one_rom, &mut rings, b"c").await.1));
}

/// Bytes are released only once displayed, and displayed only once released.
#[tokio::test]
async fn output_read_before_a_failed_release_is_read_again() {
    let read_offset = desc(0) + RTT_DESC_READ_OFFSET;
    let mut failed = false;
    let mut one_rom = FakeOneRom::new()
        .with(|m| log(m, b"hello"))
        .hook(move |_, op, _| {
            let release = matches!(op, Op::Write(at, _) if *at == read_offset);
            (release && !std::mem::replace(&mut failed, true)).then_some(Failure::InUse)
        });
    let mut rings = open(&mut one_rom, Port::Serial(1)).await.unwrap();
    let (output, moved) = poll(&mut one_rom, &mut rings, &[]).await;
    assert!(output.is_empty());
    assert!(matches!(moved, Err(Failure::InUse)));
    let (output, moved) = poll(&mut one_rom, &mut rings, &[]).await;
    assert_eq!(output, b"hello");
    moved.unwrap();
}

#[tokio::test]
async fn a_missing_ring_or_control_block_fails_to_open() {
    let mut one_rom = FakeOneRom::new();
    let e = Rings::open(&mut one_rom, MODE, CB, Port::Serial(2), "One ROM")
        .await
        .unwrap_err();
    assert!(matches!(e, Error::SerialPort2NotFound(_)), "{e:?}");

    let e = Rings::open(
        &mut one_rom,
        MODE,
        CB,
        Port::Log { in_up1: true },
        "One ROM",
    )
    .await
    .unwrap_err();
    assert!(matches!(e, Error::PortNotInMemory(_)), "{e:?}");

    let mut one_rom = FakeOneRom::new().with(|m| set_ring(m, DOWN, 0, 0));
    let e = Rings::open(&mut one_rom, MODE, CB, Port::Serial(1), "One ROM")
        .await
        .unwrap_err();
    assert!(matches!(e, Error::PortNotInMemory(_)), "{e:?}");
    // The log doesn't use down[0].
    Rings::open(
        &mut one_rom,
        MODE,
        CB,
        Port::Log { in_up1: false },
        "One ROM",
    )
    .await
    .unwrap();

    // The identifier is written last so it's empty mid-way through
    // initialisation.
    for id in [b"SEGGER RTX\0".as_slice(), b"\0"] {
        let mut one_rom = FakeOneRom::new().with(|m| put(m, CB, id));
        let e = Rings::open(&mut one_rom, MODE, CB, Port::Serial(1), "One ROM")
            .await
            .unwrap_err();
        assert!(matches!(e, Error::PortNotInMemory(_)), "{e:?}");
    }

    let mut one_rom = FakeOneRom::new().with(|m| put_u32(m, CB + 16, 1));
    let e = Rings::open(
        &mut one_rom,
        MODE,
        CB,
        Port::Log { in_up1: true },
        "One ROM",
    )
    .await
    .unwrap_err();
    assert!(matches!(e, Error::PortNotInMemory(_)), "{e:?}");
}

/// Runs `one_rom`'s poller in [`MODE`] until it stops, returning the extension
/// names passed to `busy` and the output.
async fn run(
    one_rom: FakeOneRom,
    port: Port,
    stop: &AtomicBool,
) -> (FakeOneRom, Vec<String>, Vec<u8>) {
    run_in(one_rom, MODE, port, stop).await
}

async fn run_in(
    one_rom: FakeOneRom,
    mode: Mode,
    port: Port,
    stop: &AtomicBool,
) -> (FakeOneRom, Vec<String>, Vec<u8>) {
    let mut one_rom = one_rom;
    let rings = open_in(&mut one_rom, mode, port).await.unwrap();
    // The poller owns the memory, so the operations are recorded through a
    // shared copy.
    let shared = Rc::new(RefCell::new(one_rom));
    let (poller, mut reader, _writer) = Poller::new(Shared(shared.clone()), rings);
    let mut extensions = Vec::new();
    poller
        .run(stop, &mut |h| extensions.push(h.to_string()))
        .await
        .unwrap();
    let mut output = Vec::new();
    reader.read_to_end(&mut output).unwrap();
    let one_rom = Rc::into_inner(shared).unwrap().into_inner();
    (one_rom, extensions, output)
}

struct Shared(Rc<RefCell<FakeOneRom>>);

impl Memory for Shared {
    async fn begin(&mut self) -> Result<bool, Failure> {
        Ok(true)
    }

    async fn read(&mut self, address: u32, length: u32) -> Result<Vec<u8>, Failure> {
        let mut one_rom = self.0.borrow_mut();
        one_rom.run(Op::Read(address, length))?;
        Ok(get(&one_rom.memory, address, length))
    }

    async fn write(&mut self, address: u32, data: &[u8]) -> Result<(), Failure> {
        let mut one_rom = self.0.borrow_mut();
        one_rom.run(Op::Write(address, data.to_vec()))?;
        put(&mut one_rom.memory, address, data);
        Ok(())
    }

    fn end(&mut self) {}

    fn error(&self, failure: Failure) -> Error {
        Error::Other(format!("{failure:?}"))
    }
}

/// The times of each poll's descriptor READ, from the first.
fn poll_times(one_rom: &FakeOneRom) -> Vec<Duration> {
    let polls: Vec<_> = one_rom
        .ops
        .iter()
        .filter(|(_, op)| *op == DESCS)
        .map(|(t, _)| *t)
        .collect();
    polls.iter().map(|t| *t - polls[0]).collect()
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// Polls run every 100 ms, and at once after a poll that moved bytes.
#[cfg(feature = "airfrog")]
#[tokio::test(start_paused = true)]
async fn polls_are_100ms_apart_and_at_once_after_bytes_over_airfrog() {
    let one_rom = FakeOneRom::new().hook(|index, op, memory| {
        if *op != DESCS {
            return None;
        }
        match index {
            // The second poll finds output.
            1 => log(memory, b"hi"),
            // The fifth ends the command.
            6 => return Some(Failure::Gone),
            _ => {}
        }
        None
    });
    let stop = AtomicBool::new(false);
    let (one_rom, extensions, output) = run(one_rom, Port::Serial(1), &stop).await;
    assert_eq!(output, b"hi");
    assert!(extensions.is_empty());
    assert_eq!(
        poll_times(&one_rom),
        [ms(0), ms(100), ms(100), ms(200), ms(300)]
    );
}

/// INVALID_STATE means One ROM was running a command from its other
/// PICOBOOT interface.
#[tokio::test(start_paused = true)]
async fn a_poll_in_use_elsewhere_is_retried_after_a_second() {
    for &mode in MODES {
        let one_rom = FakeOneRom::new().hook(|index, _, _| match index {
            1 => Some(Failure::InUse),
            3 => Some(Failure::Gone),
            _ => None,
        });
        let stop = AtomicBool::new(false);
        let (one_rom, extensions, _) =
            run_in(one_rom, mode, Port::Log { in_up1: false }, &stop).await;
        assert!(extensions.is_empty());
        let times = [ms(0), ms(100), ms(1100), ms(1200)];
        assert_eq!(poll_times(&one_rom), times, "{mode:?}");
    }
}

/// After 10 s without a poll Airfrog ends the claim, and the next poll
/// claims again. While another client has the claim that fails with BUSY.
#[cfg(feature = "airfrog")]
#[tokio::test(start_paused = true)]
async fn busy_after_a_stall_is_displayed_once_and_retried_every_second() {
    let one_rom = FakeOneRom::new().hook(|index, _, memory| match index {
        1..=3 => Some(Failure::Busy(String::new())),
        4 => {
            log(memory, b"ok");
            None
        }
        // Read, release and the next poll succeed, then another stall.
        8 => Some(Failure::Busy("watchdog".to_string())),
        9 => Some(Failure::Gone),
        _ => None,
    });
    let stop = AtomicBool::new(false);
    let (one_rom, extensions, output) = run(one_rom, Port::Serial(1), &stop).await;
    assert_eq!(extensions, ["", "watchdog"]);
    assert_eq!(output, b"ok");
    assert_eq!(
        poll_times(&one_rom),
        [
            ms(0),
            ms(100),
            ms(1100),
            ms(2100),
            ms(3100),
            ms(3100),
            ms(3200),
            ms(4200)
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn polls_stop_when_told() {
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let one_rom = FakeOneRom::new().hook(move |index, _, _| {
        if index == 2 {
            stopping.store(true, Ordering::Relaxed);
        }
        None
    });
    let (one_rom, _, _) = run(one_rom, Port::Serial(1), &stop).await;
    assert_eq!(one_rom.ops.len(), 3);
}

#[tokio::test(start_paused = true)]
async fn another_host_ends_the_command_with_its_error() {
    for &mode in MODES {
        let mut one_rom = FakeOneRom::new().hook(|index, _, memory| {
            if index == 1 {
                put_u32(memory, desc(0) + RTT_DESC_READ_OFFSET, 2);
            }
            None
        });
        let rings = open_in(&mut one_rom, mode, Port::Log { in_up1: false })
            .await
            .unwrap();
        let (poller, _reader, _writer) = Poller::new(one_rom, rings);
        let e = poller
            .run(&AtomicBool::new(false), &mut |_| {})
            .await
            .unwrap_err();
        assert!(matches!(e, Error::PortInUse(_)), "{mode:?} {e:?}");
    }
}

/// A reset of One ROM initialises the control block again, with its offsets
/// at 0, and logs from the start of the ring. A poll can find that before
/// Airfrog reports the reset.
#[tokio::test(start_paused = true)]
async fn a_reset_ends_the_command_as_a_disconnect() {
    for (port, reset) in [
        (
            Port::Serial(1),
            (|m: &mut BTreeMap<u32, u8>| {
                set_offsets(m, 0, 0, 0);
                set_offsets(m, DOWN, 0, 0);
                log(m, b"boot");
            }) as fn(&mut BTreeMap<u32, u8>),
        ),
        (Port::Log { in_up1: false }, |m| {
            set_offsets(m, 0, 0, 0);
            log(m, b"boot");
        }),
        // Part way through the initialisation.
        (Port::Serial(1), |m| set_ring(m, 0, 0, 0)),
    ] {
        let mut one_rom =
            FakeOneRom::new()
                .with(|m| log(m, b"hello"))
                .hook(move |index, _, memory| {
                    if index == 3 {
                        reset(memory);
                    }
                    None
                });
        let rings = open(&mut one_rom, port).await.unwrap();
        let (poller, _reader, writer) = Poller::new(one_rom, rings);
        drop(writer);
        poller
            .run(&AtomicBool::new(false), &mut |_| {})
            .await
            .unwrap();
    }
}

/// Over USB each poll opens the device exclusively, so a poll that moved
/// bytes isn't followed at once by another.
#[tokio::test(start_paused = true)]
async fn over_usb_a_poll_that_moved_bytes_is_not_repeated_at_once() {
    let one_rom = FakeOneRom::new().hook(|index, op, memory| {
        if *op != DESCS {
            return None;
        }
        match index {
            1 => log(memory, b"hi"),
            5 => return Some(Failure::Gone),
            _ => {}
        }
        None
    });
    let stop = AtomicBool::new(false);
    let (one_rom, _, output) = run_in(one_rom, Mode::Usb, Port::Log { in_up1: false }, &stop).await;
    assert_eq!(output, b"hi");
    assert_eq!(poll_times(&one_rom), [ms(0), ms(100), ms(200), ms(300)]);
}

#[tokio::test(start_paused = true)]
async fn opening_retries_in_use_after_a_second() {
    for &mode in MODES {
        let mut failed = false;
        let mut one_rom = FakeOneRom::new()
            .hook(move |_, _, _| (!std::mem::replace(&mut failed, true)).then_some(Failure::InUse));
        let started = tokio::time::Instant::now();
        Rings::open(&mut one_rom, mode, CB, Port::Serial(1), "One ROM")
            .await
            .unwrap();
        assert_eq!(started.elapsed(), RETRY, "{mode:?}");
    }
}

#[cfg(feature = "airfrog")]
fn lost() -> Failure {
    Failure::Lost(Error::Other("transfer failed".to_string()))
}

/// A transfer that fails as One ROM resets is followed at once by another
/// poll, which finds the reset or One ROM answering. Two in a row end the
/// command with the error.
#[cfg(feature = "airfrog")]
#[tokio::test(start_paused = true)]
async fn a_lost_transfer_is_polled_once_more() {
    // The second poll's transfer fails and the next poll finds the reset.
    let one_rom =
        FakeOneRom::new()
            .with(|m| log(m, b"hello"))
            .hook(|index, _, memory| match index {
                3 => Some(lost()),
                4 => {
                    set_offsets(memory, 0, 0, 0);
                    set_offsets(memory, DOWN, 0, 0);
                    None
                }
                _ => None,
            });
    let stop = AtomicBool::new(false);
    let (one_rom, _, output) = run(one_rom, Port::Serial(1), &stop).await;
    assert_eq!(output, b"hello");
    assert_eq!(poll_times(&one_rom), [ms(0), ms(0), ms(0)]);

    // One ROM answers again.
    let one_rom = FakeOneRom::new().hook(|index, _, _| match index {
        1 => Some(lost()),
        3 => Some(Failure::Gone),
        _ => None,
    });
    let (one_rom, _, _) = run(one_rom, Port::Serial(1), &stop).await;
    assert_eq!(poll_times(&one_rom), [ms(0), ms(100), ms(100), ms(200)]);

    let mut one_rom = FakeOneRom::new().hook(|index, _, _| (index >= 1).then(lost));
    let rings = open(&mut one_rom, Port::Serial(1)).await.unwrap();
    let (poller, _reader, _writer) = Poller::new(one_rom, rings);
    let e = poller.run(&stop, &mut |_| {}).await.unwrap_err();
    assert!(matches!(e, Error::Other(_)), "{e:?}");
}

/// A poll that fails after Ctrl-C ends the command without an error.
#[tokio::test(start_paused = true)]
async fn a_failure_after_ctrl_c_is_not_reported() {
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let mut one_rom = FakeOneRom::new().hook(move |index, _, _| {
        (index == 1).then(|| {
            stopping.store(true, Ordering::Relaxed);
            Failure::Error(Error::Other("transfer failed".to_string()))
        })
    });
    let rings = open(&mut one_rom, Port::Serial(1)).await.unwrap();
    let (poller, _reader, _writer) = Poller::new(one_rom, rings);
    poller.run(&stop, &mut |_| {}).await.unwrap();
}

/// Typed input is queued up to the ring's free bytes. A full ring times out
/// as a full serial port does.
#[test]
fn input_is_queued_up_to_the_rings_room() {
    let input = Input::new(3);
    assert_eq!(input.take(b"abcde").unwrap(), 3);
    assert_eq!(input.take(b"de").unwrap_err().kind(), ErrorKind::TimedOut);
    input.sent(2, 1);
    assert_eq!(input.queued(), b"c");
    assert_eq!(input.take(b"de").unwrap_err().kind(), ErrorKind::TimedOut);
    input.sent(1, 2);
    assert_eq!(input.take(b"de").unwrap(), 2);
    input.close();
    assert_eq!(input.take(b"f").unwrap_err().kind(), ErrorKind::TimedOut);

    let mut writer = RingWriter { input: None };
    assert_eq!(writer.write(b"discarded").unwrap(), 9);
}

#[test]
fn the_reader_times_out_and_ends_with_the_poller() {
    let (output, received) = mpsc::channel();
    let mut reader = RingReader {
        output: received,
        pending: Vec::new(),
    };
    let mut buf = [0u8; 4];
    assert_eq!(
        reader.read(&mut buf).unwrap_err().kind(),
        ErrorKind::TimedOut
    );
    output.send(b"hello".to_vec()).unwrap();
    assert_eq!(reader.read(&mut buf).unwrap(), 4);
    drop(output);
    assert_eq!(reader.read(&mut buf).unwrap(), 1);
    assert_eq!(reader.read(&mut buf).unwrap(), 0);
}

#[test]
fn the_unread_bytes_split_where_they_wrap() {
    let ring = |write, read| Ring {
        buffer: 0x2000_0000,
        size: 16,
        write,
        read,
    };
    let spans = |r: Ring| r.spans(r.read, r.pending());
    assert_eq!(spans(ring(10, 4)), vec![(4, 6)]);
    assert_eq!(spans(ring(10, 10)), vec![]);
    assert_eq!(spans(ring(3, 12)), vec![(12, 4), (0, 3)]);
    assert_eq!(spans(ring(0, 12)), vec![(12, 4)]);
    assert_eq!(ring(3, 4).free(), 0);
    assert_eq!(ring(4, 4).free(), 15);
}

#[cfg(feature = "airfrog")]
mod over_airfrog;
