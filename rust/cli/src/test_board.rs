// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Fixtures for tests:
//! - a board
//! - two signing keys
//! - a signer table
//! - a commissioning plan
//! - firmware images
//! - a published plugin
//!
//! The board is onerom-app's in-memory OTP.
//!
//! [`holds`] and the checks beside it find the values in a command's output.

use std::path::{Path, PathBuf};

use ed25519_dalek::pkcs8::EncodePrivateKey;
use ed25519_dalek::pkcs8::spki::der::pem::LineEnding;
use ed25519_dalek::{Signer as _, SigningKey};
use onerom_app::{
    BoardSize, LocalFetch, MemoryOtp, Plan, Request, RequestDate, SignerTable, prepare,
};
use onerom_cli::plugin::{PluginType, VerifyTarget, verify_binary};
use onerom_cli::usb::FLASH_BASE;
use onerom_config::fw::FirmwareVersion;
use onerom_config::hw::Board;
use onerom_metadata::otp::pico_otp::ecc_encode;
use onerom_metadata::{FlashRegions, plugin_api_version};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::args::hardware::{HardwareCommissionArgs, today};
use crate::test_keys;

/// CHIPID from rows 0x000–0x003 of an RP2350 A4.
pub const CHIP_ID: [u16; 4] = [0x5b6b, 0x2f65, 0x9c23, 0xde3f];

/// The name of the signer [`key`] belongs to.
pub const SIGNER_NAME: &str = "test signer";

/// The date the tests commission on.
pub const DATE: &str = "20260101";

/// A board with only CHIPID written.
pub fn blank_board() -> MemoryOtp {
    let mut otp = MemoryOtp::new();
    for (row, value) in (0..).zip(CHIP_ID) {
        otp.set_raw(row, ecc_encode(value));
    }
    otp
}

/// The key the tests sign with.
pub fn key() -> SigningKey {
    SigningKey::from_bytes(&[1; 32])
}

/// A manufacturer. It's also the name of its key, [`acme_key`], and the one
/// manufacturer that key may sign.
const ACME: &str = "Acme Retro";

/// [`ACME`]'s signing key.
fn acme_key() -> SigningKey {
    SigningKey::from_bytes(&[4; 32])
}

/// [`acme_key`]'s ID in a signer table.
const ACME_ID: u16 = 256;

/// The PIN [`acme_key_file`] is encrypted with.
pub const ACME_PIN: &str = "1234";

/// [`acme_key`] in the file `acme.pem`, encrypted with [`ACME_PIN`] as
/// docs/COMMISSIONING.md makes one.
pub fn acme_key_file() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("acme.pem");
    std::fs::write(&path, test_keys::scrypt(&acme_key(), ACME_PIN)).unwrap();
    (dir, path)
}

/// The plan to commission `otp` as `board` and `size` by piers.rocks on
/// [`DATE`]. [`key`] signs it as signer 1.
pub async fn plan(otp: &mut MemoryOtp, board: &str, size: BoardSize) -> Plan {
    let request = Request {
        board: Board::try_from_str(board).unwrap(),
        size,
        manufacturer: "piers.rocks".to_string(),
        date: RequestDate::Given(DATE.to_string()),
        signer: 1,
        revision: None,
        batch: None,
        force: false,
    };
    let prepared = prepare(otp, &request).await.unwrap();
    let signature = key().sign(prepared.message()).to_bytes();
    prepared.plan(&signature).unwrap()
}

/// A board commissioned as `board` and `size` by piers.rocks on [`DATE`].
/// [`key`] signs it as signer 1.
pub async fn commissioned_board(board: &str, size: BoardSize) -> MemoryOtp {
    let mut otp = blank_board();
    let plan = plan(&mut otp, board, size).await;
    plan.execute(&mut otp, |_| {}).await.unwrap();
    otp
}

