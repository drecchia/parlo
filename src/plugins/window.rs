//! The window's side of plugins: takes in what the host's threads told it,
//! and draws at the anchors.
//!
//! The bubbles and menus reach the trees through egui's memory rather than
//! fields of upstream's `View`, which upstream builds in more and more places.

mod calls;
mod places;

pub(crate) use calls::{listening_mark, listens, of_history, on_a_call, sound_ended};
pub(in crate::plugins) use places::{EVERYWHERE, composed};
pub(crate) use places::{
    Timeline, add_names, badge, badge_tip, is_name, may_name, name_note, takes_names, timeline,
    toast_click, toast_opens,
};

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::authorize::{Place, Thing};
use super::condition::{self, At, Facts, effective};
use super::content;
use super::data::trees::Fingerprint;
use super::engine::{Kind, Toast};
use super::exits::choices;
use super::host::files::{Listing, OpenDatabases, Question, Wasm};
use super::host::gate::Op;
use super::host::{Live, News, Shared, StandsFor, cut, shown};
use super::install::{self, bundled::Bundle};
use super::legacy::snapshot;
use super::manifest::{self, SettingScope, SettingType};
use super::text::fork_tr;
use super::types::{
    self, AccountState, Arg, CallRef, ChatRef, Content, Destination, Label, MessageRef, Needed,
    Node, Tone, UiAction, UiKey,
};
use super::ui::Anchor;
use super::ui::draw::{self, BandView, Interaction, Lookup, Setting, SettingValue, Used};
use super::ui::keeper::{Ask, Keeper, in_chat};
use super::ui::tree::Drawing;
use crate::app::App;
use crate::backend::{Command, LinkStatus, Waker};
use crate::i18n::{Locale, gettext};
use crate::llm_providers;
use crate::markup::Mention;
use crate::model::{AccountId, Action, Chat, Message};
use crate::theme::{self, Palette};
use crate::transcript;
use crate::ui::focus::{Stop, TabStop as _};
use crate::ui::mirror;

/// The window's plugins. `Default` has none and does nothing, as in tests and
/// demos.
#[derive(Default)]
pub struct Plugins {
    places: Option<Places>,
    /// Settings > Providers when Parlo started, for a host that starts before
    /// the first frame tells it.
    providers: Vec<llm_providers::Provider>,
    desk: Option<Arc<Desk>>,
    /// The accounts the host was told of, and whether their workers answer
    /// plugins.
    accounts: Vec<AccountId>,
    told: Told,
    attached: Vec<AccountId>,
    pub(crate) listing: Listing,
    /// Features that are plugins now, each its plugin and its name, until the
    /// user is told: the list knows what they are called.
    pub(crate) paused: Vec<(&'static str, &'static str)>,
    pub(crate) question: Option<Box<Question>>,
    /// The end of the log the user looks at, and whose it is.
    pub(crate) log: Option<(String, String)>,
    pub(crate) held: super::card::Held,
    /// The notices on screen that open a chat, by their text.
    toasts: Vec<(String, ChatRef)>,
    pub(crate) forward: super::forward::dialog::Picked,
    /// The setting being changed. Its plugin hears of it once that ends.
    edited: Option<Edited>,
    /// The providers made in this run for keys a feature had of its own. One
    /// the user deletes must not be made again.
    made: Vec<llm_providers::ProviderId>,
    /// The dialog that was drawn last, and how many there were.
    dialog: Option<(String, UiKey)>,
    dialogs: u64,
    /// What an `AudioPlayer` plays.
    sound: Option<calls::Playing>,
    /// The switch that has a plugin listen to calls, waiting for the user to
    /// have read what that means.
    notice: Option<calls::Notice>,
    /// The plugin whose notice was declined, until it is off.
    notice_refused: Option<String>,
}

struct Edited {
    /// The control's.
    id: egui::Id,
    plugin: String,
    key: String,
    chat: Option<ChatRef>,
    /// Of a list, the one a field of was changed.
    item: Option<String>,
    /// It is changed at once, not bit by bit.
    done: bool,
}

/// What the workers in `attached` were told.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Told {
    #[default]
    Nothing,
    /// Whether a plugin is on is being read.
    Expect,
    Attach,
}

/// Where plugins keep things, and what wakes the window.
struct Places {
    state: PathBuf,
    cache: PathBuf,
    /// All that is Parlo's own: no program is run from there.
    own: Vec<PathBuf>,
    waker: Waker,
}

impl Places {
    fn of(dirs: &crate::paths::AppDirs, waker: &Waker) -> Self {
        Self {
            state: dirs.state.clone(),
            cache: dirs.cache.clone(),
            own: vec![
                dirs.config.clone(),
                dirs.state.clone(),
                dirs.cache.clone(),
                dirs.runtime.clone(),
            ],
            waker: waker.clone(),
        }
    }

    fn start(&self) -> Arc<Shared> {
        let folder = self.state.join("plugins");
        if let Err(error) = std::fs::create_dir_all(folder.join("development")) {
            // Only whoever develops a plugin misses it.
            log::warn!("could not make the plugins' folder: {error}");
        }
        let shared = Shared::new(
            folder,
            self.state.join("logs").join("plugins"),
            Box::new(InState(self.state.clone())),
            Arc::new(Wasm::new(self.cache.join("plugins"))),
            self.waker.clone(),
        );
        shared.set_own_folders(self.own.clone());
        shared.files().carry(Bundle::of_this_parlo());
        shared
    }
}

/// The host for a command: the same plugins, and no window.
pub(super) fn start_without_window(dirs: &crate::paths::AppDirs, waker: &Waker) -> Arc<Shared> {
    Places::of(dirs, waker).start()
}

/// How a plugin knows the state of an account, and why it is so.
pub(super) fn state_of(link: &LinkStatus) -> (AccountState, Option<String>) {
    let (state, reason) = match link {
        LinkStatus::Starting => (AccountState::Starting, None),
        LinkStatus::Unlinked { .. } => (AccountState::NeedsLinking, None),
        LinkStatus::Connecting => (AccountState::Connecting, None),
        LinkStatus::Connected => (AccountState::Connected, None),
        LinkStatus::Disconnected { reason } => (AccountState::Disconnected, Some(reason)),
        LinkStatus::LoggedOut => (AccountState::LoggedOut, None),
        LinkStatus::Failed(reason) | LinkStatus::KeyLost(reason) => {
            (AccountState::Failed, Some(reason))
        }
    };
    (state, reason.cloned())
}

/// The plugin, the anchor and the key as JSON.
type Missing = (String, String, String);

/// What the drawing needs, shared with egui's memory.
pub(super) struct Desk {
    pub(super) shared: Arc<Shared>,
    keeper: Mutex<Keeper>,
    /// What is on screen without the tree a plugin offered to draw when asked,
    /// since when, and when it was last seen.
    missing: Mutex<BTreeMap<Missing, (Instant, Instant)>>,
    /// What plugins are to be asked for, and the account it is of.
    needed: Mutex<Vec<(Arc<str>, String, Needed)>>,
    /// The calls the messages on screen stand for: account, chat and message.
    calls: Mutex<HashMap<(String, String, String), String>>,
    /// The call on screen, by its number there.
    call: Mutex<Option<(u64, CallRef)>>,
    /// The player whose sound is on.
    sound: Mutex<Option<(String, draw::Heard)>>,
}

