//! What plugins put in a conversation beside its messages: rows between them,
//! a chat's mark, and names for the message box.

use std::sync::Arc;

use super::super::host::exits::{Compose, busy};
use super::super::mention;
use super::super::types::{
    Align as NodeAlign, ChatRef, Error, How, ItemRef, MentionItem, Mentions, Star, code,
};
use super::super::ui::draw::icon_named;
use super::super::ui::keeper::Band;
use super::super::ui::tree::Tree;
use super::*;
use crate::fork_text::{self, TipExt as _};
use crate::theme::Icon;

/// What one row takes in the conversation before it is measured.
const ROW: f32 = 96.0;
/// Before the id of a name of a plugin's, among the members'.
const NAME: &str = "plugin-name:";

/// The rows of the open chat, oldest first, and how many are placed so far.
pub(crate) struct Timeline {
    offer: Option<Offer>,
    rows: Vec<PlacedRow>,
    placed: usize,
}

struct PlacedRow {
    plugin: String,
    name: String,
    key: UiKey,
    tree: Arc<Tree>,
}

/// The rows plugins put between the messages of a chat. Those older than the
/// oldest message wait until what is around them is loaded.
pub(crate) fn timeline(
    ctx: &egui::Context,
    chat: &Chat,
    messages: &[Message],
    complete: bool,
) -> Timeline {
    let mut timeline = Timeline {
        offer: offered(ctx),
        rows: Vec::new(),
        placed: 0,
    };
    let Some(offer) = &timeline.offer else {
        return timeline;
    };
    let keeper = offer.keeper();
    if keeper.draws_at(Anchor::TimelineBand) {
        let oldest = messages.first().map(|message| message.timestamp);
        let oldest = oldest.filter(|_| !complete).unwrap_or(i64::MIN);
        let allowed = |plugin: &str| offer.may(plugin, Anchor::TimelineBand, Some(chat), None);
        timeline.rows = keeper
            .timeline(&offer.chat(chat), &allowed)
            .into_iter()
            .filter(|row| row.tree.at().div_euclid(1000) >= oldest)
            .map(|row| PlacedRow {
                plugin: row.plugin.to_owned(),
                name: row.name.to_owned(),
                key: UiKey::Item(row.item.clone()),
                tree: Arc::clone(row.tree),
            })
            .collect();
    }
    drop(keeper);
    timeline
}

impl Timeline {
    /// How many go right above a message sent at `timestamp`: a row stands
    /// after the messages of its own second.
    pub(crate) fn above(&self, timestamp: i64) -> usize {
        self.rows[self.placed..]
            .iter()
            .take_while(|row| row.tree.at().div_euclid(1000) < timestamp)
            .count()
    }

    #[expect(clippy::cast_precision_loss, reason = "a chat has few of them")]
    pub(crate) fn height(count: usize) -> f32 {
        count as f32 * ROW
    }

    pub(crate) fn any_left(&self) -> bool {
        self.placed < self.rows.len()
    }

    /// Passes over the next rows, above a message that is not laid out.
    pub(crate) fn skip(&mut self, count: usize) {
        self.placed += count;
    }

    /// Draws the next `count` rows; without one, all that are left.
    pub(crate) fn draw(
        &mut self,
        ui: &mut egui::Ui,
        chat: &Chat,
        palette: &Palette,
        locale: Locale,
        count: Option<usize>,
        actions: &mut Vec<Action>,
    ) {
        let left = self.rows.len() - self.placed;
        let count = count.unwrap_or(left).min(left);
        let Some(offer) = self.offer.as_ref().filter(|_| count > 0) else {
            return;
        };
        let words = Words {
            offer,
            locale,
            chat: Some(chat),
        };
        for row in &self.rows[self.placed..self.placed + count] {
            let width = (ui.available_width() * 0.72).clamp(200.0, 560.0);
            let is_end = matches!(
                row.tree.root(),
                Node::Stack {
                    align: Some(NodeAlign::End),
                    ..
                }
            );
            let side = if is_end == locale.rtl() {
                egui::Align::Min
            } else {
                egui::Align::Max
            };
            let view = BandView {
                palette,
                locale,
                anchor: Anchor::TimelineBand,
                key: &row.key,
                opened: 0,
                focus: false,
                stop: None,
                mentions: &[],
                copy_rows: None,
                preview: None,
                width: width.min(ui.available_width()),
                lookup: &words,
            };
            let band = Band {
                plugin: &row.plugin,
                name: &row.name,
                tree: &row.tree,
            };
            ui.with_layout(egui::Layout::top_down(side), |ui| {
                if let Some(used) = draw::bands(ui, &view, [band].into_iter(), actions) {
                    actions.push(Action::Plugin(Box::new(used)));
                }
            });
        }
        self.placed += count;
    }
}

