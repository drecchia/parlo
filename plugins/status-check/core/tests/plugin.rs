//! The plugin over a host kept in memory. What Parlo itself does with the
//! calls is in the stories of `tests/`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::sync::LazyLock;

use futures_executor::block_on;
use parlo_plugin_types::{
    Account, AccountState, Arg, ChatRef, CompareAndSet, Error, Event, Fetch, Fetched, How, Keep,
    Label, Needed, Node, Op, Open, Owner, Page, Query, Ready, ReadyReason, Record, RecordRef,
    Schedule, ScheduleDue, SetTree, SettingRef, SettingsChanged, Toast, Tree, UiAction, UiKey,
    code, draft,
};
use serde_json::{Value, json};
use status_check_core::host::{Answer, Host};
use status_check_core::{StatusCheck, texts, view};

const START: i64 = 1_700_000_000_000;
const SECOND: i64 = 1_000;
const MINUTE: i64 = 60 * SECOND;

/// A status and a body, or the code of a failure.
type Said = Result<(u16, String), &'static str>;

#[derive(Default)]
struct Fake {
    now: Cell<i64>,
    offline: Cell<bool>,
    settings: RefCell<BTreeMap<String, Value>>,
    /// What is ticked, by chat.
    ticked: RefCell<BTreeMap<String, Value>>,
    records: RefCell<BTreeMap<RecordRef, Value>>,
    /// What each service answers from now on; one that is not here is silent.
    answers: RefCell<BTreeMap<String, Said>>,
    fetched: RefCell<Vec<Fetch>>,
    /// How far the clock goes on during the next request.
    sleeps: Cell<i64>,
    /// The moment of the schedule.
    wake: Cell<Option<i64>>,
    bands: RefCell<BTreeMap<String, Node>>,
    /// Ana's band when the last request was made.
    band_while_asking: RefCell<Option<Node>>,
    settings_band: RefCell<Option<Node>>,
    kept: RefCell<Vec<(String, Keep, bool)>>,
    dialog: RefCell<Option<Node>>,
    toasts: RefCell<VecDeque<Toast>>,
    message_box: RefCell<String>,
}

fn nothing_there() -> Error {
    Error::new(code::UNREACHABLE, "")
}

impl Host for Fake {
    fn now(&self) -> i64 {
        self.now.get()
    }

    async fn fetch(&self, request: &Fetch) -> Answer {
        // The rounds go on also when the instance ends here.
        let next = self.wake.get();
        assert!(next.is_some_and(|at| at > self.now.get()), "{next:?}");
        *self.band_while_asking.borrow_mut() = self.bands.borrow().get("ana").cloned();
        self.fetched.borrow_mut().push(request.clone());
        // Another delivery may come in here.
        let mut first = true;
        std::future::poll_fn(|context| {
            if std::mem::take(&mut first) {
                context.waker().wake_by_ref();
                return std::task::Poll::Pending;
            }
            std::task::Poll::Ready(())
        })
        .await;
        self.now.set(self.now.get() + self.sleeps.take());
        let id = request.url.item.clone().unwrap();
        let answer = self.answers.borrow().get(&id).cloned();
        let result = match answer {
            Some(Ok((status, body))) => Ok(Fetched {
                status,
                content_type: None,
                body,
            }),
            Some(Err(code)) => Err(Error::new(code, "")),
            None => Err(nothing_there()),
        };
        Answer {
            result,
            took_ms: 20,
        }
    }

    async fn accounts(&self) -> Result<Vec<Account>, Error> {
        Ok(vec![Account {
            account: "1".into(),
            id: None,
            name: String::new(),
            default: true,
            open: true,
            state: match self.offline.get() {
                true => AccountState::Disconnected,
                false => AccountState::Connected,
            },
            reason: None,
        }])
    }

    async fn locale(&self) -> Result<String, Error> {
        Ok("en".into())
    }

    async fn get(&self, at: &RecordRef) -> Result<Option<Value>, Error> {
        Ok(self.records.borrow().get(at).cloned())
    }

    /// Two at a time, so that the pages are read to the end.
    async fn list(&self, query: &Query) -> Result<Page, Error> {
        let all = self.records.borrow();
        let skipped: usize = query
            .after
            .as_ref()
            .map_or(0, |after| after.parse().unwrap());
        let of_owner = |at: &RecordRef| query.owner.as_ref().is_none_or(|of| *of == at.owner);
        let mut found = all
            .iter()
            .filter(|(at, _)| of_owner(at) && at.key.starts_with(&query.prefix))
            .map(|(at, value)| Record::new(at.clone(), value.clone()))
            .skip(skipped);
        let records: Vec<_> = found.by_ref().take(2).collect();
        let after = found.next().map(|_| (skipped + 2).to_string());
        Ok(Page { records, after })
    }

    async fn batch(&self, ops: Vec<Op>) -> Result<(), Error> {
        for op in ops {
            match op {
                Op::Put(record) => {
                    let mut all = self.records.borrow_mut();
                    all.insert(record.at, record.value);
                }
                Op::Delete(at) => {
                    self.records.borrow_mut().remove(&at);
                }
            }
        }
        Ok(())
    }

    async fn setting(&self, setting: &SettingRef) -> Result<Option<Value>, Error> {
        Ok(match &setting.chat {
            Some(chat) => self.ticked.borrow().get(&chat.chat).cloned(),
            None => self.settings.borrow().get(&setting.key).cloned(),
        })
    }

    async fn schedule(&self, schedule: &Schedule) -> Result<(), Error> {
        self.wake.set(schedule.at);
        Ok(())
    }

