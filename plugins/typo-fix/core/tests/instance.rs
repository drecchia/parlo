//! The plugin against a host made up here, whose provider answers when a test
//! says so.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use parlo_plugin_types::{
    ChatRef, ChatRequest, Completion, Content, Error, Event, Hook, Keep, Label, MessageRef,
    MessageStored, Needed, Node, Op, Owner, Page, Query, Record, RecordRef, Resolve, SendKind,
    SetSetting, SetTree, SettingRef, Stage, Ticket, TicketState, Tree, UiAction, UiKey, Verdict,
    code, draft,
};
use serde_json::{Value, json};
use typo_fix_core::{Host, Plugin, view};

#[derive(Default)]
struct World {
    settings: RefCell<BTreeMap<String, Value>>,
    records: RefCell<BTreeMap<String, Value>>,
    /// What the provider answers, by the text it was sent; it does not answer
    /// before that.
    answers: RefCell<BTreeMap<String, Result<String, Error>>>,
    asked: RefCell<Vec<ChatRequest>>,
    /// The trees of held sends and messages, by key.
    trees: RefCell<BTreeMap<String, Option<Tree>>>,
    /// The sends that wait for the plugin.
    held: RefCell<Vec<String>>,
    resolved: RefCell<Vec<Resolve>>,
    log: RefCell<Vec<String>>,
    stores_nothing: Cell<bool>,
}

#[derive(Clone)]
struct Fake(Rc<World>);

fn at(record: &RecordRef) -> String {
    json!(record).to_string()
}

impl Host for Fake {
    async fn setting(&self, setting: SettingRef) -> Result<Option<Value>, Error> {
        Ok(self.0.settings.borrow().get(&setting.key).cloned())
    }

    async fn set_setting(&self, setting: SetSetting) -> Result<(), Error> {
        let mut settings = self.0.settings.borrow_mut();
        settings.insert(setting.key, setting.value);
        Ok(())
    }

    async fn get(&self, record: RecordRef) -> Result<Option<Value>, Error> {
        Ok(self.0.records.borrow().get(&at(&record)).cloned())
    }

    async fn list(&self, query: Query) -> Result<Page, Error> {
        let records = self.0.records.borrow();
        let records = records.iter().map(|(at, value)| Record {
            at: serde_json::from_str(at).unwrap(),
            value: value.clone(),
        });
        let owner = |owner: &Owner| query.owner.as_ref().is_none_or(|wanted| wanted == owner);
        Ok(Page {
            records: records
                .filter(|record| {
                    owner(&record.at.owner) && record.at.key.starts_with(&query.prefix)
                })
                .collect(),
            after: None,
        })
    }

    async fn batch(&self, ops: Vec<Op>) -> Result<(), Error> {
        if self.0.stores_nothing.get() {
            return Err(Error::new(code::UNAVAILABLE, "locked"));
        }
        let mut records = self.0.records.borrow_mut();
        for op in ops {
            match op {
                Op::Put(record) => records.insert(at(&record.at), record.value),
                Op::Delete(record) => records.remove(&at(&record)),
            };
        }
        Ok(())
    }

    async fn chat(&self, request: ChatRequest) -> Result<Completion, Error> {
        let text = request.messages[1].content.clone();
        self.0.asked.borrow_mut().push(request);
        let answer = poll_fn(|_| match self.0.answers.borrow().get(&text) {
            Some(answer) => Poll::Ready(answer.clone()),
            None => Poll::Pending,
        });
        answer.await.map(|text| Completion { text, tokens: 1 })
    }

    async fn status(&self, ticket: &str) -> Result<Ticket, Error> {
        if !self.0.held.borrow().iter().any(|held| held == ticket) {
            return Err(Error::new(code::GONE, "it ended"));
        }
        Ok(Ticket {
            ticket: ticket.into(),
            chat: chat(),
            state: TicketState::Parked,
            holder: Some("parlo.typo-fix".into()),
            text: String::new(),
            mentions: Vec::new(),
        })
    }

    async fn resolve(&self, resolve: Resolve) -> Result<(), Error> {
        let mut held = self.0.held.borrow_mut();
        let Some(at) = held.iter().position(|held| *held == resolve.ticket) else {
            return Err(Error::new(code::GONE, "it ended"));
        };
        held.remove(at);
        self.0.resolved.borrow_mut().push(resolve);
        Ok(())
    }

    async fn draw(&self, tree: SetTree) -> Result<(), Error> {
        let mut trees = self.0.trees.borrow_mut();
        let stored = matches!(tree.key, UiKey::Message(_));
        assert_eq!(tree.keep == Keep::Stored, stored);
        trees.insert(json!(tree.key).to_string(), tree.tree);
        Ok(())
    }

