// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! The poller against airfrog-fake, through airfrog-client and
//! picoboot-airfrog.

use airfrog_client::Airfrog;
use airfrog_fake::awp::{ErrorCode, MessageType};
use airfrog_fake::{Config, Fake, Fault, Record, Target};
use onerom_metadata::{USB_PLUGIN_PID, USB_PLUGIN_VID};
use picoboot::cmd::PicobootStatus;

use super::*;

const UP0: u32 = CB + 0x100;
const UP0_SIZE: u32 = 32;
const DOWN0: u32 = CB + 0x180;
const DOWN0_SIZE: u32 = 16;
const LOGGED: &[u8] = b"One ROM v0.8.2 boot\n";

/// The control block and both rings, written in one PICOBOOT WRITE. up[0]
/// holds [`LOGGED`].
fn control_block() -> Vec<u8> {
    let mut memory = FakeOneRom::new().memory;
    set_ring(&mut memory, 0, UP0, UP0_SIZE);
    set_offsets(&mut memory, 0, LOGGED.len() as u32, 0);
    put(&mut memory, UP0, LOGGED);
    set_ring(&mut memory, DOWN, DOWN0, DOWN0_SIZE);
    get(&memory, CB, 0x200)
}

/// Runs a console on serial port 1 against a fake Airfrog with `config`,
/// typing `typed`. Returns the output, whether the poller stopped without
/// being told, and what the fake recorded.
async fn console(config: Config, typed: &[u8]) -> (Vec<u8>, bool, Record) {
    let fake = Fake::start(Config {
        target: Target::one_rom_running(),
        ..config
    });
    let airfrog = Airfrog::connect(fake.host(), None).await.unwrap();
    let device = Device::new(
        USB_PLUGIN_VID,
        USB_PLUGIN_PID,
        None,
        Link::Airfrog(airfrog.clone()),
    );

    let mut picoboot = get_picoboot(&device, false).await.unwrap();
    connection(&mut picoboot)
        .write(CB, &control_block())
        .await
        .unwrap();
    drop(picoboot);

    let RingPort {
        mut reader,
        mut writer,
        poller,
    } = open_at(&device, CB, Port::Serial(1)).await.unwrap();
    assert_eq!(writer.write(typed).unwrap(), typed.len());

    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let reading = tokio::task::spawn_blocking(move || {
        let mut output = Vec::new();
        let mut buf = [0u8; 64];
        while output.len() < LOGGED.len() {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => output.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == ErrorKind::TimedOut => {}
                Err(e) => panic!("{e}"),
            }
        }
        if output.len() == LOGGED.len() {
            stopping.store(true, Ordering::Relaxed);
        }
        output
    });
    poller
        .run(&stop, |extension| panic!("busy {extension}"))
        .await
        .unwrap();
    let ended = !stop.swap(true, Ordering::Relaxed);
    let output = reading.await.unwrap();
    drop((device, airfrog));
    (output, ended, fake.finish())
}

fn record_u32(record: &Record, address: u32) -> u32 {
    u32::from_le_bytes(record.flash(address, 4).try_into().unwrap())
}

fn claims(record: &Record) -> usize {
    record
        .kinds()
        .iter()
        .filter(|&&k| k == MessageType::CLAIM.0)
        .count()
}

#[tokio::test]
async fn output_and_input_move_through_airfrog() {
    let (output, ended, record) = console(Config::default(), b"LOAD").await;
    assert_eq!(output, LOGGED);
    assert!(!ended);
    assert!(record.closes.is_empty(), "{:?}", record.closes);
    assert_eq!(
        record_u32(&record, desc(0) + RTT_DESC_READ_OFFSET),
        LOGGED.len() as u32
    );
    assert_eq!(record_u32(&record, desc(DOWN) + RTT_DESC_WRITE_OFFSET), 4);
    assert_eq!(record.flash(DOWN0, 4), b"LOAD");
    // The setup's claim, then the console's, released as it ends.
    assert_eq!(claims(&record), 2);
    assert_eq!(record.kinds().last(), Some(&MessageType::RELEASE.0));
}

