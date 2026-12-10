// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT licence

//! One ROM Lab - querying a One ROM in the socket over RBCP, and sending it
//! RBCP frames
//!
//! The One ROM under test runs the host-control plugin. Lab is the RBCP host,
//! reading the ROM the One ROM serves.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use onerom_config::hw::Board;
use onerom_metadata::otp::{CommissioningArea, CommissioningInstance};
use onerom_metadata::{
    OTP_COMMISSIONING_AREA_FIRST_ROW, OTP_COMMISSIONING_AREA_LAST_ROW, OTP_STORE_VERSION,
    metadata_key,
};
use onerom_rbcp_host::{
    AsciiField, BootSlot, Bus, Config, Error, ProtocolVersion, Session, command_mode,
};

use crate::rom::RomReader;

/// The longest commissioning instance, the whole commissioning area.
const MAX_INSTANCE_BYTES: usize =
    2 * (OTP_COMMISSIONING_AREA_LAST_ROW - OTP_COMMISSIONING_AREA_FIRST_ROW + 1) as usize;

/// How many times Lab polls the One ROM before it fails.
///
/// A command completed within 45 polls on fire-28-a.
const POLL_LIMIT: u32 = 1_000;

/// What a One ROM reports about itself.
pub struct Identity {
    pub device_type: AsciiField,
    pub device_version: AsciiField,
    pub protocol_version: ProtocolVersion,
    pub boot: BootSlot,
    /// `None` without host-control's Device Info commands.
    pub info: Option<DeviceInfo>,
}

pub struct DeviceInfo {
    /// The firmware's `HW_REV`.
    pub board_type: String,
    /// An `onerom_board_size_t`.
    pub board_size: u32,
    pub chip_id: [u8; 8],
    pub commissioning: Commissioning,
}

pub enum Commissioning {
    No,
    /// A commissioning data version this Lab can't read.
    UnknownVersion(u16),
    Yes(CommissioningInstance),
}

/// The RBCP step that failed, and why.
pub type Failure = (&'static str, onerom_rbcp_host::Error);

struct LabBus<'a> {
    reader: &'a mut RomReader,
    mode: u8,
}

impl Bus for LabBus<'_> {
    fn read(&mut self, addr: u32) -> u8 {
        self.reader.read_byte_cycled(addr as usize, self.mode)
    }
}

/// Queries the One ROM in the socket, then puts back the bytes the query
/// changed in the image it serves.
///
/// `reader` must have had `begin_read(mode)` called.
pub fn query(reader: &mut RomReader, board: Board, mode: u8) -> Result<Identity, Failure> {
    let mut bus = LabBus { reader, mode };
    let mut session = Session::enter(&mut bus, config(board)).map_err(|e| ("enter", e))?;
    let device_type = session
        .get_device_type()
        .map_err(|e| ("GET_DEVICE_TYPE", e))?;
    let device_version = session
        .get_device_version()
        .map_err(|e| ("GET_DEVICE_VERSION", e))?;
    let boot = session
        .get_boot_slot_info()
        .map_err(|e| ("GET_BOOT_SLOT_INFO", e))?;
    let protocol_version = session.protocol_version();
    let info = device_info(&mut session)?;

    session.restore_and_exit().map_err(|e| ("restore", e))?;

    Ok(Identity {
        device_type,
        device_version,
        protocol_version,
        boot,
        info,
    })
}

/// `None` where GET_COMMISSIONING_VERSION fails.
fn device_info<B: Bus>(session: &mut Session<'_, B>) -> Result<Option<DeviceInfo>, Failure> {
    let Ok(version) = session.get_commissioning_version() else {
        return Ok(None);
    };
    let mut board_type = [0u8; 256];
    let len = session
        .get_metadata_str(metadata_key::HW_REV, &mut board_type)
        .map_err(|e| ("GET_METADATA_STR", e))?;
    let board_type = text(&board_type[..len.min(board_type.len())]);
    let board_size = session
        .get_metadata_uint(metadata_key::BOARD_SIZE)
        .map_err(|e| ("GET_METADATA_UINT", e))?;
    let mut chip_id = [0u8; 8];
    let len = session
        .get_metadata_array(metadata_key::CHIP_ID, &mut chip_id)
        .map_err(|e| ("GET_METADATA_ARRAY", e))?;
    if len != chip_id.len() {
        return Err(("GET_METADATA_ARRAY", Error::Failed));
    }
    let commissioning = match version {
        0 => Commissioning::No,
        OTP_STORE_VERSION => Commissioning::Yes(instance(session)?),
        version => Commissioning::UnknownVersion(version),
    };
    Ok(Some(DeviceInfo {
        board_type,
        board_size,
        chip_id,
        commissioning,
    }))
}

