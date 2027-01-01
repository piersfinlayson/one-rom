// src/released.rs
//
// The schema as the last release shipped it, read through the narrowest view
// that can answer where a byte sits and what a plugin-facing item said of the
// release it arrived in.

use serde::Deserialize;
use std::path::Path;

use crate::schema::{
    ConstantValue, FIRST_PLUGIN_API_VERSION, FieldShape, NamedSizes, derived_ora_name, prim_size,
};

// ---------------------------------------------------------------------------
// The narrow view
// ---------------------------------------------------------------------------

// Nothing here denies unknown fields, and almost nothing is required.  The
// working schema's own reader is strict on purpose - a misspelled key there is
// a mechanism quietly doing nothing - but this reads a file written against an
// older set of keys, and asks only where a byte sits, what a constant holds,
// and which release a plugin-facing item said it arrived in.  A key since
// renamed, or one added after the copy was taken, bears on none of those, so
// it is skipped rather than refused.  That leaves the keys of this file free
// to move, which is what [schema] format_version is for.

/// The last released schema.
#[derive(Deserialize, Debug)]
pub struct Released {
    #[serde(default)]
    schema: ReleasedMetadata,
    /// Not in schemas released before 0.9.0.
    #[serde(default)]
    plugin_api_versions: Vec<ReleasedPluginApiVersion>,
    #[serde(default)]
    pub constants: Vec<ReleasedConstant>,
    #[serde(default)]
    pub type_aliases: Vec<ReleasedAlias>,
    #[serde(default)]
    pub enums: Vec<ReleasedEnum>,
    #[serde(default)]
    pub bitfields: Vec<ReleasedBitfield>,
    #[serde(default)]
    pub structs: Vec<ReleasedStruct>,
    #[serde(default)]
    pub tagged_fams: Vec<ReleasedTaggedFam>,
    /// The `[[plugin_keys]]` table.  Absent in every copy taken before 0.8.0,
    /// which is when the table arrived.
    #[serde(default, rename = "plugin_keys")]
    unstored_keys: Vec<ReleasedPluginKey>,
}

#[derive(Deserialize, Debug, Default)]
struct ReleasedMetadata {
    /// Absent in every schema before 0.8.0, which is when the key arrived.
    firmware_release: Option<String>,
    /// Set where the crate has never released, so there is no shipped layout
    /// to compare against. Declared rather than inferred from an absent or
    /// empty file, both of which stay errors.
    #[serde(default)]
    unreleased: bool,
}

#[derive(Deserialize, Debug)]
struct ReleasedPluginApiVersion {
    version: u32,
    first_release: String,
}

#[derive(Deserialize, Debug)]
pub struct ReleasedConstant {
    pub name: String,
    pub value: ConstantValue,
    /// Whether the copy had this constant in the plugin API.
    #[serde(default)]
    pub ora_api: bool,
    ora_name: Option<String>,
    /// Absent in every copy taken before `first_release` existed, and in every
    /// constant no plugin can see.
    pub first_release: Option<String>,
}

impl ReleasedConstant {
    pub fn ora_name(&self) -> String {
        match &self.ora_name {
            Some(name) => name.clone(),
            None => derived_ora_name(&self.name),
        }
    }
}

/// A plugin key's id and first release.
#[derive(Deserialize, Debug)]
pub struct ReleasedPluginKey {
    pub name: String,
    pub id: u32,
    /// Absent in every copy taken before `first_release` existed.
    pub first_release: Option<String>,
}

#[derive(Deserialize, Debug)]
pub struct ReleasedAlias {
    pub name: String,
    pub underlying: String,
}

#[derive(Deserialize, Debug)]
pub struct ReleasedEnum {
    pub name: String,
    pub size: u32,
    /// Empty for an enum whose values come from elsewhere, such as
    /// `onerom_rom_type_t` from `chip-types.json`.
    #[serde(default)]
    pub variants: Vec<ReleasedEnumVariant>,
    /// Whether the copy had this enum's values in the plugin API.
    #[serde(default)]
    pub ora_api: bool,
    /// Absent in every copy taken before an enum could reach the plugin API,
    /// and in every enum a plugin can't see.
    pub first_release: Option<String>,
}

/// An enum value, reduced to its name and number, and the release it reached
/// the plugin API in where it states one.  Devices and hosts already hold the
/// number, so neither the name nor the number may change.
#[derive(Deserialize, Debug)]
pub struct ReleasedEnumVariant {
    pub name: String,
    pub value: i64,
    /// Absent where the value took its enum's, and in every copy taken before
    /// a value could state its own.
    pub first_release: Option<String>,
}

/// A bit field reduced to its size, its members' bits and their releases.  A
/// released member's bits can't move because hosts read them in place.
#[derive(Deserialize, Debug)]
pub struct ReleasedBitfield {
    pub name: String,
    pub size: u32,
    #[serde(default)]
    pub ora_api: bool,
    pub first_release: Option<String>,
    #[serde(default)]
    pub members: Vec<ReleasedBitfieldMember>,
}

impl ReleasedBitfield {
    pub fn member_release<'a>(&'a self, member: &'a ReleasedBitfieldMember) -> Option<&'a str> {
        member
            .first_release
            .as_deref()
            .or(self.first_release.as_deref())
    }
}

#[derive(Deserialize, Debug)]
pub struct ReleasedBitfieldMember {
    pub name: String,
    pub bit: u32,
    pub width: Option<u32>,
    pub first_release: Option<String>,
}

impl ReleasedBitfieldMember {
    pub fn width(&self) -> u32 {
        self.width.unwrap_or(1)
    }
}

