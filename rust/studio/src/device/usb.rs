// Copyright (C) 2025 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Contains device's USB device handling

use dfu_rs::{DEFAULT_USB_TIMEOUT, Device as DfuDevice, DfuType, search_for_dfu};
use futures::future::join_all;
#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};
use nusb::DeviceInfo;
use onerom_cli::Device as OneRom;
use onerom_cli::Error as CliError;
use onerom_cli::Firmware;
use onerom_cli::flash::plan_write;
use onerom_cli::read_back::read_back_picoboot;
use onerom_cli::usb::{
    read_board_size, read_chip_info, read_commissioning, read_device_info, run_flash_plan,
};
use onerom_config::Model;
use onerom_config::hw::Board;
use onerom_config::mcu::{Rp235xChipId, RpVariant};
use onerom_metadata::{USB_BOOTLOADER_PID, USB_BOOTLOADER_VID, USB_PLUGIN_PID, USB_PLUGIN_VID};
use picoboot::{Picoboot, Target, Timeouts};
use picoboot_nusb::UsbDevice;
use std::panic::resume_unwind;
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use crate::app::AppMessage;
use crate::device::probe::FIRE_ONLY;
use crate::device::{
    Address, BoardDetails, Client, Message, UNKNOWN_FLASH_STEP, flash_error, load_error,
    plan_write_error, usb_read_words,
};
use crate::hw::HardwareInfo;
use crate::internal_error;

