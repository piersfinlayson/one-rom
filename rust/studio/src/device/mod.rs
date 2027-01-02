// Copyright (C) 2025 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Device handling module - USB (DFU) and debug probe devices
//!
//! This file primarily handles state and top-level methods.
//! Sub-modules handle view, messages and USB/probe specifics.

mod msg;
mod probe;
mod usb;
mod usb_list;
mod view;

use futures::stream::{self, Stream, StreamExt};
use iced::keyboard::Key;
use iced::widget::Column;
use iced::{Element, Subscription, Task, event, keyboard};
#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};
use onerom_cli::Error as CliError;
use onerom_config::Model;
use onerom_config::mcu::Rp235xChipId;
use onerom_metadata::{MaybeKnown, OneromBoardSize, USB_PLUGIN_PID, USB_PLUGIN_VID};

use crate::analyse::DetectState;
use crate::app::AppMessage;
use crate::hw::HardwareInfo;
use crate::internal_error;
use crate::studio::RuntimeInfo;
use crate::style::Style;
pub use msg::Message;
use probe::ProbeType;
use usb::UsbDeviceType;

/// The text displayed where a flash plan has a step this build doesn't know.
const UNKNOWN_FLASH_STEP: &str = "Cannot program this image.\n  It requires a flash operation Studio doesn't support.\n  This is likely a bug.  Please report it.";

/// The board size and commissioned board Detect reads from a Fire board
#[derive(Debug, Clone, Default)]
pub struct BoardDetails {
    /// The board size, `None` where it couldn't be read
    pub size: Option<MaybeKnown<OneromBoardSize>>,

    /// The board the current commissioning instance identifies, `None`
    /// where the board isn't commissioned or OTP couldn't be read
    pub commissioned: Option<String>,
}

/// The text to display where planning a flash fails with `e`.
fn plan_write_error(e: CliError) -> String {
    #[allow(clippy::wildcard_enum_match_arm)]
    match e {
        CliError::CommissionedBoardMismatch {
            commissioned,
            image,
        } => format!(
            "Cannot program this image because it is for {image} and this One ROM is commissioned as {commissioned}."
        ),
        e => e.to_string(),
    }
}

/// At startup we want to check USB devices, then probe devices, so any
/// present USB device gets selected in preference to probe ones.
pub fn get_devices_startup() -> impl Stream<Item = AppMessage> {
    stream::once(usb::get_usb_device_list_async())
        .chain(stream::once(probe::get_probe_list_async()))
}

/// Sources of work for Device
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Client {
    /// Analyse tab
    Analyse,

    /// Create tab
    Create,
}

impl std::fmt::Display for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Client::Analyse => write!(f, "Analyse"),
            Client::Create => write!(f, "Create"),
        }
    }
}

/// Addressing modes for device read/write
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    FlashStart,
    FlashOffset(u32),
    Absolute(u32),
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Address::FlashStart => write!(f, "FlashStart"),
            Address::FlashOffset(offset) => write!(f, "FlashOffset(0x{:X})", offset),
            Address::Absolute(addr) => write!(f, "Absolute(0x{:X})", addr),
        }
    }
}

impl Address {
    pub fn abs_from_hw_info(&self, hw_info: &HardwareInfo) -> Option<u32> {
        let offset = match self {
            Address::Absolute(addr) => return Some(*addr),
            Address::FlashStart => 0,
            Address::FlashOffset(offset) => *offset,
        };

        let base = if let Some(board) = &hw_info.board {
            board.mcu_family().get_flash_base()
        } else if let Some(variant) = &hw_info.mcu_variant {
            variant.family().get_flash_base()
        } else if let Some(model) = &hw_info.model {
            model.mcu_family().get_flash_base()
        } else {
            trace!("No board, MCU or model info to get flash base address");
            return None;
        };

        Some(base + offset)
    }

    pub fn abs_from_device(&self, device: &DeviceType) -> Option<u32> {
        match device {
            DeviceType::DebugProbe(_) => None,
            DeviceType::Usb(usb) => Some(self.abs_from_usb_device(usb)),
            DeviceType::None => None,
        }
    }

