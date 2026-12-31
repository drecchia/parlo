//! Whole stories against a small host that keeps records, trees and held
//! sends as the contract says, and shows what the user would see.

use std::collections::{BTreeMap, VecDeque};

use parlo_plugin_types::{
    Arg, ChatRef, Completion, Content, Error, Found, Keep, Label, Message, MessageRef, Messages,
    Node, Op, Owner, Page, Record, RecordRef, Ticket, TicketRef, TicketState, Tree, UiKey, code,
};
use serde_json::{Value, json};
use translation_core::{HostCall, Output, Plugin};

const HELD: &str = "Send or edit the translation waiting above first";

struct World {
    plugin: Plugin,
    calls: VecDeque<(u64, HostCall)>,
    /// Requests to a model and pauses kept unanswered while `slow`.
    unanswered: VecDeque<(u64, HostCall)>,
    slow: bool,
    deliveries: u32,

    records: BTreeMap<RecordRef, Value>,
    /// By anchor and key. `None`: nothing to draw.
    stored: BTreeMap<String, Option<Tree>>,
    session: BTreeMap<String, Tree>,
    refreshed: Vec<String>,
    settings: BTreeMap<String, Value>,
    messages: BTreeMap<String, String>,
    tickets: BTreeMap<String, Ticket>,
    box_in_use: bool,
    store_down: bool,
    /// What Parlo kept from before, by item, while it is not filed.
    old: Option<BTreeMap<&'static str, Vec<Value>>>,

    replies: VecDeque<Result<String, Error>>,
    /// The model and the text of each request.
    asked: Vec<(String, String)>,
    /// What went out: a click's text, `None` for as typed.
    released: Vec<(Option<String>, String)>,
    given_back: Vec<String>,
    toasts: Vec<String>,
    results: Vec<(String, Result<Value, Error>)>,
}

fn chat() -> ChatRef {
    ChatRef {
        account: "1".into(),
        chat: "ana".into(),
    }
}

fn message(id: &str) -> MessageRef {
    MessageRef {
        account: "1".into(),
        chat: "ana".into(),
        id: id.into(),
    }
}

fn ticket(id: &str) -> TicketRef {
    TicketRef {
        account: "1".into(),
        chat: "ana".into(),
        ticket: id.into(),
    }
}

fn place(anchor: &str, key: &UiKey) -> String {
    format!("{anchor} {}", json!(key))
}

fn said(label: &Label) -> String {
    match label {
        Label::Text(text) => text.clone(),
        Label::Verbatim { verbatim } => verbatim.clone(),
        Label::Key { key, args } => args.iter().fold(key.clone(), |text, (name, value)| {
            let value = match value {
                Arg::Text(value) => value.clone(),
                Arg::Label(value) => said(value),
                Arg::Moment { .. } => panic!("no moments here"),
            };
            text.replace(&format!("{{{name}}}"), &value)
        }),
    }
}

/// The lines of a band, buttons in brackets.
fn lines(node: &Node) -> Vec<String> {
    match node {
        Node::Stack { children, .. } => children.iter().flat_map(lines).collect(),
        Node::Text { spans, markup, .. } => {
            let spans = spans.iter().map(|span| said(&span.text));
            vec![spans.chain(markup.clone()).collect()]
        }
        Node::Progress { label } => vec![said(label)],
        Node::Button {
            label,
            menu_only: false,
            if_changed: false,
            ..
        } => vec![format!("[{}]", said(label))],
        _ => Vec::new(),
    }
}

fn action_of(node: &Node, button: &str) -> Option<String> {
    match node {
        Node::Stack { children, .. } => children.iter().find_map(|node| action_of(node, button)),
        Node::Button {
            label,
            action,
            if_changed: false,
            ..
        } if said(label) == button => Some(action.clone()),
        _ => None,
    }
}

impl World {
    /// Portuguese is ours; the chat translates and its contact writes English.
    fn new() -> Self {
        let settings = [
            ("enabled", json!(true)),
            ("provider", json!("p1")),
            ("classifier-model", json!("classifier")),
            ("model", json!("translator")),
            ("my-language", json!("Portuguese")),
            ("preview", json!(true)),
            ("auto", json!(true)),
            ("contact-language", json!("English")),
        ];
        Self {
            plugin: Plugin::default(),
            calls: VecDeque::new(),
            unanswered: VecDeque::new(),
            slow: false,
            deliveries: 0,
            records: BTreeMap::new(),
            stored: BTreeMap::new(),
            session: BTreeMap::new(),
            refreshed: Vec::new(),
            settings: settings.map(|(key, value)| (key.into(), value)).into(),
            messages: BTreeMap::new(),
            tickets: BTreeMap::new(),
            box_in_use: false,
            store_down: false,
            old: None,
            replies: VecDeque::new(),
            asked: Vec::new(),
            released: Vec::new(),
            given_back: Vec::new(),
            toasts: Vec::new(),
            results: Vec::new(),
        }
    }

    fn deliver(&mut self, step: impl FnOnce(&mut Plugin, String) -> Vec<Output>) -> String {
        self.deliveries += 1;
        let id = format!("d{}", self.deliveries);
        let out = step(&mut self.plugin, id.clone());
        self.take(out);
        id
    }

