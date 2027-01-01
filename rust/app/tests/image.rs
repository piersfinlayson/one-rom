// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Tests for assembling an image file from a build, and for what checking one
//! reports.

use onerom_app::{ImagePart, ImageProblem, ImageTooLarge, assemble_image};
use onerom_config::fw::{FirmwareProperties, FirmwareVersion, ServeAlg};
use onerom_config::hw::{Board, BoardSize};
use onerom_config::mcu::Variant;
use onerom_fw_parser::{ImageFileError, ParseError};
use onerom_metadata::FlashRegions;

const MB: usize = 1024 * 1024;

/// Firmware before and after the flash layout changed
const VERSIONS: [FirmwareVersion; 2] = [
    FirmwareVersion::new(0, 8, 2, 0),
    FirmwareVersion::new(0, 9, 0, 0),
];

fn props(version: FirmwareVersion, size: BoardSize) -> FirmwareProperties {
    FirmwareProperties::new(
        version,
        Board::Fire32B,
        Variant::RP2350,
        ServeAlg::Default,
        false,
    )
    .unwrap()
    .with_board_size(size)
}

/// What assembling these parts for a `size` board fails on, if anything.
async fn too_large(
    version: FirmwareVersion,
    size: BoardSize,
    firmware: usize,
    metadata: usize,
    roms: usize,
) -> Option<ImageTooLarge> {
    assemble_image(
        &props(version, size),
        vec![0; firmware],
        vec![0; metadata],
        vec![0; roms],
    )
    .await
    .err()
}

#[tokio::test]
async fn an_m_board_takes_rom_data_to_the_end_of_its_one_chip() {
    for version in VERSIONS {
        let regions = FlashRegions::new(version);
        let metadata = regions.metadata.len();
        let space = 2 * MB - regions.slots_start as usize;
        assert_eq!(
            too_large(version, BoardSize::M, 1024, metadata, space).await,
            None,
            "{version}"
        );
        let error = too_large(version, BoardSize::M, 1024, metadata, space + 1)
            .await
            .unwrap();
        assert_eq!(error.part, ImagePart::Image, "{version}");
        assert_eq!((error.size, error.max), (2 * MB + 1, 2 * MB), "{version}");
    }
}

#[tokio::test]
async fn an_l_board_takes_rom_data_to_the_end_of_its_second_chip() {
    for version in VERSIONS {
        let regions = FlashRegions::new(version);
        let metadata = regions.metadata.len();
        let space = 4 * MB - regions.slots_start as usize;
        for (size, roms, fits) in [
            (BoardSize::L, space, true),
            (BoardSize::L, space + 1, false),
            (BoardSize::M, space, false),
        ] {
            let error = too_large(version, size, 1024, metadata, roms).await;
            assert_eq!(error.is_none(), fits, "{version} {size} {roms}: {error:?}");
        }
    }
}

/// Firmware and metadata each fit their own region, whatever the board size.
#[tokio::test]
async fn firmware_and_metadata_fit_their_regions() {
    for (version, firmware, metadata) in [
        (VERSIONS[0], 48 * 1024, 16 * 1024),
        (VERSIONS[1], 96 * 1024, 24 * 1024),
    ] {
        let largest = too_large(version, BoardSize::L, firmware, metadata, 1).await;
        assert_eq!(largest, None, "{version}");
        for (size, part, max) in [
            ((firmware + 1, 0, 0), ImagePart::Firmware, firmware),
            ((1024, metadata + 1, 1), ImagePart::Metadata, metadata),
        ] {
            let error = too_large(version, BoardSize::L, size.0, size.1, size.2)
                .await
                .unwrap();
            assert_eq!(error.part, part, "{version}");
            assert_eq!((error.size, error.max), (max + 1, max), "{version}");
        }
    }
}

#[tokio::test]
async fn each_part_is_at_its_offset() {
    for version in VERSIONS {
        let checked = assemble_image(
            &props(version, BoardSize::M),
            vec![1; 100],
            vec![2; 100],
            vec![3; 100],
        )
        .await
        .unwrap();
        let image = checked.image;
        let regions = FlashRegions::new(version);
        let metadata = regions.metadata.start as usize;
        let roms = regions.slots_start as usize;
        assert_eq!(image.len(), roms + 100, "{version}");
        let holds =
            |range: core::ops::Range<usize>, value| image[range].iter().all(|&b| b == value);
        assert!(holds(0..100, 1), "{version}");
        assert!(holds(100..metadata, 0xFF), "{version}");
        assert!(holds(metadata..metadata + 100, 2), "{version}");
        assert!(holds(metadata + 100..roms, 0xFF), "{version}");
        assert!(holds(roms..roms + 100, 3), "{version}");
    }
}

/// An image with metadata but no ROM data includes the reserved region, so
/// programming erases it.
#[tokio::test]
async fn an_image_ends_with_its_last_part() {
    for (version, len) in [(VERSIONS[0], 48 * 1024 + 100), (VERSIONS[1], 128 * 1024)] {
        let props = props(version, BoardSize::M);
        let checked = assemble_image(&props, vec![1; 100], vec![2; 100], vec![])
            .await
            .unwrap();
        assert_eq!(checked.image.len(), len, "{version}");
        if let Some(reserved) = FlashRegions::new(version).reserved {
            let reserved = &checked.image[reserved.start as usize..reserved.end as usize];
            assert!(reserved.iter().all(|&b| b == 0xFF), "{version}");
        }
        let checked = assemble_image(&props, vec![1; 100], vec![], vec![])
            .await
            .unwrap();
        assert_eq!(checked.image, vec![1; 100], "{version}");
    }
}

/// A problem's text contains the values that identify it.
#[test]
fn a_problems_text_contains_its_values() {
    let text = ImageProblem::BoardMismatch {
        image: Board::Fire28A,
        expected: Board::Fire40A,
    }
    .to_string();
    assert!(text.contains("fire-28-a"), "{text}");
    assert!(text.contains("fire-40-a"), "{text}");

    let text = ImageProblem::ParseErrors(vec![
        ParseError::new("hw_rev", "first reason"),
        ParseError::new("pins", "second reason"),
    ])
    .to_string();
    assert!(text.contains("first reason"), "{text}");
    assert!(text.contains("second reason"), "{text}");

    let text = ImageProblem::ImageFile(ImageFileError::TooShort { short_by: 1111 }).to_string();
    assert!(text.contains("1111"), "{text}");
}