/// PICOBOOT commands: the setup's WRITE, the open's two READs, then the first
/// poll's descriptor READ and output READ.
const FIRST_OUTPUT_READ: usize = 4;

#[tokio::test]
async fn a_command_failing_with_invalid_state_is_retried_after_a_second() {
    let started = Instant::now();
    let config = Config {
        faults: vec![(
            FIRST_OUTPUT_READ,
            Fault::Status(PicobootStatus::InvalidState as u32),
        )],
        ..Config::default()
    };
    let (output, ended, record) = console(config, b"").await;
    assert_eq!(output, LOGGED);
    assert!(!ended);
    assert!(record.closes.is_empty(), "{:?}", record.closes);
    assert!(started.elapsed() >= RETRY);
}

/// Airfrog ends the claim 10 s after the last command. The next command
/// fails with NOT_CLAIMED and airfrog-client claims again.
#[tokio::test]
async fn the_claim_is_taken_again_after_not_claimed() {
    let config = Config {
        claim_ends_before: Some(FIRST_OUTPUT_READ),
        ..Config::default()
    };
    let (output, ended, record) = console(config, b"").await;
    assert_eq!(output, LOGGED);
    assert!(!ended);
    assert_eq!(claims(&record), 3);
}

/// One ROM resetting removes PICOBOOT_ORICP from TARGET.
#[tokio::test]
async fn the_console_ends_when_airfrog_no_longer_reaches_one_rom() {
    // CLAIM, WRITE and RELEASE for the setup, then CLAIM, the open's two
    // READs and the first poll's descriptor READ.
    let config = Config {
        change_target_after: Some((6, Target::identifying())),
        ..Config::default()
    };
    let (output, ended, record) = console(config, b"").await;
    assert!(output.is_empty());
    assert!(ended);
    assert!(record.closes.is_empty(), "{:?}", record.closes);
}

/// A poll in progress when One ROM resets fails before Airfrog's TARGET
/// reports the reset.
#[tokio::test]
async fn a_failed_command_followed_by_one_rom_resetting_ends_the_console() {
    // The setup's CLAIM, WRITE and RELEASE, the open's CLAIM and two READs,
    // the first poll's descriptor READ, then its output READ.
    let config = Config {
        faults: vec![(
            FIRST_OUTPUT_READ,
            Fault::Error(ErrorCode::TRANSFER_FAILED.0),
        )],
        change_target_after: Some((7, Target::identifying())),
        ..Config::default()
    };
    let (output, ended, record) = console(config, b"").await;
    assert!(output.is_empty());
    assert!(ended);
    assert!(record.closes.is_empty(), "{:?}", record.closes);
}

/// `monitor log` leaves `stop` clear when One ROM disconnects, so it
/// displays that One ROM disconnected rather than that it was stopped.
#[tokio::test]
async fn the_log_ends_without_stop_when_one_rom_disconnects() {
    // CLAIM, WRITE and RELEASE for the setup, then CLAIM, the open's two
    // READs, the first poll's descriptor READ, output READ and release WRITE.
    let fake = Fake::start(Config {
        target: Target::one_rom_running(),
        change_target_after: Some((9, Target::identifying())),
        ..Config::default()
    });
    let airfrog = Airfrog::connect(fake.host(), None).await.unwrap();
    let device = Device::new(
        USB_PLUGIN_VID,
        USB_PLUGIN_PID,
        None,
        Link::Airfrog(airfrog.clone()),
    );
    let mut picoboot = get_picoboot(&device, false).await.unwrap();
    connection(&mut picoboot)
        .write(CB, &control_block())
        .await
        .unwrap();
    drop(picoboot);

    let port = open_at(&device, CB, Port::Log { in_up1: false })
        .await
        .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let copied = copy(port, None, &stop).await.unwrap();
    assert_eq!(copied, LOGGED.len() as u64);
    assert!(!stop.load(Ordering::Relaxed));
    drop((device, airfrog));
    assert!(fake.finish().closes.is_empty());
}
