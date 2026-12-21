//! Localized UI strings and UI artwork.
//!
//! Strings live in a `UITextDatabase` EBX per language (`localization/<code>_loc`), whose binary
//! chunk is a hash-sorted table of (key hash, byte offset) pairs followed by NUL-terminated
//! strings. Keys are the string IDs that gameplay data references (e.g. `UnitName_GUMediumCannonTank`).
//! UI images are loose PNGs under `UTFWinAssets/images` in the game root, found by file stem.

use std::collections::HashMap;
use std::io::{Cursor, SeekFrom};
#[cfg(feature = "render")]
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
#[cfg(feature = "render")]
use bevy::asset::RenderAssetUsages;
#[cfg(feature = "render")]
use bevy::image::{CompressedImageFormats, Image, ImageSampler, ImageType};
use binrw::{BinRead, binread, helpers::until_eof};
use serde::Deserialize;

use crate::blueprint::NameIndex;
use crate::ebx::{self, Ebx, Ref};
use crate::fb::{Archive, Guid};

/// Hash used for string keys: seed `0xFFFFFFFF`, `h = h * 33 + byte`, case-sensitive.
pub fn string_hash(key: &str) -> u32 {
    key.bytes().fold(u32::MAX, |h, b| h.wrapping_mul(33).wrapping_add(b as u32))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct UiTextDatabase {
    binary_chunk: Guid,
}

/// Offsets in the header are relative to the end of the 8-byte magic/size prefix.
#[binread]
#[br(little, magic = 0x0003_9000u32)]
struct StringTable {
    #[br(temp)]
    _size: u32,
    #[br(temp)]
    count: u32,
    #[br(temp)]
    entries_offset: u32,
    #[br(temp)]
    strings_offset: u32,
    #[br(seek_before = SeekFrom::Start(8 + entries_offset as u64), count = count)]
    entries: Vec<StringEntry>,
    #[br(seek_before = SeekFrom::Start(8 + strings_offset as u64), parse_with = until_eof)]
    strings: Vec<u8>,
}

#[binread]
struct StringEntry {
    hash: u32,
    offset: u32,
}

/// Strings are 8-bit ASCII text; the exporter wrote 0x81 for an opening single quote.
fn decode_text(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| if b == 0x81 { '\u{2018}' } else { b as char }).collect()
}

#[derive(Clone, Default)]
pub struct Strings {
    by_hash: HashMap<u32, String>,
}

impl Strings {
    /// `language` is a short code: `en`, `fr`, `de` or `ru`. Only English ships with this build.
    pub fn load(archive: &Archive, language: &str) -> Result<Strings> {
        let code = match language {
            "en" => "us2",
            "fr" | "de" | "ru" => language,
            other => bail!("unknown language {other}"),
        };
        let name = format!("localization/{code}_loc");
        let asset = Ebx::parse(&archive.read_ebx(&name)?)?;
        let db: UiTextDatabase = asset.read_first("UITextDatabase").with_context(|| format!("{name} has no UITextDatabase"))??;
        let chunk = archive.read_chunk(&db.binary_chunk).with_context(|| format!("{name}: string chunk not shipped"))?;
        let table = StringTable::read(&mut Cursor::new(chunk)).with_context(|| format!("parsing {name}"))?;

        let mut by_hash = HashMap::with_capacity(table.entries.len());
        for e in table.entries {
            let text = table.strings.get(e.offset as usize..).context("string offset out of range")?;
            let len = text.iter().position(|&b| b == 0).unwrap_or(text.len());
            by_hash.insert(e.hash, decode_text(&text[..len]));
        }
        Ok(Strings { by_hash })
    }

