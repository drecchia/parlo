//! `installed.json`: which plugins there are, and what the user gave each.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::ops::{Deref, DerefMut};
use std::path::Path;

use semver::Version;
use serde::{Deserialize, Serialize};

use super::disk::{Disk, patiently};
use crate::plugins::authorize::Grant;
use crate::plugins::consent::Consent;
use crate::plugins::manifest::{self, Source};
use crate::plugins::source::Place;
use crate::plugins::types::ReadyReason;

/// Raised when an older Parlo could no longer read the file, or would lose
/// something by writing it back.
const FORMAT: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Entry {
    pub id: String,
    pub version: Version,
    /// Of the package, which is stored under this name.
    pub sha256: String,
    pub origin: Origin,
    /// As the user gave it. What runs is limited further by what the manifest
    /// means to this Parlo.
    pub grant: Grant,
    pub enabled: bool,
    /// Parlo went down while the plugin was running; off until the user turns
    /// it on or updates it.
    #[serde(default)]
    pub crashed: bool,
    /// The `ready` no handler has finished yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<ReadyReason>,
    /// The user removed it, and not everything of it is gone yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removing: Option<Removing>,
    /// Its place among those that change what is sent, once the user chose
    /// one. The others come after, by their ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u32>,
    /// How it is kept up to date, when it came from GitHub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<Follow>,
    /// The version it was updated from, whose package is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Before>,
}

impl Origin {
    /// Whether both are in one repository on GitHub.
    pub fn is_same_repository(&self, other: &Self) -> bool {
        matches!((self, other), (Self::GitHub(one), Self::GitHub(other)) if one.is_same_repository(other))
    }
}

/// What Parlo remembers of a plugin's repository, beside where it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Follow {
    /// The author's public key, once a version was signed: from then on every
    /// other has to be.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The newest version that took Parlo down soon after the user updated to
    /// it. Neither it nor an older one is offered again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avoided: Option<Version>,
    /// Since when the repository cannot be read, in seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing_since: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Before {
    pub version: Version,
    pub sha256: String,
    /// What the user had agreed to for it.
    pub consent: Consent,
    /// When it was replaced, in seconds since 1970.
    pub until: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Origin {
    /// It came inside Parlo, this one or an earlier one.
    Official,
    /// The folder of this name in the development folder.
    Development(String),
    /// A folder or a file the user picked. The interface warns about it.
    Local,
    /// A folder of a repository, which it is updated from. The same warning.
    #[serde(rename = "github")]
    GitHub(Place),
}

impl Origin {
    pub fn source(&self) -> Source {
        match self {
            Self::Official => Source::Official,
            Self::Development(_) => Source::Development,
            Self::Local | Self::GitHub(_) => Source::Local,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removing {
    /// Its data goes too.
    pub data: bool,
}

/// Why the list of plugins cannot be used. Until the user decides, no plugin is
/// on and nothing is changed, so nothing is lost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    Damaged(String),
    /// A newer Parlo wrote it, in this format.
    Newer(u32),
    /// The system's own words.
    Unreadable(String),
    Unwritable(String),
}

impl Trouble {
    /// What the user is told: a source string of the page's catalog, and what
    /// goes in its `{why}`.
    pub fn words(&self) -> (&'static str, String) {
        match self {
            Self::Damaged(why) => (
                "The list of plugins is damaged ({why}). No plugin is on, and nothing was deleted. Whether one would have checked what you send is not known, so each text waits for you.",
                why.clone(),
            ),
            Self::Newer(format) => (
                "A newer Parlo wrote the list of plugins ({why}). No plugin is on, and nothing was deleted. Whether one would have checked what you send is not known, so each text waits for you.",
                format!("{format} > {FORMAT}"),
            ),
            Self::Unreadable(why) => (
                "The list of plugins cannot be read ({why}). No plugin is on, and nothing was deleted. Whether one would have checked what you send is not known, so each text waits for you.",
                why.clone(),
            ),
            Self::Unwritable(why) => (
                "The list of plugins cannot be saved ({why}). Nothing was changed, and nothing was deleted.",
                why.clone(),
            ),
        }
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Damaged(why) => write!(f, "the list of plugins is damaged ({why})")?,
            Self::Newer(format) => write!(
                f,
                "a newer Parlo wrote the list of plugins (format {format}, this one reads {FORMAT})"
            )?,
            Self::Unreadable(why) => write!(f, "the list of plugins cannot be read ({why})")?,
            Self::Unwritable(why) => write!(f, "the list of plugins cannot be saved ({why})")?,
        }
        f.write_str(": no plugin is on, and nothing was deleted")
    }
}

impl std::error::Error for Trouble {}

/// A plugin the user removed without what it keeps. Whoever installs one with
/// its id takes that over, so where it came from is remembered as long.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Kept {
    pub id: String,
    pub name: String,
    pub origin: Origin,
    /// Its author's public key, when they signed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The user deletes it, and not everything of it is gone yet.
    #[serde(default)]
    pub removing: bool,
}

/// The plugins by id, and what is left of removed ones.
#[derive(Clone, Debug, Default)]
pub struct Registry {
    plugins: BTreeMap<String, Entry>,
    /// None of an id in `plugins`.
    pub kept: BTreeMap<String, Kept>,
}

impl Deref for Registry {
    type Target = BTreeMap<String, Entry>;

    fn deref(&self) -> &Self::Target {
        &self.plugins
    }
}

impl DerefMut for Registry {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.plugins
    }
}

#[derive(Serialize)]
struct Written<'a> {
    format: u32,
    plugins: Vec<&'a Entry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    kept: Vec<&'a Kept>,
}

#[derive(Deserialize)]
struct Read {
    plugins: Vec<Entry>,
    #[serde(default)]
    kept: Vec<Kept>,
}

#[derive(Deserialize)]
struct Format {
    format: u32,
}

/// None when there is no file.
pub fn read(path: &Path) -> Result<Option<Registry>, Trouble> {
    let bytes = match patiently(|| std::fs::read(path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Trouble::Unreadable(error.to_string())),
    };
    // Serde's message can quote the file, which names the chats the user chose.
    let damaged = |error: serde_json::Error| {
        Trouble::Damaged(format!("line {}, column {}", error.line(), error.column()))
    };
    // By itself first: the rest of a newer file may read as anything.
    let Format { format } = serde_json::from_slice(&bytes).map_err(damaged)?;
    if format > FORMAT {
        return Err(Trouble::Newer(format));
    }
    let Read { plugins, kept } = serde_json::from_slice(&bytes).map_err(damaged)?;
    let mut registry = Registry::default();
    for entry in plugins {
        // They become file names.
        let before = entry.before.as_ref().map(|before| &before.sha256);
        let digests = [&entry.sha256].into_iter().chain(before).all(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        });
        if !manifest::is_safe_id(&entry.id) || !digests {
            return Err(Trouble::Damaged("an id or a digest is not one".into()));
        }
        if registry.insert(entry.id.clone(), entry).is_some() {
            return Err(Trouble::Damaged("a plugin is there twice".into()));
        }
    }
    for kept in kept {
        if !manifest::is_safe_id(&kept.id) {
            return Err(Trouble::Damaged("an id or a digest is not one".into()));
        }
        registry.kept.insert(kept.id.clone(), kept);
    }
    Ok(Some(registry))
}

pub fn write(disk: &Disk, path: &Path, registry: &Registry) -> io::Result<()> {
    let written = Written {
        format: FORMAT,
        plugins: registry.values().collect(),
        kept: registry.kept.values().collect(),
    };
    disk.write(path, &serde_json::to_vec_pretty(&written)?)
}
