// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! USB device enumeration and transport primitives.
//!
//! Handles discovery of connected One ROM Fire (RP2350) devices via the
//! PICOBOOT protocol.

#[allow(unused_imports)]
use log::{Level, debug, log, warn};
use nusb::DeviceInfo;
use onerom_app::{FlashPlan, FlashStep, LocalOtpAccess};
use onerom_config::mcu::{Rp235xChipId, RpVariant};
use onerom_fw_parser::Parser;
use onerom_metadata::otp::CommissioningArea;
use onerom_metadata::{
    MaybeKnown, OTP_NUM_GPIOS_ROW, OneromBoardSize, USB_BOOTLOADER_PID, USB_BOOTLOADER_VID,
    USB_DPRAM_BASE_ADDR, USB_DPRAM_SIZE, USB_PLUGIN_PID, USB_PLUGIN_VID,
};
use picoboot::cmd::{PicobootStatus, PicobootStatusCmd};
use picoboot::{
    PAGE_SIZE, Picoboot, PicobootCmd, PicobootCmdId, PicobootXCmd, Reader as PicobootReader,
    SECTOR_SIZE, Target, Timeouts, TransportErrorKind,
};
#[cfg(feature = "airfrog")]
use picoboot::{PICOBOOT_PID_RP2350, PICOBOOT_VID};
use picoboot_nusb::{UsbDevice, UsbError};
use std::time::Duration;

#[cfg(feature = "airfrog")]
use crate::airfrog::{Reached, airfrog_error, reached, transport_failure};
use crate::device::{
    FirmwareParseError, Link, board_size, is_bootloader, matches_serial, parse_firmware,
    select_device_by_chip_id,
};
use crate::otp::{Commissioning, PicobootOtp, lab_running, read_otp_board_size};
use crate::picobootx::LedQueryArgs;
pub use crate::picobootx::{
    Caps, GpioEntry, GpioSetArgs, GpioState, GpioUse, LedId, LedState, LedSubCmd, ServeSlotArgs,
    SetLedArgs,
};
use crate::picobootx::{
    GpioQueryArgs, ONEROM_CAPS_LEN, ONEROM_CMD_ARGS_LEN, ONEROM_CMD_GET_CAPS,
    ONEROM_CMD_GPIO_QUERY, ONEROM_CMD_GPIO_SET, ONEROM_CMD_LED_QUERY, ONEROM_CMD_SERVE_SLOT,
    ONEROM_CMD_SET_LED, ONEROM_CMD_SET_STANDBY, ONEROM_FEAT_GPIO_HOLD, ONEROM_FEAT_GPIO_QUERY,
    ONEROM_FEAT_GPIO_SET, ONEROM_FEAT_GPIO_USES, ONEROM_FEAT_LED_ARGS, ONEROM_FEAT_SERVE_SLOT,
    ONEROM_FEAT_STANDBY, ONEROM_LED_STATE_LEN, ONEROM_MAGIC, PICOBOOT_DIR_IN, SetStandbyArgs,
};
use crate::{Device, DeviceState, LIVE_ROM_BASE, LIVE_ROM_MAX_OFFSET, Options};
use crate::{Error, FlashOperation};
#[cfg(feature = "airfrog")]
use airfrog_client::Airfrog;
#[cfg(feature = "airfrog")]
use picoboot::Transport;
#[cfg(feature = "airfrog")]
use picoboot_airfrog::AirfrogTarget;

/// Flash start address on RP2350.
pub const FLASH_BASE: u32 = onerom_metadata::FLASH_CS0_BASE_ADDR;
pub const RAM_BASE: u32 = 0x2000_0000;

pub const DEFAULT_ONEROM_PICOBOOT_TARGETS: [Target; 3] = [
    Target::Rp2350,
    Target::Custom {
        vid: USB_BOOTLOADER_VID,
        pid: USB_BOOTLOADER_PID,
    },
    Target::Custom {
        vid: USB_PLUGIN_VID,
        pid: USB_PLUGIN_PID,
    },
];

/// Why a device found on a scan target could not be read.
///
/// The classification is made on the [`picoboot::Error`] variant, never on its
/// text, so a reworded message in that crate cannot quietly change what the
/// user is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessFailure {
    /// The device could not be opened, or its interface could not be claimed.
    ///
    /// Another program holding the device and this host refusing us permission
    /// fail the same way, and on Linux a missing udev rule is at least as
    /// common as a rival program. The underlying error names the real reason
    /// under `--verbose`.
    NotOpened,

    /// Anything else that stopped the device being read.
    ///
    /// Deliberately says nothing about whose fault it was. A failed transfer
    /// on this host reports the same status whether the device stayed silent
    /// or the host never got the request onto the wire, so naming the device
    /// as the culprit would be a guess dressed up as a finding.
    Unreadable,

    /// One ROM failed a command because another of its PICOBOOT interfaces
    /// had one in progress.
    InUse,
}

impl std::fmt::Display for AccessFailure {
    /// The phrase that goes in the middle of the sentence the user reads, so
    /// it has to read as a verb applied to "Device ...".
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotOpened => write!(f, "could not be opened"),
            Self::Unreadable => write!(f, "could not be read"),
            Self::InUse => write!(f, "is in use over another connection"),
        }
    }
}

/// A failed attempt to read a device: what class of failure it was, and the
/// underlying error's own words for `--verbose`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{detail}")]
pub struct AccessError {
    /// Which of the two things the user is told happened.
    pub failure: AccessFailure,

    /// The underlying error, shown only behind `--verbose`.
    pub detail: String,
}

impl AccessError {
    /// Classify a picoboot failure into the two classes the user is told
    /// about.
    ///
    /// Every unlisted variant is "could not be read", which is the honest
    /// answer for a failure this layer has nothing more specific to say about.
    #[allow(clippy::wildcard_enum_match_arm)]
    pub(crate) fn classify(e: &picoboot::Error) -> AccessFailure {
        match e {
            // The transport couldn't open or claim the device.  It didn't get
            // as far as speaking PICOBOOT, and can't tell a rival program from
            // a permissions problem.
            picoboot::Error::Transport(t) if t.kind() == TransportErrorKind::Access => {
                AccessFailure::NotOpened
            }
            picoboot::Error::PicobootCmdFailure(_, status) if in_use(Some(status)) => {
                AccessFailure::InUse
            }
            _ => AccessFailure::Unreadable,
        }
    }

    /// Build from a picoboot error, keeping both its class and its words.
    fn from_picoboot(e: picoboot::Error) -> Self {
        Self {
            failure: Self::classify(&e),
            detail: e.to_string(),
        }
    }

    /// Build from a failure that reached us as text alone, with no variant
    /// left to classify.
    fn unreadable(detail: String) -> Self {
        Self {
            failure: AccessFailure::Unreadable,
            detail,
        }
    }
}

/// A device on a scan target that could not be read, and why.
///
/// The USB identity is copied out of the [`Device`] rather than the device
/// being kept: the report is written after the enumeration loop, once the scan
/// knows whether it found anything else.
pub(crate) struct SkippedDevice {
    error: AccessError,
    serial: Option<String>,
    vid: u16,
    pid: u16,
    bus_id: String,
    address: u8,
}

impl SkippedDevice {
    fn new(device: &Device, info: &DeviceInfo, error: AccessError) -> Self {
        Self {
            error,
            serial: device.serial.clone(),
            vid: device.vid,
            pid: device.pid,
            bus_id: info.bus_id().to_owned(),
            address: info.device_address(),
        }
    }

    fn vid_pid(&self) -> String {
        format!("{:04x}:{:04x}", self.vid, self.pid)
    }

    /// The single line the user reads.
    ///
    /// Not "One ROM device": the default scan targets include the raw RP2350
    /// BOOTSEL VID/PID and `--vid-pid` points the CLI at whatever the user
    /// names, so a device that never answered could be anything.
    ///
    /// A device presenting no USB serial is named by its address instead, so
    /// the message always identifies something the user can go and find.
    fn message(&self) -> String {
        match self.serial.as_deref() {
            Some(serial) => format!(
                "Device with serial {serial} {} - ignored",
                self.error.failure
            ),
            None => format!(
                "Device {} at address {} on bus {} {} - ignored",
                self.vid_pid(),
                self.address,
                self.bus_id,
                self.error.failure
            ),
        }
    }

    /// The message, plus the USB identity and the underlying error on their
    /// own indented lines when `--verbose` is set.
    ///
    /// The identity gets a line to itself rather than going inline: nusb's bus
    /// id is `01` on macOS and Linux but a location path like
    /// `PCIROOT(0)#PCI(0201)#PCI(0000)#USBROOT(0)` on Windows, which would
    /// wreck a one-line sentence.
    fn report(&self, verbose: bool) -> String {
        let mut out = self.message();
        if verbose {
            out.push_str(&format!(
                "\n  {}, address {}, bus {}\n  {}",
                self.vid_pid(),
                self.address,
                self.bus_id,
                self.error.detail
            ));
        }
        out
    }
}

/// The level a skipped device is reported at.
///
/// A device that could not be read is only ever the answer to "where is my One
/// ROM?" when the scan listed nothing at all, so it warns then and is a note
/// otherwise.
fn skip_level(found_any: bool) -> Level {
    if found_any { Level::Info } else { Level::Warn }
}

/// Whether an enumerated device belongs in the scan's results.
///
/// `answered` is whether the device answered PICOBOOT at all. One that
/// answered nothing is left out even under `--unrecognised`, and nothing is
/// lost by that: a bricked One ROM sits in the RP2350 bootloader and answers
/// PICOBOOT fine, while a device that answers nothing cannot be programmed
/// anyway. Including it would let `onerom program --unrecognised` pick a
/// wedged device that is not a One ROM at all.
fn include_device(answered: bool, recognised: bool, unrecognised: bool) -> bool {
    answered && (recognised || unrecognised)
}

/// Enumerate all connected One ROM Fire (RP2350) devices.
///
/// Returns an empty Vec rather than an error if no devices are found. A device
/// on a scan target that could not be read is left out and reported after the
/// loop, at a level that depends on whether anything else was found.
pub async fn enumerate_devices(options: &Options) -> Result<Vec<Device>, Error> {
    enumerate_devices_and_skipped(options, None)
        .await
        .map(|(devices, _)| devices)
}

/// [`enumerate_devices`], plus the devices that could not be read.
///
/// `serial` is a [`matches_serial`] pattern. USB devices that don't match it
/// aren't opened, so other processes can use them.
pub(crate) async fn enumerate_devices_and_skipped(
    options: &Options,
    serial: Option<&str>,
) -> Result<(Vec<Device>, Vec<SkippedDevice>), Error> {
    #[cfg(feature = "airfrog")]
    if let Some(airfrog) = &options.airfrog {
        return Ok((enumerate_airfrog(airfrog, options).await?, Vec::new()));
    }

    // Create the list of targets to use Picoboot to scan for.  We only use
    // the default RP2350 if no custom VID/PID pairs were provided.
    let targets: Vec<Target> = options
        .vid_pid
        .iter()
        .map(|&(vid, pid)| Target::Custom { vid, pid })
        .collect();
    let targets = if targets.is_empty() {
        DEFAULT_ONEROM_PICOBOOT_TARGETS.to_vec()
    } else {
        targets
    };

    let device_infos = UsbDevice::list(Some(&targets))
        .await
        .map_err(|e| Error::Usb(e.to_string()))?;

    let mut devices = Vec::new();
    let mut skipped: Vec<SkippedDevice> = Vec::new();
    for info in device_infos {
        debug!(
            "Found Fire device: {:04x}:{:04x} bus {} addr {}",
            info.vendor_id(),
            info.product_id(),
            info.bus_id(),
            info.device_address(),
        );
        if serial.is_some_and(|pattern| !matches_serial(info.serial_number(), pattern)) {
            debug!("Not opening device with serial {:?}", info.serial_number());
            continue;
        }

        let mut device = Device::new(
            info.vendor_id(),
            info.product_id(),
            info.serial_number().map(str::to_owned),
            Link::Usb(info.clone()),
        );

        let answered = match read_device_info(&mut device).await {
            Ok(()) => true,
            Err(error) => {
                debug!("Failed to read device info on {device:?}: {error}");
                skipped.push(SkippedDevice::new(&device, &info, error));
                false
            }
        };

        if include_device(answered, device.is_recognised(), options.unrecognised) {
            devices.push(device);
        } else {
            debug!("Excluding device: {device:?}");
        }
    }

    // Reported here rather than inside the loop, because whether a skipped
    // device is the answer to "where is my One ROM?" depends on what the rest
    // of the scan found.
    let level = skip_level(!devices.is_empty());
    for skipped in &skipped {
        log!(level, "{}", skipped.report(options.verbose));
    }

    Ok((devices, skipped))
}

/// The One ROM reached through `airfrog`'s session. It's left out where
/// `include_device()` leaves it out.
#[cfg(feature = "airfrog")]
pub async fn enumerate_airfrog(airfrog: &Airfrog, options: &Options) -> Result<Vec<Device>, Error> {
    let mut target = crate::airfrog::identified(airfrog).await?;
    // Airfrog finds a One ROM built with SWD disabled only through an
    // IDENTIFY that lists it.
    if target.identified() && reached(&target).is_none() {
        debug!("One ROM not found, asking Airfrog to identify it");
        match airfrog
            .identify(
                airfrog_client::IdentifyFlag(0),
                &[airfrog_client::Firmware::ONE_ROM],
            )
            .await
        {
            Ok(results) => debug!("IDENTIFY results {results:?}"),
            Err(e) => debug!("IDENTIFY failed: {e}"),
        }
        target = airfrog.target();
    }
    let (vid, pid) = match reached(&target) {
        Some(Reached::Firmware) => (USB_PLUGIN_VID, USB_PLUGIN_PID),
        Some(Reached::BootRom) => (PICOBOOT_VID, PICOBOOT_PID_RP2350),
        None => return Err(Error::AirfrogNoOneRom(airfrog.host().to_string())),
    };
    let mut device = Device::new(vid, pid, None, Link::Airfrog(airfrog.clone()));
    read_device_info(&mut device)
        .await
        .map_err(|e| Error::Airfrog {
            host: airfrog.host().to_string(),
            reason: match e.failure {
                AccessFailure::InUse => IN_USE.to_string(),
                AccessFailure::NotOpened | AccessFailure::Unreadable => e.detail,
            },
        })?;
    device.serial = Some(match device.serial_override() {
        Some(serial) => serial,
        None => chip_id_serial(&device).await?,
    });

    if include_device(true, device.is_recognised(), options.unrecognised) {
        Ok(vec![device])
    } else {
        debug!("Excluding device: {device:?}");
        Ok(Vec::new())
    }
}