    fn take(&mut self, out: Vec<Output>) {
        for output in out {
            match output {
                Output::Call { id, call } => self.calls.push_back((id, call)),
                Output::Done { delivery, result } => self.results.push((delivery, result)),
            }
        }
    }

    fn run(&mut self) {
        while self.step(true) {}
    }

    /// Makes the oldest call. Without `answered`, the instance never hears.
    fn step(&mut self, answered: bool) -> bool {
        let Some((id, call)) = self.calls.pop_front() else {
            return false;
        };
        if self.slow && matches!(call, HostCall::LlmChat(_) | HostCall::Sleep(_)) {
            self.unanswered.push_back((id, call));
            return true;
        }
        let answer = self.perform(call);
        if answered {
            let out = self.plugin.answer(id, answer);
            self.take(out);
        }
        true
    }

    /// The oldest request or pause ends.
    fn goes_on(&mut self) {
        let (id, call) = self.unanswered.pop_front().expect("something waits");
        let answer = self.perform(call);
        let out = self.plugin.answer(id, answer);
        self.take(out);
        self.run();
    }

    /// The instance ends, and the bands of the session with it.
    fn dies(&mut self) {
        self.plugin = Plugin::default();
        self.calls.clear();
        self.unanswered.clear();
        self.session.clear();
        self.slow = false;
    }

    fn perform(&mut self, call: HostCall) -> Result<Value, Error> {
        if self.store_down && matches!(call, HostCall::StoreBatch(_)) {
            return Err(Error::new(code::UNAVAILABLE, "locked"));
        }
        Ok(match call {
            HostCall::Info => json!({ "locale": "pt-BR" }),
            HostCall::Sleep(_) | HostCall::Log(_) => Value::Null,
            HostCall::StoreGet(at) => self.records.get(&at).cloned().unwrap_or_default(),
            HostCall::StoreList(query) => {
                let of_account = |owner: &Owner| match (&query.account, owner) {
                    (None, _) => true,
                    (Some(account), Owner::Message(of)) => of.account == *account,
                    (Some(account), Owner::Ticket(of)) => of.account == *account,
                    (Some(account), Owner::Chat(of)) => of.account == *account,
                    (Some(_), Owner::None(_)) => false,
                };
                let all: Vec<_> = self
                    .records
                    .iter()
                    .filter(|(at, _)| at.key.starts_with(&query.prefix) && of_account(&at.owner))
                    .collect();
                // Pages of two, so that more than one is read.
                let from: usize = query.after.map_or(0, |after| after.parse().unwrap());
                let records = all.iter().skip(from).take(2);
                json!(Page {
                    records: records
                        .map(|(at, value)| Record {
                            at: (*at).clone(),
                            value: (*value).clone(),
                        })
                        .collect(),
                    after: (from + 2 < all.len()).then(|| (from + 2).to_string()),
                })
            }
            HostCall::StoreBatch(ops) => {
                for op in &ops {
                    if let Op::Put(record) = op
                        && let Owner::Ticket(of) = &record.at.owner
                        && !self.tickets.contains_key(&of.ticket)
                    {
                        return Err(Error::new(code::GONE, "the send ended"));
                    }
                }
                for op in ops {
                    match op {
                        Op::Put(record) => {
                            self.records.insert(record.at, record.value);
                        }
                        Op::Delete(at) => {
                            self.records.remove(&at);
                        }
                    }
                }
                Value::Null
            }
            HostCall::StoreSetting(setting) => {
                self.settings.get(&setting.key).cloned().unwrap_or_default()
            }
            HostCall::StoreSetSetting(set) => {
                if set.cause != Some(format!("d{}", self.deliveries)) {
                    return Err(Error::new(code::NEEDS_GESTURE, "not the user's"));
                }
                self.settings.insert(set.key, set.value);
                Value::Null
            }
            HostCall::MessagesRead(read) => json!(Messages {
                messages: read
                    .messages
                    .into_iter()
                    .map(|message| match self.messages.get(&message.id) {
                        Some(text) => Found::Message(Message {
                            message,
                            content: Content::Text { text: text.clone() },
                            from_me: false,
                        }),
                        None => Found::Error(Error::new(code::GONE, "deleted")),
                    })
                    .collect(),
            }),
            HostCall::LlmChat(request) => {
                let text = &request.messages[1].content;
                let text = text
                    .trim_start_matches("<text>\n")
                    .trim_end_matches("\n</text>");
                self.asked.push((request.model.clone(), text.to_owned()));
                let reply = match self.replies.pop_front() {
                    Some(reply) => reply?,
                    None if request.model == "classifier" => "TRANSLATE".to_owned(),
                    None => format!("<{text}>"),
                };
                json!(Completion {
                    text: reply,
                    tokens: 10
                })
            }
            HostCall::OutboxStatus(of) => json!(self.ticket(&of.ticket)?),
            HostCall::OutboxResolve(resolve) => {
                self.ticket(&resolve.ticket)?;
                self.tickets.get_mut(&resolve.ticket).expect("found").holder = None;
                self.released.push((resolve.text, resolve.cause));
                Value::Null
            }
            HostCall::OutboxRestore(restore) => {
                self.ticket(&restore.ticket)?;
                if self.box_in_use {
                    return Err(Error::new(code::BUSY, "the message box is in use"));
                }
                self.ends(&restore.ticket);
                self.given_back.push(restore.ticket);
                Value::Null
            }
            HostCall::UiSet(set) => {
                let at = place(&set.anchor, &set.key);
                match (set.tree, set.keep) {
                    (Some(tree), Keep::Session) => {
                        self.session.insert(at, tree);
                    }
                    (None, Keep::Session) => {
                        self.session.remove(&at);
                    }
                    (tree, Keep::Stored) => {
                        self.session.remove(&at);
                        self.stored.insert(at, tree);
                    }
                }
                Value::Null
            }
            HostCall::UiRefresh(refresh) => {
                self.stored
                    .retain(|at, tree| tree.is_some() || !at.starts_with(&refresh.anchor));
                self.refreshed.push(refresh.anchor);
                Value::Null
            }
            HostCall::LegacyRead(request) => {
                let nothing = || Error::new(code::CAPABILITY_DENIED, "nothing");
                let old = self.old.as_ref().ok_or_else(nothing)?;
                let old = &old[request.item.as_str()];
                // Two at a time, so that there are pages.
                let from: usize = request.cursor.map_or(0, |cursor| cursor.parse().unwrap());
                let rows: Vec<_> = old.iter().skip(from).take(2).cloned().collect();
                let cursor = (from + 2 < old.len()).then(|| (from + 2).to_string());
                json!({ "rows": rows, "cursor": cursor })
            }
            HostCall::LegacyFinish(done) => {
                assert!(!done.skipped);
                self.old = None;
                Value::Null
            }
            HostCall::UiToast(toast) => {
                self.toasts.push(said(&toast.text));
                Value::Null
            }
        })
    }

