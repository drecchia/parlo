//! Parlo (fork): the worker's side of plugins ([`crate::plugins::host::gate`]),
//! and of the sends they hold ([`crate::plugins::outbox`]).
//!
//! A held send leaves through upstream's own path, as the command it was, once
//! its ticket says on the disk that it may have.

use std::collections::BTreeMap;
use std::path::PathBuf;

use rusqlite::Connection;

use crate::backend::{Command, Event, LinkStatus, SendTurn, Unsent};
use crate::calls::{Call, CallPhase, CallUpdate};
use crate::i18n::gettext;
use crate::model::{CallDirection, Message, ReplyTarget};
use crate::plugins::data::calls;
use crate::plugins::host::gate::calls::Call as PluginCall;
use crate::plugins::host::gate::sends::{READ_ONLY, refusal};
use crate::plugins::host::gate::{Op, made as gate_made};
use crate::plugins::legacy::history;
use crate::plugins::outbox::{
    About, Accepted, End, Failure, Kind, NOT_SAVED, New, Now, Outbox, Outside, PartKind, Quote,
    Release, ReleasedPart, Ticket,
};
use crate::plugins::types::{Label, code};

use super::{FileSendOptions, Refusal, Uploading, Worker};

mod made;

/// The commands of one composer Send, while they come in.
#[derive(Default)]
pub(super) struct Gathering {
    /// More of it may come.
    open: bool,
    commands: Vec<Command>,
    /// Sends made before it was known whether a hook covers them, with where a
    /// Send of several files starts and ends, and what else may send. With the
    /// moment each came, in Unix milliseconds.
    unsure: Vec<(Command, i64)>,
    /// That moment, of the one that is let go now.
    pressed_at: Option<i64>,
    uploads: made::Uploads,
    /// The tests' client never has a connection.
    #[cfg(test)]
    pub(super) pretends_connected: bool,
}

/// What plugins may hear of a call.
fn call_news(call: &Call, update: &CallUpdate, chat: String) -> PluginCall {
    let link = update.group.as_ref().is_some_and(|group| group.link);
    PluginCall {
        generation: update.generation,
        id: call.call_id().to_owned(),
        chat: (!link).then_some(chat),
        began: call.began(),
        from_me: update.direction == CallDirection::Outgoing,
        video: call.carried_video(),
        group: call.is_group(),
        link,
        rings: update.phase == CallPhase::Incoming,
        active: update.phase == CallPhase::Active,
        muted: update.muted,
        outcome: update.outcome,
    }
}

impl Worker {
    /// A call moved on. One that is over is told of once it is filed.
    pub(super) fn tell_plugins_of_call(&mut self, update: &CallUpdate) {
        let runtime = self.call.as_ref();
        let runtime = runtime.filter(|runtime| runtime.call.generation() == update.generation);
        match runtime {
            Some(runtime) if update.phase.is_live() => {
                let news = call_news(&runtime.call, update, self.canonical_str(&update.chat));
                self.plugins.call(&self.archive, news);
            }
            Some(_) => {}
            // It was refused, or never placed.
            None => self.plugins.call_dropped(update.generation),
        }
    }

    pub(super) fn tell_plugins_call_ended(&mut self, call: &Call, update: &CallUpdate) {
        let news = call_news(call, update, self.canonical_str(&update.chat));
        self.plugins.call_over(&self.archive, news);
    }

    /// An entry that can stand for a call was filed in this chat, or is there.
    pub(super) fn plugins_call_filed(&self, chat: &str, at: i64) {
        if let Err(error) = calls::filed(self.archive.plugin_data(), chat, at) {
            log::warn!(
                "what plugins keep of a call may not be shown: {:?}",
                error.sqlite_error_code()
            );
        }
    }

    /// This entry is about to go, in favour of another.
    pub(super) fn plugins_call_retired(&self, chat: &str, entry: &str) {
        if let Err(error) = calls::retired(self.archive.plugin_data(), chat, entry) {
            log::warn!(
                "what plugins keep of a call may be lost: {:?}",
                error.sqlite_error_code()
            );
        }
    }

