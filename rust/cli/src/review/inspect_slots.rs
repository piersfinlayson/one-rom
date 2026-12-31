// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! `inspect slots`.

use super::{
    UNRECOGNISED, damaged_header_flash, failed, flash_without_firmware, newer_firmware_flash,
    unrecognised_reasons,
};
use crate::inspect::unrecognised_firmware_error;

/// Prints what `inspect slots --unrecognised` prints for a stopped board whose
/// flash holds `image` and whose OTP isn't commissioned. Only the failure
/// comes from running the code.
async fn inspect_slots(image: Vec<u8>) {
    let reasons = unrecognised_reasons(image).await;
    println!("$ onerom inspect slots --unrecognised");
    println!("~ {UNRECOGNISED}");
    failed(unrecognised_firmware_error(&reasons));
}

/// Firmware newer than this build reads. The parser provides one reason.
#[tokio::test]
async fn newer_firmware() {
    inspect_slots(newer_firmware_flash()).await;
}

/// A v0.8.0 header with a null build date pointer, whose metadata is zeros.
/// The parser provides two reasons.
#[tokio::test]
async fn a_damaged_header() {
    inspect_slots(damaged_header_flash()).await;
}

/// Erased flash, then flash reading all zeros. The parser doesn't provide a
/// reason for either.
#[tokio::test]
async fn no_one_rom_firmware() {
    for (name, image) in flash_without_firmware() {
        println!("### {name}");
        inspect_slots(image).await;
        println!();
    }
}

#[tokio::test]
async fn reserved_pins() {
    use crate::inspect::{reserved_pins_line, slot_count_line, slot_heading};
    use crate::test_board::image_2364;
    use onerom_cli::image::parse_firmware;

    let image = parse_firmware(&image_2364(3, &["sel_c", "x1"]).await).await;
    println!("$ onerom inspect slots");
    println!("~ One ROM Fire 24 F - Firmware: v0.8.0 State: Running Serial: DE3F9C232F655B6B");
    println!("  {}", slot_count_line(3, Some(0), false));
    if let Some(line) = reserved_pins_line(&image) {
        println!("  {line}");
    }
    println!("  {}", slot_heading(0, true, false));
    println!("~     Chip 0: 2364");
}

/// Slot 0 is selected, serving and then in standby. Only the slot count and
/// slot headings come from running the code.
#[test]
fn serving_and_standby() {
    use crate::inspect::{slot_count_line, slot_heading};

    for (state, standby) in [("serving", false), ("in standby", true)] {
        println!("### {state}");
        println!("$ onerom inspect slots");
        println!("~ One ROM Fire 24 F - Firmware: v0.8.0 State: Running Serial: DE3F9C232F655B6B");
        println!("  {}", slot_count_line(3, Some(0), standby));
        for slot in 0..3 {
            println!("  {}", slot_heading(slot, slot == 0, standby));
            println!("~     Chip 0: 2364");
        }
        println!();
    }
}

/// A selected slot in standby, whose only firmware override boots it into
/// standby. The override lines come from running the code.
#[test]
fn a_standby_override() {
    use crate::inspect::{override_lines, slot_count_line, slot_heading};
    use onerom_metadata::{MaybeKnown, OneromFirmwareOverrides, OverrideState};

    let mut overrides = OneromFirmwareOverrides::default();
    overrides.override_states.standby = Some(MaybeKnown::Known(OverrideState::OverrideStateOn));
    println!("$ onerom inspect slots");
    println!("~ One ROM Fire 24 F - Firmware: v0.8.0 State: Running Serial: DE3F9C232F655B6B");
    println!("  {}", slot_count_line(1, Some(0), true));
    println!("  {}", slot_heading(0, true, true));
    for line in override_lines(&overrides, false) {
        println!("  {line}");
    }
    println!("~     Chip 0: 2364");
}

/// The address monitor's minimum CS-active time set globally and for slot 0,
/// then not set. The device and chip lines don't come from running the code.
#[tokio::test]
async fn addr_mon_min_cs_act_ns() {
    use crate::inspect::{
        addr_mon_min_cs_act_line, slot_count_line, slot_heading, slot_override_lines,
    };
    use crate::test_board::image_addr_mon;
    use onerom_cli::image::parse_firmware;

    for (case, global, slots) in [
        ("set", Some(140), [Some(300), None]),
        ("not set", None, [None, None]),
    ] {
        println!("### {case}");
        let image = parse_firmware(&image_addr_mon(global, &slots).await).await;
        let metadata = image
            .as_schema()
            .and_then(|onerom| onerom.metadata())
            .unwrap();
        println!("$ onerom inspect slots");
        println!("~ One ROM Fire 24 F - Firmware: v0.8.1 State: Running Serial: DE3F9C232F655B6B");
        println!("  {}", slot_count_line(slots.len(), Some(0), false));
        if let Some(line) = addr_mon_min_cs_act_line(&image) {
            println!("  {line}");
        }
        for (n, slot) in metadata.rom_slots.iter().enumerate() {
            println!("  {}", slot_heading(n, n == 0, false));
            for line in slot_override_lines(slot) {
                println!("{line}");
            }
            println!("~     Chip 0: 2364");
        }
        println!();
    }
}

/// The data pins' slew rate and drive strength set globally and for slot 0,
/// then not set. The device and chip lines don't come from running the code.
#[tokio::test]
async fn data_slew_and_drive() {
    use crate::inspect::{
        global_data_pin_lines, slot_count_line, slot_heading, slot_override_lines,
    };
    use crate::test_board::image_data_slew_drive;
    use onerom_cli::image::parse_firmware;
    use serde_json::json;

    for (case, global, slot_0) in [
        (
            "set",
            json!({ "data_slew": "slow", "data_drive": "2mA" }),
            json!({ "data_slew": "fast", "data_drive": "12mA" }),
        ),
        ("not set", json!({}), json!({})),
    ] {
        println!("### {case}");
        let slots = [slot_0, json!({})];
        let image = parse_firmware(&image_data_slew_drive(global, &slots).await).await;
        let metadata = image
            .as_schema()
            .and_then(|onerom| onerom.metadata())
            .unwrap();
        println!("$ onerom inspect slots");
        println!("~ One ROM Fire 24 F - Firmware: v0.8.3 State: Running Serial: DE3F9C232F655B6B");
        println!("  {}", slot_count_line(slots.len(), Some(0), false));
        for line in global_data_pin_lines(&image) {
            println!("  {line}");
        }
        for (n, slot) in metadata.rom_slots.iter().enumerate() {
            println!("  {}", slot_heading(n, n == 0, false));
            for line in slot_override_lines(slot) {
                println!("{line}");
            }
            println!("~     Chip 0: 2364");
        }
        println!();
    }
}