impl Desk {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            keeper: Mutex::default(),
            missing: Mutex::default(),
            needed: Mutex::default(),
            calls: Mutex::default(),
            call: Mutex::default(),
            sound: Mutex::default(),
        }
    }

    /// The places every plugin offers to forward to.
    pub(super) fn destinations(&self) -> Vec<(String, Destination)> {
        let keeper = lock(&self.keeper);
        let rows = keeper.destinations();
        rows.map(|(plugin, row)| (plugin.to_owned(), row.clone()))
            .collect()
    }

    /// Takes in what changes the trees, and gives back any other news.
    pub(super) fn take_in(&self, news: News) -> Option<News> {
        let keeper = &mut *self.keeper.lock().unwrap_or_else(PoisonError::into_inner);
        let refused = match news {
            News::Enabled { plugin, name } => {
                keeper.enable(&plugin, &name);
                Ok(())
            }
            News::Disabled { plugin } => {
                keeper.disable(&plugin);
                Ok(())
            }
            News::Set {
                plugin,
                anchor,
                key,
                drawing,
                keep,
                content,
            } => keeper.set(&plugin, anchor, key, drawing, keep, content),
            News::Loaded {
                plugin,
                anchor,
                key,
                drawing,
                content,
            } => keeper.load(&plugin, anchor, key, drawing, content),
            News::Refresh {
                plugin,
                anchor,
                chat,
            } => {
                keeper.refresh(&plugin, anchor, chat.as_ref());
                Ok(())
            }
            News::Trapped { plugin } => {
                keeper.trapped(&plugin);
                Ok(())
            }
            News::Calls { account, calls } => {
                let mut known = lock(&self.calls);
                for StandsFor { chat, entry, call } in calls {
                    // One that is retired stands for nothing any more.
                    known.retain(|(of, _, _), other| *of != account || *other != call);
                    known.insert((account.clone(), chat, entry), call);
                }
                Ok(())
            }
            News::CallUp { generation, call } => {
                *lock(&self.call) = Some((generation, call));
                Ok(())
            }
            News::ChatGone(gone) => {
                keeper.forget(|_, key| in_chat(key, &gone));
                Ok(())
            }
            News::ChatCleared(gone) => {
                // The mark says that a setting of the chat is on, and that stays.
                keeper.forget(|anchor, key| anchor != Anchor::ChatBadge && in_chat(key, &gone));
                Ok(())
            }
            News::ChatMerged { from, to } => {
                keeper.rekey(&from, &to);
                Ok(())
            }
            News::AccountGone(gone) => {
                keeper.forget(|_, key| match key {
                    UiKey::Message(key) => key.account == gone,
                    UiKey::Ticket(key) => key.account == gone,
                    UiKey::Item(key) => key.account == gone,
                    UiKey::Call(key) => key.account == gone,
                    UiKey::Chat(key) => key.account == gone,
                    UiKey::Default(_) => false,
                });
                Ok(())
            }
            other => return Some(other),
        };
        // It was checked where it came from; a message can still have gone.
        if let Err(error) = refused {
            log::debug!("a plugin's tree was not kept: {}", error.code);
        }
        None
    }
}

/// The desk as the bubbles and menus of a frame find it.
#[derive(Clone)]
pub(super) struct Offer {
    desk: Arc<Desk>,
    account: Arc<str>,
    palette: Palette,
}

/// What a control asks for when it is used.
pub(super) enum Carried {
    /// The worker of this account does it.
    Worker(String, Op),
    /// Any worker does it: it is about no chat.
    Anyone(Op),
    /// It is done, or cannot be.
    Done,
    OpenSettings,
}

pub(super) fn carry(shared: &Shared, used: Interaction) -> Carried {
    let Interaction {
        plugin,
        anchor,
        key,
        action,
        shown,
    } = used;
    let (account, chat) = match &key {
        UiKey::Message(message) => (message.account.clone(), message.chat.clone()),
        UiKey::Chat(chat) => (chat.account.clone(), chat.chat.clone()),
        UiKey::Ticket(ticket) => (ticket.account.clone(), ticket.chat.clone()),
        UiKey::Item(item) => (item.account.clone(), item.chat.clone()),
        UiKey::Call(call) => (call.account.clone(), call.chat.clone()),
        UiKey::Default(_) => (String::new(), String::new()),
    };
    let of_no_chat = matches!(key, UiKey::Default(_));
    let (action, values) = match action {
        Used::Submit(action, values) => (Used::Action(action), values),
        action => (action, BTreeMap::new()),
    };
    let op = match action {
        Used::Action(action) => Op::Act {
            plugin,
            action: UiAction {
                anchor: anchor.literal().to_owned(),
                key,
                action,
                values,
            },
            shown,
        },
        Used::Set { setting, on } => {
            let of_app = shared.live(&plugin).is_some_and(|live| {
                live.manifest
                    .settings
                    .iter()
                    .any(|known| known.key == setting && known.scope == SettingScope::App)
            });
            if of_app {
                shared
                    .files()
                    .run(move |files| files.set_setting(&plugin, &setting, on.into()));
                return Carried::Done;
            }
            if of_no_chat {
                return Carried::Done;
            }
            Op::SetSetting {
                plugin,
                key: setting,
                chat,
                value: on.into(),
                reply: None,
            }
        }
        Used::Mark { .. } if of_no_chat => return Carried::Done,
        Used::Mark { setting, item, on } => Op::Mark {
            plugin,
            key: setting,
            chat,
            item: Some(item),
            on,
        },
        Used::OpenSetting(_) => return Carried::OpenSettings,
        // Taken apart above, and played by the window.
        Used::Submit(..) | Used::Sound { .. } => return Carried::Done,
    };
    if of_no_chat {
        return Carried::Anyone(op);
    }
    Carried::Worker(account, op)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn slot() -> egui::Id {
    egui::Id::unique("parlo-plugins")
}

fn offered(ctx: &egui::Context) -> Option<Offer> {
    ctx.data(|data| data.get_temp(slot()))
}

struct InState(PathBuf);

impl OpenDatabases for InState {
    fn app(&self, create: bool) -> anyhow::Result<Option<rusqlite::Connection>> {
        let path = self.0.join("plugins").join("data.db");
        if !create && !path.exists() {
            return Ok(None);
        }
        crate::archive::plugins::plugin_app_data(&path).map(Some)
    }

    fn account(&self, account: &str) -> anyhow::Result<rusqlite::Connection> {
        let account =
            AccountId::parse(account).ok_or_else(|| anyhow::anyhow!("there is no such account"))?;
        let archive = self
            .0
            .join("accounts")
            .join(account.as_str())
            .join("archive.db");
        crate::archive::plugins::plugin_reader(&archive)
    }
}

impl Plugins {
    pub(super) fn desk(&self) -> Option<&Desk> {
        self.desk.as_deref()
    }

    pub(crate) fn host(&self) -> Option<&Arc<Shared>> {
        self.desk.as_ref().map(|desk| &desk.shared)
    }

    /// The host, started for a user who has no plugin yet.
    pub(crate) fn host_or_start(&mut self) -> Option<Arc<Shared>> {
        if self.desk.is_none() {
            let places = self.places.as_ref()?;
            let shared = places.start();
            super::audio::serve(&shared);
            self.adopt(shared);
        }
        self.host().cloned()
    }

    /// The user changed a setting with the control `id`, perhaps not for the
    /// last time.
    pub(crate) fn setting_edited(
        &mut self,
        id: egui::Id,
        setting: &super::manifest::Setting,
        live: &super::host::Live,
        chat: Option<ChatRef>,
    ) {
        self.edited_is(Edited {
            id,
            plugin: live.id.clone(),
            key: setting.key.clone(),
            chat,
            item: None,
            done: !matches!(setting.kind, SettingType::String | SettingType::Integer),
        });
    }

    /// The same for a field of an item of a list.
    pub(crate) fn item_edited(
        &mut self,
        id: egui::Id,
        list: &manifest::Setting,
        field: &manifest::Setting,
        live: &super::host::Live,
        item: &str,
    ) {
        self.edited_is(Edited {
            id,
            plugin: live.id.clone(),
            key: list.key.clone(),
            chat: None,
            item: Some(item.to_owned()),
            done: !matches!(field.kind, SettingType::String | SettingType::Integer),
        });
    }

    fn edited_is(&mut self, edited: Edited) {
        let another = self.edited.as_ref().is_some_and(|before| {
            before.plugin != edited.plugin
                || before.key != edited.key
                || before.chat != edited.chat
                || before.item != edited.item
        });
        if another {
            self.end_edit();
        }
        self.edited = Some(edited);
    }

    /// Tells the plugin of a changed setting, now that its control was left.
    fn settle_edit(&mut self, ctx: &egui::Context) {
        let Some(edited) = &self.edited else { return };
        let control = ctx.data(|data| data.get_temp::<egui::Id>(edited.id.with("control")));
        let going_on = [Some(edited.id), control]
            .into_iter()
            .flatten()
            .any(|id| ctx.memory(|memory| memory.has_focus(id)) || ctx.is_being_dragged(id));
        if edited.done || !going_on {
            self.end_edit();
        }
    }

    fn end_edit(&mut self) {
        if let (Some(edited), Some(shared)) = (self.edited.take(), self.host()) {
            shared.setting_changed(edited.plugin, edited.key, edited.chat, edited.item);
        }
    }

    /// Drops what was drawn for sends that are held no more.
    pub(super) fn forget_tickets(&self, gone: &[String]) {
        if let (Some(desk), false) = (&self.desk, gone.is_empty()) {
            lock(&desk.keeper)
                .forget(|_, key| matches!(key, UiKey::Ticket(key) if gone.contains(&key.ticket)));
        }
    }

    #[cfg(test)]
    pub(crate) fn draws_at(&self, anchor: Anchor) -> bool {
        self.desk.as_ref().is_some_and(|desk| {
            desk.keeper
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .draws_at(anchor)
        })
    }

    /// Whether plugins can be used here at all.
    pub(crate) fn available(&self) -> bool {
        self.places.is_some() || self.desk.is_some()
    }

    /// A host whose files are never read: that would replace what a demo made
    /// up.
    #[cfg(any(test, feature = "demo"))]
    pub(super) fn demo_host(&mut self) -> Arc<Shared> {
        let nowhere = std::env::temp_dir().join("zapfast-demo-plugins");
        let shared = Shared::new(
            nowhere.clone(),
            nowhere.join("logs"),
            Box::new(InState(nowhere.clone())),
            Arc::new(Wasm::new(nowhere.join("compiled"))),
            Waker::default(),
        );
        self.desk = Some(Arc::new(Desk::new(Arc::clone(&shared))));
        shared
    }

    pub(crate) fn adopt(&mut self, shared: Arc<Shared>) {
        shared.set_providers(&self.providers);
        // The files are read with the first job.
        shared.files().run(|_| {});
        self.desk = Some(Arc::new(Desk::new(shared)));
    }
}

/// The sentence for this many features that are plugins now.
pub(super) fn now_plugins(count: usize) -> &'static str {
    if count == 1 {
        "Now a plugin, and off until you allow it on the Plugins page: {names}. It takes over the settings of today."
    } else {
        "Now plugins, and off until you allow them on the Plugins page: {names}. They take over the settings of today."
    }
}