/// The chip ID serial `device` presents over USB without a serial override.
/// It's read from OTP as the USB plugin reads it, and the bootloader presents
/// the same.
#[cfg_attr(not(feature = "airfrog"), allow(dead_code))]
async fn chip_id_serial(device: &Device) -> Result<String, Error> {
    let mut picoboot = get_picoboot(device, false).await?;
    let error = |e| device_error(device, e);
    let conn = picoboot.connect().await.map_err(error)?;
    conn.reset_interface().await.map_err(error)?;
    let rows = conn.otp_read_ecc(0, CHIP_ID_ROWS).await.map_err(error)?;
    Ok(chip_id_text(&rows))
}

/// The OTP rows holding the chip ID, from row 0.
#[cfg_attr(not(feature = "airfrog"), allow(dead_code))]
const CHIP_ID_ROWS: u16 = 4;

/// The chip ID in OTP `rows` as the USB plugin presents it: each row as 4
/// upper-case hex digits, the last row first.
#[cfg_attr(not(feature = "airfrog"), allow(dead_code))]
fn chip_id_text(rows: &[u16]) -> String {
    rows.iter().rev().map(|row| format!("{row:04X}")).collect()
}

/// The error for `--serial` `pattern` where it matches no device that was read.
pub(crate) fn serial_not_found(pattern: &str, skipped: &[SkippedDevice]) -> Error {
    skipped
        .iter()
        .find_map(|device| {
            let serial = device.serial.as_deref()?;
            matches_serial(Some(serial), pattern).then(|| Error::DeviceInaccessible {
                serial: serial.to_string(),
                failure: device.error.failure,
            })
        })
        .unwrap_or_else(|| Error::DeviceNotFound(pattern.to_string()))
}

pub(crate) async fn get_picoboot(device: &Device, long: bool) -> Result<Picoboot, Error> {
    open_picoboot(device, long)
        .await
        .map_err(|e| match &device.link {
            Link::Usb(_) => Error::Usb(e.to_string()),
            #[cfg(feature = "airfrog")]
            Link::Airfrog(airfrog) => transport_failure(airfrog.host(), e),
        })
}

/// Longer than an `onerom monitor log` poll holds the device.
const OPEN_RETRY_LIMIT: Duration = Duration::from_millis(100);

const OPEN_RETRY_INTERVAL: Duration = Duration::from_millis(25);

async fn open_picoboot(device: &Device, long: bool) -> Result<Picoboot, picoboot::Error> {
    let timeout = if long {
        // Flash erase can take a long time, so use a longer timeout for all
        // operations when erase is requested.
        Duration::from_secs(20)
    } else {
        Duration::from_millis(2500)
    };
    debug!("Setting PICOBOOT timeouts to {timeout:?} (long={long})");
    let timeouts = Timeouts {
        endpoint: timeout,
        ..Timeouts::default()
    };

    match &device.link {
        Link::Usb(info) => {
            retry_not_opened(
                || async {
                    let mut picoboot = Picoboot::new(UsbDevice::new(info.clone()).await?)?;
                    picoboot.set_timeouts(timeouts.clone());
                    picoboot.connect().await?;
                    Ok(picoboot)
                },
                AccessError::classify,
            )
            .await
        }
        // A claim held elsewhere is tried again on the same session.
        #[cfg(feature = "airfrog")]
        Link::Airfrog(airfrog) => {
            // Firmware's PICOBOOT answers as it does over USB, with the USB
            // plugin's VID and PID.
            let firmware = Target::Custom {
                vid: device.vid,
                pid: device.pid,
            };
            retry_not_opened(
                || async {
                    let transport = AirfrogTarget::new(airfrog)?;
                    let mut picoboot = match transport.target() {
                        Some(_) => Picoboot::new(transport)?,
                        None => Picoboot::with_target(transport, firmware.clone()),
                    };
                    picoboot.set_timeouts(timeouts.clone());
                    picoboot.connect().await?;
                    Ok(picoboot)
                },
                AccessError::classify,
            )
            .await
        }
    }
}

async fn retry_not_opened<T, E, F>(
    mut attempt: impl FnMut() -> F,
    classify: impl Fn(&E) -> AccessFailure,
) -> Result<T, E>
where
    F: Future<Output = Result<T, E>>,
{
    let deadline = tokio::time::Instant::now() + OPEN_RETRY_LIMIT;
    loop {
        match attempt().await {
            Err(e)
                if classify(&e) == AccessFailure::NotOpened
                    && tokio::time::Instant::now() + OPEN_RETRY_INTERVAL <= deadline =>
            {
                tokio::time::sleep(OPEN_RETRY_INTERVAL).await;
            }
            result => return result,
        }
    }
}

/// RP2350 chip identity and package variant, read from a device via GET_INFO
/// and OTP.
#[derive(Debug, Clone, Copy)]
pub struct ChipInfo {
    /// The device's invariant chip ID.
    pub chip_id: Rp235xChipId,
    /// The package variant: OTP's `NUM_GPIOS` where it holds one, otherwise
    /// [`bootrom_package`](Self::bootrom_package).
    pub package: Option<RpVariant>,
    /// The package variant GET_INFO's `package_sel` reports, present when it's
    /// a recognised value. An A2 stepping RP2350 reports the wrong package
    /// here.
    pub bootrom_package: Option<RpVariant>,
}

/// Read the RP2350 chip ID and package variant via the picoboot `GET_INFO`
/// (`SYS` / `CHIP_INFO`) command, served by both the running picobootx stack
/// and the stock bootrom.
///
/// Connects the supplied handle (if not already connected) and resets the
/// PICOBOOT interface before issuing the command, mirroring the crate's own
/// read/write paths: the stock bootrom can leave the bulk endpoint halted after
/// a prior operation, and without a reset the command write stalls.
///
/// The command args are the packed `pb_get_info_args_t`: `info_type = SYS`
/// (byte 0), three reserved bytes, then the `param0` flags word (`CHIP_INFO`)
/// at byte offset 4. `bCmdSize` is `0x10`. `dTransferLength` must be at least
/// the response size and a multiple of 4 — the stock bootrom STALLs the
/// endpoint if the buffer is too small to hold its reply — so we request 32
/// bytes, a little over the largest response we can receive.
///
/// The response is a self-describing word array: word 0 is the count of words
/// that follow. Since we request only `CHIP_INFO`, its three data words
/// (`package_sel`, `device_id_low`, `device_id_high`) are always the last
/// three of those words. Locating them relative to the count word handles both
/// layouts seen in the field:
///
/// - the stock RP2350 bootrom, and a One ROM running USB plugin v0.3.0 or
///   later, return `[count=4, flags, package_sel, lo, hi]`
/// - a One ROM running an earlier USB plugin returns
///   `[count=3, package_sel, lo, hi]`, omitting the returned-flags word
///
/// `package_sel` yields the bootrom's package variant; an unrecognised value is
/// warned and returned as `None`, without failing the chip-ID read. OTP's
/// `NUM_GPIOS` row is then read for the package, which picotool reads in place
/// of `package_sel` on an A2 stepping RP2350. A failure to read it isn't
/// reported, and the package falls back to `package_sel`'s.
pub async fn read_chip_info(pb: &mut Picoboot) -> Result<ChipInfo, Error> {
    const PB_INFO_SYS: u8 = 0x01;
    const CHIP_INFO_FLAG: u32 = 0x0000_0001;
    const RESP_BYTES: u32 = 32;

    let error = transport_error(pb);
    let conn = pb.connect().await.map_err(&error)?;
    conn.reset_interface().await.map_err(&error)?;

    let mut args = [0u8; 16];
    args[0] = PB_INFO_SYS;
    args[4..8].copy_from_slice(&CHIP_INFO_FLAG.to_le_bytes());
    let cmd = PicobootCmd::new(PicobootCmdId::GetInfo, 0x10, RESP_BYTES, args);

    let resp = match conn.send_cmd(cmd, None).await {
        Ok(resp) => resp,
        Err(e) => {
            let status = conn.get_command_status().await.ok();
            return Err(if usb_in_use(&e, status.as_ref()) {
                Error::Usb(IN_USE.to_string())
            } else {
                error(e)
            });
        }
    };

    let word = |i: usize| u32::from_le_bytes([resp[i], resp[i + 1], resp[i + 2], resp[i + 3]]);

    // Word 0 is the count of words that follow; the three CHIP_INFO data words
    // are the last of them, starting at word `count - 2`. Need the count word
    // plus at least those three data words.
    let count = if resp.len() >= 4 { word(0) as usize } else { 0 };
    if count < 3 || resp.len() < (count + 1) * 4 {
        return Err(Error::Usb(format!(
            "GET_INFO CHIP_INFO response is too short at {} bytes with count {count}",
            resp.len()
        )));
    }
    let data = (count - 2) * 4;
    let package_sel = word(data);
    let bootrom_package = RpVariant::from_package_sel(package_sel);
    if bootrom_package.is_none() {
        warn!("Unrecognised RP2350 package_sel {package_sel:#x} in CHIP_INFO");
    }
    let chip_id = Rp235xChipId::from_chip_info([package_sel, word(data + 4), word(data + 8)]);
    Ok(ChipInfo {
        chip_id,
        package: package(read_num_gpios(pb).await, bootrom_package),
        bootrom_package,
    })
}

/// OTP's `NUM_GPIOS` row on `pb`'s device. `None` where it can't be read.
async fn read_num_gpios(pb: &Picoboot) -> Option<u16> {
    let rows = match PicobootOtp::connect(pb.clone()).await {
        Ok(mut otp) => otp
            .read_ecc(OTP_NUM_GPIOS_ROW, 1)
            .await
            .map_err(Error::from),
        Err(e) => Err(e),
    };
    rows.inspect_err(|e| debug!("Couldn't read NUM_GPIOS from {}: {e}", pb.info()))
        .ok()
        .and_then(|rows| rows.first().copied())
}

/// The package [`ChipInfo::package`] reports: `num_gpios`'s where it holds
/// one, otherwise `bootrom_package`.
fn package(num_gpios: Option<u16>, bootrom_package: Option<RpVariant>) -> Option<RpVariant> {
    num_gpios
        .and_then(RpVariant::from_num_gpios)
        .or(bootrom_package)
}

/// Read a One ROM Fire device's firmware information, commissioning and board
/// size into `device`, via PICOBOOT.
///
/// The failure is classified rather than flattened to a string, because the
/// scan tells the user which of three things happened.
pub async fn read_device_info(device: &mut Device) -> Result<(), AccessError> {
    debug!("Reading firmware information from {FLASH_BASE:#010x} on {device}");

    // Parse the device's flash first, to establish its state and recognition.
    let picoboot = open_picoboot(device, false)
        .await
        .map_err(AccessError::from_picoboot)?;

    let firmware = {
        let mut reader = CheckedReader {
            inner: PicobootReader::new(picoboot)
                .await
                .map_err(AccessError::unreadable)?,
            failed: None,
        };
        let parsed = parse_firmware(&mut reader).await;
        if let Some(detail) = reader.failed {
            let failure = if in_use(reader.inner.last_status()) {
                AccessFailure::InUse
            } else {
                AccessFailure::Unreadable
            };
            return Err(AccessError { failure, detail });
        }
        match parsed {
            Ok(firmware) => Ok(firmware),
            Err(FirmwareParseError::Lab(e)) => return Err(AccessError::unreadable(e)),
            Err(FirmwareParseError::Unrecognised(reasons)) => {
                debug!("Firmware not recognised: {reasons:?}");
                Err(reasons)
            }
        }
    };
    device.set_firmware(firmware);

    // The commissioning data identifies a device's board even where its firmware
    // is for another board or this build doesn't recognise the firmware.
    device.commissioning = Commissioning::read(device).await;

    // Runtime info exists only while One ROM runs, so a stopped board's size
    // comes from OTP. Firmware before 0.8.0 doesn't record the size in runtime
    // info, so on that firmware the size comes from OTP through the USB plugin.
    // A running Lab refuses OTP reads, so its board's size isn't known.
    if !lab_running(device) {
        device.board_size =
            board_size(device.onerom(), async || read_otp_board_size(device).await).await;
    }

    // Read the chip ID - the device's invariant identity - and package variant.
    let (chip_id, rp_variant) = resolve_chip_id(device).await;
    device.chip_id = chip_id;
    device.rp_variant = rp_variant;

    Ok(())
}

/// Reads for the firmware parser, keeping the first read that failed inside
/// One ROM's flash or SRAM. The parser takes any failed read as firmware it
/// can't parse. A read there fails only when the connection does, and a read
/// elsewhere follows a bad pointer in the firmware.
struct CheckedReader<R> {
    inner: R,
    failed: Option<String>,
}

impl<R: onerom_fw_parser::Reader<Error = String> + Send> onerom_fw_parser::Reader
    for CheckedReader<R>
{
    type Error = String;

    async fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), String> {
        let result = self.inner.read(addr, buf).await;
        if let Err(e) = &result
            && in_memory(addr, buf.len())
        {
            self.failed.get_or_insert_with(|| e.clone());
        }
        result
    }

    fn update_base_address(&mut self, new_base: u32) {
        self.inner.update_base_address(new_base);
    }
}

/// The RP2350's flash window and SRAM.
const MEMORY: [(u32, u32); 2] = [
    (FLASH_BASE, FLASH_BASE + 0x0100_0000),
    (RAM_BASE, RAM_BASE + 0x0008_2000),
];

/// Whether `len` bytes from `addr` lie in one of [`MEMORY`]'s regions.
fn in_memory(addr: u32, len: usize) -> bool {
    let end = u64::from(addr) + len as u64;
    MEMORY
        .iter()
        .any(|&(start, stop)| addr >= start && end <= u64::from(stop))
}