    async fn set_tree(&self, set: &SetTree) -> Result<(), Error> {
        let tree = match &set.tree {
            Some(Tree::Band(tree)) => Some(tree.clone()),
            _ => None,
        };
        match (&set.key, set.anchor.as_str()) {
            (UiKey::Chat(chat), _) => {
                let kept = (chat.chat.clone(), set.keep, tree.is_some());
                self.kept.borrow_mut().push(kept);
                let mut bands = self.bands.borrow_mut();
                match tree {
                    Some(tree) => bands.insert(chat.chat.clone(), tree),
                    None => bands.remove(&chat.chat),
                };
            }
            (_, draft::SETTINGS_BAND) => *self.settings_band.borrow_mut() = tree,
            _ => {}
        }
        Ok(())
    }

    async fn open(&self, dialog: &Open) -> Result<(), Error> {
        let mut open = self.dialog.borrow_mut();
        if open.is_none() && dialog.cause.is_none() {
            return Err(Error::new(code::NEEDS_GESTURE, ""));
        }
        *open = Some(dialog.tree.clone());
        Ok(())
    }

    async fn toast(&self, toast: &Toast) -> Result<(), Error> {
        self.toasts.borrow_mut().push_back(toast.clone());
        Ok(())
    }

    async fn compose(&self, set: &CompareAndSet) -> Result<(), Error> {
        let mut text = self.message_box.borrow_mut();
        match set.how {
            None if !set.expect.contains(&text) => return Err(Error::new(code::BUSY, "")),
            Some(How::Append) => {
                assert!(set.cause.is_some());
                *text = format!("{text}\n{}", set.text);
            }
            _ => text.clone_from(&set.text),
        }
        Ok(())
    }
}

fn chat(id: &str) -> ChatRef {
    ChatRef {
        account: "1".into(),
        chat: id.into(),
    }
}

fn service(id: &str, name: &str) -> Value {
    json!({
        "id": id, "name": name, "url": { "secret": "set" },
        "check": "status", "status": "200", "slow-after": 3000,
    })
}

/// A plugin that checks two services. Ana uses the first, Bia both.
fn plugin() -> StatusCheck<Fake> {
    let plugin = StatusCheck::new(Fake::default());
    let host = &plugin.host;
    host.now.set(START);
    let services = json!([service("api", "API"), service("site", "Site")]);
    host.settings.borrow_mut().extend([
        ("checking".to_owned(), json!(true)),
        ("interval".to_owned(), json!(2)),
        ("services".to_owned(), services),
    ]);
    let since = json!({ "since": START });
    host.ticked.borrow_mut().extend([
        ("ana".to_owned(), json!({ "api": since })),
        ("bia".to_owned(), json!({ "api": since, "site": since })),
    ]);
    answer(&plugin, "api", 200);
    answer(&plugin, "site", 200);
    block_on(plugin.ready(Ready {
        reason: ReadyReason::Enabled,
    }))
    .unwrap();
    for id in ["ana", "bia"] {
        need(&plugin, id);
    }
    plugin
}

fn need(plugin: &StatusCheck<Fake>, id: &str) {
    let needed = Needed {
        anchor: draft::COMPOSER_BAND.into(),
        key: UiKey::Chat(chat(id)),
    };
    block_on(plugin.ui_needed(needed)).unwrap();
}

fn answer(plugin: &StatusCheck<Fake>, id: &str, status: u16) {
    let answer = Ok((status, String::new()));
    plugin.host.answers.borrow_mut().insert(id.into(), answer);
}

fn silent(plugin: &StatusCheck<Fake>, id: &str) {
    plugin.host.answers.borrow_mut().remove(id);
}

fn due(at: i64) -> ScheduleDue {
    ScheduleDue {
        key: "round".into(),
        account: None,
        at,
        late_ms: 0,
    }
}

/// Goes on to the moment the plugin wants, and answers how long that was.
fn next(plugin: &StatusCheck<Fake>) -> i64 {
    let at = plugin.host.wake.take().expect("a round is planned");
    let waited = at - plugin.host.now.get();
    plugin.host.now.set(at);
    block_on(plugin.schedule_due(due(at))).unwrap();
    waited
}

fn changed(plugin: &StatusCheck<Fake>, key: &str, of: Option<&str>, item: Option<&str>) {
    let event = Event::SettingsChanged(SettingsChanged {
        key: key.into(),
        chat: of.map(chat),
        value: Value::Null,
        item: item.map(str::to_owned),
    });
    block_on(plugin.event(event)).unwrap();
}

fn click(plugin: &StatusCheck<Fake>, id: &str, action: &str) {
    let used = UiAction {
        anchor: draft::COMPOSER_BAND.into(),
        key: UiKey::Chat(chat(id)),
        action: action.into(),
        values: BTreeMap::new(),
    };
    block_on(plugin.ui_action("click", used)).unwrap();
}

fn catalog() -> &'static BTreeMap<String, String> {
    static CATALOG: LazyLock<BTreeMap<String, String>> =
        LazyLock::new(|| serde_json::from_str(include_str!("../../i18n/pt-BR.json")).unwrap());
    &CATALOG
}

/// In English. What is drawn without a translation fails the test that draws
/// it.
fn words(label: &Label) -> String {
    if let Label::Text(key) | Label::Key { key, .. } = label {
        assert!(catalog().contains_key(key), "{key:?} has no translation");
    }
    match label {
        Label::Text(text) | Label::Verbatim { verbatim: text } => text.clone(),
        Label::Key { key, args } => args.iter().fold(key.clone(), |text, (name, arg)| {
            let value = match arg {
                Arg::Text(text) => text.clone(),
                Arg::Moment { at, .. } => format!("+{}s", (at - START) / SECOND),
                Arg::Label(label) => words(label),
            };
            text.replace(&format!("{{{name}}}"), &value)
        }),
    }
}

fn lines(node: &Node) -> Vec<String> {
    match node {
        Node::Stack { children, .. } => children.iter().flat_map(lines).collect(),
        Node::Text { spans, .. } => vec![spans.iter().map(|span| words(&span.text)).collect()],
        Node::Progress { label } => vec![words(label)],
        Node::Button { label, .. } => vec![format!("[{}]", words(label))],
        _ => Vec::new(),
    }
}