// Studio can manage:
// - Stock RP2350 MCUs
// - A commissioned One ROM's bootloader
// - One ROM running the system USB plugin
const FIRE_TARGETS: [Target; 3] = [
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

const REBOOT_DELAY: Duration = Duration::from_millis(10);

// The time limit for reading a Fire's board.  A read can only be stopped
// between PICOBOOT transfers.
const BOARD_READ_LIMIT: Duration = Duration::from_secs(1);

/// Retrieve the list of connected USB devices.  Sends
/// Message::UsbDevicesDetected when done.
pub async fn get_usb_device_list_async() -> AppMessage {
    let ice_devices = get_ice_list_async().await;
    let fire_devices = get_fire_list_async().await;
    let mut usb_devices = Vec::new();
    if let Some(devices) = ice_devices {
        usb_devices.extend(devices);
    }
    if let Some(devices) = fire_devices {
        usb_devices.extend(devices);
    }
    Message::UsbDevicesDetected(usb_devices).into()
}

// Use dfu_rs::search_for_dfu to get Ice devices
async fn get_ice_list_async() -> Option<Vec<UsbDeviceType>> {
    match search_for_dfu(DEFAULT_USB_TIMEOUT, Some(DfuType::InternalFlash)).await {
        Ok(devices) => {
            // Turn into UsbDeviceType
            let devices = devices
                .into_iter()
                .filter_map(UsbDeviceType::from_dfu)
                .collect();
            Some(devices)
        }
        Err(e) => {
            warn!("Hit error attempting to detect Ice devices:\n  - {}", e);
            None
        }
    }
}

// Use UsbDevice::list to get Fire devices
async fn get_fire_list_async() -> Option<Vec<UsbDeviceType>> {
    match UsbDevice::list(Some(&FIRE_TARGETS)).await {
        Ok(devices) => {
            let reads = devices.into_iter().map(read_fire_on_own_thread);
            Some(join_all(reads).await.into_iter().flatten().collect())
        }
        Err(e) => {
            warn!("Hit error attempting to detect Fire devices:\n  - {}", e);
            None
        }
    }
}

// The board and the serial the USB list displays for a Fire, from the board
// `onerom scan` shows, whether it's running Lab and the serial.
fn fire_label(
    board: Option<(Board, String)>,
    lab: bool,
    serial: Option<&str>,
) -> (String, Option<String>) {
    let (board, name) = match board {
        Some((board, _)) if lab => {
            let rev = board.name().rsplit_once('-').map_or("", |(_, rev)| rev);
            let name = format!("Lab {} {}", board.chip_pins(), rev.to_uppercase());
            (Some(board), name)
        }
        Some((board, name)) => (Some(board), name),
        None if lab => (None, "Lab".to_string()),
        None => (None, "Fire".to_string()),
    };
    // The EADB01 is listed without one.
    let serial = serial.filter(|_| board != Some(Board::Fire24Eadb01));
    (name, serial.map(str::to_string))
}

// Runs `read_fire()` on a thread of its own.  PICOBOOT transfers block the
// thread they're on, so this is what lets One ROMs be read at once.
async fn read_fire_on_own_thread(info: DeviceInfo) -> Option<UsbDeviceType> {
    let runtime = Handle::current();
    spawn_blocking(move || runtime.block_on(read_fire(info)))
        .await
        .unwrap_or_else(|e| resume_unwind(e.into_panic()))
}

// Reads what the list needs of a Fire.  `None` where it can't be opened.
async fn read_fire(info: DeviceInfo) -> Option<UsbDeviceType> {
    let mut one_rom = OneRom::from_usb(info.clone());
    let serial = info.serial_number().map(str::to_string);

    let (device, mut p) = async {
        let device = UsbDevice::new(info).await?;
        let picoboot = Picoboot::new(device.clone())?;
        Ok::<_, picoboot::Error>((device, picoboot))
    }
    .await
    .inspect_err(|e| {
        warn!("Failed to create Picoboot device: {e}");
    })
    .ok()?;

    // Read the chip identity via GET_INFO (served in both running and
    // bootloader states). On failure we keep the device without a chip ID and
    // reconnect by serial.
    let (chip_id, package) = match read_chip_info(&mut p).await {
        Ok(info) => (Some(info.chip_id), info.package),
        Err(e) => {
            warn!(
                "Failed to read chip info from Fire device ({}): {e}",
                p.info()
            );
            (None, None)
        }
    };
    // Each operation opens its own connection from a copy of this handle and
    // closes it when done.  A kept connection fails once the CLI or another
    // program uses the device.
    p.disconnect();

    // The board is read second, so that a failure leaves the chip ID.  The
    // label uses whatever was read before a failure.
    let read = match timeout(BOARD_READ_LIMIT, read_device_info(&mut one_rom)).await {
        Ok(read) => read.map_err(|e| e.to_string()),
        Err(_) => Err("timed out".to_string()),
    };
    if let Err(e) = read {
        match &serial {
            Some(serial) => warn!("Couldn't read One ROM {serial} board type: {e}"),
            None => warn!("Couldn't read One ROM board type: {e}"),
        }
    }
    let lab = matches!(one_rom.firmware, Some(Firmware::Lab(_)));
    let label = fire_label(one_rom.displayed_board(), lab, serial.as_deref());

    Some(UsbDeviceType::from_picoboot(
        device, p, chip_id, package, label,
    ))
}

/// Retrieve the list of connected USB devices after a delay.  Used to give
/// time for the OS to enumerate devices after a reset.
pub async fn get_usb_device_list_delay(duration: Duration) -> AppMessage {
    tokio::time::sleep(duration).await;
    get_usb_device_list_async().await
}

/// A discovered Fire (RP2350) USB device: the USB device, the picoboot handle
/// built from it, and the chip identity read at enumeration.
#[derive(Debug, Clone)]
pub struct FireDevice {
    device: UsbDevice,
    // Not connected - see get_fire_list_async()
    picoboot: Picoboot,
    chip_id: Option<Rp235xChipId>,
    package: Option<RpVariant>,
    // The board and serial - see fire_label()
    label: (String, Option<String>),
}

impl FireDevice {
    fn new(
        device: UsbDevice,
        picoboot: Picoboot,
        chip_id: Option<Rp235xChipId>,
        package: Option<RpVariant>,
        label: (String, Option<String>),
    ) -> Self {
        Self {
            device,
            picoboot,
            chip_id,
            package,
            label,
        }
    }

    /// The device's invariant chip ID, if it was read at enumeration.
    pub fn chip_id(&self) -> Option<Rp235xChipId> {
        self.chip_id
    }

    /// The device's RP2350 package variant, if it was read at enumeration.
    pub fn package(&self) -> Option<RpVariant> {
        self.package
    }

    pub fn serial_number(&self) -> Option<&str> {
        self.device.device_info().serial_number()
    }

    pub fn vid(&self) -> u16 {
        self.picoboot.target().vid()
    }

    pub fn pid(&self) -> u16 {
        self.picoboot.target().pid()
    }

    pub fn info(&self) -> String {
        self.picoboot.info()
    }
}

/// Identity comparison deliberately ignores `chip_id`, `package` and `label`:
/// they are read at enumeration and can transiently fail, so including them
/// would make two enumerations of the *same* physical device compare unequal
/// and churn presence detection. Two `FireDevice`s are equal iff their USB
/// identity matches.
impl PartialEq for FireDevice {
    fn eq(&self, other: &Self) -> bool {
        self.device == other.device
    }
}

/// A USB device type
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
pub enum UsbDeviceType {
    /// An STM32 bootloader
    Ice(DfuDevice),
    /// An RP2350 bootloader
    Fire(FireDevice),
}

impl std::fmt::Display for UsbDeviceType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.columns() {
            (board, Some(serial)) => write!(f, "{board} {serial}"),
            (board, None) => f.write_str(&board),
        }
    }
}

