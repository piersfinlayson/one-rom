// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Reading a One ROM back over USB into the config that builds it, or reading
//! one slot's ROMs.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use onerom_app::{ReadBack, ReadBackError, RecoveryProblem, known_board_size};
use onerom_fw_parser::{OneRom, ParsedDevice, Parser, Reader};
use onerom_gen::{Config, INLINE_BASE64};
use picoboot::{Picoboot, Reader as PicobootReader};

use crate::error::clone_destination_warning;
use crate::usb::{FLASH_BASE, RAM_BASE, READ_CHUNK_BYTES, get_picoboot, read_board_size};
use crate::{Device, Error};

/// Reads `device` back into the config that builds it.
pub async fn read_back(device: &Device) -> Result<ReadBack, Error> {
    let parsed = require_onerom(device).await?;
    let mut reader = reader(device).await?;
    onerom_app::read_back(parsed, &mut reader, known_board_size(device.board_size()))
        .await
        .map_err(device_read_back_error)
}

/// Reads the ROMs in `device`'s ROM slot `slot`, numbered from 0 without
/// plugins. Only that slot is read.
pub async fn read_slot_roms(device: &Device, slot: usize) -> Result<Vec<Vec<u8>>, Error> {
    let parsed = require_onerom(device).await?;
    let mut reader = reader(device).await?;
    onerom_app::read_slot_roms(parsed, &mut reader, slot)
        .await
        .map_err(device_read_back_error)
}

/// Reads the One ROM on `picoboot` back into the config that builds it.
pub async fn read_back_picoboot(picoboot: &Picoboot) -> Result<ReadBack, Error> {
    let size = known_board_size(read_board_size(picoboot).await);
    let reader = PicobootReader::new(picoboot.clone())
        .await
        .map_err(Error::Usb)?;
    let mut reader = ChunkedReader(reader);
    let parsed = Parser::with_base_flash_address(&mut reader, FLASH_BASE, RAM_BASE)
        .parse_device()
        .await;
    onerom_app::read_back(&parsed, &mut reader, size)
        .await
        .map_err(device_read_back_error)
}

/// `read_back`'s config with each file `read_back` contains inlined as base64,
/// which `onerom_fw` reads as the file.
///
/// Change the result, not `read_back`'s config. A chip changed first to a
/// file with the same name as a read-back file would be inlined with the
/// read-back file's bytes.
pub fn inline_files(read_back: &ReadBack) -> Config {
    let mut config = read_back.config.clone();
    for chip in config
        .chip_sets
        .iter_mut()
        .flat_map(|set| set.chips.iter_mut())
    {
        if let Some(data) = read_back.file(&chip.file) {
            chip.file = format!("{INLINE_BASE64}{}", BASE64.encode(data));
        }
    }
    config
}

/// The error for reading the firmware file `file` back.
pub fn read_back_error<E: std::fmt::Display>(file: &str, error: ReadBackError<E>) -> Error {
    read_error(file, file, error)
}

/// The error for reading the One ROM back.
pub fn device_read_back_error<E: std::fmt::Display>(error: ReadBackError<E>) -> Error {
    read_error("the One ROM", "The One ROM", error)
}

/// The error for reading back `what`, which is `subject` at the start of a
/// sentence.
fn read_error<E: std::fmt::Display>(what: &str, subject: &str, error: ReadBackError<E>) -> Error {
    match error {
        ReadBackError::NoSlot { slot, slots } => Error::NoSlot { slot, slots },
        ReadBackError::NoImage { slot } => Error::NoImage { slot },
        ReadBackError::FirmwareTooNew { version } => Error::FirmwareTooNew {
            what: subject.to_string(),
            version,
        },
        error @ (ReadBackError::FileNotOneRom
        | ReadBackError::FlashNotOneRom
        | ReadBackError::TooOld { .. }
        | ReadBackError::Unparsed
        | ReadBackError::Read(_)
        | ReadBackError::ReadFirmware { .. }
        | ReadBackError::Recover(_)
        | ReadBackError::Unscramble { .. }
        | _) => Error::ReadBack {
            what: what.to_string(),
            reason: error.to_string(),
        },
    }
}

/// The error for `problem`, which isn't one a newer tool causes.
pub fn problem_error(read_back: &ReadBack, problem: &RecoveryProblem) -> Error {
    let subject = read_back.problem_subject(problem);
    // A slot's chip-select settings are plural, any other setting singular.
    let verb = match problem {
        RecoveryProblem::ChipSelect { .. } => "aren't",
        RecoveryProblem::Override { .. } | _ => "isn't",
    };
    Error::NotRecognised(format!("{subject} {verb} recognised"))
}

/// Whether `problem` is caused by a tool newer than this build.
pub(crate) fn is_newer(problem: &RecoveryProblem) -> bool {
    matches!(
        problem,
        RecoveryProblem::Newer { .. } | RecoveryProblem::NewerMetadata
    )
}