impl App {
    /// Starts the plugins the user has, if any.
    pub(crate) fn start_plugins(&mut self, waker: &Waker) {
        self.plugins.places = Some(Places::of(&self.dirs, waker));
        // The page makes the folder for whoever only looks.
        self.plugins.providers = llm_providers::list(&self.settings).to_vec();
        let folder = self.dirs.state.join("plugins");
        self.plugins.paused = snapshot::paused(&folder, |id| install::is_installed(&folder, id));
        if (install::is_used(&folder) || snapshot::waits(&folder))
            && let Some(shared) = self.plugins.host_or_start()
        {
            // At once: what arrived meanwhile comes with the connection.
            self.tell_accounts(&shared);
        } else {
            self.say_what_paused();
        }
    }

    /// What a plugin is called in the reader's language, on or off. `known` is
    /// what its author calls it, for one that is in the list no more.
    pub(crate) fn plugin_name(&self, plugin: &str, known: &str) -> String {
        if let Some(live) = self.plugins.host().and_then(|host| host.live(plugin)) {
            return live.words(self.locale, &live.name).to_owned();
        }
        let Listing { rows, offers, .. } = &self.plugins.listing;
        let rows = rows.iter().map(|row| (&row.id, &row.look.titles));
        // One that came with Parlo and was never allowed.
        let mut all = rows.chain(offers.iter().map(|offer| (&offer.id, &offer.titles)));
        let titles = all.find(|(id, _)| *id == plugin).map(|(_, titles)| titles);
        let name = titles.map_or(known, |titles| titles.name(self.locale));
        cut(name, super::host::MAX_WORDS).to_owned()
    }

    /// The same for one that is only known by what its author calls it. Two of
    /// one name keep it.
    pub(super) fn plugin_called(&self, name: &str) -> String {
        let rows = self.plugins.listing.rows.iter();
        let mut called = rows.filter(|row| row.look.titles.name == name);
        match (called.next(), called.next()) {
            (Some(row), None) => self.plugin_name(&row.id, name),
            _ => name.to_owned(),
        }
    }

    /// Tells the user, once, which features they had on are plugins now: a
    /// guard must not go in silence.
    fn say_what_paused(&mut self) {
        let paused: Vec<_> = std::mem::take(&mut self.plugins.paused)
            .into_iter()
            .map(|(plugin, name)| self.plugin_name(plugin, &fork_tr(self.locale, name)))
            .collect();
        if !paused.is_empty() {
            let text = fork_tr(self.locale, now_plugins(paused.len()));
            self.toast_error(text.replace("{names}", &paused.join(", ")));
        }
    }

