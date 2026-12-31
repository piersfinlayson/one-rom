// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! `onerom inspect runtime`.

use crate::args::inspect::InspectRuntimeArgs;
use crate::inspect::{forces_16_bit, selected_slot_text, unrecognised_firmware_error};
use crate::utils::check_device;
use onerom_cli::update::{boot_slot, served_slot};
use onerom_cli::{Device, Error, Options};
use onerom_config::fw::FirmwareVersion;
use onerom_config::hw::Board;
use onerom_fw_parser::ParsedDevice;
use onerom_gen::{MIN_ADDR_MON_MIN_CS_ACT_VERSION, MIN_DATA_SLEW_DRIVE_VERSION};
use onerom_metadata::{
    ADDR_MON_UNSET_MIN_CS_ACT_NS, ADDR_MON_UNSET_MIN_CS_ACT_NS_ALG_CS_2, FIRE_FREQ_NONE,
    FIRE_FREQ_STOCK, FireVreg, MIN_SCHEMA_VERSION, MaybeKnown, OneromAlgCsConfig,
    OneromFirmwareOverrides, OneromMetadataHeader, OneromRomSlot, OneromRuntimeInfo,
    RP235X_STOCK_CLOCK_SPEED_MHZ, TARGET_FREQ_MHZ,
};

const DEFAULT: &str = "default";
const GLOBAL: &str = "global";
/// The source of a value changed since One ROM started.
const DYNAMIC: &str = "dynamic";

const HEADINGS: [&str; 3] = ["Setting", "Value", "Source"];

pub async fn cmd_runtime(options: &Options, args: &InspectRuntimeArgs) -> Result<(), Error> {
    check_device(options, args, false)?;
    let device = options.device.as_ref().unwrap();
    let lines = runtime_lines(device)?;

    println!("{device}");
    for line in lines {
        println!("{line}");
    }
    Ok(())
}

/// The lines beneath the device's line.
fn runtime_lines(device: &Device) -> Result<Vec<String>, Error> {
    if !device.is_running() {
        return Err(Error::NotRunning);
    }
    if device.firmware.is_none() {
        return Err(unrecognised_firmware_error(
            device.unrecognised_firmware_reasons(),
        ));
    }
    let parsed = device
        .onerom()
        .ok_or_else(|| Error::CannotRun(device.to_string()))?;
    let version = parsed
        .version()
        .ok_or_else(|| Error::CannotRun(device.to_string()))?;
    check_version(version)?;

    let running = Running::new(parsed, version)?;
    let selected = served_slot(parsed).map(usize::from);
    Ok(output_lines(
        selected,
        device.in_standby(),
        &running.settings(),
    ))
}

/// Fails for firmware whose runtime info predates the metadata schema.
pub(crate) fn check_version(version: FirmwareVersion) -> Result<(), Error> {
    if version < MIN_SCHEMA_VERSION {
        return Err(Error::FirmwareTooOldForCommand {
            command: "inspect runtime",
            version,
            minimum: MIN_SCHEMA_VERSION,
        });
    }
    Ok(())
}

/// One row of the table.
pub(crate) struct Setting {
    name: &'static str,
    value: String,
    source: String,
}

/// A running One ROM.
pub(crate) struct Running<'a> {
    pub header: &'a OneromMetadataHeader,
    pub runtime: &'a OneromRuntimeInfo,
    /// The ROM slot One ROM booted with, numbered from 0 without plugins.
    pub boot_slot: Option<u8>,
    pub version: FirmwareVersion,
    pub board: Option<Board>,
}

