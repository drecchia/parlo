//! Which plugins are installed: adding, updating and removing them, and
//! deciding at each start which may be on.
//!
//! In `state/plugins/`:
//!
//! ```text
//! installed.json                       the list, see `registry`
//! repositories.json, repositories/     where more are, see `repositories`
//! packages/<id>/<sha256>.parlo-plugin  each package, as it was read
//! development/<name>/                  the development folder
//! running                              who was running, see `guard`
//! ```
//!
//! The list decides. A package is written before the list names it, and removed
//! after the list stopped naming it, so at any moment the list names files that
//! are whole; what a crash leaves over is removed at the next start.
//!
//! Everything here reads or writes files and waits for the disk: never call it
//! on the interface thread. The exceptions are [`Guard`] and its marks.

pub mod bundled;
pub(in crate::plugins) mod disk;
pub mod guard;
pub mod registry;
pub mod repositories;
mod switches;
#[cfg(test)]
pub(crate) mod tests;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use semver::Version;

use super::authorize::{Grant, Scope};
use super::consent::{Consent, widens};
use super::doors::run::is_for;
use super::host::files::OpenDatabases;
use super::manifest::doors::Listener;
use super::manifest::{self, Hears, Manifest, Package, Problem, Source};
use super::source::Place;
use super::source::list::{Icon, Standing};
use super::text::{Labels, Titles};
use super::types::{ReadyReason, draft};
use bundled::{Bundle, Offer, Shelf, Unusable};
use disk::Disk;
use guard::{Guard, Left, Mark};
use registry::{
    Before, Ended, Entry, Follow, Kept, Origin, OwnSwitch, Registry, Removing, Trouble,
};
pub use switches::starts_at_once;

/// A package that was read and not installed yet. The user is shown `consent`
/// and the warning its `origin` asks for; [`Store::commit`] then installs these
/// very bytes, whatever happened to the file since.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub package: Package,
    pub consent: Consent,
    pub origin: Origin,
    /// The key its author signed it with, checked where it was fetched.
    pub key: Option<String>,
    /// It came from the list of a repository.
    pub listed: bool,
    archive: Cow<'static, [u8]>,
    sha256: String,
}

impl Candidate {
    /// Whether it is the same package from the same place.
    pub fn is_same(&self, other: &Self) -> bool {
        self.sha256 == other.sha256 && self.origin == other.origin && self.key == other.key
    }
}

/// How long after an update Parlo goes back by itself when it went down while
/// the new version was running, in seconds.
const ON_TRIAL: i64 = 24 * 60 * 60;

/// What a package says of itself on the page.
#[derive(Clone, Debug, Default)]
pub struct Look {
    pub titles: Titles,
    pub icon: Option<Icon>,
    /// What its settings are called.
    pub settings: Labels,
}

impl Look {
    fn of(package: &Package) -> Self {
        Self {
            titles: Titles::of(package),
            icon: Icon::of_package(package),
            settings: Labels::of(package),
        }
    }
}

/// What installing a candidate would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// The version it replaces, which runs until then.
    pub from: Option<Version>,
    /// Why the user has to consent first; none when they already did.
    pub asks: Option<Asks>,
    /// With [`Asks::OtherOrigin`], and whenever it goes by another name: what
    /// it takes over, for the user to see.
    pub inherits: Option<Inherits>,
}

/// What a package takes over from the one it replaces, along with every record
/// and setting that one kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inherits {
    /// The name of the plugin it replaces.
    pub name: String,
    pub scope: Scope,
    pub locked_chats: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asks {
    /// It is new.
    First,
    /// It wants more than the user gave.
    Wider,
    /// It came from a repository and calls itself something else now. Parlo
    /// writes that name beside everything the plugin draws.
    Renamed,
    /// The one installed came from elsewhere, or both are files the user picked
    /// and they differ, so this may be another author's.
    OtherOrigin,
}

/// The user's answer to the consent they were shown.
#[derive(Clone, Debug)]
pub struct Accepted {
    pub scope: Scope,
    pub locked_chats: bool,
    /// Cancels what waits to be sent in the feature it takes the place of.
    pub drop_waiting: bool,
}

/// Whether a plugin is on.
#[derive(Debug)]
pub enum Status {
    On(Box<Loaded>),
    Off(Why),
}

/// All that is needed to run a plugin.
#[derive(Debug)]
pub struct Loaded {
    pub package: Package,
    /// The consent is what the manifest means to this Parlo, never more than
    /// the user gave.
    pub grant: Grant,
    /// The `ready` it is owed.
    pub ready: Option<ReadyReason>,
    pub mark: Mark,
}

/// Why a plugin is off.
#[derive(Clone, Debug, PartialEq)]
pub enum Why {
    /// The feature it replaces is compiled into this Parlo.
    BuiltIn,
    Disabled,
    /// It was on, with a switch of its own off that is gone since.
    OwnSwitch,
    /// Parlo went down while it was running.
    Crashed,
    /// It means more to this Parlo than what the user gave. Ask with
    /// [`Store::stored`] and [`Store::commit`].
    Consent(Box<Consent>),
    /// It was built for an API this Parlo no longer serves.
    Outdated,
    /// Its package cannot be used, for this reason.
    Broken(String),
    SafeMode,
    Removing,
}

/// Why no plugin is on in this run. The next start tries again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafeMode {
    Asked,
    /// Parlo went down early twice in a row, and no plugin could be named.
    Crashes,
    /// What the last run left halfway cannot be noted: a plugin that took
    /// Parlo down would do it again.
    Unwritable,
}

/// What there is at the start.
#[derive(Debug)]
pub struct Start {
    pub plugins: Vec<(String, Status)>,
    /// Removals a crash or a locked archive interrupted.
    pub removals: Vec<Removal>,
    pub safe_mode: Option<SafeMode>,
    pub trouble: Option<Trouble>,
}

/// A plugin being removed. The caller takes the `steps` in order, then calls
/// [`Store::finish_removal`]. Each step can be taken again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removal {
    pub id: String,
    pub data: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// End its instance and take its trees off the screen.
    Stop,
    /// `data::forget_plugin` in the app's database and in the archive of every
    /// account, on its worker. While one of them cannot be opened the removal
    /// is not finished: it waits for the next start.
    ForgetData,
    /// Delete its log.
    DeleteLog,
    /// Delete what was compiled of it.
    DeleteCompiled,
}