    fn ticket(&self, id: &str) -> Result<Ticket, Error> {
        let ended = || Error::new(code::GONE, "the send ended");
        self.tickets.get(id).cloned().ok_or_else(ended)
    }

    /// The send left, or the user edited or deleted it.
    fn ends(&mut self, id: &str) {
        self.tickets.remove(id);
        self.records
            .retain(|at, _| !matches!(&at.owner, Owner::Ticket(of) if of.ticket == id));
    }

    /// The user presses Send. The hook's delivery, not run yet.
    fn sends(&mut self, id: &str, text: &str) -> String {
        self.tickets.insert(
            id.into(),
            Ticket {
                ticket: id.into(),
                chat: chat(),
                state: TicketState::Checking,
                holder: Some("parlo.translation".into()),
                text: text.into(),
                mentions: Vec::new(),
            },
        );
        self.hook(id, text)
    }

    fn hook(&mut self, id: &str, text: &str) -> String {
        let hook = json!({
            "stage": "transform", "ticket": id, "chat": chat(), "kind": "text", "text": text
        });
        self.deliver(|plugin, id| plugin.hook(id, serde_json::from_value(hook).unwrap()))
    }

    /// A delivery's verdict, as its name and what it says or sends.
    fn verdict(&self, delivery: &str) -> (String, String) {
        let (_, result) = self
            .results
            .iter()
            .find(|(id, _)| id == delivery)
            .expect("a verdict");
        let verdict = result.as_ref().expect("no failure");
        let said = match verdict.get("reason") {
            Some(reason) => said(&serde_json::from_value(reason.clone()).unwrap()),
            None => verdict["text"].as_str().unwrap_or("as typed").to_owned(),
        };
        (verdict["verdict"].as_str().unwrap().to_owned(), said)
    }

    /// The message shows on screen, without a band.
    fn shows(&mut self, id: &str, text: &str) {
        self.messages.insert(id.into(), text.into());
        self.needed("message-band", UiKey::Message(message(id)));
        self.run();
    }

    fn needed(&mut self, anchor: &str, key: UiKey) {
        let needed = json!({ "anchor": anchor, "key": key });
        self.deliver(|plugin, id| plugin.ui_needed(id, serde_json::from_value(needed).unwrap()));
    }

    fn acts(&mut self, anchor: &str, key: &UiKey, action: &Value, values: &Value) -> String {
        let action = json!({
            "anchor": anchor, "key": key, "action": action.to_string(), "values": values
        });
        let delivery = self
            .deliver(|plugin, id| plugin.ui_action(id, serde_json::from_value(action).unwrap()));
        self.run();
        delivery
    }

    fn translate_to(&mut self, id: &str, language: &str) {
        let action = json!({ "translate": { "target": language, "asked": true } });
        self.acts(
            "message-menu",
            &UiKey::Message(message(id)),
            &action,
            &json!({}),
        );
    }

    /// Presses a button that is on screen.
    fn press(&mut self, anchor: &str, key: &UiKey, button: &str) -> String {
        let at = place(anchor, key);
        let tree = self.session.get(&at).cloned();
        let Some(Tree::Band(node)) = tree.or_else(|| self.stored.get(&at).cloned().flatten())
        else {
            panic!("no band at {at}")
        };
        let action = action_of(&node, button).unwrap_or_else(|| panic!("no {button}"));
        self.acts(
            anchor,
            key,
            &serde_json::from_str(&action).unwrap(),
            &json!({}),
        )
    }