    pub(super) fn plugin_op(&mut self, mut op: Op) {
        // Each of these can let a held send go, past a guard not yet known.
        if self.plugins.is_unsure()
            && matches!(
                op,
                Op::Hooked { .. }
                    | Op::Gone { .. }
                    | Op::Outbox { .. }
                    | Op::Picture { .. }
                    | Op::Returned { .. }
                    | Op::Card { .. }
                    | Op::Tick
                    | Op::Made(_)
            )
        {
            self.make_sure(Command::Plugin(Box::new(op)));
            return;
        }
        if let Op::Made(op) = &mut op {
            op.canonical(&|id| self.canonical_str(id));
        }
        let mut gate = std::mem::take(&mut self.plugins);
        gate.connected = self.connected_client().is_some();
        let may_send = |ticket: &Ticket| self.may_release(ticket);
        let left = gate.outbox_op(&self.archive, &self.commands, &may_send, op);
        self.plugins = gate;
        let Some(op) = left else {
            self.arm_outbox();
            self.send_released();
            return;
        };
        match op {
            Op::Together(starts) if self.plugins.is_unsure() => {
                let op = Op::Together(starts);
                self.make_sure(Command::Plugin(Box::new(op)));
            }
            Op::Together(starts) => {
                self.flush_gathered();
                self.gathering.open = starts;
            }
            Op::PartLost {
                ticket,
                part,
                cancelled,
            } => {
                let end = if cancelled {
                    End::Cancelled
                } else {
                    End::Failed(self.plugins.take_trouble().unwrap_or_else(not_sent).into())
                };
                self.part_ended(&ticket, part, end);
            }
            op => self.gate_op(op),
        }
    }

    fn gate_op(&mut self, op: Op) {
        let attached = matches!(op, Op::Attach { .. });
        let mut gate = std::mem::take(&mut self.plugins);
        gate.online = self.client.is_some();
        let canonical = |id: &str| self.canonical_str(id);
        gate.handle(&self.archive, &canonical, &self.commands, op);
        self.plugins = gate;
        self.drop_old_history();
        self.arm_outbox();
        // Plugins learn of the chats as the window does.
        if attached {
            self.emit_chats();
        }
        if !self.plugins.is_unsure() {
            for (command, at) in std::mem::take(&mut self.gathering.unsure) {
                self.gathering.pressed_at = Some(at);
                if let Command::Plugin(op) = command {
                    self.plugin_op(*op);
                } else if let Some(command) = self.plugin_gate(command) {
                    self.send_as_upstream(command);
                }
            }
            self.gathering.pressed_at = None;
        }
    }

    /// Keeps a command until it is known which plugins there are.
    fn make_sure(&mut self, command: Command) {
        let now = jiff::Timestamp::now().as_millisecond();
        // It may have waited before.
        let at = self.gathering.pressed_at.unwrap_or(now);
        self.gathering.unsure.push((command, at));
    }

    /// Lets plugins hear an event on its way to the window, and answers
    /// whether it ends here. Until the chats' locks are known, only what takes
    /// something away and the answer to a download already asked for: `emit`
    /// withholds the rest from the window too, and an event nobody thought of
    /// stays out.
    pub(super) fn tap_plugins(&self, event: &Event) -> bool {
        if self.privacy_ready
            || matches!(
                event,
                Event::ChatCleared { .. }
                    | Event::ChatRemoved { .. }
                    | Event::MessageDeleted { .. }
                    | Event::Media { .. }
            )
        {
            self.plugins.tap(&self.archive, event);
        }
        if matches!(event, Event::Link(LinkStatus::Connected)) && self.plugins.has_sends() {
            let resume = Op::Made(Box::new(gate_made::Op::Resume));
            let _ = self.commands.send(Command::Plugin(Box::new(resume)));
        }
        let newest = match event {
            Event::EditRefused { chat, id, .. } => {
                let of = |(known, message): &(String, String)| {
                    message == id && (known == chat || self.canonical_str(known) == *chat)
                };
                let edits = self.edits.iter().filter(|(message, _)| of(message));
                edits.map(|(_, edits)| edits.sent).max()
            }
            _ => None,
        };
        self.plugins.swallows(event, newest)
    }