/// Zeroed flash holding One ROM's header for v0.`minor`.0. Its build date
/// pointer is `build_date` and its metadata pointer `metadata`.
pub fn header_image(minor: u16, build_date: u32, metadata: u32) -> Vec<u8> {
    use onerom_metadata::{
        FirmwareType, ONEROM_FAMILY_MAGIC, ONEROM_INFO_BUILD_DATE_OFFSET,
        ONEROM_INFO_FIRMWARE_TYPE_OFFSET, ONEROM_INFO_MAGIC_OFFSET, ONEROM_INFO_METADATA_OFFSET,
        ONEROM_INFO_MINOR_VERSION_OFFSET, ONEROM_INFO_OFFSET, ONEROM_INFO_VERSION,
        ONEROM_INFO_VERSION_OFFSET,
    };
    let regions = FlashRegions::new(FirmwareVersion::new(0, minor, 0, 0));
    let mut image = vec![0; regions.slots_start as usize];
    let header = &mut image[ONEROM_INFO_OFFSET as usize..];
    let mut put = |offset: usize, bytes: &[u8]| {
        header[offset..offset + bytes.len()].copy_from_slice(bytes);
    };
    put(ONEROM_INFO_MAGIC_OFFSET, ONEROM_FAMILY_MAGIC.as_bytes());
    put(ONEROM_INFO_MINOR_VERSION_OFFSET, &minor.to_le_bytes());
    put(ONEROM_INFO_BUILD_DATE_OFFSET, &build_date.to_le_bytes());
    put(
        ONEROM_INFO_VERSION_OFFSET,
        &ONEROM_INFO_VERSION.to_le_bytes(),
    );
    put(ONEROM_INFO_METADATA_OFFSET, &metadata.to_le_bytes());
    let one_rom = FirmwareType::FirmwareTypeOneRom as u16;
    put(ONEROM_INFO_FIRMWARE_TYPE_OFFSET, &one_rom.to_le_bytes());
    image
}

/// Base firmware for v0.`minor`.0: One ROM's header alone, pointing at the
/// metadata region.
pub fn base_firmware(minor: u16) -> Vec<u8> {
    let regions = FlashRegions::new(FirmwareVersion::new(0, minor, 0, 0));
    let metadata = FLASH_BASE + regions.metadata.start;
    let mut image = header_image(minor, FLASH_BASE + 0x300, metadata);
    image.truncate(regions.firmware.len());
    image
}

/// [`base_firmware`] for v0.`minor`.`patch`.
pub fn base_firmware_patch(minor: u16, patch: u16) -> Vec<u8> {
    use onerom_metadata::{ONEROM_INFO_OFFSET, ONEROM_INFO_PATCH_VERSION_OFFSET};
    let mut image = base_firmware(minor);
    let at = ONEROM_INFO_OFFSET as usize + ONEROM_INFO_PATCH_VERSION_OFFSET;
    image[at..at + 2].copy_from_slice(&patch.to_le_bytes());
    image
}

/// Flash holding a fire-24-e's v0.6.0 firmware header, the layout from before
/// v0.7.0, without ROM sets. Its pin and extra info structures are zeros.
pub fn original_image() -> Vec<u8> {
    use onerom_metadata::{ONEROM_INFO_MAGIC, ONEROM_INFO_OFFSET};
    // Offsets in sdrr_info_t.
    const MINOR_VERSION: usize = 6;
    const BUILD_DATE: usize = 12;
    const HW_REV: usize = 24;
    const MCU_LINE: usize = 28;
    const MCU_STORAGE: usize = 30;
    const PINS: usize = 48;
    const EXTRA: usize = 56;
    // stm_line_t's value for an RP2350, and stm_storage_t's for its 2MB.
    const RP2350: u16 = 5;
    const STORAGE_2MB: u16 = 7;
    let mut image = vec![0; 0x1000];
    let mut put = |at: u32, bytes: &[u8]| {
        let at = at as usize;
        image[at..at + bytes.len()].copy_from_slice(bytes);
    };
    put(0x300, b"Jan  1 2026 00:00:00\0");
    put(0x340, b"fire-24-e\0");
    let header = ONEROM_INFO_OFFSET;
    put(header, ONEROM_INFO_MAGIC.as_bytes());
    put(header + MINOR_VERSION as u32, &6u16.to_le_bytes());
    put(
        header + BUILD_DATE as u32,
        &(FLASH_BASE + 0x300).to_le_bytes(),
    );
    put(header + HW_REV as u32, &(FLASH_BASE + 0x340).to_le_bytes());
    put(header + MCU_LINE as u32, &RP2350.to_le_bytes());
    put(header + MCU_STORAGE as u32, &STORAGE_2MB.to_le_bytes());
    put(header + PINS as u32, &(FLASH_BASE + 0x400).to_le_bytes());
    put(header + EXTRA as u32, &(FLASH_BASE + 0x800).to_le_bytes());
    image
}

