//! Whole days of the plugin against a small host that keeps records and trees
//! as the contract says, and can end the instance at any call.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::{Future, pending};
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use parlo_plugin_types::{
    Arg, Chat, ChatKind, ChatRef, Content, Details, Error, Event, Found, Keep, Label, Message,
    MessageRef, Messages, Needed, Node, Op, Page, Ready, ReadyReason, Record, RecordRef,
    SettingsChanged, Toast, Tree, UiAction, UiKey, code,
};
use scam_shield_core::{Host, HostCall, Plugin};
use serde_json::{Value, json};

const STRANGER: &str = "5511900000001@s.whatsapp.net";
const ANA: &str = "5511900000002@s.whatsapp.net";
const GROUP: &str = "1@g.us";
const ASKS: &str = "Me faz um pix?";

struct Kept {
    content: Content,
    sender: String,
    sender_name: String,
    from_me: bool,
}

/// What outlives an instance.
#[derive(Default)]
struct World {
    chats: RefCell<BTreeMap<String, String>>,
    messages: RefCell<BTreeMap<MessageRef, Kept>>,
    records: RefCell<BTreeMap<String, Record>>,
    settings: RefCell<BTreeMap<String, Value>>,
    bands: RefCell<BTreeMap<MessageRef, Option<Node>>>,
    menus: RefCell<Vec<ChatRef>>,
    toasts: RefCell<Vec<Toast>>,
    log: RefCell<Vec<String>>,
    calls: Cell<usize>,
    /// The instance ends at the call after this many.
    ends_after: Cell<Option<usize>>,
}

struct Fake(Rc<World>);

/// Parlo with the plugin running in it.
struct Life {
    world: Rc<World>,
    plugin: Plugin<Fake>,
}

fn chat(id: &str) -> ChatRef {
    ChatRef {
        account: "1".into(),
        chat: id.into(),
    }
}

fn message(chat: &str, id: &str) -> MessageRef {
    MessageRef {
        account: "1".into(),
        chat: chat.into(),
        id: id.into(),
    }
}

fn place(at: &RecordRef) -> String {
    json!([at.key, at.owner]).to_string()
}

fn refused<T>(code: &str) -> Result<T, Error> {
    Err(Error::new(code, "no"))
}

impl World {
    fn answer(&self, call: HostCall) -> Result<Value, Error> {
        Ok(match call {
            HostCall::ChatsGet(get) => match self.chats.borrow().get(&get.chat.chat) {
                Some(name) => json!(Chat {
                    kind: match get.chat.chat.ends_with("@g.us") {
                        true => ChatKind::Group,
                        false => ChatKind::Direct,
                    },
                    chat: get.chat,
                    name: name.clone(),
                }),
                None => return refused(code::OUT_OF_SCOPE),
            },
            HostCall::MessagesRead(read) => json!(Messages {
                messages: read.messages.into_iter().map(|at| self.read(at)).collect()
            }),
            HostCall::StoreGet(at) => {
                let records = self.records.borrow();
                let record = records.get(&place(&at));
                record.map_or(Value::Null, |record| record.value.clone())
            }
            HostCall::StoreList(query) => {
                let records = self.records.borrow();
                let mut found = records.iter().filter(|(place, record)| {
                    record.at.key.starts_with(&query.prefix)
                        && query
                            .owner
                            .as_ref()
                            .is_none_or(|owner| record.at.owner == *owner)
                        && query.after.as_ref().is_none_or(|after| *place > after)
                });
                // Pages of two, so that more than one is read.
                let page: Vec<_> = found.by_ref().take(2).collect();
                let last = page.last().map(|(place, _)| (*place).clone());
                json!(Page {
                    records: page.iter().map(|(_, record)| (*record).clone()).collect(),
                    after: last.filter(|_| found.next().is_some()),
                })
            }
            HostCall::StoreBatch(ops) => {
                let mut records = self.records.borrow_mut();
                for op in ops {
                    match op {
                        Op::Put(record) => {
                            let text = record.value.to_string();
                            assert!(!text.contains("pix"), "no text is kept: {text}");
                            records.insert(place(&record.at), record);
                        }
                        Op::Delete(at) => {
                            records.remove(&place(&at));
                        }
                    }
                }
                Value::Null
            }
            HostCall::StoreSetting(setting) => {
                let settings = self.settings.borrow();
                settings.get(&setting.key).cloned().unwrap_or_default()
            }
            HostCall::UiSet(set) => {
                match set.key {
                    UiKey::Message(message) => {
                        assert_eq!(set.keep, Keep::Session);
                        let node = set.tree.map(|tree| match tree {
                            Tree::Band(node) => node,
                            tree => panic!("a band, not {tree:?}"),
                        });
                        self.bands.borrow_mut().insert(message, node);
                    }
                    UiKey::Chat(chat) => {
                        let mut menus = self.menus.borrow_mut();
                        menus.retain(|known| *known != chat);
                        if set.tree.is_some() {
                            menus.push(chat);
                        }
                    }
                    key => panic!("nothing is drawn for {key:?}"),
                }
                Value::Null
            }
            HostCall::UiRefresh(refresh) => {
                // What has nothing is asked for again.
                self.bands.borrow_mut().retain(|message, band| {
                    band.is_some()
                        || refresh
                            .chat
                            .as_ref()
                            .is_some_and(|chat| chat.chat != message.chat)
                });
                Value::Null
            }
            HostCall::UiToast(toast) => {
                self.toasts.borrow_mut().push(toast);
                Value::Null
            }
        })
    }