    pub(super) fn plugins_unlinked(&mut self) {
        self.gathering.commands.clear();
        self.gathering.unsure.clear();
        self.gathering.open = false;
        self.outbox(|outbox, _, out, _| outbox.unlinked(out));
        self.plugins.unlinked(&self.archive);
        // Each account's folder is in one beside the plugins'.
        if let Some(state) = self.dirs.state.parent().and_then(|path| path.parent()) {
            let folder = state.join("plugins");
            crate::plugins::legacy::snapshot::forget_account(&folder, self.dirs.id.as_str());
        }
    }

    /// Has the outbox do something, then sends what that released.
    fn outbox<R>(
        &mut self,
        act: impl FnOnce(&mut Outbox, &Connection, &mut dyn Outside, Now) -> R,
    ) -> R {
        let result = self.outbox_alone(act);
        self.send_released();
        result
    }

    fn outbox_alone<R>(
        &mut self,
        act: impl FnOnce(&mut Outbox, &Connection, &mut dyn Outside, Now) -> R,
    ) -> R {
        let mut gate = std::mem::take(&mut self.plugins);
        gate.connected = self.connected_client().is_some();
        let may_send = |ticket: &Ticket| self.may_release(ticket);
        let result = gate.with_outbox(&self.archive, &self.commands, &may_send, act);
        self.plugins = gate;
        self.arm_outbox();
        result
    }

    /// Comes back when something a held send waits for has taken too long.
    /// Opens the log of changes, before anything writes to the messages.
    pub(super) fn open_change_log(&mut self) {
        let cache = self.dirs.media_cache_dir();
        let left = self
            .plugins
            .open_changes(&self.archive, &self.dirs.state, cache);
        self.drop_unused(&left);
        self.drop_old_files();
    }

    /// Drops those of the cached files that no message needs.
    fn drop_unused(&self, files: &[std::path::PathBuf]) {
        for file in files {
            if matches!(self.archive.file_in_use(file), Ok(false)) {
                self.drop_cached_media(std::slice::from_ref(file));
            }
        }
    }

    fn drop_old_history(&self) {
        if self.plugins.takes_old_files() {
            self.drop_old_files();
        }
    }

    /// Drops the files that only the message history of before it was a plugin
    /// kept, once none of its versions needs them.
    fn drop_old_files(&self) {
        if self.archive.in_batch() {
            return;
        }
        let connection = self.archive.plugin_data();
        let dropped = history::unneeded(connection).and_then(|files| {
            if files.is_empty() {
                return Ok(());
            }
            self.drop_unused(&files);
            history::let_go(connection, &files)
        });
        if dropped.is_err() {
            log::warn!("files of the old message history may stay");
        }
    }