/// The size of each 27C400's image in [`image_file`].
pub const IMAGE_27C400: usize = 512 * 1024;

/// The config for `sets` single 27C400 chip sets. Set n's image is `n.bin` in
/// `dir`.
pub fn config_27c400(sets: usize, dir: &Path) -> String {
    let sets: Vec<String> = (0..sets)
        .map(|n| {
            let file = dir.join(format!("{n}.bin"));
            format!(
                r#"{{ "type": "single", "chips": [{{ "file": {}, "type": "27C400" }}] }}"#,
                json!(file)
            )
        })
        .collect();
    format!(
        r#"{{ "version": 1, "description": "Test", "chip_sets": [{}] }}"#,
        sets.join(", ")
    )
}

/// An image file built for a `size` fire-40-a with v0.8.0 firmware from
/// [`base_firmware`]. It holds `sets` single 27C400 chip sets.
pub async fn image_file(size: BoardSize, sets: usize) -> Vec<u8> {
    image_27c400(size, &config_27c400(sets, Path::new("rom")), sets).await
}

/// An [`image_file`] for an M board with two chip sets. Set 0 has `overrides`
/// as its `firmware_overrides`.
pub async fn image_overrides(overrides: serde_json::Value) -> Vec<u8> {
    let mut config: serde_json::Value =
        serde_json::from_str(&config_27c400(2, Path::new("rom"))).unwrap();
    config["chip_sets"][0]["firmware_overrides"] = overrides;
    image_27c400(BoardSize::M, &config.to_string(), 2).await
}

/// An [`image_file`] built from `config`, which has `sets` chip sets.
async fn image_27c400(size: BoardSize, config: &str, sets: usize) -> Vec<u8> {
    use onerom_config::fw::{FirmwareProperties, ServeAlg};
    use onerom_config::mcu::{Family, Variant};
    use onerom_gen::{Builder, FileData};

    let version = FirmwareVersion::new(0, 8, 0, 0);
    let mut builder = Builder::from_json(version, Family::Rp2350, config).unwrap();
    for n in 0..sets {
        builder
            .add_file(FileData::new(n, vec![n as u8; IMAGE_27C400]))
            .unwrap();
    }
    let props = FirmwareProperties::new(
        version,
        Board::Fire40A,
        Variant::RP2350,
        ServeAlg::Default,
        false,
    )
    .unwrap()
    .with_board_size(size);
    assemble(&builder, props).await
}

pub const IMAGE_2364: usize = 8 * 1024;

pub fn config_2364(sets: &[&str], dir: &Path, reserved: &[&str]) -> String {
    let mut n = 0;
    let sets: Vec<String> = sets
        .iter()
        .map(|set_type| {
            let chips = if *set_type == "single" { 1 } else { 2 };
            let chips: Vec<String> = (0..chips)
                .map(|_| {
                    let file = dir.join(format!("{n}.bin"));
                    n += 1;
                    format!(
                        r#"{{ "file": {}, "description": "2364", "type": "2364", "cs1": "active_low" }}"#,
                        json!(file)
                    )
                })
                .collect();
            format!(
                r#"{{ "type": "{set_type}", "chips": [{}] }}"#,
                chips.join(", ")
            )
        })
        .collect();
    format!(
        r#"{{ "version": 1, "description": "Test", "reserved_pins": {}, "chip_sets": [{}] }}"#,
        json!(reserved),
        sets.join(", ")
    )
}

pub async fn image_2364(sets: usize, reserved: &[&str]) -> Vec<u8> {
    image_2364_for(Board::Fire24F, sets, reserved).await
}

pub async fn image_2364_for(board: Board, sets: usize, reserved: &[&str]) -> Vec<u8> {
    image_2364_sets(board, &vec!["single"; sets], reserved).await
}

/// An image for `board` with a set of 2364s for each of `sets`, as
/// [`config_2364`] takes them.
pub async fn image_2364_sets(board: Board, sets: &[&str], reserved: &[&str]) -> Vec<u8> {
    image_2364_version(FirmwareVersion::new(0, 8, 0, 0), board, sets, reserved).await
}

