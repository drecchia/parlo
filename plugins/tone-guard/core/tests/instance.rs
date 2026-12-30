//! The plugin against a host made up here, which can end the instance at any
//! call.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use parlo_plugin_types::{
    ChatRef, Error, Findings, Hook, MenuItem, Node, Op, Owner, Page, Ready, ReadyReason, Record,
    RecordRef, SendKind, Severity, Stage, TicketRef, Tree, UiAction, UiKey, code, draft,
};
use serde_json::{Value, json};
use tone_guard_core::{Host, HostCall, Later, Plugin};

const QUESTIONS: &str = r#"{"questions": {
  "complies": {"type": "noul", "instructions": "Is it polite?", "criteria": {"true": "Yes", "false": "No"}},
  "tone": {"type": "choice", "instructions": "Which tone?", "criteria": {"formal": "Formal", "rude": "Rude"}}
}, "pass": {"complies": true, "tone": ["formal"]}}"#;

/// What outlives an instance, and what it was asked.
#[derive(Default)]
struct World {
    records: RefCell<BTreeMap<String, Record>>,
    settings: RefCell<BTreeMap<(Option<String>, String), Value>>,
    trees: RefCell<BTreeMap<(String, String), Tree>>,
    /// Answers to `llm.chat`, in order; polite questions when it runs out.
    models: RefCell<VecDeque<Result<String, Error>>>,
    /// Answers to `llm.request`; by the text when it runs out.
    verdicts: RefCell<VecDeque<Result<String, Error>>>,
    restore: RefCell<Option<Error>>,
    calls: RefCell<Vec<HostCall>>,
    /// The instance ends at the call after this many.
    ends_after: Cell<Option<usize>>,
    /// Models do not answer while it is on.
    slow: Cell<bool>,
    /// What Parlo kept from before, by item, while it is not filed.
    old: RefCell<Option<BTreeMap<&'static str, Vec<Value>>>>,
}

#[derive(Clone)]
struct Fake(Rc<World>);

fn chat(id: &str) -> ChatRef {
    ChatRef {
        account: "1".into(),
        chat: id.into(),
    }
}

fn verdict(polite: bool) -> String {
    let (yes, formal, rude) = if polite {
        (0.95, 0.9, 0.1)
    } else {
        (0.1, 0.2, 0.8)
    };
    json!({"answers": {
        "complies": {"type": "noul", "noul": yes},
        "tone": {"type": "choice", "choice": "formal", "probabilities": {"formal": formal, "rude": rude}},
    }})
    .to_string()
}

fn at(record: &RecordRef) -> String {
    json!(record).to_string()
}

impl World {
    fn set(&self, chat: Option<&str>, key: &str, value: Value) {
        let at = (chat.map(str::to_owned), key.to_owned());
        self.settings.borrow_mut().insert(at, value);
    }