/// The current commissioning instance, parsed from its OTP rows.
fn instance<B: Bus>(session: &mut Session<'_, B>) -> Result<CommissioningInstance, Failure> {
    let failed = ("GET_COMMISSIONING_INSTANCE", Error::Failed);
    let mut bytes = vec![0u8; MAX_INSTANCE_BYTES];
    let len = session
        .get_commissioning_instance(&mut bytes)
        .map_err(|e| ("GET_COMMISSIONING_INSTANCE", e))?;
    if len > bytes.len() || len % 2 != 0 {
        return Err(failed);
    }
    let (rows, _) = bytes[..len].as_chunks::<2>();
    let rows: Vec<u16> = rows.iter().map(|&row| u16::from_le_bytes(row)).collect();
    CommissioningArea::parse(&rows)
        .current()
        .cloned()
        .ok_or(failed)
}

/// The RBCP mode `F` sends its frames in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameMode {
    Command,
    Response,
}

/// One of `F`'s frames.
pub enum Frame {
    /// The group, command and arguments. `data` is how many bytes of response
    /// data to read, and `wait` whether to read a response at all.
    Bytes {
        bytes: Vec<u8>,
        data: usize,
        wait: bool,
    },
    /// EXIT_CMD_RESP_RESTORE with the header from before command-response
    /// mode was entered.
    Restore,
}

/// What became of a frame.
pub enum Outcome {
    /// The device reported success, with the response data asked for.
    Ok(Vec<u8>),
    /// The device reported failure.
    Failed,
    /// Nothing was read back.
    Sent,
    /// The device didn't complete the frame. Nothing after it was sent.
    Lost(Error),
}

/// What an `F` exchange did.
pub struct Exchange {
    /// The device's protocol version, where command-response mode was entered.
    pub version: Option<ProtocolVersion>,
    /// Why command-response mode wasn't entered.
    pub enter: Option<Error>,
    /// One for each frame sent, in order.
    pub outcomes: Vec<Outcome>,
}

/// Sends `frames` to the One ROM in the socket in `mode`, in one bus session,
/// with the back-channel `bch_size` bytes.
///
/// `reader` must have had `begin_read(bit_mode)` called.
pub fn send_frames(
    reader: &mut RomReader,
    board: Board,
    bit_mode: u8,
    mode: FrameMode,
    frames: &[Frame],
    bch_size: u16,
) -> Exchange {
    let mut bus = LabBus {
        reader,
        mode: bit_mode,
    };
    let config = Config {
        bch_size,
        ..config(board)
    };
    let mut exchange = Exchange {
        version: None,
        enter: None,
        outcomes: Vec::new(),
    };

    if mode == FrameMode::Command {
        let bytes: Vec<&[u8]> = frames
            .iter()
            .filter_map(|f| match f {
                Frame::Bytes { bytes, .. } => Some(bytes.as_slice()),
                Frame::Restore => None,
            })
            .collect();
        command_mode(&mut bus, config, &bytes);
        exchange.outcomes = bytes.iter().map(|_| Outcome::Sent).collect();
        return exchange;
    }

    let mut session = match Session::enter(&mut bus, config) {
        Ok(session) => session,
        Err(e) => {
            exchange.enter = Some(e);
            return exchange;
        }
    };
    exchange.version = Some(session.protocol_version());
    for frame in frames {
        match frame {
            Frame::Restore => {
                session.restore_header_and_exit();
                exchange.outcomes.push(Outcome::Sent);
                return exchange;
            }
            Frame::Bytes {
                bytes, wait: false, ..
            } => {
                session.send_frame(bytes);
                exchange.outcomes.push(Outcome::Sent);
            }
            Frame::Bytes {
                bytes,
                data,
                wait: true,
            } => {
                let mut data = vec![0u8; *data];
                match session.frame(bytes, &mut data) {
                    Ok(()) => exchange.outcomes.push(Outcome::Ok(data)),
                    Err(Error::Failed) => exchange.outcomes.push(Outcome::Failed),
                    Err(e) => {
                        exchange.outcomes.push(Outcome::Lost(e));
                        break;
                    }
                }
            }
        }
    }
    session.leave_open();
    exchange
}

/// The back-channel's start.
pub fn bch_start(board: Board) -> u32 {
    config(board).bch_start
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Command page 0, with the back-channel on the page above it.
///
/// On a 40-pin board the host-control plugin doesn't observe a ROM's lowest
/// address line - see plugins/user/host-control/README.md.
fn config(board: Board) -> Config {
    let unobserved = u8::from(board.chip_pins() == 40);
    Config {
        command_page: 0,
        bch_start: 0x100 << unobserved,
        bch_size: 32,
        unobserved,
        poll_limit: POLL_LIMIT,
    }
}