fn band(plugin: &StatusCheck<Fake>, id: &str) -> Vec<String> {
    let bands = plugin.host.bands.borrow();
    bands.get(id).map(lines).unwrap_or_default()
}

fn dialog(plugin: &StatusCheck<Fake>) -> Vec<String> {
    lines(plugin.host.dialog.borrow().as_ref().unwrap())
}

fn toasts(plugin: &StatusCheck<Fake>) -> Vec<(String, Option<ChatRef>)> {
    let said = std::mem::take(&mut *plugin.host.toasts.borrow_mut());
    said.into_iter()
        .map(|toast| (words(&toast.text), toast.chat))
        .collect()
}

fn asked(plugin: &StatusCheck<Fake>) -> usize {
    std::mem::take(&mut *plugin.host.fetched.borrow_mut()).len()
}

#[test]
fn a_service_is_down_after_two_failures_and_back_after_two_answers() {
    let plugin = plugin();
    assert_eq!(next(&plugin), 5 * SECOND);
    let fine = ["API: well", "Last check +5s", "[Details]"];
    assert_eq!(band(&plugin, "ana"), fine);

    answer(&plugin, "api", 500);
    assert_eq!(next(&plugin), 2 * MINUTE);
    assert_eq!(band(&plugin, "ana")[0], "API: well");
    assert_eq!(
        next(&plugin),
        30 * SECOND,
        "it asks again before it says so"
    );
    assert_eq!(
        band(&plugin, "ana"),
        [
            "API: down since +125s",
            "Last check +155s",
            "[Details]",
            "[Tell the client]"
        ]
    );
    assert_eq!(
        band(&plugin, "bia")[..2],
        ["API: down since +125s", "Site: well"]
    );

    answer(&plugin, "api", 200);
    assert_eq!(next(&plugin), 2 * MINUTE);
    assert_eq!(band(&plugin, "ana")[0], "API: down since +125s");
    assert_eq!(next(&plugin), 30 * SECOND);
    assert_eq!(band(&plugin, "ana")[0], "API: well");
    assert_eq!(next(&plugin), 2 * MINUTE);
}

/// A round asks each service once, by its item, and nothing but that.
#[test]
fn only_the_listed_services_are_read() {
    let plugin = plugin();
    next(&plugin);
    let fetched = plugin.host.fetched.borrow();
    let asked: Vec<_> = fetched
        .iter()
        .map(|asked| {
            assert!(asked.method == "GET" && asked.body.is_none());
            let (item, field) = (asked.url.item.as_deref(), asked.url.field.as_deref());
            (asked.url.setting.as_str(), item.unwrap(), field.unwrap())
        })
        .collect();
    assert_eq!(
        asked,
        [("services", "api", "url"), ("services", "site", "url")]
    );
}

#[test]
fn without_a_network_there_is_no_data() {
    let plugin = plugin();
    next(&plugin);
    plugin.host.offline.set(true);
    silent(&plugin, "api");
    silent(&plugin, "site");
    next(&plugin);
    for _ in 0..10 {
        assert_eq!(next(&plugin), 2 * MINUTE);
    }
    let band = band(&plugin, "bia");
    assert_eq!(
        band[0],
        "API, Site: no data, there is no answer, and Parlo has no connection"
    );
    assert!(!band.contains(&"[Tell the client]".to_owned()));
    plugin.host.offline.set(false);
    answer(&plugin, "api", 200);
    answer(&plugin, "site", 200);
    next(&plugin);
    assert_eq!(self::band(&plugin, "bia")[0], "API, Site: well");
}

/// Parlo takes a while to see that its own connection is gone.
#[test]
fn when_all_fall_silent_the_network_is_doubted_first() {
    let plugin = plugin();
    next(&plugin);
    silent(&plugin, "api");
    silent(&plugin, "site");
    let doubted = "API, Site: no data, no service answers, check your own network";
    next(&plugin);
    assert_eq!(next(&plugin), MINUTE);
    assert_eq!(band(&plugin, "bia")[0], doubted);
    assert_eq!(next(&plugin), MINUTE);
    assert_eq!(band(&plugin, "bia")[0], doubted);
    next(&plugin);
    assert_eq!(
        band(&plugin, "bia")[..2],
        ["API: down since +125s", "Site: down since +125s"]
    );
}

#[test]
fn a_service_that_stays_silent_is_down_beside_one_that_answers() {
    let plugin = plugin();
    next(&plugin);
    silent(&plugin, "api");
    for _ in 0..4 {
        next(&plugin);
    }
    assert_eq!(
        band(&plugin, "bia")[..2],
        ["API: down since +125s", "Site: well"]
    );
}

/// The delivery comes again when the instance ended before its answer. It is
/// not a second check, and a long sleep is one round.
#[test]
fn rounds_neither_repeat_nor_pile_up() {
    let plugin = plugin();
    next(&plugin);
    answer(&plugin, "api", 500);
    let at = START + 125 * SECOND;
    next(&plugin);
    asked(&plugin);
    block_on(plugin.schedule_due(due(at))).unwrap();
    assert_eq!(asked(&plugin), 0);
    assert_eq!(band(&plugin, "ana")[0], "API: well");
    assert_eq!(plugin.host.wake.get(), Some(at + 30 * SECOND));

    // Eight hours later only one is due, and the night has no data.
    plugin.host.now.set(at + 8 * 60 * MINUTE);
    block_on(plugin.schedule_due(due(at + 30 * SECOND))).unwrap();
    assert_eq!(asked(&plugin), 2);
    let now = plugin.host.now.get();
    assert_eq!(plugin.host.wake.get(), Some(now + 30 * SECOND));
    assert_eq!(
        band(&plugin, "ana")[0],
        "API: no data, it answered HTTP 500"
    );
    click(&plugin, "ana", view::DETAILS);
    let said = dialog(&plugin);
    assert!(
        said.contains(&"Last 24 hours: well 2 min, no data 8 h".to_owned()),
        "{said:?}"
    );
}

