// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! One ROMs reached over WiFi through an Airfrog.

use onerom_config::fw::FirmwareVersion;
use onerom_config::hw::Board;
use onerom_config::pin::{HeaderPin, ReservedPins};
use onerom_fw_parser::ParsedDevice;
use onerom_metadata::FlashRegions;
use std::time::Duration;

pub use airfrog_client::{Airfrog, AirfrogError, FoundAirfrog, Service, TargetInfo};

use crate::Error;
use crate::usb::{IN_USE, in_use};

/// How long `scan --network` listens for Airfrogs.
pub const DISCOVERY_TIME: Duration = airfrog_cli::DISCOVERY_TIME;

/// How long the CLI waits for Airfrog to identify the target.
const IDENTIFY_WAIT: Duration = Duration::from_secs(5);

/// The program on One ROM's RP2350 that Airfrog reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reached {
    /// One ROM's firmware, over ORICP.
    Firmware,
    /// The RP2350's boot ROM, over SWD.
    BootRom,
}

/// What `target` reaches with PICOBOOT. `None` while Airfrog identifies the
/// target, or where it doesn't offer either PICOBOOT service.
pub(crate) fn reached(target: &TargetInfo) -> Option<Reached> {
    use airfrog_client::Operation;
    if !target.identified() {
        None
    } else if target.supports(Service::PICOBOOT_ORICP, Operation::PICOBOOT_ORICP_COMMAND) {
        Some(Reached::Firmware)
    } else if target.supports(
        Service::PICOBOOT_RP2350_SWD,
        Operation::PICOBOOT_RP2350_SWD_COMMAND,
    ) {
        Some(Reached::BootRom)
    } else {
        None
    }
}

/// `airfrog`'s TARGET once identification completes, or the last one where
/// it doesn't complete within [`IDENTIFY_WAIT`].
pub(crate) async fn identified(airfrog: &Airfrog) -> Result<TargetInfo, Error> {
    let found = airfrog
        .wait_for_target(IDENTIFY_WAIT, TargetInfo::identified)
        .await
        .map_err(|e| airfrog_error(airfrog.host(), e))?;
    Ok(found.unwrap_or_else(|| airfrog.target()))
}

/// One ROM's reset into its bootloader on Airfrog's J1 pins: RUN on J1-4
/// and BOOTSEL on J1-6, both active low.
pub(crate) fn one_rom_reset_pins() -> airfrog_client::ResetPins {
    use airfrog_client::PinLevel;
    airfrog_client::ResetPins {
        reset_pin: "J1-4".to_string(),
        reset_level: PinLevel::LOW,
        reset_ms: 20,
        boot_pin: Some("J1-6".to_string()),
        boot_level: PinLevel::LOW,
        boot_delay_ms: 10,
        boot_hold_ms: 100,
    }
}

/// Resets the target into its bootloader. Without a boot pin in Airfrog's pin
/// map, for example where Airfrog didn't identify the board, One ROM's pins
/// are used.
pub(crate) async fn reset_boot(airfrog: &Airfrog) -> Result<(), AirfrogError> {
    use airfrog_client::Operation;
    if airfrog
        .target()
        .supports(Service::RESET, Operation::RESET_RESET_BOOT)
    {
        airfrog.reset_boot().await
    } else {
        airfrog.reset_pins(&one_rom_reset_pins()).await
    }
}

/// The CLI's error for `e`, a failure accessing `host`.
#[allow(clippy::wildcard_enum_match_arm)]
pub(crate) fn airfrog_error(host: &str, e: AirfrogError) -> Error {
    match e {
        AirfrogError::PasswordRequired => Error::AirfrogPasswordRequired(host.to_string()),
        e => Error::Airfrog {
            host: host.to_string(),
            reason: e.to_string(),
        },
    }
}

/// The CLI's error for `e`, a failure reaching the target behind `host`
/// through picoboot. Over Airfrog a failed command's status arrives in its
/// response.
#[allow(clippy::wildcard_enum_match_arm)]
pub(crate) fn transport_failure(host: &str, e: picoboot::Error) -> Error {
    let reason = match &e {
        picoboot::Error::PicobootCmdFailure(_, status) if in_use(Some(status)) => {
            IN_USE.to_string()
        }
        e => e.to_string(),
    };
    Error::Airfrog {
        host: host.to_string(),
        reason,
    }
}

