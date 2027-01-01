// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! `firmware build`.

use onerom_cli::plugin::PluginType;
use onerom_config::fw::FirmwareVersion;
use tempfile::TempDir;

use super::{command_of, failed, written_failure};
use crate::args::Commands;
use crate::args::firmware::FirmwareCommands;
use crate::firmware::{cmd_build, resolve_build_plugins};
use crate::test_board::{
    Files as ServedFiles, IMAGE_27C400, IMAGE_2364, base_firmware, base_firmware_patch,
    config_27c400, config_2364, firmware_releases, plugin_catalogue, published_plugin,
    published_plugin_for, stub_plugin,
};

/// The files a `firmware build` line refers to, in a temporary directory:
/// - `base.bin`, base firmware
/// - `sets.json`, a config of 27C400 chip sets whose images are beside it
pub(super) struct Files {
    dir: TempDir,
}

impl Files {
    /// Base firmware for v0.`minor`.0 and a config of `sets` chip sets.
    pub(super) fn new(minor: u16, sets: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("base.bin"), base_firmware(minor)).unwrap();
        std::fs::write(
            dir.path().join("sets.json"),
            config_27c400(sets, dir.path()),
        )
        .unwrap();
        for n in 0..sets {
            let image = vec![n as u8; IMAGE_27C400];
            std::fs::write(dir.path().join(format!("{n}.bin")), image).unwrap();
        }
        Self { dir }
    }

    /// Base firmware for v0.`minor`.0 and a config of 2364 chip sets.
    pub(super) fn with_2364(minor: u16, sets: &[&str], reserved: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("base.bin"), base_firmware(minor)).unwrap();
        std::fs::write(
            dir.path().join("sets.json"),
            config_2364(sets, dir.path(), reserved),
        )
        .unwrap();
        let chips: usize = sets
            .iter()
            .map(|set_type| if *set_type == "single" { 1 } else { 2 })
            .sum();
        for n in 0..chips {
            let image = vec![n as u8; IMAGE_2364];
            std::fs::write(dir.path().join(format!("{n}.bin")), image).unwrap();
        }
        Self { dir }
    }

    /// `line`'s words, with each file it refers to in the directory.
    pub(super) fn words(&self, line: &str) -> Vec<String> {
        line.split_whitespace()
            .map(|word| match word {
                "base.bin" | "sets.json" | "out.bin" | "saved.json" => {
                    self.dir.path().join(word).display().to_string()
                }
                word => match word.strip_prefix("file=") {
                    Some(slot) => format!("file={}", self.dir.path().join(slot).display()),
                    None => word.to_string(),
                },
            })
            .collect()
    }
}

const V0_8_0: FirmwareVersion = FirmwareVersion::new(0, 8, 0, 0);
const V0_8_2: FirmwareVersion = FirmwareVersion::new(0, 8, 2, 0);
const V0_9_0: FirmwareVersion = FirmwareVersion::new(0, 9, 0, 0);

/// Writes the stub system plugin for firmware `version` and returns its path.
fn write_plugin(files: &Files, name: &str, version: FirmwareVersion) -> String {
    let path = files.dir.path().join(name);
    std::fs::write(&path, stub_plugin(PluginType::System, version)).unwrap();
    path.display().to_string()
}

/// Prints the transcript of `line`, which starts `onerom firmware build`, with
/// `files`. There isn't a One ROM connected.
async fn build(line: &str, files: &Files) {
    println!("$ {line}");
    let words = files.words(line);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let (command, options) = command_of(&words);
    let Commands::Firmware(firmware) = command else {
        panic!("not firmware");
    };
    let FirmwareCommands::Build(args) = firmware.command else {
        panic!("not firmware build");
    };
    match cmd_build(&options, &args).await {
        Ok(()) => println!("~ (built)"),
        Err(e) => failed(e),
    }
}

#[test]
fn help() {
    super::help(&["onerom", "firmware", "build", "--help"]);
}

/// `--no-plugin` with a `--slot` that places a plugin. The CLI refuses before
/// it reads a file.
#[tokio::test]
async fn no_plugin_with_a_slot_plugin() {
    let files = Files::new(8, 1);
    let line = "onerom firmware build --board fire-24-f --base-firmware base.bin --slot file=plugin.bin,type=SystemPlugin --slot file=0.bin,type=27C400 --no-plugin";
    build(line, &files).await;
}