/// Whether `status` is One ROM failing a command because another of its
/// PICOBOOT interfaces had one in progress. On One ROM, INVALID_STATE has no
/// other source.
pub(crate) fn in_use(status: Option<&PicobootStatusCmd>) -> bool {
    status.and_then(PicobootStatusCmd::try_status_code) == Some(PicobootStatus::InvalidState)
}

/// The text for One ROM failing a command because another of its PICOBOOT
/// interfaces had one in progress.
pub(crate) const IN_USE: &str = "One ROM is in use over another connection";

/// Whether `e` is a stalled USB transfer. One ROM stalls commands that fail.
fn stalled(e: &picoboot::Error) -> bool {
    let picoboot::Error::Transport(t) = e else {
        return false;
    };
    std::error::Error::source(t)
        .and_then(|source| source.downcast_ref::<UsbError>())
        .is_some_and(|e| matches!(e, UsbError::ReadBulk(..) | UsbError::WriteBulk(..)))
}

/// Whether `e` is One ROM failing a USB command because another of its
/// PICOBOOT interfaces had one in progress. One ROM stalls the transfer, and
/// `status`, read after the failure, says why.
pub(crate) fn usb_in_use(e: &picoboot::Error, status: Option<&PicobootStatusCmd>) -> bool {
    stalled(e) && in_use(status)
}

/// Whether One ROM didn't permit a command. `status` is read after a USB failure.
/// Over Airfrog the status is in `e`.
fn not_permitted(e: &picoboot::Error, status: Option<&PicobootStatusCmd>) -> bool {
    #[allow(clippy::wildcard_enum_match_arm)]
    let status = match e {
        picoboot::Error::PicobootCmdFailure(_, status) => Some(status),
        e if stalled(e) => status,
        _ => None,
    };
    status.and_then(PicobootStatusCmd::try_status_code) == Some(PicobootStatus::NotPermitted)
}

/// The error for a failed flash erase or write. `other` is used unless One ROM
/// didn't permit it.
fn flash_error(
    picoboot: &Picoboot,
    operation: FlashOperation,
    address: u32,
    len: u32,
    e: picoboot::Error,
    other: impl FnOnce(picoboot::Error) -> Error,
) -> Error {
    if not_permitted(&e, picoboot.last_status()) {
        // Airfrog sets the target's USB ID too
        let target = picoboot.target();
        Error::FlashNotPermitted {
            operation,
            address,
            len,
            running: !is_bootloader(target.vid(), target.pid()),
        }
    } else {
        command_error(picoboot, e, other)
    }
}

/// The CLI's error for `e`, a command on `picoboot` that failed. `other` makes
/// it where One ROM wasn't in use.
pub(crate) fn command_error(
    picoboot: &Picoboot,
    e: picoboot::Error,
    other: impl FnOnce(picoboot::Error) -> Error,
) -> Error {
    if usb_in_use(&e, picoboot.last_status()) {
        Error::Usb(IN_USE.to_string())
    } else {
        other(e)
    }
}

/// Reads the board size of the One ROM on `picoboot` by [`board_size`]'s rule.
/// `None` for a running One ROM Lab and where neither runtime info nor OTP can
/// be read.
pub async fn read_board_size(picoboot: &Picoboot) -> Option<MaybeKnown<OneromBoardSize>> {
    let parsed = match PicobootReader::new(picoboot.clone()).await {
        Ok(mut reader) => Some(
            Parser::with_base_flash_address(&mut reader, FLASH_BASE, RAM_BASE)
                .parse_device()
                .await,
        ),
        Err(e) => {
            debug!("Couldn't read the firmware of {}: {e}", picoboot.info());
            None
        }
    };
    let onerom = parsed.as_ref().filter(|parsed| parsed.is_recognised());
    board_size(onerom, async || {
        let size = match PicobootOtp::connect(picoboot.clone()).await {
            Ok(mut otp) => onerom_app::read_board_size(&mut otp)
                .await
                .map_err(Error::from),
            Err(e) => Err(e),
        };
        size.inspect_err(|e| debug!("Couldn't read the board size of {}: {e}", picoboot.info()))
            .ok()
    })
    .await
}

/// Reads the commissioning area of the One ROM on `picoboot`.
pub async fn read_commissioning(picoboot: &Picoboot) -> Result<CommissioningArea, Error> {
    let mut otp = PicobootOtp::connect(picoboot.clone()).await?;
    onerom_app::read_commissioning(&mut otp)
        .await
        .map_err(Error::from)
}

/// Determine a device's RP2350 chip ID and, where available, its package
/// variant.
///
/// The chip ID and package are read directly via GET_INFO, which both the
/// running picobootx stack and the stock bootrom serve. GET_INFO is preferred
/// over the USB serial because a running device may present a serial-number
/// override, whereas the true chip ID never changes. If GET_INFO fails for any
/// reason, fall back to the serial, which is the chip ID in hex whenever the
/// device is not presenting an override (notably in the bootloader). The
/// package variant is only available from GET_INFO, so it is `None` on the
/// serial fallback path.
async fn resolve_chip_id(device: &Device) -> (Option<Rp235xChipId>, Option<RpVariant>) {
    match read_device_chip_info(device).await {
        Ok(info) => (Some(info.chip_id), info.package),
        Err(e) => {
            warn!("GET_INFO failed on {device}, falling back to serial: {e}");
            let chip_id = device
                .serial
                .as_deref()
                .and_then(Rp235xChipId::from_hex_serial);
            (chip_id, None)
        }
    }
}

/// Open a fresh picoboot handle to a discovered device and read its chip info.
pub async fn read_device_chip_info(device: &Device) -> Result<ChipInfo, Error> {
    let mut picoboot = get_picoboot(device, false).await?;
    read_chip_info(&mut picoboot).await
}

/// What state One ROM should be rebooted into
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebootMode {
    /// Do not reboot
    None,
    /// Stopped is bootloader/BOOTSEL mode
    Stopped { msd: bool },
    /// Running is One ROM in byte serving mode
    Running,
}

impl std::fmt::Display for RebootMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RebootMode::None => write!(f, "none (skip reboot)"),
            RebootMode::Stopped { msd: true } => write!(f, "stopped (MSD enabled)"),
            RebootMode::Stopped { msd: false } => write!(f, "stopped"),
            RebootMode::Running => write!(f, "running"),
        }
    }
}
impl TryFrom<RebootMode> for picoboot::RebootType {
    type Error = Error;

    fn try_from(mode: RebootMode) -> Result<Self, Self::Error> {
        match mode {
            RebootMode::Stopped { msd } => Ok(picoboot::RebootType::Bootsel {
                disable_msd: !msd,
                disable_picoboot: false,
            }),
            RebootMode::Running => Ok(picoboot::RebootType::Normal),
            RebootMode::None => Err(Error::NoReboot),
        }
    }
}

/// Arguments for the reboot method
pub struct RebootArgs {
    /// Type of reboot to perform
    pub mode: RebootMode,

    /// Whether to reboot using "fast" mode (i.e. don't wait for USB device
    /// re-enumeration to take place)
    pub fast: bool,

    /// Whether to check that the device is capable of rebooting into running
    /// mode, before attempting to do so.  Not done for the program command,
    /// but is done for the reboot command.
    pub check_usb_can_run: bool,
}

impl RebootArgs {
    pub fn stopped(msd: bool, fast: bool) -> Self {
        Self {
            mode: RebootMode::Stopped { msd },
            fast,
            check_usb_can_run: false,
        }
    }

    pub fn running(fast: bool, check_usb_can_run: bool) -> Self {
        Self {
            mode: RebootMode::Running,
            fast,
            check_usb_can_run,
        }
    }

    pub fn none() -> Self {
        Self {
            mode: RebootMode::None,
            fast: false,
            check_usb_can_run: false,
        }
    }

    pub fn is_none(&self) -> bool {
        self.mode == RebootMode::None
    }
}

/// Reboot the chosen One ROM
pub async fn reboot(device: &Device, args: &RebootArgs, options: &Options) -> Result<(), Error> {
    reboot_within(device, args, options, REBOOT_STATE_WAIT).await
}

/// [`reboot`], waiting up to `wait` for Airfrog to report the new state.
#[cfg_attr(not(feature = "airfrog"), allow(unused_variables))]
async fn reboot_within(
    device: &Device,
    args: &RebootArgs,
    options: &Options,
    wait: Duration,
) -> Result<(), Error> {
    // Check we can actually reboot into running mode if requested
    if args.mode == RebootMode::Running && args.check_usb_can_run && !device.usb_can_run() {
        return Err(Error::NoRebootIntoRunning(device.to_string()));
    }

    let mut picoboot = get_picoboot(device, false).await?;

    // Early return Ok(()) if no reboot requested
    let reboot_type = if let Ok(rt) = args.mode.try_into() {
        rt
    } else {
        debug!("No reboot requested, skipping");
        return Ok(());
    };

    const REBOOT_TIMER: Duration = Duration::from_millis(10);
    debug!("Rebooting device {device} with type {reboot_type:?} and timer {REBOOT_TIMER:?}");
    let result = picoboot.reboot(reboot_type, REBOOT_TIMER).await;
    let status = picoboot.last_status().cloned();
    // The reboot's claim is released before waiting for One ROM.
    drop(picoboot);
    match result {
        Ok(()) => {
            if !args.fast {
                match &device.link {
                    Link::Usb(_) => pause_reenumeration().await,
                    #[cfg(feature = "airfrog")]
                    Link::Airfrog(airfrog) => rebooted(airfrog, args.mode, wait).await?,
                }
            }
            Ok(())
        }
        Err(e) if usb_in_use(&e, status.as_ref()) => Err(Error::Usb(IN_USE.to_string())),
        // One ROM can reset before the host reads its acknowledgement, so the
        // device is rescanned to check it reached the requested mode.
        Err(picoboot::Error::Transport(t)) if t.kind() == TransportErrorKind::AfterSend => {
            let e = picoboot::Error::Transport(t);
            debug!("Reboot acknowledgement not read, rescanning: {e}");
            #[cfg(feature = "airfrog")]
            if let Link::Airfrog(airfrog) = &device.link {
                return match wait_for_reboot(airfrog, args.mode, wait).await {
                    Ok(true) => Ok(()),
                    _ => Err(device_error(device, e)),
                };
            }
            pause_reenumeration().await;
            match select_device_by_chip_id(device.chip_id, options).await {
                Ok(found) if rebooted_into(args.mode, found.state) => Ok(()),
                Ok(found) => {
                    debug!("Device is {} after reboot", found.state);
                    Err(device_error(device, e))
                }
                Err(rescan) => {
                    debug!("Device not found after reboot: {rescan}");
                    Err(device_error(device, e))
                }
            }
        }
        Err(e) => Err(device_error(device, e)),
    }
}

/// How long the CLI waits for Airfrog to report a rebooted One ROM's new
/// TARGET, which follows the boot window and identification.
const REBOOT_STATE_WAIT: Duration = Duration::from_secs(5);

/// What Airfrog reaches on a One ROM rebooted into `mode`.
#[cfg(feature = "airfrog")]
fn rebooted_reached(mode: RebootMode) -> Option<Reached> {
    match mode {
        RebootMode::Stopped { .. } => Some(Reached::BootRom),
        RebootMode::Running => Some(Reached::Firmware),
        RebootMode::None => None,
    }
}

/// Waits up to `timeout` on `airfrog`'s session for the state of a One ROM
/// rebooted into `mode`. Returns whether it arrived.
#[cfg(feature = "airfrog")]
pub(crate) async fn wait_for_reboot(
    airfrog: &Airfrog,
    mode: RebootMode,
    timeout: Duration,
) -> Result<bool, Error> {
    let Some(want) = rebooted_reached(mode) else {
        return Ok(true);
    };
    let error = |e| airfrog_error(airfrog.host(), e);
    let wait = async || {
        airfrog
            .wait_for_target(timeout, |t| reached(t) == Some(want))
            .await
            .map_err(error)
    };
    let mut found = wait().await?;
    // Airfrog finds a One ROM built with SWD disabled only through an
    // IDENTIFY that lists it.
    if found.is_none() && want == Reached::Firmware {
        debug!("One ROM not found running, asking Airfrog to identify it");
        let results = airfrog
            .identify(
                airfrog_client::IdentifyFlag(0),
                &[airfrog_client::Firmware::ONE_ROM],
            )
            .await
            .map_err(error)?;
        debug!("IDENTIFY results {results:?}");
        found = wait().await?;
    }
    debug!("Airfrog reports {:?} after the reboot", airfrog.target());
    Ok(found.is_some())
}

/// Resets the One ROM `airfrog` reaches into its bootloader with RESET, for a
/// One ROM that isn't responding, and waits for Airfrog to report it there.
#[cfg(feature = "airfrog")]
pub async fn bootsel(airfrog: &Airfrog) -> Result<(), Error> {
    bootsel_within(airfrog, REBOOT_STATE_WAIT).await
}

/// [`bootsel`], waiting up to `timeout`.
#[cfg(feature = "airfrog")]
async fn bootsel_within(airfrog: &Airfrog, timeout: Duration) -> Result<(), Error> {
    crate::airfrog::reset_boot(airfrog)
        .await
        .map_err(|e| airfrog_error(airfrog.host(), e))?;
    rebooted(airfrog, RebootMode::Stopped { msd: false }, timeout).await
}

/// Waits up to `timeout` for Airfrog to report One ROM rebooted into `mode`,
/// and fails where it doesn't.
#[cfg(feature = "airfrog")]
async fn rebooted(airfrog: &Airfrog, mode: RebootMode, timeout: Duration) -> Result<(), Error> {
    if wait_for_reboot(airfrog, mode, timeout).await? {
        return Ok(());
    }
    let reason = match mode {
        RebootMode::Running => "One ROM didn't start running",
        RebootMode::Stopped { .. } | RebootMode::None => "One ROM didn't enter its bootloader",
    };
    Err(Error::Airfrog {
        host: airfrog.host().to_string(),
        reason: reason.to_string(),
    })
}