    /// Takes in the plugins' news, before a frame draws them.
    pub(crate) fn tick_plugins(&mut self, ctx: &egui::Context) {
        let Some(desk) = self.plugins.desk.clone() else {
            return;
        };
        let shared = &desk.shared;
        shared.set_app_locked(self.app_lock.is_locked());
        shared.set_lock_set(self.settings.app_lock_hash.is_some());
        let mut repaint = false;
        for news in shared.take_news() {
            // What a clear kept has its stored trees still.
            repaint |= matches!(news, News::Enabled { .. } | News::ChatCleared(_));
            self.plugin_news(ctx, &desk, news);
        }
        shared.set_providers(llm_providers::list(&self.settings));
        self.plugins.made.retain(|id| {
            let there = llm_providers::find(&self.settings, id).is_some();
            if !there {
                let id = id.clone();
                shared.files().run(move |files| files.provider_deleted(&id));
            }
            there
        });
        shared.set_locale(self.locale);
        // Before the shortcuts, which would leave the chat.
        if self.plugins.dialog.is_some()
            && !self.app_lock.is_locked()
            && let Some(dialog) = shared.dialog()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            shared.close_dialog(&dialog.plugin, None);
        }
        self.plugins.settle_edit(ctx);
        self.tell_accounts(shared);
        self.follow_sound();
        if repaint {
            self.repaint_plugins();
        }
        self.ask_plugins(&desk);
        let account = self.account().id.as_str();
        if offered(ctx).is_none_or(|offer| {
            *offer.account != *account
                || !Arc::ptr_eq(&offer.desk, &desk)
                || offer.palette != self.palette
        }) {
            let offer = Offer {
                account: account.into(),
                desk,
                palette: self.palette,
            };
            ctx.data_mut(|data| data.insert_temp(slot(), offer));
        }
    }

    fn plugin_news(&mut self, ctx: &egui::Context, desk: &Desk, news: News) {
        // One that is on and cannot run still leaves texts unchecked.
        if let News::Disabled { plugin } = &news
            && !desk.shared.is_away(plugin)
        {
            self.plugins.held.plugin_off(plugin);
        }
        let came = match &news {
            News::Set {
                plugin,
                anchor: Anchor::TimelineBand,
                key: UiKey::Item(item),
                drawing: Some(Drawing::Band(tree)),
                ..
            } if !lock(&desk.keeper).has(
                plugin,
                Anchor::TimelineBand,
                &UiKey::Item(item.clone()),
            ) =>
            {
                Some((item.clone(), Arc::clone(tree), plugin.clone()))
            }
            _ => None,
        };
        let left = desk.take_in(news);
        if let Some((item, tree, plugin)) = came {
            self.row_came(&item, &tree, &plugin);
        }
        let Some(news) = left else {
            return;
        };
        match news {
            News::Toast { plugin, toast } => {
                let known = desk.shared.name_of(&plugin);
                let name = self.plugin_name(&plugin, &known);
                let text = match toast {
                    Toast::ActionLost => fork_tr(
                        self.locale,
                        "{plugin} may not have done what you asked. Try again.",
                    ),
                    Toast::Suspended(Kind::Ready) => fork_tr(
                        self.locale,
                        "{plugin} failed to start. Resume it on the Plugins page.",
                    ),
                    Toast::Suspended(_) => fork_tr(
                        self.locale,
                        "{plugin} failed too often and was paused. Resume it on the Plugins page.",
                    ),
                };
                self.toast_error(text.replace("{plugin}", &name));
            }
            News::Says {
                plugin,
                text,
                tone,
                chat,
            } => {
                let Some(live) = desk.shared.live(&plugin) else {
                    return;
                };
                // Of a chat: said by what is on screen, or not to whoever
                // stands before a locked window.
                if let Some(chat) = &chat
                    && (self.app_lock.is_locked() || self.is_looking_at(chat))
                {
                    return;
                }
                let translate =
                    |source: &str| live.translated(self.locale, source).map(str::to_owned);
                let text = label_text(self.locale, &text, &translate, MAX_SETTING);
                let text = format!("{}: {text}", live.words(self.locale, &live.name));
                if matches!(tone, Tone::Danger | Tone::Warning) {
                    self.toast_error(text);
                } else {
                    self.toast(text);
                }
                if let Some(chat) = chat {
                    self.toast_is_of(chat);
                }
            }
            News::FolderRefused => self.toast_error(fork_tr(
                self.locale,
                "Parlo's own folders, and those with passwords and keys, cannot be used here.",
            )),
            News::SaveAs { from, name, reply } => calls::save_as(self.locale, from, name, reply),
            News::OpenOutside { path, harmless } => {
                calls::open_outside(self.locale, path, harmless);
            }
            News::Copy(text) => self.actions.push(Action::CopyText(text)),
            News::CopyLine {
                account,
                message,
                reply,
            } => {
                if let Some(copied) = self.copy_line(&account, &message) {
                    let _ = reply.send(copied);
                }
            }
            News::Compose(compose) => self.compose_for_plugin(ctx, *compose),
            News::Listed(listing) => {
                self.plugins.listing = *listing;
                self.say_what_paused();
            }
            News::Providers(new) => {
                for provider in new {
                    if llm_providers::find(&self.settings, &provider.id).is_none() {
                        self.plugins.made.push(provider.id.clone());
                        llm_providers::upsert(&mut self.settings.llm_providers, provider);
                        self.mark_settings_dirty();
                    }
                }
            }
            News::Asks(question) => self.plugins.question = Some(question),
            News::Answered(number) => {
                let question = &mut self.plugins.question;
                question.take_if(|question| question.number == number);
            }
            News::Log { plugin, text } => self.plugins.log = Some((plugin, text)),
            News::Failed(why) => self.toast_error(why),
            News::Notice { source, args, bad } => {
                let args = args
                    .into_iter()
                    .map(|(name, text)| match name {
                        "plugin" => (name.to_owned(), self.plugin_called(&text)),
                        _ => (name.to_owned(), text),
                    })
                    .collect();
                let text = filled(&fork_tr(self.locale, source), &args, MAX_SETTING);
                if bad {
                    self.toast_error(text);
                } else {
                    self.toast(text);
                }
            }
            news @ (News::Held { .. } | News::GiveBack { .. } | News::Outbox { .. }) => {
                self.held_news(news);
            }
            // The trees' news were taken in.
            _ => {}
        }
    }

    /// The accounts as plugins know them.
    fn accounts_for_plugins(&self) -> Vec<types::Account> {
        let shown = &self.account().id;
        self.accounts
            .iter()
            .map(|account| {
                let (state, reason) = state_of(&account.link);
                types::Account {
                    account: account.id.0.clone(),
                    id: account.me.clone(),
                    name: account.display_label(self.locale),
                    default: account.id == *shown,
                    // Asked when a plugin wants to know.
                    open: false,
                    state,
                    reason,
                }
            })
            .collect()
    }

    /// Keeps the host's list of accounts, and has their workers answer plugins
    /// while one is on.
    pub(crate) fn tell_accounts(&mut self, shared: &Arc<Shared>) {
        let same = self.accounts.len() == self.plugins.accounts.len()
            && self
                .accounts
                .iter()
                .zip(&self.plugins.accounts)
                .all(|(account, known)| account.id == *known);
        if !same {
            let now: Vec<_> = self
                .accounts
                .iter()
                .map(|account| account.id.clone())
                .collect();
            let before = std::mem::replace(&mut self.plugins.accounts, now.clone());
            for gone in before.iter().filter(|id| !now.contains(id)) {
                shared.account_gone(gone.as_str());
            }
            self.plugins.attached.retain(|id| now.contains(id));
        }
        shared.set_accounts(self.accounts_for_plugins());
        // First: a list read between the two would look like one without
        // plugins, and what waits for it would leave unchecked.
        let is_opening = shared.is_opening();
        let tell = if shared.wants_accounts() {
            Told::Attach
        } else if is_opening {
            Told::Expect
        } else {
            Told::Nothing
        };
        if tell != self.plugins.told {
            if tell == Told::Nothing {
                for account in &self.accounts {
                    account.backend.send(Command::Plugin(Box::new(Op::Detach)));
                }
            }
            self.plugins.told = tell;
            self.plugins.attached.clear();
        }
        for account in &self.accounts {
            if self.plugins.attached.contains(&account.id) {
                continue;
            }
            self.plugins.attached.push(account.id.clone());
            let op = match tell {
                Told::Attach => Op::Attach {
                    shared: Arc::clone(shared),
                    account: account.id.0.clone(),
                },
                Told::Expect => Op::Expect {
                    shared: Arc::clone(shared),
                    account: account.id.0.clone(),
                },
                // A send may still be held from when a plugin was on.
                Told::Nothing => Op::Watch {
                    shared: Arc::clone(shared),
                    account: account.id.0.clone(),
                },
            };
            account.backend.send(Command::Plugin(Box::new(op)));
        }
    }

    /// Asks for the trees of the messages that came before their plugin was
    /// on.
    fn repaint_plugins(&self) {
        for account in &self.accounts {
            let pages: Vec<_> = account
                .conversations
                .iter()
                .filter(|(_, conversation)| !conversation.messages.is_empty())
                .map(|(chat, conversation)| {
                    let ids = conversation
                        .messages
                        .iter()
                        .map(|message| message.id.clone());
                    (chat.clone(), ids.collect())
                })
                .collect();
            // Without one too: chats have trees of their own.
            account
                .backend
                .send(Command::Plugin(Box::new(Op::Paint(pages))));
        }
    }

    /// Asks plugins for the trees that were missing on screen.
    fn ask_plugins(&self, desk: &Desk) {
        const UNSEEN: Duration = Duration::from_secs(1);
        lock(&desk.missing).retain(|_, (_, seen)| seen.elapsed() < UNSEEN);
        for (id, plugin, needed) in std::mem::take(&mut *lock(&desk.needed)) {
            if let Some(account) = self.accounts.iter().find(|account| account.id.0 == *id) {
                let op = Op::Needed { plugin, needed };
                account.backend.send(Command::Plugin(Box::new(op)));
            }
        }
    }

    /// Draws the dialog a plugin opened, over everything.
    fn show_plugin_dialog(&mut self, ctx: &egui::Context) {
        let Some(shared) = self.plugins.host().cloned() else {
            return;
        };
        shared.set_dialog_open(self.dialog.is_some());
        let Some(dialog) = shared.dialog() else {
            self.plugins.dialog = None;
            return;
        };
        let chat = match &dialog.key {
            UiKey::Chat(chat) if chat.account == self.account().id.0 => self
                .chat(&chat.chat)
                .filter(|chat| !chat.locked || self.locked_folder_open())
                .cloned(),
            _ => None,
        };
        // What it was about left the screen.
        let lost = matches!(dialog.key, UiKey::Chat(_)) && chat.is_none();
        let (Some(live), false) = (shared.live(&dialog.plugin), lost) else {
            shared.close_dialog(&dialog.plugin, None);
            self.plugins.dialog = None;
            return;
        };
        let Some(offer) = offered(ctx) else {
            return;
        };
        let known = (dialog.plugin.clone(), dialog.key.clone());
        let new = self.plugins.dialog.as_ref() != Some(&known);
        if new {
            self.plugins.dialog = Some(known);
            self.plugins.dialogs += 1;
        }
        let (palette, locale) = (self.palette, self.locale);
        let words = Words {
            offer: &offer,
            locale,
            chat: chat.as_ref(),
        };
        let title = words.text(&dialog.plugin, &dialog.title, MAX_SETTING);
        let mut close = false;
        let mut used = None;
        let shown = egui::Modal::new(egui::Id::unique("plugin-dialog"))
            .frame(
                egui::Frame::new()
                    .fill(palette.overlay)
                    .stroke(egui::Stroke::new(1.0, palette.outline))
                    .corner_radius(egui::CornerRadius::same(theme::RADIUS + 4))
                    .inner_margin(egui::Margin::same(22))
                    .shadow(palette.modal_shadow()),
            )
            .backdrop_color(palette.shadow)
            .show(ctx, |ui| {
                let window = ui.ctx().content_rect();
                let width = 440.0_f32.min((window.width() - 60.0).max(180.0));
                ui.set_width(width);
                mirror::horizontal(ui, locale.rtl(), |ui| {
                    ui.with_layout(mirror::from_end(ui, egui::Align::Center), |ui| {
                        close |= theme::icon_button(
                            ui,
                            theme::Icon::X,
                            16.0,
                            palette.secondary,
                            palette.text,
                            &gettext(locale, "Close"),
                        )
                        .clicked();
                        ui.with_layout(mirror::from_start(ui, egui::Align::Center), |ui| {
                            theme::text(ui, title.as_ref(), theme::bold(18.0), palette.text);
                        });
                    });
                });
                // Whose it is, whatever its title says.
                theme::text(
                    ui,
                    live.words(locale, &live.name),
                    theme::regular(12.5),
                    palette.secondary,
                );
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .max_height((window.height() - 160.0).max(120.0))
                    .show(ui, |ui| {
                        let view = BandView {
                            palette: &palette,
                            locale,
                            anchor: Anchor::Dialog,
                            key: &dialog.key,
                            opened: self.plugins.dialogs,
                            focus: new,
                            stop: Some(&|response| response),
                            mentions: &[],
                            copy_rows: None,
                            preview: None,
                            width: ui.available_width(),
                            lookup: &words,
                        };
                        let band = super::ui::keeper::Band {
                            plugin: &dialog.plugin,
                            name: &live.name,
                            tree: &dialog.tree,
                        };
                        used = draw::bands(ui, &view, [band].into_iter(), &mut self.actions);
                    });
            });
        if let Some(used) = used {
            self.actions.push(Action::Plugin(Box::new(used)));
        }
        if close || shown.should_close() {
            shared.close_dialog(&dialog.plugin, None);
            self.plugins.dialog = None;
        }
    }

    /// The user used a plugin's control.
    pub(crate) fn plugin_used(&mut self, used: Interaction) {
        let Some(shared) = self.plugins.host().cloned() else {
            return;
        };
        if let Used::Set { setting, on: true } = &used.action
            && let Some(live) = shared.live(&used.plugin)
            && listens(&live, setting)
            && let Some(setting) = live
                .manifest
                .settings
                .iter()
                .find(|set| set.key == *setting)
        {
            self.plugins.ask_before_listening(&live, setting);
            return;
        }
        if matches!(used.action, Used::Sound { .. }) {
            self.use_sound(&shared, used);
            return;
        }
        let plugin = used.plugin.clone();
        match carry(&shared, used) {
            Carried::Worker(id, op) => {
                if let Some(account) = self.accounts.iter().find(|account| account.id.0 == id) {
                    account.backend.send(Command::Plugin(Box::new(op)));
                }
            }
            Carried::Anyone(op) => {
                self.account().backend.send(Command::Plugin(Box::new(op)));
            }
            Carried::OpenSettings => {
                use crate::ui::settings::plugins::{At, open_page};
                open_page(self, At::Plugin(plugin));
            }
            Carried::Done => {}
        }
    }

    /// An account's folder is about to be deleted: Windows keeps one whose
    /// archive is open.
    pub(crate) fn close_plugins_of(&self, account: &AccountId) {
        if self.plugins.host().is_none() {
            // It waits for the disk, which this thread does not.
            let folder = self.dirs.state.join("plugins");
            let account = account.0.clone();
            std::thread::spawn(move || snapshot::forget_account(&folder, &account));
        }
        if let Some(shared) = self.plugins.host() {
            shared.account_gone(account.as_str());
            let account = account.0.clone();
            shared.wait_for_files(move |files| files.close_reader(&account));
        }
    }

    /// Ends the plugins, before the workers they write through.
    pub(crate) fn stop_plugins(&mut self) {
        if let Some(desk) = self.plugins.desk.take() {
            desk.shared.close();
        }
    }
}

