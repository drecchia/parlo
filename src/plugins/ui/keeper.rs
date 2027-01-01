//! The trees the host keeps, so that drawing never asks a plugin.
//!
//! It holds what is on screen or was lately: the session trees, and the stored
//! ones of the pages in memory, whose lasting copy is beside the plugin's
//! records. Which tree is drawn: the key's own, session over stored, then the
//! plugin's `*`.

use std::cell::{Cell, OnceCell};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::super::data::trees::Fingerprint;
use super::super::types::{
    Badge, CallRef, ChatRef, Destination, Error, ItemRef, Keep, Mentions, MenuItem, MessageRef,
    Star, TicketRef, UiKey, When, code,
};
use super::Anchor;
use super::tree::{Drawing, Tree};

/// Session trees one plugin may have before the least recently used go.
pub const MAX_SESSION_TREES: usize = 2_000;
/// And how much they may take together, in about bytes.
const MAX_SESSION_BYTES: usize = 8 * 1024 * 1024;

const DEFAULT: UiKey = UiKey::Default(Star::Star);

/// How long a tree set for `key` is kept: the plugin's default is always
/// stored.
pub fn effective(keep: Keep, key: &UiKey) -> Keep {
    match key {
        UiKey::Default(_) => Keep::Stored,
        _ => keep,
    }
}

struct Kept {
    drawing: Drawing,
    /// Set for a message's own tree.
    content: Option<Fingerprint>,
}

impl Kept {
    fn is_blank(&self) -> bool {
        matches!(&self.drawing, Drawing::Band(tree) if tree.is_blank())
    }
}

struct Session {
    kept: Kept,
    used: Cell<u64>,
}

/// One plugin's trees at one anchor.
#[derive(Default)]
struct Shelf {
    stored: HashMap<UiKey, Kept>,
    session: HashMap<UiKey, Session>,
}

/// A tree the plugin was asked for.
#[derive(Clone, Copy)]
struct Asked {
    content: Option<Fingerprint>,
    times: u8,
    /// The plugin ended before it answered.
    cut: bool,
}

struct Plugin {
    asked: HashMap<(Anchor, UiKey), Asked>,
    name: String,
    shelves: [Shelf; Anchor::ALL.len()],
}

/// What is about to be drawn, asked of every plugin at once.
pub struct Ask<'a> {
    anchor: Anchor,
    key: &'a UiKey,
    allowed: &'a dyn Fn(&str, bool) -> bool,
    content: &'a dyn Fn() -> Option<Fingerprint>,
    current: OnceCell<Option<Fingerprint>>,
}

impl<'a> Ask<'a> {
    /// `allowed` answers whether a plugin, by id, may draw for this key now, a
    /// tree of the key's own when it is told `true` and its `*` otherwise:
    /// its scope, locked chats and the rest of `authorize`. `content` is the
    /// message as it is now, asked at most once and only when a plugin has a
    /// tree of the message's own.
    pub fn new(
        anchor: Anchor,
        key: &'a UiKey,
        allowed: &'a dyn Fn(&str, bool) -> bool,
        content: &'a dyn Fn() -> Option<Fingerprint>,
    ) -> Self {
        Self {
            anchor,
            key,
            allowed,
            content,
            current: OnceCell::new(),
        }
    }

    pub fn anchor(&self) -> Anchor {
        self.anchor
    }

    pub fn key(&self) -> &UiKey {
        self.key
    }

    /// The message as it is now.
    fn print(&self) -> Option<Fingerprint> {
        *self.current.get_or_init(|| (self.content)())
    }

    fn holds(&self, kept: &Kept) -> bool {
        kept.content.is_none_or(|then| self.print() == Some(then))
    }
}

/// A plugin's band for the key asked about.
#[derive(Clone, Copy, Debug)]
pub struct Band<'a> {
    /// The plugin's id.
    pub plugin: &'a str,
    /// Its name, for the reader.
    pub name: &'a str,
    pub tree: &'a Tree,
}

/// What a plugin put between the messages of a chat.
#[derive(Clone, Copy, Debug)]
pub struct Row<'a> {
    pub plugin: &'a str,
    /// Its name, for the reader.
    pub name: &'a str,
    pub item: &'a ItemRef,
    pub tree: &'a Arc<Tree>,
}

/// A plugin's menu items for the key asked about, those whose condition holds.
#[derive(Clone, Debug)]
pub struct Items<'a> {
    pub plugin: &'a str,
    pub name: &'a str,
    pub items: Vec<&'a MenuItem>,
}

/// The trees of every enabled plugin. It belongs to the interface thread.
pub struct Keeper {
    /// By id, so plugins always draw in the same order.
    plugins: BTreeMap<String, Plugin>,
    clock: Cell<u64>,
    limit: usize,
}