/// Whether Airfrog can reach One ROM while it runs `image`, parsed from
/// `firmware`, on `board`.
///
/// Airfrog reaches it over I2C on SEL_A and SEL_B. The USB system plugin has
/// I2C from version 0.3.4. It turns I2C on only where exactly two image select
/// pins are reserved and their GPIOs are an I2C SDA and SCL pair, as
/// `i2c_pins()` in plugins/system/usb/src/usb_i2c.c checks.
pub fn manageable(image: &ParsedDevice, firmware: &[u8], board: &Board) -> bool {
    let plugin = image.is_usb_run_capable()
        && image
            .version()
            .is_some_and(|version| plugin_has_i2c(firmware, version));
    i2c_on_sel_a_and_b(plugin, image.reserved_pins(), board)
}

const FIRST_I2C_PLUGIN: (u16, u16, u16) = (0, 3, 4);

/// Whether the system plugin in the image `firmware` supports I2C. Its version
/// is at offset 8 of `ora_plugin_header_t`.
fn plugin_has_i2c(firmware: &[u8], version: FirmwareVersion) -> bool {
    let start = FlashRegions::new(version).slots_start as usize;
    let Some(header) = firmware.get(start..start + 16) else {
        return false;
    };
    let field = |at: usize| u16::from_le_bytes([header[at], header[at + 1]]);
    u32::from_le_bytes([header[0], header[1], header[2], header[3]])
        == onerom_metadata::PLUGIN_MAGIC
        && (field(8), field(10), field(12)) >= FIRST_I2C_PLUGIN
}

fn i2c_on_sel_a_and_b(plugin: bool, reserved: Option<ReservedPins>, board: &Board) -> bool {
    const SEL_A_AND_B: u8 = 0b11;
    if !plugin || reserved.map(|r| r.select_bits()) != Some(SEL_A_AND_B) {
        return false;
    }
    let (Some(a), Some(b)) = (
        HeaderPin::Select(0).gpio_on(board),
        HeaderPin::Select(1).gpio_on(board),
    ) else {
        return false;
    };
    // SDA is the even GPIO, and both reach the same I2C block.
    let (sda, scl) = if a & 1 == 0 { (a, b) } else { (b, a) };
    sda & 1 == 0 && scl & 1 == 1 && (sda >> 1) & 1 == (scl >> 1) & 1
}

/// Opens a connection to `host` and logs in. `password` is used where it's
/// provided, and `ask` is called for one where it isn't and Airfrog has one.
/// Airfrog closes a connection that hasn't logged in soon after HELLO, so
/// `ask` is called with no connection open and a new connection is opened
/// with the password.
pub async fn connect(
    host: &str,
    password: Option<String>,
    ask: impl FnOnce() -> Result<String, Error>,
) -> Result<Airfrog, Error> {
    match Airfrog::connect(host, password.as_deref()).await {
        Err(AirfrogError::PasswordRequired) if password.is_none() => {
            let password = ask()?;
            Airfrog::connect(host, Some(&password))
                .await
                .map_err(|e| airfrog_error(host, e))
        }
        result => result.map_err(|e| airfrog_error(host, e)),
    }
}