/// Whether a device found in `state` has rebooted into `mode`.
fn rebooted_into(mode: RebootMode, state: DeviceState) -> bool {
    match mode {
        RebootMode::Stopped { .. } => state == DeviceState::Stopped,
        RebootMode::Running => state != DeviceState::Stopped,
        RebootMode::None => false,
    }
}

enum MemoryType {
    /// RP2350 bootrom, never writeable
    BootRom,
    /// RP2350 flash, readable at all times, writeable but only through
    /// specific methods
    Flash,
    /// RP2350 physical SRAM, readable and writeable at all times.
    Ram,
    /// Virtual One ROM addresses that are read write at all times when One
    /// ROM is running
    VirtualRw,
    /// Readable when One ROM is running, never writeable
    RunningRo,
}

// A valid One ROM MCU memory region
struct MemoryRegion {
    _name: &'static str,
    start: u32,
    len: u32,
    // true if only accessible when device is in Running state
    mem_type: MemoryType,
}

impl MemoryRegion {
    const fn new(name: &'static str, start: u32, len: u32, mem_type: MemoryType) -> Self {
        Self {
            _name: name,
            start,
            len,
            mem_type,
        }
    }

    fn contains(&self, address: u32, length: u32) -> bool {
        address >= self.start && length <= self.len && address - self.start <= self.len - length
    }
}

/// The valid regions other than flash. A device's flash is each of its flash
/// chips.
const OTHER_REGIONS: &[MemoryRegion] = &[
    // 520KB of SRAM
    MemoryRegion::new("SRAM", 0x2000_0000, 0x0008_2000, MemoryType::Ram),
    // 32KB of Boot ROM
    MemoryRegion::new("ROM", 0x0000_0000, 0x0000_8000, MemoryType::BootRom),
    MemoryRegion::new(
        "Live ROM Image",
        LIVE_ROM_BASE,
        LIVE_ROM_MAX_OFFSET,
        MemoryType::VirtualRw,
    ),
    MemoryRegion::new(
        "USB DPRAM",
        USB_DPRAM_BASE_ADDR,
        USB_DPRAM_SIZE as u32,
        MemoryType::RunningRo,
    ),
];

pub(crate) fn check_memory_range(
    device: &Device,
    address: u32,
    length: u32,
    write: bool,
    flash_writes_allowed: bool,
) -> Result<(), Error> {
    let chips = device.flash_chips();
    let flash: Vec<MemoryRegion> = [Some(chips.first()), chips.second()]
        .into_iter()
        .flatten()
        .map(|chip| {
            MemoryRegion::new(
                "Flash",
                chip.start,
                chip.end - chip.start,
                MemoryType::Flash,
            )
        })
        .collect();
    for region in flash.iter().chain(OTHER_REGIONS) {
        if region.contains(address, length) {
            return match region.mem_type {
                MemoryType::BootRom => {
                    if write {
                        Err(Error::MemoryNotWriteable)
                    } else {
                        Ok(())
                    }
                }
                MemoryType::Flash => {
                    if !write || flash_writes_allowed {
                        Ok(())
                    } else {
                        Err(Error::MemoryNotWriteable)
                    }
                }
                MemoryType::Ram => Ok(()),
                MemoryType::VirtualRw => {
                    if device.is_running() {
                        Ok(())
                    } else {
                        Err(Error::MemoryDeviceNotRunning)
                    }
                }
                MemoryType::RunningRo => {
                    if write {
                        Err(Error::MemoryNotWriteable)
                    } else if device.is_running() {
                        Ok(())
                    } else {
                        Err(Error::MemoryDeviceNotRunning)
                    }
                }
            };
        }
    }
    Err(Error::InvalidMemoryRange(address, length))
}

/// Bytes per PICOBOOT transfer in a memory read.
///
/// The endpoint timeout set in [`open_picoboot`] covers a whole transfer, so a
/// large read is split. A running One ROM is read at about 750KB/s. 512KB
/// transfers were no faster.
pub(crate) const READ_CHUNK_BYTES: u32 = 32 * 1024;

/// Read bytes from device memory
pub async fn read_memory(device: &Device, address: u32, length: u32) -> Result<Vec<u8>, Error> {
    check_memory_range(device, address, length, false, false)?;

    let mut picoboot = get_picoboot(device, false).await?;

    let mut data = Vec::with_capacity(length as usize);
    while (data.len() as u32) < length {
        let offset = data.len() as u32;
        let size = (length - offset).min(READ_CHUNK_BYTES);

        let chunk = picoboot
            .read(address + offset, size)
            .await
            .map_err(|e| command_error(&picoboot, e, |e| device_error(device, e)))?;

        if chunk.len() != size as usize {
            return Err(Error::Usb(format!(
                "read {} bytes at {:#010x}, asked for {size}",
                chunk.len(),
                address + offset
            )));
        }

        data.extend_from_slice(&chunk);
    }

    Ok(data)
}

/// Write bytes to device memory.
///
/// Flash writes are not permitted via this path — use the update subcommands
/// for persistent flash writes. SRAM and virtual (live ROM) addresses are
/// both accepted.
pub async fn write_memory(device: &Device, address: u32, data: &[u8]) -> Result<(), Error> {
    check_memory_range(device, address, data.len() as u32, true, false)?;

    let mut picoboot = get_picoboot(device, false).await?;

    let result = picoboot.write(address, data).await;
    result.map_err(|e| command_error(&picoboot, e, |e| device_error(device, e)))
}

/// Writes `image` to RAM at `address` and reboots `device` into it, as a RAM
/// UF2 does: REBOOT2 REBOOT_TYPE_RAM_IMAGE, which searches the image's region
/// of RAM for the image.  `device` must be in its bootloader.
pub async fn run_ram_image(device: &Device, address: u32, image: &[u8]) -> Result<(), Error> {
    write_memory(device, address, image).await?;
    let mut picoboot = get_picoboot(device, false).await?;
    let ram_image = picoboot::RebootType::RamImage {
        start: address,
        size: image.len() as u32,
    };
    let result = picoboot.reboot(ram_image, Duration::from_millis(10)).await;
    result.map_err(|e| command_error(&picoboot, e, |e| device_error(device, e)))
}

/// Runs `plan`'s steps on `device` in order.
///
/// A plan for flash the device doesn't have is refused before anything is
/// erased.
pub async fn flash_program(device: &Device, plan: &FlashPlan<'_>) -> Result<(), Error> {
    for step in plan.steps() {
        let (addr, len) = step_range(step)?;
        check_memory_range(device, addr, len, true, true)?;
    }

    let mut picoboot = get_picoboot(device, true).await?;
    run_flash_plan(&mut picoboot, plan).await
}

/// Runs `plan`'s steps through `picoboot` in order.
///
/// A plan with a step this build doesn't know fails before anything is
/// erased. The steps' addresses aren't checked against the board's flash.
/// Erasing flash can take longer than picoboot's default timeouts allow so set
/// longer ones first.
pub async fn run_flash_plan(picoboot: &mut Picoboot, plan: &FlashPlan<'_>) -> Result<(), Error> {
    for step in plan.steps() {
        step_range(step)?;
    }

    // One connection for every step.
    let error = transport_error(picoboot);
    picoboot.connect().await.map_err(&error)?;
    for step in plan.steps() {
        match *step {
            FlashStep::Erase { addr, len } => erase(picoboot, addr, len).await?,
            FlashStep::Write { addr, data } => {
                let result = picoboot.flash_write(addr, data).await;
                let len = data.len() as u32;
                result.map_err(|e| {
                    flash_error(picoboot, FlashOperation::Write, addr, len, e, &error)
                })?
            }
            _ => return Err(Error::UnknownFlashStep),
        }
    }
    Ok(())
}

/// The address and length of the flash `step` changes.
fn step_range(step: &FlashStep<'_>) -> Result<(u32, u32), Error> {
    match *step {
        FlashStep::Erase { addr, len } => Ok((addr, len)),
        FlashStep::Write { addr, data } => Ok((addr, data.len() as u32)),
        // FlashStep is non_exhaustive.
        _ => Err(Error::UnknownFlashStep),
    }
}

/// Reads `len` bytes of `device`'s flash from `addr`.
///
/// The bootloader reads flash a whole 256-byte page at a time, so the read
/// covers the pages holding the bytes and returns just the bytes.
pub async fn flash_read(device: &Device, addr: u32, len: u32) -> Result<Vec<u8>, Error> {
    check_memory_range(device, addr, len, false, false)?;

    let start = addr - addr % PAGE_SIZE;
    // The range is within a region so this doesn't overflow.
    let end = (addr + len).next_multiple_of(PAGE_SIZE);

    let mut picoboot = get_picoboot(device, false).await?;
    // One connection for every chunk.
    picoboot
        .connect()
        .await
        .map_err(|e| device_error(device, e))?;
    let mut data = Vec::with_capacity((end - start) as usize);
    for chunk in (start..end).step_by(READ_CHUNK_BYTES as usize) {
        let size = (end - chunk).min(READ_CHUNK_BYTES);
        let read = picoboot
            .flash_read(chunk, size)
            .await
            .map_err(|e| command_error(&picoboot, e, |e| device_error(device, e)))?;
        if read.len() != size as usize {
            return Err(Error::Usb(format!(
                "read {} bytes at {chunk:#010x}, asked for {size}",
                read.len()
            )));
        }
        data.extend_from_slice(&read);
    }

    let skip = (addr - start) as usize;
    Ok(data[skip..skip + len as usize].to_vec())
}

/// Erase a region of device flash.
///
/// Both `offset` and `size` are relative to `FLASH_BASE` and must be
/// multiples of 4096 (one flash sector). A second flash chip starts at offset
/// `0x1000000`.
pub async fn flash_erase(device: &Device, offset: u32, size: u32) -> Result<(), Error> {
    if !offset.is_multiple_of(SECTOR_SIZE) {
        return Err(Error::Other(format!(
            "offset {offset:#x} is not sector-aligned (must be a multiple of {SECTOR_SIZE:#x})"
        )));
    }
    if size == 0 || !size.is_multiple_of(SECTOR_SIZE) {
        return Err(Error::Other(format!(
            "size {size:#x} must be a non-zero multiple of {SECTOR_SIZE:#x}"
        )));
    }

    let address = FLASH_BASE + offset;
    check_memory_range(device, address, size, true, true)?;

    let mut picoboot = get_picoboot(device, true).await?;
    picoboot
        .connect()
        .await
        .map_err(|e| device_error(device, e))?;
    erase(&mut picoboot, address, size).await
}

/// Erases `len` bytes of flash from `addr`. Both are whole sectors.
async fn erase(picoboot: &mut Picoboot, addr: u32, len: u32) -> Result<(), Error> {
    let error = transport_error(picoboot);
    let result = picoboot.flash_erase(addr, len).await;
    result.map_err(|e| flash_error(picoboot, FlashOperation::Erase, addr, len, e, &error))
}

/// The CLI's error for `e`, a failure reaching `device`.
pub(crate) fn device_error(device: &Device, e: picoboot::Error) -> Error {
    match &device.link {
        Link::Usb(_) => Error::Usb(e.to_string()),
        #[cfg(feature = "airfrog")]
        Link::Airfrog(airfrog) => transport_failure(airfrog.host(), e),
    }
}

/// The CLI's error for a failure reaching a device through `picoboot`.
/// picoboot's `info()` is `airfrog HOST` for a device behind an Airfrog.
#[cfg(feature = "airfrog")]
pub(crate) fn transport_error(picoboot: &Picoboot) -> impl Fn(picoboot::Error) -> Error + use<> {
    let host = picoboot.info().strip_prefix("airfrog ").map(str::to_string);
    move |e| match &host {
        Some(host) => transport_failure(host, e),
        None => Error::Usb(e.to_string()),
    }
}

/// The CLI's error for a failure reaching a device through `picoboot`.
#[cfg(not(feature = "airfrog"))]
pub(crate) fn transport_error(_picoboot: &Picoboot) -> impl Fn(picoboot::Error) -> Error + use<> {
    |e| Error::Usb(e.to_string())
}

/// Sleep for a short time to allow the device to disconnect and reappear
/// after a reboot.
async fn pause_reenumeration() {
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
}

/// Set the status LED on a One ROM device.
///
/// A plain mode is sent as it always was, in one packet. A request carrying a
/// period or a hold costs a [`get_caps`] first: those bytes are ignored by a
/// plugin that predates them, which would report success and do none of it.
pub async fn set_led(device: &Device, args: SetLedArgs) -> Result<(), Error> {
    if args.needs_led_args() {
        let caps = get_caps(device).await?;
        if !caps.has_feature(ONEROM_FEAT_LED_ARGS) {
            return Err(Error::LedArgsUnsupported(device.to_string()));
        }
    }

    send_onerom_cmd(device, "SET_LED", ONEROM_CMD_SET_LED, 0, args.encode())
        .await
        .map(|_| ())
        // No "too old" arm here, unlike the GPIO commands: SET_LED is the
        // oldest One ROM command there is, so a plugin that does not know it
        // does not know any of them, and blaming GPIO control would mislead.
        .map_err(|failure| cmd_error(device, "SET_LED", failure))
}

/// Set the RGB LED on a One ROM device.
///
/// `caps` must come from [`get_caps`] on the same device. The capability bit is
/// checked here rather than left to the device, because an older plugin does
/// not read the channel byte at all and would run the mode on the status LED.
#[allow(clippy::wildcard_enum_match_arm)]
pub async fn set_rgb(device: &Device, caps: &Caps, args: SetLedArgs) -> Result<(), Error> {
    if !caps.has_feature(ONEROM_FEAT_LED_ARGS) {
        return Err(Error::RgbUnsupported(device.to_string()));
    }

    send_onerom_cmd(device, "SET_LED", ONEROM_CMD_SET_LED, 0, args.encode())
        .await
        .map(|_| ())
        .map_err(|failure| match failure {
            // The device has the engine but this board has no RGB LED.
            CmdFailure::NotFound => Error::RgbAbsent(device.to_string()),
            failure if failure.means_too_old() => Error::RgbUnsupported(device.to_string()),
            failure => cmd_error(device, "SET_LED", failure),
        })
}

