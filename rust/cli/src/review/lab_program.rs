// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! `lab program` and `program` given the other's firmware.

use onerom_app::BoardSize;
use onerom_cli::Error;

use super::{failed, written_failure};
use crate::lab::lab_image;
use crate::test_board::image_file;

/// Prints the transcript of `lab program` given `image` as `file`, up to the
/// image check.
async fn lab_program(file: &str, image: &[u8]) {
    println!("$ onerom lab program --firmware {file}");
    match lab_image(file, image).await {
        Ok(_) => println!("~ (continues)"),
        Err(e) => failed(e),
    }
}

#[tokio::test]
async fn one_rom_firmware() {
    lab_program("onerom.bin", &image_file(BoardSize::M, 3).await).await;
}

#[tokio::test]
async fn a_file_that_isnt_firmware() {
    lab_program("erased.bin", &vec![0xff; 0x1000]).await;
}

/// A Lab image passes the image checks before this error.
#[tokio::test]
async fn program_given_lab_firmware() {
    println!("$ onerom program --firmware lab.bin");
    written_failure(&Error::LabFirmware("lab.bin".to_string()));
}