impl Removal {
    pub fn steps(&self) -> &'static [Step] {
        if self.data {
            &[
                Step::Stop,
                Step::ForgetData,
                Step::DeleteLog,
                Step::DeleteCompiled,
            ]
        } else {
            &[Step::Stop, Step::DeleteCompiled]
        }
    }
}

/// Why nothing was changed.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    Package(Problem),
    /// The feature it replaces is compiled into this Parlo.
    BuiltIn,
    Downgrade {
        from: Version,
        to: Version,
    },
    NeedsConsent(Asks),
    /// It is not signed by who signed the one from the same repository that is
    /// installed, or whose data is still here.
    OtherAuthor,
    /// Another plugin answers that command of Parlo's command line.
    CommandTaken {
        command: String,
        by: String,
    },
    /// It is still being removed.
    Removing,
    NotInstalled,
    /// Whether it was in use could not be read, so nothing was changed.
    Settings,
    Trouble(Trouble),
}

impl From<Problem> for Refusal {
    fn from(problem: Problem) -> Self {
        Self::Package(problem)
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Package(problem) => problem.fmt(f),
            Self::BuiltIn => f.write_str("this Parlo does the same without the plugin"),
            Self::Downgrade { from, to } => write!(
                f,
                "version {to} is older than the installed {from}: remove the plugin first to go back"
            ),
            Self::NeedsConsent(_) => f.write_str("the user has to agree to it first"),
            Self::OtherAuthor => f.write_str(
                "it is not signed by the author of the one you have, or had, from the same repository: if you trust it, first remove that one and delete its data",
            ),
            Self::CommandTaken { command, by } => write!(
                f,
                "it wants to answer `parlo {command}`, which {by} does: remove that one first"
            ),
            Self::Removing => f.write_str(
                "the plugin is still being removed: try again when every account is open",
            ),
            Self::NotInstalled => f.write_str("the plugin is not installed"),
            Self::Settings => f.write_str(NO_SETTINGS),
            Self::Trouble(trouble) => trouble.fmt(f),
        }
    }
}

impl std::error::Error for Refusal {}

const NO_SETTINGS: &str = "the plugins' settings could not be read";

pub struct Store {
    databases: Arc<dyn OpenDatabases>,
    /// Of a plugin that is new here: the version a story takes it for.
    assumed: Option<Version>,
    /// See [`Self::take_left`].
    left: Vec<SocketAddr>,
    folder: PathBuf,
    disk: Disk,
    registry: Result<Registry, Trouble>,
    guard: Arc<Guard>,
    safe_mode: Option<SafeMode>,
    built_in: fn(&str) -> bool,
    shelf: Shelf,
    /// In seconds since 1970.
    now: fn() -> i64,
}

fn unix_now() -> i64 {
    jiff::Timestamp::now().as_second()
}

impl Store {
    /// Opens `state/plugins`, finishes what the last run left halfway, updates
    /// what came with an earlier Parlo to what is in `bundle`, and says which
    /// plugins are on. Once per run, with the single-instance lock held.
    /// `safe_mode`: the user asked for a start without plugins.
    pub fn open(
        folder: PathBuf,
        databases: Arc<dyn OpenDatabases>,
        safe_mode: bool,
        bundle: &Bundle,
    ) -> (Self, Start) {
        Self::open_at(folder, databases, safe_mode, bundle, unix_now)
    }

    fn open_at(
        folder: PathBuf,
        databases: Arc<dyn OpenDatabases>,
        safe_mode: bool,
        bundle: &Bundle,
        now: fn() -> i64,
    ) -> (Self, Start) {
        let running = folder.join("running");
        let left = Left::read(&running);
        let mut store = Self {
            registry: read(&folder),
            guard: Arc::new(Guard::new(running.clone(), &left)),
            safe_mode: if safe_mode {
                Some(SafeMode::Asked)
            } else {
                left.crash_loop().then_some(SafeMode::Crashes)
            },
            disk: Disk::default(),
            built_in: bundle.built_in,
            shelf: Shelf::read(bundle),
            now,
            folder,
            databases,
            assumed: None,
            left: Vec::new(),
        };
        match store.recover(&running, &left) {
            Ok(()) => {
                store.remember_why();
                store.update();
                store.turn_off_unused();
                store.sweep();
            }
            // The list itself is known: what is on it counts, and waits.
            Err(trouble) if store.registry.is_ok() => {
                log::warn!("{trouble}");
                store.safe_mode = Some(SafeMode::Unwritable);
            }
            Err(_) => {}
        }
        let start = store.start();
        (store, start)
    }