/// `--size L` for fire-24-f, which doesn't support external flash. The CLI
/// refuses before it reads a file.
#[tokio::test]
async fn size_l_for_a_board_without_external_flash() {
    let files = Files::new(8, 1);
    let line = "onerom firmware build --board fire-24-f --size L --config sets.json --base-firmware base.bin --no-plugin";
    build(line, &files).await;
}

/// Four 512KB sets for fire-40-a, which supports external flash. The fourth
/// doesn't fit on the first chip, so an M build fails.
#[tokio::test]
async fn a_set_that_doesnt_fit_an_m_board() {
    let files = Files::new(8, 4);
    let line = "onerom firmware build --board fire-40-a --config sets.json --base-firmware base.bin --no-plugin";
    build(line, &files).await;
}

/// The same four sets with v0.7.0 firmware, which supports only M, so
/// `--size` isn't advised.
#[tokio::test]
async fn a_set_that_doesnt_fit_with_firmware_before_0_8_0() {
    let files = Files::new(7, 4);
    let line = "onerom firmware build --board fire-40-a --config sets.json --base-firmware base.bin --no-plugin";
    build(line, &files).await;
}

/// An image larger than an M fire-40-a's flash. The builder stops a set that
/// doesn't fit before the image is assembled, so this is written from the code.
#[tokio::test]
async fn an_image_larger_than_the_flash() {
    use onerom_config::fw::{FirmwareProperties, ServeAlg};
    use onerom_config::hw::{Board, BoardSize};
    use onerom_config::mcu::Variant;
    use onerom_metadata::FlashRegions;

    println!("### an image 4KB larger than an M fire-40-a's flash");
    let version = V0_8_0;
    let props = FirmwareProperties::new(
        version,
        Board::Fire40A,
        Variant::RP2350,
        ServeAlg::Default,
        false,
    )
    .unwrap()
    .with_board_size(BoardSize::M);
    let slots_start = FlashRegions::new(version).slots_start as usize;
    let roms = vec![0; 2 * 1024 * 1024 - slots_start + 4096];
    let error = onerom_app::assemble_image(&props, base_firmware(8), vec![0; 1024], roms)
        .await
        .unwrap_err();
    written_failure(&error.into());
}

#[tokio::test]
async fn base_firmware_newer_than_this_build_supports() {
    let files = Files::new(10, 1);
    let line = "onerom firmware build --board fire-40-a --config sets.json --base-firmware base.bin --no-plugin";
    println!("### a v0.10.0 file");
    build(line, &files).await;

    println!();
    println!("### a v0.10.0 file larger than the firmware region");
    let mut firmware = base_firmware(10);
    firmware.resize(firmware.len() + 4096, 0xff);
    std::fs::write(files.dir.path().join("base.bin"), firmware).unwrap();
    build(line, &files).await;

    println!();
    println!("### the v0.10.0 release");
    written_failure(&onerom_cli::Error::ReleaseTooNew {
        version: FirmwareVersion::new(0, 10, 0, 0),
    });
}

#[tokio::test]
async fn base_firmware_larger_than_its_region() {
    for (minor, patch) in [(8, 2), (9, 0)] {
        println!("### a v0.{minor}.{patch} file");
        let files = Files::with_2364(minor, &["single"], &[]);
        let mut firmware = base_firmware_patch(minor, patch);
        firmware.resize(firmware.len() + 4096, 0xff);
        std::fs::write(files.dir.path().join("base.bin"), firmware).unwrap();
        let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
        build(line, &files).await;
        println!();
    }
}

/// 31 2364s fill a fire-24-a's flash with v0.8.2. Each uses 64KB.
#[tokio::test]
async fn a_config_that_no_longer_fits_with_v0_9_0() {
    for (minor, patch) in [(8, 2), (9, 0)] {
        println!("### v0.{minor}.{patch} base firmware");
        let files = Files::with_2364(minor, &["single"; 31], &[]);
        let firmware = base_firmware_patch(minor, patch);
        std::fs::write(files.dir.path().join("base.bin"), firmware).unwrap();
        // --boot-slot avoids a warning about the image select jumpers
        let line = "onerom firmware build --board fire-24-a --config sets.json --base-firmware base.bin --output out.bin --boot-slot 0 --no-plugin";
        build(line, &files).await;
        println!();
    }
}