impl UsbDeviceType {
    /// The USB list's two columns: the board, and the serial where it has one.
    pub fn columns(&self) -> (String, Option<String>) {
        match self {
            UsbDeviceType::Ice(d) => (format!("Ice USB ({})", d.info()), None),
            UsbDeviceType::Fire(fire) => fire.label.clone(),
        }
    }

    pub fn is_run_capable(&self) -> bool {
        matches!(
            self,
            UsbDeviceType::Fire(fire) if fire.vid() == USB_PLUGIN_VID && fire.pid() == USB_PLUGIN_PID
        )
    }

    pub fn from_dfu(dfu_device: DfuDevice) -> Option<Self> {
        match (dfu_device.info().vid, dfu_device.info().pid) {
            (0x0483, 0xDF11) => Some(UsbDeviceType::Ice(dfu_device)),
            _ => None,
        }
    }

    pub fn from_picoboot(
        device: UsbDevice,
        picoboot: Picoboot,
        chip_id: Option<Rp235xChipId>,
        package: Option<RpVariant>,
        label: (String, Option<String>),
    ) -> Self {
        UsbDeviceType::Fire(FireDevice::new(device, picoboot, chip_id, package, label))
    }

    pub fn vid(&self) -> u16 {
        match self {
            UsbDeviceType::Ice(d) => d.info().vid(),
            UsbDeviceType::Fire(fire) => fire.vid(),
        }
    }

    pub fn pid(&self) -> u16 {
        match self {
            UsbDeviceType::Ice(d) => d.info().pid(),
            UsbDeviceType::Fire(fire) => fire.pid(),
        }
    }

    pub fn model(&self) -> Model {
        match self {
            UsbDeviceType::Ice(_) => Model::Ice,
            UsbDeviceType::Fire(_) => Model::Fire,
        }
    }
}

/// Read memory from a device using USB DFU
pub async fn read_async(
    usb_device: UsbDeviceType,
    client: Client,
    _hw_info: HardwareInfo,
    address: Address,
    words: usize,
) -> AppMessage {
    let address = address.abs_from_usb_device(&usb_device);
    let words = usb_read_words(usb_device.model(), words);

    match usb_device {
        UsbDeviceType::Ice(d) => match d.upload(address, words * 4).await {
            Ok(data) => Message::DeviceData(client, data).into(),
            Err(e) => {
                let log = format!(
                    "Failed to read {words} words of memory at {address:#010X} from Ice USB ({}): {e}",
                    d.info(),
                );
                warn!("{log}");
                Message::ReadFailed(client, log).into()
            }
        },
        UsbDeviceType::Fire(mut fire) => {
            match fire.picoboot.read(address, (words * 4) as u32).await {
                Ok(data) => Message::DeviceData(client, data).into(),
                Err(e) => {
                    let log = format!(
                        "Failed to read {words} words of memory at {address:#010X} from Fire USB ({}): {e}",
                        fire.info(),
                    );
                    warn!("{log}");
                    Message::ReadFailed(client, log).into()
                }
            }
        }
    }
}

