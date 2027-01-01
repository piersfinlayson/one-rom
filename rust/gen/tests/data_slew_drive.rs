// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Tests for `data_slew` and `data_drive`.

use onerom_config::fw::{FirmwareProperties, FirmwareVersion, ServeAlg};
use onerom_config::hw::Board;
use onerom_config::mcu::{Family, Variant};
use onerom_gen::{
    Builder, Config, DataDrive, DataSlew, Error, FileData, MIN_DATA_SLEW_DRIVE_VERSION,
    recover_config,
};
use onerom_metadata::{
    DataDrive as MetadataDrive, DataSlew as MetadataSlew, DeviceMemoryView, FLASH_CS0_BASE_ADDR,
    Generations, MaybeKnown, OneromMetadataHeader, metadata_generation_for,
};

const V0_8_2: FirmwareVersion = FirmwareVersion::new(0, 8, 2, 0);
const V0_8_3: FirmwareVersion = FirmwareVersion::new(0, 8, 3, 0);

/// These tests use firmware before v0.9.0
const METADATA_BASE: u32 = FLASH_CS0_BASE_ADDR + 0xC000;

const SLEWS: [(DataSlew, MetadataSlew); 2] = [
    (DataSlew::Slow, MetadataSlew::DataSlewSlow),
    (DataSlew::Fast, MetadataSlew::DataSlewFast),
];
const DRIVES: [(DataDrive, MetadataDrive); 4] = [
    (DataDrive::Ma2, MetadataDrive::DataDrive2ma),
    (DataDrive::Ma4, MetadataDrive::DataDrive4ma),
    (DataDrive::Ma8, MetadataDrive::DataDrive8ma),
    (DataDrive::Ma12, MetadataDrive::DataDrive12ma),
];

const SYSTEM_PLUGIN: &str = r#"{ "file": "usb.bin", "type": "system_plugin" }"#;
const ROM: &str = r#"{ "file": "a.bin", "type": "2364", "cs1": "active_low" }"#;

