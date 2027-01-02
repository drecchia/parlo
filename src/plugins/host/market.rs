//! The plugins there are to install, by repository. Nothing here asks the
//! network before the user opens that part of the page, or asks for it; the
//! look for newer versions of what is installed is in [`super::updates`].

use std::collections::BTreeMap;
use std::sync::Arc;

use semver::Version;

use super::super::install::Store;
use super::super::install::registry::Origin;
use super::super::install::repositories::{Repository, Shelves};
use super::super::source::list::{Fresh, Icon, List, Listed, Standing, Wanted};
use super::super::source::{Place, Trouble};
use super::super::text::Titles;
use super::files::Files;

/// How long a list that was read counts as new, in seconds: GitHub itself keeps
/// a file for some minutes.
const FRESH: i64 = 10 * 60;

/// A repository, as the page shows it.
#[derive(Clone, Debug)]
pub struct Group {
    pub place: Place,
    pub official: bool,
    pub name: String,
    /// Its author signs the list.
    pub signed: bool,
    /// The official one, while it has no key yet.
    pub not_ready: bool,
    /// When this list was last seen there, in seconds since 1970.
    pub seen: Option<i64>,
    pub looking: bool,
    /// Why it could not be read the last time.
    pub trouble: Option<Trouble>,
    pub items: Vec<Item>,
}

/// A plugin of a repository.
#[derive(Clone, Debug)]
pub struct Item {
    pub id: String,
    pub titles: Titles,
    pub icon: Option<Icon>,
    pub experimental: bool,
    /// The version to install; none when all need a newer Parlo.
    pub version: Option<Version>,
    pub have: Have,
    /// Why it could not be fetched.
    pub trouble: Option<Trouble>,
}

/// Whether the user has a plugin of a repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Have {
    Not,
    /// It is being downloaded.
    Coming,
    Yes,
    /// They have one of the same id from another place.
    Another,
}

/// What this run knows of a repository.
#[derive(Default)]
struct Shop {
    /// Another one once the repository was removed and added again: what was
    /// asked before that counts no more.
    number: u64,
    list: Option<Arc<List>>,
    etag: Option<String>,
    /// What was kept on the disk was looked for.
    loaded: bool,
    asking: bool,
    trouble: Option<Trouble>,
    /// Plugins that are being fetched, or why that failed.
    items: BTreeMap<String, Option<Trouble>>,
}

#[derive(Default)]
pub(super) struct Market {
    shelves: Option<Shelves>,
    shops: BTreeMap<String, Shop>,
    /// How many shops there were.
    opened: u64,
}

impl Market {
    fn shop(&mut self, place: &Place) -> &mut Shop {
        self.shops.entry(place.key()).or_insert_with(|| {
            self.opened += 1;
            Shop {
                number: self.opened,
                ..Shop::default()
            }
        })
    }

    /// Which shop of this repository is open; none once it was removed.
    pub fn number(&self, place: &Place) -> Option<u64> {
        Some(self.shops.get(&place.key())?.number)
    }

    pub fn repository(&self, place: &Place) -> Option<&Repository> {
        self.shelves.as_ref()?.get(place)
    }

    /// Whether the repository has no such plugin any more, as far as is known.
    pub fn is_gone(&self, place: &Place, id: &str) -> bool {
        let list = self.shops.get(&place.key());
        let list = list.and_then(|shop| shop.list.as_ref());
        list.is_some_and(|list| list.plugin(id).is_none())
    }
}

impl Files {
    pub(super) fn open_shelves(&mut self) {
        let (shelves, whole) = Shelves::open(self.plugins_folder());
        self.market.shelves = Some(shelves);
        if !whole {
            let source = "The list of the plugin repositories you added could not be read. What you installed from them stays; add them again.";
            self.notice(source, Vec::new(), true);
        }
    }

    /// The repositories that can be asked.
    pub(super) fn places(&self) -> Vec<Place> {
        let all = self.market.shelves.iter().flat_map(Shelves::all);
        all.map(|known| known.place.clone())
            .filter(|place| !place.is_official() || self.updates.has_official())
            .collect()
    }

    /// The user opened the part of the page with what there is to install.
    pub fn show_market(&mut self) {
        let now = crate::util::now();
        for place in self.places() {
            self.load_kept(&place);
            let seen = self
                .market
                .repository(&place)
                .and_then(|known| known.seen)
                .is_some_and(|seen| (0..FRESH).contains(&(now - seen)));
            let shop = self.market.shop(&place);
            if !seen || shop.list.is_none() || shop.trouble.is_some() {
                self.read_repository(&place);
            }
        }
        self.list_again();
    }

    /// The user wants the lists read again.
    pub fn read_repositories(&mut self) {
        for place in self.places() {
            self.read_repository(&place);
        }
        self.list_again();
    }

    fn read_repository(&mut self, place: &Place) {
        if self.market.shop(place).asking {
            return;
        }
        let Some((wanted, _)) = self.wanted(place) else {
            return;
        };
        let of = place.clone();
        let number = self.market.number(place);
        self.market.shop(place).asking = self.request(
            move |repositories| repositories.list(&wanted),
            move |files, found| {
                if number == files.market.number(&of) {
                    let _ = files.answered(&of, found);
                }
            },
        );
    }

    /// Reads the list that was kept of a repository, once a run.
    fn load_kept(&mut self, place: &Place) {
        if std::mem::replace(&mut self.market.shop(place).loaded, true) {
            return;
        }
        let shelves = self.market.shelves.as_ref();
        let kept = shelves.and_then(|shelves| shelves.kept(place, self.updates.repositories()));
        let shop = self.market.shop(place);
        if let (None, Some((list, etag))) = (&shop.list, kept) {
            (shop.list, shop.etag) = (Some(Arc::new(list)), etag);
        }
    }

