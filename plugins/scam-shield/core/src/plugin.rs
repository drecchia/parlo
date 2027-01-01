//! What each delivery does. The calls are the host's ([`Host`]), and the
//! instance may end at any of them: what must last is in records.
//!
//! Bands are asked for when their message is on screen, and last for the
//! session: what an old version thought of a message is never shown.

use parlo_plugin_types::{
    Chat, ChatKind, ChatRef, Content, Error, Event, Found, GetChat, Keep, Message, MessageRef,
    Messages, Needed, Op, Owner, Page, Query, ReadMessages, Ready, Record, RecordRef, Refresh,
    SetTree, SettingRef, Toast, Tone, Tree, UiAction, UiKey, code,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::host::{Host, HostCall};
use crate::names::{self, Likeness};
use crate::signs::{self, Kind, Said, Sender, Sign, Warning, Who};
use crate::turns::Turns;
use crate::view;

const BAND: &str = "message-band";
const CHAT_MENU: &str = "chat-menu";

/// Of a chat: the words of its name, for a contact of the phone's. Nobody lists
/// the contacts to a plugin, so these are those whose chats were on screen.
const CONTACT: &str = "contact";
/// Of a chat: what its messages said of who writes, a [`Claims`].
const CLAIMS: &str = "claims";
/// Of a chat, with the [`Kind`] behind it, and in a group the person too.
const TRUST: &str = "trust/";
/// Of a message: the [`print`] of the text the user called safe.
const SAFE: &str = "safe";
/// Of a message: it has a band, which a setting or a trust may take away.
const WARNED: &str = "warned";
const PAGE: usize = 200;

/// Said in one message, and weighed with what a later one asks for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Claims {
    new_number: bool,
    relative: bool,
    /// The chat of the contact whose name was given, and how alike it was.
    name: Option<(String, bool)>,
}

pub struct Plugin<H> {
    host: H,
    turns: Turns,
}

/// A message that may have a band, and who sent it.
struct Seen {
    message: MessageRef,
    chat: ChatRef,
    group: bool,
    text: String,
    /// In a group, whose trust it is.
    sender: Option<String>,
    /// As Parlo shows it.
    name: String,
    who: Who,
}

/// What the records of a chat say of one sender.
struct Kept {
    claims: Claims,
    trusted: Vec<Kind>,
}

struct Drawn {
    warning: Warning,
    other: Option<String>,
}

impl<H: Host> Plugin<H> {
    pub fn new(host: H) -> Self {
        Self {
            host,
            turns: Turns::default(),
        }
    }

    /// A new version may see what the one before did not, and has its own words
    /// in the menus.
    pub async fn ready(&self, _: Ready) -> Result<(), Error> {
        let _turn = self.turns.turn().await;
        let mut chats: Vec<ChatRef> = Vec::new();
        for record in self.all(None, None, TRUST).await? {
            if let Owner::Chat(chat) = record.at.owner
                && !chats.contains(&chat)
            {
                chats.push(chat);
            }
        }
        for chat in chats {
            unless_gone(self.set_menu(&chat, true).await)?;
        }
        self.refresh(None).await
    }

    pub async fn needed(&self, needed: Needed) -> Result<(), Error> {
        let UiKey::Message(message) = needed.key else {
            return Ok(());
        };
        let _turn = self.turns.turn().await;
        unless_gone(self.draw(&message).await)
    }

    /// Who is looked at changed.
    pub async fn event(&self, event: Event) -> Result<(), Error> {
        if !matches!(event, Event::SettingsChanged(_)) {
            return Ok(());
        }
        let _turn = self.turns.turn().await;
        self.redraw(None).await
    }

    pub async fn ui_action(&self, action: UiAction) -> Result<(), Error> {
        let _turn = self.turns.turn().await;
        let done = match (&action.key, action.action.as_str()) {
            (UiKey::Message(message), view::SAFE) => self.safe(message, false).await,
            (UiKey::Message(message), view::TRUST) => self.safe(message, true).await,
            (UiKey::Chat(chat), view::WARN_AGAIN) => self.warn_again(chat).await,
            (UiKey::Message(message), action) if action.starts_with(view::OPEN) => {
                let chat = action[view::OPEN.len()..].to_owned();
                let account = message.account.clone();
                self.find(ChatRef { account, chat }).await
            }
            _ => Err(Error::new(code::INVALID_PARAMS, "unknown action")),
        };
        unless_gone(done)
    }

