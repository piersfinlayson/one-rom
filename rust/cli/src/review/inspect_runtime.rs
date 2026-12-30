// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! `inspect runtime`.

use onerom_cli::Error;
use onerom_cli::image::parse_firmware;
use onerom_config::fw::FirmwareVersion;
use onerom_metadata::{DataDrive, DataSlew, FireVreg, MaybeKnown, OneromRuntimeInfo};
use serde_json::json;

use super::failed;
use crate::inspect_runtime::{Running, check_version, output_lines};
use crate::test_board::image_data_slew_drive;

/// Nothing set, the status LED then turned off, and settings in slot 1 with a
/// global address monitor time. The device line and the runtime info values
/// don't come from running the code.
#[tokio::test]
async fn settings() {
    let base = |mhz, overclock, led, vreg, slew| {
        let mut runtime = OneromRuntimeInfo::default();
        runtime.sysclk_mhz = mhz;
        runtime.overclock_enabled = overclock;
        runtime.status_led_enabled = led;
        runtime.swd_enabled = 1;
        runtime.fire_vreg = MaybeKnown::Known(vreg);
        runtime.data_slew_drive.slew = Some(MaybeKnown::Known(slew));
        runtime.data_slew_drive.drive = Some(MaybeKnown::Known(DataDrive::DataDrive8ma));
        runtime
    };
    let (stock, fast) = (FireVreg::FireVregStock, DataSlew::DataSlewFast);
    let (raised, slow) = (FireVreg::FireVreg115v, DataSlew::DataSlewSlow);
    let slot_1 = json!({
        "cpu_freq": "200MHz", "overclock": true, "vreg": "1.15V", "data_slew": "slow"
    });
    let unset = [json!({}), json!({})];
    let set = [json!({}), slot_1];
    let global = json!({ "addr_mon_min_cs_act_ns": 140 });
    for (case, slot, mut runtime, global, slots) in [
        (
            "nothing set",
            0,
            base(150, 0, 1, stock, fast),
            json!({}),
            &unset,
        ),
        (
            "status LED turned off",
            0,
            base(150, 0, 0, stock, fast),
            json!({}),
            &unset,
        ),
        ("set", 1, base(200, 1, 1, raised, slow), global, &set),
    ] {
        println!("### {case}");
        let image = parse_firmware(&image_data_slew_drive(global, slots).await).await;
        let header = image
            .as_schema()
            .and_then(|onerom| onerom.metadata())
            .unwrap();
        runtime.current_rom_slot = Some(header.rom_slots[slot].clone());
        let running = Running {
            header,
            runtime: &runtime,
            boot_slot: Some(slot as u8),
            version: FirmwareVersion::new(0, 8, 3, 0),
            board: image.get_board(),
        };
        println!("$ onerom inspect runtime");
        println!("~ One ROM Fire 24 F - Firmware: v0.8.3 State: Running Serial: DE3F9C232F655B6B");
        for line in output_lines(Some(slot), false, &running.settings()) {
            println!("{line}");
        }
        println!();
    }
}

/// A stopped One ROM, then firmware before v0.7.0.
#[test]
fn failures() {
    println!("$ onerom inspect runtime");
    failed(Error::NotRunning);
    println!();
    println!("$ onerom inspect runtime");
    failed(check_version(FirmwareVersion::new(0, 6, 0, 0)).unwrap_err());
}