impl Default for Keeper {
    fn default() -> Self {
        Self {
            plugins: BTreeMap::new(),
            clock: Cell::new(0),
            limit: MAX_SESSION_TREES,
        }
    }
}

impl Keeper {
    /// Lets a plugin draw. One that already does keeps its trees, as after an
    /// update.
    pub fn enable(&mut self, plugin: &str, name: &str) {
        self.plugins
            .entry(plugin.to_owned())
            .and_modify(|known| name.clone_into(&mut known.name))
            .or_insert_with(|| Plugin {
                asked: HashMap::new(),
                name: name.to_owned(),
                shelves: Default::default(),
            });
    }

    /// Takes a disabled plugin's trees off the screen. What it stored is
    /// loaded again when it is enabled.
    pub fn disable(&mut self, plugin: &str) {
        self.plugins.remove(plugin);
    }

    /// Drops what a trapped plugin said about work it no longer does. Its
    /// stored trees stay, so a failed second try gives back the first result.
    pub fn trapped(&mut self, plugin: &str) {
        if let Some(plugin) = self.plugins.get_mut(plugin) {
            for shelf in &mut plugin.shelves {
                shelf.session.clear();
            }
            for asked in plugin.asked.values_mut() {
                asked.cut = true;
            }
        }
    }

    /// Applies a plugin's `ui.set`; `None` removes. A stored tree takes the
    /// key's session tree away, and so does removing at either level;
    /// removing with [`Keep::Session`] leaves the stored one.
    ///
    /// `content` is the message as the plugin saw it, and is required for a
    /// message's own tree. A call of a plugin disabled meanwhile is dropped.
    pub fn set(
        &mut self,
        plugin: &str,
        anchor: Anchor,
        key: UiKey,
        drawing: Option<Drawing>,
        keep: Keep,
        content: Option<Fingerprint>,
    ) -> Result<(), Error> {
        let kept = drawing
            .map(|drawing| kept(anchor, &key, drawing, content))
            .transpose()?;
        let now = self.tick();
        let limit = self.limit;
        let Some(plugin) = self.plugins.get_mut(plugin) else {
            return Ok(());
        };
        let shelf = &mut plugin.shelves[anchor as usize];
        match (effective(keep, &key), kept) {
            (Keep::Stored, Some(kept)) => {
                shelf.session.remove(&key);
                shelf.stored.insert(key, kept);
            }
            (Keep::Stored, None) => {
                shelf.session.remove(&key);
                shelf.stored.remove(&key);
            }
            (Keep::Session, Some(kept)) => {
                let used = Cell::new(now);
                shelf.session.insert(key, Session { kept, used });
                plugin.evict(limit);
            }
            (Keep::Session, None) => {
                shelf.session.remove(&key);
                plugin.asked.remove(&(anchor, key));
            }
        }
        Ok(())
    }

    /// Brings in a stored tree with its message page or chat row. A session
    /// tree set meanwhile stays over it.
    pub fn load(
        &mut self,
        plugin: &str,
        anchor: Anchor,
        key: UiKey,
        drawing: Drawing,
        content: Option<Fingerprint>,
    ) -> Result<(), Error> {
        let kept = kept(anchor, &key, drawing, content)?;
        if let Some(plugin) = self.plugins.get_mut(plugin) {
            plugin.shelves[anchor as usize].stored.insert(key, kept);
        }
        Ok(())
    }

    /// Drops every tree of the keys `gone` names: a message or chat deleted, a
    /// chat cleared, an account removed.
    pub fn forget(&mut self, gone: impl Fn(Anchor, &UiKey) -> bool) {
        for plugin in self.plugins.values_mut() {
            for anchor in Anchor::ALL {
                let shelf = &mut plugin.shelves[anchor as usize];
                shelf.stored.retain(|key, _| !gone(anchor, key));
                shelf.session.retain(|key, _| !gone(anchor, key));
            }
            plugin.asked.retain(|(anchor, key), _| !gone(*anchor, key));
        }
    }

    /// Moves a chat's trees to the id it was merged into. What the new id
    /// already has wins.
    pub fn rekey(&mut self, from: &ChatRef, to: &ChatRef) {
        fn moved<T>(trees: &mut HashMap<UiKey, T>, from: &ChatRef, to: &ChatRef) {
            let old: Vec<UiKey> = trees
                .keys()
                .filter(|key| in_chat(key, from))
                .cloned()
                .collect();
            for key in old {
                if let Some(tree) = trees.remove(&key) {
                    trees.entry(renamed(key, to)).or_insert(tree);
                }
            }
        }
        for shelf in self.shelves_mut() {
            moved(&mut shelf.stored, from, to);
            moved(&mut shelf.session, from, to);
        }
    }

