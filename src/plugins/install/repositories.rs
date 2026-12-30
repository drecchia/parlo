//! Which repositories of plugins there are: the official one, always, and those
//! the user added. What has to outlive a run of each, and the last list it
//! gave, to show without a network.
//!
//! In `state/plugins/`:
//!
//! ```text
//! repositories.json             the repositories, and what Parlo knows of each
//! repositories/<sha256>.json    the last list of each, as it was fetched
//! ```
//!
//! A list that is read back is checked like one that was just fetched, and has
//! to be the very one that was taken last: whoever changes the file gets no
//! list on the screen.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::disk::{Disk, patiently};
use crate::plugins::manifest;
use crate::plugins::source::list::{Fresh, Kept, List, Standing, Wanted};
use crate::plugins::source::{OFFICIAL_NAME, Place, Repositories, Trouble};

const FORMAT: u32 = 1;
/// How long a repository cannot be read before the user should know, in
/// seconds.
const PATIENCE: i64 = 7 * 24 * 60 * 60;
/// The largest list, with what JSON adds when it stands in a file.
const MAX_KEPT: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Repository {
    pub place: Place,
    /// What it calls itself.
    pub name: String,
    /// The key that signed its list, once one did: from then on every other
    /// has to be.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The number of the last list taken: none with a smaller one is.
    #[serde(default)]
    pub serial: u64,
    /// Of the last list taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// When that one was last seen there, in seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<i64>,
    /// Since when it cannot be read, in seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing_since: Option<i64>,
}

impl Repository {
    fn new(place: Place, name: &str) -> Self {
        Self {
            place,
            name: name.to_owned(),
            key: None,
            serial: 0,
            sha256: None,
            seen: None,
            failing_since: None,
        }
    }

    pub fn wanted(&self, etag: Option<String>) -> Wanted {
        Wanted {
            place: self.place.clone(),
            key: self.key.clone(),
            serial: self.serial,
            etag,
        }
    }

    /// Whether it could not be read for so long that the user should know.
    pub fn is_lost(&self, now: i64) -> bool {
        self.failing_since
            .is_some_and(|since| now - since >= PATIENCE)
    }
}

/// The repositories, the official one first.
#[derive(Debug)]
pub struct Shelves {
    folder: PathBuf,
    disk: Disk,
    all: Vec<Repository>,
    /// The file is there and could not be read, so it is not written over in
    /// this run.
    unread: bool,
}

#[derive(Serialize)]
struct Written<'a> {
    format: u32,
    repositories: &'a [Repository],
}

#[derive(Deserialize)]
struct Read {
    format: u32,
    repositories: Vec<Repository>,
}

impl Shelves {
    /// Those in the plugins' folder, and whether all of them could be read.
    pub fn open(folder: &Path) -> (Self, bool) {
        let mut shelves = Self {
            folder: folder.to_owned(),
            disk: Disk::default(),
            all: vec![Repository::new(Place::official(), OFFICIAL_NAME)],
            unread: false,
        };
        let path = shelves.file();
        let read = match patiently(|| std::fs::read(&path)) {
            Ok(bytes) => serde_json::from_slice::<Read>(&bytes)
                .ok()
                .filter(|read| read.format == FORMAT),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return (shelves, true),
            Err(error) => {
                log::warn!("the list of plugin repositories cannot be read: {error}");
                shelves.unread = true;
                return (shelves, false);
            }
        };
        let Some(read) = read else {
            log::warn!("the list of plugin repositories is damaged, or of a newer Parlo");
            let aside = path.with_extension("old.json");
            if let Err(error) = shelves.disk.rename(&path, &aside) {
                log::warn!("it could not be put aside: {error}");
            }
            return (shelves, false);
        };
        for repository in read.repositories {
            if repository.place.is_official() {
                shelves.all[0] = Repository {
                    place: Place::official(),
                    name: OFFICIAL_NAME.to_owned(),
                    ..repository
                };
            } else if shelves.get(&repository.place).is_none() {
                shelves.all.push(repository);
            }
        }
        (shelves, true)
    }

    pub fn all(&self) -> &[Repository] {
        &self.all
    }