    pub fn abs_from_usb_device(&self, usb_device: &UsbDeviceType) -> u32 {
        let offset = match self {
            // Remap if the flash base address of the other model is requested
            Address::Absolute(addr) => {
                let addr = match usb_device {
                    UsbDeviceType::Fire(_) => {
                        if *addr == Model::Ice.mcu_family().get_flash_base() {
                            trace!(
                                "Attempt to read from Ice flash base address via Fire USB, remapping"
                            );
                            Model::Fire.mcu_family().get_flash_base()
                        } else {
                            *addr
                        }
                    }
                    UsbDeviceType::Ice(_) => {
                        if *addr == Model::Fire.mcu_family().get_flash_base() {
                            trace!(
                                "Attempt to read from Fire flash base address via Ice USB, remapping"
                            );
                            Model::Ice.mcu_family().get_flash_base()
                        } else {
                            *addr
                        }
                    }
                };
                return addr;
            }
            Address::FlashStart => 0,
            Address::FlashOffset(offset) => *offset,
        };

        let base = match usb_device {
            UsbDeviceType::Ice(_) => Model::Ice.mcu_family().get_flash_base(),
            UsbDeviceType::Fire(_) => Model::Fire.mcu_family().get_flash_base(),
        };

        base + offset
    }
}

/// Increases `words` if it's too few to include a Fire's metadata. Detect Device
/// tries Ice first, which requests less.
pub(crate) fn usb_read_words(model: Model, words: usize) -> usize {
    match model {
        Model::Fire => words.max(DetectState::Fire.read_len() / 4),
        Model::Ice => words,
    }
}

/// How to re-find a device after a reboot that changes its USB serial (Run
/// <-> Stop, or a programmed serial override). The RP2350 chip ID is invariant
/// across those transitions, so it is preferred for Fire devices; the serial is
/// the fallback when the chip ID could not be read.
#[derive(Debug, Clone)]
enum PendingId {
    ChipId(Rp235xChipId),
    Serial(String),
}

impl PendingId {
    fn matches(&self, usb_device: &impl UsbListed) -> bool {
        match self {
            PendingId::ChipId(id) => usb_device.chip_id() == Some(*id),
            PendingId::Serial(serial) => usb_device.serial_number() == Some(serial.as_str()),
        }
    }
}

/// An entry in the USB list.  It's a trait so that tests can use made-up
/// entries.
pub trait UsbListed: Clone + PartialEq + std::fmt::Display {
    /// The RP2350 chip ID, if it was read.
    fn chip_id(&self) -> Option<Rp235xChipId>;
    fn serial_number(&self) -> Option<&str>;
    /// Whether it's a running One ROM with the USB plugin.
    fn is_live(&self) -> bool;
}

impl UsbListed for UsbDeviceType {
    fn chip_id(&self) -> Option<Rp235xChipId> {
        match self {
            UsbDeviceType::Ice(_) => None,
            UsbDeviceType::Fire(fire) => fire.chip_id(),
        }
    }

    fn serial_number(&self) -> Option<&str> {
        match self {
            UsbDeviceType::Ice(_) => None,
            UsbDeviceType::Fire(fire) => fire.serial_number(),
        }
    }

    fn is_live(&self) -> bool {
        matches!(
            self,
            UsbDeviceType::Fire(p) if p.vid() == USB_PLUGIN_VID && p.pid() == USB_PLUGIN_PID
        )
    }
}

/// Device state
#[derive(Debug, Clone)]
pub struct Device<U = UsbDeviceType> {
    selected: DeviceType<U>,
    selected_probe: Option<ProbeType>,
    selected_usb_device: Option<U>,
    probes: Vec<ProbeType>,
    usb_devices: Vec<U>,
    operating: Option<Client>,
    running: bool,
    // Identity of a rebooted One ROM, captured before the reboot - a serial
    // override can change its USB serial.  Until it's back, or the user selects
    // another device, nothing is selected automatically.
    pending_id: Option<PendingId>,
    // Whether it has been logged that the rebooted One ROM isn't back
    pending_warned: bool,
    reboot_result: Option<(Client, Result<(), String>)>,
    // The device whose firmware is known to include the USB plugin
    usb_run_capable: Option<DeviceType<U>>,
}