/// [`image_2364_sets`] for firmware `version`.
pub async fn image_2364_version(
    version: FirmwareVersion,
    board: Board,
    sets: &[&str],
    reserved: &[&str],
) -> Vec<u8> {
    use onerom_config::fw::{FirmwareProperties, ServeAlg};
    use onerom_config::mcu::{Family, Variant};
    use onerom_gen::{Builder, FileData};

    let config = config_2364(sets, Path::new("rom"), reserved);
    let mut builder = Builder::from_json(version, Family::Rp2350, &config).unwrap();
    let files = sets
        .iter()
        .map(|&set| if set == "single" { 1 } else { 2 })
        .sum();
    for n in 0..files {
        builder
            .add_file(FileData::new(n, vec![n as u8; IMAGE_2364]))
            .unwrap();
    }
    let props =
        FirmwareProperties::new(version, board, Variant::RP2350, ServeAlg::Default, false).unwrap();
    assemble(&builder, props).await
}

/// A fire-24-f image of the stub system plugin, recorded as the published USB
/// plugin at `version`, and a single 2364.
pub async fn image_with_usb(version: &str) -> Vec<u8> {
    use onerom_config::fw::{FirmwareProperties, ServeAlg};
    use onerom_config::mcu::{Family, Variant};
    use onerom_gen::{Builder, FileData};

    let firmware = FirmwareVersion::new(0, 8, 0, 0);
    let json = format!(
        r#"{{ "version": 1, "description": "Test", "chip_sets": [
            {{ "type": "single", "chips": [{{ "file": "https://images.onerom.org/plugins/system/usb/v{version}/plugin.bin", "type": "system_plugin" }}] }},
            {{ "type": "single", "chips": [{{ "file": "kernal.bin", "type": "2364", "cs1": "active_low" }}] }}
        ] }}"#
    );
    let mut builder = Builder::from_json(firmware, Family::Rp2350, &json).unwrap();
    let plugin = stub_plugin(PluginType::System, firmware);
    builder.add_file(FileData::new(0, plugin)).unwrap();
    builder
        .add_file(FileData::new(1, vec![0; IMAGE_2364]))
        .unwrap();
    let props = FirmwareProperties::new(
        firmware,
        Board::Fire24F,
        Variant::RP2350,
        ServeAlg::Default,
        false,
    )
    .unwrap();
    assemble(&builder, props).await
}

/// The stub plugin, built for firmware `version`.
pub fn stub_plugin(plugin_type: PluginType, version: FirmwareVersion) -> Vec<u8> {
    const API_VERSION: usize = 4;
    const MIN_FW_VERSION: usize = 24;
    let mut stub = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../images/test")
            .join(format!("stub-{}-plugin.bin", plugin_type.short())),
    )
    .unwrap();
    let api_version = plugin_api_version(version).expect("firmware with plugins");
    stub[API_VERSION..API_VERSION + 4].copy_from_slice(&api_version.to_le_bytes());
    stub[MIN_FW_VERSION..MIN_FW_VERSION + 6].fill(0);
    stub
}

/// A chip set containing the stub system plugin as base64.
pub fn inline_plugin(version: FirmwareVersion) -> onerom_gen::ChipSetConfig {
    let stub = stub_plugin(PluginType::System, version);
    inline_plugin_of(PluginType::System, &stub)
}

/// A chip set containing the plugin `bin` as base64.
pub fn inline_plugin_of(plugin_type: PluginType, bin: &[u8]) -> onerom_gen::ChipSetConfig {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD as BASE64;
    let file = format!("{}{}", onerom_gen::INLINE_BASE64, BASE64.encode(bin));
    let mut chip_set =
        onerom_app::plugin_to_chip_set_config(&file, plugin_type, bin.len()).unwrap();
    chip_set.chips[0].label = Some("my-plugin.bin".to_string());
    chip_set
}

/// The published USB plugin's release URL.
pub const USB_URL: &str = "https://images.onerom.org/plugins/system/usb/v0.3.1/plugin.bin";

/// The published host-control plugin's release URL.
pub const HOST_CONTROL_URL: &str =
    "https://images.onerom.org/plugins/user/host-control/v0.1.0/plugin.bin";

