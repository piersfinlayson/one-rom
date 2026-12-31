// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Value parsers for `--data-slew` and `--data-drive`.

use clap::builder::{PossibleValue, TypedValueParser};
use clap::error::{ContextKind, ContextValue, ErrorKind};
use onerom_gen::{DataDrive, DataSlew};

/// Value parser driven by a type's own list of values.
///
/// A value added to the type is accepted here and appears in `--help` without
/// a CLI change. A spelling only the type's own parser accepts, for example
/// `4` for `4mA`, isn't advertised.
#[derive(Clone)]
pub struct NamedValueParser<T: 'static> {
    parse: fn(&str) -> Option<T>,
    values: &'static [T],
    name: fn(&T) -> &'static str,
}

pub fn data_slew_parser() -> NamedValueParser<DataSlew> {
    NamedValueParser {
        parse: DataSlew::try_from_str,
        values: DataSlew::supported_values(),
        name: DataSlew::name,
    }
}

pub fn data_drive_parser() -> NamedValueParser<DataDrive> {
    NamedValueParser {
        parse: DataDrive::try_from_str,
        values: DataDrive::supported_values(),
        name: DataDrive::name,
    }
}

impl<T: Clone + Send + Sync + 'static> TypedValueParser for NamedValueParser<T> {
    type Value = T;

    fn parse_ref(
        &self,
        cmd: &clap::Command,
        arg: Option<&clap::Arg>,
        value: &std::ffi::OsStr,
    ) -> Result<Self::Value, clap::Error> {
        value.to_str().and_then(self.parse).ok_or_else(|| {
            let mut error = clap::Error::new(ErrorKind::InvalidValue).with_cmd(cmd);
            if let Some(arg) = arg {
                error.insert(
                    ContextKind::InvalidArg,
                    ContextValue::String(arg.to_string()),
                );
            }
            error.insert(
                ContextKind::InvalidValue,
                ContextValue::String(value.to_string_lossy().into_owned()),
            );
            error.insert(
                ContextKind::ValidValue,
                ContextValue::Strings(
                    self.values
                        .iter()
                        .map(|value| (self.name)(value).to_string())
                        .collect(),
                ),
            );
            error
        })
    }

    fn possible_values(&self) -> Option<Box<dyn Iterator<Item = PossibleValue> + '_>> {
        Some(Box::new(
            self.values
                .iter()
                .map(|value| PossibleValue::new((self.name)(value))),
        ))
    }
}