/// A fire-24-a has space for 28 2364s and both plugins with v0.9.0.
#[tokio::test]
async fn a_set_that_doesnt_fit_beside_two_plugins() {
    let files = Files::with_2364(9, &["single"; 29], &[]);
    let user = files.dir.path().join("my-user-plugin.bin");
    std::fs::write(&user, stub_plugin(PluginType::User, V0_9_0)).unwrap();
    write_plugin(&files, "my-plugin.bin", V0_9_0);
    let line = "onerom firmware build --board fire-24-a --config sets.json --base-firmware base.bin --output out.bin --boot-slot 0 --plugin file=my-plugin.bin --plugin file=my-user-plugin.bin";
    build(line, &files).await;
}

#[tokio::test]
async fn a_plugin_file_with_another_api_version() {
    for (firmware, plugin) in [(V0_9_0, V0_8_2), (V0_8_2, V0_9_0)] {
        println!("### v{firmware} base firmware");
        let files = Files::with_2364(firmware.minor(), &["single"], &[]);
        let base = base_firmware_patch(firmware.minor(), firmware.patch());
        std::fs::write(files.dir.path().join("base.bin"), base).unwrap();
        write_plugin(&files, "my-plugin.bin", plugin);
        let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --plugin file=my-plugin.bin";
        build(line, &files).await;
        println!();
    }
}

/// ostrich's only release is for firmware before v0.9.0. The list of firmware
/// releases can't be downloaded in the second case.
#[tokio::test]
async fn a_plugin_without_a_compatible_release() {
    let (_, published) = published_plugin(PluginType::User, "ostrich");
    let mut served = published.0;
    served.push(plugin_catalogue());
    let line = "onerom firmware build --board fire-24-f --version 0.9.0 --slot file=kernal.bin,type=2364,cs1=active-low --plugin ostrich";
    let releases = firmware_releases(&["0.9.0", "0.8.2", "0.8.1"]);
    for listed in [true, false] {
        let mut served = served.clone();
        if listed {
            served.push(releases.clone());
        } else {
            println!("### the list of firmware releases can't be downloaded");
        }
        println!("$ {line}");
        let error = resolve_build_plugins(
            &["ostrich".to_string()],
            false,
            None,
            false,
            &V0_9_0,
            &ServedFiles(served),
        )
        .await
        .unwrap_err();
        failed(error);
        println!();
    }
}

#[tokio::test]
async fn a_plugin_with_a_newer_api_version() {
    println!(
        "$ onerom firmware build --board fire-24-f --version 0.9.0 --slot file=kernal.bin,type=2364,cs1=active-low --plugin ostrich"
    );
    let (_, ServedFiles(mut served)) = published_plugin_for(PluginType::User, "ostrich", V0_9_0);
    for (url, file) in &mut served {
        if url.ends_with("releases.json") {
            let mut releases: serde_json::Value = serde_json::from_slice(file).unwrap();
            releases["releases"][0]["api_version"] = serde_json::json!(3);
            *file = releases.to_string().into_bytes();
        }
    }
    served.push(plugin_catalogue());
    let error = resolve_build_plugins(
        &["ostrich".to_string()],
        false,
        None,
        false,
        &V0_9_0,
        &ServedFiles(served),
    )
    .await
    .unwrap_err();
    failed(error);
}

/// Three sets for L with v0.7.0 firmware, which supports only M. They'd fit
/// an M board.
#[tokio::test]
async fn a_size_other_than_m_with_firmware_before_0_8_0() {
    let files = Files::new(7, 3);
    let line = "onerom firmware build --board fire-40-a --size L --config sets.json --base-firmware base.bin --no-plugin";
    build(line, &files).await;
}

#[tokio::test]
async fn an_image_larger_than_its_chip_type() {
    let files = Files::with_2364(8, &["single"], &[]);
    std::fs::write(files.dir.path().join("0.bin"), vec![0; 2 * IMAGE_2364]).unwrap();
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
    build(line, &files).await;
}