    fn band(&self, anchor: &str, key: &UiKey) -> Vec<String> {
        let at = place(anchor, key);
        let stored = || self.stored.get(&at).and_then(Option::as_ref);
        match self.session.get(&at).or_else(stored) {
            Some(Tree::Band(node)) => lines(node),
            _ => Vec::new(),
        }
    }

    fn under(&self, id: &str) -> Vec<String> {
        self.band("message-band", &UiKey::Message(message(id)))
    }

    fn card(&self, id: &str) -> Vec<String> {
        self.band("ticket-band@1", &UiKey::Ticket(ticket(id)))
    }

    fn ready(&mut self, reason: &str) {
        let ready = json!({ "reason": reason });
        self.deliver(|plugin, id| plugin.ready(id, serde_json::from_value(ready).unwrap()));
        self.run();
    }

    fn event(&mut self, event: Value) {
        self.deliver(|plugin, id| plugin.event(id, serde_json::from_value(event).unwrap()));
        self.run();
    }
}

fn card(id: &str) -> UiKey {
    UiKey::Ticket(ticket(id))
}

fn refused(code: &str) -> Result<String, Error> {
    Err(Error::new(code, "The provider answered HTTP 503 for m"))
}

const TRANSLATED: [&str; 2] = ["Translated to Portuguese", "<hi>"];

#[test]
fn a_message_on_screen_is_translated_once_and_stays() {
    let mut world = World::new();
    world.slow = true;
    world.shows("m", "hi");
    assert_eq!(world.under("m"), ["Translating to Portuguese…"]);
    world.goes_on();
    world.goes_on();
    assert_eq!(world.under("m"), TRANSLATED);
    let asked = [("classifier", "hi"), ("translator", "hi")];
    assert_eq!(world.asked, asked.map(|(m, t)| (m.into(), t.into())));
    // It needs no plugin, and is not paid for twice when the tree was lost.
    world.dies();
    assert_eq!(world.under("m"), TRANSLATED);
    world.stored.clear();
    world.shows("m", "hi");
    assert_eq!(world.under("m"), TRANSLATED);
    assert_eq!(world.asked.len(), 2);
    // Edited, it is translated again.
    world.shows("m", "hi!");
    assert_eq!(world.under("m")[1], "<hi!>");
}

#[test]
fn what_needs_no_translation_shows_no_band_and_is_not_asked_again() {
    let mut world = World::new();
    world.shows("emoji", "👍");
    assert!(world.asked.is_empty());
    world.replies.push_back(Ok("SAME".into()));
    world.shows("ours", "olá");
    for id in ["emoji", "ours"] {
        let at = place("message-band", &UiKey::Message(message(id)));
        assert_eq!(world.stored.get(&at), Some(&None), "{id}");
        assert!(world.under(id).is_empty());
    }
}

#[test]
fn another_language_replaces_the_one_on_its_way() {
    let mut world = World::new();
    world.settings.insert("auto".into(), json!(false));
    world.messages.insert("m".into(), "hi".into());
    world.slow = true;
    world.translate_to("m", "French");
    world.translate_to("m", "Klingon");
    world.goes_on();
    assert_eq!(world.under("m"), ["Translating to Klingon…"]);
    world.goes_on();
    assert_eq!(world.under("m"), ["Translated to Klingon", "<hi>"]);
    // What was typed is offered next time.
    let recent = world.records.iter().find(|(at, _)| at.key == "recent");
    assert_eq!(recent.unwrap().1, &json!(["Klingon", "French"]));
    // The French one was paid for, and is there if it is asked for again.
    world.translate_to("m", "French");
    assert_eq!(world.under("m")[0], "Translated to French");
    assert_eq!(world.asked.len(), 2);
}

#[test]
fn a_language_typed_in_the_menu_is_the_one_used() {
    let mut world = World::new();
    world.messages.insert("m".into(), "hi".into());
    world.acts(
        "message-menu",
        &UiKey::Message(message("m")),
        &json!({ "translate": { "target": "", "asked": true } }),
        &json!({ "target": " italiano " }),
    );
    assert_eq!(world.under("m")[0], "Translated to italiano");
}

#[test]
fn a_message_edited_or_hidden_meanwhile_does_not_show_the_answer() {
    let mut world = World::new();
    world.slow = true;
    for id in ["edited", "hidden"] {
        world.messages.insert(id.into(), id.into());
        world.translate_to(id, "French");
    }
    world
        .messages
        .insert("edited".into(), "another text".into());
    let hidden = UiKey::Message(message("hidden"));
    world.acts("message-band", &hidden, &json!("hide"), &json!({}));
    world.goes_on();
    world.goes_on();
    assert!(world.under("edited").is_empty());
    assert!(world.under("hidden").is_empty());
}

#[test]
fn a_failed_band_says_why_and_tries_again() {
    let mut world = World::new();
    world.messages.insert("m".into(), "hi".into());
    world.replies.push_back(refused("failed"));
    world.translate_to("m", "French");
    assert_eq!(
        world.under("m"),
        [
            "Translation failed",
            "The provider answered HTTP 503 for m",
            "[Try again]"
        ]
    );
    world.press("message-band", &UiKey::Message(message("m")), "Try again");
    assert_eq!(world.under("m"), ["Translated to French", "<hi>"]);
}