/// A fire-24-f image of a stub plugin for each of `sources`, system then user,
/// and a single 2364. Each plugin is recorded as from its source, and the end
/// of its slot is filled as stored data.
pub async fn image_with_plugins(sources: &[&str]) -> Vec<u8> {
    image_with_plugins_version(FirmwareVersion::new(0, 8, 0, 0), sources).await
}

/// [`image_with_plugins`] for firmware `firmware`.
pub async fn image_with_plugins_version(firmware: FirmwareVersion, sources: &[&str]) -> Vec<u8> {
    use onerom_config::fw::{FirmwareProperties, ServeAlg};
    use onerom_config::mcu::{Family, Variant};
    use onerom_gen::{Builder, FileData};

    let types = [PluginType::System, PluginType::User];
    let mut sets: Vec<String> = sources
        .iter()
        .zip(types)
        .map(|(source, plugin_type)| {
            format!(
                r#"{{ "type": "single", "chips": [{{ "file": {}, "type": "{}" }}] }}"#,
                json!(source),
                plugin_type.canonical()
            )
        })
        .collect();
    sets.push(
        r#"{ "type": "single", "chips": [{ "file": "kernal.bin", "type": "2364", "cs1": "active_low" }] }"#
            .to_string(),
    );
    let json = format!(
        r#"{{ "version": 1, "description": "Test", "chip_sets": [{}] }}"#,
        sets.join(", ")
    );
    let mut builder = Builder::from_json(firmware, Family::Rp2350, &json).unwrap();
    for (id, plugin_type) in types.into_iter().take(sources.len()).enumerate() {
        builder
            .add_file(FileData::new(id, stub_plugin(plugin_type, firmware)))
            .unwrap();
    }
    builder
        .add_file(FileData::new(sources.len(), vec![0; IMAGE_2364]))
        .unwrap();
    let props = FirmwareProperties::new(
        firmware,
        Board::Fire24F,
        Variant::RP2350,
        ServeAlg::Default,
        false,
    )
    .unwrap();
    let mut image = assemble(&builder, props).await;
    for n in 0..sources.len() {
        let range = slot_range(&image, n).await;
        image[range.end - 0x1000..range.end].fill(0xd0 + n as u8);
    }
    image
}

/// Where slot `slot`'s data is in `image`, counting plugins.
pub async fn slot_range(image: &[u8], slot: usize) -> std::ops::Range<usize> {
    let parsed = onerom_cli::image::parse_firmware(image).await;
    let slot = &parsed
        .as_schema()
        .and_then(|onerom| onerom.metadata())
        .expect("the image's metadata")
        .rom_slots[slot];
    let start = (slot.data.addr().expect("the slot's data address") - FLASH_BASE) as usize;
    start..start + slot.size as usize
}

/// The image file `builder` builds for `props` with [`base_firmware_patch`].
async fn assemble(
    builder: &onerom_gen::Builder,
    props: onerom_config::fw::FirmwareProperties,
) -> Vec<u8> {
    let (metadata, roms) = builder.build(props).unwrap();
    let firmware = base_firmware_patch(props.version().minor(), props.version().patch());
    let checked = onerom_app::assemble_image(&props, firmware, metadata, roms)
        .await
        .unwrap();
    assert!(checked.problems.is_empty(), "{:?}", checked.problems);
    checked.image
}

/// An image for a fire-24-f with v0.8.1 firmware from [`base_firmware_patch`].
/// It holds a single 2364 chip set for each of `slots`. `global` is the
/// global `addr_mon_min_cs_act_ns` and each of `slots` is that set's own.
pub async fn image_addr_mon(global: Option<u16>, slots: &[Option<u16>]) -> Vec<u8> {
    let fire = |ns: &Option<u16>| match ns {
        Some(ns) => json!({ "addr_mon_min_cs_act_ns": ns }),
        None => json!({}),
    };
    let slots: Vec<_> = slots.iter().map(fire).collect();
    image_settings(1, fire(&global), &slots).await
}

/// An image for a fire-24-f with v0.8.3 firmware from [`base_firmware_patch`].
/// `global` and `slots` are as for [`image_settings`].
pub async fn image_data_slew_drive(
    global: serde_json::Value,
    slots: &[serde_json::Value],
) -> Vec<u8> {
    image_settings(3, global, slots).await
}