    fn recover(&mut self, running: &Path, left: &Left) -> Result<(), Trouble> {
        let registry = self.registry.as_ref().map_err(Clone::clone)?;
        if left
            .running
            .iter()
            .any(|id| registry.get(id).is_some_and(|entry| !entry.crashed))
        {
            let now = (self.now)();
            self.change(|registry| {
                for id in &left.running {
                    let Some(entry) = registry.get_mut(id) else {
                        continue;
                    };
                    let left = entry.is_on_trial(now).then(|| entry.go_back()).flatten();
                    match (left, &mut entry.follow) {
                        (Some(left), Some(follow)) => {
                            let newest = follow.avoided.take().filter(|known| *known > left);
                            follow.avoided = Some(newest.unwrap_or(left));
                        }
                        (Some(_), None) => {}
                        (None, _) => entry.crashed = true,
                    }
                }
            })?;
        }
        // Only now that the list says it.
        match disk::patiently(|| self.disk.remove_file(running)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(Trouble::Unwritable(error.to_string()))
            }
            Ok(()) | Err(_) => Ok(()),
        }
    }

    /// Replaces the plugins that came with an earlier Parlo by what this one
    /// carries, where that asks the user nothing. Whatever goes wrong, the one
    /// they have stays, and the next start tries again.
    fn update(&mut self) {
        let carried: Vec<String> = self.shelf.plugins.keys().cloned().collect();
        for id in carried {
            let Some(candidate) = self.bundled(&id) else {
                continue;
            };
            let replaces = self.entry(&id).is_ok_and(|entry| {
                entry.origin == Origin::Official
                    && entry.sha256 != candidate.sha256
                    && is_ahead(&candidate, entry)
            });
            if replaces
                && self
                    .change_of(&candidate)
                    .is_ok_and(|change| change.asks.is_none())
                && let Err(why) = self.put(candidate, None)
            {
                log::warn!("could not update a plugin that comes with Parlo: {why}");
            }
        }
    }

    /// Why an update turned a plugin off is kept beside its settings as well,
    /// which an older Parlo leaves alone.
    fn keep_why(&self, id: &str, why: Option<OwnSwitch>) -> Result<(), Refusal> {
        switches::keep_why(&*self.databases, id, why).map_err(|_| Refusal::Settings)
    }

    /// An older Parlo leaves it out of the list.
    fn remember_why(&mut self) {
        let Ok(kept) = switches::kept_why(&*self.databases) else {
            return;
        };
        for (id, why) in kept {
            let Ok(entry) = self.entry(&id) else { continue };
            let done = match (entry.enabled, entry.own_switch_off) {
                (false, Some(_)) => Ok(()),
                (false, None) => self.edit(&id, |entry| entry.own_switch_off = Some(why)),
                // It was turned on there.
                (true, _) => self.keep_why(&id, None),
            };
            if let Err(error) = done {
                log::warn!("could not note why a plugin is off: {error}");
            }
        }
    }

    /// A Parlo of before had a switch beside each listener, and one that was off
    /// stays closed. A plugin that does nothing but answer there was not in use,
    /// and is turned off.
    fn turn_off_unused(&mut self) {
        let on: Vec<Entry> = self
            .entries()
            .filter(|entry| entry.enabled && has_listener(&entry.grant.consent))
            .cloned()
            .collect();
        for entry in on {
            // One that cannot be read does not run either.
            let Ok((_, package)) = self.open_package(&entry) else {
                continue;
            };
            let manifest = &package.manifest;
            if !switches::only_listens(manifest)
                || !matches!(switches::are_closed(&*self.databases, manifest), Ok(true))
            {
                continue;
            }
            let why = Some(OwnSwitch::OfListener);
            let off = self.keep_why(&entry.id, why).and_then(|()| {
                self.edit(&entry.id, |entry| {
                    entry.enabled = false;
                    entry.own_switch_off = why;
                })
            });
            if let Err(why) = off {
                log::warn!("could not turn off a plugin that is not in use: {why}");
            }
        }
    }

    /// The user turns a plugin of this manifest on, or agrees to it.
    /// `opens` are the addresses that open with it.
    fn turns_on(
        &mut self,
        manifest: &Manifest,
        opens: &[Listener],
        origin: &Origin,
    ) -> Result<(), Refusal> {
        if manifest.calls_audio == Some(Hears::WhileOn) {
            switches::forget_allowed(&*self.databases, &manifest.id)
                .map_err(|_| Refusal::Settings)?;
        }
        for listener in opens {
            self.opens(&manifest.id, listener, origin)?;
        }
        Ok(())
    }

    fn opens(&mut self, plugin: &str, listener: &Listener, origin: &Origin) -> Result<(), Refusal> {
        let takes_over = *origin == Origin::Official;
        let left = switches::open(&*self.databases, plugin, listener, takes_over);
        self.left.extend(left.map_err(|_| Refusal::Settings)?);
        Ok(())
    }

    /// The user opens one address of a plugin that is on.
    pub fn open_listener(&mut self, id: &str, listener: &str) -> Result<(), Refusal> {
        let entry = self.entry(id)?;
        let origin = entry.origin.clone();
        let (_, package) = self.open_package(entry)?;
        let mut listeners = package.manifest.listeners.iter();
        let listener = listeners.find(|known| known.id == listener);
        self.opens(id, listener.ok_or(Refusal::NotInstalled)?, &origin)
    }

    /// The addresses for other computers that were closed, and opened for this
    /// one only, since it was asked last.
    pub fn take_left(&mut self) -> Vec<SocketAddr> {
        std::mem::take(&mut self.left)
    }

    /// For a story: what is installed next takes the place of this version.
    pub fn assume(&mut self, version: Version) {
        self.assumed = Some(version);
    }

    /// A plugin this Parlo carries, to ask for the user's consent.
    pub fn bundled(&self, id: &str) -> Option<Candidate> {
        self.shelf.plugins.get(id).cloned()
    }

    /// The plugins this Parlo carries that are not installed, while one can be.
    pub fn offers(&self) -> Vec<Offer> {
        let Ok(registry) = &self.registry else {
            return Vec::new();
        };
        self.shelf
            .plugins
            .iter()
            .filter(|(id, _)| !registry.contains_key(*id))
            .map(|(id, candidate)| Offer {
                id: id.clone(),
                version: candidate.package.manifest.version.clone(),
                titles: Titles::of(&candidate.package),
                icon: Icon::of_package(&candidate.package),
            })
            .collect()
    }

    /// The version this Parlo carries of an installed plugin, when it takes
    /// the user's consent to have it, and why.
    pub fn waiting(&self, id: &str) -> Option<(Version, Asks)> {
        let candidate = self.shelf.plugins.get(id)?;
        if !is_ahead(candidate, self.entry(id).ok()?) {
            return None;
        }
        let asks = self.change_of(candidate).ok()?.asks?;
        Some((candidate.package.manifest.version.clone(), asks))
    }

    /// What the page shows of an installed plugin. Its package is read for that.
    pub fn look(&self, entry: &Entry) -> Look {
        match self.open_package(entry) {
            Ok((_, package)) => Look::of(&package),
            Err(_) => Look {
                titles: Titles::new(&entry.grant.consent.name, ""),
                ..Look::default()
            },
        }
    }

    /// The packages this Parlo carries and cannot use.
    pub fn unusable(&self) -> &[Unusable] {
        &self.shelf.unusable
    }

    fn start(&self) -> Start {
        let (plugins, removals) =
            match &self.registry {
                Err(_) => (Vec::new(), Vec::new()),
                Ok(registry) => {
                    (
                        registry
                            .values()
                            .filter(|entry| entry.removing.is_none())
                            .map(|entry| (entry.id.clone(), self.status(entry)))
                            .collect(),
                        registry
                            .values()
                            .filter_map(removal)
                            .chain(registry.kept.values().filter(|kept| kept.removing).map(
                                |kept| Removal {
                                    id: kept.id.clone(),
                                    data: true,
                                },
                            ))
                            .collect(),
                    )
                }
            };
        Start {
            plugins,
            removals,
            safe_mode: self.safe_mode,
            trouble: self.registry.as_ref().err().cloned(),
        }
    }

    pub fn guard(&self) -> &Arc<Guard> {
        &self.guard
    }

    /// Why no plugin is on in this run, if none is.
    pub fn safe_mode(&self) -> Option<SafeMode> {
        self.safe_mode
    }

    /// Why the list cannot be used, if it cannot.
    pub fn trouble(&self) -> Option<&Trouble> {
        self.registry.as_ref().err()
    }

    /// Every plugin in the list, in the order of their ids.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.registry.iter().flat_map(|registry| registry.values())
    }

    /// The removed plugins whose data is still here, by id.
    pub fn kept(&self) -> impl Iterator<Item = &Kept> {
        let kept = self
            .registry
            .iter()
            .flat_map(|registry| registry.kept.values());
        kept.filter(|kept| !kept.removing)
    }

    /// Where a developer puts, or links, the folder of a plugin.
    pub fn development_folder(&self) -> PathBuf {
        development(&self.folder)
    }

    /// The plugins in the development folder, installed or not.
    pub fn in_development(&self) -> Vec<PathBuf> {
        in_development(&self.folder)
    }

    /// Reads a folder or a `.parlo-plugin` file the user picked. Whether it
    /// counts as in development is decided by where it is, not by the caller.
    pub fn read(&self, path: &Path) -> Result<Candidate, Refusal> {
        let cannot_read = |error: std::io::Error| {
            Refusal::Package(Problem::of_package(format!(
                "cannot read the package: {error}"
            )))
        };
        if std::fs::metadata(path).map_err(cannot_read)?.is_dir() {
            let origin = match self.name_in_development(path) {
                Some(name) => Origin::Development(name),
                None => Origin::Local,
            };
            let (archive, ignored) = manifest::pack(path)?;
            let mut candidate = Candidate::new(archive.into(), origin)?;
            candidate.package.ignored = ignored;
            return Ok(candidate);
        }
        let archive = read_archive(path).map_err(cannot_read)?;
        Candidate::new(archive.into(), Origin::Local)
    }

    fn name_in_development(&self, path: &Path) -> Option<String> {
        // Of the parent only: the folder in it may be a link to where the
        // developer builds.
        let parent = path.parent()?.canonicalize().ok()?;
        if parent != self.development_folder().canonicalize().ok()? {
            return None;
        }
        Some(path.file_name()?.to_str()?.to_owned())
    }

    /// The installed package again, to ask for a consent it lacks.
    pub fn stored(&self, id: &str) -> Result<Candidate, Refusal> {
        let entry = self.entry(id)?;
        let (archive, package) = self.open_package(entry)?;
        Ok(Candidate {
            consent: Consent::of(&package.manifest),
            package,
            origin: entry.origin.clone(),
            key: entry.follow.as_ref().and_then(|follow| follow.key.clone()),
            listed: entry.is_listed(),
            archive,
            sha256: entry.sha256.clone(),
        })
    }

    /// What installing it would do, or why it cannot be.
    /// Whether no other plugin answers what this one wants to. One that comes
    /// with Parlo goes first in any case.
    fn is_command_free(&self, candidate: &Candidate) -> Result<(), Refusal> {
        let id = &candidate.package.manifest.id;
        if manifest::is_parlos(id) {
            return Ok(());
        }
        let registry = self.registry()?;
        let installed = registry
            .iter()
            .map(|(id, entry)| (id, &entry.grant.consent));
        let bundled = self.shelf.plugins.iter();
        let bundled = bundled.map(|(id, candidate)| (id, &candidate.consent));
        for (_, other) in installed.chain(bundled).filter(|(other, _)| *other != id) {
            if let Some(command) = candidate.consent.typed.intersection(&other.typed).next() {
                return Err(Refusal::CommandTaken {
                    command: command.clone(),
                    by: other.name.clone(),
                });
            }
        }
        Ok(())
    }

    pub fn change_of(&self, candidate: &Candidate) -> Result<Change, Refusal> {
        let manifest = &candidate.package.manifest;
        if self.is_built_in(&manifest.id, &candidate.origin) {
            return Err(Refusal::BuiltIn);
        }
        let registry = self.registry()?;
        let old = registry.get(&manifest.id);
        let kept = registry.kept.get(&manifest.id);
        if kept.is_some_and(|kept| kept.removing) {
            return Err(Refusal::Removing);
        }
        // Whatever the user answers: who signs once is who signs from then on,
        // also from another branch and for as long as there is data of theirs.
        let author = match (old, kept) {
            (Some(old), _) => old
                .follow
                .as_ref()
                .and_then(|follow| follow.key.as_ref())
                .map(|key| (&old.origin, key)),
            (None, Some(kept)) => kept.key.as_ref().map(|key| (&kept.origin, key)),
            (None, None) => None,
        };
        if let Some((origin, key)) = author
            && origin.is_same_repository(&candidate.origin)
            && candidate.key.as_ref() != Some(key)
        {
            return Err(Refusal::OtherAuthor);
        }
        self.is_command_free(candidate)?;
        let Some(old) = old else {
            return Ok(Change {
                from: None,
                asks: Some(Asks::First),
                inherits: None,
            });
        };
        if old.removing.is_some() {
            return Err(Refusal::Removing);
        }
        // Whoever develops a plugin goes back and forth, and to its release.
        let developing = [&old.origin, &candidate.origin]
            .iter()
            .any(|origin| origin.source() == Source::Development);
        if !developing && manifest.version.cmp_precedence(&old.version).is_lt() {
            return Err(Refusal::Downgrade {
                from: old.version.clone(),
                to: manifest.version.clone(),
            });
        }
        // Nothing tells who made a file the user picked.
        let stranger = candidate.origin == Origin::Local && old.sha256 != candidate.sha256;
        let renamed = || {
            (candidate.listed || matches!(old.origin, Origin::GitHub(_)))
                && old.sha256 != candidate.sha256
                && !self
                    .look(old)
                    .titles
                    .is_called_the_same(&Titles::of(&candidate.package))
        };
        let (asks, renamed) = if old.origin != candidate.origin || stranger {
            (Some(Asks::OtherOrigin), false)
        } else if widens(&self.agreed(old, &manifest.version), &candidate.consent) {
            (Some(Asks::Wider), renamed())
        } else if renamed() {
            (Some(Asks::Renamed), true)
        } else {
            (None, false)
        };
        Ok(Change {
            from: Some(old.version.clone()),
            asks,
            inherits: (renamed || asks == Some(Asks::OtherOrigin)).then(|| Inherits {
                name: old.grant.consent.name.clone(),
                scope: old.grant.scope.clone(),
                locked_chats: old.grant.locked_chats,
            }),
        })
    }

    /// What the user agreed to before, for the consent of this candidate.
    pub fn agreed_before(&self, candidate: &Candidate) -> Option<Consent> {
        let manifest = &candidate.package.manifest;
        let old = self.entry(&manifest.id).ok()?;
        Some(self.agreed(old, &manifest.version))
    }

    /// What the user agreed to, for an update to this version.
    fn agreed(&self, old: &Entry, to: &Version) -> Consent {
        let consent = &old.grant.consent;
        let mut agreed =
            switches::agreed(consent, &old.version, to).unwrap_or_else(|| consent.clone());
        // Where its listeners are was not kept before.
        if has_listener(&agreed)
            && agreed.listeners.is_empty()
            && let Ok((_, package)) = self.open_package(old)
        {
            agreed.listeners = Consent::of(&package.manifest).listeners;
        }
        agreed
    }

    /// Installs or updates. `accepted` is the user's answer to this candidate's
    /// consent; without it only a change that asks nothing goes through. The
    /// old version may run until this returns, and is then replaced by the
    /// answer; after a refusal it stays.
    pub fn commit(
        &mut self,
        candidate: Candidate,
        accepted: Option<Accepted>,
    ) -> Result<Status, Refusal> {
        let id = candidate.package.manifest.id.clone();
        self.put(candidate, accepted)?;
        self.sweep();
        Ok(self.status(self.entry(&id)?))
    }

    fn put(&mut self, candidate: Candidate, accepted: Option<Accepted>) -> Result<(), Refusal> {
        let change = self.change_of(&candidate)?;
        let from_story = self.assumed.take();
        let agrees = accepted.is_some();
        let id = candidate.package.manifest.id.clone();
        let old = self.registry()?.get(&id);
        // Only the user turns a plugin on again that took Parlo down.
        let crashed = accepted.is_none() && old.is_some_and(|old| old.crashed);
        // An account may open only later, and what was said of it holds.
        let drop_waiting = accepted
            .as_ref()
            .is_some_and(|accepted| accepted.drop_waiting)
            || old.is_some_and(|old| old.drop_waiting);
        let grant = match (accepted, old, change.asks) {
            (Some(accepted), ..) => Grant {
                consent: candidate.consent,
                scope: accepted.scope,
                locked_chats: accepted.locked_chats,
            },
            (None, Some(old), None) => Grant {
                consent: candidate.consent,
                ..old.grant.clone()
            },
            (None, _, asks) => return Err(Refusal::NeedsConsent(asks.unwrap_or(Asks::First))),
        };
        let never_ready = old.is_none_or(|old| old.ready == Some(ReadyReason::Enabled));
        let same_place = old.filter(|old| old.origin == candidate.origin);
        let fetched = candidate.listed || matches!(candidate.origin, Origin::GitHub(_));
        let followed = same_place.filter(|_| fetched);
        let before = followed.and_then(|old| {
            if old.sha256 == candidate.sha256 {
                return old.before.clone();
            }
            // There is no going back to what this Parlo cannot run.
            if self.open_package(old).is_err_and(|why| why.outdated) {
                return None;
            }
            Some(Before {
                version: old.version.clone(),
                sha256: old.sha256.clone(),
                consent: old.grant.consent.clone(),
                until: (self.now)(),
                listed: old.is_listed(),
            })
        });
        // One in between may hold what did not work, too. That counts as well
        // for what comes inside a later Parlo.
        let avoided = same_place
            .and_then(|old| old.follow.as_ref())
            .and_then(|follow| follow.avoided.clone());
        // Allowed once more, it is still what the user went back to.
        let left = same_place
            .filter(|old| old.sha256 == candidate.sha256)
            .and_then(|old| old.follow.as_ref())
            .and_then(|follow| follow.left.clone());
        let has_story = fetched || avoided.is_some() || left.is_some();
        let follow = has_story.then_some(Follow {
            key: candidate.key,
            avoided,
            left,
            listed: candidate.listed,
        });
        let manifest = candidate.package.manifest;
        let version = manifest.version.clone();
        let from = old.map(|old| &old.version).or(from_story.as_ref());
        let why_before = old.and_then(|old| old.own_switch_off);
        let mut own_switch_off = why_before;
        let mut enabled = old.is_none_or(|old| old.enabled);
        // The consent named these. What the user left closed beside them is no
        // part of their yes.
        let known = old.map(|old| self.agreed(old, &version).listeners);
        let is_new = |listener: &&Listener| {
            let known = known.as_ref();
            known.is_none_or(|known| known.get(&listener.id) != Some(&listener.port))
        };
        let opens: Vec<Listener> = manifest.listeners.iter().filter(is_new).cloned().collect();
        // A yes turns it on, but not what the user turned off, nor one that
        // would answer nowhere.
        let may_turn = match own_switch_off {
            Some(OwnSwitch::OfVersion) => true,
            Some(OwnSwitch::OfListener) => !opens.is_empty(),
            None => enabled,
        };
        let turns_on = agrees && from_story.is_none() && may_turn;
        if turns_on {
            (enabled, own_switch_off) = (true, None);
        } else if enabled
            && let Some(from) = from
            && switches::updates(&*self.databases, &id, from, &version)
                .map_err(|_| Refusal::Settings)?
        {
            (enabled, own_switch_off) = (false, Some(OwnSwitch::OfVersion));
        }
        let entry = Entry {
            id: id.clone(),
            version,
            own_switch_off,
            sha256: candidate.sha256,
            origin: candidate.origin,
            grant,
            enabled,
            crashed,
            ready: Some(if never_ready {
                ReadyReason::Enabled
            } else {
                ReadyReason::Updated
            }),
            removing: None,
            turn: old.and_then(|old| old.turn),
            drop_waiting,
            follow,
            before,
        };

        let unwritable =
            |error: std::io::Error| Refusal::Trouble(Trouble::Unwritable(error.to_string()));
        // Packages without a list look like a lost one, so the list comes first.
        if !self.list().exists() {
            registry::write(&self.disk, &self.list(), self.registry()?).map_err(unwritable)?;
        }
        self.disk
            .write(&self.package_path(&entry), &candidate.archive)
            .map_err(unwritable)?;
        if turns_on {
            let origin = entry.origin.clone();
            self.turns_on(&manifest, &opens, &origin)?;
        }
        // Without one before or now, the settings need not even be readable.
        if own_switch_off != why_before {
            self.keep_why(&id, own_switch_off)?;
        }
        self.change(|registry| {
            registry.kept.remove(&id);
            registry.insert(id, entry);
        })
        .map_err(Refusal::Trouble)
    }

    /// The user turns a plugin on or off; the answer replaces what runs.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<Status, Refusal> {
        let entry = self.entry(id)?;
        // One that is on is only tried again, and one whose package does not read
        // does not run.
        if enabled
            && !entry.enabled
            && let Ok((_, package)) = self.open_package(entry)
        {
            let (manifest, origin) = (package.manifest, entry.origin.clone());
            self.turns_on(&manifest, &manifest.listeners, &origin)?;
        }
        self.start_or_stop(id, enabled)
    }

    /// Has a plugin that is on begin as if it had just been turned on.
    pub fn start_again(&mut self, id: &str) -> Result<Status, Refusal> {
        self.start_or_stop(id, true)
    }

    fn start_or_stop(&mut self, id: &str, enabled: bool) -> Result<Status, Refusal> {
        // Now it is the user's word.
        if self.entry(id)?.own_switch_off.is_some() {
            self.keep_why(id, None)?;
        }
        let now = (self.now)();
        self.change(|registry| {
            if let Some(entry) = registry.get_mut(id) {
                entry.enabled = enabled;
                entry.own_switch_off = None;
                entry.crashed = false;
                entry.ready = enabled.then_some(ReadyReason::Enabled);
            }
            if !enabled {
                registry.ended.end(id, now);
            }
        })
        .map_err(Refusal::Trouble)?;
        Ok(self.status(self.entry(id)?))
    }

    /// Changes where the plugin works. The caller changes the grant of what
    /// runs the same way.
    pub fn set_access(&mut self, id: &str, access: Accepted) -> Result<(), Refusal> {
        self.edit(id, |entry| {
            entry.grant.scope = access.scope;
            entry.grant.locked_chats = access.locked_chats;
        })
    }

    /// Goes back to the version a plugin was updated from, which it can do
    /// once for each update.
    pub fn go_back(&mut self, id: &str) -> Result<Status, Refusal> {
        if self.entry(id)?.before.is_none() {
            return Err(Refusal::NotInstalled);
        }
        self.edit(id, |entry| {
            let left = entry.go_back();
            if let Some(follow) = &mut entry.follow {
                follow.left = left;
            }
        })?;
        self.sweep();
        Ok(self.status(self.entry(id)?))
    }

    /// The ids in the order in which the plugins change what is sent.
    pub fn order(&self) -> Vec<String> {
        let mut entries: Vec<&Entry> = self.entries().collect();
        // Sorted by id already, and the sort keeps that.
        entries.sort_by_key(|entry| entry.turn.unwrap_or(u32::MAX));
        entries.into_iter().map(|entry| entry.id.clone()).collect()
    }

    /// Has two plugins change places in [`Self::order`].
    pub fn swap_turns(&mut self, one: &str, other: &str) -> Result<(), Refusal> {
        self.entry(one)?;
        self.entry(other)?;
        let mut order = self.order();
        let place = |id: &str| order.iter().position(|known| known == id);
        if let (Some(one), Some(other)) = (place(one), place(other)) {
            order.swap(one, other);
        }
        self.change(|registry| {
            for (turn, id) in (0..).zip(&order) {
                if let Some(entry) = registry.get_mut(id) {
                    entry.turn = Some(turn);
                }
            }
        })
        .map_err(Refusal::Trouble)
    }

    /// Keeps the `ready` the engine still owes a plugin, or that it owes none.
    pub fn set_ready_owed(&mut self, id: &str, reason: Option<ReadyReason>) -> Result<(), Refusal> {
        if self.entry(id)?.ready == reason {
            return Ok(());
        }
        self.edit(id, |entry| entry.ready = reason)
    }

    /// Begins to remove a plugin: from here on it never starts again, also
    /// after a crash. `data`: what it keeps goes too.
    pub fn uninstall(&mut self, id: &str, data: bool) -> Result<Removal, Refusal> {
        let entry = self.registry()?.get(id).ok_or(Refusal::NotInstalled)?;
        let data = data || entry.removing.is_some_and(|removing| removing.data);
        let now = (self.now)();
        self.change(|registry| {
            if let Some(entry) = registry.get_mut(id) {
                entry.removing = Some(Removing { data });
            }
            registry.ended.end(id, now);
        })
        .map_err(Refusal::Trouble)?;
        Ok(Removal {
            id: id.to_owned(),
            data,
        })
    }

    /// Begins to delete what a removed plugin kept.
    pub fn forget_kept(&mut self, id: &str) -> Result<Removal, Refusal> {
        if !self.registry()?.kept.contains_key(id) {
            return Err(Refusal::NotInstalled);
        }
        self.change(|registry| {
            if let Some(kept) = registry.kept.get_mut(id) {
                kept.removing = true;
            }
        })
        .map_err(Refusal::Trouble)?;
        Ok(Removal {
            id: id.to_owned(),
            data: true,
        })
    }

    /// Forgets a plugin after every step of its [`Removal`], or where what it
    /// keeps came from when that is gone too.
    pub fn finish_removal(&mut self, id: &str) -> Result<(), Refusal> {
        let registry = self.registry()?;
        let removing = match registry.get(id) {
            Some(entry) => entry.removing.is_some(),
            None => registry.kept.get(id).is_some_and(|kept| kept.removing),
        };
        if !removing {
            return Err(Refusal::NotInstalled);
        }
        self.change(|registry| {
            let Some(entry) = registry.remove(id) else {
                registry.kept.remove(id);
                return;
            };
            if entry.removing.is_some_and(|removing| !removing.data) {
                let kept = Kept {
                    id: entry.id,
                    name: entry.grant.consent.name,
                    origin: entry.origin,
                    key: entry.follow.and_then(|follow| follow.key),
                    removing: false,
                };
                registry.kept.insert(kept.id.clone(), kept);
            }
        })
        .map_err(Refusal::Trouble)?;
        self.sweep();
        Ok(())
    }

    /// The user's way out of a [`Trouble`]: puts the list and the packages
    /// aside under other names and begins with none. What plugins kept stays,
    /// and is there again for whoever installs them again.
    pub fn start_over(&mut self) -> Result<(), Trouble> {
        if self.registry.is_ok() {
            return Ok(());
        }
        let unwritable = |error: std::io::Error| Trouble::Unwritable(error.to_string());
        let packages = self.folder.join("packages");
        let aside = |path: &Path, n: u32| path.with_extension(format!("old-{n}"));
        let n = (1..)
            .find(|n| !aside(&packages, *n).exists() && !aside(&self.list(), *n).exists())
            .unwrap_or(u32::MAX);
        // The packages first: a list that is gone while they are there still
        // counts as trouble, and nothing removes them.
        for path in [packages, self.list()] {
            if path.exists() {
                self.disk
                    .rename(&path, &aside(&path, n))
                    .map_err(unwritable)?;
            }
        }
        let mut registry = Registry::default();
        registry.ended.end_all((self.now)());
        // Else it is written with the next plugin: no list and no packages are
        // no plugins as well.
        if let Err(error) = registry::write(&self.disk, &self.list(), &registry) {
            log::warn!(
                "the new list of plugins waits to be written: {:?}",
                error.kind()
            );
        }
        self.registry = Ok(registry);
        Ok(())
    }

    /// Up to where the sends of plugins were ended.
    pub fn ended(&self) -> Ended {
        let registry = self.registry.as_ref();
        registry
            .map(|registry| registry.ended.clone())
            .unwrap_or_default()
    }

    /// Whether this Parlo does the plugin's work itself. Whoever develops the
    /// plugin has to be able to run it all the same.
    pub fn is_built_in(&self, id: &str, origin: &Origin) -> bool {
        origin.source() != Source::Development && (self.built_in)(id)
    }

    /// Whether a plugin may be on now, with all it takes to run it.
    fn status(&self, entry: &Entry) -> Status {
        let off = if entry.removing.is_some() {
            Some(Why::Removing)
        } else if self.is_built_in(&entry.id, &entry.origin) {
            Some(Why::BuiltIn)
        } else if !entry.enabled {
            Some(match entry.own_switch_off {
                Some(_) => Why::OwnSwitch,
                None => Why::Disabled,
            })
        } else if entry.crashed {
            Some(Why::Crashed)
        } else if self.safe_mode.is_some() {
            Some(Why::SafeMode)
        } else {
            None
        };
        if let Some(why) = off {
            return Status::Off(why);
        }
        let package = match self.open_package(entry) {
            Ok((_, package)) => package,
            Err(why) if why.outdated => return Status::Off(Why::Outdated),
            Err(why) => return Status::Off(Why::Broken(why.to_string())),
        };
        // This Parlo may read more in the same manifest than the one that asked.
        let consent = Consent::of(&package.manifest);
        if widens(&entry.grant.consent, &consent) {
            return Status::Off(Why::Consent(Box::new(consent)));
        }
        let mark = match self.guard.mark(&entry.id) {
            Ok(mark) => mark,
            Err(error) => {
                return Status::Off(Why::Broken(format!(
                    "Parlo cannot note that it runs ({error})"
                )));
            }
        };
        Status::On(Box::new(Loaded {
            package,
            grant: Grant {
                consent,
                ..entry.grant.clone()
            },
            ready: entry.ready,
            mark,
        }))
    }

    /// The bytes an entry names, if they are what it says.
    fn archive(&self, entry: &Entry) -> Result<Cow<'static, [u8]>, String> {
        let path = self.package_path(entry);
        let wrong = match read_archive(&path) {
            Ok(archive) if manifest::sha256(&archive) == entry.sha256 => return Ok(archive.into()),
            Ok(_) => "its package was changed since it was installed: install it again".to_owned(),
            Err(error) => format!("its package cannot be read ({error}): install it again"),
        };
        // This Parlo may carry the very same one.
        let carried = self.shelf.plugins.get(&entry.id);
        let archive = &carried
            .filter(|carried| carried.sha256 == entry.sha256)
            .ok_or(wrong)?
            .archive;
        if let Err(error) = self.disk.write(&path, archive) {
            log::warn!("cannot repair the package of a plugin: {error}");
        }
        Ok(archive.clone())
    }

    /// The same, and the package in them.
    fn open_package(&self, entry: &Entry) -> Result<(Cow<'static, [u8]>, Package), Problem> {
        let archive = self.archive(entry).map_err(Problem::of_package)?;
        let mut package = manifest::read_zip(&archive, entry.origin.source())?;
        if package.manifest.id != entry.id || package.manifest.version != entry.version {
            return Err(Problem::of_package(
                "its package is another plugin or version: install it again",
            ));
        }
        package.archive_sha256 = Some(entry.sha256.clone());
        Ok((archive, package))
    }

    fn list(&self) -> PathBuf {
        list(&self.folder)
    }

    fn package_path(&self, entry: &Entry) -> PathBuf {
        self.path_of(&entry.id, &entry.sha256)
    }

    fn path_of(&self, id: &str, sha256: &str) -> PathBuf {
        self.folder
            .join("packages")
            .join(id)
            .join(format!("{sha256}.parlo-plugin"))
    }

    fn registry(&self) -> Result<&Registry, Refusal> {
        self.registry
            .as_ref()
            .map_err(|trouble| Refusal::Trouble(trouble.clone()))
    }

    /// An installed plugin that is not being removed.
    fn entry(&self, id: &str) -> Result<&Entry, Refusal> {
        let entry = self.registry()?.get(id).ok_or(Refusal::NotInstalled)?;
        if entry.removing.is_some() {
            return Err(Refusal::Removing);
        }
        Ok(entry)
    }

    fn edit(&mut self, id: &str, edit: impl FnOnce(&mut Entry)) -> Result<(), Refusal> {
        self.entry(id)?;
        self.change(|registry| {
            if let Some(entry) = registry.get_mut(id) {
                edit(entry);
            }
        })
        .map_err(Refusal::Trouble)
    }

    /// Changes the list on the disk, then here.
    fn change(&mut self, change: impl FnOnce(&mut Registry)) -> Result<(), Trouble> {
        let mut registry = self.registry.clone()?;
        change(&mut registry);
        registry::write(&self.disk, &self.list(), &registry)
            .map_err(|error| Trouble::Unwritable(error.to_string()))?;
        self.registry = Ok(registry);
        Ok(())
    }

    /// Removes the packages the list does not name. One that cannot be removed
    /// now, as on Windows while it stays open, waits for the next time.
    fn sweep(&self) {
        let Ok(registry) = &self.registry else {
            return;
        };
        let named: BTreeSet<_> = registry
            .values()
            .flat_map(|entry| {
                let before = entry.before.as_ref().map(|before| &before.sha256);
                [&entry.sha256]
                    .into_iter()
                    .chain(before)
                    .map(|sha256| self.path_of(&entry.id, sha256))
            })
            .collect();
        for folder in children(&self.folder.join("packages"), std::fs::FileType::is_dir) {
            for file in children(&folder, std::fs::FileType::is_file) {
                if !named.contains(&file)
                    && let Err(error) = disk::patiently(|| self.disk.remove_file(&file))
                {
                    log::warn!("cannot remove an old plugin package: {error}");
                }
            }
            // Fails while it still holds one.
            let _ = std::fs::remove_dir(folder);
        }
    }
}