impl Offer {
    /// The names plugins take in the message box of this chat.
    fn names(&self, chat: &Chat) -> Vec<(String, Mentions)> {
        self.keeper()
            .mentions()
            .filter(|(plugin, _)| self.may(plugin, Anchor::ComposerMention, Some(chat), None))
            .map(|(plugin, names)| (plugin.to_owned(), names.clone()))
            .collect()
    }

    /// The items whose name starts with `query`.
    fn named(&self, chat: &Chat, query: &str) -> Vec<(String, MentionItem)> {
        let query = query.to_lowercase();
        let mut found = Vec::new();
        for (plugin, names) in self.names(chat) {
            let items = names.items.into_iter();
            found.extend(
                items
                    .filter(|item| item.name.to_lowercase().starts_with(&query))
                    .map(|item| (plugin.clone(), item)),
            );
        }
        found
    }

    /// What is written above the message box about a text, and of which plugin.
    fn line(&self, locale: Locale, chat: &Chat, text: &str) -> Option<String> {
        self.names(chat).into_iter().find_map(|(plugin, names)| {
            let item = mention::find(text, &names, false)?;
            let words = Words {
                offer: self,
                locale,
                chat: Some(chat),
            };
            let line = match &names.line {
                Label::Key { key, args } => {
                    let mut args = args.clone();
                    args.insert("name".to_owned(), Arg::Text(item.name.clone()));
                    let key = key.clone();
                    Label::Key { key, args }
                }
                // Its own words, with the name in them.
                Label::Text(key) => Label::Key {
                    key: key.clone(),
                    args: BTreeMap::from([("name".to_owned(), Arg::Text(item.name.clone()))]),
                },
                other => other.clone(),
            };
            Some(words.text(&plugin, &line, MAX_SETTING).into_owned())
        })
    }

    /// For a story: the names offered for a text that ends in `@` and some
    /// letters, and the line above the box.
    pub(in crate::plugins) fn names_for(
        &self,
        chat: &Chat,
        text: &str,
    ) -> (Vec<String>, Option<String>) {
        let query = text.rfind('@').map(|at| &text[at + 1..]);
        let items = query.map_or_else(Vec::new, |query| self.named(chat, query));
        let items = items.into_iter().map(|(_, item)| item.name).collect();
        (items, self.line(Locale::English, chat, text))
    }

    /// The icon and the tip of each mark a chat has.
    pub(in crate::plugins) fn badges(
        &self,
        locale: Locale,
        chat: &Chat,
    ) -> Vec<(Option<Icon>, String)> {
        let keeper = self.keeper();
        if !keeper.draws_at(Anchor::ChatBadge) {
            return Vec::new();
        }
        let key = UiKey::Chat(self.chat(chat));
        let allowed = |plugin: &str, _: bool| self.may(plugin, Anchor::ChatBadge, Some(chat), None);
        let ask = Ask::new(Anchor::ChatBadge, &key, &allowed, &|| None);
        let words = Words {
            offer: self,
            locale,
            chat: Some(chat),
        };
        keeper
            .badges(&ask)
            .map(|(plugin, badge)| {
                let tip = words.text(plugin, &badge.tip, MAX_SETTING).into_owned();
                (icon_named(&badge.icon), tip)
            })
            .collect()
    }

    /// The rows between the messages, for a story: their keys, oldest first.
    pub(in crate::plugins) fn row_keys(&self, chat: &Chat) -> Vec<UiKey> {
        let allowed = |plugin: &str| self.may(plugin, Anchor::TimelineBand, Some(chat), None);
        let keeper = self.keeper();
        let rows = keeper.timeline(&self.chat(chat), &allowed);
        rows.into_iter()
            .map(|row| UiKey::Item(row.item.clone()))
            .collect()
    }
}

/// The plugins as this window sees them, away from a frame.
fn offer_of(app: &App) -> Option<Offer> {
    let desk = Arc::clone(app.plugins.desk.as_ref()?);
    Some(Offer::new(desk, app.account().id.as_str()))
}

/// Puts the names plugins take before the members.
pub(crate) fn add_names(
    app: &App,
    chat: &Chat,
    query: &str,
    candidates: &mut Vec<(String, String)>,
) {
    if app.editing.is_some() || !app.pending.is_empty() {
        return;
    }
    if let Some(offer) = offer_of(app) {
        let names = offer.named(chat, query).into_iter();
        let names = names.map(|(plugin, item)| (format!("{NAME}{plugin}/{}", item.id), item.name));
        candidates.splice(0..0, names);
    }
}

/// Whether an id of the `@` list is of a name of a plugin's.
pub(crate) fn is_name(id: &str) -> bool {
    id.starts_with(NAME)
}