/// An image for a fire-24-f with v0.8.`patch` firmware from
/// [`base_firmware_patch`]. It holds a single 2364 chip set for each of `slots`.
/// `global` holds global config keys and each of `slots` that set's Fire
/// overrides. An empty object sets none.
pub async fn image_settings(
    patch: u16,
    global: serde_json::Value,
    slots: &[serde_json::Value],
) -> Vec<u8> {
    use onerom_config::fw::{FirmwareProperties, ServeAlg};
    use onerom_config::mcu::{Family, Variant};
    use onerom_gen::{Builder, FileData};

    let version = FirmwareVersion::new(0, 8, patch, 0);
    let sets = vec!["single"; slots.len()];
    let mut config: serde_json::Value =
        serde_json::from_str(&config_2364(&sets, Path::new("rom"), &[])).unwrap();
    for (key, value) in global.as_object().unwrap() {
        config[key] = value.clone();
    }
    for (n, fire) in slots.iter().enumerate() {
        if !fire.as_object().unwrap().is_empty() {
            config["chip_sets"][n]["firmware_overrides"] = json!({ "fire": fire });
        }
    }
    let mut builder = Builder::from_json(version, Family::Rp2350, &config.to_string()).unwrap();
    for n in 0..slots.len() {
        builder
            .add_file(FileData::new(n, vec![n as u8; IMAGE_2364]))
            .unwrap();
    }
    let props = FirmwareProperties::new(
        version,
        Board::Fire24F,
        Variant::RP2350,
        ServeAlg::Default,
        false,
    )
    .unwrap();
    let (metadata, roms) = builder.build(props).unwrap();
    let checked = onerom_app::assemble_image(&props, base_firmware_patch(8, patch), metadata, roms)
        .await
        .unwrap();
    assert!(checked.problems.is_empty(), "{:?}", checked.problems);
    checked.image
}

/// `image`, an [`image_file`], with slot `slot`'s data pointer changed to
/// `addr`. The ROM data stays where it was.
pub async fn move_slot(mut image: Vec<u8>, slot: usize, addr: u32) -> Vec<u8> {
    let parsed = onerom_cli::image::parse_firmware(&image).await;
    let from = parsed
        .as_schema()
        .and_then(|onerom| onerom.metadata())
        .and_then(|metadata| metadata.rom_slots.get(slot))
        .and_then(|slot| slot.data.addr())
        .expect("the slot's data address");
    // The pointer is the only aligned word holding the slot's address.
    let words: Vec<usize> = (0..image.len())
        .step_by(4)
        .filter(|&at| image[at..].starts_with(&from.to_le_bytes()))
        .collect();
    let [at] = words[..] else {
        panic!("{from:#010x} is in the image {} times", words.len());
    };
    image[at..at + 4].copy_from_slice(&addr.to_le_bytes());
    image
}

/// A fire-40-b commissioned as M by [`ACME`] on today's date, the date
/// `hardware commission` takes without `--date`. [`acme_key`] signs it as
/// signer 256.
pub async fn acme_board() -> MemoryOtp {
    let mut otp = blank_board();
    let request = Request {
        board: Board::try_from_str("fire-40-b").unwrap(),
        size: BoardSize::M,
        manufacturer: ACME.to_string(),
        date: RequestDate::Today(today()),
        signer: ACME_ID,
        revision: None,
        batch: None,
        force: false,
    };
    let prepared = prepare(&mut otp, &request).await.unwrap();
    let signature = acme_key().sign(prepared.message()).to_bytes();
    let plan = prepared.plan(&signature).unwrap();
    plan.execute(&mut otp, |_| {}).await.unwrap();
    otp
}

/// [`key`] in a PKCS#8 PEM file.
pub fn key_file() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("key.pem");
    std::fs::write(&path, key().to_pkcs8_pem(LineEnding::LF).unwrap()).unwrap();
    (dir, path)
}

/// A signer table holding [`key`] as signer 1, which may sign any
/// manufacturer, and [`acme_key`] as signer 256. `retired` is key 1's
/// `retired` field.
pub fn table(retired: Option<serde_json::Value>) -> SignerTable {
    signer_table(retired, &["*"])
}