    fn answer(&self, call: HostCall) -> Result<Value, Error> {
        match call {
            HostCall::StoreGet(record) => Ok(self
                .records
                .borrow()
                .get(&at(&record))
                .map_or(Value::Null, |record| record.value.clone())),
            HostCall::StoreList(query) => {
                let records = self
                    .records
                    .borrow()
                    .values()
                    .filter(|record| {
                        let account = match &record.at.owner {
                            Owner::Chat(chat) => Some(&chat.account),
                            Owner::Ticket(ticket) => Some(&ticket.account),
                            _ => record.at.account.as_ref(),
                        };
                        record.at.key.starts_with(&query.prefix)
                            && (query.account.is_none() || account == query.account.as_ref())
                    })
                    .cloned()
                    .collect();
                Ok(json!(Page {
                    records,
                    after: None
                }))
            }
            HostCall::StoreBatch(ops) => {
                let mut records = self.records.borrow_mut();
                for op in ops {
                    match op {
                        Op::Put(record) => records.insert(at(&record.at), record),
                        Op::Delete(record) => records.remove(&at(&record)),
                    };
                }
                Ok(Value::Null)
            }
            HostCall::StoreSetting(setting) => {
                let settings = self.settings.borrow();
                let own = setting
                    .chat
                    .map(|chat| (Some(chat.chat), setting.key.clone()));
                Ok(own
                    .and_then(|own| settings.get(&own))
                    .or_else(|| settings.get(&(None, setting.key)))
                    .cloned()
                    .unwrap_or_default())
            }
            HostCall::SetSetting(setting) => {
                self.set(
                    setting.chat.as_ref().map(|chat| chat.chat.as_str()),
                    &setting.key,
                    setting.value,
                );
                Ok(Value::Null)
            }
            HostCall::LlmChat(_) => self
                .models
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| Ok(QUESTIONS.to_owned()))
                .map(|text| json!({"text": text, "tokens": 1})),
            HostCall::LlmRequest(post) => {
                let polite = !post.body["state"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("idiota");
                self.verdicts
                    .borrow_mut()
                    .pop_front()
                    .unwrap_or_else(|| Ok(verdict(polite)))
                    .map(|body| json!({ "body": body }))
            }
            HostCall::TicketStatus(ticket) => Ok(json!({
                "ticket": ticket, "chat": chat("ana"), "state": "parked",
                "text": "seu idiota @5511", "mentions": ["5511@s.whatsapp.net"],
            })),
            HostCall::Restore(_) => match self.restore.borrow().clone() {
                Some(error) => Err(error),
                None => Ok(Value::Null),
            },
            HostCall::GetChat(chat) => Ok(json!({"chat": chat, "name": "Ana", "kind": "direct"})),
            HostCall::UiSet(set) => {
                let at = (set.anchor, json!(set.key).to_string());
                match set.tree {
                    Some(tree) => self.trees.borrow_mut().insert(at, tree),
                    None => self.trees.borrow_mut().remove(&at),
                };
                Ok(Value::Null)
            }
            HostCall::LegacyRead(request) => {
                let old = self.old.borrow();
                let nothing = || Error::new(code::CAPABILITY_DENIED, "nothing");
                let old = &old.as_ref().ok_or_else(nothing)?[request.item.as_str()];
                // One at a time, so that there are pages.
                let from: usize = request.cursor.map_or(0, |cursor| cursor.parse().unwrap());
                let cursor = (from + 1 < old.len()).then(|| (from + 1).to_string());
                Ok(json!({ "rows": old.get(from..=from), "cursor": cursor }))
            }
            HostCall::LegacyFinish(done) => {
                assert!(!done.skipped);
                *self.old.borrow_mut() = None;
                Ok(Value::Null)
            }
            HostCall::Toast(_) | HostCall::Open(_) | HostCall::Close(_) => Ok(Value::Null),
        }
    }

    fn asked(&self, which: fn(&HostCall) -> bool) -> usize {
        self.calls
            .borrow()
            .iter()
            .filter(|call| which(call))
            .count()
    }

    fn compilations(&self) -> usize {
        self.asked(|call| {
            matches!(call, HostCall::LlmChat(request) if request.messages[1].content.contains("<description>"))
        })
    }

    fn checks(&self) -> usize {
        self.asked(|call| matches!(call, HostCall::LlmRequest(_)))
    }

    /// Everything a tree says, by its words.
    fn shown(&self, anchor: &str, key: UiKey) -> String {
        let at = (anchor.to_owned(), json!(key).to_string());
        self.trees
            .borrow()
            .get(&at)
            .map_or_else(String::new, |tree| json!(tree).to_string())
    }

    fn records(&self, key: &str) -> usize {
        let records = self.records.borrow();
        records
            .values()
            .filter(|record| record.at.key.starts_with(key))
            .count()
    }
}

impl Host for Fake {
    async fn call(&self, call: HostCall) -> Result<Value, Error> {
        if let Some(left) = self.0.ends_after.get() {
            if left == 0 {
                std::future::pending::<()>().await;
            }
            self.0.ends_after.set(Some(left - 1));
        }
        let model = matches!(call, HostCall::LlmChat(_));
        self.0.calls.borrow_mut().push(call.clone());
        poll_fn(|_| match model && self.0.slow.get() {
            true => Poll::Pending,
            false => Poll::Ready(()),
        })
        .await;
        self.0.answer(call)
    }

    fn now(&self) -> i64 {
        1_798_455_000
    }

    fn log(&self, line: &str) {
        assert!(!line.contains("idiota") && !line.contains("5511"), "{line}");
    }
}

/// Runs to the end, or `None` when it waits for ever.
fn run<T>(work: impl Future<Output = T>) -> Option<T> {
    let mut work = pin!(work);
    let mut context = Context::from_waker(Waker::noop());
    (0..50).find_map(|_| match work.as_mut().poll(&mut context) {
        Poll::Ready(done) => Some(done),
        Poll::Pending => None,
    })
}