impl Entry {
    fn is_on_trial(&self, now: i64) -> bool {
        self.before
            .as_ref()
            .is_some_and(|before| (0..ON_TRIAL).contains(&(now - before.until)))
    }

    /// The version left, when there was one to go back to.
    fn go_back(&mut self) -> Option<Version> {
        let before = self.before.take()?;
        if let Some(follow) = &mut self.follow {
            follow.listed = before.listed;
        }
        let left = std::mem::replace(&mut self.version, before.version);
        self.sha256 = before.sha256;
        self.grant.consent = before.consent;
        self.crashed = false;
        // That one has the switch.
        if self.own_switch_off == Some(OwnSwitch::OfVersion) {
            self.own_switch_off = None;
            self.enabled = true;
        }
        if self.ready != Some(ReadyReason::Enabled) {
            self.ready = Some(ReadyReason::Updated);
        }
        Some(left)
    }
}

/// Whether what comes inside Parlo may take the place of one that is installed.
/// Of what came from the official repository once only an older one is replaced,
/// and by nothing up to what took Parlo down or what the user went back from.
fn is_ahead(carried: &Candidate, entry: &Entry) -> bool {
    let Some(follow) = entry
        .follow
        .as_ref()
        .filter(|_| entry.origin == Origin::Official)
    else {
        return true;
    };
    let version = &carried.package.manifest.version;
    let is_over = |other: &Version| version.cmp_precedence(other).is_gt();
    let but = [&follow.avoided, &follow.left].into_iter().flatten();
    but.chain([&entry.version]).all(is_over)
}

