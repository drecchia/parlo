//! Plugins from GitHub: adding one, and telling of newer versions. Only the
//! user's click installs one: what comes with Parlo is updated with it, which
//! is the installer's business.
//!
//! What is decided is decided on the files' thread, here; the requests are
//! made on a thread of their own ([`source`](super::super::source)), so that
//! nobody waits for the network. Without a plugin from GitHub there is no
//! request.

use std::collections::BTreeMap;
use std::ops::Range;
use std::time::{Duration, Instant};

use semver::Version;

use super::super::install::registry::{Entry, Origin};
use super::super::install::{Asks, Candidate};
use super::super::source::{Ask, Found, Place, Repositories, Trouble};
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
    /// It is not signed by the author of the one installed.
    NotTheAuthor(Version),
}

/// What a row says of a plugin from GitHub.
#[derive(Clone, Debug, Default)]
pub struct Followed {
    pub waiting: Option<Waiting>,
    /// The version it was updated from, to go back to.
    pub before: Option<Version>,
    /// The version Parlo went back from, after it went down.
    pub avoided: Option<Version>,
    /// Its repository could not be read for a week.
    pub lost: bool,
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
}

impl Updates {
    pub fn is_looking(&self) -> bool {
        self.under_way > 0
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.next_look
    }

    /// Something else is installed now than what was looked at: what waited
    /// for its place no longer does.
    pub fn forget(&mut self, id: &str) {
        self.seen.remove(id);
    }

    fn seen(&self, entry: &Entry) -> Option<&Seen> {
        self.seen
            .get(&entry.id)
            .filter(|seen| seen.of == entry.version)
    }