impl<U> Default for Device<U> {
    fn default() -> Self {
        Self {
            selected: DeviceType::None,
            selected_probe: None,
            selected_usb_device: None,
            probes: Vec::new(),
            usb_devices: Vec::new(),
            operating: None,
            running: false,
            pending_id: None,
            pending_warned: false,
            reboot_result: None,
            usb_run_capable: None,
        }
    }
}

impl Device {
    /// Instantiation
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the selected device stays on USB while running.  True for a
    /// Fire USB device running the USB plugin, or one whose firmware is known
    /// to include it.
    pub fn is_usb_run_capable(&self) -> bool {
        self.is_live_usb_device()
            || (matches!(self.selected, DeviceType::Usb(UsbDeviceType::Fire(_)))
                && self.usb_run_capable.as_ref() == Some(&self.selected))
    }

    pub fn is_running(&self) -> bool {
        self.running
    }
}

impl<U: UsbListed> Device<U> {
    pub fn is_live_usb_device(&self) -> bool {
        matches!(&self.selected, DeviceType::Usb(usb_device) if usb_device.is_live())
    }
}

impl Device {
    /// Is the device ready for operations?
    pub fn is_ready(&self) -> bool {
        !self.selected.is_none() && self.is_idle()
    }

    // Retrieve overall device object state (is a device operation underway)
    fn is_busy(&self) -> bool {
        self.operating.is_some()
    }
    fn is_idle(&self) -> bool {
        self.operating.is_none()
    }

    // Retrieve selected device
    fn selected(&self) -> &DeviceType {
        &self.selected
    }

    /// Main Device Message handling method
    pub fn update(&mut self, runtime_info: &RuntimeInfo, message: Message) -> Task<AppMessage> {
        msg::handle_message(self, runtime_info, message)
    }
}

impl<U: UsbListed> Device<U> {
    // Logic to handle a list of probes being updated:
    // - If one was selected before, see if it still exists
    // - If none exists (now), see if we can auto-select one
    // - If one now exists, and there's no device selected, select the probe
    fn probes_updated(&mut self) {
        // Check if selected probe is still connected
        if let Some(old_probe) = &self.selected_probe {
            if !self.probes.contains(old_probe) {
                info!("Selected probe has been disconnected {old_probe}");
                self.selected_probe = None;
            } else {
                trace!("Still connected to probe {old_probe}");
            }
        }

        // Next, if there isn't a selected probe, see if there's one to auto-
        // select
        if self.selected_probe.is_none() {
            if let Some(probe) = self.probes.first().cloned() {
                info!("Selected Probe: {probe}");
                self.selected_probe = Some(probe.clone());
            } else {
                trace!("No probes detected");
            }
        }

        // Finally, if there' no selected device, but there's a selected probe,
        // select it.  This also clears the selected device if it has gone.
        self.check_selected();
    }

    // Same logic as probes_updated() for USB devices
    fn usb_devices_updated(&mut self) {
        // Check if selected USB device is still connected
        if let Some(old_device) = &self.selected_usb_device {
            let found = self.usb_devices.iter().find(|d| *d == old_device).cloned();
            if found.is_none() {
                info!("Selected USB device has been disconnected: {old_device}");
            } else {
                trace!("Still connected to USB device {old_device}");
            }
            // The new copy has what was read this time.
            self.selected_usb_device = found;
        }

        // Select a rebooted One ROM once it's back.  A list read while the
        // reboot is under way may show it before it has gone.
        if self.operating.is_none() {
            self.reselect_rebooted();
        }

        // Next, if there isn't a selected USB device, see if there's one to
        // auto-select.  While waiting for a rebooted One ROM there's none, so
        // the list doesn't show another as selected.
        if self.selected_usb_device.is_none() && self.pending_id.is_none() {
            // If there is a USB device now, selecct it
            if let Some(usb_device) = self.usb_devices.first().cloned() {
                info!("Selected USB device: {usb_device}");
                self.selected_usb_device = Some(usb_device.clone());
            } else {
                trace!("No USB devices detected");
            }
        }

        // Finally, if there's no selected device, but there's a selected USB
        // device, select it.  This also clears the selected device if it has
        // gone
        self.check_selected();
    }