/// Whether this board's two LEDs are on the same GPIO, as fire-24-f's are.
///
/// The device does not report this. Each [`led_query`] describes one LED, and
/// the answer is the two GPIOs being equal, so a host asks twice rather than
/// the wire format carrying a field it can derive. `state` is one LED already
/// read, and `other` names the one to compare it against, so a caller that has
/// a state in hand pays for one further query and no more.
///
/// A board whose other LED is absent shares nothing, and a device too old to
/// answer the second query reads the same way: not knowing is reported as not
/// shared, which is what a partly featured device should read as. Any other
/// failure is the caller's to report, since a device that could not be reached
/// has not said the LEDs are unshared - it has said nothing.
pub async fn leds_share_gpio(
    device: &Device,
    state: &LedState,
    other: LedId,
) -> Result<bool, Error> {
    if !state.present {
        return Ok(false);
    }

    match led_query(device, other).await {
        Ok(other) => Ok(other.present && other.gpio == state.gpio),
        Err(Error::LedQueryUnsupported(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Read what one of a One ROM's LEDs is doing.
///
/// No capability check: a plugin that predates the command refuses it, so the
/// refusal is the answer. That is the opposite of [`set_led`]'s extended
/// arguments, which an older plugin accepts and ignores.
///
/// An LED the board does not have still answers, with [`LedState::present`]
/// clear, so a caller can ask about either LED without knowing the board.
#[allow(clippy::wildcard_enum_match_arm)]
pub async fn led_query(device: &Device, led_id: LedId) -> Result<LedState, Error> {
    let args = LedQueryArgs { led_id };

    let data = send_onerom_cmd(
        device,
        "LED_QUERY",
        ONEROM_CMD_LED_QUERY | PICOBOOT_DIR_IN,
        ONEROM_LED_STATE_LEN,
        args.encode(),
    )
    .await
    .map_err(|failure| match failure {
        failure if failure.means_too_old() => Error::LedQueryUnsupported(device.to_string()),
        failure => cmd_error(device, "LED_QUERY", failure),
    })?;

    LedState::decode(&data).map_err(|e| Error::Other(e.to_string()))
}

// ===========================================================================
// One ROM custom picoboot commands: capabilities and GPIO control
// ===========================================================================

/// `bCmdSize` every One ROM custom command carries: all 16 argument bytes.
const ONEROM_CMD_SIZE: u8 = 0x10;

/// Why a One ROM custom picoboot command failed.
///
/// A refusal from the device arrives as a stalled endpoint, which on its own
/// says nothing about the reason. The reason is in the device's command status,
/// which [`send_onerom_cmd`] reads before it lets anything reset the interface.
/// These are the cases the callers must not collapse into one another: a device
/// that has never heard of the command needs the user to update it, a device
/// that refused needs `--force` or a different pin, and a transport failure
/// needs neither.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CmdFailure {
    /// `PB_STATUS_UNKNOWN_CMD` - the device's dispatcher has no case for this
    /// command ID.
    UnknownCmd,

    /// `PB_STATUS_INVALID_CMD_LENGTH` - the device rejected the command's
    /// shape. See [`CmdFailure::classify`] for why this can also mean "too
    /// old".
    InvalidCmdLength,

    /// `PB_STATUS_NOT_PERMITTED` - the device understood the command and
    /// refused it. For `GPIO_SET` this is the firmware's in-use gate.
    NotPermitted,

    /// `PB_STATUS_INVALID_ARG` - the device understood the command and
    /// rejected its arguments.
    InvalidArg,

    /// `PB_STATUS_PRECONDITION_NOT_MET` - the device understood the command
    /// and was not in a state to carry it out. For `GPIO_SET`, every one of the
    /// plugin's bounded-hold entries is occupied by a different GPIO.
    PreconditionNotMet,

    /// `PB_STATUS_NOT_FOUND` - for `SET_LED`, the device has the LED engine
    /// but this board does not have the LED asked for.
    NotFound,

    /// `PB_STATUS_INVALID_DATA` - for `SERVE_SLOT`, the slot's size differs
    /// from the booted slot's.
    InvalidData,

    /// `PB_STATUS_BUFFER_TOO_SMALL` - for `SERVE_SLOT`, One ROM has one RAM
    /// slot and overwriting the image served wasn't allowed.
    BufferTooSmall,

    /// `PB_STATUS_INVALID_STATE` - another of One ROM's PICOBOOT interfaces
    /// had a command in progress.
    InUse,

    /// A USB-level failure, or a status this layer has no specific handling
    /// for. Carries the detail to show the user.
    Transport(String),
}

impl std::fmt::Display for CmdFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownCmd => write!(f, "the device did not recognise the command"),
            Self::InvalidCmdLength => write!(f, "the device rejected the command's length"),
            Self::NotPermitted => write!(f, "the device refused the command"),
            Self::InvalidArg => write!(f, "the device rejected the command's arguments"),
            Self::PreconditionNotMet => write!(
                f,
                "the device is already timing as many GPIO holds as it can"
            ),
            Self::NotFound => write!(f, "the device does not have what was asked for"),
            Self::InvalidData => write!(f, "the device rejected the command's data"),
            Self::BufferTooSmall => write!(f, "the device doesn't have room for the command"),
            Self::InUse => write!(f, "{IN_USE}"),
            Self::Transport(detail) => write!(f, "{detail}"),
        }
    }
}

impl CmdFailure {
    /// Classify a failed command from the device's command status, falling back
    /// to the transport error when no status could be read.
    fn classify(status: Option<PicobootStatus>, detail: String) -> Self {
        match status {
            Some(PicobootStatus::UnknownCmd) => Self::UnknownCmd,
            Some(PicobootStatus::InvalidCmdLength) => Self::InvalidCmdLength,
            Some(PicobootStatus::NotPermitted) => Self::NotPermitted,
            Some(PicobootStatus::InvalidArg) => Self::InvalidArg,
            Some(PicobootStatus::PreconditionNotMet) => Self::PreconditionNotMet,
            Some(PicobootStatus::NotFound) => Self::NotFound,
            Some(PicobootStatus::InvalidData) => Self::InvalidData,
            Some(PicobootStatus::BufferTooSmall) => Self::BufferTooSmall,
            Some(PicobootStatus::InvalidState) => Self::InUse,
            Some(other) => Self::Transport(format!("{detail}\n  Device status: {other:?}")),
            None => Self::Transport(detail),
        }
    }

    /// Whether this failure means the device's USB system plugin predates the
    /// command.
    ///
    /// `UNKNOWN_CMD` is the obvious case - the plugin's dispatcher fell through
    /// to its `default:` arm. `INVALID_CMD_LENGTH` is the same thing for a
    /// command with a data phase: a plugin that predates
    /// `ONEROM_CMD_GET_CAPS` rejects any custom command with a non-zero
    /// `transfer_len` before it ever looks at the command ID, so an old device
    /// answers the capability probe with `INVALID_CMD_LENGTH` rather than
    /// `UNKNOWN_CMD`. Both mean "this device cannot do this"; neither can be
    /// produced by a correctly formed command against a device that can, since
    /// the host fixes `bCmdSize` and `transfer_len` itself.
    fn means_too_old(&self) -> bool {
        matches!(self, Self::UnknownCmd | Self::InvalidCmdLength)
    }
}

/// Render a failure this layer has no more specific error for.
fn cmd_error(device: &Device, label: &str, failure: CmdFailure) -> Error {
    let reason = if failure == CmdFailure::InUse {
        IN_USE.to_string()
    } else {
        format!("One ROM {label} command failed:\n  {failure}")
    };
    match &device.link {
        Link::Usb(_) => Error::Usb(reason),
        #[cfg(feature = "airfrog")]
        Link::Airfrog(airfrog) => Error::Airfrog {
            host: airfrog.host().to_string(),
            reason,
        },
    }
}

/// Send a One ROM custom picoboot command, preserving the device's command
/// status when it fails.
///
/// This drives the [`picoboot::Connection`] directly rather than going through
/// [`Picoboot::send_picobootx_cmd`], and the reason is the error path.
/// `Picoboot::send_picobootx_cmd` responds to a failure by resetting the
/// PICOBOOT interface and then dropping the connection if it was the one that
/// opened it. Both are fatal to diagnosis: the device's `INTERFACE_RESET`
/// handler sets the command status back to `PB_STATUS_OK`, and dropping the
/// connection makes `Connection::get_command_status()` unreachable - and
/// `Connection::reset_interface()` reads the status only to log it. So the
/// status - the only
/// thing that distinguishes "your One ROM is too old" from "the GPIO is in use"
/// from "the cable fell out" - is read here first, and the interface is reset
/// afterwards.
///
/// The interface is reset before sending too, matching what
/// `Picoboot::send_picobootx_cmd` and [`read_chip_info`] do: a previous
/// operation can leave an endpoint halted, and without the reset the command
/// write stalls.
async fn send_onerom_cmd(
    device: &Device,
    label: &str,
    cmd_id: u8,
    transfer_len: u32,
    args: [u8; ONEROM_CMD_ARGS_LEN],
) -> Result<Vec<u8>, CmdFailure> {
    let mut picoboot = get_picoboot(device, false)
        .await
        .map_err(|e| CmdFailure::Transport(e.to_string()))?;
    let conn = picoboot
        .connect()
        .await
        .map_err(|e| CmdFailure::Transport(e.to_string()))?;
    conn.reset_interface()
        .await
        .map_err(|e| CmdFailure::Transport(e.to_string()))?;

    let cmd = PicobootXCmd::new(ONEROM_MAGIC, cmd_id, ONEROM_CMD_SIZE, transfer_len, args);
    debug!("Sending One ROM {label} command (id {cmd_id:#04x}) to {device}");

    match conn.send_picobootx_cmd(cmd, None).await {
        Ok(data) => Ok(data),
        Err(e) => {
            // Read the status before anything resets the interface - the reset
            // control request clears it. A status the host cannot read at all
            // leaves the transport error as the only evidence, which is the
            // right answer for an unplugged device.
            let status = conn
                .get_command_status()
                .await
                .inspect_err(|e| debug!("Could not read command status after failure: {e}"))
                .ok()
                .map(|status| status.get_status_code());
            debug!("One ROM {label} command failed: {e} (status {status:?})");

            // Best effort, so the next command starts from a clean endpoint.
            conn.reset_interface().await.ok();

            Err(CmdFailure::classify(status, e.to_string()))
        }
    }
}

/// Read a One ROM's picobootx extension capabilities.
///
/// This is the probe every GPIO command must make first: it says whether the
/// device supports them at all, and it carries the `num_gpios` those commands
/// are sized from. The device must be running with the USB system plugin - a
/// stopped device is in the bootloader, where there is no One ROM command
/// handler at all.
pub async fn get_caps(device: &Device) -> Result<Caps, Error> {
    read_caps(device, Error::PluginTooOldForGpio).await
}

/// [`get_caps`], with `too_old` making the error for a USB system plugin that
/// predates the command.
async fn read_caps(device: &Device, too_old: fn(String) -> Error) -> Result<Caps, Error> {
    let data = send_onerom_cmd(
        device,
        "GET_CAPS",
        ONEROM_CMD_GET_CAPS | PICOBOOT_DIR_IN,
        ONEROM_CAPS_LEN,
        [0u8; ONEROM_CMD_ARGS_LEN],
    )
    .await
    .map_err(|failure| {
        if failure.means_too_old() {
            too_old(device.to_string())
        } else {
            cmd_error(device, "GET_CAPS", failure)
        }
    })?;

    Ok(Caps::decode(&data)?)
}

/// The picobootx extension minor version [`ONEROM_CMD_SET_STANDBY`] arrived
/// in.
const STANDBY_EXT_MINOR: u8 = 1;

/// Check `caps` for [`ONEROM_CMD_SET_STANDBY`].
///
/// A plugin from before the command has an older extension version. A plugin
/// with the command clears [`ONEROM_FEAT_STANDBY`] where the firmware doesn't
/// support standby.
fn check_standby(caps: &Caps, device: &str) -> Result<(), Error> {
    if caps.ext_minor < STANDBY_EXT_MINOR {
        Err(Error::PluginTooOldForStandby(device.to_string()))
    } else if !caps.has_feature(ONEROM_FEAT_STANDBY) {
        Err(Error::FirmwareTooOldForStandby(device.to_string()))
    } else {
        Ok(())
    }
}

/// Turn standby on or off on a One ROM device.
#[allow(clippy::wildcard_enum_match_arm)]
pub async fn set_standby(device: &Device, standby: bool) -> Result<(), Error> {
    let caps = read_caps(device, Error::PluginTooOldForStandby).await?;
    check_standby(&caps, &device.to_string())?;

    let args = SetStandbyArgs { standby };
    send_onerom_cmd(
        device,
        "SET_STANDBY",
        ONEROM_CMD_SET_STANDBY,
        0,
        args.encode(),
    )
    .await
    .map(|_| ())
    .map_err(|failure| match failure {
        failure if failure.means_too_old() => Error::PluginTooOldForStandby(device.to_string()),
        failure => cmd_error(device, "SET_STANDBY", failure),
    })
}

/// The picobootx extension minor version [`ONEROM_CMD_SERVE_SLOT`] arrived in.
const SERVE_SLOT_EXT_MINOR: u8 = 3;

/// Serve a flash slot while One ROM runs. `args.flash_slot` is the slot as
/// `onerom inspect slots` numbers it.
#[allow(clippy::wildcard_enum_match_arm)]
pub async fn serve_slot(device: &Device, args: ServeSlotArgs) -> Result<(), Error> {
    let name = device.to_string();
    let caps = read_caps(device, Error::PluginTooOldForSlotSwitch).await?;
    if caps.ext_minor < SERVE_SLOT_EXT_MINOR {
        return Err(Error::PluginTooOldForSlotSwitch(name));
    }
    if !caps.has_feature(ONEROM_FEAT_SERVE_SLOT) {
        return Err(Error::FirmwareTooOldForSlotSwitch(name));
    }

    let slot = args.flash_slot;
    send_onerom_cmd(
        device,
        "SERVE_SLOT",
        ONEROM_CMD_SERVE_SLOT,
        0,
        args.encode(),
    )
    .await
    .map(|_| ())
    .map_err(|failure| match failure {
        failure if failure.means_too_old() => Error::PluginTooOldForSlotSwitch(name),
        CmdFailure::NotPermitted => Error::FirmwareTooOldForSlotSwitch(name),
        CmdFailure::InvalidArg => Error::SlotNotServable(slot),
        CmdFailure::PreconditionNotMet => Error::SlotServedDifferently(slot),
        CmdFailure::InvalidData => Error::SlotSizeDiffers(slot),
        CmdFailure::BufferTooSmall => Error::OneRamSlot(slot),
        failure => cmd_error(device, "SERVE_SLOT", failure),
    })
}