/// The text for `read_back`'s settings from a newer tool. The parameters are
/// [`problem_warnings`]'s.
pub(crate) fn newer_text(
    read_back: &ReadBack,
    source: &str,
    program: &str,
    outcome: &str,
) -> String {
    let mut text = format!(
        "{source} was built by a tool newer than this version of {program}.\n  \
         Any settings that this version of {program} doesn't recognise {outcome}."
    );
    let known: Vec<String> = read_back
        .problems
        .iter()
        .filter(|problem| matches!(problem, RecoveryProblem::Newer { .. }))
        .map(|problem| {
            let subject = read_back.problem_subject(problem);
            let (first, rest) = subject.split_at(1);
            format!("{}{rest}", first.to_ascii_lowercase())
        })
        .collect();
    if let Some((last, others)) = known.split_last() {
        let list = if others.is_empty() {
            last.clone()
        } else {
            format!("{} and {last}", others.join(", "))
        };
        text += &format!("\n  This includes {list}.");
    }
    text
}

/// A warning for each problem in `read_back`, with one for all of the settings
/// from a newer tool.
///
/// - `source` is what the tool built, as the subject of a sentence.
/// - `program` is the program displaying the warnings, for example `onerom`.
/// - `outcome` is the end of a sentence about the settings from a newer tool,
///   for example `haven't been saved`.
pub fn problem_warnings(
    read_back: &ReadBack,
    source: &str,
    program: &str,
    outcome: &str,
) -> Vec<String> {
    let newer = read_back.problems.iter().any(is_newer).then(|| {
        let text = newer_text(read_back, source, program, outcome);
        format!("Warning: {text}\n  Update {program}.")
    });
    let others = read_back
        .problems
        .iter()
        .filter(|problem| !is_newer(problem))
        .map(|problem| format!("Warning: {}", problem_error(read_back, problem)));
    newer.into_iter().chain(others).collect()
}

/// Returns `device`'s One ROM firmware.
///
/// Fails with a different error if the firmware is too new than if there isn't
/// any.
pub async fn require_onerom(device: &Device) -> Result<&ParsedDevice, Error> {
    if let Some(parsed) = device.onerom() {
        return Ok(parsed);
    }
    if device.firmware.is_some() {
        return Err(device_read_back_error(
            ReadBackError::<String>::FlashNotOneRom,
        ));
    }
    let mut reader = reader(device).await?;
    let parsed = Parser::with_base_flash_address(&mut reader, FLASH_BASE, RAM_BASE)
        .parse_device()
        .await;
    Err(unrecognised_error(&parsed))
}

/// Fails if the destination's firmware is too new to read its instance name and
/// USB serial override. `force` displays a warning instead.
#[allow(clippy::wildcard_enum_match_arm)]
pub async fn check_clone_destination(device: &Device, force: bool) -> Result<(), Error> {
    match require_onerom(device).await {
        Err(Error::FirmwareTooNew { version, .. }) if force => {
            eprintln!("{}", clone_destination_warning(version));
            Ok(())
        }
        Err(Error::FirmwareTooNew { version, .. }) => {
            Err(Error::CloneDestinationTooNew { version })
        }
        Ok(_) | Err(Error::ReadBack { .. }) => Ok(()),
        Err(e) => Err(e),
    }
}

/// The error for firmware the scan didn't recognise.
fn unrecognised_error(parsed: &ParsedDevice) -> Error {
    let newer = parsed.as_schema().and_then(OneRom::newer_version);
    device_read_back_error::<String>(match newer {
        Some(version) => ReadBackError::FirmwareTooNew { version },
        None => ReadBackError::FlashNotOneRom,
    })
}

async fn reader(device: &Device) -> Result<ChunkedReader, Error> {
    let picoboot = get_picoboot(device, false).await?;
    let reader = PicobootReader::new(picoboot).await.map_err(Error::Usb)?;
    Ok(ChunkedReader(reader))
}

/// Reads a One ROM's memory [`READ_CHUNK_BYTES`] at a time.
struct ChunkedReader(PicobootReader);

impl Reader for ChunkedReader {
    type Error = String;

    async fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), Self::Error> {
        let mut chunk_addr = addr;
        for chunk in buf.chunks_mut(READ_CHUNK_BYTES as usize) {
            self.0.read(chunk_addr, chunk).await?;
            chunk_addr += chunk.len() as u32;
        }
        Ok(())
    }

    fn update_base_address(&mut self, new_base: u32) {
        self.0.update_base_address(new_base);
    }
}