#[test]
fn a_limited_provider_is_left_alone_and_what_waited_goes_on() {
    let mut world = World::new();
    world.slow = true;
    world.shows("m", "hi");
    world.replies.push_back(refused("rate-limited"));
    world.goes_on();
    assert_eq!(world.under("m"), ["Translating to Portuguese…"]);
    // One asked for during the pause says so at once.
    world.messages.insert("n".into(), "ho".into());
    world.translate_to("n", "French");
    assert!(world.under("n")[1].contains("HTTP 429"));
    assert_eq!(world.asked.len(), 1);
    // The pause ends; the classifier, then the translation.
    for _ in 0..3 {
        world.goes_on();
    }
    assert_eq!(world.under("m"), TRANSLATED);
}

#[test]
fn a_full_queue_lets_the_oldest_be_asked_for_again() {
    let mut world = World::new();
    world.slow = true;
    for index in 0..54 {
        world.shows(&format!("m{index}"), &format!("text {index}"));
    }
    // Three run, fifty wait, and the first that waited has no band left.
    assert!(world.under("m3").is_empty());
    assert_eq!(world.under("m4"), ["Translating to Portuguese…"]);
    world.shows("m3", "text 3");
    assert_eq!(world.under("m3"), ["Translating to Portuguese…"]);
}

#[test]
fn what_is_written_waits_for_approval_and_goes_out_translated() {
    let mut world = World::new();
    world.slow = true;
    let hook = world.sends("t", "olá");
    world.run();
    assert_eq!(
        world.card("t"),
        ["Translating to English…", "[Send original]"]
    );
    world.goes_on();
    let waits = "Translation to English, not sent yet";
    assert_eq!(world.verdict(&hook), ("park".into(), waits.into()));
    assert_eq!(
        world.card("t"),
        [waits, "<olá>", "[Send original]", "[Send translation]"]
    );
    assert!(world.released.is_empty());
    // Always the translation model.
    assert_eq!(world.asked, [("translator".into(), "olá".into())]);
    let click = world.press("ticket-band@1", &card("t"), "Send translation");
    assert_eq!(world.released, [(Some("<olá>".into()), click)]);
    assert!(world.card("t").is_empty());

    // Its message shows what was written.
    world.messages.insert("sent".into(), "<olá>".into());
    world.event(json!({
        "event": "message.stored", "ref": message("sent"), "sender": "me", "from-me": true,
        "is-new": true, "live": true, "content": { "kind": "text", "text": "<olá>" },
        "original": "olá"
    }));
    assert_eq!(world.under("sent"), ["Translated to Portuguese", "olá"]);
}

#[test]
fn with_the_preview_off_only_a_translation_goes_out_by_itself() {
    let mut world = World::new();
    world.settings.insert("preview".into(), json!(false));
    let hook = world.sends("t1", "olá");
    world.run();
    assert_eq!(world.verdict(&hook), ("continue".into(), "<olá>".into()));
    world.ends("t1");

    world.replies.push_back(Ok("ok".into()));
    let hook = world.sends("t2", "ok");
    world.run();
    let same = "Already in English, not sent yet";
    assert_eq!(world.verdict(&hook), ("park".into(), same.into()));
    world.ends("t2");

    world.replies.push_back(refused("unavailable"));
    let hook = world.sends("t3", "tchau");
    world.run();
    assert_eq!(world.verdict(&hook).0, "park");
    assert!(world.released.is_empty());
    // What comes after a failure was not seen yet, so it waits.
    world.press("ticket-band@1", &card("t3"), "Try again");
    assert!(world.released.is_empty());
    let click = world.press("ticket-band@1", &card("t3"), "Send translation");
    assert_eq!(world.released, [(Some("<tchau>".into()), click)]);
}

#[test]
fn a_second_text_is_refused_until_the_first_is_gone() {
    let mut world = World::new();
    // Both at once: the second must see the first.
    let first = world.sends("t1", "olá");
    let second = world.sends("t2", "tudo bem?");
    world.run();
    assert_eq!(world.verdict(&first).0, "park");
    let (verdict, reason) = world.verdict(&second);
    assert_eq!(verdict, "stop");
    assert!(reason.starts_with(HELD));
    world.ends("t2");
    // Not even an emoji goes ahead of it, also after a restart.
    world.dies();
    let emoji = world.sends("t3", "👍");
    world.run();
    assert_eq!(world.verdict(&emoji).0, "stop");
    world.ends("t3");
    // The user edited the first: the chat is free.
    world.ends("t1");
    let next = world.sends("t4", "👍");
    world.run();
    assert_eq!(world.verdict(&next), ("continue".into(), "as typed".into()));
}

#[test]
fn sending_the_original_does_not_wait_for_the_model() {
    let mut world = World::new();
    world.slow = true;
    world.sends("t", "olá");
    world.run();
    let click = world.press("ticket-band@1", &card("t"), "Send original");
    assert_eq!(world.released, [(None, click)]);
    world.goes_on();
    // The late answer draws nothing and sends nothing.
    assert!(world.card("t").is_empty());
    assert_eq!(world.released.len(), 1);
    // And the chat is free, though the first may still be on its way.
    world.slow = false;
    let next = world.sends("t2", "tchau");
    world.run();
    assert_eq!(world.verdict(&next).0, "park");
}