    fn read(&self, message: MessageRef) -> Found {
        match self.messages.borrow().get(&message) {
            Some(kept) => Found::Message(Message {
                message,
                content: kept.content.clone(),
                from_me: kept.from_me,
                sender: kept.sender.clone(),
                details: Details {
                    sender_name: kept.sender_name.clone(),
                    ..Details::default()
                },
                copy: None,
            }),
            None => Found::Error(Error::new(code::GONE, "deleted")),
        }
    }

    fn keys(&self, prefix: &str) -> Vec<String> {
        let records = self.records.borrow();
        let keys = records.values().map(|record| record.at.key.clone());
        keys.filter(|key| key.starts_with(prefix)).collect()
    }
}

impl Host for Fake {
    async fn call(&self, call: HostCall) -> Result<Value, Error> {
        let world = &self.0;
        if world.ends_after.get() == Some(world.calls.get()) {
            pending::<()>().await;
        }
        world.calls.set(world.calls.get() + 1);
        world.answer(call)
    }

    fn log(&self, line: &str) {
        self.0.log.borrow_mut().push(line.to_owned());
    }
}

/// Runs to the end, or `None` when the instance ended before it.
fn run<T>(work: impl Future<Output = T>) -> Option<T> {
    match pin!(work).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(done) => Some(done),
        Poll::Pending => None,
    }
}

impl Life {
    fn new() -> Self {
        let world = Rc::new(World::default());
        for (id, name) in [
            (STRANGER, "+55 11 90000-0001"),
            (ANA, "Ana Souza"),
            (GROUP, "Turma"),
        ] {
            world.chats.borrow_mut().insert(id.into(), name.into());
        }
        let plugin = Plugin::new(Fake(Rc::clone(&world)));
        Self { world, plugin }
    }

    /// The instance is over, and with it every band.
    fn restart(&mut self) {
        self.world.bands.borrow_mut().clear();
        self.world.calls.set(0);
        self.world.ends_after.set(None);
        self.plugin = Plugin::new(Fake(Rc::clone(&self.world)));
        let reason = ReadyReason::Restarted;
        run(self.plugin.ready(Ready { reason })).unwrap().unwrap();
    }

    fn says(&self, chat: &str, id: &str, text: &str) -> MessageRef {
        self.says_as(chat, id, text, "x@s.whatsapp.net", "+55 11 90000-0009")
    }