#[derive(Deserialize, Debug)]
pub struct ReleasedStruct {
    pub name: String,
    #[serde(default)]
    pub fields: Vec<ReleasedField>,
}

#[derive(Deserialize, Debug)]
pub struct ReleasedTaggedFam {
    pub name: String,
    pub discriminant_field: String,
    pub discriminant_type: String,
    pub param_len_field: String,
    /// Absent in every copy taken before the length could be wider than a
    /// `u8`, and so `u8` there.
    pub param_len_type: Option<String>,
    /// Absent in every copy taken before a family could be standalone.
    #[serde(default)]
    pub standalone: bool,
    #[serde(default)]
    pub common_fields: Vec<ReleasedField>,
    #[serde(default)]
    pub variants: Vec<ReleasedVariant>,
}

#[derive(Deserialize, Debug)]
pub struct ReleasedVariant {
    pub discriminant: String,
    #[serde(default)]
    pub fields: Vec<ReleasedField>,
}

/// A field, reduced to what decides where its bytes sit and how they are
/// read, plus the plugin key it exposes them under.
#[derive(Deserialize, Debug)]
pub struct ReleasedField {
    pub name: String,
    pub kind: String,
    #[serde(rename = "type")]
    pub type_: Option<String>,
    pub element: Option<String>,
    pub count: Option<u32>,
    pub rows: Option<u32>,
    pub cols: Option<u32>,
    pub size: Option<u32>,
    /// The plugin key this field carried, where it carried one.
    pub plugin_key: Option<ReleasedPluginKey>,
}

impl ReleasedField {
    /// This field as the layout walk sees it.
    pub fn shape(&self) -> FieldShape<'_> {
        FieldShape {
            name: &self.name,
            kind: &self.kind,
            type_: self.type_.as_deref(),
            element: self.element.as_deref(),
            count: self.count,
            rows: self.rows,
            cols: self.cols,
            size: self.size,
        }
    }
}

impl NamedSizes for Released {
    fn enum_size(&self, name: &str) -> Option<usize> {
        self.enums
            .iter()
            .find(|e| e.name == name)
            .map(|e| e.size as usize)
    }

    fn alias_size(&self, name: &str) -> Option<usize> {
        self.type_aliases
            .iter()
            .find(|a| a.name == name)
            .map(|a| prim_size(&a.underlying))
    }

    fn bitfield_size(&self, name: &str) -> Option<usize> {
        self.bitfields
            .iter()
            .find(|b| b.name == name)
            .map(|b| b.size as usize)
    }
}

impl Released {
    pub fn load(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        Self::parse(&std::fs::read_to_string(path)?)
    }

    /// Parse a released schema held in memory.
    ///
    /// Split out from [`Released::load`] so the comparison can be exercised
    /// against a pair of schemas built in a test, with no file to write.
    pub fn parse(content: &str) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(toml::from_str(content)?)
    }

    /// The release this copy describes, where it says.
    ///
    /// A copy taken before the key existed says nothing, and the caller reads
    /// that as a release earlier than the one the key arrived in.
    /// Whether the crate has yet to release, in which case the file states
    /// that and describes nothing.
    pub fn unreleased(&self) -> bool {
        self.schema.unreleased
    }

    pub fn firmware_release(&self) -> Option<&str> {
        self.schema.firmware_release.as_deref()
    }

    /// The newest plugin API version.
    pub fn plugin_api_version(&self) -> u32 {
        self.plugin_api_versions
            .iter()
            .map(|v| v.version)
            .max()
            .unwrap_or(FIRST_PLUGIN_API_VERSION)
    }

    /// The first release of plugin API version `version`.
    ///
    /// `None` if the schema doesn't have that version.  `Some(None)` if it
    /// doesn't have a `[[plugin_api_versions]]` table.
    pub fn plugin_api_release(&self, version: u32) -> Option<Option<&str>> {
        if self.plugin_api_versions.is_empty() {
            return (version == FIRST_PLUGIN_API_VERSION).then_some(None);
        }
        self.plugin_api_versions
            .iter()
            .find(|v| v.version == version)
            .map(|v| Some(v.first_release.as_str()))
    }

    /// The value of a named constant, where the file declares one.
    pub fn constant(&self, name: &str) -> Option<&ConstantValue> {
        self.constants
            .iter()
            .find(|c| c.name == name)
            .map(|c| &c.value)
    }

    /// The constants the copy put in the plugin API.
    ///
    /// A constant the copy declares without `ora_api` is not one of them: a
    /// plugin could not see it then, so this release is where it arrives.
    pub fn ora_constants(&self) -> impl Iterator<Item = &ReleasedConstant> {
        self.constants.iter().filter(|c| c.ora_api)
    }

    /// The enums whose values the copy put in the plugin API.
    pub fn ora_enums(&self) -> impl Iterator<Item = &ReleasedEnum> {
        self.enums.iter().filter(|e| e.ora_api)
    }

    pub fn ora_bitfields(&self) -> impl Iterator<Item = &ReleasedBitfield> {
        self.bitfields.iter().filter(|b| b.ora_api)
    }

    /// Every plugin key the copy carried.
    ///
    /// Only `[[structs]]` fields and `[[plugin_keys]]` are read, because those
    /// are where the working schema's own `plugin_keys` looks and a key found
    /// anywhere else would never be generated.
    pub fn plugin_keys(&self) -> impl Iterator<Item = &ReleasedPluginKey> {
        self.structs
            .iter()
            .flat_map(|s| s.fields.iter())
            .filter_map(|f| f.plugin_key.as_ref())
            .chain(&self.unstored_keys)
    }
}