    // Selects the rebooted One ROM if it's in the USB list
    fn reselect_rebooted(&mut self) {
        let Some(pending) = &self.pending_id else {
            return;
        };
        let found = self.usb_devices.iter().find(|d| pending.matches(*d));
        let Some(usb_device) = found.cloned() else {
            if !self.pending_warned {
                warn!("Rebooted device ({pending:?}) hasn't re-enumerated");
                self.pending_warned = true;
            }
            return;
        };
        info!("Re-selected device by {pending:?}");
        self.selected_usb_device = Some(usb_device.clone());
        self.selected = DeviceType::from_usb(usb_device);
        // We KNOW it's a run-capable device if we rebooted it and it came
        // back as the same device.  This saves a re-analyse.
        self.usb_run_capable = Some(self.selected.clone());
        self.pending_id = None;
    }

    // If a device is selected, make sure it still exists.  If there's no
    // device, select one if possible, unless waiting for a rebooted One ROM.
    fn check_selected(&mut self) {
        // See if the existing device is still valid
        let should_clear = match &self.selected {
            DeviceType::Usb(usb) => self.selected_usb_device.as_ref() != Some(usb),
            DeviceType::DebugProbe(probe) => self.selected_probe.as_ref() != Some(probe),
            DeviceType::None => false,
        };
        if should_clear {
            debug!("Clearing selected device as no longer valid");
            self.selected = DeviceType::None;
        }

        if self.selected.is_none() && self.pending_id.is_none() {
            // Normal auto-select: prefer USB over debug probe
            if let Some(usb_device) = &self.selected_usb_device {
                self.selected = DeviceType::from_usb(usb_device.clone());
                info!("Auto-selected active device: {}", self.selected);
            } else if let Some(probe) = &self.selected_probe {
                self.selected = DeviceType::from_probe(probe.clone());
                info!("Auto-selected active device: {}", self.selected);
            } else {
                trace!("No device to auto-select");
            }
        }

        self.running = self.is_live_usb_device();
    }

    // Waits for the One ROM that's about to be rebooted
    fn reboot_started(&mut self) {
        self.pending_id = self.selected.reconnect_id();
        self.pending_warned = false;
    }

    // Methods called when device is selected
    fn select_device(&mut self, device: DeviceType<U>) -> Task<AppMessage> {
        self.pending_id = None;
        self.selected = device;
        self.check_selected();
        Task::none()
    }
    fn select_probe(&mut self, probe: ProbeType) -> Task<AppMessage> {
        // While waiting for a rebooted One ROM, picking a probe selects it
        if self.pending_id.take().is_some() {
            self.selected = DeviceType::from_probe(probe.clone());
        }
        self.selected_probe = Some(probe);
        self.check_selected();
        Task::none()
    }
    fn select_usb_device(&mut self, usb_device: U) -> Task<AppMessage> {
        // Picking the rebooted One ROM itself leaves Studio waiting for it
        if self
            .pending_id
            .as_ref()
            .is_some_and(|id| !id.matches(&usb_device))
        {
            self.pending_id = None;
        }
        self.selected_usb_device = Some(usb_device);
        self.check_selected();
        Task::none()
    }
}

impl Device {
    // Methods for viewer to use to device how to populate pick lists
    fn has_detected_probes(&self) -> bool {
        !self.probes.is_empty()
    }
    fn has_detected_usb_devices(&self) -> bool {
        !self.usb_devices.is_empty()
    }

    /// Device view method - returns a Column directly so App can change
    /// control its width
    pub fn view<'a>(&'a self, style: &'a Style) -> Column<'a, AppMessage> {
        view::view(self, style)
    }