    /// What to ask of a repository, and the list that is known.
    pub(super) fn wanted(&mut self, place: &Place) -> Option<(Wanted, Option<Arc<List>>)> {
        self.load_kept(place);
        let shop = self.market.shop(place);
        let (etag, list) = (shop.etag.clone(), shop.list.clone());
        Some((self.market.repository(place)?.wanted(etag), list))
    }

    /// Takes in what a repository answered. What was known stays when that
    /// cannot be used.
    pub(super) fn answered(
        &mut self,
        place: &Place,
        found: Result<Option<Fresh>, Trouble>,
    ) -> Result<(), Trouble> {
        let now = crate::util::now();
        let Some(shelves) = &mut self.market.shelves else {
            return Ok(());
        };
        let taken = match &found {
            Ok(Some(fresh)) => shelves.take(place, fresh, now),
            Ok(None) => {
                shelves.note(place, true, now);
                Ok(())
            }
            Err(why) => Err(why.clone()),
        };
        if taken.is_err() {
            shelves.note(place, false, now);
        }
        let shop = self.market.shop(place);
        shop.asking = false;
        shop.trouble = taken.as_ref().err().cloned();
        if let (Ok(()), Ok(Some(fresh))) = (&taken, found) {
            (shop.list, shop.etag) = (Some(fresh.list), fresh.kept.etag);
        }
        taken
    }

    /// Adds a repository the user named, whose list was just fetched.
    pub(super) fn add_repository(&mut self, place: &Place, fresh: Fresh) {
        let now = crate::util::now();
        let Some(shelves) = &mut self.market.shelves else {
            return;
        };
        if let Err(why) = shelves.take(place, &fresh, now) {
            return self.trouble(&why);
        }
        let shop = self.market.shop(place);
        *shop = Shop {
            number: shop.number,
            list: Some(fresh.list),
            etag: fresh.kept.etag,
            loaded: true,
            ..Shop::default()
        };
        self.show_market();
    }

    /// The user takes a repository from the list. What came from it stays.
    pub fn remove_repository(&mut self, place: &Place) {
        if let Some(shelves) = &mut self.market.shelves {
            shelves.remove(place);
        }
        self.market.shops.remove(&place.key());
        self.forget_updates_from(place);
        self.drop_what_waits_from(place);
        self.list_again();
    }

    /// Fetches a plugin of a repository, and shows the user what it asks for.
    pub fn install_listed(&mut self, place: &Place, id: &str) {
        let Some((wanted, Some(list))) = self.wanted(place) else {
            return;
        };
        let shop = self.market.shop(place);
        if let Some(None) = shop.items.insert(id.to_owned(), None) {
            return;
        }
        let (of, plugin) = (place.clone(), id.to_owned());
        let number = self.market.number(place);
        let started = {
            let id = id.to_owned();
            self.request(
                move |repositories| repositories.fetch_listed(&wanted, &list, &id),
                move |files, found| {
                    // The user took the repository from the list meanwhile.
                    if number != files.market.number(&of) {
                        return;
                    }
                    let shop = files.market.shop(&of);
                    shop.items.remove(&plugin);
                    match found {
                        Ok(candidate) => files.consider(candidate),
                        Err(why) => {
                            shop.items.insert(plugin, Some(why));
                        }
                    }
                },
            )
        };
        if !started {
            self.market.shop(place).items.remove(id);
        }
        self.list_again();
    }

    /// What the page shows of the repositories. Their plugins are known once
    /// the user opened that part, or looked for newer versions.
    pub(super) fn groups(&self, store: &Store) -> Arc<Vec<Group>> {
        let all = self.market.shelves.iter().flat_map(Shelves::all);
        Arc::new(all.map(|known| self.group(store, known)).collect())
    }

    fn group(&self, store: &Store, known: &Repository) -> Group {
        let official = known.place.is_official();
        let origin = if official {
            Origin::Official
        } else {
            Origin::GitHub(known.place.clone())
        };
        let shop = self.market.shops.get(&known.place.key());
        let list = shop.and_then(|shop| shop.list.as_ref());
        // What comes inside this Parlo is offered once, where that is.
        let carried = store.offers();
        let shown = |plugin: &&Listed| {
            !store.is_built_in(&plugin.id, &origin)
                && !(official && carried.iter().any(|offer| offer.id == plugin.id))
        };
        let plugins = list.iter().flat_map(|list| &list.plugins).filter(shown);
        let items = plugins.map(|plugin| {
            let asked = shop.and_then(|shop| shop.items.get(&plugin.id));
            let mut entries = store.entries().filter(|entry| entry.removing.is_none());
            let have = match entries.find(|entry| entry.id == plugin.id) {
                Some(entry) if entry.origin == origin => Have::Yes,
                _ if matches!(asked, Some(None)) => Have::Coming,
                Some(_) => Have::Another,
                None => Have::Not,
            };
            Item {
                id: plugin.id.clone(),
                titles: plugin.titles.clone(),
                icon: plugin.icon.clone(),
                experimental: plugin.experimental,
                version: plugin.installs().cloned(),
                have,
                trouble: asked.cloned().flatten(),
            }
        });
        Group {
            place: known.place.clone(),
            official,
            name: known.name.clone(),
            signed: list.is_some_and(|list| matches!(list.standing, Standing::Signed(_))),
            not_ready: official && !self.updates.has_official(),
            seen: known.seen.filter(|_| list.is_some()),
            looking: shop.is_some_and(|shop| shop.asking),
            trouble: shop.and_then(|shop| shop.trouble.clone()),
            items: items.collect(),
        }
    }
}