/// Finds Airfrogs on the local network through mDNS, listening for `time`.
/// Sorted by hostname.
pub fn discover(time: Duration) -> Result<Vec<FoundAirfrog>, Error> {
    airfrog_client::discover(time).map_err(|e| Error::Other(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use picoboot::Target;
    use picoboot::cmd::{PicobootStatus, PicobootStatusCmd};

    fn board(name: &str) -> Board {
        Board::try_from_str(name).unwrap()
    }

    fn reserved(select: u8, x: u8) -> Option<ReservedPins> {
        Some(ReservedPins::from_bits(select, x))
    }

    #[test]
    fn i2c_needs_the_plugin_and_exactly_sel_a_and_b() {
        let b = board("fire-28-c");
        assert!(i2c_on_sel_a_and_b(true, reserved(0b11, 0), &b));
        // X pins aren't considered.
        assert!(i2c_on_sel_a_and_b(true, reserved(0b11, 0b11), &b));
        assert!(!i2c_on_sel_a_and_b(false, reserved(0b11, 0), &b));
        assert!(!i2c_on_sel_a_and_b(true, None, &b));
        assert!(!i2c_on_sel_a_and_b(true, reserved(0, 0), &b));
        assert!(!i2c_on_sel_a_and_b(true, reserved(0b01, 0), &b));
        assert!(!i2c_on_sel_a_and_b(true, reserved(0b111, 0), &b));
        // SEL_C and SEL_D give I2C, but not where Airfrog is.
        assert!(!i2c_on_sel_a_and_b(true, reserved(0b1100, 0), &b));
    }

    /// Firmware before and after the flash layout changed
    const LAYOUTS: [FirmwareVersion; 2] = [
        FirmwareVersion::new(0, 8, 2, 0),
        FirmwareVersion::new(0, 9, 0, 0),
    ];

    /// An image with a system plugin of version `version`.
    fn with_plugin(firmware: FirmwareVersion, version: (u16, u16, u16)) -> Vec<u8> {
        let start = FlashRegions::new(firmware).slots_start as usize;
        let mut image = vec![0xFF; start + 256];
        image[start..start + 4].copy_from_slice(&onerom_metadata::PLUGIN_MAGIC.to_le_bytes());
        for (i, part) in [version.0, version.1, version.2].iter().enumerate() {
            image[start + 8 + 2 * i..start + 10 + 2 * i].copy_from_slice(&part.to_le_bytes());
        }
        image
    }

    /// The released USB plugin 0.3.3 doesn't have I2C, so a One ROM built with
    /// it runs but Airfrog can't reach it.
    #[test]
    fn i2c_needs_usb_plugin_0_3_4() {
        for firmware in LAYOUTS {
            let has_i2c = |image: &[u8]| plugin_has_i2c(image, firmware);
            assert!(!has_i2c(&with_plugin(firmware, (0, 3, 3))), "{firmware}");
            assert!(has_i2c(&with_plugin(firmware, (0, 3, 4))), "{firmware}");
            assert!(has_i2c(&with_plugin(firmware, (0, 4, 0))), "{firmware}");
            assert!(has_i2c(&with_plugin(firmware, (1, 0, 0))), "{firmware}");
            let mut no_magic = with_plugin(firmware, (0, 3, 4));
            no_magic[FlashRegions::new(firmware).slots_start as usize] = 0;
            assert!(!has_i2c(&no_magic), "{firmware}");
            assert!(!has_i2c(&[0xFF; 0x100]), "{firmware}");
        }
    }

    #[test]
    fn a_blocked_login_says_when_to_retry() {
        assert_eq!(
            airfrog_error("airfrog.local", AirfrogError::LoginBlocked(Some(30))).to_string(),
            "Hit an error accessing Airfrog airfrog.local:\n  Too many failed login attempts. Retry in 30 seconds."
        );
    }

    /// One ROM in use arrives over Airfrog as a failed command's status.
    #[test]
    fn a_command_failure_from_one_rom_in_use_is_in_use() {
        let mut bytes = [0u8; 16];
        bytes[4..8].copy_from_slice(&(PicobootStatus::InvalidState as u32).to_le_bytes());
        let e = picoboot::Error::PicobootCmdFailure(Target::Rp2350, PicobootStatusCmd::from(bytes));
        assert_eq!(
            transport_failure("airfrog.local", e).to_string(),
            "Hit an error accessing Airfrog airfrog.local:\n  One ROM is in use over another connection"
        );
    }

    #[test]
    fn sel_a_and_b_must_be_an_i2c_pair() {
        // SDA is SEL_A on fire-28-c and SEL_B on fire-24-e.
        assert!(i2c_on_sel_a_and_b(
            true,
            reserved(0b11, 0),
            &board("fire-28-c")
        ));
        assert!(i2c_on_sel_a_and_b(
            true,
            reserved(0b11, 0),
            &board("fire-24-e")
        ));
        assert!(!i2c_on_sel_a_and_b(
            true,
            reserved(0b11, 0),
            &board("fire-24-a")
        ));
    }
}