impl<'a> Running<'a> {
    fn new(parsed: &'a ParsedDevice, version: FirmwareVersion) -> Result<Self, Error> {
        let missing = |what: &str| Error::Other(what.to_string());
        let onerom = parsed
            .as_schema()
            .ok_or_else(|| missing("No metadata found on device flash"))?;
        Ok(Self {
            header: onerom
                .metadata()
                .ok_or_else(|| missing("No metadata found on device flash"))?,
            runtime: onerom.runtime().ok_or_else(|| {
                let absence = onerom.runtime_absence().map(|absence| absence.to_string());
                missing(absence.as_deref().unwrap_or("Runtime info wasn't read."))
            })?,
            boot_slot: boot_slot(parsed),
            version,
            board: parsed.get_board(),
        })
    }

    /// The slot the firmware read its settings from. It stays the one One ROM
    /// booted with when `control select` switches slot.
    fn slot(&self) -> Option<&OneromRomSlot> {
        self.runtime.current_rom_slot.as_ref()
    }

    fn overrides(&self) -> OneromFirmwareOverrides {
        self.slot()
            .and_then(|slot| slot.firmware_overrides.clone())
            .unwrap_or_default()
    }

    fn slot_source(&self) -> String {
        match self.boot_slot {
            Some(slot) => format!("slot {slot}"),
            None => "slot".to_string(),
        }
    }

    /// The value that applies and its source, or `None` where neither the slot
    /// nor the global configuration sets one.
    fn configured<T>(&self, slot: Option<T>, global: Option<T>) -> Option<(T, String)> {
        slot.map(|value| (value, self.slot_source()))
            .or_else(|| global.map(|value| (value, GLOBAL.to_string())))
    }

    /// The source of `running`. The firmware runs with the default where it
    /// can't use the configured value, for example a CPU frequency that needs
    /// overclock enabled.
    fn source<T: PartialEq>(&self, running: &T, slot: Option<T>, global: Option<T>) -> String {
        self.configured(slot, global)
            .filter(|(value, _)| value == running)
            .map_or_else(|| DEFAULT.to_string(), |(_, source)| source)
    }

    pub(crate) fn settings(&self) -> Vec<Setting> {
        let runtime = self.runtime;
        let overrides = self.overrides();
        let mut settings = Vec::new();
        let mut add = |name, value: String, source: String| {
            settings.push(Setting {
                name,
                value,
                source,
            })
        };

        let freq = overrides.cpu_freq().map(|freq| match freq {
            FIRE_FREQ_NONE => TARGET_FREQ_MHZ as u16,
            FIRE_FREQ_STOCK => RP235X_STOCK_CLOCK_SPEED_MHZ,
            mhz => mhz,
        });
        add(
            "CPU frequency",
            format!("{}MHz", runtime.sysclk_mhz),
            self.source(&runtime.sysclk_mhz, freq, None),
        );

        // Runtime info only contains a voltage where the slot sets one.
        let (vreg, source) = if matches!(
            runtime.fire_vreg,
            MaybeKnown::Known(FireVreg::FireVregStock | FireVreg::FireVregNone)
        ) {
            (DEFAULT.to_string(), DEFAULT.to_string())
        } else {
            (runtime.fire_vreg.to_string(), self.slot_source())
        };
        add("CPU voltage", vreg, source);

        let overclock = runtime.overclock_enabled != 0;
        add(
            "Overclock",
            if overclock { "enabled" } else { "disabled" }.to_string(),
            self.source(&overclock, overrides.overclock_enabled(), None),
        );

        let led = runtime.status_led_enabled != 0;
        let led_source = match overrides.led_enabled() {
            Some(at_boot) if at_boot == led => self.slot_source(),
            None if led => DEFAULT.to_string(),
            _ => DYNAMIC.to_string(),
        };
        add("Status LED", on_off(led), led_source);

        let swd = runtime.swd_enabled != 0;
        add(
            "SWD",
            on_off(swd),
            self.source(
                &swd,
                overrides.swd_enabled(),
                Some(self.header.swd_enabled != 0),
            ),
        );
        add(
            "Boot logging",
            on_off(runtime.boot_logging != 0),
            GLOBAL.to_string(),
        );

        if self.board.is_some_and(|board| board.chip_pins() == 40) {
            let forced = self.slot().is_some_and(forces_16_bit);
            let source = if forced {
                self.slot_source()
            } else {
                DEFAULT.to_string()
            };
            add("Force 16-bit", on_off(forced), source);
        }

        if self.version >= MIN_ADDR_MON_MIN_CS_ACT_VERSION {
            let (ns, source) = self
                .configured(
                    overrides.addr_mon_min_cs_act_ns(),
                    onerom_metadata::addr_mon_min_cs_act_to_ns(self.header.addr_mon_min_cs_act),
                )
                .unwrap_or_else(|| (self.default_addr_mon_min_cs_act_ns(), DEFAULT.to_string()));
            add(
                "Address monitor minimum CS-active time",
                format!("{ns}ns"),
                source,
            );
        }

        if self.version >= MIN_DATA_SLEW_DRIVE_VERSION {
            if let Some(slew) = runtime.data_slew() {
                add(
                    "Data pin slew rate",
                    slew.to_string(),
                    self.source(&slew, overrides.data_slew(), self.header.data_slew()),
                );
            }
            if let Some(drive) = runtime.data_drive() {
                add(
                    "Data pin drive strength",
                    drive.to_string(),
                    self.source(&drive, overrides.data_drive(), self.header.data_drive()),
                );
            }
        }
        settings
    }