    /// Device help overlay
    pub fn help_overlay(&self) -> Element<'_, AppMessage> {
        view::help_overlay()
    }

    /// Device subscriptions
    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![];

        #[allow(clippy::collapsible_if)]
        subs.push(event::listen_with(|event, status, _id| {
            if let iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Character(ref c),
                ..
            }) = event
            {
                if status == event::Status::Ignored && c.as_ref() == "r" {
                    return Some(Message::KeyRescan);
                }
            }
            None
        }));

        Subscription::batch(subs)
    }
}

/// A type of a device.  Used to abstract between debug probe and USB
/// devices for read/flash operations.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum DeviceType<U = UsbDeviceType> {
    /// None
    None,
    /// A device connected via a debug probe
    DebugProbe(ProbeType),
    /// A device connected via USB
    Usb(U),
}

impl<U: std::fmt::Display> std::fmt::Display for DeviceType<U> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeviceType::DebugProbe(info) => write!(
                f,
                "{}, {}",
                info.identifier(),
                info.serial_number().unwrap_or("N/A")
            ),
            DeviceType::Usb(usb_type) => write!(f, "Usb({})", usb_type),
            DeviceType::None => write!(f, "None"),
        }
    }
}

impl<U: UsbListed> DeviceType<U> {
    fn probe(&self) -> Option<ProbeType> {
        if let DeviceType::DebugProbe(info) = self {
            Some(info.clone())
        } else {
            None
        }
    }

    /// The identity to re-match this device by after a reboot that changes its
    /// USB serial. Prefers the invariant chip ID for Fire devices, falling back
    /// to the serial when the chip ID was not read.
    fn reconnect_id(&self) -> Option<PendingId> {
        let DeviceType::Usb(usb_device) = self else {
            return None;
        };
        if let Some(chip_id) = usb_device.chip_id() {
            return Some(PendingId::ChipId(chip_id));
        }
        usb_device
            .serial_number()
            .map(|serial| PendingId::Serial(serial.to_string()))
    }

    fn usb_device(&self) -> Option<U> {
        if let DeviceType::Usb(usb_type) = self {
            Some(usb_type.clone())
        } else {
            None
        }
    }

    pub fn is_none(&self) -> bool {
        matches!(self, DeviceType::None)
    }

    fn from_probe(info: ProbeType) -> Self {
        DeviceType::DebugProbe(info)
    }

    fn from_usb(usb_type: U) -> Self {
        DeviceType::Usb(usb_type)
    }
}

impl DeviceType {
    fn selected_message(&self) -> AppMessage {
        match self {
            DeviceType::DebugProbe(info) => Message::SelectProbe(info.clone()).into(),
            DeviceType::Usb(usb_type) => Message::SelectUsbDevice(usb_type.clone()).into(),
            DeviceType::None => unreachable!(),
        }
    }

    pub fn read(
        &self,
        client: Client,
        hw_info: HardwareInfo,
        address: Address,
        words: usize,
    ) -> Task<AppMessage> {
        Task::future(read_async(self.clone(), client, hw_info, address, words))
    }

    pub fn flash(&self, client: Client, hw_info: HardwareInfo, data: Vec<u8>) -> Task<AppMessage> {
        Task::future(flash_async(self.clone(), hw_info, client, data))
    }

    pub fn read_board_details(&self, client: Client, hw_info: HardwareInfo) -> Task<AppMessage> {
        Task::future(read_board_details_async(self.clone(), client, hw_info))
    }

    pub fn reboot(&self, client: Client, stopped: bool) -> Task<AppMessage> {
        Task::future(reboot_async(self.clone(), client, stopped))
    }

    pub fn read_back(&self, client: Client, hw_info: HardwareInfo) -> Task<AppMessage> {
        Task::future(read_back_async(self.clone(), client, hw_info))
    }
}

