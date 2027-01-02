//! Plugins from GitHub: adding one, and telling of newer versions. Only the
//! user's click installs one: what comes with Parlo is updated with it, which
//! is the installer's business.
//!
//! What is decided is decided on the files' thread, here; the requests are
//! made on a thread of their own ([`source`](super::super::source)), so that
//! nobody waits for the network. Without a plugin from a repository there is no
//! request. Each repository is asked on its own, so one that does not answer
//! holds up no other.

use std::collections::BTreeMap;
use std::ops::Range;
use std::time::{Duration, Instant};

use semver::Version;

use super::super::install::registry::{Entry, Origin};
use super::super::install::{Asks, Candidate, Refusal, Store};
use super::super::source::list::Wanted;
use super::super::source::{Ask, Found, OFFICIAL_NAME, Place, Repositories, Trouble};
use super::files::Files;
use super::{News, Shared};

/// What a row says of a newer version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Waiting {
    /// It asks for nothing new: a click installs it.
    Update(Version),
    /// The user has to agree to it.
    Consent {
        version: Version,
        /// What it asks for that the one installed does not, as source
        /// strings; none when only its name is another.
        more: Vec<&'static str>,
        renamed: bool,
    },
    NewerParlo(Version),
}

/// What a row says of a plugin from a repository.
#[derive(Clone, Debug, Default)]
pub struct Followed {
    pub waiting: Option<Waiting>,
    /// The version it was updated from, to go back to.
    pub before: Option<Version>,
    /// The version Parlo went back from, after it went down.
    pub avoided: Option<Version>,
    /// Its repository could not be read for a week.
    pub lost: bool,
    /// The user took its repository from the list, so nobody looks there.
    pub removed: bool,
    /// It came from an address of one plugin, as Parlo took them once.
    pub old_address: bool,
    /// Its repository has it no more.
    pub gone: bool,
    /// Why nothing came of the last look, or of the update.
    pub trouble: Option<Trouble>,
    /// The version it was updated from since the user last looked.
    pub updated: Option<Version>,
}

impl Followed {
    /// The version that waits for the user.
    pub fn version(&self) -> Option<&Version> {
        match self.waiting.as_ref()? {
            Waiting::Update(version) | Waiting::Consent { version, .. } => Some(version),
            Waiting::NewerParlo(_) => None,
        }
    }
}

/// A look for newer versions: how many places were to be asked, and how many of
/// them did not answer yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sweep {
    pub places: usize,
    pub left: usize,
}

/// When Parlo looks for newer versions.
#[derive(Clone, Debug)]
pub(crate) struct Pace {
    /// After the start, which waits for nothing of this.
    pub first: Range<Duration>,
    /// From one time to the next. Never at the same hour, so that not all of
    /// them ask at once and nobody learns when Parlo starts.
    pub daily: Range<Duration>,
}

impl Default for Pace {
    fn default() -> Self {
        const HOUR: u64 = 60 * 60;
        Self {
            first: Duration::from_secs(20)..Duration::from_secs(60),
            daily: Duration::from_secs(22 * HOUR)..Duration::from_secs(26 * HOUR),
        }
    }
}

/// Some moment in `range`.
fn moment(range: &Range<Duration>) -> Duration {
    let random = ring::rand::generate::<[u8; 4]>(&ring::rand::SystemRandom::new())
        .map_or(0, |random| u32::from_le_bytes(random.expose()));
    let part = f64::from(random) / (f64::from(u32::MAX) + 1.0);
    range.start + range.end.saturating_sub(range.start).mul_f64(part)
}

/// What the last look at a repository found. It holds for the version that
/// was installed then.
struct Seen {
    of: Version,
    etag: Option<String>,
    waiting: Option<Waiting>,
    /// The version that waits, when its package was fetched.
    candidate: Option<Candidate>,
}