    fn arm_outbox(&mut self) {
        if let Some(wait) = self.plugins.arm() {
            let commands = self.commands.clone();
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                let _ = commands.send(Command::Plugin(Box::new(Op::Tick)));
            });
        }
    }

    /// Upstream's checks before a send, for one that waited.
    fn may_release(&self, ticket: &Ticket) -> Result<(), Failure> {
        if self.blocklist.contains(&self.canonical_str(&ticket.chat)) {
            return Err(refusal(Refusal::Blocked));
        }
        if ticket.kind != Kind::Edit && !self.destination_writable(&ticket.chat) {
            return Err(Failure::new(code::READ_ONLY, READ_ONLY));
        }
        if self.connected_client().is_none() {
            return Err(refusal(Refusal::Offline));
        }
        if ticket.text_left() {
            let quote = ticket.quote.as_ref().map(reply_target);
            self.quote_target(&ticket.chat, quote.as_ref())
                .map_err(refusal)?;
        }
        for part in &ticket.parts {
            if let PartKind::File { path, .. } = &part.kind
                && !path.is_file()
            {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let gone = Label::Key {
                    key: "{file} is no longer there.".to_owned(),
                    args: BTreeMap::from([("file".to_owned(), name.as_ref().into())]),
                };
                return Err(gone.into());
            }
        }
        Ok(())
    }

    /// Takes a send of the user's that a hook covers, once upstream's own
    /// checks passed, and gives any other command back.
    pub(super) fn plugin_gate(&mut self, command: Command) -> Option<Command> {
        match &command {
            Command::Sent { id, error, .. } => {
                self.plugin_sent(id, error.as_deref());
                return Some(command);
            }
            Command::Outbound {
                turn: Some(turn), ..
            } if turn.part.is_some() => {
                self.outbound_part(command);
                return None;
            }
            Command::SendText { .. }
            | Command::EditText { .. }
            | Command::SendFiles { .. }
            | Command::SendImage { .. } => {}
            _ => return Some(command),
        }
        if self.plugins.is_unsure() {
            self.make_sure(command);
            return None;
        }
        if matches!(
            command,
            Command::SendFiles { .. } | Command::SendImage { .. }
        ) {
            // Files go only to the chat they were dropped in, whatever came
            // of the rest of their Send.
            let elsewhere = |first: &Command| files_chat(first) != files_chat(&command);
            if self.gathering.commands.first().is_some_and(elsewhere) {
                self.flush_gathered();
            }
            if self.gathering.open {
                self.gathering.commands.push(command);
                return None;
            }
            return self.hold_files(vec![command]).pop();
        }
        // They come one right after the other, so this one is another Send.
        self.flush_gathered();
        self.hold_text(command)
    }

    fn flush_gathered(&mut self) {
        self.gathering.open = false;
        let commands = std::mem::take(&mut self.gathering.commands);
        for command in self.hold_files(commands) {
            self.send_as_upstream(command);
        }
    }

    /// The command goes the way it would without plugins.
    fn send_as_upstream(&mut self, command: Command) {
        match command {
            Command::SendText {
                chat,
                text,
                quoting,
                mentions,
                preview,
            } => self.send_text(chat, text, quoting, mentions, preview),
            Command::EditText {
                chat,
                id,
                text,
                mentions,
            } => self.edit_text(chat, id, text, mentions),
            Command::SendFiles {
                chat,
                paths,
                documents,
                view_once,
                caption,
                mentions,
                quoting,
            } => {
                let options = FileSendOptions {
                    documents,
                    view_once,
                };
                self.send_files(chat, paths, options, caption, mentions, quoting);
            }
            Command::SendImage {
                chat,
                width,
                height,
                rgba,
                view_once,
                caption,
                mentions,
                quoting,
            } => self.send_pasted_image(
                chat, width, height, rgba, view_once, caption, mentions, quoting,
            ),
            _ => {}
        }
    }

    /// Who has the say about a send. What upstream does not take, it refuses
    /// itself and at once, so no hook is asked for nothing.
    fn who_decides(&mut self, chat: &str, quoting: Option<&ReplyTarget>, new: &New) -> Decides {
        if Self::jid_of(chat).is_none() || self.quote_target(chat, quoting).is_err() {
            return Decides::Upstream;
        }
        if self.connected_client().is_some() {
            return Decides::Hooks;
        }
        // The connection may be back before upstream looks for it, or, for an
        // edit, before it is needed: nothing may leave unchecked that way.
        let new = new.clone();
        if self.outbox_alone(|outbox, _, out, now| outbox.covers(out, new, now)) {
            Decides::Nobody
        } else {
            Decides::Upstream
        }
    }

    fn hold_text(&mut self, command: Command) -> Option<Command> {
        if !self.plugins.may_hold() {
            return Some(command);
        }
        let (new, quoting, preview) = match &command {
            Command::SendText {
                chat,
                text,
                quoting,
                mentions,
                preview,
            } => (
                New {
                    chat: self.canonical_str(chat),
                    kind: Kind::Text,
                    text: text.clone(),
                    mentions: mentions.clone(),
                    quote: quoting.as_ref().map(quote),
                    editing: None,
                    parts: vec![PartKind::Text],
                    pressed_at: self.gathering.pressed_at,
                },
                quoting.clone(),
                preview.clone(),
            ),
            Command::EditText {
                chat,
                id,
                text,
                mentions,
            } => (
                New {
                    chat: self.canonical_str(chat),
                    kind: Kind::Edit,
                    text: text.clone(),
                    mentions: mentions.clone(),
                    quote: None,
                    editing: Some(id.clone()),
                    parts: vec![PartKind::Text],
                    pressed_at: self.gathering.pressed_at,
                },
                None,
                None,
            ),
            _ => return Some(command),
        };
        match self.who_decides(&new.chat, quoting.as_ref(), &new) {
            Decides::Upstream => return Some(command),
            Decides::Nobody => {
                self.refuse_offline(command);
                return None;
            }
            Decides::Hooks => {}
        }
        let accepted = self.outbox_alone(|outbox, db, out, now| outbox.accept(db, out, new, now));
        let passes = match accepted {
            Ok(Accepted::Pass) => Some(command),
            Ok(Accepted::Held(ticket)) => {
                self.plugins.keep_preview(&ticket, preview);
                // The window wrote the new text into the bubble already.
                if let Command::EditText { chat, id, .. } = &command {
                    self.emit_message(chat, id);
                }
                None
            }
            Err(_) => {
                self.give_up(command);
                None
            }
        };
        self.send_released();
        passes
    }

    /// The files of one Send. Gives them all back when nothing covers them.
    fn hold_files(&mut self, commands: Vec<Command>) -> Vec<Command> {
        let Some((new, quoting)) = self.files_of(&commands) else {
            return commands;
        };
        match self.who_decides(&new.chat, quoting.as_ref(), &new) {
            Decides::Upstream => return commands,
            Decides::Nobody => {
                commands
                    .into_iter()
                    .for_each(|command| self.refuse_offline(command));
                return Vec::new();
            }
            Decides::Hooks => {}
        }
        let accepted = self.outbox_alone(|outbox, db, out, now| outbox.accept(db, out, new, now));
        let passes = match accepted {
            Ok(Accepted::Pass) => commands,
            Ok(Accepted::Held(ticket)) => {
                self.encode_pictures(&ticket, commands);
                Vec::new()
            }
            Err(_) => {
                commands
                    .into_iter()
                    .for_each(|command| self.give_up(command));
                Vec::new()
            }
        };
        self.send_released();
        passes
    }

    /// The Send these commands are, if it may have to be held.
    fn files_of(&self, commands: &[Command]) -> Option<(New, Option<ReplyTarget>)> {
        if !self.plugins.may_hold() {
            return None;
        }
        let first = commands.first()?;
        let (Command::SendFiles {
            chat,
            caption,
            mentions,
            quoting,
            ..
        }
        | Command::SendImage {
            chat,
            caption,
            mentions,
            quoting,
            ..
        }) = first
        else {
            return None;
        };
        let mut parts = Vec::new();
        for command in commands {
            match command {
                Command::SendFiles {
                    paths,
                    documents,
                    view_once,
                    ..
                } => {
                    // Upstream refuses this one, and says why.
                    let once =
                        |path: &PathBuf| crate::app::Pending::view_once_media(path).is_some();
                    if *view_once
                        && (*documents || paths.len() != 1 || !paths.first().is_some_and(once))
                    {
                        return None;
                    }
                    parts.extend(paths.iter().map(|path| PartKind::File {
                        path: path.clone(),
                        document: *documents,
                        view_once: *view_once,
                    }));
                }
                Command::SendImage {
                    width,
                    height,
                    view_once,
                    ..
                } => parts.push(PartKind::Picture {
                    width: *width,
                    height: *height,
                    view_once: *view_once,
                    stored: false,
                }),
                _ => {}
            }
        }
        let new = New {
            chat: self.canonical_str(chat),
            kind: Kind::Media,
            text: caption.clone().unwrap_or_default(),
            mentions: mentions.clone(),
            quote: quoting.as_ref().map(quote),
            editing: None,
            parts,
            pressed_at: self.gathering.pressed_at,
        };
        Some((new, quoting.clone()))
    }

    /// Has the pasted pictures of a new ticket made into PNGs. Its hooks wait
    /// until they are stored.
    fn encode_pictures(&self, ticket: &str, commands: Vec<Command>) {
        let mut part = 0;
        for command in commands {
            match command {
                Command::SendFiles { paths, .. } => part += paths.len() as u32,
                Command::SendImage {
                    width,
                    height,
                    rgba,
                    ..
                } => {
                    let (ticket, commands) = (ticket.to_owned(), self.commands.clone());
                    let number = part;
                    tokio::task::spawn_blocking(move || {
                        let png = encode(width, height, &rgba);
                        let _ = commands.send(Command::Plugin(Box::new(Op::Picture {
                            ticket,
                            part: number,
                            png,
                        })));
                    });
                    part += 1;
                }
                _ => {}
            }
        }
    }

    /// A send that could not even be held goes back to the message box.
    fn give_up(&self, command: Command) {
        self.hand_back(command);
        self.emit(Event::Error(
            gettext(
                self.locale,
                "Could not save the message, so it was not sent",
            )
            .into_owned(),
        ));
    }

    /// As upstream refuses a send without a connection.
    fn refuse_offline(&self, command: Command) {
        if matches!(command, Command::EditText { .. }) {
            self.emit(Event::Error(
                gettext(self.locale, "Not connected to WhatsApp").into_owned(),
            ));
        }
        self.hand_back(command);
    }

    fn hand_back(&self, command: Command) {
        let (chat, quoting, unsent) = match command {
            Command::SendText {
                chat,
                text,
                quoting,
                ..
            } => (chat, quoting, Unsent::Text(text)),
            Command::EditText { chat, id, text, .. } => {
                self.edit_refused(chat, id, text);
                return;
            }
            Command::SendFiles {
                chat,
                paths,
                documents,
                view_once,
                caption,
                quoting,
                ..
            } => (
                chat,
                quoting,
                Unsent::Files {
                    paths,
                    documents,
                    view_once,
                    caption,
                },
            ),
            Command::SendImage {
                chat,
                width,
                height,
                rgba,
                view_once,
                caption,
                quoting,
                ..
            } => (
                chat,
                quoting,
                Unsent::Image {
                    width,
                    height,
                    rgba,
                    view_once,
                    caption,
                },
            ),
            _ => return,
        };
        self.refuse(chat, quoting, unsent, Refusal::Offline);
    }

    fn send_released(&mut self) {
        let mut next = self.plugins.next_release(true);
        while let Some(release) = next {
            self.send_release(release);
            next = self.plugins.next_release(false);
        }
        self.look_up_numbers();
    }

    fn send_release(&mut self, release: Release) {
        let Release {
            ticket,
            chat,
            kind,
            text,
            mentions,
            quote,
            editing,
            parts,
            made_by,
        } = release;
        let quoting = quote.as_ref().map(reply_target);
        let caption = Some(text.clone()).filter(|text| !text.is_empty());
        for (number, part) in parts {
            let first = number == 0;
            let command = match (part, &editing) {
                (ReleasedPart::Made(made), _) => {
                    if let Some(by) = made_by.clone() {
                        self.send_made(&ticket, number, chat.clone(), *made, quote.as_ref(), by);
                    }
                    continue;
                }
                (ReleasedPart::Text, Some(id)) => Command::EditText {
                    chat: chat.clone(),
                    id: id.clone(),
                    text: text.clone(),
                    mentions: mentions.clone(),
                },
                (ReleasedPart::Text, None) => Command::SendText {
                    chat: chat.clone(),
                    text: text.clone(),
                    quoting: quoting.clone(),
                    mentions: mentions.clone(),
                    preview: self.plugins.take_preview(&ticket),
                },
                (
                    ReleasedPart::File {
                        path,
                        document,
                        view_once,
                    },
                    _,
                ) => Command::SendFiles {
                    chat: chat.clone(),
                    paths: vec![path],
                    documents: document,
                    view_once,
                    caption: caption.clone().filter(|_| first),
                    mentions: mentions.iter().filter(|_| first).cloned().collect(),
                    quoting: quoting.clone().filter(|_| first),
                },
                (
                    ReleasedPart::Picture {
                        width,
                        height,
                        view_once,
                        png,
                    },
                    _,
                ) => {
                    let Some(rgba) = decode(&png) else {
                        self.part_ended(&ticket, number, End::Failed(not_sent().into()));
                        continue;
                    };
                    Command::SendImage {
                        chat: chat.clone(),
                        width,
                        height,
                        rgba,
                        view_once,
                        caption: caption.clone().filter(|_| first),
                        mentions: mentions.iter().filter(|_| first).cloned().collect(),
                        quoting: quoting.clone().filter(|_| first),
                    }
                }
            };
            let edits = self.edit_sequence;
            self.plugins.hand(&ticket, number);
            self.send_as_upstream(command);
            let handed = self.plugins.handed();
            if let Some(why) = handed.refused {
                self.part_ended(&ticket, number, End::Failed(why));
            } else if kind == Kind::Text {
                let end = if handed.stored {
                    End::Done
                } else {
                    End::Failed(Label::from(NOT_SAVED).into())
                };
                self.part_ended(&ticket, number, end);
            } else if editing.is_some() && self.edit_sequence > edits {
                self.plugins.edit_left(self.edit_sequence, &ticket);
            }
        }
    }

    /// The upload of a held file is done: upstream stores and sends it.
    fn outbound_part(&mut self, command: Command) {
        let Command::Outbound {
            chat,
            row,
            raw,
            turn: Some(mut turn),
        } = command
        else {
            return;
        };
        let Some(part) = turn.part.take() else { return };
        let (ticket, number) = part.arrived();
        let gate = turn.gate.clone();
        self.plugins.hand(&ticket, number);
        self.outbound(chat, *row, raw, Some(turn));
        let end = if self.plugins.handed().stored {
            End::Done
        } else if gate.is_cancelled() {
            End::Cancelled
        } else {
            End::Failed(self.plugins.take_trouble().unwrap_or_else(not_sent).into())
        };
        self.part_ended(&ticket, number, end);
    }

    fn part_ended(&mut self, ticket: &str, part: u32, end: End) -> Option<About> {
        self.outbox(|outbox, db, out, now| outbox.ended(db, out, ticket, part, end, now))
    }

    /// WhatsApp answered an edit, or a newer one took its place.
    pub(super) fn plugin_edit_settled(&mut self, chat: &str, id: &str, edit: u64) {
        let Some((ticket, refused)) = self.plugins.edit_settled(edit) else {
            return;
        };
        let accepted = refused.is_none();
        let end = refused.map_or(End::Done, |why| End::Failed(why.into()));
        let about = self.part_ended(&ticket, 0, end);
        let chat = self.canonical_str(chat);
        if accepted
            && let Some(about) = about
            && let Ok(Some(message)) = self.archive.message(&chat, id)
        {
            self.plugins.edit_stored(&self.archive, &message, about);
        }
    }

    /// Whether a message may be stored: what a later start needs to know of it
    /// is written first, when it is a held send's.
    pub(super) fn plugin_row_due(&mut self, message: &Message) -> bool {
        self.plugins.row_due(&self.archive, message)
    }

    /// Whether a text just handed to `send_text` may leave.
    pub(super) fn plugin_row_kept(&self) -> bool {
        self.plugins.row_kept()
    }

    pub(super) fn plugin_turn(&self, turn: SendTurn) -> SendTurn {
        self.plugins.with_part(turn)
    }
}

/// See [`Worker::who_decides`].
enum Decides {
    Upstream,
    Hooks,
    /// It cannot leave now, and upstream must not try.
    Nobody,
}

/// The chat a command with files goes to.
fn files_chat(command: &Command) -> Option<&str> {
    match command {
        Command::SendFiles { chat, .. } | Command::SendImage { chat, .. } => Some(chat),
        _ => None,
    }
}

fn not_sent() -> Label {
    "It could not be sent.".into()
}

fn quote(target: &ReplyTarget) -> Quote {
    Quote {
        id: target.id.clone(),
        chat: target.chat.clone(),
    }
}

fn reply_target(quote: &Quote) -> ReplyTarget {
    ReplyTarget {
        id: quote.id.clone(),
        chat: quote.chat.clone(),
    }
}

/// Fast rather than small: it is deleted once it is sent, and the hooks wait.
fn encode(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::{ExtendedColorType, ImageEncoder as _};
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Adaptive)
        .write_image(rgba, width, height, ExtendedColorType::Rgba8)
        .ok()?;
    Some(png)
}

fn decode(png: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    Some(image.into_rgba8().into_raw())
}

#[cfg(test)]
mod tests;