    fn says_as(&self, chat: &str, id: &str, text: &str, sender: &str, name: &str) -> MessageRef {
        let message = message(chat, id);
        let kept = Kept {
            content: Content::Text { text: text.into() },
            sender: sender.into(),
            sender_name: name.into(),
            from_me: false,
        };
        self.world
            .messages
            .borrow_mut()
            .insert(message.clone(), kept);
        self.world.bands.borrow_mut().remove(&message);
        message
    }

    /// What the user sees under a message, which is asked for when it is not
    /// known.
    fn band(&self, message: &MessageRef) -> Vec<String> {
        if !self.world.bands.borrow().contains_key(message) {
            let needed = Needed {
                anchor: "message-band".into(),
                key: UiKey::Message(message.clone()),
            };
            run(self.plugin.needed(needed)).unwrap().unwrap();
        }
        let bands = self.world.bands.borrow();
        let mut lines = Vec::new();
        if let Some(Some(node)) = bands.get(message) {
            read(node, &mut lines);
        }
        lines
    }

    fn title(&self, message: &MessageRef) -> String {
        self.band(message).first().cloned().unwrap_or_default()
    }

    fn click(&self, key: UiKey, action: &str) -> Option<Result<(), Error>> {
        run(self.plugin.ui_action(UiAction {
            anchor: "message-band".into(),
            key,
            action: action.into(),
            values: BTreeMap::new(),
        }))
    }

    fn set(&self, key: &str, value: bool) {
        let mut settings = self.world.settings.borrow_mut();
        settings.insert(key.into(), value.into());
        drop(settings);
        let changed = Event::SettingsChanged(SettingsChanged {
            key: key.into(),
            chat: None,
            value: value.into(),
            item: None,
        });
        run(self.plugin.event(changed)).unwrap().unwrap();
    }
}

fn read(node: &Node, lines: &mut Vec<String>) {
    match node {
        Node::Stack { children, .. } => children.iter().for_each(|node| read(node, lines)),
        Node::Text { spans, .. } => lines.push(spans.iter().map(|span| said(&span.text)).collect()),
        Node::Button { label, .. } => lines.push(format!("[{}]", said(label))),
        node => panic!("no other component is used: {node:?}"),
    }
}

fn said(label: &Label) -> String {
    match label {
        Label::Text(text) => text.clone(),
        Label::Verbatim { verbatim } => verbatim.clone(),
        Label::Key { key, args } => args.iter().fold(key.clone(), |text, (name, arg)| {
            let Arg::Text(value) = arg else {
                panic!("only words are filled in")
            };
            text.replace(&format!("{{{name}}}"), value)
        }),
    }
}

const ATTENTION: &str = "Attention: signs of a scam";
const HIGH: &str = "High risk: signs of a scam";

#[test]
fn what_is_said_later_weighs_on_what_is_on_screen_already() {
    let life = Life::new();
    let charge = life.says(STRANGER, "1", "Segue a chave pix: ana@example.com");
    let asks = life.says(STRANGER, "2", ASKS);
    assert_eq!(life.band(&charge), [""; 0]);
    assert_eq!(life.title(&asks), ATTENTION);
    let new = life.says(STRANGER, "3", "Troquei de número, tá?");
    assert_eq!(life.title(&new), ATTENTION);
    assert_eq!(life.title(&charge), HIGH);
    assert_eq!(life.title(&asks), HIGH);
}

#[test]
fn a_contact_is_known_once_their_chat_was_on_screen() {
    let life = Life::new();
    let text = "Oi, aqui é a Ana Souza. Me faz um pix?";
    let first = life.says(STRANGER, "1", text);
    // Nobody told the plugin of any Ana.
    assert_eq!(life.title(&first), ATTENTION);
    life.band(&life.says(ANA, "a", "Oi"));
    let second = life.says(STRANGER, "2", text);
    assert_eq!(life.title(&second), HIGH);
    assert!(
        life.band(&second)
            .contains(&"[Look for the old chat]".into())
    );
    // No more, once Ana is not in the contacts any more.
    let mut chats = life.world.chats.borrow_mut();
    chats.insert(ANA.into(), "+55 11 90000-0002".into());
    drop(chats);
    let third = life.says(STRANGER, "3", text);
    assert_eq!(life.title(&third), ATTENTION);
}