#[test]
fn a_round_the_computer_slept_through_says_nothing() {
    let plugin = plugin();
    next(&plugin);
    silent(&plugin, "api");
    plugin.host.sleeps.set(60 * MINUTE);
    next(&plugin);
    let band = band(&plugin, "ana");
    assert_eq!(band, ["API: well", "Last check +5s", "[Details]"]);
    assert_eq!(next(&plugin), 30 * SECOND);
}

/// The user presses "Check now" while a round is under way.
#[test]
fn two_rounds_are_never_under_way_at_once() {
    let plugin = plugin();
    next(&plugin);
    asked(&plugin);
    let at = plugin.host.wake.get().unwrap();
    plugin.host.now.set(at);
    let press = || UiAction {
        anchor: draft::SETTINGS_BAND.into(),
        key: UiKey::Default(parlo_plugin_types::Star::Star),
        action: view::CHECK.into(),
        values: BTreeMap::new(),
    };
    block_on(async {
        let (round, click) = futures_util::future::join(
            plugin.schedule_due(due(at)),
            plugin.ui_action("click", press()),
        )
        .await;
        round.and(click).unwrap();
    });
    assert_eq!(asked(&plugin), 2);
    let band = plugin.host.settings_band.borrow();
    let said = lines(band.as_ref().unwrap());
    assert_eq!(
        said,
        ["API: well", "Site: well", "Last check +125s", "[Check now]"]
    );
    drop(band);
    plugin.host.now.set(at + 9 * SECOND);
    block_on(plugin.ui_action("click", press())).unwrap();
    assert_eq!(asked(&plugin), 0, "the servers get a breath");
    plugin.host.now.set(at + 10 * SECOND);
    block_on(plugin.ui_action("click", press())).unwrap();
    assert_eq!(asked(&plugin), 2);
}

#[test]
fn telling_the_client_fills_the_box_and_reminds_when_it_is_back() {
    let plugin = plugin();
    next(&plugin);
    answer(&plugin, "api", 500);
    next(&plugin);
    next(&plugin);
    next(&plugin);
    click(&plugin, "ana", view::TELL);
    let message = |template| texts::filled(template, "API", "2 min");
    assert_eq!(*plugin.host.message_box.borrow(), message(texts::PROBLEM));
    // A second click does not write it twice.
    next(&plugin);
    click(&plugin, "ana", view::TELL);
    let longer = texts::filled(texts::PROBLEM, "API", "4 min");
    assert_eq!(*plugin.host.message_box.borrow(), longer);

    answer(&plugin, "api", 200);
    next(&plugin);
    assert_eq!(toasts(&plugin), []);
    next(&plugin);
    let said = "Working again: API. You told a client about the problem.".to_owned();
    assert_eq!(toasts(&plugin), [(said, Some(chat("ana")))]);
    assert_eq!(
        band(&plugin, "ana")[3..],
        [
            "API has been back since +515s. Tell this chat?",
            "[Tell it is back]",
            "[Dismiss]"
        ]
    );
    assert_eq!(band(&plugin, "bia").len(), 3, "nobody told that chat");
    next(&plugin);
    assert_eq!(toasts(&plugin), [], "it is said once");

    plugin.host.message_box.replace("Hello".into());
    click(&plugin, "ana", view::TELL_BACK);
    let back = texts::filled(texts::BACK, "API", "6 min");
    assert_eq!(*plugin.host.message_box.borrow(), format!("Hello\n{back}"));
    assert_eq!(band(&plugin, "ana").len(), 3);
    assert_eq!(told(&plugin), 0);
}

fn told(plugin: &StatusCheck<Fake>) -> usize {
    let records = plugin.host.records.borrow();
    records.keys().filter(|at| at.key == "told").count()
}

#[test]
fn the_users_own_words_are_used() {
    let plugin = plugin();
    let typed = json!("{service} is out ({duration})");
    let mut settings = plugin.host.settings.borrow_mut();
    settings.insert("problem-text".into(), typed);
    drop(settings);
    next(&plugin);
    answer(&plugin, "api", 500);
    answer(&plugin, "site", 500);
    next(&plugin);
    next(&plugin);
    click(&plugin, "bia", view::TELL);
    assert_eq!(
        *plugin.host.message_box.borrow(),
        "API and Site is out (1 min)"
    );
}

#[test]
fn a_reminder_can_be_dismissed_and_does_not_last() {
    let out = |plugin: &StatusCheck<Fake>| {
        next(plugin);
        answer(plugin, "api", 500);
        next(plugin);
        next(plugin);
        click(plugin, "ana", view::TELL);
        answer(plugin, "api", 200);
        next(plugin);
        next(plugin);
        assert_eq!(band(plugin, "ana").len(), 6);
    };
    let plugin = plugin();
    out(&plugin);
    click(&plugin, "ana", view::DISMISS);
    assert_eq!((band(&plugin, "ana").len(), told(&plugin)), (3, 0));

    let plugin = self::plugin();
    out(&plugin);
    for _ in 0..24 * 30 {
        next(&plugin);
    }
    assert_eq!((band(&plugin, "ana").len(), told(&plugin)), (3, 0));
}

/// The band was drawn, and the checks stopped since.
#[test]
fn nobody_is_told_of_a_problem_that_is_not_known_any_more() {
    let plugin = plugin();
    answer(&plugin, "api", 500);
    next(&plugin);
    next(&plugin);
    plugin.host.now.set(START + 60 * MINUTE);
    click(&plugin, "ana", view::TELL);
    assert_eq!(*plugin.host.message_box.borrow(), "");
    assert_eq!(told(&plugin), 0);
    let said = "No service of this chat is known to have a problem now".to_owned();
    assert_eq!(toasts(&plugin), [(said, None)]);
}