impl Offer {
    /// Has the plugins in `asked` asked for what `ask` names, once it has been
    /// on screen for a moment without their tree. `may` says who is to be asked.
    fn want(
        &self,
        ui: &egui::Ui,
        keeper: &mut Keeper,
        asked: &[String],
        ask: &Ask<'_>,
        may: &dyn Fn(&str) -> bool,
        width: f32,
    ) {
        /// What only scrolls by is not worth a call.
        const MOMENT: Duration = Duration::from_millis(150);
        let at = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(width.max(1.0), 1.0));
        if asked.is_empty() || ui.is_sizing_pass() || !ui.is_rect_visible(at) {
            return;
        }
        for plugin in asked {
            // One whose code is not ready yet would not hear it.
            let runs = self.desk.shared.engine().status(plugin).is_some();
            if !runs || !keeper.lacks(plugin, ask) || !may(plugin) {
                continue;
            }
            let Ok(key) = serde_json::to_string(ask.key()) else {
                continue;
            };
            let what = (plugin.clone(), ask.anchor().literal().to_owned(), key);
            let now = Instant::now();
            let mut missing = lock(&self.desk.missing);
            let (since, seen) = missing.entry(what.clone()).or_insert((now, now));
            *seen = now;
            let waited = now.duration_since(*since);
            if waited < MOMENT {
                ui.ctx().request_repaint_after(MOMENT - waited);
                continue;
            }
            missing.remove(&what);
            keeper.asked(plugin, ask);
            let needed = Needed {
                anchor: what.1,
                key: ask.key().clone(),
            };
            lock(&self.desk.needed).push((Arc::clone(&self.account), plugin.clone(), needed));
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn new(desk: Arc<Desk>, account: &str) -> Self {
        Self {
            desk,
            account: account.into(),
            palette: Palette::dark(),
        }
    }

    /// What plugins draw at a place, as lines of text: one a text, a progress,
    /// a button in brackets, a field in angles, or a setting.
    pub(super) fn lines(
        &self,
        anchor: Anchor,
        key: &UiKey,
        chat: Option<&Chat>,
        message: Option<&Message>,
    ) -> Vec<String> {
        let words = Words {
            offer: self,
            locale: Locale::English,
            chat,
        };
        let mut lines = Vec::new();
        self.each_tree(anchor, key, chat, message, &mut |plugin, tree| {
            let text = |label: &Label| {
                let label = without_moments(label);
                words.text(plugin, &label, tree.room()).into_owned()
            };
            tree.visit(&mut |node| match node {
                Node::Text {
                    markup: Some(markup),
                    ..
                } => lines.push(markup.clone()),
                Node::Text { spans, .. } => {
                    let words = spans.iter().map(|span| match span.strike {
                        true => format!("~~{}~~", text(&span.text)),
                        false => text(&span.text),
                    });
                    lines.push(words.collect());
                }
                Node::Progress { label } | Node::Collapsible { label, .. } => {
                    lines.push(text(label));
                }
                Node::Button {
                    menu_only: true, ..
                } => {}
                Node::Button { label, .. } => lines.push(format!("[{}]", text(label))),
                Node::Input { label, value, .. } => {
                    lines.push(format!("<{}: {value}>", text(label)));
                }
                Node::Setting { key: setting } => {
                    if let Some(setting) = words.setting(plugin, key, setting) {
                        let value = match setting.value {
                            SettingValue::Switch(true) => "on".into(),
                            SettingValue::Switch(false) => "off".into(),
                            SettingValue::Shown(value) => value,
                            SettingValue::Items { rows, .. } => {
                                rows.iter().filter(|row| row.on).count().to_string().into()
                            }
                        };
                        lines.push(format!("{}: {value}", setting.label));
                    }
                }
                Node::MessagePreview {
                    content, caption, ..
                } => {
                    lines.push(format!("<{}>", content::kind_told(content)));
                    let is_text =
                        matches!(content, Content::Text { .. } | Content::Interactive { .. });
                    let text = content::text_told(content).filter(|_| *caption || is_text);
                    lines.extend(text.map(str::to_owned));
                }
                Node::AudioPlayer { .. } => lines.push("<audio>".into()),
                Node::List { items, empty } if items.is_empty() => lines.push(text(empty)),
                Node::Stack { .. } | Node::List { .. } | Node::Unsupported => {}
            });
        });
        lines
    }

    fn each_tree(
        &self,
        anchor: Anchor,
        key: &UiKey,
        chat: Option<&Chat>,
        message: Option<&Message>,
        visit: &mut dyn FnMut(&str, &super::ui::tree::Tree),
    ) {
        if anchor == Anchor::Dialog {
            if let Some(dialog) = self.desk.shared.dialog() {
                visit(&dialog.plugin, &dialog.tree);
            }
            return;
        }
        let allowed = |plugin: &str, own: bool| match chat {
            Some(chat) => self.draws(plugin, anchor, chat, message, own),
            None => self.may(plugin, anchor, chat, message),
        };
        let content = || message.map(|message| shown::print(&message.content));
        let ask = Ask::new(anchor, key, &allowed, &content);
        for band in self.keeper().bands(&ask) {
            visit(band.plugin, band.tree);
        }
    }

    /// What a button at a place does, with this written in the fields beside
    /// it. None when it is not there, or cannot be used.
    pub(super) fn button(
        &self,
        anchor: Anchor,
        key: &UiKey,
        chat: Option<&Chat>,
        label: &str,
        written: &BTreeMap<String, String>,
    ) -> Option<Interaction> {
        let words = Words {
            offer: self,
            locale: Locale::English,
            chat,
        };
        let mut used = None;
        self.each_tree(anchor, key, chat, None, &mut |plugin, tree| {
            let mut values = BTreeMap::new();
            let mut changed = false;
            tree.visit(&mut |node| {
                if let Node::Input { name, value, .. } = node {
                    let text = written.get(name).unwrap_or(value);
                    changed |= text != value;
                    values.insert(name.clone(), text.clone());
                }
            });
            tree.visit(&mut |node| {
                if let Node::Button {
                    label: known,
                    action,
                    if_changed,
                    menu_only: false,
                    ..
                } = node
                    && used.is_none()
                    && (changed || !if_changed)
                    && words.text(plugin, known, tree.room()) == label
                {
                    used = Some(Interaction {
                        plugin: plugin.to_owned(),
                        anchor,
                        key: match (anchor, self.desk.shared.dialog()) {
                            (Anchor::Dialog, Some(dialog)) => dialog.key,
                            _ => key.clone(),
                        },
                        action: Used::Submit(action.clone(), std::mem::take(&mut values)),
                        shown: match key {
                            UiKey::Ticket(_) => tree.readable(),
                            _ => Vec::new(),
                        },
                    });
                }
            });
        });
        used
    }

    /// Asks for what is missing at a place, as if it were on screen.
    pub(super) fn missing(
        &self,
        anchor: Anchor,
        key: &UiKey,
        chat: Option<&Chat>,
        message: Option<&Message>,
    ) -> Vec<Op> {
        let may = |plugin: &str, _: bool| self.asks(plugin, anchor, chat, message);
        let content = || message.map(|message| shown::print(&message.content));
        let ask = Ask::new(anchor, key, &may, &content);
        let mut keeper = self.keeper();
        let mut asked = self.desk.shared.asked_at(anchor);
        asked.retain(|plugin| {
            self.desk.shared.engine().status(plugin).is_some() && keeper.lacks(plugin, &ask)
        });
        asked
            .into_iter()
            .map(|plugin| {
                keeper.asked(&plugin, &ask);
                let needed = Needed {
                    anchor: anchor.literal().to_owned(),
                    key: key.clone(),
                };
                Op::Needed { plugin, needed }
            })
            .collect()
    }

    /// The plugins' rows in a message's menu, or in its chat's.
    pub(super) fn menu(&self, chat: &Chat, message: Option<&Message>) -> (draw::Rows, UiKey) {
        let (anchor, key) = match message {
            Some(message) => (Anchor::MessageMenu, self.key(chat, message)),
            None => (Anchor::ChatMenu, UiKey::Chat(self.chat(chat))),
        };
        let rows = self.rows(Locale::English, anchor, &key, chat, message);
        (rows, key)
    }

    /// Whether the plugin may draw at `anchor` for this message, or for the
    /// chat itself.
    fn may(
        &self,
        plugin: &str,
        anchor: Anchor,
        chat: Option<&Chat>,
        message: Option<&Message>,
    ) -> bool {
        self.allowed(plugin, anchor, chat).is_some_and(|live| {
            live.contributes(anchor, |when| self.holds(plugin, when, chat, message))
        })
    }

    /// Whether a plugin's tree is drawn for this message, or the chat itself.
    /// What `when` says of the message and its chat always holds. Its setting
    /// does not hide what was drawn for this very message: the user may have
    /// asked for that one.
    fn draws(
        &self,
        plugin: &str,
        anchor: Anchor,
        chat: &Chat,
        message: Option<&Message>,
        own: bool,
    ) -> bool {
        let Some(message) = message.filter(|_| own) else {
            return self.may(plugin, anchor, Some(chat), message);
        };
        let facts = shown::facts(message, shown::chat(chat).kind);
        self.allowed(plugin, anchor, Some(chat))
            .is_some_and(|live| live.contributes_for(anchor, &facts))
    }

    /// Whether a plugin is asked for what it lacks here.
    fn asks(
        &self,
        plugin: &str,
        anchor: Anchor,
        chat: Option<&Chat>,
        message: Option<&Message>,
    ) -> bool {
        self.allowed(plugin, anchor, chat)
            .is_some_and(|live| live.asks(anchor, |when| self.holds(plugin, when, chat, message)))
    }

    /// The plugin, if the user lets it draw at `anchor` in this chat.
    fn allowed(&self, plugin: &str, anchor: Anchor, chat: Option<&Chat>) -> Option<Arc<Live>> {
        let shared = &self.desk.shared;
        let live = shared.live(plugin)?;
        let place = chat.map_or(Place::App, |chat| Place::Chat {
            account: &self.account,
            chat: &chat.id,
            locked: chat.locked,
        });
        let thing = Thing::Tree(anchor.literal());
        shared.allow(&live, thing, place).is_ok().then_some(live)
    }

    fn holds(
        &self,
        plugin: &str,
        when: &super::types::When,
        chat: Option<&Chat>,
        message: Option<&Message>,
    ) -> bool {
        let kind = chat.map(|chat| shown::chat(chat).kind);
        let facts = match (message, kind) {
            (Some(message), Some(kind)) => shown::facts(message, kind),
            _ => Facts {
                chat_kind: kind,
                ..Facts::default()
            },
        };
        let shared = &self.desk.shared;
        shared.live(plugin).is_some_and(|live| {
            shared.holds(
                &live,
                when,
                &facts,
                chat.map(|chat| self.chat(chat)).as_ref(),
            )
        })
    }

    pub(super) fn chat(&self, chat: &Chat) -> ChatRef {
        ChatRef {
            account: self.account.to_string(),
            chat: chat.id.clone(),
        }
    }

    pub(super) fn message(&self, chat: &Chat, message: &Message) -> MessageRef {
        MessageRef {
            account: self.account.to_string(),
            chat: chat.id.clone(),
            id: message.id.clone(),
        }
    }

    /// What the trees of a message are kept by: the call it stands for, if it
    /// is one plugins know.
    pub(super) fn key(&self, chat: &Chat, message: &Message) -> UiKey {
        let at = self.message(chat, message);
        if matches!(message.content, crate::model::Content::Call { .. }) {
            let of = (at.account, at.chat, at.id);
            return match lock(&self.desk.calls).get(&of).cloned() {
                Some(call) => UiKey::Call(CallRef {
                    account: of.0,
                    chat: of.1,
                    call,
                }),
                None => UiKey::Message(MessageRef {
                    account: of.0,
                    chat: of.1,
                    id: of.2,
                }),
            };
        }
        UiKey::Message(at)
    }

    fn keeper(&self) -> std::sync::MutexGuard<'_, Keeper> {
        self.desk
            .keeper
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// A menu's rows for `key`, with the bands of the message it is for.
    fn rows(
        &self,
        locale: Locale,
        anchor: Anchor,
        key: &UiKey,
        chat: &Chat,
        message: Option<&Message>,
    ) -> draw::Rows {
        let keeper = self.keeper();
        let content = || message.map(|message| shown::print(&message.content));
        let items_allowed =
            |plugin: &str, own: bool| self.draws(plugin, anchor, chat, message, own);
        // As they are drawn, or the menu would lack a button of one on screen.
        let bands_allowed =
            |plugin: &str, own: bool| self.draws(plugin, Anchor::MessageBand, chat, message, own);
        let items = Ask::new(anchor, key, &items_allowed, &content);
        let bands = Ask::new(Anchor::MessageBand, key, &bands_allowed, &content);
        let holds =
            |plugin: &str, when: &super::types::When| self.holds(plugin, when, Some(chat), message);
        let words = Words {
            offer: self,
            locale,
            chat: Some(chat),
        };
        draw::rows(
            locale,
            &words,
            anchor,
            key,
            keeper.items(&items, &holds),
            message
                .is_some()
                .then(|| keeper.bands(&bands))
                .into_iter()
                .flatten(),
            &holds,
        )
    }
}

/// A plugin's words and settings, for the chat being drawn.
struct Words<'a> {
    offer: &'a Offer,
    locale: Locale,
    /// None where it is about no chat.
    chat: Option<&'a Chat>,
}