/// Reads a Fire One ROM back into the config that builds it.  Sends
/// Message::ReadBackResult when done.
pub async fn read_back_async(usb_device: UsbDeviceType, client: Client) -> AppMessage {
    let result = match usb_device {
        UsbDeviceType::Ice(_) => Err(FIRE_ONLY.to_string()),
        UsbDeviceType::Fire(fire) => read_back_picoboot(&fire.picoboot).await.map_err(load_error),
    };
    Message::ReadBackResult(client, result).into()
}

/// Read the board size and commissioned board of a Fire device.  Sends
/// Message::BoardDetailsRead when done.  The details are empty for an Ice
/// device.
pub async fn read_board_details_async(usb_device: UsbDeviceType, client: Client) -> AppMessage {
    let details = match usb_device {
        UsbDeviceType::Ice(_) => BoardDetails::default(),
        UsbDeviceType::Fire(fire) => BoardDetails {
            size: read_board_size(&fire.picoboot).await,
            commissioned: read_commissioned_board(&fire.picoboot).await,
        },
    };
    Message::BoardDetailsRead(client, details).into()
}

// The board the current commissioning instance identifies.  A failed read is
// logged.
async fn read_commissioned_board(picoboot: &Picoboot) -> Option<String> {
    match read_commissioning(picoboot).await {
        Ok(area) => area.current()?.board().map(str::to_string),
        Err(e) => {
            warn!(
                "Failed to read the commissioning area of Fire USB ({}): {e}",
                picoboot.info()
            );
            None
        }
    }
}

/// Flash firmware to a device using USB DFU
pub async fn flash_async(
    usb_device: UsbDeviceType,
    hw_info: HardwareInfo,
    client: Client,
    data: Vec<u8>,
) -> AppMessage {
    match usb_device {
        UsbDeviceType::Ice(d) => flash_ice_async(d, client, data).await,
        UsbDeviceType::Fire(fire) => {
            flash_fire_async(fire.picoboot, hw_info.board, client, data).await
        }
    }
}

async fn flash_ice_async(dfu_device: DfuDevice, client: Client, data: Vec<u8>) -> AppMessage {
    debug!("Erase One ROM USB");
    match dfu_device.mass_erase().await {
        Ok(()) => (),
        Err(e) => {
            let log = format!("Failed to mass erase Ice USB ({}): {e}", dfu_device.info());
            warn!("{log}");
            return Message::FlashFirmwareResult(client, Err(log)).into();
        }
    }
    debug!("Flash firmware to One ROM USB");
    match dfu_device.download(0x08000000, &data).await {
        Ok(()) => {
            debug!(
                "Successfully flashed firmware onto Ice USB ({})",
                dfu_device.info()
            );
            Message::FlashFirmwareResult(client, Ok(())).into()
        }
        Err(e) => {
            let log = format!(
                "Failed to flash firmware to Ice USB ({}): {e}",
                dfu_device.info()
            );
            warn!("{log}");
            Message::FlashFirmwareResult(client, Err(log)).into()
        }
    }
}

