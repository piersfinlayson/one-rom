# Changelog

## v0.2.10 - unreleased

- Supports firmware v0.9.0.
- If One ROM loses power while it's being programmed it can be programmed again over USB. Previously it could be left running incomplete firmware.
- The USB list displays each One ROM Fire's board and serial, for example `Fire 28 D E126C9F97C10ADAC`. Previously it displayed the USB ID, for example `Fire USB (1209:F542)`.
- An erase or write that One ROM doesn't permit now fails with instructions to stop One ROM first, or to update Studio if One ROM's firmware is newer. Previously it failed with `endpoint stalled`.
- Fix: the error when a ROM slot doesn't fit contained the wrong slot number if the image had plugins.
- Fix: Open in Create failed with firmware released after Studio's last known version.
- Fix: with more than one One ROM connected, Studio might select a different one after a reboot.

## v0.2.9 - 2026-12-31

- Supports `data_slew` and `data_drive` in ROM configs, which set the data pins' slew rate and drive strength.

## v0.2.8 - 2026-12-13

- Fix: flashing an L image onto an L board with One ROM Lab on it failed.

## v0.2.7 - 2026-12-10

- Supports `boot_slot` in ROM configs, which sets a ROM slot to boot from instead of using the image select jumpers.
- Flashing a One ROM that another program is using over another connection fails with "One ROM is in use over another connection".

## v0.2.6 - 2026-11-21

- Published for 32-bit ARM Linux, including 32-bit Raspberry Pi OS.

## v0.2.5 - 2026-11-08

- Moves to logic shared with the CLI to combine and verify built firmware.
- The Analyse tab's Open in Create button copies the configuration and ROM images of a One ROM or firmware file into the Create tab.
- An image fails to build when a plugin's boot slot address is outside its region.
- Fix: Due to longer ROM config names the "Loaded (xxx bytes)" was wrapping. It has been removed.

## v0.2.4 - 2026-10-06

- Rebuilt against the Rust crates released with firmware v0.8.0.
- Supports commissioned One ROMs in bootloader mode using One ROM's own bootloader VID and PID.
- The .deb installs One ROM's udev rules.
- Supports L boards, over USB or a debug probe. Create has a Board Size picker. Detect sets it, and an image file loaded in Analyse sets it to the size the image requires.
- A damaged .bin file fails to flash from Analyse.
- Detect sets Create's Board to a commissioned One ROM's board type.
- Analyse displays a note when a commissioned One ROM's firmware is for another board.
- An image for another board type fails to flash to a commissioned One ROM.
- Fix Detect failing after the CLI or another program used the One ROM.
- Fix Stop and Run in Analyse discarding a loaded .bin file.
- Fix Run disappearing a second after a flash or on a rescan. Run shows after flashing an image that includes the USB plugin.
- Fix loading a .bin file in Analyse showing or hiding Run and Stop.
- Fix Run showing for a One ROM connected through a debug probe, where it fails.
- A config can refer to a plugin by name, `"plugin": "usb"`, instead of a URL. The latest plugin release compatible with the selected firmware is used.
- A config with a plugin in the slot for the other type of plugin fails with `'host-control' is a user plugin but is configured as the system plugin`, rather than a manifest type mismatch.
- The .deb supports glibc 2.35 and later.

## v0.2.3 - 2026-09-17

- Add the `27C400Pin31A17` and `27C200Pin31NC` chip types, for the Amiga A500 rev 5 Kickstart socket.

## v0.2.2 - 2026-09-08

- Build errors now name the ROM image at fault by its file, and an image smaller than the chip with truncate set reads as too small rather than too large.
- Check a plugin named by a config for firmware compatibility before building.  A plugin binary declares only the minimum firmware it needs, so a release withdrawn for a newer firmware - USB v0.1.2, which hard faults on v0.7.0 - was previously built in and flashed.
- New 24, 32 and 40 pin boards - fire-24-g, fire-32-c and fire-40-c.
- Move to probe-rs 0.32 from crates.io.  The panic when analyzing a Fire with a debug probe, which v0.1.3 worked around by moving to a fork, is fixed upstream, and reports which target/debug port combination was at fault instead of crashing.  Building Studio no longer needs libudev or libusb, since probe-rs 0.32 takes hidapi's pure-Rust `basic-udev` backend.