/// Check a capability bit before sending the command that needs it.
///
/// A clear bit means the plugin is present but the firmware underneath it is
/// not: the plugin computes these bits at init from which ORA functions it
/// found, so it reports GPIO control unavailable rather than failing the
/// command later.
fn check_feature(caps: &Caps, feature: u32, device: &str) -> Result<(), Error> {
    if caps.has_feature(feature) {
        Ok(())
    } else {
        Err(Error::FirmwareTooOldForGpio(device.to_string()))
    }
}

/// Check a GPIO run against the device's own `num_gpios`.
///
/// 30 on an RP2350A and 48 on an RP2350B, so this is never a constant. Doing it
/// here rather than letting the device reject the command turns an opaque
/// `INVALID_ARG` into a message that says what the device actually has.
fn check_gpio_range(caps: &Caps, first_gpio: u8, count: u8) -> Result<(), Error> {
    debug_assert!(count > 0, "an empty GPIO run should not reach here");
    let past_end = first_gpio as u16 + count as u16;
    if past_end > caps.num_gpios as u16 {
        // Name the highest GPIO asked for, which is the one the device does
        // not have.
        let highest = past_end.saturating_sub(1).min(u8::MAX as u16) as u8;
        return Err(Error::GpioOutOfRange(highest, caps.num_gpios));
    }
    Ok(())
}

/// Drive a GPIO on a One ROM device, optionally for a bounded period.
///
/// `caps` must come from [`get_caps`] on the same device.
///
/// A bounded hold is timed by the device, not by this host: a CLI process that
/// dies between assert and release must not be able to leave a pin latched.
#[allow(clippy::wildcard_enum_match_arm)]
pub async fn gpio_set(device: &Device, caps: &Caps, args: GpioSetArgs) -> Result<(), Error> {
    check_feature(caps, ONEROM_FEAT_GPIO_SET, &device.to_string())?;
    check_gpio_range(caps, args.gpio, 1)?;

    if args.duration_ms != 0 {
        // Refuse rather than silently latch: a device that ignores duration_ms
        // would hold a reset line asserted for ever.
        if !caps.has_feature(ONEROM_FEAT_GPIO_HOLD) {
            return Err(Error::GpioHoldUnsupported(device.to_string()));
        }
        // A device that advertises no bound is left to speak for itself.
        if caps.max_hold_ms != 0 && args.duration_ms > caps.max_hold_ms {
            return Err(Error::GpioHoldTooLong(args.duration_ms, caps.max_hold_ms));
        }
    }

    send_onerom_cmd(device, "GPIO_SET", ONEROM_CMD_GPIO_SET, 0, args.encode())
        .await
        .map(|_| ())
        .map_err(|failure| match failure {
            // The firmware's in-use gate. The caller has already checked the
            // feature bit, so this cannot be the plugin's "ORA function absent"
            // refusal.
            CmdFailure::NotPermitted => Error::GpioInUse(args.gpio),
            CmdFailure::InvalidArg => Error::GpioRejected(args.gpio),
            // Every bounded-hold entry is held by a different GPIO.
            CmdFailure::PreconditionNotMet => Error::GpioHoldLimit,
            failure if failure.means_too_old() => Error::PluginTooOldForGpio(device.to_string()),
            failure => cmd_error(device, "GPIO_SET", failure),
        })
}

/// Read what One ROM is using a run of `count` GPIOs for, starting at
/// `first_gpio`.
///
/// `caps` must come from [`get_caps`] on the same device. A `count` of 0 asks
/// for nothing and returns nothing without touching the device.
#[allow(clippy::wildcard_enum_match_arm)]
pub async fn gpio_query(
    device: &Device,
    caps: &Caps,
    first_gpio: u8,
    count: u8,
) -> Result<Vec<GpioEntry>, Error> {
    check_feature(caps, ONEROM_FEAT_GPIO_QUERY, &device.to_string())?;
    if count == 0 {
        return Ok(Vec::new());
    }
    check_gpio_range(caps, first_gpio, count)?;

    let args = GpioQueryArgs { first_gpio, count };
    let data = send_onerom_cmd(
        device,
        "GPIO_QUERY",
        ONEROM_CMD_GPIO_QUERY | PICOBOOT_DIR_IN,
        args.transfer_len(),
        args.encode(),
    )
    .await
    .map_err(|failure| match failure {
        CmdFailure::InvalidArg => Error::GpioRejected(first_gpio),
        failure if failure.means_too_old() => Error::PluginTooOldForGpio(device.to_string()),
        failure => cmd_error(device, "GPIO_QUERY", failure),
    })?;

    let entries = GpioEntry::decode_all(&data, caps.has_feature(ONEROM_FEAT_GPIO_USES))?;
    if entries.len() != count as usize {
        return Err(Error::PicobootxDecode(format!(
            "GPIO_QUERY returned {} entries for GPIO{first_gpio}, expected {count}",
            entries.len()
        )));
    }
    Ok(entries)
}