#[test]
fn a_chat_turned_off_meanwhile_sends_nothing() {
    let mut world = World::new();
    world.sends("t", "olá");
    world.run();
    world.settings.insert("auto".into(), json!(false));
    world.box_in_use = true;
    world.press("ticket-band@1", &card("t"), "Send translation");
    assert!(world.toasts[0].contains("Empty the message box"));
    assert_eq!(world.card("t")[1], "<olá>");
    world.box_in_use = false;
    world.press("ticket-band@1", &card("t"), "Send translation");
    assert_eq!(world.given_back, ["t"]);
    assert!(world.toasts[1].contains("Your text is back"));
    assert!(world.released.is_empty());
}

#[test]
fn a_text_survives_the_instance_at_every_call() {
    let steps = {
        let mut world = World::new();
        world.sends("t", "olá");
        std::iter::from_fn(|| world.step(true).then_some(())).count()
    };
    assert!(steps > 10);
    for heard in [true, false] {
        for stop in 0..steps {
            let mut world = World::new();
            world.sends("t", "olá");
            for step in 0..=stop {
                world.step(heard || step < stop);
            }
            world.dies();
            // Parlo parked it, and asks for the card.
            world.needed("ticket-band@1", card("t"));
            world.run();
            let shown = world.card("t");
            assert!(
                shown.contains(&"[Send original]".into()),
                "{stop}: {shown:?}"
            );
            assert!(world.released.is_empty(), "{stop}");
            if shown.contains(&"[Try again]".into()) {
                world.press("ticket-band@1", &card("t"), "Try again");
            }
            world.press("ticket-band@1", &card("t"), "Send translation");
            assert_eq!(world.released[0].0.as_deref(), Some("<olá>"), "{stop}");
            assert!(world.asked.len() <= 2, "{stop}");
        }
    }
}

#[test]
fn a_hook_called_again_after_the_answer_does_not_pay_twice() {
    let mut world = World::new();
    world.sends("t", "olá");
    while world.asked.is_empty() || !world.card("t").contains(&"<olá>".into()) {
        assert!(world.step(true));
    }
    world.dies();
    let again = world.hook("t", "olá");
    world.run();
    assert_eq!(world.verdict(&again).0, "park");
    assert_eq!(world.asked.len(), 1);
}

#[test]
fn a_hook_that_cannot_keep_the_text_fails_and_says_why() {
    let mut world = World::new();
    world.store_down = true;
    let hook = world.sends("t", "olá");
    world.run();
    let (_, result) = world.results.iter().find(|(id, _)| *id == hook).unwrap();
    let error = result.as_ref().unwrap_err();
    assert!(error.detail.as_ref().unwrap().get("reason").is_some());
    assert!(world.asked.is_empty());
    // The card still lets the user go on.
    world.store_down = false;
    world.needed("ticket-band@1", card("t"));
    world.run();
    world.press("ticket-band@1", &card("t"), "Try again");
    assert_eq!(world.card("t")[1], "<olá>");
}

#[test]
fn a_second_click_on_try_again_changes_nothing() {
    let mut world = World::new();
    world.replies.push_back(refused("failed"));
    world.sends("t", "olá");
    world.run();
    world.slow = true;
    let retry = json!("retry");
    world.acts("ticket-band@1", &card("t"), &retry, &json!({}));
    world.acts("ticket-band@1", &card("t"), &retry, &json!({}));
    assert_eq!(world.unanswered.len(), 1);
    world.goes_on();
    // Or it lands once the answer is there.
    world.acts("ticket-band@1", &card("t"), &retry, &json!({}));
    assert!(world.unanswered.is_empty() && world.released.is_empty());
    assert_eq!(world.card("t")[1], "<olá>");
}

#[test]
fn translation_turned_off_as_a_whole_gives_the_text_back() {
    let mut world = World::new();
    world.sends("t", "olá");
    world.run();
    world.settings.insert("enabled".into(), json!(false));
    world.press("ticket-band@1", &card("t"), "Send translation");
    assert_eq!(world.given_back, ["t"]);
    assert!(world.released.is_empty());
}

#[test]
fn a_chat_that_is_on_and_cannot_translate_says_why() {
    let mut world = World::new();
    let key = UiKey::Chat(chat());
    let line = |world: &World| world.band("composer-band@1", &key).join(" ");
    world.settings.remove("contact-language");
    world.needed("composer-band@1", key.clone());
    world.run();
    assert!(line(&world).contains("does not know the contact's language"));
    assert!(line(&world).ends_with("[Turn off automatic translation]"));

    let changed = |key: &str| json!({ "event": "settings.changed@1", "key": key });
    let mut contact = changed("contact-language");
    contact["chat"] = json!(chat());
    world
        .settings
        .insert("contact-language".into(), json!("English"));
    world.event(contact);
    assert!(line(&world).contains("they read English"));

    world.settings.remove("provider");
    world.event(changed("provider"));
    assert!(line(&world).starts_with("Choose a provider for translation"));
}