    // Looking at a message.

    /// Draws what there is to say of a message, or nothing.
    async fn draw(&self, message: &MessageRef) -> Result<(), Error> {
        let drawn = match self.see(message).await? {
            Some(seen) => self.weigh(&seen).await?,
            None => None,
        };
        let warned = of_message(message, WARNED);
        let known: Option<bool> = self.call(HostCall::StoreGet(warned.clone())).await?;
        // First the record: a band without one could not be taken away.
        match (&drawn, known) {
            (Some(_), None) => {
                self.batch(vec![Op::Put(Record::new(warned, json!(true)))])
                    .await?;
            }
            (None, Some(_)) => self.batch(vec![Op::Delete(warned)]).await?,
            _ => {}
        }
        let tree = drawn.map(|drawn| view::band(&drawn.warning, drawn.other.as_deref()));
        self.set_band(message, tree.map(Tree::Band)).await
    }

    /// Reads a message, unless it is of somebody the user wants no look at.
    async fn see(&self, message: &MessageRef) -> Result<Option<Seen>, Error> {
        let Message {
            content,
            from_me,
            sender,
            ..
        } = self.read(message).await?;
        let Some(text) = text_of(content).filter(|_| !from_me) else {
            return Ok(None);
        };
        let Chat { chat, name, kind } = self.chat(chat_of(message)).await?;
        let group = match kind {
            ChatKind::Direct => false,
            ChatKind::Group => true,
            _ => return Ok(None),
        };
        let (name, who) = if group {
            // The name that comes with the message may be that of a profile and
            // does not say so. A chat with them does.
            let account = message.account.clone();
            let person = ChatRef {
                account,
                chat: sender.clone(),
            };
            match self.chat(person).await {
                Ok(chat) => (chat.name, None),
                Err(error) if is_gone(&error) => (String::new(), Some(Who::Unknown)),
                Err(error) => return Err(error),
            }
        } else {
            (name, None)
        };
        let who = who.unwrap_or(match names::is_saved(&name) {
            true => Who::Saved,
            false => Who::Stranger,
        });
        if !group {
            self.learn(&chat, (who == Who::Saved).then_some(name.as_str()))
                .await?;
        }
        if (who == Who::Saved && !self.setting("known").await?)
            || (group && !self.setting("groups").await?)
        {
            return Ok(None);
        }
        Ok(Some(Seen {
            message: message.clone(),
            chat,
            group,
            text,
            sender: group.then_some(sender),
            name,
            who,
        }))
    }

    /// Remembers the name of a contact, or forgets that of who is none any
    /// more.
    async fn learn(&self, chat: &ChatRef, name: Option<&str>) -> Result<(), Error> {
        let at = of_chat(chat, CONTACT);
        let key = name.map(names::key).filter(|key| !key.is_empty());
        let known: Option<String> = self.call(HostCall::StoreGet(at.clone())).await?;
        if known == key {
            return Ok(());
        }
        let op = match key {
            Some(key) => Op::Put(Record::new(at, json!(key))),
            None => Op::Delete(at),
        };
        self.batch(vec![op]).await
    }

    async fn weigh(&self, seen: &Seen) -> Result<Option<Drawn>, Error> {
        let safe = HostCall::StoreGet(of_message(&seen.message, SAFE));
        if self.call::<Option<String>>(safe).await? == Some(print(&seen.text)) {
            return Ok(None);
        }
        let said = signs::read(&seen.text);
        let Kept { claims, trusted } = self.kept(seen).await?;
        let here = self.same_name(seen, &said).await?;
        if seen.who == Who::Stranger && !seen.group {
            self.claim(seen, &said, &claims, here.as_ref()).await?;
        }
        let (name, name_is_here) = match (here, &claims.name) {
            (Some((chat, like)), _) => (Some((chat, like)), true),
            // The contact may be gone, or locked, by now.
            (None, Some((chat, whole))) if self.is_contact(&seen.chat, chat).await? => {
                let like = if *whole {
                    Likeness::Whole
                } else {
                    Likeness::First
                };
                (Some((chat.clone(), like)), false)
            }
            _ => (self.same_profile(seen, &said).await?, false),
        };
        let sender = Sender {
            who: seen.who,
            name: name.as_ref().map(|(_, like)| *like),
            name_is_here,
            said_new_number: claims.new_number,
            said_relative: claims.relative,
        };
        Ok(signs::judge(&said, sender, &trusted).map(|warning| {
            let named = |sign: &Sign| matches!(sign, Sign::Name | Sign::NewNumber { .. });
            let other = name.filter(|_| warning.signs.iter().any(named));
            Drawn {
                warning,
                other: other.map(|(chat, _)| chat),
            }
        }))
    }