/// A guard that is on, with a scenario that was never compiled.
fn world() -> Rc<World> {
    let world = Rc::<World>::default();
    world.set(None, "enabled", true.into());
    world.set(None, "guarded", true.into());
    world.set(None, "provider", "p".into());
    world.set(None, "scenario", "formal".into());
    world.set(None, "threshold", 70.into());
    world.set(None, "mode", "block".into());
    world
}

fn start(world: &Rc<World>) -> Plugin<Fake> {
    world.ends_after.set(None);
    Plugin::new(Fake(world.clone()))
}

fn hook(id: &str, text: &str) -> Hook {
    Hook {
        stage: Stage::Guard,
        ticket: "t".into(),
        chat: chat(id),
        kind: SendKind::Text,
        text: text.into(),
        mentions: vec!["5511@s.whatsapp.net".into()],
        accepted: Vec::new(),
    }
}

fn send(world: &Rc<World>, id: &str, text: &str) -> Result<Findings, Error> {
    run(start(world).guard(hook(id, text)))
        .expect("an answer")
        .0
}

fn ticket() -> TicketRef {
    hook("ana", "").at()
}

/// A delivery and the work it leaves.
fn act(world: &Rc<World>, key: UiKey, action: &str, text: Option<&str>) {
    let plugin = start(world);
    let action = UiAction {
        anchor: "any".into(),
        key,
        action: action.into(),
        values: text
            .map(|text| ("scenario".to_owned(), text.to_owned()))
            .into_iter()
            .collect(),
    };
    run(async {
        if let Some(later) = plugin.ui_action("cause", action).await.unwrap() {
            plugin.later(later).await;
        }
    })
    .expect("done");
}

fn save_own(world: &Rc<World>, id: &str, text: &str) {
    act(world, UiKey::Chat(chat(id)), "save", Some(text));
}

#[test]
fn a_polite_text_passes_and_a_rude_one_is_held_with_its_reason() {
    let world = world();
    assert_eq!(send(&world, "ana", "Bom dia"), Ok(Findings::default()));
    let held = send(&world, "ana", "seu idiota @5511").unwrap().findings;
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].level, Severity::Stop);
    assert!(held[0].answer.is_none(), "Send anyway is off");
    assert_eq!(world.compilations(), 1, "compiled once, for both");
    let card = world.shown(draft::TICKET_BAND, UiKey::Ticket(ticket()));
    for part in ["complies", "rude", "Is it polite?", "global scenario"] {
        assert!(card.contains(part), "{part} in {card}");
    }
    assert!(!card.contains("\"Rewrite\""), "not offered");
    for call in world.calls.borrow().iter() {
        if let HostCall::LlmRequest(post) = call {
            assert_eq!(post.path, "/api/alpha/decisions");
            assert!(
                !json!(post).to_string().contains("5511"),
                "no number leaves"
            );
        }
    }
}

#[test]
fn a_text_the_user_sends_anyway_is_not_checked_again() {
    let world = world();
    let mut again = hook("ana", "seu idiota");
    again.accepted = vec!["not-checked".into()];
    let answer = run(start(&world).guard(again)).unwrap().0;
    assert_eq!(answer, Ok(Findings::default()));
    assert!(world.calls.borrow().is_empty());
}

#[test]
fn off_or_in_a_chat_left_out_nothing_is_asked() {
    let world = world();
    world.set(Some("rui"), "guarded", false.into());
    assert_eq!(send(&world, "rui", "seu idiota"), Ok(Findings::default()));
    world.set(None, "enabled", false.into());
    assert_eq!(send(&world, "ana", "seu idiota"), Ok(Findings::default()));
    assert_eq!(world.compilations() + world.checks(), 0);
}