#[derive(Default)]
pub(super) struct Updates {
    repositories: Repositories,
    pace: Pace,
    /// The list was read once.
    opened: bool,
    next_look: Option<Instant>,
    seen: BTreeMap<String, Seen>,
    /// Requests that were not answered yet.
    under_way: usize,
    /// The last look, and whether the user asked for it.
    sweep: Option<(Sweep, bool)>,
    /// Why nothing came of a plugin, where the user should hear of it.
    troubles: BTreeMap<String, Trouble>,
    /// What was updated since the user last looked, and from which version.
    updated: BTreeMap<String, Version>,
}

/// Where the newer versions of a plugin come from.
enum Home {
    Repository(Place),
    /// A repository the user took from the list.
    Removed,
    /// An address of one plugin, which Parlo does not look at any more.
    OldAddress,
}

impl Updates {
    pub fn is_looking(&self) -> bool {
        self.under_way > 0
    }

    pub fn repositories(&self) -> &Repositories {
        &self.repositories
    }

    pub fn has_official(&self) -> bool {
        self.repositories.has_official()
    }

    /// The last look, when the user asked for it.
    pub fn asked_sweep(&self) -> Option<Sweep> {
        self.sweep
            .filter(|(_, asked)| *asked)
            .map(|(sweep, _)| sweep)
    }

    /// A plugin has another version now than this one.
    pub fn updated(&mut self, id: &str, from: Version) {
        self.updated.insert(id.to_owned(), from);
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.next_look
    }

    /// Something else is installed now than what was looked at: what waited
    /// for its place no longer does.
    pub fn forget(&mut self, id: &str) {
        self.seen.remove(id);
        self.troubles.remove(id);
        self.updated.remove(id);
    }

    fn seen(&self, entry: &Entry) -> Option<&Seen> {
        self.seen
            .get(&entry.id)
            .filter(|seen| seen.of == entry.version)
    }

    /// Looks from now on while there is a plugin to look for.
    pub fn schedule(&mut self, any: bool) {
        let pace = if std::mem::replace(&mut self.opened, true) {
            &self.pace.daily
        } else {
            &self.pace.first
        };
        self.next_look = any.then(|| {
            self.next_look
                .unwrap_or_else(|| Instant::now() + moment(pace))
        });
    }
}

impl Files {
    #[cfg(test)]
    pub(crate) fn follow_at(&mut self, base: String, pace: Pace) {
        self.updates.repositories = Repositories::at(base);
        self.updates.pace = pace;
        (self.updates.opened, self.updates.next_look) = (false, None);
        self.list_again();
    }

    /// The same, where the official repository is signed with one of `keys`.
    #[cfg(test)]
    pub(crate) fn official_by(&mut self, keys: Vec<String>) {
        let repositories = self.updates.repositories.clone();
        self.updates.repositories = repositories.official_by(keys);
        self.list_again();
    }

    /// Where to look for newer versions of a plugin, if anywhere.
    fn home(&self, store: &Store, entry: &Entry) -> Option<Home> {
        if entry.removing.is_some() {
            return None;
        }
        match &entry.origin {
            Origin::Official => (self.updates.has_official()
                && !store.is_built_in(&entry.id, &entry.origin))
            .then(|| Home::Repository(Place::official())),
            // An older Parlo that wrote the list does not keep that one is
            // listed, but leaves the repositories alone.
            Origin::GitHub(place) => Some(match self.market.repository(place) {
                Some(_) => Home::Repository(place.clone()),
                None if entry.is_listed() => Home::Removed,
                None => Home::OldAddress,
            }),
            Origin::Development(_) | Origin::Local => None,
        }
    }

    /// Whether there is a plugin to look for.
    pub(super) fn follows_any(&self, store: &Store) -> bool {
        let mut homes = store.entries().map(|entry| self.home(store, entry));
        homes.any(|home| matches!(home, Some(Home::Repository(_))))
    }