    /// Keeps what a message says of who writes. What came before it on screen
    /// may weigh more now.
    async fn claim(
        &self,
        seen: &Seen,
        said: &Said,
        before: &Claims,
        name: Option<&(String, Likeness)>,
    ) -> Result<(), Error> {
        let now = Claims {
            new_number: before.new_number || said.new_number,
            relative: before.relative || said.relative,
            // The likest that was given.
            name: match (&before.name, name) {
                (Some((_, false)) | None, Some((chat, like)))
                    if *like >= Likeness::Whole || before.name.is_none() =>
                {
                    Some((chat.clone(), *like >= Likeness::Whole))
                }
                (before, _) => before.clone(),
            },
        };
        if now == *before {
            return Ok(());
        }
        let at = of_chat(&seen.chat, CLAIMS);
        self.batch(vec![Op::Put(Record::new(at, json!(now)))])
            .await?;
        // Those that were drawn come before this one's own band.
        for message in self.warned(Some(&seen.chat)).await? {
            if message != seen.message {
                self.set_band(&message, None).await?;
            }
        }
        self.refresh(Some(&seen.chat)).await
    }

    /// The contact whose name the message gives as the sender's.
    async fn same_name(
        &self,
        seen: &Seen,
        said: &Said,
    ) -> Result<Option<(String, Likeness)>, Error> {
        if seen.who != Who::Stranger || said.names.is_empty() {
            return Ok(None);
        }
        self.contact_named(seen, |contact| {
            let like = said.names.iter();
            like.filter_map(|name| names::alike(name, contact)).max()
        })
        .await
    }

    /// The contact whose name is on the sender's profile. It is looked for only
    /// where it would count.
    async fn same_profile(
        &self,
        seen: &Seen,
        said: &Said,
    ) -> Result<Option<(String, Likeness)>, Error> {
        let asks = said.money.is_some() || said.code;
        match names::of_profile(&seen.name) {
            Some(profile) if asks => {
                let alike = |contact: &str| names::alike(&profile, contact);
                self.contact_named(seen, alike).await
            }
            _ => Ok(None),
        }
    }

    async fn contact_named(
        &self,
        seen: &Seen,
        alike: impl Fn(&str) -> Option<Likeness>,
    ) -> Result<Option<(String, Likeness)>, Error> {
        let account = Some(seen.chat.account.as_str());
        let mut found: Vec<(Likeness, String)> = Vec::new();
        for record in self.all(account, None, CONTACT).await? {
            if let Owner::Chat(contact) = &record.at.owner
                && let Some(like) = record.value.as_str().and_then(&alike)
            {
                found.push((like, contact.chat.clone()));
            }
        }
        // The likest first, and of those always the same one.
        found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        for (like, contact) in found {
            if self.is_contact(&seen.chat, &contact).await? {
                return Ok(Some((contact, like)));
            }
        }
        Ok(None)
    }