    fn log(&self, line: &str) {
        self.0.log.borrow_mut().push(line.to_owned());
    }
}

fn chat() -> ChatRef {
    ChatRef {
        account: "1".into(),
        chat: "ana".into(),
    }
}

fn hook(ticket: &str, text: &str) -> Hook {
    Hook {
        stage: Stage::Transform,
        ticket: ticket.into(),
        chat: chat(),
        kind: SendKind::Text,
        text: text.into(),
        mentions: Vec::new(),
        accepted: Vec::new(),
    }
}

fn start(settings: Value) -> (Rc<World>, Plugin<Fake>) {
    let world = Rc::new(World::default());
    let settings = settings.as_object().unwrap().clone();
    world.settings.borrow_mut().extend(settings);
    world
        .settings
        .borrow_mut()
        .insert("provider".into(), "p1".into());
    (Rc::clone(&world), Plugin::new(Fake(world)))
}

impl World {
    fn answers(&self, text: &str, answer: Result<&str, Error>) {
        let answer = answer.map(str::to_owned);
        self.answers.borrow_mut().insert(text.into(), answer);
    }

    fn tree(&self, ticket: &str) -> Option<Node> {
        let trees = self.trees.borrow();
        match trees.get(&json!(key(ticket)).to_string())? {
            Some(Tree::Band(node)) => Some(node.clone()),
            _ => None,
        }
    }
}

fn key(ticket: &str) -> UiKey {
    UiKey::Ticket(hook(ticket, "").at())
}

fn poll<T>(future: Pin<&mut impl Future<Output = T>>) -> Poll<T> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

/// Of something that waits for nobody.
fn now<T>(future: impl Future<Output = T>) -> T {
    match poll(pin!(future)) {
        Poll::Ready(done) => done,
        Poll::Pending => panic!("it waits"),
    }
}

const AS_WRITTEN: Verdict = Verdict::Continue {
    text: None,
    mentions: None,
};

fn fixed(text: &str) -> Verdict {
    Verdict::Continue {
        text: Some(text.into()),
        mentions: None,
    }
}

fn is_given_back(verdict: &Result<Verdict, Error>) -> bool {
    matches!(verdict, Ok(Verdict::Stop { reason: Some(_) }))
}

fn reason(answer: Result<Verdict, Error>) -> Label {
    let detail = answer.unwrap_err().detail.expect("a reason");
    serde_json::from_value(detail["reason"].clone()).unwrap()
}

#[test]
fn the_next_text_waits_for_what_becomes_of_the_one_before() {
    for (automatic, text, answer) in [(false, "nao vou", "não vou"), (true, "nao vou", "não vou")]
    {
        let (world, plugin) = start(json!({ "automatic": automatic }));
        let mut first = pin!(plugin.transform(hook("t1", text)));
        let mut second = pin!(plugin.transform(hook("t2", "👍")));
        assert!(poll(first.as_mut()).is_pending());
        // Nothing to ask about, and it must not go ahead.
        assert!(poll(second.as_mut()).is_pending());
        world.held.borrow_mut().push("t1".into());
        world.answers(text, Ok(answer));
        let Poll::Ready(decided) = poll(first) else {
            panic!("answered")
        };
        let Poll::Ready(next) = poll(second) else {
            panic!("the one before is decided")
        };
        if automatic {
            assert_eq!(decided, Ok(fixed(answer)));
            assert_eq!(next, Ok(AS_WRITTEN));
        } else {
            assert!(matches!(decided, Ok(Verdict::Park { .. })));
            assert!(is_given_back(&next));
            assert_eq!(world.tree("t2"), None);
        }
    }
}

#[test]
fn a_check_that_is_given_up_frees_the_next() {
    let (world, plugin) = start(json!({}));
    let mut second = pin!(plugin.transform(hook("t2", "👍")));
    {
        let mut first = pin!(plugin.transform(hook("t1", "ja vou")));
        assert!(poll(first.as_mut()).is_pending());
        assert!(poll(second.as_mut()).is_pending());
    }
    assert_eq!(poll(second), Poll::Ready(Ok(AS_WRITTEN)));
    // The user pressed Send original while it was looked at.
    world.answers("ja foi", Err(Error::new(code::CANCELLED, "")));
    let cancelled = now(plugin.transform(hook("t3", "ja foi"))).unwrap_err();
    assert_eq!(cancelled.code, code::CANCELLED);
}