/// The text for `error` from loading a firmware file or a One ROM. It's
/// built from the error's fields to use "load" and "Studio" where the CLI's
/// text uses "read" and "onerom".
#[allow(clippy::wildcard_enum_match_arm)]
pub(crate) fn load_error(error: CliError) -> String {
    match &error {
        CliError::ReadBack { what, reason } => format!("Couldn't load {what}.\n  {reason}"),
        CliError::FirmwareTooNew { what, version } => format!(
            "{what}'s firmware v{version} is newer than this version of Studio supports.\n  Update Studio."
        ),
        _ => error.to_string(),
    }
}

/// Flash error text. Replaces advice to update onerom with advice to update
/// Studio.
#[allow(clippy::wildcard_enum_match_arm)]
pub(crate) fn flash_error(error: &CliError) -> String {
    match error {
        CliError::FlashNotPermitted {
            operation,
            address,
            len,
            running,
        } => {
            let stop = if *running {
                "\n  Stop One ROM and try again."
            } else {
                ""
            };
            format!(
                "One ROM refused to {operation} {len} bytes at {address:#010x}.{stop}\n  If its firmware is newer than this version of Studio, update Studio."
            )
        }
        _ => error.to_string(),
    }
}

// Generic read back method
async fn read_back_async(device: DeviceType, client: Client, hw_info: HardwareInfo) -> AppMessage {
    match device {
        DeviceType::DebugProbe(p) => probe::read_back_async(p, client, hw_info).await,
        DeviceType::Usb(u) => usb::read_back_async(u, client).await,
        DeviceType::None => {
            let log = "Attempted to load from None device";
            internal_error!("{log}");
            Message::ReadBackResult(client, Err(log.into())).into()
        }
    }
}

// Generic read device method
async fn read_async(
    device: DeviceType,
    client: Client,
    hw_info: HardwareInfo,
    address: Address,
    words: usize,
) -> AppMessage {
    match device {
        DeviceType::DebugProbe(p) => {
            probe::read_async(p.clone(), client, hw_info, address, words).await
        }
        DeviceType::Usb(u) => usb::read_async(u.clone(), client, hw_info, address, words).await,
        DeviceType::None => {
            let log = "Attempted to read from None device";
            internal_error!("{log}");
            Message::ReadFailed(client, log.into()).into()
        }
    }
}

// Generic flash device method
async fn flash_async(
    device: DeviceType,
    hw_info: HardwareInfo,
    client: Client,
    data: Vec<u8>,
) -> AppMessage {
    match device {
        DeviceType::DebugProbe(p) => probe::flash_async(p.clone(), hw_info, client, data).await,
        DeviceType::Usb(u) => usb::flash_async(u.clone(), hw_info, client, data).await,
        DeviceType::None => {
            let log = "Attempted to flash None device";
            internal_error!("{log}");
            Message::ReadFailed(client, log.into()).into()
        }
    }
}

// Generic read board details method
async fn read_board_details_async(
    device: DeviceType,
    client: Client,
    hw_info: HardwareInfo,
) -> AppMessage {
    match device {
        DeviceType::DebugProbe(p) => probe::read_board_details_async(p, client, hw_info).await,
        DeviceType::Usb(u) => usb::read_board_details_async(u, client).await,
        DeviceType::None => {
            internal_error!("Attempted to read the board details of None device");
            Message::BoardDetailsRead(client, BoardDetails::default()).into()
        }
    }
}