#[cfg(test)]
mod tests {
    use onerom_config::fw::FirmwareVersion;
    use onerom_fw_parser::readers::MemoryReader;
    use onerom_metadata::{
        FirmwareType, ONEROM_FAMILY_MAGIC, ONEROM_INFO_BUILD_DATE_OFFSET,
        ONEROM_INFO_FIRMWARE_TYPE_OFFSET, ONEROM_INFO_MAGIC_OFFSET,
        ONEROM_INFO_MINOR_VERSION_OFFSET, ONEROM_INFO_OFFSET, ONEROM_INFO_VERSION,
        ONEROM_INFO_VERSION_OFFSET,
    };

    use super::*;

    /// Flash with v0.10.0 firmware, which is too new to parse.
    fn newer_firmware() -> Vec<u8> {
        let mut newer = vec![0; 0x1000];
        let header = &mut newer[ONEROM_INFO_OFFSET as usize..];
        let mut put = |offset: usize, bytes: &[u8]| {
            header[offset..offset + bytes.len()].copy_from_slice(bytes);
        };
        put(ONEROM_INFO_MAGIC_OFFSET, ONEROM_FAMILY_MAGIC.as_bytes());
        put(ONEROM_INFO_MINOR_VERSION_OFFSET, &10u16.to_le_bytes());
        put(
            ONEROM_INFO_BUILD_DATE_OFFSET,
            &(FLASH_BASE + 0x800).to_le_bytes(),
        );
        put(
            ONEROM_INFO_VERSION_OFFSET,
            &ONEROM_INFO_VERSION.to_le_bytes(),
        );
        let one_rom = FirmwareType::FirmwareTypeOneRom as u16;
        put(ONEROM_INFO_FIRMWARE_TYPE_OFFSET, &one_rom.to_le_bytes());
        newer
    }

    #[tokio::test]
    async fn unrecognised_firmware_is_reported_as_newer_or_missing() {
        let newer = newer_firmware();

        let error = async |image: Vec<u8>| {
            let mut reader = MemoryReader::new(image, FLASH_BASE);
            let parsed = Parser::with_base_flash_address(&mut reader, FLASH_BASE, RAM_BASE)
                .parse_device()
                .await;
            unrecognised_error(&parsed)
        };

        let e = error(newer).await;
        let expected = FirmwareVersion::new(0, 10, 0, 0);
        assert!(
            matches!(&e, Error::FirmwareTooNew { version, .. } if *version == expected),
            "{e:?}"
        );
        let e = error(vec![0xff; 0x1000]).await;
        assert!(matches!(e, Error::ReadBack { .. }), "{e:?}");
    }

    /// Firmware newer than this build supports is reported with what was read
    /// as the subject and the firmware's version.
    #[test]
    fn newer_firmware_is_reported_with_its_version() {
        let version = FirmwareVersion::new(0, 8, 2, 0);
        let newer = || ReadBackError::<String>::FirmwareTooNew { version };
        for (e, subject) in [
            (device_read_back_error(newer()), "The One ROM"),
            (read_back_error("new.bin", newer()), "new.bin"),
        ] {
            assert!(
                matches!(&e, Error::FirmwareTooNew { what, version: v } if what == subject && *v == version),
                "{e:?}"
            );
        }
    }

    #[cfg(feature = "airfrog")]
    #[tokio::test]
    async fn clone_onto_newer_firmware_needs_force() {
        use airfrog_client::Airfrog;
        use onerom_app::{FlashPlan, SECTOR_SIZE};
        use picoboot::{PICOBOOT_PID_RP2350, PICOBOOT_VID};

        use crate::device::Link;
        use crate::usb::flash_program;

        let newer: [u8; SECTOR_SIZE as usize] = newer_firmware().try_into().unwrap();
        let blank = [0xff; SECTOR_SIZE as usize];
        let expected = FirmwareVersion::new(0, 10, 0, 0);
        for (flash, refused) in [(newer, Some(expected)), (blank, None)] {
            let fake = airfrog_fake::Fake::start(airfrog_fake::Config {
                target: airfrog_fake::Target::rp2350_boot_rom(),
                ..airfrog_fake::Config::default()
            });
            let airfrog = Airfrog::connect(fake.host(), None).await.unwrap();
            let device = Device::new(
                PICOBOOT_VID,
                PICOBOOT_PID_RP2350,
                None,
                Link::Airfrog(airfrog),
            );
            flash_program(&device, &FlashPlan::sector(FLASH_BASE, &flash))
                .await
                .unwrap();

            let result = check_clone_destination(&device, false).await;
            let reported = match &result {
                Err(Error::CloneDestinationTooNew { version }) => Some(*version),
                _ => None,
            };
            assert_eq!(reported, refused, "{result:?}");
            assert_eq!(result.is_ok(), refused.is_none(), "{result:?}");
            let forced = check_clone_destination(&device, true).await;
            assert!(forced.is_ok(), "{forced:?}");
            drop(device);
            fake.finish();
        }
    }
}