#[test]
fn another_chat_and_a_text_the_user_deleted_hold_nothing() {
    let (world, plugin) = start(json!({}));
    world.answers("ja vou", Ok("já vou"));
    world.answers("nao", Ok("nao"));
    world.held.borrow_mut().push("t1".into());
    let parked = now(plugin.transform(hook("t1", "ja vou")));
    assert!(matches!(parked, Ok(Verdict::Park { .. })));
    let mut elsewhere = hook("t2", "nao");
    elsewhere.chat.chat = "bia".into();
    assert_eq!(now(plugin.transform(elsewhere)), Ok(AS_WRITTEN));
    // Nor is an edit of an older message in the way, or in line.
    let edit = Hook {
        kind: SendKind::Edit,
        ..hook("t3", "nao")
    };
    assert_eq!(now(plugin.transform(edit)), Ok(AS_WRITTEN));
    assert!(is_given_back(&now(plugin.transform(hook("t4", "nao")))));
    world.held.borrow_mut().clear();
    assert_eq!(now(plugin.transform(hook("t5", "nao"))), Ok(AS_WRITTEN));
}

#[test]
fn only_the_message_is_sent_and_nothing_private_in_it() {
    let (world, plugin) = start(json!({ "dictionary": "zeh, segredo", "model": " small " }));
    let text = "o zeh nao viu https://x.com/a nem @15550001111, vc viu?";
    let sent = "o zeh nao viu ⟦1⟧ nem ⟦2⟧ vc viu?";
    world.answers(sent, Ok("o zeh não viu ⟦1⟧ nem ⟦2⟧ vc viu?"));
    let _ = now(plugin.transform(hook("t1", text)));
    let asked = world.asked.borrow();
    let [request] = asked.as_slice() else {
        panic!("one request")
    };
    assert_eq!(request.model, "small");
    assert_eq!(request.provider, "p1");
    assert_eq!(request.messages[1].content, sent);
    let rules = &request.messages[0].content;
    assert!(rules.ends_with("as they are written: zeh, vc"), "{rules}");
    for log in world.log.borrow().iter() {
        for word in ["zeh", "viu", "x.com", "1555"] {
            assert!(!log.contains(word), "{log}");
        }
    }
}

#[test]
fn whatever_fails_says_why_and_lets_the_text_go() {
    let (world, plugin) = start(json!({}));
    let status = |code: &str, status: u32| Error {
        detail: Some(json!({ "status": status })),
        ..Error::new(code, "the provider's own words about voce vem")
    };
    for (answer, why) in [
        (
            Err(status(code::FAILED, 503)),
            Label::with(
                "The provider answered HTTP {code}",
                [("code", "503".into())],
            ),
        ),
        (
            Err(status(code::RATE_LIMITED, 429)),
            "The provider is limiting requests".into(),
        ),
        (
            Err(Error::new(code::UNAVAILABLE, "timed out")),
            "The provider did not answer in time, or could not be reached".into(),
        ),
        (
            Err(Error::new(code::NO_KEY, "")),
            "No API key is saved for this provider. Add it in Settings > Providers.".into(),
        ),
        (Ok(""), view::REWORDED.into()),
        (Ok("virá você?"), view::REWORDED.into()),
    ] {
        world.answers("voce vem", answer);
        assert_eq!(reason(now(plugin.transform(hook("t1", "voce vem")))), why);
        // Another plugin may hold it next: nothing of this one is on its card.
        assert_eq!(world.tree("t1"), Some(view::nothing()));
    }
    let long = "nao ".repeat(600);
    let asked = world.asked.borrow().len();
    let too_long = now(plugin.transform(hook("t1", &long)));
    assert_eq!(reason(too_long), view::TOO_LONG.into());
    world.settings.borrow_mut().remove("provider");
    let nobody = now(plugin.transform(hook("t1", "voce vem")));
    assert_eq!(reason(nobody), view::NO_PROVIDER.into());
    assert_eq!(world.asked.borrow().len(), asked);
}

#[test]
fn a_fix_that_cannot_be_noted_does_not_leave_unseen() {
    let (world, plugin) = start(json!({ "automatic": true }));
    world.answers("nao vou", Ok("não vou"));
    world.stores_nothing.set(true);
    assert!(now(plugin.transform(hook("t1", "nao vou"))).is_err());
}