#[allow(clippy::wildcard_enum_match_arm)]
async fn reboot_async(device: DeviceType, client: Client, stopped: bool) -> AppMessage {
    match device {
        DeviceType::Usb(u) => usb::reboot_async(u.clone(), client, stopped).await,
        _ => {
            let log = "Attempted to reboot non-USB device";
            internal_error!("{log}");
            Message::RebootDeviceResult(client, Err(log.into())).into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use probe_rs::probe::DebugProbeInfo;
    use probe_rs::probe::cmsisdap::CmsisDapFactory;

    /// Quotes the line that's only displayed for a running One ROM.
    #[test]
    fn a_flash_change_that_isnt_permitted_is_worded_for_studio() {
        for running in [true, false] {
            let error = CliError::FlashNotPermitted {
                operation: onerom_cli::FlashOperation::Erase,
                address: 0x1001_8000,
                len: 4096,
                running,
            };
            let text = flash_error(&error);
            assert!(
                text.contains("4096") && text.contains("0x10018000"),
                "{text}"
            );
            assert!(!text.contains("onerom"), "{text}");
            assert_eq!(text.contains("Stop One ROM"), running, "{text}");
        }
        let other = CliError::UnknownFlashStep;
        assert_eq!(flash_error(&other), other.to_string());
    }

    fn probe(serial: &str) -> ProbeType {
        let serial = Some(serial.to_string());
        DebugProbeInfo::new("probe", 1, 1, serial, &CmsisDapFactory, None, false).into()
    }

    /// Whether a device's firmware includes the USB plugin survives a rescan
    /// that keeps the device and doesn't apply to another device.
    #[test]
    fn run_capability_follows_the_device() {
        let runtime_info = RuntimeInfo::default();
        let mut device = Device::new();
        let known = |device: &Device| device.usb_run_capable.as_ref() == Some(&device.selected);
        let probes = vec![probe("a"), probe("b")];

        let _ = device.update(&runtime_info, Message::ProbesDetected(probes.clone()));
        let _ = device.update(&runtime_info, Message::SetUsbRunCapable(true));
        assert!(known(&device));

        let _ = device.update(&runtime_info, Message::ProbesDetected(probes.clone()));
        assert!(known(&device));

        let _ = device.update(&runtime_info, Message::SelectProbe(probes[1].clone()));
        assert!(!known(&device));
    }

    /// An entry in the USB list.  A reboot re-enumerates a One ROM, so its new
    /// entry doesn't equal its old one.
    #[derive(Debug, Clone, PartialEq)]
    struct Listed {
        chip_id: u64,
        enumeration: u32,
    }

    impl std::fmt::Display for Listed {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{}", self.chip_id)
        }
    }

    impl UsbListed for Listed {
        fn chip_id(&self) -> Option<Rp235xChipId> {
            Some(Rp235xChipId::from_u64(self.chip_id))
        }

        fn serial_number(&self) -> Option<&str> {
            None
        }

        fn is_live(&self) -> bool {
            false
        }
    }

    const A: Listed = Listed {
        chip_id: 1,
        enumeration: 1,
    };
    const A_REBOOTED: Listed = Listed {
        chip_id: 1,
        enumeration: 2,
    };
    const B: Listed = Listed {
        chip_id: 2,
        enumeration: 1,
    };

    fn read_usb_list(device: &mut Device<Listed>, entries: &[Listed]) {
        device.usb_devices = entries.to_vec();
        device.usb_devices_updated();
    }

    fn read_probe_list(device: &mut Device<Listed>) {
        device.probes = vec![probe("p")];
        device.probes_updated();
    }

    // One ROMs A and B are listed and A, which is selected, is rebooted
    fn rebooting_a() -> Device<Listed> {
        let mut device = Device::default();
        read_usb_list(&mut device, &[A, B]);
        assert_eq!(device.selected, DeviceType::Usb(A));
        device.reboot_started();
        device
    }

    #[test]
    fn a_rebooted_one_rom_is_selected_once_back_however_many_reads_miss_it() {
        for misses in [1, 2] {
            let mut device = rebooting_a();
            for _ in 0..misses {
                read_usb_list(&mut device, &[B]);
                assert!(device.selected.is_none());
                assert_eq!(device.selected_usb_device, None);
            }

            read_usb_list(&mut device, &[B, A_REBOOTED]);
            assert_eq!(device.selected, DeviceType::Usb(A_REBOOTED));
            assert_eq!(device.selected_usb_device, Some(A_REBOOTED));
            assert_eq!(device.usb_run_capable.as_ref(), Some(&device.selected));
        }
    }

    #[test]
    fn nothing_else_is_selected_while_a_rebooted_one_rom_never_comes_back() {
        let mut device = rebooting_a();

        // Read while the reboot is under way, before A has gone
        device.operating = Some(Client::Analyse);
        read_usb_list(&mut device, &[A, B]);
        device.operating = None;
        // A probe list read while the USB list still has A's old entry
        read_probe_list(&mut device);

        for _ in 0..3 {
            read_usb_list(&mut device, &[B]);
            read_probe_list(&mut device);
            assert!(device.selected.is_none());
            assert_eq!(device.selected_usb_device, None);
        }
    }

    #[test]
    fn selecting_another_device_stops_the_wait_for_a_rebooted_one_rom() {
        let missed = || {
            let mut device = rebooting_a();
            read_usb_list(&mut device, &[B]);
            read_probe_list(&mut device);
            device
        };
        let chosen_probe = DeviceType::DebugProbe(probe("p"));

        // In the USB list, in the probe list and with the Probe button
        let mut usb_list = missed();
        let _ = usb_list.select_usb_device(B);
        let mut probe_list = missed();
        let _ = probe_list.select_probe(probe("p"));
        let mut button = missed();
        let _ = button.select_device(chosen_probe.clone());

        for (mut device, chosen) in [
            (usb_list, DeviceType::Usb(B)),
            (probe_list, chosen_probe.clone()),
            (button, chosen_probe.clone()),
        ] {
            assert_eq!(device.selected, chosen);
            read_usb_list(&mut device, &[B, A_REBOOTED]);
            assert_eq!(device.selected, chosen);
        }

        // Picking the rebooted One ROM itself, before it has gone, isn't
        // choosing another
        let mut device = rebooting_a();
        let _ = device.select_usb_device(A);
        read_usb_list(&mut device, &[B]);
        assert!(device.selected.is_none());
    }

    #[test]
    fn a_failed_reboot_leaves_nothing_to_wait_for() {
        let mut device = Device::new();
        device.pending_id = Some(PendingId::Serial("a".to_string()));

        let failed = Message::RebootDeviceResult(Client::Analyse, Err("failed".to_string()));
        let _ = device.update(&RuntimeInfo::default(), failed);
        assert!(device.pending_id.is_none());
    }

    /// Run and Stop are offered for a USB device alone, since Studio can't
    /// reboot a device through a debug probe.
    #[test]
    fn a_debug_probe_device_isnt_run_capable() {
        let runtime_info = RuntimeInfo::default();
        let mut device = Device::new();

        let _ = device.update(&runtime_info, Message::ProbesDetected(vec![probe("a")]));
        let _ = device.update(&runtime_info, Message::SetUsbRunCapable(true));
        assert!(!device.is_usb_run_capable());
    }

    // The messages `task` sends
    fn sent(task: Task<AppMessage>) -> Vec<AppMessage> {
        let Some(stream) = iced_runtime::task::into_stream(task) else {
            return Vec::new();
        };
        let outputs = stream.filter_map(|action| async move {
            if let iced_runtime::Action::Output(msg) = action {
                Some(msg)
            } else {
                None
            }
        });
        futures::executor::block_on(outputs.collect())
    }

    /// The device is busy while it reads back, and its result goes to
    /// Analyse.
    #[test]
    fn a_read_back_result_goes_to_analyse() {
        use crate::analyse::Message as AnalyseMessage;
        let runtime_info = RuntimeInfo::default();
        let mut device = Device::new();

        let read = device.update(
            &runtime_info,
            Message::ReadBack {
                client: Client::Analyse,
                hw_info: HardwareInfo::default(),
            },
        );
        assert_eq!(device.operating, Some(Client::Analyse));
        // Without a device selected, the read back fails.
        assert!(sent(read).iter().any(|msg| matches!(
            msg,
            AppMessage::Device(Message::ReadBackResult(Client::Analyse, Err(_)))
        )));

        let error = "Slot 0's data couldn't be read".to_string();
        let result = Message::ReadBackResult(Client::Analyse, Err(error.clone()));
        let forwarded = sent(device.update(&runtime_info, result));
        assert_eq!(device.operating, None);
        assert!(forwarded.iter().any(|msg| matches!(
            msg,
            AppMessage::Analyse(AnalyseMessage::ReadBackResult(Err(e))) if *e == error
        )));
    }
}