impl Candidate {
    /// One fetched from the list of a repository: the official one's are
    /// Parlo's own, and of no other.
    pub fn from_list(
        archive: Vec<u8>,
        place: &Place,
        standing: &Standing,
    ) -> Result<Self, Refusal> {
        let (origin, key) = match standing {
            Standing::Official => (Origin::Official, None),
            Standing::Signed(key) => (Origin::GitHub(place.clone()), Some(key.clone())),
            Standing::Nobody => (Origin::GitHub(place.clone()), None),
        };
        Ok(Self {
            key,
            listed: true,
            ..Self::new(archive.into(), origin)?
        })
    }

    fn new(archive: Cow<'static, [u8]>, origin: Origin) -> Result<Self, Refusal> {
        let sha256 = manifest::sha256(&archive);
        let mut package = manifest::read_zip(&archive, origin.source())?;
        package.archive_sha256 = Some(sha256.clone());
        Ok(Self {
            consent: Consent::of(&package.manifest),
            package,
            origin,
            key: None,
            listed: false,
            archive,
            sha256,
        })
    }
}

/// Whether there is anything to start for in the plugins' folder. The folder
/// alone says nothing: the Plugins page makes it. Packages without a list are
/// the trouble the user has to hear of, and so is what cannot be looked at.
pub fn is_used(folder: &Path) -> bool {
    may_exist(&list(folder))
        || may_exist(&folder.join("packages"))
        || !in_development(folder).is_empty()
}

