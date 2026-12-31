// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Checks, metadata encoding and recovery of `data_slew` and `data_drive`.

use onerom_config::fw::FirmwareVersion;
use onerom_metadata::{
    DataDrive as MetadataDataDrive, DataSlew as MetadataDataSlew, MaybeKnown, OneromDataSlewDrive,
};

use super::addr_mon::plugin_name;
use crate::{Config, DataDrive, DataSlew, Error, MIN_DATA_SLEW_DRIVE_VERSION, Result};

const SLEW_KEY: &str = "data_slew";
const DRIVE_KEY: &str = "data_drive";

/// The key of the first of `slew` and `drive` that is set.
fn first_set(slew: Option<DataSlew>, drive: Option<DataDrive>) -> Option<&'static str> {
    slew.map(|_| SLEW_KEY).or(drive.map(|_| DRIVE_KEY))
}

pub(crate) fn check_config(version: FirmwareVersion, config: &Config) -> Result<()> {
    let mut used = first_set(config.data_slew, config.data_drive);
    for chip_set in &config.chip_sets {
        let Some(key) = chip_set
            .firmware_overrides
            .as_ref()
            .and_then(|overrides| overrides.fire.as_ref())
            .and_then(|fire| first_set(fire.data_slew, fire.data_drive))
        else {
            continue;
        };
        if let Some(plugin) = chip_set
            .chips
            .iter()
            .find(|chip| chip.chip_type.resolved().is_plugin())
        {
            return Err(Error::DataSlewDriveOnPlugin {
                plugin: plugin_name(plugin),
                key,
            });
        }
        used = used.or(Some(key));
    }

    match used {
        Some(feat) if version < MIN_DATA_SLEW_DRIVE_VERSION => Err(Error::FirmwareTooOld {
            feat,
            version,
            minimum: MIN_DATA_SLEW_DRIVE_VERSION,
        }),
        _ => Ok(()),
    }
}

/// The metadata's global values.
pub(crate) fn metadata_value(
    slew: Option<DataSlew>,
    drive: Option<DataDrive>,
) -> OneromDataSlewDrive {
    let mut pins = OneromDataSlewDrive::default();
    pins.slew = Some(metadata_slew(slew));
    pins.drive = Some(metadata_drive(drive));
    pins
}

pub(crate) fn metadata_slew(slew: Option<DataSlew>) -> MaybeKnown<MetadataDataSlew> {
    MaybeKnown::Known(match slew {
        None => MetadataDataSlew::DataSlewNotSet,
        Some(DataSlew::Slow) => MetadataDataSlew::DataSlewSlow,
        Some(DataSlew::Fast) => MetadataDataSlew::DataSlewFast,
    })
}

pub(crate) fn metadata_drive(drive: Option<DataDrive>) -> MaybeKnown<MetadataDataDrive> {
    MaybeKnown::Known(match drive {
        None => MetadataDataDrive::DataDriveNotSet,
        Some(DataDrive::Ma2) => MetadataDataDrive::DataDrive2ma,
        Some(DataDrive::Ma4) => MetadataDataDrive::DataDrive4ma,
        Some(DataDrive::Ma8) => MetadataDataDrive::DataDrive8ma,
        Some(DataDrive::Ma12) => MetadataDataDrive::DataDrive12ma,
    })
}

/// The config value of a metadata slew rate. `None` where it isn't set or isn't
/// recognised.
pub(crate) fn recover_slew(slew: Option<MaybeKnown<MetadataDataSlew>>) -> Option<DataSlew> {
    match slew? {
        MaybeKnown::Known(MetadataDataSlew::DataSlewSlow) => Some(DataSlew::Slow),
        MaybeKnown::Known(MetadataDataSlew::DataSlewFast) => Some(DataSlew::Fast),
        MaybeKnown::Known(MetadataDataSlew::DataSlewNotSet) | MaybeKnown::Unknown(_) => None,
    }
}

/// The config value of a metadata drive strength. `None` where it isn't set or
/// isn't recognised.
pub(crate) fn recover_drive(drive: Option<MaybeKnown<MetadataDataDrive>>) -> Option<DataDrive> {
    match drive? {
        MaybeKnown::Known(MetadataDataDrive::DataDrive2ma) => Some(DataDrive::Ma2),
        MaybeKnown::Known(MetadataDataDrive::DataDrive4ma) => Some(DataDrive::Ma4),
        MaybeKnown::Known(MetadataDataDrive::DataDrive8ma) => Some(DataDrive::Ma8),
        MaybeKnown::Known(MetadataDataDrive::DataDrive12ma) => Some(DataDrive::Ma12),
        MaybeKnown::Known(MetadataDataDrive::DataDriveNotSet) | MaybeKnown::Unknown(_) => None,
    }
}