/// What stands beside such a name.
pub(crate) fn name_note(app: &App, id: &str) -> Option<String> {
    let (plugin, _) = id.strip_prefix(NAME)?.split_once('/')?;
    let offer = offer_of(app)?;
    let note = {
        let keeper = offer.keeper();
        let (_, names) = keeper.mentions().find(|(of, _)| *of == plugin)?;
        names.note.clone()
    };
    let words = Words {
        offer: &offer,
        locale: app.locale,
        chat: None,
    };
    Some(words.text(plugin, &note, MAX_SETTING).into_owned())
}

/// Whether `@` opens the list in a chat without members.
pub(crate) fn takes_names(app: &App, chat: &Chat) -> bool {
    offer_of(app).is_some_and(|offer| !offer.names(chat).is_empty())
}

/// Whether what is typed may become a text a plugin takes: nobody is told that
/// it is being typed.
pub(crate) fn may_name(app: &App) -> bool {
    let Some(chat) = app.open_chat.as_deref().and_then(|chat| app.chat(chat)) else {
        return false;
    };
    app.composer.contains('@')
        && app.editing.is_none()
        && offer_of(app).is_some_and(|offer| {
            let names = offer.names(chat);
            names
                .iter()
                .any(|(_, names)| mention::may_name(&app.composer, names))
        })
}

/// Above the message box: why the text came back, or that it goes to a plugin
/// and not to the chat.
pub(super) fn line(app: &App, ui: &mut egui::Ui, chat: &str) {
    if app.editing.is_some() {
        return;
    }
    let (icon, line, color) = if let Some(why) = super::super::card::why_back(app, chat) {
        (Icon::CircleAlert, why, app.palette.danger)
    } else {
        if !app.composer.contains('@') || !app.pending.is_empty() {
            return;
        }
        let (Some(offer), Some(chat)) = (offer_of(app), app.chat(chat)) else {
            return;
        };
        let Some(line) = offer.line(app.locale, chat, &app.composer) else {
            return;
        };
        (Icon::Puzzle, line, app.palette.accent)
    };
    mirror::horizontal(ui, app.locale.rtl(), |ui| {
        ui.add_space(10.0);
        theme::icon(ui, icon, 13.0, color);
        let line = egui::RichText::new(line).font(theme::medium(12.5));
        ui.add(fork_text::label(ui, line.color(color)));
    });
    ui.add_space(4.0);
}

/// Whether a notice on screen opens a chat, so that it takes clicks.
pub(crate) fn toast_opens(app: &App) -> bool {
    let known = |toast: &str| app.plugins.toasts.iter().any(|(text, _)| text == toast);
    app.toasts.iter().any(|toast| known(&toast.message))
}

/// Opens the chat a plugin's notice is about with a click on its text at
/// `rect`.
pub(crate) fn toast_click(
    app: &App,
    ui: &egui::Ui,
    rect: egui::Rect,
    toast: &str,
    actions: &mut Vec<Action>,
) {
    let mut known = app.plugins.toasts.iter().rev();
    let Some((_, chat)) = known.find(|(text, _)| text == toast) else {
        return;
    };
    let id = egui::Id::unique("plugin-toast").with((toast, chat));
    let link = ui.interact(rect, id, egui::Sense::click());
    let link = link.on_hover_cursor(egui::CursorIcon::PointingHand);
    link.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, toast));
    if !link.clicked() || app.app_lock.is_locked() {
        return;
    }
    if app.account().id.0 != chat.account
        && let Some(account) = AccountId::parse(&chat.account)
    {
        actions.push(Action::SwitchAccount(account));
    }
    actions.push(Action::OpenChat(chat.chat.clone()));
}

/// The marks beside the name in a chat's header, right of `name`.
pub(crate) fn badge(app: &App, ui: &egui::Ui, chat: &Chat, name: egui::Rect) {
    let Some(offer) = offered(ui.ctx()).filter(|_| name.is_positive()) else {
        return;
    };
    let badges = offer.badges(app.locale, chat);
    let mut at = name.right() + 12.0;
    for (index, (icon, tip)) in badges.into_iter().enumerate() {
        let rect =
            egui::Rect::from_center_size(egui::pos2(at, name.top() + 10.0), egui::vec2(16.0, 16.0));
        at += 18.0;
        // The header is laid out from the left and mirrored as a whole.
        let rect = mirror::place(ui, rect);
        theme::paint_icon(
            ui,
            icon.unwrap_or(Icon::Puzzle),
            rect,
            14.0,
            app.palette.accent,
        );
        let id = ui.scope_id().with(("plugin-badge", &chat.id, index));
        let mark = ui.interact(rect, id, egui::Sense::hover());
        mark.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tip.clone()));
        mark.tip(tip);
    }
}