#[test]
fn what_cannot_be_judged_is_held_or_said() {
    let outage = Error::new(code::FAILED, "The provider answered HTTP 503 for m");
    for answer in [
        Err(outage),
        Err(Error::new(code::NO_KEY, "")),
        Ok("<html>".to_owned()),
        Ok(r#"{"answers": {}}"#.to_owned()),
    ] {
        for open in [false, true] {
            let world = world();
            world.set(None, "fail-open", open.into());
            // Compiled before, so that only the check fails.
            act(
                &world,
                UiKey::Default(parlo_plugin_types::Star::Star),
                "save",
                Some("formal"),
            );
            world.verdicts.borrow_mut().push_back(answer.clone());
            let answer = send(&world, "ana", "Bom dia");
            if open {
                assert!(answer.unwrap_err().detail.unwrap()["reason"] != Value::Null);
            } else {
                assert_eq!(answer.unwrap().findings[0].level, Severity::Unchecked);
                let card = world.shown(draft::TICKET_BAND, UiKey::Ticket(ticket()));
                assert!(card.contains("Not checked"), "{card}");
            }
        }
    }
}

#[test]
fn failing_open_does_not_wait_for_questions_but_has_them_made() {
    let world = world();
    world.set(None, "fail-open", true.into());
    let plugin = start(&world);
    let (answer, later) = run(plugin.guard(hook("ana", "Bom dia"))).unwrap();
    assert!(answer.is_err());
    assert_eq!(world.compilations(), 0);
    run(plugin.later(later.expect("work left"))).unwrap();
    assert_eq!(world.compilations(), 1);
    assert_eq!(send(&world, "ana", "Bom dia"), Ok(Findings::default()));
}

#[test]
fn a_store_that_does_not_answer_is_never_a_pass() {
    struct Closed;
    impl Host for Closed {
        async fn call(&self, _: HostCall) -> Result<Value, Error> {
            Err(Error::new(code::UNAVAILABLE, "locked"))
        }
        fn now(&self) -> i64 {
            0
        }
        fn log(&self, _: &str) {}
    }
    let answer = run(Plugin::new(Closed).guard(hook("ana", "Bom dia")))
        .unwrap()
        .0;
    assert!(answer.unwrap_err().detail.unwrap()["reason"] != Value::Null);
}

#[test]
fn texts_sent_together_wait_for_one_compilation() {
    let world = world();
    world.slow.set(true);
    let plugin = start(&world);
    let mut first = pin!(plugin.guard(hook("ana", "Bom dia")));
    let mut second = pin!(plugin.guard(hook("rui", "seu idiota")));
    let mut context = Context::from_waker(Waker::noop());
    assert!(first.as_mut().poll(&mut context).is_pending());
    assert!(second.as_mut().poll(&mut context).is_pending());
    world.slow.set(false);
    assert_eq!(run(first).unwrap().0, Ok(Findings::default()));
    assert_eq!(run(second).unwrap().0.unwrap().findings.len(), 1);
    assert_eq!(world.compilations(), 1);
}

#[test]
fn whoever_waits_goes_on_when_the_compilation_is_cancelled() {
    let world = world();
    world.slow.set(true);
    let plugin = start(&world);
    let mut context = Context::from_waker(Waker::noop());
    let mut second = {
        let mut first = Box::pin(plugin.guard(hook("ana", "Bom dia")));
        assert!(first.as_mut().poll(&mut context).is_pending());
        let mut second = Box::pin(plugin.guard(hook("rui", "Bom dia")));
        assert!(second.as_mut().poll(&mut context).is_pending());
        second
    };
    world.slow.set(false);
    assert_eq!(run(second.as_mut()).unwrap().0, Ok(Findings::default()));
}

#[test]
fn a_failed_compilation_is_paid_for_once_until_a_save() {
    let world = world();
    let refused = || Ok("no questions here".to_owned());
    world.models.borrow_mut().push_back(refused());
    for _ in 0..3 {
        // A new instance each time.
        let held = send(&world, "ana", "Bom dia").unwrap().findings;
        assert_eq!(held[0].level, Severity::Unchecked);
    }
    assert_eq!(world.compilations(), 1);
    let star = || UiKey::Default(parlo_plugin_types::Star::Star);
    assert!(
        world
            .shown(draft::SETTINGS_BAND, star())
            .contains("Compilation failed")
    );
    act(&world, star(), "save", Some("formal"));
    assert_eq!(world.compilations(), 2);
    assert_eq!(send(&world, "ana", "Bom dia"), Ok(Findings::default()));
}

#[test]
fn choosing_the_missing_provider_is_enough() {
    let world = world();
    world.set(None, "provider", Value::Null);
    let held = send(&world, "ana", "Bom dia").unwrap().findings;
    assert_eq!(held[0].level, Severity::Unchecked);
    world.set(None, "provider", "p".into());
    assert_eq!(send(&world, "ana", "Bom dia"), Ok(Findings::default()));
}

#[test]
fn a_chats_scenario_replaces_the_global_one_and_is_shared_by_its_text() {
    let world = world();
    save_own(&world, "ana", " casual ");
    assert_eq!(world.compilations(), 2, "the global one and the chat's");
    send(&world, "ana", "seu idiota").unwrap();
    let card = world.shown(draft::TICKET_BAND, UiKey::Ticket(ticket()));
    assert!(card.contains("this chat's scenario"), "{card}");
    let sent: Vec<String> = world
        .calls
        .borrow()
        .iter()
        .filter_map(|call| match call {
            HostCall::LlmRequest(post) => Some(post.body["state"]["scenario"].to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["\"casual\""]);
    // The same text in another chat costs nothing, nor the global one's.
    save_own(&world, "rui", "casual");
    save_own(&world, "bia", "formal");
    assert_eq!(world.compilations(), 2);
    assert_eq!(world.records("compiled"), 3, "one of each chat");
    // Its line and menu say so.
    let line = world.shown(draft::COMPOSER_BAND, UiKey::Chat(chat("ana")));
    assert!(line.contains("This chat's scenario") && line.contains("casual"));
    assert!(
        world
            .shown("chat-menu", UiKey::Chat(chat("ana")))
            .contains("Edit scenario")
    );
}

/// What the host does when a chat goes, or is only cleared.
fn wipe(world: &World, id: &str, deleted: bool) {
    let mut records = world.records.borrow_mut();
    records.retain(|_, record| record.at.owner != Owner::Chat(chat(id)));
    if deleted {
        let mut settings = world.settings.borrow_mut();
        settings.retain(|(chat, _), _| chat.as_deref() != Some(id));
    }
}

#[test]
fn a_deleted_chat_is_in_no_record() {
    let world = world();
    save_own(&world, "ana", "casual");
    save_own(&world, "rui", "casual");
    send(&world, "ana", "Bom dia").unwrap();
    for record in world.records.borrow().values() {
        let whole = json!(record).to_string();
        assert!(!(whole.contains("ana") && whole.contains("rui")), "{whole}");
    }
    wipe(&world, "rui", true);
    wipe(&world, "ana", true);
    for record in world.records.borrow().values() {
        let whole = json!(record).to_string();
        for trace in ["casual", "\"ana\"", "\"rui\""] {
            assert!(!whole.contains(trace), "{whole}");
        }
    }
}

#[test]
fn a_cleared_chat_is_still_guarded_by_its_own_scenario() {
    let world = world();
    save_own(&world, "ana", "casual");
    let before = world.compilations();
    wipe(&world, "ana", false);
    // Not made again yet: held, never passed by the global questions.
    world
        .models
        .borrow_mut()
        .push_back(Ok("no questions".into()));
    let held = send(&world, "ana", "Bom dia").unwrap().findings;
    assert_eq!(held[0].level, Severity::Unchecked);
    wipe(&world, "ana", false);
    assert_eq!(send(&world, "ana", "seu idiota").unwrap().findings.len(), 1);
    assert_eq!(world.compilations(), before + 2);
    assert!(world.calls.borrow().iter().rev().any(|call| matches!(
        call,
        HostCall::LlmRequest(post) if post.body["state"]["scenario"] == "casual"
    )));
}

#[test]
fn removing_a_scenario_leaves_no_trace_of_it() {
    let world = world();
    save_own(&world, "ana", "casual");
    act(&world, UiKey::Chat(chat("ana")), "remove", None);
    assert_eq!(world.records("compiled"), 0);
    assert_eq!(
        world.shown(draft::COMPOSER_BAND, UiKey::Chat(chat("ana"))),
        ""
    );
}

#[test]
fn a_new_classifier_compiles_every_scenario_again_and_keeps_judging_meanwhile() {
    let world = world();
    save_own(&world, "ana", "casual");
    world.set(None, "classifier-model", "typesafe/jev-1.14".into());
    assert_eq!(send(&world, "ana", "Bom dia"), Ok(Findings::default()));
    assert_eq!(world.compilations(), 2, "the older questions judge");
    let plugin = start(&world);
    run(plugin.later(Later::CompileAll)).unwrap();
    assert_eq!(world.compilations(), 4);
    assert_eq!(world.records("compiled"), 1, "the older questions went");
    let band = world.shown(
        draft::SETTINGS_BAND,
        UiKey::Default(parlo_plugin_types::Star::Star),
    );
    assert!(band.contains("Keep this threshold"), "{band}");
}

#[test]
fn a_rewrite_is_shown_and_goes_only_to_the_message_box() {
    let world = world();
    world.set(None, "mode", "block-and-rewrite".into());
    send(&world, "ana", "seu idiota @5511").unwrap();
    let key = || UiKey::Ticket(ticket());
    world
        .models
        .borrow_mut()
        .push_back(Ok("Por favor, @person1".into()));
    act(&world, key(), "rewrite", None);
    assert!(
        world
            .shown(draft::TICKET_BAND, key())
            .contains("Por favor, @5511")
    );
    {
        let calls = world.calls.borrow();
        let asked = calls.iter().rev().find_map(|call| match call {
            HostCall::LlmChat(request) => Some(request),
            _ => None,
        });
        let asked = asked.unwrap();
        assert!(asked.messages[0].content.contains("Is it polite?"));
        assert!(!asked.messages[1].content.contains("5511"));
    }
    // A message box in use changes nothing.
    *world.restore.borrow_mut() = Some(Error::new(code::BUSY, ""));
    act(&world, key(), "use", None);
    assert_eq!(world.records("rewrite"), 1);
    assert_eq!(world.asked(|call| matches!(call, HostCall::Toast(toast) if json!(toast).to_string().contains("Empty the message box"))), 1);
    *world.restore.borrow_mut() = None;
    act(&world, key(), "use", None);
    let restored = world
        .calls
        .borrow()
        .iter()
        .rev()
        .find_map(|call| match call {
            HostCall::Restore(restore) => Some(restore.clone()),
            _ => None,
        });
    let restored = restored.unwrap();
    assert_eq!(restored.text.as_deref(), Some("Por favor, @5511"));
    assert_eq!(restored.mentions.unwrap(), ["5511@s.whatsapp.net"]);
    assert_eq!(restored.cause, "cause");
}

#[test]
fn a_rewrite_is_not_made_when_settings_does_not_offer_it() {
    let world = world();
    send(&world, "ana", "seu idiota").unwrap();
    let before = world.asked(|call| matches!(call, HostCall::LlmChat(_)));
    act(&world, UiKey::Ticket(ticket()), "rewrite", None);
    assert_eq!(
        world.asked(|call| matches!(call, HostCall::LlmChat(_))),
        before
    );
}

#[test]
fn a_text_held_before_the_plugin_says_why() {
    let world = world();
    let held = Record {
        at: RecordRef {
            account: None,
            owner: Owner::Ticket(ticket()),
            key: "held".into(),
        },
        value: json!({"reason": "complies = true: 12% < 70%", "scenario": null}),
    };
    world.records.borrow_mut().insert(at(&held.at), held);
    let needed = parlo_plugin_types::Needed {
        anchor: draft::TICKET_BAND.into(),
        key: UiKey::Ticket(ticket()),
    };
    run(start(&world).ui_needed(needed)).unwrap().unwrap();
    let card = world.shown(draft::TICKET_BAND, UiKey::Ticket(ticket()));
    assert!(
        card.contains("complies") && card.contains("\"12\""),
        "{card}"
    );
}

/// Ends the instance at each call in turn, then sends again from a new one:
/// the text is judged as if nothing had happened.
#[test]
fn an_instance_that_ends_at_any_call_loses_no_verdict() {
    for own in [false, true] {
        for calls in 0.. {
            let world = world();
            if own {
                world.set(Some("ana"), "chat-scenario", "casual".into());
            }
            let plugin = start(&world);
            world.ends_after.set(Some(calls));
            let whole = run(plugin.guard(hook("ana", "seu idiota"))).is_some();
            drop(plugin);
            assert_eq!(send(&world, "ana", "seu idiota").unwrap().findings.len(), 1);
            assert_eq!(send(&world, "ana", "Bom dia"), Ok(Findings::default()));
            assert!(world.compilations() <= 2, "at most the one cut short again");
            if whole {
                assert!(calls > 20, "every call was tried: {calls}");
                break;
            }
        }
    }
}

/// The same for a save, which leaves the most behind.
#[test]
fn a_save_cut_short_at_any_call_is_whole_after_another() {
    for calls in 0.. {
        let world = world();
        save_own(&world, "ana", "casual");
        let plugin = start(&world);
        let action = UiAction {
            anchor: draft::DIALOG.into(),
            key: UiKey::Chat(chat("ana")),
            action: "save".into(),
            values: BTreeMap::from([("scenario".into(), "short".into())]),
        };
        world.ends_after.set(Some(calls));
        let whole = run(async {
            if let Some(later) = plugin.ui_action("cause", action).await.unwrap() {
                plugin.later(later).await;
            }
        })
        .is_some();
        drop(plugin);
        save_own(&world, "ana", "short");
        assert_eq!(send(&world, "ana", "Bom dia"), Ok(Findings::default()));
        assert_eq!(world.records("compiled"), 1, "after {calls} calls");
        if whole {
            break;
        }
    }
}

/// Ends the instance at each call in turn; the next start files the rest.
#[test]
fn what_was_compiled_before_is_kept_wherever_it_ends_and_compiles_nothing_again() {
    // The questions as the plugin itself makes them, taken from its records.
    let made = |own: Option<&str>| {
        let world = world();
        if let Some(own) = own {
            world.set(Some("bia"), "chat-scenario", own.into());
        }
        send(&world, "bia", "Bom dia").unwrap();
        let records = world.records.borrow();
        let key = own.map_or("in-use", |_| "compiled");
        let kept = records.values().find(|record| record.at.key == key);
        kept.unwrap().value["compiled"].clone()
    };
    let (global, casual) = (made(None), made(Some("casual")));
    let ready = |world: &Rc<World>, calls: Option<usize>| {
        let plugin = start(world);
        world.ends_after.set(calls);
        run(async {
            let reason = ReadyReason::Enabled;
            if let Some(later) = plugin.ready(Ready { reason }).await.unwrap() {
                plugin.later(later).await;
            }
        })
        .is_some()
    };
    for calls in 0.. {
        let world = world();
        world.set(Some("ana"), "chat-scenario", "casual".into());
        world.set(Some("bia"), "chat-scenario", "strict".into());
        *world.old.borrow_mut() = Some(BTreeMap::from([
            (
                "tone-guard.compiled",
                vec![json!({"compiled": global, "threshold-model": "typesafe/jev-1.13"})],
            ),
            (
                "tone-guard.compiled-chats",
                vec![
                    json!({"chat": chat("ana"), "compiled": casual}),
                    json!({"chat": chat("bia"), "compiled": null}),
                ],
            ),
        ]));
        let whole = ready(&world, Some(calls));
        assert!(ready(&world, None));
        assert!(world.old.borrow().is_none(), "after {calls}");
        for text in ["Bom dia", "Boa tarde"] {
            assert_eq!(send(&world, "ana", text), Ok(Findings::default()));
            assert_eq!(send(&world, "carla", text), Ok(Findings::default()));
        }
        assert_eq!(world.compilations(), 0, "after {calls}");
        // One that was never compiled is, once.
        assert_eq!(send(&world, "bia", "Bom dia"), Ok(Findings::default()));
        assert_eq!(world.compilations(), 1);
        let menu = world.shown("chat-menu", UiKey::Chat(chat("bia")));
        assert!(!menu.is_empty(), "its menu says it has a scenario");
        if whole {
            assert!(calls > 15, "every call was tried: {calls}");
            break;
        }
    }
}

#[test]
fn enabling_publishes_the_menu_and_the_settings() {
    let world = world();
    world.set(None, "scenario", "".into());
    let ready = Ready {
        reason: ReadyReason::Enabled,
    };
    run(start(&world).ready(ready)).unwrap().unwrap();
    let star = || UiKey::Default(parlo_plugin_types::Star::Star);
    let trees = world.trees.borrow();
    let Tree::Menu(menu) = &trees[&("chat-menu".to_owned(), json!(star()).to_string())] else {
        panic!("a menu")
    };
    assert!(matches!(menu.items[0], MenuItem::Submenu { .. }));
    let line = &trees[&(draft::COMPOSER_BAND.to_owned(), json!(star()).to_string())];
    let Tree::Band(Node::Button { label, .. }) = line else {
        panic!("a line")
    };
    assert!(json!(label).to_string().contains("inactive"), "{label:?}");
}