    /// What the row of a plugin from GitHub says, and none for any other.
    pub fn followed(&self, entry: &Entry, lost: bool) -> Option<Followed> {
        let follow = entry.follow.as_ref()?;
        Some(Followed {
            waiting: self.seen(entry).and_then(|seen| seen.waiting.clone()),
            before: entry.before.as_ref().map(|before| before.version.clone()),
            // Only until a newer one works.
            avoided: follow
                .avoided
                .clone()
                .filter(|avoided| avoided.cmp_precedence(&entry.version).is_gt()),
            lost,
        })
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

fn place(entry: &Entry) -> Option<&Place> {
    match &entry.origin {
        Origin::GitHub(place) if entry.removing.is_none() => Some(place),
        _ => None,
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

    fn found(&self, id: &str) -> Option<&Entry> {
        self.store
            .as_ref()?
            .entries()
            .find(|entry| entry.id == id && place(entry).is_some())
    }

    fn notice(&self, source: &'static str, args: Vec<(&'static str, String)>, bad: bool) {
        self.tell(News::Notice { source, args, bad });
    }

    fn trouble(&self, why: &Trouble) {
        let args = match why {
            Trouble::Package(why) => vec![("why", why.clone())],
            _ => Vec::new(),
        };
        self.notice(why.words(), args, true);
    }

    /// Runs `work` where it may wait for the network, and hands what comes of
    /// it back to this thread.
    fn request<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&Repositories) -> T + Send + 'static,
        then: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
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
            Err(error) => log::warn!("no thread to look for plugins: {error}"),
        }
        self.list_again();
    }

    /// Fetches the plugin at an address the user pasted, and shows them what it
    /// asks for.
    pub fn propose_from_github(&mut self, address: &str) {
        let place = match Place::parse(address) {
            Ok(place) => place,
            Err(why) => return self.trouble(&why),
        };
        self.request(
            move |repositories| repositories.fetch(&place),
            |files, found| match found {
                Ok(candidate) => files.consider(candidate),
                Err(why) => files.trouble(&why),
            },
        );
    }

    fn ask(&self, entry: &Entry) -> Option<Ask> {
        let follow = entry.follow.as_ref()?;
        Some(Ask {
            id: entry.id.clone(),
            place: place(entry)?.clone(),
            installed: entry.version.clone(),
            key: follow.key.clone(),
            avoided: follow.avoided.clone(),
            etag: self.updates.seen(entry).and_then(|seen| seen.etag.clone()),
        })
    }

    /// The user wants to know whether there are newer versions.
    pub fn look_for_updates(&mut self) {
        self.look_at_all(true);
    }

    /// `asked`: by the user, who then has to hear what came of it.
    fn look_at_all(&mut self, asked: bool) {
        let Some(store) = &self.store else { return };
        if self.updates.is_looking() {
            return;
        }
        let asks: Vec<Ask> = store
            .entries()
            .filter_map(|entry| self.ask(entry))
            .collect();
        if asks.is_empty() {
            return;
        }
        self.request(
            move |repositories| {
                let look = |ask: Ask| {
                    let found = repositories.look(&ask);
                    (ask, found)
                };
                asks.into_iter().map(look).collect::<Vec<_>>()
            },
            move |files, all| files.looked(all, asked),
        );
    }

    fn looked(&mut self, all: Vec<(Ask, Result<Found, Trouble>)>, asked: bool) {
        let mut no_answer = false;
        let ids: Vec<_> = all.iter().map(|(ask, _)| ask.id.clone()).collect();
        for (ask, found) in all {
            no_answer |= matches!(found, Err(Trouble::NoAnswer));
            self.looked_at(&ask, found);
        }
        if !asked {
            return;
        }
        let waits = |id: &String| {
            let entry = self.found(id)?;
            self.updates.seen(entry)?.waiting.as_ref()
        };
        if no_answer {
            self.trouble(&Trouble::NoAnswer);
        } else if ids.iter().all(|id| waits(id).is_none()) {
            self.notice("No newer version was found.", Vec::new(), false);
        }
    }

    fn looked_at(&mut self, ask: &Ask, found: Result<Found, Trouble>) {
        // Updated, removed or installed from elsewhere meanwhile.
        let same = self.found(&ask.id).is_some_and(|entry| {
            entry.version == ask.installed && place(entry) == Some(&ask.place)
        });
        if !same {
            return;
        }
        let (etag, waiting, candidate) = match found {
            Ok(Found::Unchanged) => return self.note_failing(&ask.id, false),
            Ok(Found::Current { etag }) => (etag, None, None),
            Ok(Found::Fetched { etag, candidate }) => {
                let waiting = self.waiting_for(&ask.id, &candidate);
                (etag, waiting, Some(*candidate))
            }
            Err(Trouble::NewerParlo(version)) => (None, Some(Waiting::NewerParlo(version)), None),
            Err(Trouble::NotTheAuthor(version)) => {
                (None, Some(Waiting::NotTheAuthor(version)), None)
            }
            Err(_) => return self.note_failing(&ask.id, true),
        };
        self.note_failing(&ask.id, false);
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

    /// What the row says of a fetched version. The user is told nowhere else.
    fn waiting_for(&self, id: &str, candidate: &Candidate) -> Option<Waiting> {
        let version = candidate.package.manifest.version.clone();
        let change = match self.store.as_ref()?.change_of(candidate) {
            Ok(change) => change,
            Err(why) => {
                log::warn!("a newer version of a plugin cannot be installed: {why}");
                return None;
            }
        };
        let Some(asks) = change.asks else {
            return Some(Waiting::Update(version));
        };
        let agreed = &self.found(id)?.grant.consent;
        let more = if asks == Asks::Wider {
            let lines = candidate.consent.lines_beyond(Some(agreed));
            lines.into_iter().map(|line| line.source).collect()
        } else {
            Vec::new()
        };
        Some(Waiting::Consent {
            version,
            more,
            renamed: change.inherits.is_some(),
        })
    }

    fn note_failing(&mut self, id: &str, failing: bool) {
        if let Some(store) = &mut self.store
            && let Err(why) = store.set_failing(id, failing)
        {
            log::warn!("cannot note whether a plugin's repository answers: {why}");
        }
    }

    /// Does what is due.
    pub(super) fn tick_updates(&mut self, now: Instant) {
        if self.updates.next_look.is_some_and(|at| at <= now) {
            self.updates.next_look = Some(now + moment(&self.updates.pace.daily));
            self.look_at_all(false);
        }
    }

    /// The user wants the newer version the row tells of. It is installed, or
    /// asks first where it has to; what the old one has in hand gets the
    /// engine's time to finish.
    pub fn update(&mut self, id: &str) {
        let Some(entry) = self.found(id) else { return };
        let seen = self.updates.seen(entry);
        if let Some(candidate) = seen.and_then(|seen| seen.candidate.clone()) {
            self.consider(candidate);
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