    /// Whether a plugin is to be asked for what `ask` names: it may draw it and
    /// has nothing, and it was not asked since the message is as it is, or
    /// ended before it answered.
    pub fn lacks(&self, plugin: &str, ask: &Ask<'_>) -> bool {
        const TIMES: u8 = 2;
        let Some(known) = self.plugins.get(plugin) else {
            return false;
        };
        if known.shelves[ask.anchor as usize].has(ask) || !(ask.allowed)(plugin, true) {
            return false;
        }
        known
            .asked
            .get(&(ask.anchor, ask.key.clone()))
            .is_none_or(|asked| asked.content != ask.print() || (asked.cut && asked.times < TIMES))
    }

    /// The plugin is asked for what `ask` names.
    pub fn asked(&mut self, plugin: &str, ask: &Ask<'_>) {
        let Some(plugin) = self.plugins.get_mut(plugin) else {
            return;
        };
        let content = ask.print();
        let asked = plugin
            .asked
            .entry((ask.anchor, ask.key.clone()))
            .or_insert(Asked {
                content,
                times: 0,
                cut: false,
            });
        if asked.content != content {
            *asked = Asked {
                content,
                times: 0,
                cut: false,
            };
        }
        asked.times = asked.times.saturating_add(1);
        asked.cut = false;
    }

    /// Whether the plugin has a tree of this key's own.
    pub fn has(&self, plugin: &str, anchor: Anchor, key: &UiKey) -> bool {
        self.plugins.get(plugin).is_some_and(|plugin| {
            let shelf = &plugin.shelves[anchor as usize];
            shelf.stored.contains_key(key) || shelf.session.contains_key(key)
        })
    }

    /// Whether something of the plugin's is to be seen for this key.
    pub fn shows(&self, plugin: &str, ask: &Ask<'_>) -> bool {
        let now = self.tick();
        self.plugins
            .get(plugin)
            .and_then(|plugin| plugin.shelves[ask.anchor as usize].find(ask, now))
            .is_some_and(|kept| !kept.is_blank())
    }

    /// Forgets that a plugin was asked, and what it had nothing for.
    pub fn refresh(&mut self, plugin: &str, anchor: Anchor, chat: Option<&ChatRef>) {
        let of = |key: &UiKey| chat.is_none_or(|chat| in_chat(key, chat));
        if let Some(plugin) = self.plugins.get_mut(plugin) {
            plugin
                .asked
                .retain(|(at, key), _| *at != anchor || !of(key));
            let shelf = &mut plugin.shelves[anchor as usize];
            shelf
                .stored
                .retain(|key, kept| !of(key) || !kept.is_blank());
        }
    }

    /// Whether any plugin has something at `anchor`, so that a row does not
    /// build its key for nothing.
    pub fn draws_at(&self, anchor: Anchor) -> bool {
        self.plugins.values().any(|plugin| {
            let shelf = &plugin.shelves[anchor as usize];
            !(shelf.stored.is_empty() && shelf.session.is_empty())
        })
    }