## v0.2.1 - 2026-08-09

- Support devices with overridden serials

## v0.2.0 - 2026-07-20

- Support firmware v0.7.x

## v0.1.23 - 2026-06-05

- Change USB Fire erase timeout to 20s from 10s (to match CLI).

## v0.1.22 - 2026-06-02

- New 28 and 32 pin boards - fire-28-c and fire-32-b.

## v0.1.21 - 2026-05-26

- Re-added 23QL384 ROM type
- More ROM aliases

## v0.1.20 - 2026-05-14

- Moved 23QL384 support to a 23QL512 type.

## v0.1.19 - 2026-05-12

- Added _prototype_ support for the new 23QL384 ROM type.  May be deprecated or modified in a future release.

## v0.1.18 - 2026-05-08

- Add 2364, 2732, 2716, 2708 and 2704 support on One ROM 28 boards.  See the main [CHANGELOG](/CHANGELOG.md) for important notes on this support, including warnings about potential damage if not used correctly.

## v0.1.17 - 2026-04-02

- Add 27C080, 28C16, 28C64, 28C256 and 28C512 ROM support.

## v0.1.16 - 2026-03-26

- Pulls in new boards and chip types (including chip type alias support)
- Adds a "reload" button next to selected config, to streamline config update workflow
- Inherits new, more robust picoboot crate 0.2.1
- Make errors new helpful.
- Supports "running" boards - stop them using the UI before progamming.

## v0.1.15 - 2026-02-25

- Added 2704/2708 ROM support.
- Added prototype One ROM 32 support (27C010, 27C020, 27C040, 27C301 and 27C080 via stacked One ROM 32s).

## v0.1.14 - 2026-02-22

- Fixed #152 (Studio fails to flash large images to One ROM 40 ROMs)

## v0.1.13 - 2026-02-22

Adds One ROM 40 ROM support.

## v0.1.12

## v0.1.11 - 2026-02-3

- Add some keyboard shortcuts to One ROM Studio:
  - r: Rescan devices
  - f: Flash firmware
- Added 231024 support.

## v0.1.9 - 2026-01-22

### Fixed

- Fixed #90 in v0.6.0 when older (pre v0.1.8) versions of One ROM Studio are used to build firmware images with more than one ROM set, One ROM will not boot on any ROM set other than ROM set 0.
- 2732 ROM type serving was broken - the top 2K replicated the bottom 2K.  Fixed (#103).  This included fixing the testing, which had also not caught this issue.

## v0.1.8 - 2026-01-14

### Added

- Support for low level config of firmware at runtime using JSON files #87.

## v0.1.7 - 2026-01-03

### Added

- #77 - Support for serving multi-ROM sets using Fire PIO algorithm.

## v0.1.6 - 2026-01-01

### Added

- 231024 ROM support in JSON config files.
- fire-24-c
- ice-24-i

## v0.1.5 - 2025-12-12

### Added

- fire-28-a

## v0.1.4 - 2025-12-09

### Added

- Support for local files to onerom-fw and onerom-studio.

### Fixed

- Set Windows PE file and product versions to match Cargo version.

## v0.1.3 - 2025-11-24

### Fixed

- Panic (crash) when analyzing a Fire with a debug probe.  Moved to fork of probe-rs with fix for panic.
- Allow multi-rom sets to be built
- Statically link with vcruntime

## v0.1.2 - 2025-11-09

- Built with rustc 1.91
- Move to probe-rs 0.30
- Added ability to load ROM config JSON files from disk in Create view
- Added online manifest to access latest URLs, with local cache file backup, and defaults as further backup
- Added app version update check and download link

## v0.1.1 - 2025-10-30

- Built with rustc 1.90
- Mac and Windows releases now signed.
- Mac app now uses the One ROM liquid glass icon.
- Moved to libusb-less DFU implementation using `dfu-rs` and `nusb` crates.
- Moved to manual rescanning to detect probes and USB devices.
- Added network connectivity icon.
- Single universal macOS dmg installer instead of separate Intel and Apple Silicon versions.
- Added ability to load ROM config JSON files from disk in Create view.