#[test]
fn a_chat_that_never_translated_shows_nothing_and_keeps_nothing() {
    let mut world = World::new();
    world.settings.remove("contact-language");
    world.settings.remove("auto");
    let key = UiKey::Chat(chat());
    world.needed("composer-band@1", key.clone());
    world.run();
    assert!(world.band("composer-band@1", &key).is_empty());
    assert!(world.records.is_empty());
}

#[test]
fn a_chats_menu_turns_it_on_and_off() {
    let mut world = World::new();
    let key = UiKey::Chat(chat());
    world.settings.remove("contact-language");
    world.settings.insert("auto".into(), json!(false));
    let contact = json!({ "contact": { "language": "French" } });
    world.acts("chat-menu", &key, &contact, &json!({}));
    assert_eq!(world.settings["auto"], json!(true));
    assert_eq!(
        world.band("composer-band@1", &key),
        [
            "Automatic translation: you write in Portuguese, they read French",
            "[Turn off automatic translation]"
        ]
    );
    world.press("composer-band@1", &key, "Turn off automatic translation");
    assert_eq!(world.settings["auto"], json!(false));
    assert_eq!(world.settings["contact-language"], json!("French"));
    assert!(world.band("composer-band@1", &key).is_empty());
}

#[test]
fn a_new_language_of_ours_replaces_automatic_translations_only() {
    let mut world = World::new();
    for (id, text) in [("m", "hi"), ("n", "ho"), ("asked", "hey")] {
        world.shows(id, text);
    }
    world.translate_to("asked", "French");
    world.needed("composer-band@1", UiKey::Chat(chat()));
    world.run();
    world
        .settings
        .insert("my-language".into(), json!("Italian"));
    world.event(json!({ "event": "settings.changed@1", "key": "my-language", "value": "Italian" }));
    assert!(world.under("m").is_empty() && world.under("n").is_empty());
    assert_eq!(world.under("asked")[0], "Translated to French");
    assert!(world.refreshed.contains(&"message-band".into()));
    assert!(world.band("composer-band@1", &UiKey::Chat(chat()))[0].contains("write in Italian"));
    world.shows("m", "hi");
    assert_eq!(world.under("m")[0], "Translated to Italian");
}

#[test]
fn after_an_update_the_bands_are_drawn_again_but_not_on_an_edited_message() {
    let mut world = World::new();
    for (id, text) in [("m", "hi"), ("n", "ho"), ("edited", "hey")] {
        world.shows(id, text);
    }
    world
        .messages
        .insert("edited".into(), "another text".into());
    world.stored.clear();
    world.dies();
    world.ready("updated");
    assert_eq!(world.under("m"), TRANSLATED);
    assert_eq!(world.under("n")[1], "<ho>");
    assert!(world.under("edited").is_empty());
    assert!(!world.records.keys().any(|at| at.key == "redraw"));
    for anchor in [
        "message-menu",
        "chat-menu",
        "poll-band@1",
        "settings-band@1",
    ] {
        assert!(
            world.stored.keys().any(|at| at.starts_with(anchor)),
            "{anchor}"
        );
    }
}

#[test]
fn a_band_hidden_while_the_bands_are_drawn_again_stays_hidden() {
    let mut world = World::new();
    world.shows("m", "hi");
    world.dies();
    let ready = json!({ "reason": "updated" });
    world.deliver(|plugin, id| plugin.ready(id, serde_json::from_value(ready).unwrap()));
    let reads =
        |call: &HostCall| matches!(call, HostCall::StoreList(list) if list.prefix == "band");
    while !world.calls.iter().any(|(_, call)| reads(call)) {
        assert!(world.step(true));
    }
    let key = UiKey::Message(message("m"));
    world.acts("message-band", &key, &json!("hide"), &json!({}));
    assert!(world.under("m").is_empty());
    world.translate_to("m", "Portuguese");
    assert_eq!(world.under("m"), TRANSLATED);
}

#[test]
fn drawing_again_goes_on_after_parlo_closed_in_the_middle() {
    let mut world = World::new();
    world.shows("m", "hi");
    world.stored.clear();
    world.dies();
    let ready = json!({ "reason": "updated" });
    world.deliver(|plugin, id| plugin.ready(id, serde_json::from_value(ready).unwrap()));
    while !world.records.keys().any(|at| at.key == "redraw") {
        assert!(world.step(true));
    }
    world.dies();
    assert!(world.under("m").is_empty());
    // Whatever comes first.
    world.shows("other", "👍");
    assert_eq!(world.under("m"), TRANSLATED);
}