/// Read what One ROM is using every one of its GPIOs for.
///
/// The whole device fits in a single command on either RP2350 variant (48
/// GPIOs is 192 bytes, inside picoboot's 256-byte transfer limit).
pub async fn gpio_query_all(device: &Device, caps: &Caps) -> Result<Vec<GpioEntry>, Error> {
    gpio_query(device, caps, 0, caps.num_gpios).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use nusb::transfer::TransferError;
    use picoboot::TransportError;
    use picoboot_nusb::UsbError;

    fn transport(kind: TransportErrorKind, e: UsbError) -> picoboot::Error {
        picoboot::Error::Transport(TransportError::new(kind, e))
    }

    /// Fails every read.
    struct Failing;

    impl onerom_fw_parser::Reader for Failing {
        type Error = String;

        async fn read(&mut self, _addr: u32, _buf: &mut [u8]) -> Result<(), String> {
            Err("Connection timed out".to_string())
        }

        fn update_base_address(&mut self, _new_base: u32) {}
    }

    /// A read that fails in flash or SRAM is the connection's failure, and is
    /// kept.
    #[tokio::test]
    async fn a_failed_read_of_memory_is_kept() {
        use onerom_fw_parser::Reader;
        for addr in [FLASH_BASE, RAM_BASE + 0x0008_1FFC] {
            let mut reader = CheckedReader {
                inner: Failing,
                failed: None,
            };
            let mut buf = [0u8; 4];
            assert!(reader.read(addr, &mut buf).await.is_err());
            assert_eq!(reader.failed.as_deref(), Some("Connection timed out"));
        }
    }

    /// A read that fails outside flash and SRAM follows a bad pointer, so the
    /// firmware is left to be reported as unrecognised.
    #[tokio::test]
    async fn a_failed_read_outside_memory_is_not_kept() {
        use onerom_fw_parser::Reader;
        for addr in [
            0,
            0xFFFF_FFF0,
            RAM_BASE + 0x0008_1FFE,
            FLASH_BASE + 0x0100_0000,
        ] {
            let mut reader = CheckedReader {
                inner: Failing,
                failed: None,
            };
            let mut buf = [0u8; 4];
            assert!(reader.read(addr, &mut buf).await.is_err());
            assert_eq!(reader.failed, None, "{addr:#010x}");
        }
    }

    fn status(code: PicobootStatus) -> PicobootStatusCmd {
        let mut bytes = [0u8; 16];
        bytes[4..8].copy_from_slice(&(code as u32).to_le_bytes());
        PicobootStatusCmd::from(bytes)
    }

    /// A stalled USB transfer is One ROM in use only where its status says so.
    #[test]
    fn a_stall_with_the_lock_status_is_in_use() {
        let stall = transport(
            TransportErrorKind::AfterSend,
            UsbError::ReadBulk(TARGET, TransferError::Stall),
        );
        let lock = status(PicobootStatus::InvalidState);
        assert!(usb_in_use(&stall, Some(&lock)));
        assert!(!usb_in_use(
            &stall,
            Some(&status(PicobootStatus::NotPermitted))
        ));
        assert!(!usb_in_use(&stall, None));
        let other = transport(
            TransportErrorKind::Other,
            UsbError::Reset(TARGET, TransferError::Stall),
        );
        assert!(!usb_in_use(&other, Some(&lock)));
    }

    #[test]
    fn not_permitted_comes_from_the_status() {
        use PicobootStatus::{InvalidState, NotPermitted};
        let stall = transport(
            TransportErrorKind::AfterSend,
            UsbError::ReadBulk(TARGET, TransferError::Stall),
        );
        assert!(not_permitted(&stall, Some(&status(NotPermitted))));
        assert!(!not_permitted(&stall, Some(&status(InvalidState))));
        assert!(!not_permitted(&stall, None));
        let reset = transport(
            TransportErrorKind::Other,
            UsbError::Reset(TARGET, TransferError::Stall),
        );
        assert!(!not_permitted(&reset, Some(&status(NotPermitted))));
        for (code, expected) in [(NotPermitted, true), (InvalidState, false)] {
            let e = picoboot::Error::PicobootCmdFailure(TARGET, status(code));
            assert_eq!(not_permitted(&e, None), expected, "{code:?}");
        }
    }

    /// A fake Airfrog whose One ROM fails `command` with `status`.
    #[cfg(feature = "airfrog")]
    async fn failing_one_rom(
        running: bool,
        command: usize,
        status: PicobootStatus,
    ) -> (airfrog_fake::Fake, Device) {
        let (target, vid, pid) = if running {
            let target = airfrog_fake::Target::one_rom_running();
            (target, USB_PLUGIN_VID, USB_PLUGIN_PID)
        } else {
            let target = airfrog_fake::Target::rp2350_boot_rom();
            (target, PICOBOOT_VID, PICOBOOT_PID_RP2350)
        };
        let fake = airfrog_fake::Fake::start(airfrog_fake::Config {
            target,
            faults: vec![(command, airfrog_fake::Fault::Status(status as u32))],
            ..airfrog_fake::Config::default()
        });
        let airfrog = Airfrog::connect(fake.host(), None).await.unwrap();
        let device = Device::new(vid, pid, None, Link::Airfrog(airfrog));
        (fake, device)
    }

    #[cfg(feature = "airfrog")]
    #[tokio::test]
    async fn an_erase_or_write_one_rom_doesnt_permit_is_reported() {
        use PicobootStatus::{InvalidArg, InvalidState, NotPermitted};
        const OFFSET: u32 = 0x18000;
        let sector = [0; SECTOR_SIZE as usize];
        let plan = FlashPlan::sector(FLASH_BASE + OFFSET, &sector);

        // The sector is erased, then written with its first page last
        let erased = (FlashOperation::Erase, FLASH_BASE + OFFSET, SECTOR_SIZE);
        let written = (
            FlashOperation::Write,
            FLASH_BASE + OFFSET + PAGE_SIZE,
            SECTOR_SIZE - PAGE_SIZE,
        );
        for (running, command, code, expected) in [
            (true, 1, NotPermitted, Some(erased)),
            (true, 3, NotPermitted, Some(written)),
            (false, 1, NotPermitted, Some(erased)),
            (false, 3, NotPermitted, Some(written)),
            (true, 1, InvalidArg, None),
            (true, 3, InvalidState, None),
        ] {
            let (fake, device) = failing_one_rom(running, command, code).await;
            let error = flash_program(&device, &plan).await.unwrap_err();
            let reported = if let Error::FlashNotPermitted {
                operation,
                address,
                len,
                running: reported_running,
            } = error
            {
                assert_eq!(reported_running, running, "{command} {code:?}");
                Some((operation, address, len))
            } else {
                None
            };
            assert_eq!(reported, expected, "{running} {command} {code:?}");
            drop(device);
            fake.finish();
        }

        let (fake, device) = failing_one_rom(true, 1, NotPermitted).await;
        let error = flash_erase(&device, OFFSET, SECTOR_SIZE).await.unwrap_err();
        assert!(
            matches!(
                error,
                Error::FlashNotPermitted {
                    operation: FlashOperation::Erase,
                    running: true,
                    ..
                }
            ),
            "{error:?}"
        );
        drop(device);
        fake.finish();
    }

    /// Quotes the line as it's the only difference between the two errors.
    #[test]
    fn only_a_running_one_rom_is_told_to_stop() {
        for running in [true, false] {
            let error = Error::FlashNotPermitted {
                operation: FlashOperation::Erase,
                address: FLASH_BASE,
                len: SECTOR_SIZE,
                running,
            };
            let text = error.to_string();
            assert_eq!(text.contains("Stop One ROM"), running, "{text}");
        }
    }

    /// Over Airfrog, a failed One ROM command identifies the Airfrog, and One
    /// ROM in use is the whole reason.
    #[cfg(feature = "airfrog")]
    #[tokio::test]
    async fn a_one_rom_command_failure_over_airfrog_names_the_airfrog() {
        let fake = airfrog_fake::Fake::start(airfrog_fake::Config::default());
        let host = fake.host().to_string();
        let airfrog = Airfrog::connect(&host, None).await.unwrap();
        let device = Device::new(0, 0, None, Link::Airfrog(airfrog));

        let failure = CmdFailure::classify(Some(PicobootStatus::InvalidState), "stall".into());
        assert_eq!(failure, CmdFailure::InUse);
        assert_eq!(
            cmd_error(&device, "GPIO_SET", failure).to_string(),
            format!(
                "Hit an error accessing Airfrog {host}:\n  One ROM is in use over another connection"
            )
        );
        assert_eq!(
            cmd_error(&device, "GPIO_SET", CmdFailure::NotPermitted).to_string(),
            format!(
                "Hit an error accessing Airfrog {host}:\n  One ROM GPIO_SET command failed:\n  the device refused the command"
            )
        );
    }

    /// INVALID_STATE is One ROM's lock, and no other status is.
    #[test]
    fn only_invalid_state_is_in_use() {
        assert!(in_use(Some(&status(PicobootStatus::InvalidState))));
        assert!(!in_use(Some(&status(PicobootStatus::NotPermitted))));
        assert!(!in_use(None));
    }

    #[test]
    fn a_lock_failure_over_airfrog_is_in_use() {
        let e = picoboot::Error::PicobootCmdFailure(
            Target::Rp2350,
            status(PicobootStatus::InvalidState),
        );
        assert_eq!(AccessError::classify(&e), AccessFailure::InUse);
    }

    #[test]
    fn a_one_rom_in_use_is_named_by_its_serial() {
        assert_eq!(
            skipped(AccessFailure::InUse, Some("C76B3B8CEA1352A5")).message(),
            "Device with serial C76B3B8CEA1352A5 is in use over another connection - ignored"
        );
        let e = Error::DeviceInaccessible {
            serial: "C76B3B8CEA1352A5".to_string(),
            failure: AccessFailure::InUse,
        };
        assert_eq!(
            e.to_string(),
            "One ROM is in use over another connection: C76B3B8CEA1352A5"
        );
    }

    /// Over Airfrog the rescan after a reboot waits for the TARGET that
    /// reaches the rebooted One ROM.
    #[cfg(feature = "airfrog")]
    #[tokio::test]
    async fn the_rescan_after_a_reboot_waits_for_the_new_state() {
        let fake = airfrog_fake::Fake::start(airfrog_fake::Config::default());
        let airfrog = Airfrog::connect(fake.host(), None).await.unwrap();
        let stopped = RebootMode::Stopped { msd: false };
        let wait = Duration::from_secs(5);
        assert!(wait_for_reboot(&airfrog, stopped, wait).await.unwrap());
        // The boot ROM is still running, so the firmware doesn't arrive in
        // time, before or after IDENTIFY.
        let wait = Duration::from_millis(300);
        assert!(
            !wait_for_reboot(&airfrog, RebootMode::Running, wait)
                .await
                .unwrap()
        );
        drop(airfrog);
        use airfrog_fake::awp::MessageType;
        assert_eq!(
            fake.finish().kinds(),
            [
                MessageType::CLAIM.0,
                MessageType::IDENTIFY.0,
                MessageType::RELEASE.0
            ]
        );
    }

    /// A reboot over Airfrog that Airfrog acknowledges fails where Airfrog
    /// doesn't then report the new state, and succeeds where it does.
    #[cfg(feature = "airfrog")]
    #[tokio::test]
    async fn an_acknowledged_reboot_waits_for_the_new_state() {
        for reboots in [false, true] {
            // One ROM is in the bootloader, and stays there or starts running
            // after the reboot.
            let fake = airfrog_fake::Fake::start(airfrog_fake::Config {
                reboots,
                ..airfrog_fake::Config::default()
            });
            let airfrog = Airfrog::connect(fake.host(), None).await.unwrap();
            let device = Device::new(
                PICOBOOT_VID,
                PICOBOOT_PID_RP2350,
                None,
                Link::Airfrog(airfrog.clone()),
            );
            let options = Options {
                verbose: false,
                log_level: crate::LogLevel::Warn,
                yes: false,
                unrecognised: false,
                device: None,
                vid_pid: Vec::new(),
                airfrog: Some(airfrog),
            };
            let args = RebootArgs::running(false, false);
            let result = reboot_within(&device, &args, &options, Duration::from_millis(300)).await;
            assert_eq!(result.is_ok(), reboots, "{result:?}");
            if let Err(e) = result {
                assert!(matches!(e, Error::Airfrog { .. }), "{e:?}");
            }
            drop((device, options));
            let record = fake.finish();
            assert!(record.closes.is_empty(), "{:?}", record.closes);
            assert!(
                record
                    .kinds()
                    .contains(&airfrog_fake::awp::MessageType::TARGET_CMD.0)
            );
        }
    }

    /// A scan through Airfrog reads the One ROM in its boot ROM through
    /// PICOBOOT_RP2350_SWD and releases the claim afterwards.
    #[cfg(feature = "airfrog")]
    #[tokio::test]
    async fn an_airfrog_scan_reads_the_one_rom() {
        let fake = airfrog_fake::Fake::start(airfrog_fake::Config::default());
        let airfrog = Airfrog::connect(fake.host(), None).await.unwrap();
        let options = Options {
            verbose: false,
            log_level: crate::LogLevel::Warn,
            yes: false,
            unrecognised: true,
            device: None,
            vid_pid: Vec::new(),
            airfrog: Some(airfrog.clone()),
        };
        let devices = enumerate_airfrog(&airfrog, &options).await.unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].state, DeviceState::Stopped);
        drop((devices, options, airfrog));
        let record = fake.finish();
        assert!(record.closes.is_empty(), "{:?}", record.closes);
        let kinds = record.kinds();
        use airfrog_fake::awp::{MessageType, Service};
        assert_eq!(kinds.first(), Some(&MessageType::CLAIM.0));
        assert_eq!(kinds.last(), Some(&MessageType::RELEASE.0));
        assert!(
            record
                .received
                .iter()
                .all(|r| r.kind != MessageType::TARGET_CMD.0
                    || r.service == Service::PICOBOOT_RP2350_SWD.0)
        );
    }

    /// A scan through Airfrog finds a One ROM built with SWD disabled through
    /// IDENTIFY. Found on hardware, where a One ROM that Airfrog identified
    /// over SWD as firmware none failed with "One ROM not responding".
    #[cfg(feature = "airfrog")]
    #[tokio::test]
    async fn an_airfrog_scan_finds_a_one_rom_without_swd_by_identify() {
        use airfrog_fake::Target;
        use airfrog_fake::awp::MessageType;
        let fake = airfrog_fake::Fake::start(airfrog_fake::Config {
            target: Target::nothing(),
            identify_finds: Some(Target::one_rom_running()),
            ..airfrog_fake::Config::default()
        });
        let airfrog = Airfrog::connect(fake.host(), None).await.unwrap();
        let options = Options {
            verbose: false,
            log_level: crate::LogLevel::Warn,
            yes: false,
            unrecognised: true,
            device: None,
            vid_pid: Vec::new(),
            airfrog: Some(airfrog.clone()),
        };
        let result = enumerate_airfrog(&airfrog, &options).await;
        assert!(
            !matches!(result, Err(Error::AirfrogNoOneRom(_))),
            "{result:?}"
        );
        drop((result, options, airfrog));
        let record = fake.finish();
        let identify = record
            .received
            .iter()
            .find(|r| r.kind == MessageType::IDENTIFY.0)
            .expect("an IDENTIFY");
        assert_eq!(identify.fields, [0, 0, 1, 0, 1, 0, 0, 0]);
    }

    /// A scan through Airfrog of a One ROM in use over USB fails with the
    /// in-use message. Found on hardware, where it displayed "PICOBOOT
    /// command failed on 1209:f542: INVALID_STATE".
    #[cfg(feature = "airfrog")]
    #[tokio::test]
    async fn an_airfrog_scan_of_a_one_rom_in_use_says_so() {
        use picoboot::cmd::PicobootStatus;
        let fake = airfrog_fake::Fake::start(airfrog_fake::Config {
            target: airfrog_fake::Target::one_rom_running(),
            faults: vec![(
                0,
                airfrog_fake::Fault::Status(PicobootStatus::InvalidState as u32),
            )],
            ..airfrog_fake::Config::default()
        });
        let airfrog = Airfrog::connect(fake.host(), None).await.unwrap();
        let options = Options {
            verbose: false,
            log_level: crate::LogLevel::Warn,
            yes: false,
            unrecognised: true,
            device: None,
            vid_pid: Vec::new(),
            airfrog: Some(airfrog.clone()),
        };
        let error = enumerate_airfrog(&airfrog, &options).await.unwrap_err();
        assert!(error.to_string().ends_with(IN_USE), "{error}");
        drop((options, airfrog));
        fake.finish();
    }

    /// A One ROM built with SWD disabled is found after a reboot through
    /// IDENTIFY, once the wait for it would time out.
    #[cfg(feature = "airfrog")]
    #[tokio::test]
    async fn a_one_rom_without_swd_is_found_by_identify_after_a_reboot() {
        use airfrog_fake::Target;
        use airfrog_fake::awp::MessageType;
        let fake = airfrog_fake::Fake::start(airfrog_fake::Config {
            running_target: Target::nothing(),
            identify_finds: Some(Target::one_rom_running()),
            ..airfrog_fake::Config::default()
        });
        let airfrog = Airfrog::connect(fake.host(), None).await.unwrap();
        let device = Device::new(
            PICOBOOT_VID,
            PICOBOOT_PID_RP2350,
            None,
            Link::Airfrog(airfrog.clone()),
        );
        let options = Options {
            verbose: false,
            log_level: crate::LogLevel::Warn,
            yes: false,
            unrecognised: false,
            device: None,
            vid_pid: Vec::new(),
            airfrog: Some(airfrog),
        };
        let args = RebootArgs::running(false, false);
        reboot_within(&device, &args, &options, Duration::from_millis(300))
            .await
            .unwrap();
        drop((device, options));
        let record = fake.finish();
        assert!(record.closes.is_empty(), "{:?}", record.closes);
        let identify = record
            .received
            .iter()
            .find(|r| r.kind == MessageType::IDENTIFY.0)
            .expect("an IDENTIFY");
        // Flags 0, and One ROM listed.
        assert_eq!(identify.fields, [0, 0, 1, 0, 1, 0, 0, 0]);
    }

    /// `control reboot --stopped` resets a One ROM that isn't responding with
    /// RESET_BOOT and waits for it to reach the bootloader.
    #[cfg(feature = "airfrog")]
    #[tokio::test]
    async fn a_one_rom_that_isnt_responding_is_reset_into_the_bootloader() {
        use airfrog_fake::awp::{MessageType, Operation, Service};
        // One ROM's firmware is in flash and isn't running.
        let target = airfrog_fake::Target {
            fw_flags: 0,
            services: vec![
                (Service::RESET.0, Operation::ALL.0),
                (Service::GPIO.0, Operation::ALL.0),
            ],
            ..airfrog_fake::Target::one_rom_running()
        };
        let fake = airfrog_fake::Fake::start(airfrog_fake::Config {
            target,
            ..airfrog_fake::Config::default()
        });
        let airfrog = Airfrog::connect(fake.host(), None).await.unwrap();
        bootsel_within(&airfrog, Duration::from_secs(1))
            .await
            .unwrap();
        drop(airfrog);
        let record = fake.finish();
        assert_eq!(
            record.kinds(),
            [
                MessageType::CLAIM.0,
                MessageType::TARGET_CMD.0,
                MessageType::RELEASE.0
            ]
        );
        assert_eq!(record.received[1].operation, Operation::RESET_RESET_BOOT.0);
    }

    /// Without a pin map, so without RESET_BOOT, `control reboot --stopped`
    /// resets One ROM with RESET_PINS on One ROM's pins.
    #[cfg(feature = "airfrog")]
    #[tokio::test]
    async fn without_a_pin_map_one_roms_pins_reset_it_into_the_bootloader() {
        use airfrog_fake::awp::{MessageType, Operation};
        let fake = airfrog_fake::Fake::start(airfrog_fake::Config {
            target: airfrog_fake::Target::nothing(),
            ..airfrog_fake::Config::default()
        });
        let airfrog = Airfrog::connect(fake.host(), None).await.unwrap();
        bootsel_within(&airfrog, Duration::from_secs(1))
            .await
            .unwrap();
        drop(airfrog);
        let record = fake.finish();
        assert_eq!(
            record.kinds(),
            [
                MessageType::CLAIM.0,
                MessageType::TARGET_CMD.0,
                MessageType::RELEASE.0
            ]
        );
        let cmd = &record.received[1];
        assert_eq!(cmd.operation, Operation::RESET_RESET_PINS.0);
        let mut expected = b"J1-4\0\0\0\0".to_vec();
        expected.extend_from_slice(&[1, 0, 20, 0]);
        expected.extend_from_slice(b"J1-6\0\0\0\0");
        expected.extend_from_slice(&[1, 0, 10, 0, 100, 0, 0, 0]);
        assert_eq!(cmd.fields, expected);
    }

    /// The USB plugin formats OTP rows 0 to 3 last row first, in upper case.
    #[test]
    fn the_chip_id_reads_as_the_usb_plugin_presents_it() {
        assert_eq!(
            chip_id_text(&[0x5b6b, 0x2f65, 0x9c23, 0xde3f]),
            "DE3F9C232F655B6B"
        );
    }

    /// The package comes from NUM_GPIOS where it holds one, so an A2 QFN60
    /// whose bootrom reports the QFN80 is an RP235xA. Otherwise it's the
    /// bootrom's.
    #[test]
    fn num_gpios_wins_over_the_bootrom() {
        use RpVariant::{Rp235xA, Rp235xB};
        assert_eq!(package(Some(30), Some(Rp235xB)), Some(Rp235xA));
        assert_eq!(package(Some(48), Some(Rp235xA)), Some(Rp235xB));
        assert_eq!(package(Some(0), Some(Rp235xB)), Some(Rp235xB));
        assert_eq!(package(None, Some(Rp235xA)), Some(Rp235xA));
        assert_eq!(package(None, None), None);
    }

    /// Only a stopped device has rebooted into stopped mode, and any other
    /// into running mode.
    #[test]
    fn a_device_that_is_not_stopped_has_rebooted_into_running() {
        use DeviceState::{Limp, Running, Stopped, Unknown};
        for state in [Running, Limp, Unknown] {
            assert!(rebooted_into(RebootMode::Running, state), "{state}");
            assert!(
                !rebooted_into(RebootMode::Stopped { msd: false }, state),
                "{state}"
            );
        }
        assert!(!rebooted_into(RebootMode::Running, Stopped));
        assert!(rebooted_into(RebootMode::Stopped { msd: true }, Stopped));
        assert!(!rebooted_into(RebootMode::None, Running));
    }

    /// A device that could not be read, with everything but the class fixed,
    /// so a test says only what it is about.
    fn skipped(failure: AccessFailure, serial: Option<&str>) -> SkippedDevice {
        SkippedDevice {
            error: AccessError {
                failure,
                detail: "Failed to reset PICOBOOT interface: 1209:f542".to_string(),
            },
            serial: serial.map(str::to_owned),
            vid: USB_PLUGIN_VID,
            pid: USB_PLUGIN_PID,
            bus_id: "01".to_string(),
            address: 3,
        }
    }

    const TARGET: Target = Target::Custom {
        vid: USB_PLUGIN_VID,
        pid: USB_PLUGIN_PID,
    };

    #[test]
    fn a_failed_transfer_does_not_blame_the_device() {
        // A transfer that failed says nothing about which end failed it, so
        // every one of these reads as "could not be read". This host reports
        // the same status for a silent device and for a request that never
        // reached the wire.
        use TransportErrorKind::{AfterSend, Other};
        for e in [
            transport(Other, UsbError::Reset(TARGET, TransferError::Stall)),
            transport(
                Other,
                UsbError::CommandStatus(TARGET, TransferError::Cancelled),
            ),
            transport(AfterSend, UsbError::ReadBulk(TARGET, TransferError::Stall)),
            transport(Other, UsbError::WriteBulk(TARGET, TransferError::Stall)),
        ] {
            assert_eq!(AccessError::classify(&e), AccessFailure::Unreadable, "{e}");
        }
    }

    #[test]
    fn anything_else_is_reported_as_unreadable() {
        for e in [
            transport(
                TransportErrorKind::Other,
                UsbError::InterfaceNotFound(TARGET),
            ),
            transport(TransportErrorKind::Closed, UsbError::Closed(TARGET)),
            picoboot::Error::PicobootInDataLength(TARGET, 8, 4),
        ] {
            assert_eq!(AccessError::classify(&e), AccessFailure::Unreadable, "{e}");
        }

        // And a failure that arrived as text alone, with no variant left.
        assert_eq!(
            AccessError::unreadable("no words of its own".to_string()).failure,
            AccessFailure::Unreadable
        );
    }

    async fn retry(
        failure: AccessFailure,
        opens_on: Option<u32>,
    ) -> (Result<(), u32>, u32, Duration) {
        let start = tokio::time::Instant::now();
        let mut attempts = 0;
        let result = retry_not_opened(
            || {
                attempts += 1;
                std::future::ready(if Some(attempts) == opens_on {
                    Ok(())
                } else {
                    Err(attempts)
                })
            },
            |_| failure,
        )
        .await;
        (result, attempts, start.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_that_would_not_open_is_retried_until_it_opens() {
        let (result, attempts, elapsed) = retry(AccessFailure::NotOpened, Some(3)).await;
        assert_eq!(result, Ok(()));
        assert_eq!(attempts, 3);
        assert_eq!(elapsed, 2 * OPEN_RETRY_INTERVAL);
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_that_stays_unopened_reports_the_last_failure() {
        let (result, attempts, elapsed) = retry(AccessFailure::NotOpened, None).await;
        let retries =
            u32::try_from(OPEN_RETRY_LIMIT.as_millis() / OPEN_RETRY_INTERVAL.as_millis()).unwrap();
        assert_eq!(attempts, retries + 1);
        assert_eq!(result, Err(attempts));
        assert_eq!(elapsed, OPEN_RETRY_LIMIT);
    }

    #[tokio::test(start_paused = true)]
    async fn other_failures_are_not_retried() {
        let (result, attempts, elapsed) = retry(AccessFailure::Unreadable, Some(2)).await;
        assert_eq!(result, Err(1));
        assert_eq!(attempts, 1);
        assert_eq!(elapsed, Duration::ZERO);
    }

    /// A transport that couldn't open or claim the device reports `Access`.
    #[test]
    fn a_device_the_transport_could_not_get_was_not_opened() {
        let e = transport(
            TransportErrorKind::Access,
            UsbError::InterfaceNotFound(TARGET),
        );
        assert_eq!(AccessError::classify(&e), AccessFailure::NotOpened);
    }

    #[test]
    fn a_device_that_would_not_open_does_not_say_why() {
        assert_eq!(AccessFailure::NotOpened.to_string(), "could not be opened");
        assert_ne!(AccessFailure::NotOpened, AccessFailure::Unreadable);

        // A rival program and a permissions problem look identical here, so
        // the message must not name either.
        let msg = skipped(AccessFailure::NotOpened, Some("A")).message();
        assert!(!msg.contains("another program"), "{msg}");
        assert!(!msg.contains("permission"), "{msg}");
    }

    #[test]
    fn a_skipped_device_is_named_by_its_serial() {
        assert_eq!(
            skipped(AccessFailure::NotOpened, Some("62CD9AE3C0771A7E")).message(),
            "Device with serial 62CD9AE3C0771A7E could not be opened - ignored"
        );
        assert_eq!(
            skipped(AccessFailure::Unreadable, Some("62CD9AE3C0771A7E")).message(),
            "Device with serial 62CD9AE3C0771A7E could not be read - ignored"
        );
    }

    #[test]
    fn a_skipped_device_with_no_serial_is_named_by_its_address() {
        assert_eq!(
            skipped(AccessFailure::NotOpened, None).message(),
            "Device 1209:f542 at address 3 on bus 01 could not be opened - ignored"
        );
        assert_eq!(
            skipped(AccessFailure::Unreadable, None).message(),
            "Device 1209:f542 at address 3 on bus 01 could not be read - ignored"
        );

        // Whichever way it is named, the device is never called a One ROM: the
        // default scan targets include the raw RP2350 BOOTSEL VID/PID.
        for serial in [Some("62CD9AE3C0771A7E"), None] {
            let msg = skipped(AccessFailure::Unreadable, serial).report(true);
            assert!(!msg.contains("One ROM"), "{msg}");
        }
    }

    #[test]
    fn verbose_adds_the_usb_identity_and_the_underlying_error() {
        let device = skipped(AccessFailure::Unreadable, Some("62CD9AE3C0771A7E"));

        // Without --verbose the message stands alone, with no trailing detail.
        assert_eq!(device.report(false), device.message());

        assert_eq!(
            device.report(true),
            "Device with serial 62CD9AE3C0771A7E could not be read - ignored\n  \
             1209:f542, address 3, bus 01\n  \
             Failed to reset PICOBOOT interface: 1209:f542"
        );
    }

    #[test]
    fn a_skipped_device_warns_only_when_nothing_else_was_found() {
        // Nothing else was listed, so this may be the answer to "where is my
        // One ROM?".
        assert_eq!(skip_level(false), Level::Warn);
        // A One ROM was listed, so it is a note.
        assert_eq!(skip_level(true), Level::Info);
    }

    #[test]
    fn a_serial_matching_a_skipped_device_is_inaccessible() {
        let skipped = [
            skipped(AccessFailure::Unreadable, None),
            skipped(AccessFailure::NotOpened, Some("E7E47917A0C2B0CE")),
        ];
        // With a wildcard, the error contains the device's serial.
        for pattern in ["E7E47917A0C2B0CE", "e7e4*"] {
            assert!(matches!(
                serial_not_found(pattern, &skipped),
                Error::DeviceInaccessible { serial, failure: AccessFailure::NotOpened }
                    if serial == "E7E47917A0C2B0CE"
            ));
        }
    }

    #[test]
    fn a_serial_matching_no_skipped_device_is_not_found() {
        let skipped = [skipped(AccessFailure::NotOpened, Some("E7E47917A0C2B0CE"))];
        assert!(matches!(
            serial_not_found("62CD9AE3C0771A7E", &skipped),
            Error::DeviceNotFound(pattern) if pattern == "62CD9AE3C0771A7E"
        ));
        assert!(matches!(
            serial_not_found("62CD9AE3C0771A7E", &[]),
            Error::DeviceNotFound(_)
        ));
    }

    #[test]
    fn a_device_that_never_answered_is_not_a_programming_target() {
        // Recognised: always listed.
        assert!(include_device(true, true, false));
        assert!(include_device(true, true, true));

        // Answered, carries no recognised One ROM firmware: listed only when
        // asked for.
        assert!(!include_device(true, false, false));
        assert!(include_device(true, false, true));

        // Never answered: left out either way, so `program --unrecognised`
        // cannot pick it.
        assert!(!include_device(false, false, false));
        assert!(!include_device(false, false, true));
        assert!(!include_device(false, true, true));
    }

    // The transport itself needs a device, but the classification of a failure
    // - the part that decides what the user is told - is pure.

    #[test]
    fn a_status_that_means_too_old_is_recognised() {
        assert!(CmdFailure::classify(Some(PicobootStatus::UnknownCmd), "e".into()).means_too_old());
        // A plugin that predates GET_CAPS rejects the data phase before it
        // looks at the command ID, so this means "too old" too.
        assert!(
            CmdFailure::classify(Some(PicobootStatus::InvalidCmdLength), "e".into())
                .means_too_old()
        );
    }

    #[test]
    fn a_refusal_is_not_confused_with_being_too_old() {
        let refusal = CmdFailure::classify(Some(PicobootStatus::NotPermitted), "e".into());
        assert_eq!(refusal, CmdFailure::NotPermitted);
        assert!(!refusal.means_too_old());

        let bad_arg = CmdFailure::classify(Some(PicobootStatus::InvalidArg), "e".into());
        assert_eq!(bad_arg, CmdFailure::InvalidArg);
        assert!(!bad_arg.means_too_old());
    }

    #[test]
    fn a_transport_failure_is_not_confused_with_a_refusal() {
        // No status at all: the device never answered.
        let failure = CmdFailure::classify(None, "endpoint timed out".into());
        assert_eq!(
            failure,
            CmdFailure::Transport("endpoint timed out".to_string())
        );
        assert!(!failure.means_too_old());
        assert!(failure.to_string().contains("endpoint timed out"));

        // A status with no specific handling keeps both the transport detail
        // and the status, rather than being reported as a refusal.
        let failure = CmdFailure::classify(Some(PicobootStatus::InvalidAddress), "stalled".into());
        assert!(!failure.means_too_old());
        let msg = failure.to_string();
        assert!(msg.contains("stalled"), "{msg}");
        assert!(msg.contains("InvalidAddress"), "{msg}");
    }

    #[test]
    fn a_gpio_run_is_checked_against_the_devices_own_gpio_count() {
        let a = Caps {
            num_gpios: 30,
            ..Caps::default()
        };
        let b = Caps {
            num_gpios: 48,
            ..Caps::default()
        };

        assert!(check_gpio_range(&a, 29, 1).is_ok());
        assert!(check_gpio_range(&a, 0, 30).is_ok());
        // 30 GPIOs on an RP2350A, so GPIO30 does not exist there even though it
        // does on an RP2350B.
        assert!(check_gpio_range(&a, 30, 1).is_err());
        assert!(check_gpio_range(&a, 0, 48).is_err());
        assert!(check_gpio_range(&b, 30, 1).is_ok());
        assert!(check_gpio_range(&b, 0, 48).is_ok());
        assert!(check_gpio_range(&b, 47, 2).is_err());

        // A device that reported no GPIOs cannot have any driven.
        assert!(check_gpio_range(&Caps::default(), 0, 1).is_err());

        let msg = check_gpio_range(&a, 30, 1).unwrap_err().to_string();
        assert!(msg.contains("GPIO30"), "{msg}");
        assert!(msg.contains("30 GPIOs"), "{msg}");

        // A run that starts inside the device but ends past it names the GPIO
        // the device does not have, not the one it does.
        let msg = check_gpio_range(&a, 0, 48).unwrap_err().to_string();
        assert!(msg.contains("GPIO47"), "{msg}");
    }

    #[test]
    fn a_missing_feature_bit_blames_the_firmware_not_the_plugin() {
        // The plugin answered GET_CAPS, so it is not too old; it reports the
        // GPIO bits clear because the firmware beneath it has no GPIO ORA
        // functions to call.
        let caps = Caps {
            num_gpios: 30,
            features: 0,
            ..Caps::default()
        };
        for feature in [ONEROM_FEAT_GPIO_SET, ONEROM_FEAT_GPIO_QUERY] {
            let msg = check_feature(&caps, feature, "One ROM Fire 24 F")
                .unwrap_err()
                .to_string();
            assert!(msg.contains("firmware"), "{msg}");
            assert!(msg.contains("One ROM Fire 24 F"), "{msg}");
            // Not the plugin's fault, so it must not be blamed.
            assert!(!msg.contains("plugin predates"), "{msg}");
        }

        // And with the bits set, nothing is refused.
        let caps = Caps {
            features: ONEROM_FEAT_GPIO_SET | ONEROM_FEAT_GPIO_QUERY,
            ..caps
        };
        assert!(check_feature(&caps, ONEROM_FEAT_GPIO_SET, "d").is_ok());
        assert!(check_feature(&caps, ONEROM_FEAT_GPIO_QUERY, "d").is_ok());
        assert!(check_feature(&caps, ONEROM_FEAT_GPIO_HOLD, "d").is_err());
    }

    /// Extension 1.0 predates standby whatever its feature bits. From 1.1 the
    /// feature bit is clear where the firmware predates standby.
    #[test]
    fn standby_requires_extension_1_1_and_its_feature_bit() {
        let caps = |ext_minor, features| Caps {
            ext_major: 1,
            ext_minor,
            features,
            ..Caps::default()
        };
        let all = u32::MAX;
        assert!(matches!(
            check_standby(&caps(0, all), "d"),
            Err(Error::PluginTooOldForStandby(_))
        ));
        assert!(matches!(
            check_standby(&caps(1, all & !ONEROM_FEAT_STANDBY), "d"),
            Err(Error::FirmwareTooOldForStandby(_))
        ));
        assert!(check_standby(&caps(1, ONEROM_FEAT_STANDBY), "d").is_ok());
        assert!(check_standby(&caps(2, ONEROM_FEAT_STANDBY), "d").is_ok());
    }
}