    /// Looks up a string ID such as a blueprint's `DisplayName` or `TooltipDescription`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.get_hash(string_hash(key))
    }

    pub fn get_hash(&self, hash: u32) -> Option<&str> {
        self.by_hash.get(&hash).map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.by_hash.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_hash.is_empty()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct GeneralFields {
    server_name: Option<String>,
    scripting: Option<Ref>,
}

impl Strings {
    /// General titles (e.g. "Dr. Thrax - Toxin General") have no string ID in the data. They are
    /// matched against the general's `ServerName` (`GLA_ToxinGeneral`) and its scripting asset
    /// (`gla_toxingeneral_logic`), comparing case- and space-insensitively against either the
    /// title's suffix ("… - Toxin General") or its nickname ("Junkyard - …").
    pub fn general_title(&self, archive: &Archive, names: &NameIndex, general_ebx: &str) -> Option<&str> {
        let asset = Ebx::parse(&archive.read_ebx(general_ebx).ok()?).ok()?;
        let general: GeneralFields = asset.read_first("RtsGeneral")?.ok()?;
        let mut words = Vec::new();
        if let Some((faction, kind)) = general.server_name.as_deref().and_then(|s| s.split_once('_')) {
            let kind = kind.strip_suffix("General").unwrap_or(kind);
            words.push(if kind == "Classic" { faction.to_owned() } else { kind.to_owned() });
        }
        let logic = general.scripting.as_ref().and_then(Ref::file).and_then(|f| names.get(f));
        if let Some(stem) = logic.and_then(|l| l.rsplit('/').next()).and_then(|l| l.split_once('_')).map(|(_, k)| k) {
            words.push(stem.trim_end_matches("_logic").trim_end_matches("general").to_owned());
        }
        let norm = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
        let words: Vec<String> = words
            .iter()
            .map(|w| norm(w))
            .filter(|w| !w.is_empty() && w != "basic")
            // Abbreviation used by asset names but not by titles.
            .map(|w| w.replace("expweapons", "experimentalweapons"))
            .collect();
        self.by_hash.values().map(String::as_str).find(|title| {
            let t = norm(title);
            t.ends_with("general") && words.iter().any(|w| t.ends_with(&format!("-{w}general")) || t.starts_with(&format!("{w}-")))
        })
    }
}

/// String IDs of an ability, upgrade or player power asset (any of `RtsAbility`, `RtsUpgrade` or
/// an `RtsPlayerAbility` subclass), as referenced by `UnitDef::abilities`/`upgrades` and
/// `GeneralDef::powers`.
#[derive(Debug, Clone, Default)]
pub struct ObjectText {
    pub name_key: Option<String>,
    pub description_key: Option<String>,
    pub notes_key: Option<String>,
    /// UI image name for the button.
    pub icon: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TextFields {
    #[serde(rename = "DisplayNameID")]
    display_name_id: Option<String>,
    #[serde(rename = "TooltipDescription")]
    tooltip_description: Option<String>,
    #[serde(rename = "GameplayNotes")]
    gameplay_notes: Option<String>,
    #[serde(rename = "ButtonIcon")]
    button_icon: Option<String>,
    #[serde(rename = "HalId_DisplayName")]
    hal_display_name: Option<String>,
    #[serde(rename = "HalId_Description")]
    hal_description: Option<String>,
    #[serde(rename = "HalId_GameplayNotes")]
    hal_gameplay_notes: Option<String>,
    #[serde(rename = "ButtonImage")]
    button_image: Option<String>,
}

fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.is_empty())
}

pub fn object_text(archive: &Archive, ebx_name: &str) -> Result<ObjectText> {
    let asset = Ebx::parse(&archive.read_ebx(ebx_name)?)?;
    asset
        .instances
        .iter()
        .filter_map(|i| ebx::from_instance::<TextFields>(&asset, i).ok())
        .map(|f| ObjectText {
            name_key: non_empty(f.display_name_id).or(non_empty(f.hal_display_name)),
            description_key: non_empty(f.tooltip_description).or(non_empty(f.hal_description)),
            notes_key: non_empty(f.gameplay_notes).or(non_empty(f.hal_gameplay_notes)),
            icon: non_empty(f.button_icon).or(non_empty(f.button_image)),
        })
        .find(|t| t.name_key.is_some())
        .with_context(|| format!("{ebx_name} has no display text"))
}

/// Loose UI PNGs indexed by case-insensitive file stem (names as used by blueprints and layouts,
#[cfg(feature = "render")]
/// e.g. `GU_MediumCannonTank`, `GU_MediumCannonTank_Portrait`).
pub struct UiImages {
    by_name: HashMap<String, PathBuf>,
}

#[cfg(feature = "render")]
impl UiImages {
    /// `game_root` is the install directory containing `Data` and `UTFWinAssets`.
    pub fn scan(game_root: &Path) -> Result<UiImages> {
        let mut by_name = HashMap::new();
        let mut stack = vec![game_root.join("UTFWinAssets").join("images")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
                let path = entry?.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"))
                    && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                {
                    by_name.entry(stem.to_ascii_lowercase()).or_insert(path);
                }
            }
        }
        Ok(UiImages { by_name })
    }

    /// Same as [`UiImages::scan`], from the archive's `Data` directory.
    pub fn from_data_dir(data_dir: &Path) -> Result<UiImages> {
        Self::scan(data_dir.parent().context("data directory has no parent")?)
    }

    pub fn path(&self, name: &str) -> Option<&Path> {
        self.by_name.get(&name.to_ascii_lowercase()).map(PathBuf::as_path)
    }

    pub fn load(&self, name: &str) -> Result<Image> {
        let path = self.path(name).with_context(|| format!("UI image {name} not found"))?;
        let bytes = std::fs::read(path)?;
        Ok(Image::from_buffer(
            &bytes,
            ImageType::Extension("png"),
            CompressedImageFormats::NONE,
            true,
            ImageSampler::default(),
            RenderAssetUsages::RENDER_WORLD,
        )?)
    }

    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }
}