/// `slew` and `drive` as a config's keys.
fn keys(slew: Option<&str>, drive: Option<&str>) -> String {
    [("data_slew", slew), ("data_drive", drive)]
        .iter()
        .filter_map(|(key, value)| value.map(|value| format!(r#""{key}": "{value}""#)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A config with `global` beside `chip_sets` where it isn't empty.
fn config(global: &str, sets: &[String]) -> String {
    let global = match global {
        "" => String::new(),
        global => format!("{global}, "),
    };
    format!(
        r#"{{ "version": 1, "description": "test", {global}"chip_sets": [{}] }}"#,
        sets.join(", ")
    )
}

/// A chip set of `chip`, with `fire` as its Fire overrides.
fn set(chip: &str, fire: &str) -> String {
    format!(
        r#"{{ "type": "single", "chips": [{chip}], "firmware_overrides": {{ "fire": {{ {fire} }} }} }}"#
    )
}

fn from_json(version: FirmwareVersion, json: &str) -> Result<Builder, Error> {
    Builder::from_json(version, Family::Rp2350, json)
}

fn props(version: FirmwareVersion) -> FirmwareProperties {
    FirmwareProperties::new(
        version,
        Board::Fire24A,
        Variant::RP2350,
        ServeAlg::Default,
        false,
    )
    .unwrap()
}

/// The metadata for `json`, with each ROM image filled with 0xEA.
fn build(version: FirmwareVersion, json: &str) -> OneromMetadataHeader {
    build_with_roms(version, json).0
}

/// [`build`], with the ROM data.
fn build_with_roms(version: FirmwareVersion, json: &str) -> (OneromMetadataHeader, Vec<u8>) {
    let mut builder = from_json(version, json).unwrap();
    for spec in builder.file_specs() {
        let mut data = vec![0xEA; spec.rom_size];
        if spec.chip_type.is_plugin() {
            data = vec![0; 256];
            data[0..4].copy_from_slice(b"ORA ");
            data[4..8].copy_from_slice(&1u32.to_le_bytes());
        }
        builder.add_file(FileData::new(spec.id, data)).unwrap();
    }
    let (metadata, roms) = builder.build(props(version)).unwrap();
    let view = DeviceMemoryView::new(&metadata, METADATA_BASE);
    let header = OneromMetadataHeader::parse(
        &view,
        METADATA_BASE,
        Generations::UNKNOWN.with_firmware_release(version),
    )
    .expect("the metadata parses");
    (header, roms)
}

type Values = (
    Option<MaybeKnown<MetadataSlew>>,
    Option<MaybeKnown<MetadataDrive>>,
);

/// The header's values and the last slot's.
fn values(header: &OneromMetadataHeader) -> (Values, Values) {
    let slot = header
        .rom_slots
        .last()
        .and_then(|slot| slot.firmware_overrides.as_ref())
        .map_or((None, None), |overrides| {
            (overrides.data_slew(), overrides.data_drive())
        });
    ((header.data_slew(), header.data_drive()), slot)
}

/// Every pair of values reaches the metadata, set globally and set for a slot.
#[test]
fn every_value_reaches_the_metadata() {
    for (slew, stored_slew) in SLEWS {
        for (drive, stored_drive) in DRIVES {
            let keys = keys(Some(slew.name()), Some(drive.name()));
            let stored = (
                Some(MaybeKnown::Known(stored_slew)),
                Some(MaybeKnown::Known(stored_drive)),
            );

            let header = build(V0_8_3, &config(&keys, &[set(ROM, "")]));
            assert_eq!(values(&header), (stored, (None, None)), "global {keys}");

            let header = build(V0_8_3, &config("", &[set(ROM, &keys)]));
            assert_eq!(values(&header), ((None, None), stored), "slot {keys}");
        }
    }
}

/// Setting one leaves the other not set.
#[test]
fn each_value_is_set_alone() {
    let slow = Some(MaybeKnown::Known(MetadataSlew::DataSlewSlow));
    let ma4 = Some(MaybeKnown::Known(MetadataDrive::DataDrive4ma));
    let json = config(
        &keys(Some("slow"), None),
        &[set(ROM, &keys(None, Some("4mA")))],
    );
    assert_eq!(values(&build(V0_8_3, &json)), ((slow, None), (None, ma4)));
}

/// The settings don't change a slot's other overrides.
#[test]
fn standby_is_kept_beside_the_data_pin_values() {
    let fire = format!(r#""standby": true, {}"#, keys(Some("slow"), Some("12mA")));
    let header = build(V0_8_3, &config("", &[set(ROM, &fire)]));
    let overrides = header.rom_slots[0].firmware_overrides.as_ref().unwrap();
    assert_eq!(
        overrides.standby(),
        Some(MaybeKnown::Known(
            onerom_metadata::OverrideState::OverrideStateOn
        ))
    );
}

#[test]
fn absent_keys_read_not_set_and_arent_saved() {
    let json = config("", &[set(ROM, r#""cpu_freq": "150MHz""#)]);
    let none = (None, None);
    for version in [V0_8_2, V0_8_3] {
        assert_eq!(values(&build(version, &json)), (none, none), "{version}");
    }

    let saved = serde_json::to_string(from_json(V0_8_3, &json).unwrap().config()).unwrap();
    assert!(!saved.contains("data_slew"), "{saved}");
    assert!(!saved.contains("data_drive"), "{saved}");
}

/// A config reads back from its own saved JSON.
#[test]
fn a_config_saves_the_keys_as_written() {
    let global = keys(Some("slow"), Some("2mA"));
    let slot = keys(Some("fast"), Some("12mA"));
    let json = config(&global, &[set(ROM, &slot)]);
    let saved = serde_json::to_value(from_json(V0_8_3, &json).unwrap().config()).unwrap();
    assert_eq!(saved["data_slew"], "slow");
    assert_eq!(saved["data_drive"], "2mA");
    let fire = &saved["chip_sets"][0]["firmware_overrides"]["fire"];
    assert_eq!(fire["data_slew"], "fast");
    assert_eq!(fire["data_drive"], "12mA");
}

#[test]
fn an_unsupported_value_fails() {
    for keys in [
        keys(Some("medium"), None),
        keys(None, Some("6mA")),
        keys(None, Some("4")),
        r#""data_drive": 4"#.to_string(),
    ] {
        for json in [
            config(&keys, &[set(ROM, "")]),
            config("", &[set(ROM, &keys)]),
        ] {
            assert!(
                matches!(from_json(V0_8_3, &json), Err(Error::InvalidConfig { .. })),
                "{json}"
            );
        }
    }
}

/// Firmware before v0.8.3, for both the v1 and v2 builders.
#[test]
fn older_firmware_fails_with_any_of_the_keys() {
    for version in [
        V0_8_2,
        FirmwareVersion::new(0, 7, 3, 0),
        FirmwareVersion::new(0, 6, 0, 0),
    ] {
        for (keys, key) in [
            (keys(Some("slow"), None), "data_slew"),
            (keys(None, Some("4mA")), "data_drive"),
            // The defaults are values too.
            (keys(Some("fast"), None), "data_slew"),
            (keys(None, Some("8mA")), "data_drive"),
        ] {
            for json in [
                config(&keys, &[set(ROM, "")]),
                config("", &[set(ROM, &keys)]),
            ] {
                match from_json(version, &json) {
                    Err(Error::FirmwareTooOld {
                        feat,
                        version: v,
                        minimum,
                    }) => {
                        assert_eq!(
                            (feat, v, minimum),
                            (key, version, MIN_DATA_SLEW_DRIVE_VERSION)
                        );
                    }
                    other => panic!("{version}: {other:?}"),
                }
            }
        }
    }
}

#[test]
fn the_minimum_version_is_where_the_metadata_holds_the_values() {
    assert_eq!(metadata_generation_for(V0_8_2), Some(5));
    assert_eq!(
        metadata_generation_for(MIN_DATA_SLEW_DRIVE_VERSION),
        Some(6)
    );
}

#[test]
fn a_plugin_chip_set_fails_with_its_own_value() {
    for (keys, name) in [
        (keys(Some("slow"), None), "data_slew"),
        (keys(None, Some("4mA")), "data_drive"),
    ] {
        let json = config("", &[set(SYSTEM_PLUGIN, &keys), set(ROM, "")]);
        match from_json(V0_8_3, &json) {
            Err(Error::DataSlewDriveOnPlugin { plugin, key }) => {
                assert_eq!((plugin.as_str(), key), ("usb", name));
            }
            other => panic!("{other:?}"),
        }
    }
}

/// A deserialized builder doesn't pass through `from_json`.
#[test]
fn a_deserialized_builder_fails_to_build_with_a_plugins_value() {
    let json = config("", &[set(SYSTEM_PLUGIN, ""), set(ROM, "")]);
    let mut value = serde_json::to_value(from_json(V0_8_3, &json).unwrap()).unwrap();
    value["config"]["chip_sets"][0]["firmware_overrides"] =
        serde_json::json!({ "fire": { "data_slew": "slow" } });
    let builder: Builder = serde_json::from_value(value).unwrap();
    assert!(matches!(
        builder.build(props(V0_8_3)),
        Err(Error::DataSlewDriveOnPlugin { .. })
    ));
}

/// The global values apply beside a plugin.
#[test]
fn a_config_with_a_plugin_can_set_the_global_values() {
    let json = config(
        &keys(Some("slow"), Some("4mA")),
        &[set(SYSTEM_PLUGIN, ""), set(ROM, "")],
    );
    let stored = (
        Some(MaybeKnown::Known(MetadataSlew::DataSlewSlow)),
        Some(MaybeKnown::Known(MetadataDrive::DataDrive4ma)),
    );
    assert_eq!(values(&build(V0_8_3, &json)), (stored, (None, None)));
}

/// The config recovered from an image has every value the image was built
/// with.
#[test]
fn a_recovered_config_has_the_values() {
    let recovered = |json: &str| -> Config {
        let (header, roms) = build_with_roms(V0_8_3, json);
        // The only slot's image is at the start of the ROM data.
        let image = roms[..header.rom_slots[0].size as usize].to_vec();
        let recovered = recover_config(&header, &[Some(image)]).unwrap();
        assert!(recovered.problems.is_empty(), "{:?}", recovered.problems);
        recovered.config
    };
    let fire = |config: &Config| {
        config.chip_sets[0]
            .firmware_overrides
            .as_ref()
            .and_then(|overrides| overrides.fire.as_ref())
            .map_or((None, None), |fire| (fire.data_slew, fire.data_drive))
    };
    for (slew, _) in SLEWS {
        for (drive, _) in DRIVES {
            let keys = keys(Some(slew.name()), Some(drive.name()));
            let set_values = (Some(slew), Some(drive));

            let global = recovered(&config(&keys, &[set(ROM, "")]));
            assert_eq!((global.data_slew, global.data_drive), set_values);
            assert_eq!(fire(&global), (None, None));

            let slot = recovered(&config("", &[set(ROM, &keys)]));
            assert_eq!((slot.data_slew, slot.data_drive), (None, None));
            assert_eq!(fire(&slot), set_values);
        }
    }
}

#[test]
fn values_parse_from_the_command_lines_spellings() {
    for (text, slew) in [
        ("slow", Some(DataSlew::Slow)),
        ("Fast", Some(DataSlew::Fast)),
        ("medium", None),
        ("", None),
    ] {
        assert_eq!(DataSlew::try_from_str(text), slew, "{text}");
    }
    for (text, drive) in [
        ("2", Some(DataDrive::Ma2)),
        ("4ma", Some(DataDrive::Ma4)),
        ("8mA", Some(DataDrive::Ma8)),
        ("12", Some(DataDrive::Ma12)),
        ("12MA", Some(DataDrive::Ma12)),
        ("1", None),
        ("6mA", None),
        ("mA", None),
        ("4 mA", None),
        ("", None),
    ] {
        assert_eq!(DataDrive::try_from_str(text), drive, "{text}");
    }
}