/// `image_board` is the board the image is for.
async fn flash_fire_async(
    mut picoboot: Picoboot,
    image_board: Option<Board>,
    client: Client,
    data: Vec<u8>,
) -> AppMessage {
    debug!("Flash firmware to Fire USB");
    // An image for another board fails to flash to a commissioned board.
    // Where the commissioning can't be read the flash goes ahead.
    let size = read_board_size(&picoboot).await;
    let plan = plan_write(&data, image_board, size, false, async || {
        read_commissioned_board(&picoboot).await
    })
    .await;
    let plan = match plan {
        Ok(plan) => plan,
        Err(e) => {
            let log = plan_write_error(e);
            warn!("{log}");
            return Message::FlashFirmwareResult(client, Err(log)).into();
        }
    };

    // Set a timeout to 20s in case a very large flash erase takes a very long time
    picoboot.set_timeouts(Timeouts {
        endpoint: Duration::from_secs(20),
        ..Timeouts::default()
    });
    match run_flash_plan(&mut picoboot, &plan).await {
        Ok(()) => {
            debug!(
                "Successfully flashed firmware onto Fire USB ({})",
                picoboot.info()
            );
            Message::FlashFirmwareResult(client, Ok(())).into()
        }
        Err(CliError::UnknownFlashStep) => {
            warn!("Flash plan has a step Studio doesn't know");
            Message::FlashFirmwareResult(client, Err(UNKNOWN_FLASH_STEP.to_string())).into()
        }
        Err(e) => {
            let log = format!(
                "Failed to flash firmware to Fire USB ({}): {}",
                picoboot.info(),
                flash_error(&e)
            );
            warn!("{log}");
            Message::FlashFirmwareResult(client, Err(log)).into()
        }
    }
}

pub async fn reboot_async(usb_device: UsbDeviceType, client: Client, stopped: bool) -> AppMessage {
    match usb_device {
        UsbDeviceType::Fire(mut fire) => {
            let reboot_type = if stopped {
                picoboot::RebootType::Bootsel {
                    disable_msd: true,
                    disable_picoboot: false,
                }
            } else {
                picoboot::RebootType::Normal
            };
            match fire.picoboot.reboot(reboot_type, REBOOT_DELAY).await {
                Ok(()) => Message::RebootDeviceResult(client, Ok(())).into(),
                Err(e) => {
                    let log = format!("Failed to reboot Fire USB ({}): {e}", fire.info());
                    warn!("{log}");
                    Message::RebootDeviceResult(client, Err(log)).into()
                }
            }
        }
        _ => {
            let log = "Attempted to reboot non-Fire device";
            internal_error!("{log}");
            Message::RebootDeviceResult(client, Err(log.into())).into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// These are the forms agreed for the list, so they're quoted.
    #[test]
    fn a_fire_is_listed_by_its_board_and_serial() {
        let serial = Some("DE3F9C232F655B6B");
        let shown = |board: &str, text: &str| {
            let board = Board::try_from_str(board).unwrap();
            Some((board, text.to_string()))
        };
        let text = |(board, serial): (String, Option<String>)| match serial {
            Some(serial) => format!("{board} {serial}"),
            None => board,
        };
        let label = |board: &str, name: &str| text(fire_label(shown(board, name), false, serial));
        let lab = |board: &str, name: &str| text(fire_label(shown(board, name), true, serial));
        // The board and the serial are a column each.
        assert_eq!(
            fire_label(shown("fire-28-d", "Fire 28 D"), false, serial),
            ("Fire 28 D".to_string(), serial.map(str::to_string))
        );
        assert_eq!(
            label("fire-28-d", "Fire 28 D"),
            "Fire 28 D DE3F9C232F655B6B"
        );
        assert_eq!(
            label("fire-40-a", "Fire 40 A (L)"),
            "Fire 40 A (L) DE3F9C232F655B6B"
        );
        assert_eq!(label("fire-24-eadb01", "Fire 24 EADB01"), "Fire 24 EADB01");
        // The board isn't known or couldn't be read.
        assert_eq!(
            text(fire_label(None, false, serial)),
            "Fire DE3F9C232F655B6B"
        );
        assert_eq!(text(fire_label(None, false, None)), "Fire");

        assert_eq!(lab("fire-28-c", "Fire 28 C"), "Lab 28 C DE3F9C232F655B6B");
        assert_eq!(lab("fire-24-eadb01", "Fire 24 EADB01"), "Lab 24 EADB01");
        // The Lab's board isn't set.
        assert_eq!(text(fire_label(None, true, serial)), "Lab DE3F9C232F655B6B");
        assert_eq!(text(fire_label(None, true, None)), "Lab");
    }
}