/// An Intel HEX image that doesn't decode, in the first ROM slot behind a
/// system plugin.
#[tokio::test]
async fn an_intel_hex_image_that_does_not_decode() {
    let files = Files::with_2364(8, &["single"], &[]);
    let dir = files.dir.path();
    std::fs::write(dir.join("basic.hex"), ":10000000ZZ\n").unwrap();
    let plugin = write_plugin(&files, "stub-system-plugin.bin", V0_8_0);
    let config = serde_json::json!({
        "version": 1,
        "description": "Plugin and a damaged Intel HEX image",
        "rom_sets": [
            { "type": "single", "roms": [{ "file": plugin, "type": "system_plugin" }] },
            { "type": "single", "roms": [{
                "file": dir.join("basic.hex"),
                "label": "basic.hex",
                "type": "2364",
                "cs1": "active_low",
                "format": "ihex"
            }] }
        ]
    });
    std::fs::write(dir.join("sets.json"), config.to_string()).unwrap();
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin";
    build(line, &files).await;
}

#[tokio::test]
async fn verbose_images_and_their_jumpers() {
    let files = Files::with_2364(8, &["single"; 5], &[]);
    let line = "onerom --verbose firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
    build(line, &files).await;
}

/// SEL_D becomes image select bit 2.
#[tokio::test]
async fn verbose_images_with_a_reserved_pin() {
    let files = Files::with_2364(8, &["single"; 5], &[]);
    let line = "onerom --verbose firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --reserve-pin sel_c --no-plugin";
    build(line, &files).await;
}

/// Four image select pins less two reserved provide 4 combinations for 5 images.
#[tokio::test]
async fn verbose_an_image_the_jumpers_cannot_select() {
    let files = Files::with_2364(8, &["single"; 5], &[]);
    let line = "onerom --verbose firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --reserve-pin sel_c --reserve-pin sel_d --no-plugin";
    build(line, &files).await;
}

/// Every jumper setting selects the one image.
#[tokio::test]
async fn verbose_one_image() {
    let files = Files::with_2364(8, &["single"], &[]);
    let line = "onerom --verbose firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
    build(line, &files).await;
}

#[tokio::test]
async fn verbose_turbo_boot() {
    let files = Files::with_2364(8, &["single"], &[]);
    let line = "onerom --verbose firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --turbo-boot --no-plugin";
    build(line, &files).await;
}

#[tokio::test]
async fn slots_the_jumpers_cannot_select() {
    let files = Files::with_2364(8, &["single"; 5], &[]);
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --reserve-pin sel_c --reserve-pin sel_d --no-plugin";
    build(line, &files).await;
    println!();
    let line = "onerom firmware build --board fire-24-c --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
    build(line, &files).await;
    println!();
    let files = Files::with_2364(8, &["single"; 3], &[]);
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --reserve-pin sel_b --reserve-pin sel_c --reserve-pin sel_d --no-plugin";
    build(line, &files).await;
    println!();
    let files = Files::with_2364(8, &["single"; 2], &[]);
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --reserve-pin sel_a --reserve-pin sel_b --reserve-pin sel_c --reserve-pin sel_d --no-plugin";
    build(line, &files).await;
}

/// - GPIO 23 isn't wired to an image select pin, X1 or X2.
/// - A fire-24-f doesn't have SEL_E.
#[tokio::test]
async fn a_pin_that_cannot_be_reserved() {
    let files = Files::with_2364(8, &["single"], &[]);
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --reserve-pin gpio23 --no-plugin";
    build(line, &files).await;
    for entry in ["sel_e", "banana"] {
        println!();
        let files = Files::with_2364(8, &["single"], &[entry]);
        let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
        println!("~ sets.json has \"reserved_pins\": [\"{entry}\"]");
        build(line, &files).await;
    }
}

#[test]
fn a_reserve_pin_that_isnt_a_pin_name() {
    super::help(&[
        "onerom",
        "firmware",
        "build",
        "--board",
        "fire-24-f",
        "--reserve-pin",
        "banana",
    ]);
}

#[tokio::test]
async fn reserved_pins_with_firmware_before_0_8_0() {
    let files = Files::with_2364(7, &["single"], &[]);
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --reserve-pin sel_c --no-plugin";
    build(line, &files).await;
}