    /// What the row of a plugin from a repository says, and none for any other.
    pub(super) fn followed(&self, store: &Store, entry: &Entry) -> Option<Followed> {
        let home = self.home(store, entry);
        let follow = entry.follow.as_ref();
        if home.is_none() && follow.is_none() {
            return None;
        }
        let (lost, gone) = match &home {
            Some(Home::Repository(place)) => (
                self.market
                    .repository(place)
                    .is_some_and(|known| known.is_lost(crate::util::now())),
                // One of Parlo's own may have come inside it.
                (entry.is_listed() || entry.origin != Origin::Official)
                    && self.market.is_gone(place, &entry.id),
            ),
            Some(Home::Removed | Home::OldAddress) | None => (false, false),
        };
        let updates = &self.updates;
        let seen = self.waits(store, entry);
        Some(Followed {
            waiting: seen.and_then(|seen| seen.waiting.clone()),
            before: entry.before.as_ref().map(|before| before.version.clone()),
            // Only until a newer one works.
            avoided: follow
                .and_then(|follow| follow.avoided.clone())
                .filter(|avoided| avoided.cmp_precedence(&entry.version).is_gt()),
            lost,
            removed: matches!(home, Some(Home::Removed)),
            old_address: matches!(home, Some(Home::OldAddress)),
            gone,
            trouble: updates.troubles.get(&entry.id).cloned(),
            updated: updates.updated.get(&entry.id).cloned(),
        })
    }

    /// What the last look found for a plugin, while its repository counts.
    fn waits(&self, store: &Store, entry: &Entry) -> Option<&Seen> {
        let home = self.home(store, entry);
        let seen = self.updates.seen(entry);
        seen.filter(|_| matches!(home, Some(Home::Repository(_))))
    }

    /// What was seen in a repository counts no more.
    pub(super) fn forget_updates_from(&mut self, place: &Place) {
        let entries = self.store.iter().flat_map(Store::entries);
        let from = entries
            .filter(|entry| matches!(&entry.origin, Origin::GitHub(of) if of == place))
            .map(|entry| entry.id.clone());
        for id in from.collect::<Vec<_>>() {
            self.updates.forget(&id);
        }
    }

    fn found(&self, id: &str) -> Option<&Entry> {
        let mut entries = self.store.as_ref()?.entries();
        entries.find(|entry| entry.id == id && entry.removing.is_none())
    }