#[test]
fn the_name_given_before_counts_when_money_is_asked_for() {
    let life = Life::new();
    life.band(&life.says(ANA, "a", "Oi"));
    let hello = life.says(STRANGER, "1", "Oi, é a Ana");
    assert_eq!(life.band(&hello), [""; 0]);
    let asks = life.says(STRANGER, "2", ASKS);
    assert_eq!(life.title(&asks), HIGH);
}

#[test]
fn the_chat_is_offered_as_a_notice_and_only_while_it_is_there() {
    let life = Life::new();
    life.band(&life.says(ANA, "a", "Oi"));
    let asks = life.says(STRANGER, "1", "É a Ana Souza, me faz um pix?");
    life.band(&asks);
    let find = || {
        life.click(UiKey::Message(asks.clone()), &format!("open:{ANA}"))
            .unwrap()
            .unwrap();
        life.world.toasts.borrow_mut().pop().unwrap()
    };
    let toast = find();
    assert_eq!(
        said(&toast.text),
        "Click here to open the chat with Ana Souza"
    );
    assert_eq!(toast.chat, Some(chat(ANA)));
    life.world.chats.borrow_mut().remove(ANA);
    assert_eq!(find().chat, None);
}

#[test]
fn safe_is_about_the_text_that_was_read() {
    let mut life = Life::new();
    let asks = life.says(STRANGER, "1", ASKS);
    life.band(&asks);
    life.click(UiKey::Message(asks.clone()), "safe");
    assert_eq!(life.band(&asks), [""; 0]);
    life.restart();
    assert_eq!(life.band(&asks), [""; 0]);
    assert_eq!(life.world.keys("warned"), [""; 0]);
    // Edited into something else.
    life.says(STRANGER, "1", "Me faz um pix urgente?");
    assert_eq!(life.title(&asks), HIGH);
}

#[test]
fn a_new_number_that_is_safe_weighs_no_more() {
    let life = Life::new();
    let new = life.says(STRANGER, "1", "Troquei de número");
    let asks = life.says(STRANGER, "2", ASKS);
    life.band(&new);
    assert_eq!(life.title(&asks), HIGH);
    life.click(UiKey::Message(new.clone()), "safe");
    assert_eq!(life.title(&asks), ATTENTION);
    assert_eq!(life.band(&new), [""; 0]);
}

#[test]
fn in_a_group_one_person_is_trusted_and_the_others_are_not() {
    let life = Life::new();
    life.set("groups", true);
    let mut chats = life.world.chats.borrow_mut();
    for (id, name) in [
        ("a@lid", "~Bia"),
        ("b@lid", "+55 11 90000-0003"),
        ("c@lid", "Caio"),
    ] {
        chats.insert(id.into(), name.into());
    }
    drop(chats);
    let by = |id: &str, who: &str| life.says_as(GROUP, id, ASKS, who, "Somebody");
    let (one, two, other) = (by("1", "a@lid"), by("2", "a@lid"), by("3", "b@lid"));
    for message in [&one, &two, &other] {
        assert_eq!(life.title(message), ATTENTION);
    }
    life.click(UiKey::Message(one), "trust");
    assert_eq!(life.band(&two), [""; 0]);
    assert_eq!(life.title(&other), ATTENTION);
    // And somebody in the contacts is not looked at.
    let saved = life.says_as(GROUP, "4", "Me faz um pix urgente", "c@lid", "Ana Souza");
    assert_eq!(life.band(&saved), [""; 0]);
    // What a group says of itself is nobody's claim.
    life.band(&life.says_as(GROUP, "5", "Troquei de número", "a@lid", "~Somebody"));
    assert_eq!(life.world.keys("claims"), [""; 0]);
    life.set("groups", false);
    assert_eq!(life.band(&other), [""; 0]);
}