/// Each chat has its own services, and one without any has no band.
#[test]
fn ticks_decide_what_a_chat_shows() {
    let plugin = plugin();
    next(&plugin);
    let shown = |id| {
        let at = RecordRef::new(Owner::Chat(chat(id)), "shown");
        plugin.host.records.borrow().contains_key(&at)
    };
    assert!(shown("ana") && !shown("leo"));
    plugin.host.ticked.borrow_mut().remove("ana");
    changed(&plugin, "services-here", Some("ana"), Some("api"));
    assert_eq!(band(&plugin, "ana"), Vec::<String>::new());
    assert!(!shown("ana"));
    assert_eq!(band(&plugin, "bia")[0], "API, Site: well");

    // Parlo asks for one there is nothing for: it has to hear that.
    need(&plugin, "leo");
    let last = plugin.host.kept.borrow().last().cloned();
    assert_eq!(last, Some(("leo".into(), Keep::Stored, false)));
    assert!(!shown("leo"));
}

#[test]
fn turned_off_it_asks_nothing_and_shows_nothing() {
    let plugin = plugin();
    next(&plugin);
    asked(&plugin);
    plugin.host.settings.borrow_mut().remove("checking");
    changed(&plugin, "checking", None, None);
    assert_eq!(plugin.host.wake.get(), None);
    assert!(plugin.host.bands.borrow().is_empty());
    // One that was on its way.
    block_on(plugin.schedule_due(due(START))).unwrap();
    assert_eq!((asked(&plugin), plugin.host.wake.get()), (0, None));
    let band = plugin.host.settings_band.borrow();
    assert_eq!(lines(band.as_ref().unwrap()), ["Checks are off"]);
}

/// The host does not say that an address changed, only that the service did.
#[test]
fn a_changed_service_starts_again_and_a_renamed_one_goes_on() {
    let plugin = plugin();
    next(&plugin);
    let rename = |name: &str| {
        let services = json!([service("api", name), service("site", "Site")]);
        let mut settings = plugin.host.settings.borrow_mut();
        settings.insert("services".into(), services);
    };
    rename("Orders");
    changed(&plugin, "services", None, Some("api"));
    assert_eq!(band(&plugin, "ana")[0], "Orders: well");
    assert_eq!(next(&plugin), 5 * SECOND);
    changed(&plugin, "services", None, Some("api"));
    assert_eq!(
        band(&plugin, "ana")[..2],
        ["Orders: no data", "Not checked yet"]
    );
    assert_eq!(band(&plugin, "bia")[1], "Site: well");

    // One that left the list leaves nothing behind.
    let services = json!([service("site", "Site")]);
    let mut settings = plugin.host.settings.borrow_mut();
    settings.insert("services".into(), services);
    drop(settings);
    next(&plugin);
    let records = plugin.host.records.borrow();
    let kept: Vec<_> = records.keys().map(|at| at.key.as_str()).collect();
    assert!(!kept.contains(&"service/api"), "{kept:?}");
}

/// Checks stopped, and the band is drawn from what was kept.
#[test]
fn an_old_check_is_no_data() {
    let plugin = plugin();
    next(&plugin);
    plugin.host.now.set(START + 60 * MINUTE);
    need(&plugin, "ana");
    let old = "API: no data, the last check is too long ago";
    assert_eq!(band(&plugin, "ana")[..2], [old, "Last check +5s"]);
}

#[test]
fn the_details_say_what_happened() {
    let plugin = plugin();
    next(&plugin);
    answer(&plugin, "api", 500);
    for _ in 0..3 {
        next(&plugin);
    }
    answer(&plugin, "api", 200);
    for _ in 0..2 {
        next(&plugin);
    }
    answer(&plugin, "api", 404);
    next(&plugin);
    click(&plugin, "ana", view::DETAILS);
    assert_eq!(
        dialog(&plugin),
        [
            "API: well",
            "Since +395s, for 2 min",
            "The last check found something else, it answered HTTP 404. The plugin checks again before it says so.",
            "Last check +545s, answered in 20 ms",
            "Last 24 hours: well 4 min, down 4 min",
            "Down from +125s to +395s, 4 min: it answered HTTP 500",
            "[Check now]"
        ]
    );
}

#[test]
fn what_is_missing_in_settings_is_said_and_not_asked() {
    let plugin = plugin();
    let mut nameless = service("api", " ");
    nameless["url"] = json!({ "secret": "not-set" });
    let mut settings = plugin.host.settings.borrow_mut();
    settings.insert("services".into(), json!([nameless]));
    drop(settings);
    next(&plugin);
    assert_eq!(asked(&plugin), 0);
    let band = band(&plugin, "ana");
    assert_eq!(band[0], "?: no data, it has no address in Settings");
}

#[test]
fn no_translation_is_left_over_or_loses_a_part() {
    let catalog = catalog();
    let sources = [
        include_str!("../src/view.rs"),
        include_str!("../src/plugin.rs"),
        include_str!("../src/texts.rs"),
        include_str!("../../parlo-plugin.toml"),
    ];
    let sources = sources.concat();
    for text in catalog.keys() {
        assert!(
            sources.contains(&format!("\"{text}\"")),
            "{text:?} is in no source"
        );
    }
    let parts = |text: &str| {
        let mut parts: Vec<_> = text
            .split('{')
            .skip(1)
            .filter_map(|rest| rest.split_once('}'))
            .map(|(part, _)| part.to_owned())
            .collect();
        parts.sort();
        parts
    };
    for (text, translation) in catalog {
        assert_eq!(parts(text), parts(translation), "{text:?}");
    }
}

/// Nothing happens for this long, and then what was planned comes late.
fn sleep(plugin: &StatusCheck<Fake>, ms: i64) {
    let at = plugin.host.wake.take().expect("a round is planned");
    plugin.host.now.set(plugin.host.now.get() + ms);
    block_on(plugin.schedule_due(due(at))).unwrap();
}

/// The API fails until Ana is told of it.
fn told_of_an_outage() -> StatusCheck<Fake> {
    let plugin = plugin();
    next(&plugin);
    answer(&plugin, "api", 500);
    next(&plugin);
    next(&plugin);
    click(&plugin, "ana", view::TELL);
    plugin
}