    /// The bands for what `ask` names, by plugin.
    pub fn bands<'a>(&'a self, ask: &'a Ask<'a>) -> impl Iterator<Item = Band<'a>> {
        self.shown(ask)
            .filter_map(|(plugin, name, drawing)| match drawing {
                Drawing::Band(tree) => Some(Band { plugin, name, tree }),
                _ => None,
            })
    }

    /// The rows plugins put between a chat's messages, oldest first.
    pub fn timeline(&self, chat: &ChatRef, allowed: &dyn Fn(&str) -> bool) -> Vec<Row<'_>> {
        let now = self.tick();
        let mut rows = Vec::new();
        for (id, plugin) in &self.plugins {
            let shelf = &plugin.shelves[Anchor::TimelineBand as usize];
            if (shelf.stored.is_empty() && shelf.session.is_empty()) || !allowed(id) {
                continue;
            }
            let session = shelf.session.iter().map(|(key, session)| {
                session.used.set(now);
                (key, &session.kept)
            });
            let stored = shelf.stored.iter();
            let stored = stored.filter(|(key, _)| !shelf.session.contains_key(key));
            rows.extend(session.chain(stored).filter_map(|(key, kept)| {
                match (key, &kept.drawing) {
                    (UiKey::Item(item), Drawing::Band(tree))
                        if in_chat(key, chat) && !tree.is_blank() =>
                    {
                        Some(Row {
                            plugin: id,
                            name: &plugin.name,
                            item,
                            tree,
                        })
                    }
                    _ => None,
                }
            }));
        }
        rows.sort_by_key(|row| (row.tree.at(), row.plugin, &row.item.item));
        rows
    }

    /// The marks of the chat `ask` names, each with its plugin.
    pub fn badges<'a>(&'a self, ask: &'a Ask<'a>) -> impl Iterator<Item = (&'a str, &'a Badge)> {
        self.shown(ask)
            .filter_map(|(plugin, _, drawing)| match drawing {
                Drawing::Badge(badge, _) => Some((plugin, &**badge)),
                _ => None,
            })
    }

    /// The names every plugin takes in the message box.
    pub fn mentions(&self) -> impl Iterator<Item = (&str, &Mentions)> {
        self.plugins.iter().filter_map(|(id, plugin)| {
            let shelf = &plugin.shelves[Anchor::ComposerMention as usize];
            match &shelf.stored.get(&DEFAULT)?.drawing {
                Drawing::Mentions(mentions, _) => Some((id.as_str(), &**mentions)),
                _ => None,
            }
        })
    }

    /// The places to forward to of every plugin.
    pub fn destinations(&self) -> impl Iterator<Item = (&str, &Destination)> {
        self.plugins.iter().flat_map(|(id, plugin)| {
            let shelf = &plugin.shelves[Anchor::ForwardDestination as usize];
            let rows = match shelf.stored.get(&DEFAULT).map(|kept| &kept.drawing) {
                Some(Drawing::Rows(set, _)) => &*set.rows,
                _ => &[],
            };
            rows.iter().map(move |row| (id.as_str(), row))
        })
    }

    /// The menu items for what `ask` names, by plugin. `holds` evaluates an
    /// item's condition for the plugin it is given.
    pub fn items<'a>(
        &'a self,
        ask: &'a Ask<'a>,
        holds: &'a dyn Fn(&str, &When) -> bool,
    ) -> impl Iterator<Item = Items<'a>> {
        self.shown(ask)
            .filter_map(move |(plugin, name, drawing)| match drawing {
                Drawing::Menu(menu) => {
                    let items: Vec<&MenuItem> = menu
                        .items()
                        .iter()
                        .filter(|item| match item {
                            MenuItem::Action {
                                when: Some(when), ..
                            }
                            | MenuItem::Submenu {
                                when: Some(when), ..
                            } => holds(plugin, when),
                            _ => true,
                        })
                        .collect();
                    (!items.is_empty()).then_some(Items {
                        plugin,
                        name,
                        items,
                    })
                }
                _ => None,
            })
    }

    fn shown<'a>(
        &'a self,
        ask: &'a Ask<'a>,
    ) -> impl Iterator<Item = (&'a str, &'a str, &'a Drawing)> {
        let now = self.tick();
        self.plugins.iter().filter_map(move |(id, plugin)| {
            let shelf = &plugin.shelves[ask.anchor as usize];
            let kept = shelf.find(ask, now)?;
            let own = !shelf
                .stored
                .get(&DEFAULT)
                .is_some_and(|default| std::ptr::eq(default, kept));
            (ask.allowed)(id, own).then_some((id.as_str(), plugin.name.as_str(), &kept.drawing))
        })
    }

    fn tick(&self) -> u64 {
        self.clock.set(self.clock.get() + 1);
        self.clock.get()
    }

    fn shelves_mut(&mut self) -> impl Iterator<Item = &mut Shelf> {
        self.plugins
            .values_mut()
            .flat_map(|plugin| &mut plugin.shelves)
    }
}

impl Plugin {
    fn evict(&mut self, limit: usize) {
        loop {
            let session = self.shelves.iter().flat_map(|shelf| shelf.session.values());
            let (count, bytes) = session.fold((0, 0), |(count, bytes), session| {
                (count + 1, bytes + session.kept.drawing.bytes())
            });
            if count <= limit && bytes <= MAX_SESSION_BYTES {
                return;
            }
            let oldest = self
                .shelves
                .iter()
                .enumerate()
                .flat_map(|(at, shelf)| {
                    shelf
                        .session
                        .iter()
                        .map(move |(key, tree)| (tree.used.get(), at, key))
                })
                .min_by_key(|(used, _, _)| *used)
                .map(|(_, at, key)| (at, key.clone()));
            let Some((at, key)) = oldest else {
                return;
            };
            self.shelves[at].session.remove(&key);
        }
    }
}

impl Shelf {
    fn has(&self, ask: &Ask<'_>) -> bool {
        let session = self.session.get(ask.key).map(|session| &session.kept);
        [session, self.stored.get(ask.key)]
            .into_iter()
            .flatten()
            .any(|kept| ask.holds(kept))
    }