#[test]
fn one_message_that_is_gone_keeps_no_other_from_its_turn() {
    let life = Life::new();
    let asks: Vec<_> = (0..5)
        .map(|id| life.says(ANA, &id.to_string(), "Me faz um pix urgente?"))
        .collect();
    life.set("known", true);
    for message in &asks {
        assert_eq!(life.title(message), ATTENTION);
    }
    life.world.messages.borrow_mut().remove(&asks[1]);
    life.set("known", false);
    for message in [&asks[0], &asks[2], &asks[3], &asks[4]] {
        assert_eq!(life.band(message), [""; 0]);
    }
}

/// Whatever call a click ends at, the next instance has it whole or not at
/// all, and the click can be made again.
#[test]
fn a_click_that_was_cut_short_is_whole_or_nothing() {
    for after in 0.. {
        let mut life = Life::new();
        let asks = life.says(STRANGER, "1", ASKS);
        let other = life.says(STRANGER, "2", "Me faz um pix de 50?");
        life.band(&asks);
        life.band(&other);
        life.world
            .ends_after
            .set(Some(life.world.calls.get() + after));
        let whole = life.click(UiKey::Message(asks.clone()), "trust").is_some();
        life.restart();
        let trusted = life.world.keys("trust/") == ["trust/favour"];
        let lines = usize::from(!trusted) * 4;
        assert_eq!(life.band(&asks).len(), lines, "after {after}");
        assert_eq!(life.band(&other).len(), lines, "after {after}");
        assert_eq!(life.world.menus.borrow().len(), usize::from(trusted));
        life.click(UiKey::Message(asks.clone()), "trust");
        assert_eq!(life.band(&other), [""; 0]);
        let back = UiKey::Chat(chat(STRANGER));
        life.click(back, "warn-again").unwrap().unwrap();
        assert_eq!(life.title(&other), ATTENTION);
        assert!(life.world.menus.borrow().is_empty());
        if whole {
            return;
        }
    }
}

#[test]
fn a_message_that_went_away_is_no_error() {
    let life = Life::new();
    let gone = message(STRANGER, "9");
    assert_eq!(life.band(&gone), [""; 0]);
    let click = life.click(UiKey::Message(gone), "safe");
    assert_eq!(click, Some(Ok(())));
    assert!(life.world.log.borrow().is_empty());
}

#[test]
fn trust_for_one_sign_leaves_the_others() {
    let life = Life::new();
    life.band(&life.says(ANA, "a", "Oi"));
    let asks = life.says(STRANGER, "1", ASKS);
    life.band(&asks);
    life.click(UiKey::Message(asks), "trust");
    assert_eq!(
        life.band(&life.says(STRANGER, "5", "Me faz um pix?")),
        [""; 0]
    );
    for (id, text) in [
        ("2", "Oi mãe, me faz um pix de 900 urgente?"),
        ("3", "Oi mãe, me empresta 900, urgente, não avisa ninguém"),
        ("4", "Aqui é a Ana, preciso de 900 no pix agora, urgente"),
    ] {
        assert!(
            !life.band(&life.says(STRANGER, id, text)).is_empty(),
            "{text}"
        );
    }
}

#[test]
fn trust_for_a_bill_is_not_for_a_loan() {
    let life = Life::new();
    let bill = "Pague o frete de R$ 20 em https://lojadamaria.com.br/pagar";
    let bill = life.says(STRANGER, "1", bill);
    assert_eq!(life.title(&bill), ATTENTION);
    life.click(UiKey::Message(bill.clone()), "trust");
    assert_eq!(life.band(&bill), [""; 0]);
    let loan = life.says(STRANGER, "2", "Me empresta 900 reais?");
    assert_eq!(life.title(&loan), ATTENTION);
}

const CODE: &str = "Me manda o código que chegou por SMS?";