fn message(plugin: &StatusCheck<Fake>) -> String {
    plugin.host.message_box.take()
}

/// A night without checks is not a second recovery, nor part of the problem.
#[test]
fn what_is_back_stays_back_through_the_nights() {
    let plugin = told_of_an_outage();
    answer(&plugin, "api", 200);
    next(&plugin);
    next(&plugin);
    assert_eq!(toasts(&plugin).len(), 1);
    let line = band(&plugin, "ana")[3].clone();
    for _ in 0..2 {
        sleep(&plugin, 10 * 60 * MINUTE);
        assert_eq!(toasts(&plugin), []);
        assert_eq!(band(&plugin, "ana")[3], line);
    }
    message(&plugin);
    click(&plugin, "ana", view::TELL_BACK);
    let text = message(&plugin);
    assert!(text.contains("It lasted 2 min."), "{text}");

    let plugin = told_of_an_outage();
    answer(&plugin, "api", 200);
    next(&plugin);
    next(&plugin);
    sleep(&plugin, 15 * 60 * MINUTE);
    sleep(&plugin, 15 * 60 * MINUTE);
    assert_eq!((band(&plugin, "ana").len(), told(&plugin)), (3, 0));
}

/// What nobody saw is not told as if it had been seen.
#[test]
fn a_length_that_is_not_known_is_told_as_a_limit() {
    let plugin = plugin();
    next(&plugin);
    answer(&plugin, "api", 500);
    sleep(&plugin, 10 * 60 * MINUTE);
    next(&plugin);
    next(&plugin);
    click(&plugin, "ana", view::TELL);
    let text = message(&plugin);
    assert!(text.contains("at least 2 min"), "{text}");
    answer(&plugin, "api", 200);
    next(&plugin);
    next(&plugin);
    click(&plugin, "ana", view::TELL_BACK);
    let text = message(&plugin);
    assert!(text.contains("at least 2 min"), "{text}");

    let plugin = told_of_an_outage();
    message(&plugin);
    answer(&plugin, "api", 200);
    sleep(&plugin, 10 * 60 * MINUTE);
    next(&plugin);
    click(&plugin, "ana", view::TELL_BACK);
    let text = message(&plugin);
    assert!(text.contains("at most 10 h 3 min"), "{text}");
}

/// The one that answers may be in the same house.
#[test]
fn another_service_that_answers_does_not_prove_a_network() {
    let plugin = plugin();
    next(&plugin);
    silent(&plugin, "api");
    next(&plugin);
    next(&plugin);
    next(&plugin);
    let doubted = "API: no data, the address cannot be reached";
    assert_eq!(band(&plugin, "bia")[..2], [doubted, "Site: well"]);
    // Parlo notices.
    plugin.host.offline.set(true);
    for _ in 0..5 {
        next(&plugin);
        assert!(!band(&plugin, "bia")[0].contains("down"));
    }
}

#[test]
fn a_service_that_wants_fewer_checks_does_not_hurry_the_others() {
    let plugin = plugin();
    let mut settings = plugin.host.settings.borrow_mut();
    settings.insert("interval".into(), json!(60));
    drop(settings);
    next(&plugin);
    answer(&plugin, "api", 500);
    next(&plugin);
    answer(&plugin, "api", 429);
    assert_eq!(next(&plugin), 30 * SECOND);
    assert_eq!(next(&plugin), 60 * MINUTE);
}

#[test]
fn a_keyring_that_fails_once_erases_nothing() {
    let plugin = told_of_an_outage();
    let keyring = |state: &str| {
        let mut settings = plugin.host.settings.borrow_mut();
        settings.get_mut("services").unwrap()[0]["url"]["secret"] = json!(state);
    };
    keyring("unreadable");
    next(&plugin);
    assert_eq!(band(&plugin, "ana")[0], "API: down since +125s");
    keyring("set");
    next(&plugin);
    assert_eq!(band(&plugin, "ana")[0], "API: down since +125s");
}

#[test]
fn a_problem_keeps_its_beginning_through_a_gap() {
    let plugin = told_of_an_outage();
    for _ in 0..25 {
        next(&plugin);
    }
    sleep(&plugin, 10 * MINUTE);
    next(&plugin);
    message(&plugin);
    click(&plugin, "ana", view::TELL);
    let text = message(&plugin);
    assert!(text.contains("started 1 h 1 min ago"), "{text}");
    answer(&plugin, "api", 200);
    next(&plugin);
    next(&plugin);
    click(&plugin, "ana", view::TELL_BACK);
    let text = message(&plugin);
    assert!(text.contains("lasted 1 h 3 min"), "{text}");
}

#[test]
fn an_old_state_is_not_shown_while_it_asks() {
    let plugin = plugin();
    next(&plugin);
    sleep(&plugin, 10 * 60 * MINUTE);
    let asking = plugin.host.band_while_asking.borrow();
    let shown = lines(asking.as_ref().unwrap());
    assert_eq!(shown[0], "API: no data, the last check is too long ago");
}

/// Parlo waits for the moment that was set, however far it is now.
#[test]
fn a_clock_that_is_set_back_does_not_stop_the_checks() {
    let plugin = plugin();
    next(&plugin);
    plugin.host.now.set(START - 60 * MINUTE);
    need(&plugin, "ana");
    assert_eq!(band(&plugin, "ana")[0], "API: no data");
    assert_eq!(next(&plugin), 5 * SECOND);
    assert_eq!(band(&plugin, "ana")[0], "API: well");
}