#[test]
fn the_connection_test_says_which_model_failed_and_counts() {
    let mut world = World::new();
    world.ready("enabled");
    let key = UiKey::Default(parlo_plugin_types::Star::Star);
    world.press("settings-band@1", &key, "Test connection");
    assert_eq!(
        world.toasts,
        [
            "Testing the connection…",
            "Translation works: the endpoint and both models answered"
        ]
    );
    assert_eq!(
        world.band("settings-band@1", &key)[0],
        "2 requests and 20 tokens so far."
    );
    world.replies = [Ok("OK".into()), refused("failed")].into();
    world.press("settings-band@1", &key, "Test connection");
    assert_eq!(
        world.toasts.last().unwrap(),
        "Translation test failed: translator: The provider answered HTTP 503 for m"
    );
    world.press("settings-band@1", &key, "Reset");
    assert_eq!(
        world.band("settings-band@1", &key)[0],
        "0 requests and 0 tokens so far."
    );
    // Without a provider nothing is asked.
    let asked = world.asked.len();
    world.settings.remove("provider");
    world.press("settings-band@1", &key, "Test connection");
    assert!(
        world
            .toasts
            .last()
            .unwrap()
            .starts_with("Choose a provider")
    );
    assert_eq!(world.asked.len(), asked);
}

/// What the feature kept: one text in two languages, one in ours already.
fn old() -> BTreeMap<&'static str, Vec<Value>> {
    let row = |id: &str, target: &str, text: Option<&str>, newest: bool| {
        json!({ "message": message(id), "target": target, "source": translation_core::digest(id),
            "text": text, "at": 5000, "newest": newest })
    };
    BTreeMap::from([
        (
            "translation.usage",
            vec![json!({"calls": 120, "tokens": 8841})],
        ),
        ("translation.recent", vec![json!({"languages": ["French"]})]),
        (
            "translation.messages",
            vec![
                row("hello", "Portuguese", Some("Olá"), false),
                row("hello", "French", Some("Salut"), true),
                row("oi", "Portuguese", None, false),
            ],
        ),
        ("translation.chats", vec![json!({ "chat": chat() })]),
    ])
}

/// Ends the instance at each call in turn; the next start files the rest.
#[test]
fn what_was_translated_before_is_kept_wherever_it_ends_and_asks_no_model() {
    let ready = |world: &mut World| {
        let ready = json!({"reason": "enabled"});
        world.deliver(|plugin, id| plugin.ready(id, serde_json::from_value(ready).unwrap()));
    };
    for calls in 0.. {
        let mut world = World::new();
        for id in ["hello", "oi"] {
            world.messages.insert(id.into(), id.into());
        }
        world.old = Some(old());
        ready(&mut world);
        let whole = (0..calls).any(|_| !world.step(true));
        world.step(false);
        world.dies();
        ready(&mut world);
        world.run();
        assert!(world.old.is_none(), "after {calls}");
        let record = |owner: Owner, key: &str| {
            let (account, key) = (None, key.to_owned());
            let at = RecordRef {
                account,
                owner,
                key,
            };
            world.records.get(&at).cloned().unwrap_or_default()
        };
        let of = |id: &str| Owner::Message(message(id));
        assert_eq!(
            record(of("hello"), "translation/portuguese")["answer"],
            json!({"text": "Olá"})
        );
        assert_eq!(record(of("oi"), "translation/portuguese")["answer"], "same");
        assert_eq!(record(of("hello"), "band")["target"], "French");
        assert_eq!(record(Owner::default(), "usage")["calls"], 120);
        assert_eq!(record(Owner::default(), "recent"), json!(["French"]));
        assert_eq!(record(Owner::default(), "redraw"), Value::Null);
        let band = place("message-band", &UiKey::Message(message("hello")));
        let band = json!(world.stored[&band]).to_string();
        assert!(band.contains("Salut"), "{band}");
        let line = place("composer-band@1", &UiKey::Chat(chat()));
        assert!(world.stored[&line].is_some(), "the chat says it translates");
        // The same text on screen again asks nobody.
        let needed = json!({"anchor": "message-band", "key": message("oi")});
        world.deliver(|plugin, id| plugin.ui_needed(id, serde_json::from_value(needed).unwrap()));
        world.run();
        assert!(world.asked.is_empty());
        if whole {
            assert!(calls > 20, "every call was tried: {calls}");
            break;
        }
    }
}

/// The user asks for a translation while the old ones are being filed, at each
/// call of that: the new one stays, also when it is all done again.
#[test]
fn an_old_translation_never_replaces_a_newer_one() {
    let ready = |world: &mut World| {
        let ready = json!({"reason": "enabled"});
        world.deliver(|plugin, id| plugin.ready(id, serde_json::from_value(ready).unwrap()));
    };
    let mut translated = false;
    for calls in 0.. {
        let mut world = World::new();
        for id in ["hello", "oi"] {
            world.messages.insert(id.into(), id.into());
        }
        world.old = Some(old());
        ready(&mut world);
        let whole = (0..calls).any(|_| !world.step(true));
        world.translate_to("hello", "French");
        world.run();
        let newer = !world.asked.is_empty();
        translated |= newer;
        // Parlo ended before it noted that they were filed.
        world.old = Some(old());
        world.dies();
        ready(&mut world);
        world.run();
        let answer = |target: &str| {
            let at = RecordRef {
                account: None,
                owner: Owner::Message(message("hello")),
                key: format!("translation/{target}"),
            };
            world.records[&at]["answer"]["text"].clone()
        };
        let french = if newer { "<hello>" } else { "Salut" };
        assert_eq!(answer("french"), french, "after {calls}");
        assert_eq!(answer("portuguese"), "Ol\u{e1}");
        if whole {
            break;
        }
    }
    assert!(translated);
}