#[test]
fn nobody_is_trusted_with_a_code() {
    let life = Life::new();
    let code = life.says(STRANGER, "1", CODE);
    let lines = life.band(&code);
    assert_eq!(lines.iter().filter(|line| line.starts_with('[')).count(), 1);
    life.click(UiKey::Message(code.clone()), "safe");
    assert_eq!(life.band(&code), [""; 0]);
    let again = life.says(
        STRANGER,
        "2",
        "Me passa o código de verificação que chegou por SMS",
    );
    assert_eq!(life.title(&again), HIGH);
}

/// Parlo gives the name of somebody's profile as it is where there is no chat
/// with them, so a name alone does not say that they are in the contacts.
#[test]
fn in_a_group_only_the_chat_with_somebody_says_who_they_are() {
    let life = Life::new();
    life.set("groups", true);
    let by = |id: &str, text: &str, who: &str, name: &str| {
        life.band(&life.says_as(GROUP, id, text, who, name))
    };
    // No chat: what the message asks is judged, and nothing is said of them.
    let lines = by("1", CODE, "beto@lid", "Beto");
    assert_eq!(lines[0], ATTENTION);
    let claims = "Oi mãe, troquei de número, aqui é a Ana Souza";
    assert_eq!(by("2", claims, "beto@lid", "Beto"), [""; 0]);
    let all = by("3", &format!("{claims}. {CODE}"), "beto@lid", "Beto");
    assert!(
        all.iter()
            .all(|line| !line.contains("contacts") && !line.contains("numbers"))
    );
    // A chat under their number, and one of a contact.
    assert_eq!(by("4", CODE, STRANGER, "Beto")[0], HIGH);
    assert_eq!(by("5", CODE, ANA, "Ana Souza"), [""; 0]);
}

#[test]
fn a_contact_that_was_removed_is_forgotten() {
    let life = Life::new();
    life.band(&life.says(ANA, "a", "Oi"));
    assert_eq!(life.world.keys("contact"), ["contact"]);
    let mut chats = life.world.chats.borrow_mut();
    chats.insert(ANA.into(), "+55 11 90000-0002".into());
    drop(chats);
    life.band(&life.says(ANA, "b", "Oi"));
    assert_eq!(life.world.keys("contact"), [""; 0]);
}

#[test]
fn the_likest_name_that_was_given_counts() {
    let life = Life::new();
    life.band(&life.says(ANA, "a", "Oi"));
    life.band(&life.says(STRANGER, "1", "Oi, é a Ana"));
    life.band(&life.says(STRANGER, "2", "Aqui é a Ana Souza"));
    let charge = life.says(STRANGER, "3", "A chave pix é ana@example.com");
    assert_eq!(life.title(&charge), HIGH);
}

/// What only scams do is no habit of an honest person.
#[test]
fn nobody_is_trusted_with_a_trap_or_a_false_address() {
    let life = Life::new();
    for (id, text) in [
        ("1", "Ganhe R$ 300 por dia avaliando hotéis"),
        ("2", "https://enel-fatura.com"),
        ("3", "https://p\u{430}ypal.com"),
        ("4", "https://www.itau.com.br@golpe.example/a"),
        // Trust for the loan would leave the rest, and the same warning.
        ("5", "Me empresta 900 reais urgente?"),
    ] {
        let lines = life.band(&life.says(STRANGER, id, text));
        let buttons = lines.iter().filter(|line| line.starts_with('['));
        assert_eq!(buttons.count(), 1, "{lines:?}");
    }
}

#[test]
fn trust_for_a_link_is_for_its_address() {
    let life = Life::new();
    let short = life.says(STRANGER, "1", "Catálogo: https://bit.ly/3x");
    assert_eq!(life.title(&short), ATTENTION);
    life.click(UiKey::Message(short), "trust");
    let same = life.says(STRANGER, "2", "Novo catálogo: https://bit.ly/4y");
    assert_eq!(life.band(&same), [""; 0]);
    let other = life.says(STRANGER, "3", "Olha: https://tinyurl.com/4y");
    assert_eq!(life.title(&other), ATTENTION);
}