/// A signer table holding [`key`] as current signer 1, which may sign only
/// `manufacturers`, and [`acme_key`] as signer 256.
pub fn table_allowing(manufacturers: &[&str]) -> SignerTable {
    signer_table(None, manufacturers)
}

/// A signer table holding [`key`] as signer 1 and [`acme_key`] as signer 256.
/// `retired` is key 1's `retired` field and `manufacturers` its
/// `manufacturers` field.
fn signer_table(retired: Option<serde_json::Value>, manufacturers: &[&str]) -> SignerTable {
    let mut signer = signer_entry(&key(), 1, SIGNER_NAME, manufacturers);
    if let Some(retired) = retired {
        signer["retired"] = retired;
    }
    with_acme(signer)
}

/// [`table`] with key 1's contacts empty.
pub fn table_with_empty_contacts() -> SignerTable {
    let mut signer = signer_entry(&key(), 1, SIGNER_NAME, &["*"]);
    signer["contacts"] = json!({});
    with_acme(signer)
}

/// A signer table holding the entry `signer` and [`acme_key`] as signer 256.
fn with_acme(signer: serde_json::Value) -> SignerTable {
    let acme = signer_entry(&acme_key(), ACME_ID, ACME, &[ACME]);
    let table = json!({ "version": 1, "signers": [signer, acme] });
    SignerTable::parse(table.to_string().as_bytes()).unwrap()
}

/// A signer table's entry for `key` as signer `id` named `name`.
/// `manufacturers` is its `manufacturers` field, and each has its
/// [`contact`]. A key allowing any manufacturer has piers.rocks's.
fn signer_entry(
    key: &SigningKey,
    id: u16,
    name: &str,
    manufacturers: &[&str],
) -> serde_json::Value {
    let proof = key.sign(&[b"onerom-signer-v1".as_slice(), name.as_bytes()].concat());
    let contacted = match manufacturers {
        ["*"] => &["piers.rocks"][..],
        listed => listed,
    };
    let contacts: serde_json::Map<_, _> = contacted
        .iter()
        .map(|manufacturer| (manufacturer.to_string(), json!(contact(manufacturer))))
        .collect();
    json!({
        "id": id,
        "name": name,
        "public_key": hex::encode(key.verifying_key().to_bytes()),
        "proof": hex::encode(proof.to_bytes()),
        "manufacturers": manufacturers,
        "contacts": contacts,
    })
}

/// The contact the test tables have for `manufacturer`.
fn contact(manufacturer: &str) -> String {
    match manufacturer {
        ACME => "https://github.com/acme-retro".to_string(),
        domain => format!("https://{domain}"),
    }
}

/// A request to commission `board` as `size` by piers.rocks on [`DATE`]. It
/// signs with the key in the file `key`.
pub fn args(board: &str, size: BoardSize, key: PathBuf) -> HardwareCommissionArgs {
    HardwareCommissionArgs {
        board: Board::try_from_str(board).unwrap(),
        size: Some(size),
        manufacturer: "piers.rocks".to_string(),
        revision: None,
        batch: None,
        signer: None,
        key_id: None,
        pin: None,
        key: Some(key),
        signature: None,
        date: Some(DATE.to_string()),
        force: false,
        dry_run: false,
        validate: false,
        inspect_otp: false,
    }
}

/// The URL and contents of the list of firmware releases.
pub fn firmware_releases(versions: &[&str]) -> (String, Vec<u8>) {
    let releases: Vec<_> = versions
        .iter()
        .map(|version| json!({ "version": version, "boards": [] }))
        .collect();
    let list = json!({ "version": 1, "latest": versions[0], "releases": releases });
    (
        "https://images.onerom.org/releases.json".to_string(),
        list.to_string().into_bytes(),
    )
}

/// The URL and contents of the list of published plugins.
pub fn plugin_catalogue() -> (String, Vec<u8>) {
    let catalogue = json!({
        "version": 1,
        "plugins": [
            { "name": "usb", "type": "system_plugin", "path": "system/usb" },
            { "name": "host-control", "type": "user_plugin", "path": "user/host-control" },
            { "name": "ostrich", "type": "user_plugin", "path": "user/ostrich" }
        ]
    });
    (
        "https://images.onerom.org/plugins/plugins.json".to_string(),
        catalogue.to_string().into_bytes(),
    )
}