#[test]
fn a_card_says_only_what_still_waits_for_this_plugin() {
    let (world, plugin) = start(json!({}));
    let draw = || {
        now(plugin.ui_needed(Needed {
            anchor: draft::TICKET_BAND.into(),
            key: key("t1"),
        }))
        .unwrap();
        world.tree("t1")
    };
    // A guard holds it, or it left.
    assert_eq!(draw(), Some(view::nothing()));
    // Given back, and the message box was in use; or Parlo closed.
    world.held.borrow_mut().push("t1".into());
    assert_eq!(draw(), Some(view::unlooked()));
    world.answers("ja vou", Ok("já vou"));
    let _ = now(plugin.transform(hook("t1", "ja vou")));
    let shown = world.tree("t1");
    world.trees.borrow_mut().clear();
    assert_eq!(draw(), shown);
}

#[test]
fn what_is_sent_was_shown_word_for_word() {
    for mentions in [vec![], vec!["15550001111@s.whatsapp.net".to_owned()]] {
        let (world, plugin) = start(json!({}));
        let sent = "ja vou ⟦1⟧";
        world.answers(sent, Ok("já vou ⟦1⟧"));
        world.held.borrow_mut().push("t1".into());
        let hook = Hook {
            mentions: mentions.clone(),
            ..hook("t1", "ja vou @15550001111")
        };
        let _ = now(plugin.transform(hook));
        let Some(Node::Stack { children, .. }) = world.tree("t1") else {
            panic!("a card")
        };
        let Node::Text { spans, markup, .. } = &children[1] else {
            panic!("the text")
        };
        // Only markup shows people by their names.
        assert_eq!(markup.is_some(), !mentions.is_empty());
        let words = spans.iter().map(|span| match &span.text {
            Label::Verbatim { verbatim } => verbatim.as_str(),
            other => panic!("translated: {other:?}"),
        });
        let shown = markup.clone().unwrap_or_else(|| words.collect());
        let click = UiAction {
            anchor: draft::TICKET_BAND.into(),
            key: key("t1"),
            action: view::SEND_FIXED.into(),
            values: BTreeMap::new(),
        };
        now(plugin.ui_action("click-1", click.clone())).unwrap();
        // The second click of a pair finds nothing to do.
        now(plugin.ui_action("click-2", click)).unwrap();
        let resolved = world.resolved.borrow();
        let [resolve] = resolved.as_slice() else {
            panic!("sent once")
        };
        assert_eq!(resolve.text.as_ref(), Some(&shown));
        assert_eq!(resolve.cause, "click-1");
    }
}

fn stored(id: &str, original: &str, caption: &str) -> Event {
    Event::MessageStored(MessageStored {
        message: MessageRef {
            account: "1".into(),
            chat: "ana".into(),
            id: id.into(),
        },
        content: Content::Image {
            caption: Some(caption.into()),
        },
        sender: "me".into(),
        from_me: true,
        is_new: true,
        live: true,
        original: Some(original.into()),
        accepted: Vec::new(),
    })
}

impl World {
    /// What a message says under it, and what its fold holds.
    fn band(&self, id: &str) -> Option<(Label, String)> {
        let trees = self.trees.borrow();
        let (_, tree) = trees.iter().find(|(key, _)| key.contains(id))?;
        let Some(Tree::Band(Node::Collapsible { label, children })) = tree else {
            panic!("a fold")
        };
        let [Node::Text { markup, .. }] = children.as_slice() else {
            panic!("a text")
        };
        Some((label.clone(), markup.clone().unwrap()))
    }
}

const BAND: &str = "Typing fixed. See what you wrote";
const BAND_AFTER: &str = "Typing fixed, after another plugin. See what you wrote";

#[test]
fn a_caption_sent_fixed_shows_what_was_written() {
    let (world, plugin) = start(json!({ "automatic": true }));
    world.answers("nao vou", Ok("não vou"));
    let caption = Hook {
        kind: SendKind::Media,
        ..hook("t1", "nao vou")
    };
    assert_eq!(now(plugin.transform(caption)), Ok(fixed("não vou")));
    now(plugin.event(stored("m1", "nao vou", "não vou"))).unwrap();
    assert_eq!(world.band("m1"), Some((BAND.into(), "nao vou".into())));
    // Heard again, and one that nobody fixed.
    now(plugin.event(stored("m1", "nao vou", "não vou"))).unwrap();
    now(plugin.event(stored("m2", "oi", "hi"))).unwrap();
    assert!(world.band("m1").is_some() && world.band("m2").is_none());
    assert!(world.records.borrow().is_empty());
}

