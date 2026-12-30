//! What the files' thread does of an adoption: it has the app's database, the
//! copied settings, and time to wait for the keyring.

use std::path::PathBuf;

use super::super::super::data;
use super::super::super::install::registry::Origin;
use super::super::super::install::starts_at_once;
use super::super::super::legacy::app::{self, Access, Old, State};
use super::super::super::legacy::archive::{self, Page};
use super::super::super::legacy::{self, Item, jobs, snapshot};
use super::super::super::manifest::{Manifest, Setting};
use super::super::super::types::{Error, Label, ReadyReason, code};
use super::super::{News, read};
use super::Files;
use crate::llm_providers::ProviderId;

impl Files {
    fn legacy_folder(&self) -> PathBuf {
        self.folder.clone()
    }

    fn providers(&self) -> Vec<crate::llm_providers::Provider> {
        self.shared
            .upgrade()
            .map(|shared| read(&shared.providers).clone())
            .unwrap_or_default()
    }

    /// What an official plugin that is new here takes over, for the user to
    /// read before they allow it.
    pub(super) fn legacy_brings(&mut self, manifest: &Manifest, origin: &Origin) -> Vec<Label> {
        let plugin = manifest.id.as_str();
        let Some(feature) = legacy::left_to(plugin).filter(|_| *origin == Origin::Official) else {
            return Vec::new();
        };
        let mut old = app::in_the_file(&self.legacy_folder(), plugin);
        if let Ok(Some(app)) = self.app(false)
            && let Ok((kept, state)) = app::read(app, plugin)
        {
            if state != State::Waiting {
                return Vec::new();
            }
            if !kept.app.is_null() {
                old.app = kept.app;
            }
            old.accounts.extend(kept.accounts);
        }
        let accounts = self
            .shared
            .upgrade()
            .map(|shared| {
                let accounts = read(&shared.accounts);
                let ids = accounts.iter().map(|account| account.account.clone());
                ids.collect::<Vec<String>>()
            })
            .unwrap_or_default();
        let (mut messages, mut chats) = (0, 0);
        for account in accounts {
            // One that is not open yet is only not counted.
            if self.open_reader(&account).is_ok()
                && let Some(reader) = self.readers.get(&account)
                && let Ok(counts) = archive::counts(reader, feature)
            {
                messages += counts.0;
                chats += counts.1;
            }
        }
        let mut brings = app::brings(
            feature,
            &old,
            starts_at_once(manifest),
            &self.providers(),
            messages,
            chats,
        );
        if !brings.is_empty() && snapshot::is_newer(&self.legacy_folder(), plugin) {
            brings.push("These are the settings from when this Parlo first started. What an older Parlo changed in them since does not come along.".into());
        }
        brings
    }

    /// What waits to be sent in the feature a plugin takes the place of, told to
    /// the user, and whether they may cancel it.
    pub(super) fn legacy_waiting(&mut self, plugin: &str, origin: &Origin) -> (Vec<Label>, bool) {
        if plugin != jobs::PLUGIN
            || *origin != Origin::Official
            || legacy::left_to(plugin).is_none()
        {
            return Default::default();
        }
        // What came since it was allowed goes on whatever the answer is.
        if let Ok(Some(app)) = self.app(false)
            && !matches!(app::read(app, plugin), Ok((_, State::Waiting)))
        {
            return Default::default();
        }
        let Some(shared) = self.shared.upgrade() else {
            return Default::default();
        };
        let accounts: Vec<String> = read(&shared.accounts)
            .iter()
            .map(|account| account.account.clone())
            .collect();
        let (mut all, mut unread) = (jobs::Waiting::default(), false);
        for account in accounts {
            let found = self.open_reader(&account).ok().and_then(|()| {
                let reader = self.readers.get(&account)?;
                jobs::waiting(reader, shared.now_ms()).ok()
            });
            match found {
                Some(found) => {
                    all.go += found.go;
                    all.locked += found.locked;
                    all.old += found.old;
                }
                None => unread = true,
            }
        }
        (jobs::told(all, unread), all.go > 0 || unread)
    }

    /// Writes the settings a plugin takes over, before it is on, and says which
    /// `ready` it is owed: until it filed the rest, one at every start. That is
    /// not `enabled`, which says that the plugin was off.
    pub(super) fn adopt_legacy(
        &mut self,
        plugin: &str,
        declared: &[Setting],
        access: Access,
        owed: Option<ReadyReason>,
    ) -> Option<ReadyReason> {
        let entry = self.store.as_ref().and_then(|store| {
            store
                .entries()
                .find(|entry| entry.id == plugin && entry.origin == Origin::Official)
        });
        let (official, drop_waiting) = (
            entry.is_some(),
            entry.is_some_and(|entry| entry.drop_waiting),
        );
        let Some(shared) = self.shared.upgrade() else {
            return owed;
        };
        // One of the same id from elsewhere may take the place of an official
        // one that was not done.
        shared.legacy_over(plugin);
        let Some(feature) = legacy::left_to(plugin).filter(|_| official) else {
            return owed;
        };
        let adopted = self.take_over(feature, declared, &access);
        let again = self.unadopted.contains(plugin);
        match adopted {
            Ok(None) => {
                self.unadopted.remove(plugin);
                owed
            }
            Ok(Some((old, late))) => {
                self.unadopted.remove(plugin);
                self.read_app_settings();
                shared.legacy_due(feature, old, access, drop_waiting, late);
                match late {
                    true => owed,
                    false => owed.or(Some(ReadyReason::Restarted)),
                }
            }
            // It was said.
            Err(_) if again => owed,
            Err(error) => {
                self.unadopted.insert(plugin.to_owned());
                let text = format!(
                    "The settings from before this was a plugin could not be taken over ({}). They are still there, and the next start tries again.",
                    error.code
                );
                shared.log(plugin, "parlo", &text);
                shared.set_unsure(plugin, true);
                shared.not_taken_over(feature);
                owed
            }
        }
    }