/// The files the images server serves for the published plugin `name`.
/// Its only release is the stub plugin for firmware before v0.9.0. Returns the
/// plugin's URL and the files.
pub fn published_plugin(plugin_type: PluginType, name: &str) -> (String, Files) {
    published_plugin_for(plugin_type, name, FirmwareVersion::new(0, 7, 0, 0))
}

/// [`published_plugin`] with a release for `firmware` onwards.
pub fn published_plugin_for(
    plugin_type: PluginType,
    name: &str,
    firmware: FirmwareVersion,
) -> (String, Files) {
    let bin = stub_plugin(plugin_type, firmware);
    let version = verify_binary(&bin, VerifyTarget::Header, name)
        .unwrap()
        .version;
    let base = format!(
        "https://images.onerom.org/plugins/{}/{name}",
        plugin_type.short()
    );
    let releases = json!({
        "version": 1,
        "display_name": name,
        "description": "A test plugin",
        "latest": version.to_string(),
        "releases": [{
            "version": version.to_string(),
            "path": format!("v{version}"),
            "filename": "plugin.bin",
            "sha256": hex::encode(Sha256::digest(&bin)),
            "api_version": plugin_api_version(firmware),
            "plugin_type": plugin_type.canonical(),
            "min_fw_version": firmware.to_string()
        }]
    });
    let url = format!("{base}/v{version}/plugin.bin");
    let files = vec![
        (
            format!("{base}/releases.json"),
            releases.to_string().into_bytes(),
        ),
        (url.clone(), bin),
    ];
    (url, Files(files))
}

/// Files a test fetches by URL. A URL without a file fails as the CLI's fetch
/// does when the server answers HTTP 404.
pub struct Files(pub Vec<(String, Vec<u8>)>);

impl LocalFetch for Files {
    type Error = onerom_fw::Error;

    async fn fetch(&self, source: &str) -> Result<Vec<u8>, Self::Error> {
        self.0
            .iter()
            .find(|(url, _)| url == source)
            .map(|(_, file)| file.clone())
            .ok_or_else(|| onerom_fw::Error::Http {
                url: source.to_string(),
                status: 404,
            })
    }
}

/// A fetch that fails the test where anything is fetched.
pub struct NoFetch;

impl LocalFetch for NoFetch {
    type Error = onerom_fw::Error;

    async fn fetch(&self, source: &str) -> Result<Vec<u8>, Self::Error> {
        panic!("{source} was fetched");
    }
}

/// Whether `line` holds each of `values`. A value counts only where neither
/// side of it is a letter, a digit or an underscore, so `1` isn't found in
/// `2026-01-01`. Tests look for the values output carries this way rather
/// than for its wording.
pub fn holds(line: &str, values: &[&str]) -> bool {
    values
        .iter()
        .all(|value| value_end(line, value, 0).is_some())
}

/// Whether `line` holds `values` in order, as [`holds`] finds them.
pub fn holds_in_order(line: &str, values: &[&str]) -> bool {
    let mut from = 0;
    values
        .iter()
        .all(|value| match value_end(line, value, from) {
            Some(end) => {
                from = end;
                true
            }
            None => false,
        })
}

/// Whether one of `lines` holds each of `values`, as [`holds`] finds them.
pub fn shows<S: AsRef<str>>(lines: impl IntoIterator<Item = S>, values: &[&str]) -> bool {
    lines.into_iter().any(|line| holds(line.as_ref(), values))
}

/// Whether consecutive lines of `lines` hold `values` in turn, as [`holds`]
/// finds them.
pub fn in_turn<S: AsRef<str>>(lines: &[S], values: &[&[&str]]) -> bool {
    lines.windows(values.len()).any(|run| {
        run.iter()
            .zip(values)
            .all(|(line, values)| holds(line.as_ref(), values))
    })
}

/// The byte past the first `value` in `line` at or after byte `from`, as
/// [`holds`] finds values.
fn value_end(line: &str, value: &str, from: usize) -> Option<usize> {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    line[from..]
        .match_indices(value)
        .map(|(i, _)| from + i)
        .find(|&i| {
            !word(line[..i].chars().next_back()) && !word(line[i + value.len()..].chars().next())
        })
        .map(|i| i + value.len())
}