#[test]
fn the_same_text_twice_has_what_was_written_under_both() {
    let (world, plugin) = start(json!({ "automatic": true }));
    world.answers("nao vou", Ok("não vou"));
    for ticket in ["t1", "t2"] {
        let sent = now(plugin.transform(hook(ticket, "nao vou")));
        assert_eq!(sent, Ok(fixed("não vou")));
    }
    for message in ["m1", "m2"] {
        now(plugin.event(stored(message, "nao vou", "não vou"))).unwrap();
        assert!(world.band(message).is_some(), "{message}");
    }
    assert!(world.records.borrow().is_empty());
}

#[test]
fn a_fix_after_another_plugin_is_shown_and_nothing_is_left_behind() {
    // Typed in another language, translated, then fixed here.
    let (world, plugin) = start(json!({ "automatic": true }));
    world.answers("voce vem", Ok("você vem"));
    let _ = now(plugin.transform(hook("t1", "voce vem")));
    now(plugin.event(stored("m1", "you there", "você vem"))).unwrap();
    assert_eq!(
        world.band("m1"),
        Some((BAND_AFTER.into(), "you there".into()))
    );
    assert!(world.records.borrow().is_empty());
    // Fixed here, then translated: that one shows it.
    let _ = now(plugin.transform(hook("t2", "voce vem")));
    now(plugin.event(stored("m2", "voce vem", "you there"))).unwrap();
    assert_eq!(world.band("m2"), None);
    assert!(world.records.borrow().is_empty());
}

#[test]
fn a_long_text_is_put_aside_at_once() {
    for (sign, longest) in [("-", "-"), ("👍", "-"), ("«", "-"), ("vc ", "vc ")] {
        for text in [
            sign.repeat(20_000),
            longest.repeat(600),
            sign.repeat(1_990 / sign.chars().count()),
        ] {
            let (_, plugin) = start(json!({}));
            let started = std::time::Instant::now();
            let answer = now(plugin.transform(hook("t1", &text)));
            if text.chars().count() > 2000 {
                assert_eq!(reason(answer), view::TOO_LONG.into());
            } else {
                assert_eq!(answer, Ok(AS_WRITTEN));
            }
            assert!(started.elapsed().as_secs() < 2, "{sign}");
        }
    }
}

/// The labels in a tree.
fn labels(node: &Node, found: &mut Vec<Label>) {
    match node {
        Node::Stack { children, .. } => children.iter().for_each(|child| labels(child, found)),
        Node::Collapsible { label, children } => {
            found.push(label.clone());
            children.iter().for_each(|child| labels(child, found));
        }
        Node::Text { spans, .. } => found.extend(spans.iter().map(|span| span.text.clone())),
        Node::Progress { label } | Node::Button { label, .. } => found.push(label.clone()),
        other => panic!("not drawn by this plugin: {other:?}"),
    }
}

#[test]
fn everything_it_says_is_translated() {
    let catalog: BTreeMap<String, String> =
        serde_json::from_str(include_str!("../../i18n/pt-BR.json")).unwrap();
    let many: Vec<String> = (0..12).map(|_| "nao".to_owned()).collect();
    let many = typo_fix_core::fix::read(
        &typo_fix_core::mask::Masked::new(&many.join(" ")),
        &many.join(" ").replace("nao", "não"),
        &Default::default(),
    )
    .unwrap();
    let mut undone = many.clone();
    undone.leave("nao");
    let mut said: Vec<Label> = [
        view::FOUND,
        view::WAITS,
        view::LOOKING,
        view::TOO_LONG,
        view::REWORDED,
        view::NO_PROVIDER,
    ]
    .map(Label::from)
    .into();
    for node in [
        view::looking(),
        view::unlooked(),
        view::fixed(&many, false),
        view::fixed(&undone, false),
        view::written("nao", true),
        view::written("nao", false),
    ] {
        labels(&node, &mut said);
    }
    for code in [
        code::PROVIDER_UNKNOWN,
        code::NO_KEY,
        code::KEY_OTHER_ORIGIN,
        code::KEYRING_UNAVAILABLE,
        code::RATE_LIMITED,
        code::UNAVAILABLE,
        code::FAILED,
    ] {
        said.push(view::why(&Error::new(code, "")));
    }
    let status = Error {
        detail: Some(json!({ "status": 500 })),
        ..Error::new(code::FAILED, "")
    };
    said.push(view::why(&status));
    for label in said {
        match label {
            Label::Verbatim { .. } => {}
            Label::Text(key) => assert!(catalog.contains_key(&key), "{key}"),
            Label::Key { key, args } => {
                let translated = catalog.get(&key).unwrap_or_else(|| panic!("{key}"));
                for name in args.keys() {
                    assert!(translated.contains(&format!("{{{name}}}")), "{key}");
                }
            }
        }
    }
}