    pub fn get(&self, place: &Place) -> Option<&Repository> {
        self.all.iter().find(|known| known.place == *place)
    }

    fn file(&self) -> PathBuf {
        self.folder.join("repositories.json")
    }

    fn kept_at(&self, place: &Place) -> PathBuf {
        let name = manifest::sha256(place.key().as_bytes());
        self.folder
            .join("repositories")
            .join(format!("{name}.json"))
    }

    fn save(&self) {
        if self.unread {
            return;
        }
        let written = Written {
            format: FORMAT,
            repositories: &self.all,
        };
        let saved = serde_json::to_vec_pretty(&written)
            .map_err(std::io::Error::from)
            .and_then(|bytes| self.disk.write(&self.file(), &bytes));
        if let Err(error) = saved {
            log::warn!("cannot save the list of plugin repositories: {error}");
        }
    }

    /// Takes in a list that was fetched, of a repository there is or a new one.
    /// Another may have come since it was asked for, so what counts is looked
    /// at again.
    pub fn take(&mut self, place: &Place, fresh: &Fresh, now: i64) -> Result<(), Trouble> {
        let list = &fresh.list;
        let old = self.get(place);
        let key = match &list.standing {
            Standing::Signed(key) => Some(key.clone()),
            Standing::Official | Standing::Nobody => None,
        };
        if let Some(old) = old {
            if list.serial < old.serial {
                return Err(Trouble::Older);
            }
            if old.key.is_some() && old.key != key {
                return Err(Trouble::AnotherSigner);
            }
        }
        let name = if place.is_official() {
            OFFICIAL_NAME
        } else {
            &list.name
        };
        let repository = Repository {
            key,
            serial: list.serial,
            sha256: Some(manifest::sha256(fresh.kept.index.as_bytes())),
            seen: Some(now),
            ..Repository::new(place.clone(), name)
        };
        match self.all.iter_mut().find(|known| known.place == *place) {
            Some(known) => *known = repository,
            None => self.all.push(repository),
        }
        // First what an older list is known by, then the list.
        self.save();
        let kept = serde_json::to_vec(&fresh.kept).map_err(std::io::Error::from);
        if let Err(error) = kept.and_then(|kept| self.disk.write(&self.kept_at(place), &kept)) {
            log::warn!("cannot keep the list of a plugin repository: {error}");
        }
        Ok(())
    }

    /// Notes that a repository still has the same list, or that it cannot be
    /// read.
    pub fn note(&mut self, place: &Place, answered: bool, now: i64) {
        let Some(known) = self.all.iter_mut().find(|known| known.place == *place) else {
            return;
        };
        if answered {
            known.seen = Some(now);
            known.failing_since = None;
        } else if known.failing_since.is_none() {
            known.failing_since = Some(now);
        } else {
            return;
        }
        self.save();
    }

    /// The last list of a repository, checked as when it came.
    pub fn kept(&self, place: &Place, keys: &Repositories) -> Option<(List, Option<String>)> {
        let known = self.get(place)?;
        let mut bytes = Vec::new();
        patiently(|| std::fs::File::open(self.kept_at(place)))
            .ok()?
            .take(MAX_KEPT)
            .read_to_end(&mut bytes)
            .ok()?;
        let kept: Kept = serde_json::from_slice(&bytes).ok()?;
        if known.sha256.as_ref() != Some(&manifest::sha256(kept.index.as_bytes())) {
            log::warn!("the kept list of a plugin repository was changed, and is not used");
            return None;
        }
        let signature = kept.signature.as_ref().map(String::as_bytes);
        let whose = keys.whose(place, known.key.as_deref());
        let list = List::read(kept.index.as_bytes(), signature, whose).ok()?;
        Some((list, kept.etag))
    }

    /// Forgets a repository, but never the official one.
    pub fn remove(&mut self, place: &Place) {
        if place.is_official() {
            return;
        }
        self.all.retain(|known| known.place != *place);
        self.save();
        let kept = self.kept_at(place);
        if let Err(error) = patiently(|| self.disk.remove_file(&kept))
            && error.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!("cannot remove the list of a plugin repository: {error}");
        }
    }
}

#[cfg(test)]
mod tests;