    /// Whether the chat is still there, may be seen and is of a contact.
    async fn is_contact(&self, beside: &ChatRef, chat: &str) -> Result<bool, Error> {
        let chat = ChatRef {
            account: beside.account.clone(),
            chat: chat.to_owned(),
        };
        match self.chat(chat).await {
            Ok(chat) => Ok(names::is_saved(&chat.name)),
            Err(error) if is_gone(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn kept(&self, seen: &Seen) -> Result<Kept, Error> {
        let mut kept = Kept {
            claims: Claims::default(),
            trusted: Vec::new(),
        };
        let owner = Owner::Chat(seen.chat.clone());
        for record in self.all(None, Some(owner), "").await? {
            if record.at.key == CLAIMS && seen.who == Who::Stranger {
                // One a later version wrote counts as none.
                kept.claims = serde_json::from_value(record.value).unwrap_or_default();
            } else if let Some(kind) = trusted_for(&record.at.key, seen.sender.as_deref()) {
                kept.trusted.push(kind);
            }
        }
        Ok(kept)
    }

    // What the user says.

    /// The warning goes, for the text as it is now.
    async fn safe(&self, message: &MessageRef, trusts: bool) -> Result<(), Error> {
        let Some(seen) = self.see(message).await? else {
            return self.draw(message).await;
        };
        let warning = self.weigh(&seen).await?.map(|drawn| drawn.warning);
        let safe = Record::new(of_message(message, SAFE), json!(print(&seen.text)));
        let mut ops = vec![Op::Put(safe), Op::Delete(of_message(message, WARNED))];
        if signs::read(&seen.text).new_number {
            // The user knows who it is.
            ops.push(Op::Delete(of_chat(&seen.chat, CLAIMS)));
        }
        if let Some(warning) = warning.filter(|_| trusts) {
            ops.extend(warning.trust.iter().map(|kind| {
                let key = trust_key(kind, seen.sender.as_deref());
                Op::Put(Record::new(of_chat(&seen.chat, key), json!(true)))
            }));
        }
        self.batch(ops).await?;
        self.set_band(message, None).await?;
        if trusts {
            self.set_menu(&seen.chat, true).await?;
        }
        self.redraw(Some(&seen.chat)).await
    }

    async fn warn_again(&self, chat: &ChatRef) -> Result<(), Error> {
        let owner = Owner::Chat(chat.clone());
        let trust = self.all(None, Some(owner), TRUST).await?;
        if !trust.is_empty() {
            let ops = trust.into_iter().map(|record| Op::Delete(record.at));
            self.batch(ops.collect()).await?;
        }
        self.set_menu(chat, false).await?;
        self.redraw(Some(chat)).await
    }

    /// A plugin cannot open a chat, and a notice about one can.
    async fn find(&self, chat: ChatRef) -> Result<(), Error> {
        let toast = match self.chat(chat).await {
            Ok(Chat { chat, name, .. }) => Toast {
                text: view::found(&name),
                tone: Tone::Neutral,
                chat: Some(chat),
            },
            Err(error) if is_gone(&error) => Toast {
                text: view::not_found(),
                tone: Tone::Warning,
                chat: None,
            },
            Err(error) => return Err(error),
        };
        self.call::<Value>(HostCall::UiToast(toast)).await.map(drop)
    }

    // Drawing again.

    /// Looks again at the messages with a band, and at those on screen without
    /// one.
    async fn redraw(&self, chat: Option<&ChatRef>) -> Result<(), Error> {
        for message in self.warned(chat).await? {
            if let Err(error) = unless_gone(self.draw(&message).await) {
                // The others have their turn all the same.
                self.host.log(&format!("a band: {}", error.code));
            }
        }
        self.refresh(chat).await
    }

    async fn warned(&self, chat: Option<&ChatRef>) -> Result<Vec<MessageRef>, Error> {
        let account = chat.map(|chat| chat.account.as_str());
        let warned = self.all(account, None, WARNED).await?;
        let of_message = warned
            .into_iter()
            .filter_map(|record| match record.at.owner {
                Owner::Message(message) => Some(message),
                _ => None,
            });
        Ok(of_message
            .filter(|message| chat.is_none_or(|chat| chat_of(message) == *chat))
            .collect())
    }

    async fn refresh(&self, chat: Option<&ChatRef>) -> Result<(), Error> {
        let refresh = Refresh {
            anchor: BAND.to_owned(),
            chat: chat.cloned(),
        };
        self.call::<Value>(HostCall::UiRefresh(refresh))
            .await
            .map(drop)
    }

    async fn set_band(&self, message: &MessageRef, tree: Option<Tree>) -> Result<(), Error> {
        let key = UiKey::Message(message.clone());
        self.set_tree(BAND, key, tree, Keep::Session).await
    }

    async fn set_menu(&self, chat: &ChatRef, has: bool) -> Result<(), Error> {
        let key = UiKey::Chat(chat.clone());
        let tree = has.then(|| Tree::Menu(view::menu()));
        self.set_tree(CHAT_MENU, key, tree, Keep::Stored).await
    }

    // Calls.

    async fn call<T: DeserializeOwned>(&self, call: HostCall) -> Result<T, Error> {
        let answer = self.host.call(call).await?;
        serde_json::from_value(answer)
            .map_err(|_| Error::new(code::FAILED, "Parlo's answer was not understood"))
    }

    async fn set_tree(
        &self,
        anchor: &str,
        key: UiKey,
        tree: Option<Tree>,
        keep: Keep,
    ) -> Result<(), Error> {
        self.call::<Value>(HostCall::UiSet(SetTree {
            anchor: anchor.to_owned(),
            key,
            tree,
            keep,
            at: None,
        }))
        .await
        .map(drop)
    }

    async fn batch(&self, ops: Vec<Op>) -> Result<(), Error> {
        self.call::<Value>(HostCall::StoreBatch(ops))
            .await
            .map(drop)
    }

    async fn all(
        &self,
        account: Option<&str>,
        owner: Option<Owner>,
        prefix: &str,
    ) -> Result<Vec<Record>, Error> {
        let mut all = Vec::new();
        let mut after = None;
        loop {
            let page: Page = self
                .call(HostCall::StoreList(Query {
                    account: account.map(str::to_owned),
                    owner: owner.clone(),
                    prefix: prefix.to_owned(),
                    after,
                    limit: Some(PAGE),
                    shared: None,
                }))
                .await?;
            all.extend(page.records);
            after = page.after;
            if after.is_none() {
                return Ok(all);
            }
        }
    }

    async fn setting(&self, key: &str) -> Result<bool, Error> {
        let setting = SettingRef {
            key: key.to_owned(),
            chat: None,
        };
        let value: Option<bool> = self.call(HostCall::StoreSetting(setting)).await?;
        Ok(value.unwrap_or_default())
    }

    async fn chat(&self, chat: ChatRef) -> Result<Chat, Error> {
        self.call(HostCall::ChatsGet(GetChat { chat })).await
    }

    async fn read(&self, message: &MessageRef) -> Result<Message, Error> {
        let read = ReadMessages {
            messages: vec![message.clone()],
            copy: false,
        };
        let Messages { messages } = self.call(HostCall::MessagesRead(read)).await?;
        match messages.into_iter().next() {
            Some(Found::Message(message)) => Ok(message),
            Some(Found::Error(error)) => Err(error),
            None => Err(Error::new(code::GONE, "no such message")),
        }
    }
}

fn text_of(content: Content) -> Option<String> {
    match content {
        Content::Text { text } | Content::Interactive { text } => Some(text),
        Content::Image { caption, .. }
        | Content::Video { caption, .. }
        | Content::Document { caption, .. }
        | Content::GroupInvitation { caption, .. } => caption,
        _ => None,
    }
}

/// Tells one text from another, so that an edited message is looked at anew.
/// The same in every version, unlike the standard library's: FNV-1a.
fn print(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

fn trust_key(kind: &Kind, sender: Option<&str>) -> String {
    let kind = kind.name();
    match sender {
        Some(sender) => format!("{TRUST}{kind}/{sender}"),
        None => format!("{TRUST}{kind}"),
    }
}

/// What a record says that this sender is trusted for, if it is about them.
fn trusted_for(key: &str, sender: Option<&str>) -> Option<Kind> {
    let kind = key.strip_prefix(TRUST)?;
    Kind::of_name(match sender {
        Some(sender) => kind.strip_suffix(sender)?.strip_suffix('/')?,
        None => kind,
    })
}

/// Removed, or not for this plugin to see any more.
fn is_gone(error: &Error) -> bool {
    matches!(error.code.as_str(), code::GONE | code::OUT_OF_SCOPE)
}

fn unless_gone(done: Result<(), Error>) -> Result<(), Error> {
    match done {
        Err(error) if is_gone(&error) => Ok(()),
        done => done,
    }
}

fn of_chat(chat: &ChatRef, key: impl Into<String>) -> RecordRef {
    RecordRef::new(Owner::Chat(chat.clone()), key)
}

fn of_message(message: &MessageRef, key: impl Into<String>) -> RecordRef {
    RecordRef::new(Owner::Message(message.clone()), key)
}

fn chat_of(message: &MessageRef) -> ChatRef {
    ChatRef {
        account: message.account.clone(),
        chat: message.chat.clone(),
    }
}