/// The same marks on the chat's row, in words.
pub(crate) fn badge_tip(app: &App, chat: &Chat, response: egui::Response) -> egui::Response {
    let Some(offer) = offered(&response.ctx) else {
        return response;
    };
    let tips = offer.badges(app.locale, chat).into_iter();
    let tips: Vec<String> = tips.map(|(_, tip)| tip).collect();
    if tips.is_empty() {
        return response;
    }
    response.tip(tips.join("\n"))
}

/// Whether a message box that holds `now` takes this text, and what it holds
/// then. What is there is never told.
pub(in crate::plugins) fn composed(
    now: &str,
    set: &super::super::types::CompareAndSet,
) -> Result<String, Error> {
    match set.how {
        Some(How::Append) if !now.trim().is_empty() => {
            Ok(format!("{}\n{}", now.trim_end(), set.text))
        }
        Some(_) => Ok(set.text.clone()),
        None if set.expect.iter().any(|text| text.trim() == now.trim()) => Ok(set.text.clone()),
        None => Err(busy()),
    }
}

impl App {
    /// Remembers the chat of the notice that was just shown.
    pub(super) fn toast_is_of(&mut self, chat: ChatRef) {
        let shown = &self.toasts;
        let known = &mut self.plugins.toasts;
        known.retain(|(text, _)| shown.iter().any(|toast| toast.message == *text));
        if let Some(last) = shown.last() {
            known.push((last.message.clone(), chat));
        }
    }

    /// Whether the user has this chat before them.
    pub(super) fn is_looking_at(&self, chat: &ChatRef) -> bool {
        self.account().id.0 == chat.account
            && self.open_chat.as_deref() == Some(chat.chat.as_str())
            && !self.events_hidden()
    }

    /// A row that is new stands at the end: it scrolls into view when the user
    /// is there, or asked for it; else they hear of it.
    pub(super) fn row_came(&mut self, item: &ItemRef, tree: &Tree, plugin: &str) {
        let chat = super::super::host::chat_of_item(item);
        if !self.is_looking_at(&chat) {
            return;
        }
        if tree.is_asked() || self.scroll_to_bottom {
            self.scroll_to_bottom = true;
            return;
        }
        let name = self.plugins.host().and_then(|shared| {
            let live = shared.live(plugin)?;
            Some(live.words(self.locale, &live.name).to_owned())
        });
        let text = "{plugin} wrote something at the end of this chat.";
        let text = fork_tr(self.locale, text).replace("{plugin}", &name.unwrap_or_default());
        self.toast(text);
    }

    /// The line Ctrl+C copies, for a message of any account.
    pub(super) fn copy_line(&self, account: &str, message: &Message) -> Option<types::Copied> {
        // The names are those of the account on screen. Another's come from
        // the worker, which knows its chats.
        (self.account().id.0 == account).then(|| {
            super::super::host::exits::copy_of(
                message,
                &|id, hint| self.display_name_or(id, hint),
                &|id| self.mention_name(id),
            )
        })
    }

    /// A plugin puts a text in a message box, or in the draft of a chat that is
    /// not open. It is never sent.
    pub(super) fn compose_for_plugin(&mut self, ctx: &egui::Context, compose: Compose) {
        let Compose { set, reply } = compose;
        let done = self.put_in_box(ctx, &set);
        let _ = reply.send(done);
    }

    fn put_in_box(
        &mut self,
        ctx: &egui::Context,
        set: &super::super::types::CompareAndSet,
    ) -> Result<(), Error> {
        let id = &set.chat.chat;
        let Some(at) = self
            .accounts
            .iter()
            .position(|account| account.id.0 == set.chat.account)
        else {
            return Err(Error::new(code::GONE, "the account is gone"));
        };
        if !self.accounts[at].chats.iter().any(|chat| chat.id == *id) {
            return Err(Error::new(code::GONE, "the chat is gone"));
        }
        let open = self.account().id.0 == set.chat.account
            && self.open_chat.as_deref() == Some(id.as_str());
        if open {
            // The box holds an edit, or goes with files.
            if self.editing.is_some() || (set.how.is_none() && !self.pending.is_empty()) {
                return Err(busy());
            }
            self.composer = composed(&self.composer, set)?;
            self.box_was_filled(ctx, id, set.how.is_some());
            return Ok(());
        }
        let account = &mut self.accounts[at];
        let now = account.drafts.get(id).map_or("", String::as_str);
        if set.how.is_none() && account.attachment_drafts.contains_key(id) {
            return Err(busy());
        }
        let text = composed(now, set)?;
        account.drafts.insert(id.clone(), text.clone());
        account.backend.send(Command::SaveDraft {
            chat: id.clone(),
            text,
        });
        Ok(())
    }
}

/// The key of a `*` tree.
pub(in crate::plugins) const EVERYWHERE: UiKey = UiKey::Default(Star::Star);
