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
    /// How it is kept up to date, once it came from GitHub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<Follow>,
    /// What waited to be sent in the feature it takes the place of is not sent,
    /// in no account: the user said so before the plugin was on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drop_waiting: bool,
    /// The version it was updated from, whose package is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Before>,
    /// Why an update turned it off, until the user says anything of it. It is
    /// off by `enabled`, which an older Parlo goes by too; that one leaves this
    /// out, and then it is just off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_switch_off: Option<OwnSwitch>,
}

/// The switch of its own that was off while the plugin was on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OwnSwitch {
    /// The version before had it.
    OfVersion,
    /// The Parlo before had it, beside a listener.
    OfListener,
}

impl Entry {
    /// Whether this version came from the list of a repository.
    pub fn is_listed(&self) -> bool {
        self.follow.as_ref().is_some_and(|follow| follow.listed)
    }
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
    /// The version the user went back from. The repository offers it again, but
    /// what comes inside a later Parlo does not bring it back by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<Version>,
    /// This version came from the list of a repository, and not inside Parlo.
    /// Without it, one from GitHub whose place is no repository here is of an
    /// address of one plugin, which Parlo took once and looks at no more. A
    /// Parlo that does not know this leaves it out when it writes the list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub listed: bool,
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
    /// As in [`Follow`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub listed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Origin {
    /// It came inside Parlo, this one or an earlier one, or from the official
    /// repository. The same plugins, by the same people.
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

/// What plugins had waiting to be sent ends when the user turns them off or
/// removes them, also in an account that is not open then. Each time has a
/// number higher than all before. A send carries the one its plugin had as it
/// was made, and is over once that is higher.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct Ended {
    /// Of every plugin: the list was given up.
    #[serde(skip_serializing_if = "is_zero")]
    all: i64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    plugins: BTreeMap<String, i64>,
}

fn is_zero(number: &i64) -> bool {
    *number == 0
}

impl Ended {
    /// The number of a plugin, 0 when none of its sends was ended.
    pub fn of(&self, plugin: &str) -> i64 {
        let own = self.plugins.get(plugin).copied();
        own.unwrap_or_default().max(self.all)
    }

    pub fn end(&mut self, plugin: &str, now: i64) {
        let next = self.next(now);
        self.plugins.insert(plugin.to_owned(), next);
    }

    pub fn end_all(&mut self, now: i64) {
        self.all = self.next(now);
    }

    /// By the clock, so that it is higher too when the list was lost and the
    /// numbers with it.
    fn next(&self, now: i64) -> i64 {
        let last = self.plugins.values().copied().max();
        now.max(last.unwrap_or_default().max(self.all) + 1)
    }
}

/// The plugins by id, and what is left of removed ones.
#[derive(Clone, Debug, Default)]
pub struct Registry {
    plugins: BTreeMap<String, Entry>,
    /// None of an id in `plugins`.
    pub kept: BTreeMap<String, Kept>,
    pub ended: Ended,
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
    ended: &'a Ended,
}

#[derive(Deserialize)]
struct Read {
    plugins: Vec<Entry>,
    #[serde(default)]
    kept: Vec<Kept>,
    #[serde(default)]
    ended: Ended,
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
    let Read {
        plugins,
        kept,
        ended,
    } = serde_json::from_slice(&bytes).map_err(damaged)?;
    let mut registry = Registry {
        ended,
        ..Registry::default()
    };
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
        ended: &registry.ended,
    };
    disk.write(path, &serde_json::to_vec_pretty(&written)?)
}
