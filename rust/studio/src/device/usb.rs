// Copyright (C) 2025 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Contains device's USB device handling

use dfu_rs::{DEFAULT_USB_TIMEOUT, Device as DfuDevice, DfuType, search_for_dfu};
#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};
use onerom_app::FlashPlan;
use onerom_cli::Error as CliError;
use onerom_cli::device::flash_chips;
use onerom_cli::error::plan_error;
use onerom_cli::read_back::read_back_picoboot;
use onerom_cli::usb::{read_board_size, read_chip_info, read_commissioning, run_flash_plan};
use onerom_config::Model;
use onerom_config::hw::Board;
use onerom_config::mcu::{Rp235xChipId, RpVariant};
use onerom_metadata::{USB_BOOTLOADER_PID, USB_BOOTLOADER_VID, USB_PLUGIN_PID, USB_PLUGIN_VID};
use picoboot::{Picoboot, Target, Timeouts};
use picoboot_nusb::UsbDevice;
use std::time::Duration;

use crate::app::AppMessage;
use crate::device::probe::FIRE_ONLY;
use crate::device::{
    Address, BoardDetails, Client, Message, UNKNOWN_FLASH_STEP, check_commissioned_board,
    load_error,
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
            let mut usb_devices = Vec::new();
            for d in devices {
                let found = async {
                    let device = UsbDevice::new(d).await?;
                    let picoboot = Picoboot::new(device.clone())?;
                    Ok::<_, picoboot::Error>((device, picoboot))
                }
                .await
                .inspect_err(|e| {
                    warn!("Failed to create Picoboot device: {e}");
                })
                .ok();
                if let Some((device, mut p)) = found {
                    // Read the chip identity via GET_INFO (served in both
                    // running and bootloader states). On failure we keep the
                    // device but without a chip ID; reconnection then falls
                    // back to the serial.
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
                    // Each operation opens its own connection from a copy of
                    // this handle and closes it when done.  A kept connection
                    // fails once the CLI or another program uses the device.
                    p.disconnect();
                    usb_devices.push(UsbDeviceType::from_picoboot(device, p, chip_id, package));
                }
            }
            Some(usb_devices)
        }
        Err(e) => {
            warn!("Hit error attempting to detect Fire devices:\n  - {}", e);
            None
        }
    }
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
}

impl FireDevice {
    fn new(
        device: UsbDevice,
        picoboot: Picoboot,
        chip_id: Option<Rp235xChipId>,
        package: Option<RpVariant>,
    ) -> Self {
        Self {
            device,
            picoboot,
            chip_id,
            package,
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

/// Identity comparison deliberately ignores `chip_id`/`package`: those are read
/// asynchronously at enumeration and can transiently fail, so including them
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
        match self {
            UsbDeviceType::Ice(d) => write!(f, "Ice USB ({})", d.info()),
            UsbDeviceType::Fire(fire) => write!(f, "Fire USB ({})", fire.info()),
        }
    }
}

impl UsbDeviceType {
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
    ) -> Self {
        UsbDeviceType::Fire(FireDevice::new(device, picoboot, chip_id, package))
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
    let commissioned = read_commissioned_board(&picoboot).await;
    if let Err(log) = check_commissioned_board(commissioned.as_deref(), image_board) {
        warn!("{log}");
        return Message::FlashFirmwareResult(client, Err(log)).into();
    }

    // The plan is for the flash chips of the board being written.
    let size = read_board_size(&picoboot).await;
    let plan = match FlashPlan::new(&data, &flash_chips(size)) {
        Ok(plan) => plan,
        Err(e) => {
            let log = plan_error(e, data.len(), size).to_string();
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
                "Failed to flash firmware to Fire USB ({}): {e}",
                picoboot.info()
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