impl Words<'_> {
    /// The translation of `source`, no longer than `most`.
    fn translated(&self, plugin: &str, source: &str, most: usize) -> Option<String> {
        let live = self.offer.desk.shared.live(plugin)?;
        live.translated(self.locale, source)
            .map(|text| cut(text, most).to_owned())
    }
}

/// The label with `{moment}` for each moment: its words depend on the reader.
fn without_moments(label: &Label) -> Label {
    let Label::Key { key, args } = label else {
        return label.clone();
    };
    let args = args.iter().map(|(name, arg)| {
        let arg = match arg {
            Arg::Moment { .. } => Arg::Text("{moment}".into()),
            Arg::Label(label) => Arg::Label(without_moments(label)),
            Arg::Text(_) | Arg::Length { .. } => arg.clone(),
        };
        (name.clone(), arg)
    });
    Label::Key {
        key: key.clone(),
        args: args.collect(),
    }
}

/// A plugin's label in the reader's language, no longer than `most` bytes.
/// `translate` knows the plugin's catalog.
pub(crate) fn label_text(
    locale: Locale,
    label: &Label,
    translate: &dyn Fn(&str) -> Option<String>,
    most: usize,
) -> String {
    match label {
        Label::Text(source) => translate(source).map_or_else(
            || cut(source, most).to_owned(),
            |text| cut(&text, most).to_owned(),
        ),
        Label::Verbatim { verbatim } => cut(verbatim, most).to_owned(),
        Label::Key { key, args } => {
            let args = args
                .iter()
                .map(|(name, arg)| {
                    let text = match arg {
                        Arg::Text(text) => cut(text, most).to_owned(),
                        Arg::Moment { at, .. } => {
                            crate::util::moment_stamp(locale, at.div_euclid(1000))
                        }
                        Arg::Length { seconds } => crate::util::call_duration(*seconds),
                        Arg::Label(label) => label_text(locale, label, translate, most),
                    };
                    (name.clone(), text)
                })
                .collect();
            filled(translate(key).as_deref().unwrap_or(key), &args, most)
        }
    }
}