    fn find(&self, ask: &Ask<'_>, now: u64) -> Option<&Kept> {
        if let Some(session) = self.session.get(ask.key)
            && ask.holds(&session.kept)
        {
            session.used.set(now);
            return Some(&session.kept);
        }
        let default = self.stored.get(&DEFAULT);
        self.stored
            .get(ask.key)
            // Nothing of its own is what the plugin shows everywhere, if it
            // does.
            .filter(|kept| ask.holds(kept) && !(default.is_some() && kept.is_blank()))
            .or(default)
    }
}

/// Checks that a drawing can be kept at `anchor` for `key`.
fn kept(
    anchor: Anchor,
    key: &UiKey,
    drawing: Drawing,
    content: Option<Fingerprint>,
) -> Result<Kept, Error> {
    let fits = match drawing {
        Drawing::Menu(_) => anchor.is_menu(),
        Drawing::Rows(..) => anchor == Anchor::ForwardDestination,
        Drawing::Mentions(..) => anchor == Anchor::ComposerMention,
        Drawing::Badge(..) => anchor == Anchor::ChatBadge,
        Drawing::Band(_) => !matches!(
            anchor,
            Anchor::MessageMenu
                | Anchor::ChatMenu
                | Anchor::ForwardDestination
                | Anchor::ComposerMention
                | Anchor::ChatBadge
        ),
    };
    if !anchor.takes(key) || !fits {
        return Err(Error::new(
            code::INVALID_PARAMS,
            format!("{} does not take this tree or key", anchor.literal()),
        ));
    }
    let content = match key {
        UiKey::Message(_) => {
            Some(content.ok_or_else(|| Error::new(code::GONE, "the message is no longer here"))?)
        }
        UiKey::Ticket(_) | UiKey::Item(_) | UiKey::Call(_) | UiKey::Chat(_) | UiKey::Default(_) => {
            None
        }
    };
    Ok(Kept { drawing, content })
}

/// Whether it is the chat, or something in it.
pub fn in_chat(key: &UiKey, chat: &ChatRef) -> bool {
    match key {
        UiKey::Message(key) => key.account == chat.account && key.chat == chat.chat,
        UiKey::Ticket(key) => key.account == chat.account && key.chat == chat.chat,
        UiKey::Item(key) => key.account == chat.account && key.chat == chat.chat,
        UiKey::Call(key) => key.account == chat.account && key.chat == chat.chat,
        UiKey::Chat(key) => key == chat,
        UiKey::Default(_) => false,
    }
}