/// The name goes to the client, so there has to be one.
#[test]
fn nobody_is_told_of_a_service_without_a_name() {
    let plugin = plugin();
    let services = json!([service("api", " "), service("site", "Site")]);
    let mut settings = plugin.host.settings.borrow_mut();
    settings.insert("services".into(), services);
    drop(settings);
    answer(&plugin, "api", 500);
    next(&plugin);
    next(&plugin);
    click(&plugin, "ana", view::TELL);
    assert_eq!((message(&plugin), told(&plugin)), (String::new(), 0));
    let said = "Give this service a name in Settings first: your client sees it".to_owned();
    assert_eq!(toasts(&plugin), [(said, None)]);
}

#[test]
fn a_chat_without_services_forgets_what_it_was_told() {
    let plugin = told_of_an_outage();
    assert_eq!(told(&plugin), 1);
    plugin.host.ticked.borrow_mut().remove("ana");
    changed(&plugin, "services-here", Some("ana"), Some("api"));
    assert_eq!(told(&plugin), 0);
}

#[test]
fn a_first_good_answer_is_not_called_something_else() {
    let plugin = told_of_an_outage();
    answer(&plugin, "api", 200);
    next(&plugin);
    click(&plugin, "ana", view::DETAILS);
    let said = "The last check found it well. The plugin checks again before it says so.";
    assert!(dialog(&plugin).contains(&said.to_owned()));
}

/// The history has only a day, and what the client was told stays true.
#[test]
fn a_beginning_that_was_told_is_kept_for_longer_than_a_day() {
    let plugin = told_of_an_outage();
    sleep(&plugin, 30 * 60 * MINUTE);
    next(&plugin);
    message(&plugin);
    click(&plugin, "ana", view::TELL);
    let text = message(&plugin);
    assert!(text.contains("started 1 d 6 h ago"), "{text}");
}

#[test]
fn a_problem_that_comes_again_is_over_only_after_it() {
    let plugin = told_of_an_outage();
    answer(&plugin, "api", 200);
    next(&plugin);
    next(&plugin);
    assert_eq!(toasts(&plugin).len(), 1);
    answer(&plugin, "api", 500);
    for _ in 0..10 {
        next(&plugin);
    }
    assert_eq!(band(&plugin, "ana").len(), 4, "it is not back now");
    answer(&plugin, "api", 200);
    next(&plugin);
    next(&plugin);
    assert_eq!(toasts(&plugin).len(), 1);
    message(&plugin);
    click(&plugin, "ana", view::TELL_BACK);
    let text = message(&plugin);
    assert!(text.contains("It lasted 18 min."), "{text}");
}

fn set_interval(plugin: &StatusCheck<Fake>, minutes: i64) {
    let mut settings = plugin.host.settings.borrow_mut();
    settings.insert("interval".into(), json!(minutes));
}

/// Nobody saw it begin nor end: no number is true.
#[test]
fn a_length_that_nobody_knows_is_not_told() {
    let out = || {
        let plugin = plugin();
        answer(&plugin, "api", 500);
        next(&plugin);
        next(&plugin);
        click(&plugin, "ana", view::TELL);
        message(&plugin);
        answer(&plugin, "api", 200);
        sleep(&plugin, 62 * 60 * MINUTE);
        next(&plugin);
        plugin
    };
    let plugin = out();
    click(&plugin, "ana", view::TELL_BACK);
    assert_eq!(
        message(&plugin),
        "The problem with API is over. Thank you for your patience!"
    );
    let plugin = out();
    let mut settings = plugin.host.settings.borrow_mut();
    settings.insert("back-text".into(), json!("Out for {duration}"));
    drop(settings);
    click(&plugin, "ana", view::TELL_BACK);
    assert_eq!(message(&plugin), "Out for an unknown time");
}

/// With an hour between the checks, a change was not seen because both were
/// made.
#[test]
fn a_long_interval_does_not_make_a_length_exact() {
    let plugin = plugin();
    set_interval(&plugin, 60);
    next(&plugin);
    answer(&plugin, "api", 500);
    sleep(&plugin, 170 * MINUTE);
    next(&plugin);
    plugin.host.now.set(plugin.host.now.get() + MINUTE);
    click(&plugin, "ana", view::TELL);
    let text = message(&plugin);
    assert!(text.contains("started at least 1 min ago"), "{text}");
    answer(&plugin, "api", 200);
    sleep(&plugin, 170 * MINUTE);
    next(&plugin);
    click(&plugin, "ana", view::TELL_BACK);
    let text = message(&plugin);
    assert!(!text.contains("lasted"), "{text}");
}

/// Parlo may need two minutes after waking to see that it has no connection.
#[test]
fn time_asleep_is_not_time_without_an_answer() {
    let plugin = plugin();
    next(&plugin);
    silent(&plugin, "api");
    next(&plugin);
    sleep(&plugin, 6 * MINUTE);
    next(&plugin);
    next(&plugin);
    assert!(!band(&plugin, "ana")[0].contains("down"));
    next(&plugin);
    next(&plugin);
    assert!(band(&plugin, "ana")[0].contains("down"));
}

#[test]
fn a_clock_set_back_is_mended_by_a_click_and_ends_what_was_known() {
    let plugin = told_of_an_outage();
    for _ in 0..15 {
        next(&plugin);
    }
    message(&plugin);
    plugin.host.now.set(plugin.host.now.get() - 60 * MINUTE);
    answer(&plugin, "api", 200);
    click(&plugin, "ana", view::DETAILS);
    assert_eq!(next(&plugin), 5 * SECOND);
    click(&plugin, "ana", view::TELL_BACK);
    assert_eq!(
        message(&plugin),
        "The problem with API is over. Thank you for your patience!"
    );
}

/// By the next round, the clock may have reached the old moments again.
#[test]
fn a_clock_set_back_is_noticed_before_the_next_sleep() {
    let plugin = told_of_an_outage();
    message(&plugin);
    plugin.host.now.set(plugin.host.now.get() - 180 * MINUTE);
    click(&plugin, "ana", view::DETAILS);
    sleep(&plugin, 10 * 60 * MINUTE);
    next(&plugin);
    next(&plugin);
    click(&plugin, "ana", view::TELL);
    let text = message(&plugin);
    assert!(text.contains("at least 2 min"), "{text}");
}