/// - A banked set fails with X1 reserved.
/// - A single set on a fire-24-a builds with X1 and X2 reserved, although its
///   address read window spans them.
#[tokio::test]
async fn a_banked_set_with_x1_reserved() {
    let files = Files::with_2364(8, &["single", "banked"], &[]);
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --reserve-pin x1 --no-plugin";
    build(line, &files).await;
    println!();
    let files = Files::with_2364(8, &["single"], &[]);
    let line = "onerom firmware build --board fire-24-a --config sets.json --base-firmware base.bin --output out.bin --reserve-pin x1 --reserve-pin x2 --no-plugin";
    build(line, &files).await;
}

/// A fire-32-b doesn't support a 2364.
#[tokio::test]
async fn a_slot_the_board_doesnt_support() {
    let files = Files::with_2364(8, &["single"], &[]);
    let line = "onerom firmware build --board fire-32-b --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
    build(line, &files).await;
}

/// A standby slot without a file fails with v0.7.0 firmware and builds with
/// v0.8.0 firmware.
#[tokio::test]
async fn a_standby_slot_without_a_file() {
    let line = "onerom firmware build --board fire-24-f --base-firmware base.bin --output out.bin --slot type=2364,cs1=active-low,standby=on --no-plugin";
    build(line, &Files::with_2364(7, &[], &[])).await;
    println!();
    build(line, &Files::with_2364(8, &[], &[])).await;
}

/// Adds a set holding `chip` as the first set in sets.json.
fn add_plugin(files: &Files, chip: serde_json::Value) {
    let path = files.dir.path().join("sets.json");
    let mut config: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["chip_sets"]
        .as_array_mut()
        .unwrap()
        .insert(0, serde_json::json!({ "type": "single", "chips": [chip] }));
    std::fs::write(&path, config.to_string()).unwrap();
}