fn renamed(key: UiKey, to: &ChatRef) -> UiKey {
    match key {
        UiKey::Message(key) => UiKey::Message(MessageRef {
            account: to.account.clone(),
            chat: to.chat.clone(),
            id: key.id,
        }),
        UiKey::Ticket(key) => UiKey::Ticket(TicketRef {
            account: to.account.clone(),
            chat: to.chat.clone(),
            ticket: key.ticket,
        }),
        UiKey::Item(key) => UiKey::Item(ItemRef {
            account: to.account.clone(),
            chat: to.chat.clone(),
            item: key.item,
        }),
        UiKey::Call(key) => UiKey::Call(CallRef {
            account: to.account.clone(),
            chat: to.chat.clone(),
            call: key.call,
        }),
        UiKey::Chat(_) => UiKey::Chat(to.clone()),
        UiKey::Default(star) => UiKey::Default(star),
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::types::Node;
    use super::super::tree;
    use super::*;
    use serde_json::json;

    const BAND: Anchor = Anchor::MessageBand;
    const PLUGIN: &str = "parlo.transcription";

    fn band(text: &str) -> Drawing {
        tree::parse(BAND, &json!({"type": "Text", "markup": text}).to_string()).unwrap()
    }

    fn menu(items: serde_json::Value) -> Drawing {
        tree::parse(Anchor::MessageMenu, &json!({"items": items}).to_string()).unwrap()
    }

    fn message(id: &str) -> UiKey {
        UiKey::Message(MessageRef {
            account: "1".into(),
            chat: "ada".into(),
            id: id.into(),
        })
    }

    fn voice() -> Option<Fingerprint> {
        Some(Fingerprint::of("audio", None, Some(b"file")))
    }

    fn keeper() -> Keeper {
        let mut keeper = Keeper::default();
        keeper.enable(PLUGIN, "Transcription");
        keeper
    }

    fn put(keeper: &mut Keeper, key: UiKey, text: Option<&str>, keep: Keep) {
        keeper
            .set(PLUGIN, BAND, key, text.map(band), keep, voice())
            .unwrap();
    }

    fn texts(keeper: &Keeper, key: &UiKey, content: Option<Fingerprint>) -> Vec<String> {
        let now = || content;
        let ask = Ask::new(BAND, key, &|_, _| true, &now);
        keeper
            .bands(&ask)
            .map(|band| match band.tree.root() {
                Node::Text {
                    markup: Some(text), ..
                } => text.clone(),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn drawn(keeper: &Keeper, key: &UiKey) -> Option<String> {
        texts(keeper, key, voice()).pop()
    }

    #[test]
    fn the_oldest_trees_of_a_session_go_when_all_are_too_large() {
        let mut keeper = keeper();
        let long = "a".repeat(400 * 1024);
        let json = json!({"type": "Text", "markup": long}).to_string();
        for number in 0..21 {
            // One that is looked at stays.
            assert!(number == 0 || drawn(&keeper, &message("0")).is_some());
            let drawing = tree::parse_session(BAND, &json, &|_| None).unwrap();
            let key = message(&number.to_string());
            keeper
                .set(PLUGIN, BAND, key, Some(drawing), Keep::Session, voice())
                .unwrap();
        }
        assert!(drawn(&keeper, &message("0")).is_some());
        assert!(drawn(&keeper, &message("1")).is_none());
        assert!(drawn(&keeper, &message("2")).is_some());
        assert!(drawn(&keeper, &message("20")).is_some());
    }

    #[test]
    fn a_trap_during_a_second_try_gives_back_the_transcript() {
        let mut keeper = keeper();
        put(&mut keeper, message("m"), Some("done"), Keep::Stored);
        put(&mut keeper, message("m"), Some("again…"), Keep::Session);
        assert_eq!(drawn(&keeper, &message("m")).as_deref(), Some("again…"));
        keeper.trapped(PLUGIN);
        assert_eq!(drawn(&keeper, &message("m")).as_deref(), Some("done"));
    }

    #[test]
    fn a_stored_tree_replaces_the_session_one() {
        let mut keeper = keeper();
        put(&mut keeper, message("m"), Some("working…"), Keep::Session);
        put(&mut keeper, message("m"), Some("done"), Keep::Stored);
        assert_eq!(drawn(&keeper, &message("m")).as_deref(), Some("done"));
    }

    #[test]
    fn none_removes_the_session_tree_and_the_stored_one_only_when_asked() {
        let mut keeper = keeper();
        put(&mut keeper, message("m"), Some("done"), Keep::Stored);
        put(&mut keeper, message("m"), Some("again…"), Keep::Session);
        put(&mut keeper, message("m"), None, Keep::Session);
        assert_eq!(drawn(&keeper, &message("m")).as_deref(), Some("done"));
        put(&mut keeper, message("m"), Some("again…"), Keep::Session);
        put(&mut keeper, message("m"), None, Keep::Stored);
        assert_eq!(drawn(&keeper, &message("m")), None);
    }

    #[test]
    fn the_exact_key_comes_before_the_default() {
        let mut keeper = keeper();
        // Asked for a session, the default is stored all the same: a trap
        // does not take a plugin's menus away.
        put(&mut keeper, DEFAULT, Some("any"), Keep::Session);
        put(&mut keeper, message("m"), Some("own"), Keep::Session);
        assert_eq!(drawn(&keeper, &message("m")).as_deref(), Some("own"));
        assert_eq!(drawn(&keeper, &message("n")).as_deref(), Some("any"));
        keeper.trapped(PLUGIN);
        assert_eq!(drawn(&keeper, &message("m")).as_deref(), Some("any"));
    }

    #[test]
    fn a_disabled_plugin_is_gone_from_the_screen_and_a_late_call_does_not_return_it() {
        let mut keeper = keeper();
        put(&mut keeper, message("m"), Some("done"), Keep::Stored);
        keeper.disable(PLUGIN);
        assert_eq!(drawn(&keeper, &message("m")), None);
        put(&mut keeper, message("m"), Some("late"), Keep::Session);
        assert!(!keeper.draws_at(BAND));
        keeper.enable(PLUGIN, "Transcription");
        assert_eq!(drawn(&keeper, &message("m")), None);
        keeper
            .load(PLUGIN, BAND, message("m"), band("done"), voice())
            .unwrap();
        assert_eq!(drawn(&keeper, &message("m")).as_deref(), Some("done"));
    }

    #[test]
    fn a_plugin_is_asked_once_and_once_more_when_it_was_cut_off() {
        let mut keeper = keeper();
        let (key, other) = (
            message("m"),
            Some(Fingerprint::of("text", Some("new"), None)),
        );
        let lacks = |keeper: &Keeper, content: Option<Fingerprint>| {
            keeper.lacks(PLUGIN, &Ask::new(BAND, &key, &|_, _| true, &|| content))
        };
        let ask = |keeper: &mut Keeper| {
            keeper.asked(PLUGIN, &Ask::new(BAND, &key, &|_, _| true, &voice));
        };
        assert!(lacks(&keeper, voice()));
        ask(&mut keeper);
        assert!(!lacks(&keeper, voice()) && lacks(&keeper, other));
        keeper.trapped(PLUGIN);
        assert!(lacks(&keeper, voice()));
        ask(&mut keeper);
        keeper.trapped(PLUGIN);
        assert!(!lacks(&keeper, voice()), "twice is enough");
        // Asked for by the plugin, or by its giving up what it had drawn.
        keeper.refresh(PLUGIN, BAND, None);
        assert!(lacks(&keeper, voice()));
        ask(&mut keeper);
        put(&mut keeper, message("m"), None, Keep::Session);
        assert!(lacks(&keeper, voice()));
        put(&mut keeper, message("m"), Some("done"), Keep::Stored);
        assert!(!lacks(&keeper, voice()));
    }

    #[test]
    fn a_tree_with_nothing_in_it_does_not_count_as_words() {
        let mut keeper = keeper();
        let key = message("m");
        let shows =
            |keeper: &Keeper| keeper.shows(PLUGIN, &Ask::new(BAND, &key, &|_, _| true, &voice));
        let blank = super::super::tree::parse(BAND, super::super::tree::EMPTY).unwrap();
        keeper
            .set(
                PLUGIN,
                BAND,
                key.clone(),
                Some(blank),
                Keep::Session,
                voice(),
            )
            .unwrap();
        assert!(!shows(&keeper));
        put(&mut keeper, key.clone(), Some("why"), Keep::Session);
        assert!(shows(&keeper));
    }

    #[test]
    fn an_update_keeps_the_trees() {
        let mut keeper = keeper();
        put(&mut keeper, message("m"), Some("done"), Keep::Stored);
        keeper.enable(PLUGIN, "Transcripts");
        let key = message("m");
        let ask = Ask::new(BAND, &key, &|_, _| true, &voice);
        let bands: Vec<_> = keeper.bands(&ask).collect();
        assert_eq!((bands.len(), bands[0].name), (1, "Transcripts"));
    }

    #[test]
    fn a_page_loading_late_does_not_cover_the_work_under_way() {
        let mut keeper = keeper();
        put(&mut keeper, message("m"), Some("again…"), Keep::Session);
        keeper
            .load(PLUGIN, BAND, message("m"), band("done"), voice())
            .unwrap();
        assert_eq!(drawn(&keeper, &message("m")).as_deref(), Some("again…"));
    }

    #[test]
    fn at_the_limit_the_least_recently_used_session_tree_goes() {
        let mut keeper = Keeper {
            limit: 2,
            ..keeper()
        };
        keeper.enable("other", "Other");
        keeper
            .set(
                "other",
                BAND,
                message("a"),
                Some(band("other")),
                Keep::Session,
                voice(),
            )
            .unwrap();
        put(&mut keeper, message("stored"), Some("kept"), Keep::Stored);
        put(&mut keeper, message("a"), Some("a"), Keep::Session);
        put(&mut keeper, message("b"), Some("b"), Keep::Session);
        // Drawn again, so `b` is now the oldest.
        assert_eq!(texts(&keeper, &message("a"), voice()), ["other", "a"]);
        put(&mut keeper, message("c"), Some("c"), Keep::Session);
        assert_eq!(texts(&keeper, &message("a"), voice()), ["other", "a"]);
        assert_eq!(drawn(&keeper, &message("b")), None);
        assert_eq!(drawn(&keeper, &message("c")).as_deref(), Some("c"));
        assert_eq!(drawn(&keeper, &message("stored")).as_deref(), Some("kept"));
    }

    #[test]
    fn a_tree_is_not_drawn_once_its_message_changed() {
        let mut keeper = keeper();
        let caption = |text| Some(Fingerprint::of("image", Some(text), Some(b"file")));
        let set = |keeper: &mut Keeper, text, keep, content| {
            keeper
                .set(PLUGIN, BAND, message("m"), Some(band(text)), keep, content)
                .unwrap();
        };
        set(&mut keeper, "old", Keep::Stored, caption("before"));
        assert_eq!(texts(&keeper, &message("m"), caption("before")), ["old"]);
        assert!(texts(&keeper, &message("m"), caption("after")).is_empty());
        assert!(texts(&keeper, &message("m"), None).is_empty());
        // A session tree for the message as it was does not hide the stored
        // one made for it as it is.
        set(&mut keeper, "new", Keep::Stored, caption("after"));
        set(&mut keeper, "stale", Keep::Session, caption("before"));
        assert_eq!(texts(&keeper, &message("m"), caption("after")), ["new"]);
    }

    #[test]
    fn the_message_is_read_only_for_a_tree_of_its_own() {
        let mut keeper = keeper();
        put(&mut keeper, DEFAULT, Some("any"), Keep::Stored);
        let asked = Cell::new(0);
        let count = |key: &UiKey| {
            asked.set(0);
            let content = || {
                asked.set(asked.get() + 1);
                voice()
            };
            let ask = Ask::new(BAND, key, &|_, _| true, &content);
            assert_eq!(keeper.bands(&ask).count(), 1);
            asked.get()
        };
        assert_eq!(count(&message("n")), 0);
        let mut keeper = self::keeper();
        keeper.enable("other", "Other");
        for plugin in [PLUGIN, "other"] {
            keeper
                .set(
                    plugin,
                    BAND,
                    message("m"),
                    Some(band("own")),
                    Keep::Stored,
                    voice(),
                )
                .unwrap();
        }
        let asked = Cell::new(0);
        let content = || {
            asked.set(asked.get() + 1);
            voice()
        };
        let key = message("m");
        let ask = Ask::new(BAND, &key, &|_, _| true, &content);
        assert_eq!(keeper.bands(&ask).count(), 2);
        assert_eq!(asked.get(), 1);
    }

    #[test]
    fn a_plugin_kept_out_of_a_chat_draws_nothing_there_not_even_its_default() {
        let mut keeper = keeper();
        put(&mut keeper, DEFAULT, Some("any"), Keep::Stored);
        let key = message("m");
        let ask = Ask::new(BAND, &key, &|plugin, _| plugin != PLUGIN, &voice);
        assert_eq!(keeper.bands(&ask).count(), 0);
    }

    #[test]
    fn a_menu_shows_the_items_whose_condition_holds() {
        let mut keeper = keeper();
        let items = json!([
            {"label": "Transcribe", "action": "go", "when": {"kinds": ["audio"]}},
            {"label": "Describe", "action": "say", "when": {"kinds": ["image"]}},
            {"label": "About", "action": "about"},
            {"setting": "auto"}
        ]);
        let menus = Anchor::MessageMenu;
        keeper
            .set(
                PLUGIN,
                menus,
                DEFAULT,
                Some(menu(items)),
                Keep::Stored,
                None,
            )
            .unwrap();
        let key = message("m");
        let ask = Ask::new(menus, &key, &|_, _| true, &voice);
        let count = |kind: &str| {
            let holds = |plugin: &str, when: &When| {
                assert_eq!(plugin, PLUGIN);
                when.kinds
                    .as_ref()
                    .is_none_or(|kinds| kinds.iter().any(|known| known == kind))
            };
            let shown: Vec<_> = keeper.items(&ask, &holds).collect();
            shown.first().map_or(0, |shown| shown.items.len())
        };
        assert_eq!((count("audio"), count("text")), (3, 2));

        // With nothing left, the plugin has no group in the menu.
        let only = json!([{"label": "Transcribe", "action": "go", "when": {"kinds": ["audio"]}}]);
        keeper
            .set(PLUGIN, menus, DEFAULT, Some(menu(only)), Keep::Stored, None)
            .unwrap();
        assert_eq!(keeper.items(&ask, &|_, _| false).count(), 0);
    }

    #[test]
    fn what_does_not_belong_at_an_anchor_leaves_the_last_tree_in_place() {
        let mut keeper = keeper();
        put(&mut keeper, message("m"), Some("good"), Keep::Stored);
        let chat = UiKey::Chat(ChatRef {
            account: "1".into(),
            chat: "ada".into(),
        });
        let mut refused = |key, drawing, content| {
            keeper
                .set(PLUGIN, BAND, key, Some(drawing), Keep::Stored, content)
                .expect_err("a refusal")
                .code
        };
        assert_eq!(refused(chat, band("x"), None), code::INVALID_PARAMS);
        assert_eq!(
            refused(message("m"), menu(json!([])), voice()),
            code::INVALID_PARAMS
        );
        assert_eq!(refused(message("m"), band("x"), None), code::GONE);
        assert_eq!(drawn(&keeper, &message("m")).as_deref(), Some("good"));
    }

    #[test]
    fn a_deleted_message_and_a_merged_chat_take_their_trees_along() {
        let mut keeper = keeper();
        put(&mut keeper, message("m"), Some("m"), Keep::Stored);
        put(&mut keeper, message("n"), Some("n"), Keep::Session);
        keeper.forget(|_, key| *key == message("m"));
        assert_eq!(drawn(&keeper, &message("m")), None);
        let chat = |chat: &str| ChatRef {
            account: "1".into(),
            chat: chat.into(),
        };
        keeper.rekey(&chat("ada"), &chat("ada-number"));
        assert_eq!(drawn(&keeper, &message("n")), None);
        let merged = UiKey::Message(MessageRef {
            account: "1".into(),
            chat: "ada-number".into(),
            id: "n".into(),
        });
        assert_eq!(drawn(&keeper, &merged).as_deref(), Some("n"));
    }
}