    /// The address monitor's minimum CS-active time in nanoseconds where none
    /// is set. The monitor counts clock cycles, so it depends on the CPU
    /// frequency.
    fn default_addr_mon_min_cs_act_ns(&self) -> u16 {
        let alg = self.slot().and_then(|slot| slot.alg.as_ref());
        let ns = match alg.map(|alg| &alg.alg_cs) {
            Some(OneromAlgCsConfig::AlgCs2 { .. }) => ADDR_MON_UNSET_MIN_CS_ACT_NS_ALG_CS_2,
            _ => ADDR_MON_UNSET_MIN_CS_ACT_NS,
        };
        let mhz = u32::from(self.runtime.sysclk_mhz.max(1));
        ((u32::from(ns) * TARGET_FREQ_MHZ as u32 + mhz / 2) / mhz) as u16
    }
}

fn on_off(on: bool) -> String {
    if on { "on" } else { "off" }.to_string()
}

/// The lines for `settings`, with ROM slot `selected` where One ROM serves one.
pub(crate) fn output_lines(
    selected: Option<usize>,
    standby: bool,
    settings: &[Setting],
) -> Vec<String> {
    let mut lines = vec![String::new()];
    if let Some(slot) = selected {
        lines.push(format!("  {}", selected_slot_text(slot, standby)));
        lines.push(String::new());
    }

    let rows: Vec<[&str; HEADINGS.len()]> = settings
        .iter()
        .map(|setting| [setting.name, &setting.value, &setting.source])
        .collect();
    let widths: [usize; HEADINGS.len()] = std::array::from_fn(|column| {
        rows.iter()
            .map(|row| row[column].len())
            .chain([HEADINGS[column].len()])
            .max()
            .unwrap_or_default()
    });
    let line = |cells: [&str; HEADINGS.len()]| {
        let [name, value, source] = cells;
        let [name_width, value_width, _] = widths;
        format!("  {name:<name_width$}  {value:<value_width$}  {source}")
    };
    let rules = widths.map(|width| "-".repeat(width));
    lines.push(line(HEADINGS));
    lines.push(line([&rules[0], &rules[1], &rules[2]]));
    lines.extend(rows.into_iter().map(line));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_board::{image_overrides, image_settings};
    use onerom_cli::image::parse_firmware;
    use onerom_metadata::{DataDrive, DataSlew};
    use serde_json::{Value, json};

    /// A One ROM running `slot` of `image` with firmware v0.8.`patch`. Runtime
    /// info is as the firmware sets it at boot, less the slot's overrides.
    struct Fixture {
        parsed: ParsedDevice,
        runtime: OneromRuntimeInfo,
        slot: u8,
        patch: u16,
    }

    impl Fixture {
        async fn new(image: &[u8], slot: u8, patch: u16) -> Self {
            let parsed = parse_firmware(image).await;
            let header = parsed.as_schema().unwrap().metadata().unwrap();
            let mut runtime = OneromRuntimeInfo::default();
            runtime.sysclk_mhz = 150;
            runtime.status_led_enabled = 1;
            runtime.swd_enabled = header.swd_enabled;
            runtime.boot_logging = header.boot_logging;
            runtime.fire_vreg = MaybeKnown::Known(FireVreg::FireVregStock);
            runtime.current_rom_slot = Some(header.rom_slots[usize::from(slot)].clone());
            Self {
                parsed,
                runtime,
                slot,
                patch,
            }
        }

        async fn fire_24(patch: u16, global: Value, slots: &[Value], slot: u8) -> Self {
            let image = image_settings(patch, global, slots).await;
            let mut fixture = Self::new(&image, slot, patch).await;
            fixture.set_data_pins(DataSlew::DataSlewFast, DataDrive::DataDrive8ma);
            fixture
        }

        fn set_data_pins(&mut self, slew: DataSlew, drive: DataDrive) {
            self.runtime.data_slew_drive.slew = Some(MaybeKnown::Known(slew));
            self.runtime.data_slew_drive.drive = Some(MaybeKnown::Known(drive));
        }

        fn settings(&self) -> Vec<Setting> {
            Running {
                header: self.parsed.as_schema().unwrap().metadata().unwrap(),
                runtime: &self.runtime,
                boot_slot: Some(self.slot),
                version: FirmwareVersion::new(0, 8, self.patch, 0),
                board: self.parsed.get_board(),
            }
            .settings()
        }

        /// The value and source of the setting whose name contains `name`.
        fn row(&self, name: &str) -> Option<(String, String)> {
            self.settings()
                .into_iter()
                .find(|setting| setting.name.contains(name))
                .map(|setting| (setting.value, setting.source))
        }

        #[track_caller]
        fn check(&self, name: &str, value: &str, source: &str) {
            let expected = Some((value.to_string(), source.to_string()));
            assert_eq!(self.row(name), expected, "{name}");
        }
    }

    #[tokio::test]
    async fn settings_that_arent_set_are_the_defaults() {
        let one_rom = Fixture::fire_24(3, json!({}), &[json!({})], 0).await;
        one_rom.check("frequency", "150MHz", DEFAULT);
        one_rom.check("voltage", DEFAULT, DEFAULT);
        one_rom.check("Overclock", "disabled", DEFAULT);
        one_rom.check("LED", "on", DEFAULT);
        one_rom.check("SWD", "on", GLOBAL);
        one_rom.check("logging", "off", GLOBAL);
        one_rom.check("Address monitor", "40ns", DEFAULT);
        one_rom.check("slew", "fast", DEFAULT);
        one_rom.check("drive", "8mA", DEFAULT);
        assert_eq!(one_rom.row("16-bit"), None);
    }

    /// Slot 1's own values, the global values it doesn't set and slot 0's
    /// values, which don't apply.
    #[tokio::test]
    async fn a_slot_value_comes_before_a_global_value() {
        let global = json!({
            "addr_mon_min_cs_act_ns": 140, "data_slew": "fast", "data_drive": "4mA"
        });
        let slots = [
            json!({ "addr_mon_min_cs_act_ns": 300, "data_drive": "12mA" }),
            json!({ "cpu_freq": "200MHz", "overclock": true, "vreg": "1.15V", "data_slew": "slow" }),
        ];
        let mut one_rom = Fixture::fire_24(3, global, &slots, 1).await;
        one_rom.runtime.sysclk_mhz = 200;
        one_rom.runtime.overclock_enabled = 1;
        one_rom.runtime.fire_vreg = MaybeKnown::Known(FireVreg::FireVreg115v);
        one_rom.set_data_pins(DataSlew::DataSlewSlow, DataDrive::DataDrive4ma);
        one_rom.check("frequency", "200MHz", "slot 1");
        one_rom.check("voltage", "1.15V", "slot 1");
        one_rom.check("Overclock", "enabled", "slot 1");
        one_rom.check("Address monitor", "140ns", GLOBAL);
        one_rom.check("slew", "slow", "slot 1");
        one_rom.check("drive", "4mA", GLOBAL);
    }

    /// The firmware runs at the default frequency where the slot sets a higher
    /// one without enabling overclock.
    #[tokio::test]
    async fn a_frequency_the_firmware_didnt_use_isnt_the_source() {
        let slots = [json!({ "cpu_freq": "200MHz" })];
        let one_rom = Fixture::fire_24(3, json!({}), &slots, 0).await;
        one_rom.check("frequency", "150MHz", DEFAULT);
    }

    #[tokio::test]
    async fn a_status_led_not_as_it_booted_is_dynamic() {
        let mut one_rom = Fixture::fire_24(3, json!({}), &[json!({})], 0).await;
        one_rom.runtime.status_led_enabled = 0;
        one_rom.check("LED", "off", DYNAMIC);

        let overrides = json!({ "led": { "enabled": false }, "swd": { "swd_enabled": false } });
        let image = image_overrides(overrides).await;
        let mut one_rom = Fixture::new(&image, 0, 0).await;
        one_rom.runtime.status_led_enabled = 0;
        one_rom.runtime.swd_enabled = 0;
        one_rom.check("LED", "off", "slot 0");
        one_rom.check("SWD", "off", "slot 0");
        one_rom.runtime.status_led_enabled = 1;
        one_rom.check("LED", "on", DYNAMIC);
    }

    /// The default address monitor time is a number of clock cycles.
    #[tokio::test]
    async fn the_default_address_monitor_time_depends_on_the_frequency() {
        let mut one_rom = Fixture::fire_24(3, json!({}), &[json!({})], 0).await;
        for (mhz, ns) in [(100, "60ns"), (200, "30ns"), (300, "20ns")] {
            one_rom.runtime.sysclk_mhz = mhz;
            one_rom.check("Address monitor", ns, DEFAULT);
        }
    }

    #[tokio::test]
    async fn settings_the_firmware_doesnt_have_arent_shown() {
        for (patch, addr_mon, data_pins) in [
            (0, false, false),
            (1, true, false),
            (2, true, false),
            (3, true, true),
        ] {
            let one_rom = Fixture::fire_24(patch, json!({}), &[json!({})], 0).await;
            assert_eq!(
                one_rom.row("Address monitor").is_some(),
                addr_mon,
                "{patch}"
            );
            assert_eq!(one_rom.row("slew").is_some(), data_pins, "{patch}");
            assert_eq!(one_rom.row("drive").is_some(), data_pins, "{patch}");
        }
    }

    #[tokio::test]
    async fn force_16_bit_is_shown_on_a_one_rom_40() {
        let image = image_overrides(json!({ "fire": { "force_16_bit": true } })).await;
        Fixture::new(&image, 0, 0)
            .await
            .check("16-bit", "on", "slot 0");
        Fixture::new(&image, 1, 0)
            .await
            .check("16-bit", "off", DEFAULT);
    }

    #[test]
    fn firmware_before_the_schema_is_refused() {
        assert!(check_version(MIN_SCHEMA_VERSION).is_ok());
        let old = FirmwareVersion::new(0, 6, 9, 0);
        assert!(matches!(
            check_version(old),
            Err(Error::FirmwareTooOldForCommand { version, minimum, .. })
                if version == old && minimum == MIN_SCHEMA_VERSION
        ));
    }
}