#[test]
fn a_problem_has_one_beginning_wherever_it_is_shown() {
    let plugin = told_of_an_outage();
    for _ in 0..3 {
        sleep(&plugin, 20 * 60 * MINUTE);
        next(&plugin);
    }
    assert_eq!(band(&plugin, "ana")[0], "API: down since +125s");
    click(&plugin, "ana", view::DETAILS);
    let since = "Since +125s, for 2 d 12 h".to_owned();
    assert!(dialog(&plugin).contains(&since), "{:?}", dialog(&plugin));
    message(&plugin);
    click(&plugin, "ana", view::TELL);
    let text = message(&plugin);
    assert!(text.contains("started 2 d 12 h ago"), "{text}");
}

/// Of several services the longest counts, and what is not known of one is not
/// known of all.
#[test]
fn the_length_of_several_problems_is_true_for_each() {
    let plugin = plugin();
    answer(&plugin, "site", 500);
    next(&plugin);
    next(&plugin);
    answer(&plugin, "api", 500);
    next(&plugin);
    next(&plugin);
    for _ in 0..3 {
        next(&plugin);
    }
    click(&plugin, "bia", view::TELL);
    let text = message(&plugin);
    assert!(
        text.contains("API and Site. It started at least 9 min ago"),
        "{text}"
    );
}

/// Random outages, one in each run, of a service whose true state is known.
/// The seed is fixed.
#[test]
fn no_length_a_client_reads_is_false() {
    let mut seed = 0x5_7a7_u64;
    let mut random = |from: i64, to: i64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        from + ((seed >> 33) as i64) % (to - from + 1)
    };
    let (mut exact, mut limits, mut none) = (0, 0, 0);
    for run in 0..300 {
        let plugin = plugin();
        set_interval(&plugin, [1, 2, 2, 5, 20, 60][random(0, 5) as usize]);
        // In every other run the computer never sleeps.
        let sleeps = run % 2 == 0;
        let most = if sleeps { 2 } else { 0 };
        let begins = START + random(-60, [90, 200, 300][most]) * MINUTE + random(0, 59) * SECOND;
        let lasts = [random(1, 90), random(30, 600), random(600, 4_000)];
        let ends = begins + lasts[random(0, most as i64) as usize] * MINUTE;
        let is_silent = random(0, 3) == 0;
        let turns_back = random(0, 3) == 0;
        // How far the clock of the computer is behind the true time.
        let mut behind = 0;
        let mut after = 0;
        while after < 12 {
            let waits = plugin.host.wake.get().unwrap() - plugin.host.now.get();
            let more = match random(0, 9) {
                _ if !sleeps => 0,
                0 => random(1, 10) * MINUTE,
                1 => random(10, 1_000) * MINUTE,
                2 if random(0, 3) == 0 => random(1_000, 3_720) * MINUTE,
                _ => 0,
            };
            let real = plugin.host.now.get() + behind + waits + more;
            if (begins..ends).contains(&real) {
                match is_silent {
                    true => silent(&plugin, "api"),
                    false => answer(&plugin, "api", 500),
                }
            } else {
                answer(&plugin, "api", 200);
            }
            sleep(&plugin, waits + more);
            if real >= ends {
                after += 1;
            }
            let shown = band(&plugin, "ana");
            let has = |label: &str| shown.iter().any(|line| line == label);
            let (action, truth) = if has("[Tell it is back]") && random(0, 2) == 0 {
                (view::TELL_BACK, ends - begins)
            } else if has("[Tell the client]") && random(0, 2) == 0 {
                (view::TELL, real - begins)
            } else {
                if turns_back && behind == 0 && random(0, 14) == 0 {
                    behind = [20, 60, 180][random(0, 2) as usize] * MINUTE;
                    plugin.host.now.set(plugin.host.now.get() - behind);
                    click(&plugin, "ana", view::DETAILS);
                }
                continue;
            };
            click(&plugin, "ana", action);
            let text = message(&plugin);
            let length = text
                .split_once("It started ")
                .or_else(|| text.split_once("It lasted "));
            let Some((_, length)) = length else {
                none += 1;
                continue;
            };
            let length = length.split([',', '.']).next().unwrap();
            let length = length.split(" ago").next().unwrap();
            let words: Vec<_> = length.split(' ').collect();
            let (limit, words) = match words[0] {
                "at" => (words[1], &words[2..]),
                _ => ("", &words[..]),
            };
            let said: i64 = words
                .chunks(2)
                .map(|part| {
                    let unit = match part[1] {
                        "d" => 24 * 60,
                        "h" => 60,
                        "min" => 1,
                        other => panic!("{other} in {text}"),
                    };
                    part[0].parse::<i64>().unwrap() * unit * MINUTE
                })
                .sum();
            let rounding = if length.contains('d') {
                60 * MINUTE
            } else {
                MINUTE
            };
            let is_true = match limit {
                "least" => said <= truth,
                "most" => truth <= said,
                _ => (said - truth).abs() <= 8 * MINUTE + rounding,
            };
            assert!(is_true, "run {run}: {truth} ms, and it says {text}");
            match limit {
                "" => exact += 1,
                _ => limits += 1,
            }
        }
    }
    // It would prove nothing if there were none of a kind.
    assert!(
        exact > 50 && limits > 50 && none > 50,
        "{exact} {limits} {none}"
    );
}

/// The history of a day forgot the problem, and the plugin did not.
#[test]
fn it_takes_two_good_answers_also_after_more_than_a_day() {
    let plugin = told_of_an_outage();
    sleep(&plugin, 30 * 60 * MINUTE);
    answer(&plugin, "api", 200);
    sleep(&plugin, 30 * 60 * MINUTE);
    assert!(!band(&plugin, "ana")[0].contains("well"));
    next(&plugin);
    assert_eq!(band(&plugin, "ana")[0], "API: well");
}