impl Words<'_> {
    /// The items a chat can have ticked, with those it has.
    fn items(
        &self,
        live: &Live,
        declared: &manifest::Setting,
        marks: Option<&serde_json::Value>,
    ) -> Option<SettingValue<'static>> {
        let from = declared.from.as_ref()?;
        let list = live.manifest.settings.iter().find(|one| one.key == *from)?;
        let items = self.offer.desk.shared.list_of(live, from);
        let none = serde_json::Value::Null;
        let said = |source: &str| live.words(self.locale, source).to_owned();
        Some(SettingValue::Items {
            rows: choices::rows(declared, list, &items, marks.unwrap_or(&none)),
            empty: declared.empty.as_deref().map_or_else(
                || fork_tr(self.locale, "Nothing is set up yet").into_owned(),
                said,
            ),
            unusable: declared
                .unusable
                .as_ref()
                .map(|unusable| said(&unusable.text))
                .unwrap_or_default(),
        })
    }
}

impl Lookup for Words<'_> {
    fn heard(&self, id: &str) -> draw::Heard {
        calls::heard(&self.offer.desk, id)
    }

    fn text<'a>(&'a self, plugin: &str, label: &'a Label, most: usize) -> Cow<'a, str> {
        if let Label::Verbatim { verbatim } = label {
            return cut(verbatim, most).into();
        }
        let live = self.offer.desk.shared.live(plugin);
        let translate = |source: &str| {
            let live = live.as_ref()?;
            live.translated(self.locale, source).map(str::to_owned)
        };
        label_text(self.locale, label, &translate, most).into()
    }

    fn setting<'a>(&'a self, plugin: &str, _: &UiKey, setting: &'a str) -> Option<Setting<'a>> {
        let shared = &self.offer.desk.shared;
        let live = shared.live(plugin)?;
        let declared = live
            .manifest
            .settings
            .iter()
            .find(|declared| declared.key == setting)?;
        let at = self
            .chat
            .map_or(At::App, |chat| At::Chat(Some(shown::chat(chat).kind)));
        let chat = self.chat.map(|chat| self.offer.chat(chat));
        shared.with_saved(&live, chat.as_ref(), |saved| {
            let stored = saved(setting);
            if !condition::is_shown(declared, at)
                || !condition::is_enabled(&live.manifest.settings, declared, at, saved)
                || (chat.is_some() && condition::overridden(declared, stored.app))
            {
                return None;
            }
            let value = effective(declared, stored);
            Some(Setting {
                label: self
                    .translated(plugin, &declared.label, MAX_SETTING)
                    .unwrap_or_else(|| cut(&declared.label, MAX_SETTING).to_owned())
                    .into(),
                value: match declared.kind {
                    SettingType::Choices => self.items(&live, declared, stored.chat)?,
                    SettingType::Bool => SettingValue::Switch(
                        value.and_then(serde_json::Value::as_bool) == Some(true),
                    ),
                    _ => SettingValue::Shown(match value.and_then(serde_json::Value::as_str) {
                        Some(value) => cut(value, MAX_SETTING).to_owned().into(),
                        None => fork_tr(self.locale, "Not set"),
                    }),
                },
            })
        })
    }
}

/// What a row shows of a setting's label, and of its value, in bytes.
const MAX_SETTING: usize = 512;

/// The longest name an argument of a label can have, in bytes.
const MAX_NAME: usize = 64;

/// Puts each `{name}` of `text` in once: what is put in may itself hold a
/// brace. It stops at `most` bytes, since an argument can be put in any number
/// of times.
fn filled(text: &str, args: &BTreeMap<String, String>, most: usize) -> String {
    let mut out = String::new();
    let mut rest = text;
    while out.len() < most {
        let left = most - out.len();
        let Some(open) = rest.find('{') else {
            out.push_str(cut(rest, left));
            break;
        };
        let (before, after) = rest.split_at(open);
        out.push_str(cut(before, left));
        let left = most - out.len();
        // Only as far as a name goes, or text full of braces is read over and
        // over.
        let named = cut(&after[1..], MAX_NAME).split_once('}');
        rest = match named.and_then(|(name, _)| Some((args.get(name)?, &after[name.len() + 2..]))) {
            Some((value, tail)) => {
                let fits = cut(value, left);
                out.push_str(fits);
                if fits.len() < value.len() {
                    break;
                }
                tail
            }
            None => {
                out.push_str(cut("{", left));
                &after[1..]
            }
        };
    }
    out
}

/// The plugins' bands inside a message's bubble. An album's are those of its
/// first item.
#[expect(
    clippy::too_many_arguments,
    reason = "upstream's `View` holds them, and is private to the conversation"
)]
pub(crate) fn bands(
    ui: &mut egui::Ui,
    chat: &Chat,
    message: &Message,
    palette: &Palette,
    locale: Locale,
    copy_rows: Option<&Mutex<Vec<transcript::Row>>>,
    mentions: impl FnOnce() -> Vec<Mention>,
    preview: &draw::DrawMessage<'_>,
    width: f32,
    actions: &mut Vec<Action>,
) {
    let Some(offer) = offered(ui.ctx()) else {
        return;
    };
    let asked = offer.desk.shared.asked_at(Anchor::MessageBand);
    let mut keeper = offer.keeper();
    if asked.is_empty() && !keeper.draws_at(Anchor::MessageBand) {
        return;
    }
    let key = offer.key(chat, message);
    let allowed = |plugin: &str, own: bool| {
        offer.draws(plugin, Anchor::MessageBand, chat, Some(message), own)
    };
    let content = || -> Option<Fingerprint> { Some(shown::print(&message.content)) };
    let ask = Ask::new(Anchor::MessageBand, &key, &allowed, &content);
    let may = |plugin: &str| offer.asks(plugin, Anchor::MessageBand, Some(chat), Some(message));
    offer.want(ui, &mut keeper, &asked, &ask, &may, width);
    let mut shown = keeper.bands(&ask).peekable();
    if shown.peek().is_none() {
        return;
    }
    let words = Words {
        offer: &offer,
        locale,
        chat: Some(chat),
    };
    let view = BandView {
        palette,
        locale,
        anchor: Anchor::MessageBand,
        key: &key,
        opened: 0,
        focus: false,
        stop: None,
        mentions: &mentions(),
        copy_rows,
        preview: Some(preview),
        width,
        lookup: &words,
    };
    if let Some(used) = draw::bands(ui, &view, shown, actions) {
        actions.push(Action::Plugin(Box::new(used)));
    }
}

/// Where bands go that are not a message's.
pub(crate) struct Spot<'a> {
    pub anchor: Anchor,
    pub key: &'a UiKey,
    pub chat: Option<&'a Chat>,
    /// No other plugin's.
    pub only: Option<&'a str>,
    /// Files a control in the Tab order there.
    pub stop: &'a dyn Fn(egui::Response) -> egui::Response,
}

/// Draws the plugins' bands at a spot of the window.
pub(crate) fn place(app: &mut App, ui: &mut egui::Ui, spot: &Spot<'_>) {
    let Some(offer) = offered(ui.ctx()) else {
        return;
    };
    let mut asked = offer.desk.shared.asked_at(spot.anchor);
    asked.retain(|plugin| spot.only.is_none_or(|only| *plugin == only));
    let mut keeper = offer.keeper();
    if asked.is_empty() && !keeper.draws_at(spot.anchor) {
        return;
    }
    let allowed = |plugin: &str, _: bool| {
        spot.only.is_none_or(|only| plugin == only)
            && offer.may(plugin, spot.anchor, spot.chat, None)
    };
    let ask = Ask::new(spot.anchor, spot.key, &allowed, &|| None);
    let width = ui.available_width();
    let may = |plugin: &str| offer.asks(plugin, spot.anchor, spot.chat, None);
    offer.want(ui, &mut keeper, &asked, &ask, &may, width);
    let palette = app.palette;
    let words = Words {
        offer: &offer,
        locale: app.locale,
        chat: spot.chat,
    };
    let view = BandView {
        palette: &palette,
        locale: app.locale,
        anchor: spot.anchor,
        key: spot.key,
        opened: 0,
        focus: false,
        stop: Some(spot.stop),
        mentions: &[],
        copy_rows: None,
        preview: None,
        width,
        lookup: &words,
    };
    if let Some(used) = draw::bands(ui, &view, keeper.bands(&ask), &mut app.actions) {
        app.actions.push(Action::Plugin(Box::new(used)));
    }
}