    pub(super) fn notice(
        &self,
        source: &'static str,
        args: Vec<(&'static str, String)>,
        bad: bool,
    ) {
        self.tell(News::Notice { source, args, bad });
    }

    pub(super) fn trouble(&self, why: &Trouble) {
        self.notice(why.words(), why.args(), true);
    }

    /// Runs `work` where it may wait for the network, and hands what comes of
    /// it back to this thread. The caller lists again. False when nothing came
    /// of it.
    pub(super) fn request<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&Repositories) -> T + Send + 'static,
        then: impl FnOnce(&mut Self, T) + Send + 'static,
    ) -> bool {
        let repositories = self.updates.repositories.clone();
        let shared = self.shared.clone();
        let started = std::thread::Builder::new()
            .name("parlo-plugin-source".into())
            .spawn(move || {
                let done = work(&repositories);
                if let Some(shared) = shared.upgrade() {
                    shared.files.run(move |files| {
                        files.updates.under_way -= 1;
                        then(files, done);
                        files.list_again();
                    });
                }
            });
        match started {
            Ok(_) => self.updates.under_way += 1,
            Err(error) => {
                log::warn!("no thread to look for plugins: {error}");
                return false;
            }
        }
        true
    }

    /// Adds the repository at an address the user pasted.
    pub fn add_by_address(&mut self, address: &str) {
        let place = match Place::parse(address) {
            Ok(place) => place,
            Err(why) => return self.trouble(&why),
        };
        if place.is_official() {
            let source = "{name} is on this page from the start, under Available.";
            return self.notice(source, vec![("name", OFFICIAL_NAME.to_owned())], false);
        }
        let of = place.clone();
        self.request(
            move |repositories| repositories.list(&Wanted::new(place)),
            move |files, found| match found {
                Ok(Some(fresh)) => files.add_repository(&of, fresh),
                // Nothing was known of it, so there is no same.
                Ok(None) => files.trouble(&Trouble::NoAnswer),
                Err(why) => files.trouble(&why),
            },
        );
        self.list_again();
    }

    fn ask(&self, entry: &Entry, place: &Place) -> Ask {
        let follow = entry.follow.as_ref();
        Ask {
            id: entry.id.clone(),
            place: place.clone(),
            installed: entry.version.clone(),
            avoided: follow.and_then(|follow| follow.avoided.clone()),
            etag: self.updates.seen(entry).and_then(|seen| seen.etag.clone()),
        }
    }

    /// The user wants to know whether there are newer versions: every
    /// repository on the page is asked.
    pub fn look_for_updates(&mut self) {
        self.look_at_all(true);
    }

    /// `asked`: by the user, who then has to hear what came of it. Else only
    /// the repositories are asked that a plugin came from.
    fn look_at_all(&mut self, asked: bool) {
        let Some(store) = &self.store else { return };
        if self.updates.sweep.is_some_and(|(sweep, _)| sweep.left > 0) {
            return;
        }
        let mut listed: BTreeMap<String, (Place, Vec<Ask>)> = BTreeMap::new();
        for entry in store.entries() {
            if let Some(Home::Repository(place)) = self.home(store, entry) {
                let ask = self.ask(entry, &place);
                let of = listed.entry(place.key());
                of.or_insert_with(|| (place, Vec::new())).1.push(ask);
            }
        }
        if asked {
            for place in self.places() {
                listed.entry(place.key()).or_insert((place, Vec::new()));
            }
            self.updates.troubles.clear();
            self.updates.updated.clear();
        }
        let places = listed.len();
        let left = places;
        self.updates.sweep = Some((Sweep { places, left }, asked));
        for (place, asks) in listed.into_values() {
            if !self.look_at_repository(place, asks, asked) {
                self.place_done();
            }
        }
        self.list_again();
    }

    /// One of the places of a look is done with.
    fn place_done(&mut self) {
        if let Some((sweep, _)) = &mut self.updates.sweep {
            sweep.left = sweep.left.saturating_sub(1);
        }
    }

    /// Reads the list of a repository once, and looks in it for these plugins.
    fn look_at_repository(&mut self, place: Place, asks: Vec<Ask>, asked: bool) -> bool {
        let Some((wanted, known)) = self.wanted(&place) else {
            return false;
        };
        let number = self.market.number(&place);
        self.request(
            move |repositories| {
                let found = repositories.list(&wanted);
                let (list, etag) = match &found {
                    Ok(Some(fresh)) => (Some(&fresh.list), fresh.kept.etag.clone()),
                    _ => (known.as_ref(), wanted.etag.clone()),
                };
                let look = |ask: Ask| {
                    let seen = match (&found, list) {
                        (Err(why), _) => Err(why.clone()),
                        (Ok(_), Some(list)) => {
                            repositories.look_in(&wanted, list, etag.clone(), &ask)
                        }
                        (Ok(_), None) => Err(Trouble::NoAnswer),
                    };
                    (ask, seen)
                };
                let all: Vec<_> = asks.into_iter().map(look).collect();
                (found, all)
            },
            move |files, (found, all)| {
                files.place_done();
                if number != files.market.number(&place) {
                    return;
                }
                let taken = files.answered(&place, found);
                for (ask, seen) in all {
                    // What was fetched is of a list that is not taken.
                    let seen = taken.clone().and(seen);
                    files.looked_at(&ask, seen, asked);
                }
            },
        )
    }

    fn looked_at(&mut self, ask: &Ask, found: Result<Found, Trouble>, asked: bool) {
        // Updated, removed or installed from elsewhere meanwhile.
        let same = self.store.as_ref().is_some_and(|store| {
            self.found(&ask.id).is_some_and(|entry| {
                entry.version == ask.installed
                    && matches!(
                        self.home(store, entry),
                        Some(Home::Repository(place)) if place == ask.place
                    )
            })
        });
        if !same {
            return;
        }
        self.updates.troubles.remove(&ask.id);
        let tell = |files: &mut Self, why: Trouble| {
            if asked || why.is_suspicious() {
                files.updates.troubles.insert(ask.id.clone(), why);
            }
        };
        let (etag, waiting, candidate) = match found {
            Ok(Found::Unchanged) => return,
            Ok(Found::Current { etag }) => (etag, None, None),
            Ok(Found::Fetched { etag, candidate }) => match self.waiting_for(&ask.id, &candidate) {
                Ok(waiting) => (etag, Some(waiting), Some(*candidate)),
                Err(why) => return tell(self, why),
            },
            Err(Trouble::NewerParlo(version)) => (None, Some(Waiting::NewerParlo(version)), None),
            Err(why) => return tell(self, why),
        };
        let seen = Seen {
            of: ask.installed.clone(),
            etag,
            waiting,
            candidate: candidate.map(|mut candidate| {
                // It is read again from the archive once it is installed.
                candidate.package.wasm = Vec::new();
                candidate
            }),
        };
        self.updates.seen.insert(ask.id.clone(), seen);
    }

    /// What the page says of a fetched version. The user is told nowhere else.
    fn waiting_for(&self, id: &str, candidate: &Candidate) -> Result<Waiting, Trouble> {
        let version = candidate.package.manifest.version.clone();
        let (Some(store), Some(_)) = (&self.store, self.found(id)) else {
            return Err(Trouble::Nothing);
        };
        let change = store.change_of(candidate)?;
        let Some(asks) = change.asks else {
            return Ok(Waiting::Update(version));
        };
        let more = if asks == Asks::Wider {
            let agreed = store.agreed_before(candidate);
            let lines = candidate.consent.lines_beyond(agreed.as_ref());
            lines.into_iter().map(|line| line.source).collect()
        } else {
            Vec::new()
        };
        Ok(Waiting::Consent {
            version,
            more,
            renamed: change.inherits.is_some(),
        })
    }

    /// Does what is due.
    pub(super) fn tick_updates(&mut self, now: Instant) {
        if self.updates.next_look.is_some_and(|at| at <= now) {
            self.updates.next_look = Some(now + moment(&self.updates.pace.daily));
            self.look_at_all(false);
        }
    }

    /// The user wants the newer version the page tells of. It is installed, or
    /// asks first where it has to; what the old one has in hand gets the
    /// engine's time to finish.
    pub fn update(&mut self, id: &str) {
        self.update_one(id);
        self.list_again();
    }

    /// The user wants every newer version that asks for nothing. Why one of
    /// them cannot be installed is said of that one, and stops no other.
    pub fn update_all(&mut self) {
        let waiting = self.updates.seen.iter();
        let waiting = waiting.filter(|(_, seen)| matches!(seen.waiting, Some(Waiting::Update(_))));
        for id in waiting.map(|(id, _)| id.clone()).collect::<Vec<_>>() {
            self.update_one(&id);
        }
        self.list_again();
    }

    fn update_one(&mut self, id: &str) {
        let (Some(store), Some(entry)) = (&self.store, self.found(id)) else {
            return;
        };
        let Some(seen) = self.waits(store, entry) else {
            return;
        };
        let (quiet, candidate) = (
            matches!(seen.waiting, Some(Waiting::Update(_))),
            seen.candidate.clone(),
        );
        let Some(candidate) = candidate else { return };
        if !quiet {
            return self.consider(candidate);
        }
        match self.install(candidate, None) {
            Ok(()) => {}
            // That is not about the plugin.
            Err(why @ Refusal::Settings) => self.refused(&why),
            Err(why) => drop(self.updates.troubles.insert(id.to_owned(), why.into())),
        }
    }

    /// The user wants the version a plugin was updated from.
    pub fn go_back(&mut self, id: &str) {
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match store.go_back(id) {
            Ok(status) => {
                self.updates.forget(id);
                self.apply(id.to_owned(), status);
            }
            Err(why) => self.failed(&why),
        }
        self.list_again();
    }
}

impl Shared {
    /// Has a test's own server and pace.
    #[cfg(test)]
    pub(crate) fn follow_at(&self, base: String, pace: Pace) {
        self.files().run(move |files| files.follow_at(base, pace));
    }
}