fn may_exist(path: &Path) -> bool {
    path.try_exists().unwrap_or(true)
}

/// The plugin a command of the command line is of.
pub struct Typed {
    pub plugin: String,
    pub name: String,
    /// The user allowed it, and it is on.
    pub on: bool,
}

/// Which plugin answers what was typed after the program's name, if one does:
/// one that comes with Parlo, also when it is off or waits to be allowed, or
/// another that is installed.
pub fn typed(folder: &Path, bundle: &Bundle, words: &[String]) -> Option<Typed> {
    let registry = read(folder).ok();
    let installed = |official: bool| {
        let entries = registry.iter().flat_map(|registry| registry.iter());
        entries
            .filter(|(id, _)| manifest::is_parlos(id) == official)
            .find(|(_, entry)| is_for(&names_of(&entry.grant.consent), words))
            .map(|(id, entry)| Typed {
                plugin: id.clone(),
                name: entry.grant.consent.name.clone(),
                on: entry.enabled,
            })
    };
    let bundled = || {
        let shelf = Shelf::read(bundle);
        let mut plugins = shelf.plugins.into_iter();
        plugins
            .find(|(_, candidate)| is_for(&names_of(&candidate.consent), words))
            .map(|(plugin, candidate)| Typed {
                name: candidate.consent.name,
                plugin,
                on: false,
            })
    };
    // No other plugin answers for one of Parlo's, be that one off or not even
    // allowed yet: whoever types its command trusts that one.
    installed(true)
        .or_else(bundled)
        .or_else(|| installed(false))
}