    /// Tries again what could not be taken over, for the plugins that run.
    pub(in crate::plugins) fn adopt_the_rest(&mut self) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        for plugin in self.unadopted.clone() {
            let Some(live) = shared.live(&plugin) else {
                continue;
            };
            let access = Access::of(&live.grant());
            let ready = self.adopt_legacy(&plugin, &live.manifest.settings, access, None);
            if self.is_unadopted(&plugin) {
                continue;
            }
            shared.set_unsure(&plugin, false);
            if ready.is_some() {
                self.ready_again(&plugin);
            }
        }
    }

    pub(in crate::plugins) fn is_unadopted(&self, plugin: &str) -> bool {
        self.unadopted.contains(plugin)
    }

    /// There is more for a plugin that runs already: it is told as at a start.
    pub(in super::super) fn ready_again(&mut self, plugin: &str) {
        self.owe_restarted(plugin);
        if let Some(shared) = self.shared.upgrade() {
            shared.set_unready(plugin, true);
            shared.engine.ready_again(plugin);
        }
    }

    /// None once there is nothing left to take over. Else what there was, and
    /// whether the plugin filed all of it before: then an account may still have
    /// what an older Parlo left there since.
    fn take_over(
        &mut self,
        feature: &'static legacy::Feature,
        declared: &[Setting],
        access: &Access,
    ) -> Result<Option<(Old, bool)>, Error> {
        let (folder, providers) = (self.legacy_folder(), self.providers());
        let shared = self.shared.upgrade();
        let keyring = shared.ok_or_else(|| Error::new(code::UNAVAILABLE, "Parlo ends"))?;
        let keyring = keyring.keyring();
        let database = self.writable()?;
        app::move_in(database, &folder)?;
        // Once: afterwards the user may have another one.
        if app::read(database, feature.plugin)?.1 == State::Waiting
            && let Some(door) = &feature.door
            && let Some(saved) = app::old_token(&*keyring, door.token)?
        {
            let brought = self.bring_token(feature.plugin, door.listener, &saved);
            brought.map_err(|why| Error::new(code::KEYRING_UNAVAILABLE, why).retryable())?;
        }
        let database = self.writable()?;
        let new = app::adopt(database, feature, declared, &providers, &*keyring)?;
        if app::may_see_more(database, feature.plugin, access)? {
            app::set_state(database, feature.plugin, State::Written)?;
        }
        let (old, state) = app::read(database, feature.plugin)?;
        if matches!(state, State::Partly | State::Finished)
            && legacy::DROPS
            && let Err(error) = app::clean(database, feature)
        {
            log::warn!("an old key is still in the keyring: {error}");
        }
        if !new.is_empty() {
            self.tell(News::Providers(new));
        }
        let late =
            feature.plugin == jobs::PLUGIN && matches!(state, State::Partly | State::Finished);
        Ok((late || state == State::Written).then_some((old, late)))
    }

    pub(in super::super) fn legacy_page(
        &mut self,
        plugin: &str,
        account: &str,
        item: &Item,
        after: i64,
        allowed: impl Fn(&str) -> bool,
    ) -> Result<Page, Error> {
        self.open_reader(account)?;
        let Some(reader) = self.readers.get(account) else {
            return Ok(Page::default());
        };
        let page = archive::page(reader, account, plugin, item, after, allowed);
        page.map_err(|error| data::Error::from(error).into())
    }

    /// Every account is done with.
    pub(in super::super) fn legacy_finished(
        &mut self,
        plugin: &str,
        partly: bool,
        access: &Access,
    ) -> Result<(), Error> {
        Ok(app::finish(self.writable()?, plugin, partly, access)?)
    }

    /// The user let a plugin see more: what it was not handed before is offered
    /// now, by starting it again.
    pub(super) fn offer_again(&mut self, id: &str) {
        let Some(live) = self.shared.upgrade().and_then(|shared| shared.live(id)) else {
            return;
        };
        let access = Access::of(&live.grant());
        let more = match self.app(false) {
            Ok(Some(app)) if legacy::left_to(id).is_some() => {
                app::may_see_more(app, id, &access).unwrap_or(false)
            }
            _ => false,
        };
        if more {
            self.start_again(id);
        }
    }

    /// The user deleted a provider that was made here.
    pub(in super::super::super) fn provider_deleted(&mut self, id: &ProviderId) {
        if let Ok(Some(app)) = self.app(false)
            && let Err(error) = app::drop_made(app, id)
        {
            log::warn!("a provider may come back at the next start: {error}");
        }
    }

    /// Accounts that were unlinked while no plugin was on.
    pub(super) fn forget_gone(&mut self) {
        let folder = self.legacy_folder();
        let gone = snapshot::read(&folder).ok().flatten();
        for account in gone.into_iter().flat_map(|snapshot| snapshot.gone) {
            self.forget_legacy(&account);
        }
    }

    pub(in super::super) fn forget_legacy(&mut self, account: &str) {
        let folder = self.legacy_folder();
        snapshot::forget_account(&folder, account);
        let forgotten = match self.app(false) {
            Ok(Some(app)) => app::forget_account(app, account).map_err(Error::from),
            Ok(None) => Ok(()),
            Err(error) => Err(error),
        };
        match forgotten {
            Ok(()) => snapshot::is_gone(&folder, account),
            Err(error) => {
                log::warn!("could not forget the old settings of an account's chats: {error}");
            }
        }
    }
}