/// The bands of the open chat, right above the message box.
pub(crate) fn above_the_box(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    of_chat(app, ui, chat, Anchor::ComposerBand);
    places::line(app, ui, chat);
}

/// The bands in the dialog that makes a poll in `chat`.
pub(crate) fn in_a_poll(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    of_chat(app, ui, chat, Anchor::PollBand);
}

fn of_chat(app: &mut App, ui: &mut egui::Ui, chat: &str, anchor: Anchor) {
    if app.plugins.host().is_none() {
        return;
    }
    let Some(chat) = app.chat(chat).cloned() else {
        return;
    };
    let key = UiKey::Chat(ChatRef {
        account: app.account().id.0.clone(),
        chat: chat.id.clone(),
    });
    let number = std::cell::Cell::new(super::card::AFTER_CARDS);
    let next = |response: egui::Response| {
        number.set(number.get().saturating_add(1));
        response.tab_stop(Stop::HeldSend(number.get()))
    };
    // A dialog is in no order but its own.
    let natural = |response| response;
    let spot = Spot {
        anchor,
        key: &key,
        chat: Some(&chat),
        only: None,
        stop: if anchor == Anchor::ComposerBand {
            &next
        } else {
            &natural
        },
    };
    place(app, ui, &spot);
}

/// Whether `plugin` has drawn on the card of this send.
pub(super) fn draws_on(app: &App, plugin: &str, key: &UiKey) -> bool {
    app.plugins.desk.as_ref().is_some_and(|desk| {
        let ask = Ask::new(Anchor::TicketBand, key, &|_, _| true, &|| None);
        lock(&desk.keeper).shows(plugin, &ask)
    })
}

/// The dialog a plugin opened, if any.
pub(crate) fn dialog(app: &mut App, ctx: &egui::Context) {
    app.show_plugin_dialog(ctx);
    calls::notice(app, ctx);
    app.tend_forward(ctx);
}

/// The plugins' part of a message's menu.
pub(crate) fn message_menu(
    ui: &mut egui::Ui,
    chat: &Chat,
    message: &Message,
    palette: &Palette,
    locale: Locale,
    actions: &mut Vec<Action>,
) {
    let Some(offer) = offered(ui.ctx()) else {
        return;
    };
    let gather = |key: &UiKey| offer.rows(locale, Anchor::MessageMenu, key, chat, Some(message));
    let at = offer.key(chat, message);
    if let Some(used) = draw::message_menu(ui, palette, locale, &at, gather, actions) {
        actions.push(Action::Plugin(Box::new(used)));
    }
}

/// The plugins' part of a chat's row menu and header menu.
pub(crate) fn chat_menu(app: &mut App, menu: &mut fastframe_ui::MenuUi<'_>, chat: &Chat) {
    let Some(offer) = offered(menu.ui().ctx()) else {
        return;
    };
    let locale = app.locale;
    let gather = |key: &UiKey| offer.rows(locale, Anchor::ChatMenu, key, chat, None);
    let key = UiKey::Chat(offer.chat(chat));
    let palette = offer.palette;
    if let Some(used) = draw::chat_menu(menu, &palette, locale, &key, gather, &mut app.actions) {
        app.actions.push(Action::Plugin(Box::new(used)));
    }
}

/// Lets the user pick a package, whose consent then shows. On a thread of its
/// own: the system's dialog blocks the one that opens it.
pub(crate) fn pick_package(shared: Arc<Shared>, locale: Locale) {
    let picking = std::thread::Builder::new()
        .name("parlo-plugin-pick".into())
        .spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title(fork_tr(locale, "Install a plugin"))
                .add_filter(fork_tr(locale, "Parlo plugins"), &["parlo-plugin"])
                .pick_file();
            if let Some(path) = picked {
                shared.files().run(move |files| files.propose(&path));
            }
        });
    if let Err(error) = picking {
        log::warn!("no thread for picking a plugin: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::super::host::News;
    use super::super::outbox::GiveBack;
    use super::super::types::ChatRef;
    use super::{filled, toast_click, toast_opens};
    use crate::app::App;
    use crate::model::{Action, Chat};

    #[test]
    fn an_argument_is_put_in_once_and_as_it_is() {
        let args = [("who", "{count}"), ("count", "3")]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into();
        assert_eq!(filled("{count} from {who}", &args, 99), "3 from {count}");
        assert_eq!(filled("{other} {", &args, 99), "{other} {");
    }

    fn window() -> (tempfile::TempDir, App) {
        let folder = tempfile::tempdir().unwrap();
        let (mut app, _) = App::headless(
            crate::paths::AppDirs::under(folder.path()),
            crate::settings::Settings::default(),
        );
        app.chats = vec![Chat::new(CHAT.into(), "Ada".into())];
        (folder, app)
    }

    const CHAT: &str = "4917663430455@s.whatsapp.net";

    #[test]
    fn why_a_question_came_back_stands_until_the_text_is_changed() {
        let (_folder, mut app) = window();
        app.open_chat = Some(CHAT.into());
        let account = app.account().id.0.clone();
        app.held_news(News::GiveBack {
            account,
            text: Box::new(GiveBack {
                ticket: "t".into(),
                chat: CHAT.into(),
                text: "@CRM".into(),
                mentions: Vec::new(),
                parts: Vec::new(),
                quote: None,
                editing: None,
                reason: Some("Write the question".into()),
            }),
        });
        assert_eq!(app.composer, "@CRM");
        let why = |app: &App| super::super::card::why_back(app, CHAT);
        assert_eq!(why(&app).as_deref(), Some("Write the question"));
        assert!(app.toasts.is_empty());
        app.composer.push_str(" the balance?");
        assert_eq!(why(&app), None);
    }

    #[test]
    fn a_click_on_a_plugins_notice_opens_its_chat() {
        let (_folder, mut app) = window();
        app.toast("Nothing to open");
        assert!(!toast_opens(&app));
        app.toast("CRM answered in Ada");
        app.toast_is_of(ChatRef {
            account: app.account().id.0.clone(),
            chat: CHAT.into(),
        });
        assert!(toast_opens(&app));
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(100.0, 20.0));
        let click = |toast: &str| {
            let mut actions = Vec::new();
            let at = rect.center();
            let press = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let frames = [
                vec![egui::Event::PointerMoved(at)],
                vec![press(true)],
                vec![press(false)],
            ];
            for events in frames {
                let input = egui::RawInput {
                    events,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    toast_click(&app, ui, rect, toast, &mut actions);
                });
                output.textures_delta.clear();
            }
            actions
        };
        assert_eq!(click("Nothing to open"), []);
        assert_eq!(
            click("CRM answered in Ada"),
            [Action::OpenChat(CHAT.into())]
        );
    }

    /// Looking at the page makes the folder, and is no reason to start a
    /// thread at every launch from then on.
    #[test]
    fn nothing_starts_for_whoever_only_looked_at_the_page() {
        let folder = tempfile::tempdir().unwrap();
        let start = || {
            let (mut app, _) = App::headless(
                crate::paths::AppDirs::under(folder.path()),
                crate::settings::Settings::default(),
            );
            app.start_plugins(&crate::backend::Waker::default());
            app
        };
        let mut app = start();
        assert!(app.plugins.host().is_none());
        assert!(app.plugins.host_or_start().is_some());
        let development = app.dirs.state.join("plugins").join("development");
        app.stop_plugins();
        assert!(development.is_dir());
        assert!(start().plugins.host().is_none());

        let plugin = development.join("mine");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(plugin.join("parlo-plugin.toml"), "").unwrap();
        let mut app = start();
        assert!(app.plugins.host().is_some());
        app.stop_plugins();
    }

    #[test]
    fn a_label_does_not_grow_past_what_may_be_drawn() {
        let args = [("a".to_owned(), "wéb".repeat(9_000))].into();
        let text = filled(&"{a}".repeat(3_000), &args, 32 * 1024);
        assert!(text.len() <= 32 * 1024 && text.len() > 31 * 1024);
        assert_eq!(filled("no args, but long", &args, 7), "no args");
        assert_eq!(filled("aé", &args, 2), "a");
    }
}