fn has_listener(consent: &Consent) -> bool {
    let mut anchors = consent.anchors.iter();
    anchors.any(|entry| entry.name == draft::LISTENERS)
}

/// What is typed for a plugin's commands.
fn names_of(consent: &Consent) -> Vec<&str> {
    consent.typed.iter().map(String::as_str).collect()
}

/// Whether the plugin is in the list, on or off.
pub fn is_installed(folder: &Path, plugin: &str) -> bool {
    read(folder).is_ok_and(|registry| registry.contains_key(plugin))
}

fn development(folder: &Path) -> PathBuf {
    folder.join("development")
}

fn in_development(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(development(folder)) else {
        return Vec::new();
    };
    let mut folders: Vec<_> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|folder| folder.join("parlo-plugin.toml").is_file())
        .collect();
    folders.sort();
    folders
}

fn list(folder: &Path) -> PathBuf {
    folder.join("installed.json")
}

fn read(folder: &Path) -> Result<Registry, Trouble> {
    match registry::read(&list(folder))? {
        Some(registry) => Ok(registry),
        None if may_exist(&folder.join("packages")) => {
            Err(Trouble::Damaged("the file is missing".into()))
        }
        None => Ok(Registry::default()),
    }
}

fn read_archive(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut archive = Vec::new();
    // One byte more than allowed, for `unpack` to refuse.
    disk::patiently(|| std::fs::File::open(path))?
        .take(manifest::MAX_ARCHIVE + 1)
        .read_to_end(&mut archive)?;
    Ok(archive)
}

/// What a folder holds of this type, itself: no link is followed.
fn children(folder: &Path, of: fn(&std::fs::FileType) -> bool) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| of(&kind)))
        .map(|entry| entry.path())
        .collect()
}

fn removal(entry: &Entry) -> Option<Removal> {
    let Removing { data } = entry.removing?;
    Some(Removal {
        id: entry.id.clone(),
        data,
    })
}