/// The usb plugin referred to by name, for v0.8.0 firmware.
#[tokio::test]
#[ignore = "hits the live images server; run explicitly with --ignored"]
async fn verbose_a_plugin_by_name() {
    let files = Files::with_2364(8, &["single"], &[]);
    add_plugin(
        &files,
        serde_json::json!({ "type": "system_plugin", "plugin": "usb" }),
    );
    println!(r#"~ sets.json has {{ "type": "system_plugin", "plugin": "usb" }}"#);
    let line = "onerom --verbose firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin";
    build(line, &files).await;
}

/// The user plugin host-control in the system plugin's slot, by name and by
/// URL.
#[tokio::test]
#[ignore = "hits the live images server; run explicitly with --ignored"]
async fn a_user_plugin_as_the_system_plugin() {
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin";
    let url = "https://images.onerom.org/plugins/user/host-control/v0.1.5/plugin.bin";
    for (key, value) in [("plugin", "host-control"), ("file", url)] {
        let files = Files::with_2364(8, &["single"], &[]);
        add_plugin(
            &files,
            serde_json::json!({ "type": "system_plugin", key: value }),
        );
        println!(r#"~ sets.json has {{ "type": "system_plugin", "{key}": "{value}" }}"#);
        build(line, &files).await;
        println!();
    }
}

/// `--plugin usb` is saved by name.
#[tokio::test]
#[ignore = "hits the live images server; run explicitly with --ignored"]
async fn save_config_with_a_plugin_by_name() {
    let files = Files::with_2364(8, &["single"], &[]);
    let line = "onerom firmware build --board fire-24-f --slot file=0.bin,type=2364,cs1=active-low --base-firmware base.bin --output out.bin --plugin usb --save-config saved.json";
    build(line, &files).await;
    println!("$ cat saved.json");
    match std::fs::read_to_string(files.dir.path().join("saved.json")) {
        Ok(saved) => println!("{saved}"),
        Err(e) => println!("{e}"),
    }
}

/// A 2364 chip with a file and a plugin.
#[tokio::test]
async fn a_plugin_by_name_on_a_rom_chip() {
    let files = Files::with_2364(8, &["single"], &[]);
    let path = files.dir.path().join("sets.json");
    let mut config: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["chip_sets"][0]["chips"][0]["plugin"] = serde_json::json!("usb");
    std::fs::write(&path, config.to_string()).unwrap();
    println!(
        r#"~ sets.json has {{ "file": "0.bin", "type": "2364", "cs1": "active_low", "plugin": "usb" }}"#
    );
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
    build(line, &files).await;
}

/// A plugin chip with a plugin and a file.
#[tokio::test]
async fn a_plugin_by_name_and_by_file() {
    let files = Files::with_2364(8, &["single"], &[]);
    let plugin = write_plugin(&files, "stub-system-plugin.bin", V0_8_0);
    add_plugin(
        &files,
        serde_json::json!({ "type": "system_plugin", "plugin": "usb", "file": plugin }),
    );
    println!(
        r#"~ sets.json has {{ "type": "system_plugin", "plugin": "usb", "file": "stub-system-plugin.bin" }}"#
    );
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin";
    build(line, &files).await;
}

/// --plugin with a name that isn't published, without a type and with one.
#[tokio::test]
#[ignore = "hits the live images server; run explicitly with --ignored"]
async fn a_plugin_option_that_isnt_published() {
    let files = Files::with_2364(8, &["single"], &[]);
    for plugins in ["--plugin nosuch", "--plugin usb --plugin user/usb"] {
        let line = format!(
            "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin {plugins}"
        );
        build(&line, &files).await;
        println!();
    }
}

/// A plugin name that isn't published.
#[tokio::test]
#[ignore = "hits the live images server; run explicitly with --ignored"]
async fn a_plugin_by_name_that_isnt_published() {
    let files = Files::with_2364(8, &["single"], &[]);
    add_plugin(
        &files,
        serde_json::json!({ "type": "system_plugin", "plugin": "usbb" }),
    );
    println!(r#"~ sets.json has {{ "type": "system_plugin", "plugin": "usbb" }}"#);
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin";
    build(line, &files).await;
}

/// Edits sets.json with `edit`.
fn edit_config(files: &Files, edit: impl FnOnce(&mut serde_json::Value)) {
    let path = files.dir.path().join("sets.json");
    let mut config: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    edit(&mut config);
    std::fs::write(&path, config.to_string()).unwrap();
}

/// Base firmware for v0.8.1 and a config of one 2364 chip set.
fn files_for_0_8_1() -> Files {
    let files = Files::with_2364(8, &["single"], &[]);
    std::fs::write(files.dir.path().join("base.bin"), base_firmware_patch(8, 1)).unwrap();
    files
}

#[tokio::test]
async fn a_global_addr_mon_min_cs_act_ns_above_the_maximum() {
    let files = files_for_0_8_1();
    edit_config(&files, |config| {
        config["addr_mon_min_cs_act_ns"] = serde_json::json!(3000);
    });
    println!(r#"~ sets.json has "addr_mon_min_cs_act_ns": 3000"#);
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
    build(line, &files).await;
}

/// The usb plugin is added when a plugin isn't specified.
#[tokio::test]
#[ignore = "hits the live images server; run explicitly with --ignored"]
async fn verbose_the_default_plugin() {
    let files = Files::with_2364(8, &["single"], &[]);
    let line = "onerom --verbose firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin";
    build(line, &files).await;
}

/// The usb plugin doesn't have a release that supports firmware v0.5.10.
#[tokio::test]
#[ignore = "hits the live images server; run explicitly with --ignored"]
async fn the_default_plugin_for_firmware_it_doesnt_support() {
    let files = Files::with_2364(8, &["single"], &[]);
    let line = "onerom firmware build --board fire-24-c --version 0.5.10 --slot file=0.bin,type=2364,cs1=active-low --output out.bin";
    build(line, &files).await;
}

#[tokio::test]
async fn a_slot_addr_mon_min_cs_act_ns_above_the_maximum() {
    let files = files_for_0_8_1();
    edit_config(&files, |config| {
        config["chip_sets"][0]["firmware_overrides"] =
            serde_json::json!({ "fire": { "addr_mon_min_cs_act_ns": 3000 } });
    });
    println!(
        r#"~ slot 0 in sets.json has "firmware_overrides": {{ "fire": {{ "addr_mon_min_cs_act_ns": 3000 }} }}"#
    );
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
    build(line, &files).await;
}

#[tokio::test]
async fn a_plugin_slot_with_addr_mon_min_cs_act_ns() {
    let files = files_for_0_8_1();
    let plugin = write_plugin(&files, "stub-system-plugin.bin", V0_8_0);
    add_plugin(
        &files,
        serde_json::json!({ "type": "system_plugin", "file": plugin }),
    );
    edit_config(&files, |config| {
        config["chip_sets"][0]["firmware_overrides"] =
            serde_json::json!({ "fire": { "addr_mon_min_cs_act_ns": 140 } });
    });
    println!(r#"~ sets.json has {{ "type": "system_plugin", "file": "stub-system-plugin.bin" }}"#);
    println!(
        r#"~ the stub-system-plugin plugin in sets.json has "firmware_overrides": {{ "fire": {{ "addr_mon_min_cs_act_ns": 140 }} }}"#
    );
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin";
    build(line, &files).await;
}

#[tokio::test]
async fn addr_mon_min_cs_act_ns_with_firmware_before_0_8_1() {
    let files = Files::with_2364(8, &["single"], &[]);
    edit_config(&files, |config| {
        config["addr_mon_min_cs_act_ns"] = serde_json::json!(140);
    });
    println!(r#"~ sets.json has "addr_mon_min_cs_act_ns": 140"#);
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
    build(line, &files).await;
}

/// The option over a config, then with a `--slot` setting the slot's own
/// value.
#[tokio::test]
async fn addr_mon_min_cs_act_ns() {
    let files = files_for_0_8_1();
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --addr-mon-min-cs-act-ns 140 --no-plugin";
    build(line, &files).await;
    println!();
    let line = "onerom firmware build --board fire-24-f --base-firmware base.bin --output out.bin --addr-mon-min-cs-act-ns 140 --slot file=0.bin,type=2364,cs1=active-low,addr-mon-min-cs-act-ns=300 --no-plugin";
    build(line, &files).await;
}

/// [`Files::with_2364`] with base firmware v0.8.`patch`.
fn files_for_patch(patch: u16, sets: &[&str]) -> Files {
    let files = Files::with_2364(8, sets, &[]);
    std::fs::write(
        files.dir.path().join("base.bin"),
        base_firmware_patch(8, patch),
    )
    .unwrap();
    files
}

/// The option, with and without turbo boot, and where there is one image.
#[tokio::test]
async fn verbose_boot_slot() {
    for options in ["--boot-slot 1", "--boot-slot 1 --turbo-boot"] {
        let files = files_for_patch(2, &["single"; 3]);
        let line = format!(
            "onerom --verbose firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin {options} --no-plugin"
        );
        build(&line, &files).await;
        println!();
    }
    let files = files_for_patch(2, &["single"]);
    let line = "onerom --verbose firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --boot-slot 0 --no-plugin";
    build(line, &files).await;
}

/// A slot the config doesn't have, with the option then in the config, and
/// firmware that doesn't support a boot slot.
#[tokio::test]
async fn a_boot_slot_that_fails() {
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
    build(
        &format!("{line} --boot-slot 3"),
        &files_for_patch(2, &["single"; 3]),
    )
    .await;
    println!();
    let files = files_for_patch(2, &["single"; 3]);
    edit_config(&files, |config| config["boot_slot"] = serde_json::json!(3));
    println!(r#"~ sets.json has "boot_slot": 3"#);
    build(line, &files).await;
    println!();
    build(
        &format!("{line} --boot-slot 1"),
        &files_for_patch(1, &["single"; 3]),
    )
    .await;
}

/// Each of these fails to parse:
/// - a value above the maximum
/// - a value with a unit
/// - the option with `--no-config`
#[test]
fn an_addr_mon_min_cs_act_ns_that_fails_to_parse() {
    super::refused_lines(&[
        "onerom firmware build --board fire-24-f --config sets.json --addr-mon-min-cs-act-ns 2541",
        "onerom firmware build --board fire-24-f --config sets.json --addr-mon-min-cs-act-ns 140ns",
        "onerom firmware build --board fire-24-f --no-config --addr-mon-min-cs-act-ns 140",
    ]);
}

/// Each of these fails to parse:
/// - an unsupported slew rate
/// - an unsupported drive strength
/// - each option with `--no-config`
#[test]
fn a_data_slew_or_drive_that_fails_to_parse() {
    super::refused_lines(&[
        "onerom firmware build --board fire-24-f --config sets.json --data-slew medium",
        "onerom firmware build --board fire-24-f --config sets.json --data-drive 6mA",
        "onerom firmware build --board fire-24-f --no-config --data-slew slow",
        "onerom firmware build --board fire-24-f --no-config --data-drive 4mA",
    ]);
}

/// The options over a config, then with a `--slot` setting the slot's own
/// values.
#[tokio::test]
async fn data_slew_and_drive() {
    let files = files_for_patch(3, &["single"]);
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --data-slew slow --data-drive 4mA --no-plugin";
    build(line, &files).await;
    println!();
    let line = "onerom firmware build --board fire-24-f --base-firmware base.bin --output out.bin --data-slew slow --slot file=0.bin,type=2364,cs1=active-low,data-slew=fast,data-drive=12 --no-plugin";
    build(line, &files).await;
}

/// Each `--slot` key with an unsupported value.
#[tokio::test]
async fn a_data_slew_or_drive_slot_key_with_an_unsupported_value() {
    let files = files_for_patch(3, &["single"]);
    for key in ["data-slew=medium", "data-drive=6mA"] {
        let line = format!(
            "onerom firmware build --board fire-24-f --base-firmware base.bin --output out.bin --slot file=0.bin,type=2364,cs1=active-low,{key} --no-plugin"
        );
        build(&line, &files).await;
        println!();
    }
}

#[tokio::test]
async fn data_slew_and_drive_with_firmware_before_0_8_3() {
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
    for option in ["--data-slew slow", "--data-drive 4mA"] {
        build(
            &format!("{line} {option}"),
            &files_for_patch(2, &["single"]),
        )
        .await;
        println!();
    }
}

#[tokio::test]
async fn a_plugin_slot_with_data_slew() {
    let files = files_for_patch(3, &["single"]);
    let plugin = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../images/test/stub-system-plugin.bin"
    );
    add_plugin(
        &files,
        serde_json::json!({ "type": "system_plugin", "file": plugin }),
    );
    edit_config(&files, |config| {
        config["chip_sets"][0]["firmware_overrides"] =
            serde_json::json!({ "fire": { "data_slew": "slow" } });
    });
    println!(
        r#"~ the stub-system-plugin plugin in sets.json has "firmware_overrides": {{ "fire": {{ "data_slew": "slow" }} }}"#
    );
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin";
    build(line, &files).await;
}

/// The `--slot` key above the maximum.
#[tokio::test]
async fn an_addr_mon_min_cs_act_ns_slot_key_above_the_maximum() {
    let files = files_for_0_8_1();
    let line = "onerom firmware build --board fire-24-f --base-firmware base.bin --output out.bin --slot file=0.bin,type=2364,cs1=active-low,addr-mon-min-cs-act-ns=2541 --no-plugin";
    build(line, &files).await;
}

/// The `--slot` key with a unit.
#[tokio::test]
async fn an_addr_mon_min_cs_act_ns_slot_key_with_a_unit() {
    let files = files_for_0_8_1();
    let line = "onerom firmware build --board fire-24-f --base-firmware base.bin --output out.bin --slot file=0.bin,type=2364,cs1=active-low,addr-mon-min-cs-act-ns=140ns --no-plugin";
    build(line, &files).await;
}

/// A `--slot` key that isn't recognised. The error contains the supported keys.
#[tokio::test]
async fn an_unrecognised_slot_key() {
    let files = Files::with_2364(8, &["single"], &[]);
    let line = "onerom firmware build --board fire-24-f --base-firmware base.bin --output out.bin --slot file=0.bin,type=2364,cs1=active-low,addr-mon-min-cs-act=140 --no-plugin";
    build(line, &files).await;
}

#[tokio::test]
async fn no_plugin_with_a_config_that_defines_a_plugin() {
    let files = Files::with_2364(8, &["single"], &[]);
    add_plugin(
        &files,
        serde_json::json!({ "type": "system_plugin", "plugin": "usb" }),
    );
    println!(r#"~ sets.json has {{ "type": "system_plugin", "plugin": "usb" }}"#);
    let line = "onerom firmware build --board fire-24-f --config sets.json --base-firmware base.bin --output out.bin --no-plugin";
    build(line, &files).await;
}
