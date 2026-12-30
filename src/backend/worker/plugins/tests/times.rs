//! What comes with time and with the accounts: `app.started`, the schedules
//! that the gate and the files' thread hand over, the clock a plugin reads, and
//! the calls of the API beside them.

use std::sync::Mutex;

use serde_json::{Value, json};
use tokio::sync::watch;

use super::*;
use crate::plugins::engine::{
    Answer, BoxFuture, Delivery as Given, End, Instance, Kind, Place as Cancelled,
};
use crate::plugins::host::api::Api;
use crate::plugins::runtime::Function;
use crate::plugins::source::tests::packed;

const TIMES: &str = "example.times";
const MANIFEST: &str = "env = [\"PATH\"]\n\n[[events]]\nevent = \"app.started@1\"\n";
/// The start of a component. Nothing runs it.
const EMPTY: &[u8] = b"\0asm\r\0\x01\0";
const HOUR: i64 = 60 * 60 * 1000;

/// Runs in place of Wasmtime: it keeps what a plugin is given, and answers.
#[derive(Default)]
struct Seen {
    given: Mutex<Vec<(Kind, String, Value)>>,
    /// What the host gave to compile with, the last time.
    host: Mutex<Option<(Mark, Arc<dyn HostApi>)>>,
}

impl Seen {
    fn payloads(&self, of: Kind) -> Vec<Value> {
        let given = self.given.lock().unwrap();
        let given = given.iter().filter(|(kind, ..)| *kind == of);
        given.map(|(.., payload)| payload.clone()).collect()
    }
}

struct Watched(Arc<Seen>);

impl Compiler for Watched {
    fn compile(
        &self,
        _: &str,
        _: &[u8],
        mark: Mark,
        api: Arc<dyn HostApi>,
    ) -> Result<Arc<dyn Component>, Why> {
        *self.0.host.lock().unwrap() = Some((mark, api));
        Ok(Arc::new(Code(Arc::clone(&self.0))))
    }

    fn forget(&self, _: &str) {}
}

struct Code(Arc<Seen>);

impl Component for Code {
    fn start(&self) -> BoxFuture<Result<Arc<dyn Instance>, Why>> {
        let running: Arc<dyn Instance> = Arc::new(Running {
            seen: Arc::clone(&self.0),
            stopped: watch::Sender::new(false),
        });
        Box::pin(async move { Ok(running) })
    }
}

struct Running {
    seen: Arc<Seen>,
    stopped: watch::Sender<bool>,
}

impl Instance for Running {
    fn dispatch(&self, delivery: Given) -> BoxFuture<Answer> {
        let call = delivery.call;
        let given = (delivery.kind, call.id, call.payload);
        self.seen.given.lock().unwrap().push(given);
        Box::pin(async { Some(Ok("null".to_owned())) })
    }

    fn cancel(&self, _: &Cancelled) {}

    fn cancel_delivery(&self, _: &str) {}

    fn stop(&self) {
        self.stopped.send_replace(true);
    }

    fn ended(&self) -> BoxFuture<End> {
        let mut stopped = self.stopped.subscribe();
        Box::pin(async move {
            let _ = stopped.wait_for(|stopped| *stopped).await;
            End {
                why: Why::Stopped,
                culprit: None,
            }
        })
    }

    fn idle(&self, _: Duration) -> BoxFuture<()> {
        Box::pin(std::future::pending())
    }
}

impl Stage {
    /// Parlo with the plugin on, which hears everything through `Seen`.
    async fn watched() -> (Self, Arc<Seen>) {
        let mut stage = Self::new();
        let seen = Arc::default();
        stage.launch(&seen).await;
        // The account hears first that none is on.
        stage.a_while().await;
        let package = packed(TIMES, "1.0.0", MANIFEST, EMPTY);
        stage.install_from(&package, TIMES).await;
        (stage, seen)
    }

    /// Ends Parlo and starts it again, as [`Stage::restart`] does, with `seen`
    /// in place of Wasmtime. It forgets what came before.
    async fn launch(&mut self, seen: &Arc<Seen>) {
        let closing = Arc::clone(&self.shared);
        let closing = std::thread::spawn(move || closing.close());
        while !closing.is_finished() {
            self.work().await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        closing.join().unwrap();
        seen.given.lock().unwrap().clear();

        let folder = self.folder.path();
        let (mut app, _) = App::headless(
            crate::paths::AppDirs::under(&folder.join("app")),
            crate::settings::Settings::default(),
        );
        let (backend, commands, to_app) = Backend::recording_with_events();
        app.accounts[0].backend = backend;
        let shared = Shared::with_limits(
            folder.join("plugins"),
            folder.join("logs"),
            Box::new(Fixture(folder.to_owned())),
            Arc::new(Watched(Arc::clone(seen))),
            Waker::default(),
            self.limits.clone(),
        );
        app.plugins.adopt(Arc::clone(&shared));
        (self.app, self.shared) = (app, shared);
        (self.commands, self.to_app) = (commands, to_app);
        self.ctx = egui::Context::default();
        self.app.attach(&self.ctx);
        self.worker.plugins = Default::default();
        self.worker.open_change_log();
        self.worker.emit_chats();
    }

    fn account(&self) -> String {
        self.app.accounts[0].id.0.clone()
    }

    /// Long enough for what is due now to arrive.
    async fn a_while(&mut self) {
        for _ in 0..20 {
            self.turn(Vec::new()).await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn asks_for(&mut self, function: Function, request: Value) -> Result<Value, Error> {
        let live = self.shared.live(TIMES).unwrap();
        let api = Api::new(Arc::downgrade(&self.shared), live);
        self.ask_until_open(&api, function, request).await
    }

    /// Waits until plugins are told that the account is open.
    async fn opens(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let accounts = self.asks_for(Function::ChatsAccounts, json!({})).await;
            if accounts.unwrap()["accounts"][0]["open"] == true {
                return;
            }
            assert!(Instant::now() < deadline, "the account never opened");
            self.a_while().await;
        }
    }

    /// How many schedules the account and the app have.
    fn schedules(&self) -> (i64, i64) {
        let count = |connection: &Connection| {
            let query = "SELECT count(*) FROM plugin_schedules";
            connection.query_row(query, [], |row| row.get(0)).unwrap()
        };
        let app = Connection::open(self.folder.path().join("plugins.db")).unwrap();
        (count(self.worker.archive.plugin_data()), count(&app))
    }
}

#[tokio::test]
async fn a_plugin_that_is_on_hears_once_per_start_that_an_account_opened() {
    let (mut stage, seen) = Stage::watched().await;
    let account = stage.account();
    let started = [json!({"event": "app.started@1", "account": account})];
    for _ in 0..2 {
        stage.launch(&seen).await;
        stage
            .until("app.started", |_| !seen.payloads(Kind::Event).is_empty())
            .await;
        // The account closes and opens again, which is no start.
        let again = Op::Attach {
            shared: Arc::clone(&stage.shared),
            account: account.clone(),
        };
        for op in [Op::Detach, again] {
            let op = Command::Plugin(Box::new(op));
            stage.worker.handle_command(op).await;
        }
        stage.worker.emit_chats();
        stage.a_while().await;
        assert_eq!(seen.payloads(Kind::Event), started);
    }
}

/// The first one of a run has the account open for it, long after the start.
#[tokio::test]
async fn a_plugin_turned_on_later_hears_of_no_start() {
    let (mut stage, seen) = Stage::watched().await;
    stage
        .until("ready", |_| !seen.payloads(Kind::Ready).is_empty())
        .await;
    stage.opens().await;
    stage.a_while().await;
    assert_eq!(seen.payloads(Kind::Ready), [json!({"reason": "enabled"})]);
    assert!(seen.payloads(Kind::Event).is_empty());
}

#[tokio::test]
async fn schedules_of_an_account_and_of_the_app_are_given_once_when_they_are_due() {
    let (mut stage, seen) = Stage::watched().await;
    let account = stage.account();
    let at = stage.shared.now_ms() + HOUR;
    for request in [
        json!({"key": "account", "account": account, "at": at}),
        json!({"key": "app", "at": at}),
        json!({"key": "gone", "account": account, "at": at}),
        json!({"key": "gone", "at": at}),
        json!({"key": "gone", "account": account, "at": null}),
        json!({"key": "gone", "at": null}),
    ] {
        stage
            .asks_for(Function::ScheduleSet, request)
            .await
            .unwrap();
    }
    assert_eq!(stage.schedules(), (1, 1));
    stage.a_while().await;
    assert!(seen.payloads(Kind::Due).is_empty(), "too early");

    stage.shared.pass(2 * HOUR);
    stage
        .until("both schedules", |stage| stage.schedules() == (0, 0))
        .await;
    let mut due = seen.payloads(Kind::Due);
    due.sort_by_key(|due| due["key"].to_string());
    let of = |due: &Value| {
        (
            due["key"].clone(),
            due["account"].clone(),
            due["at"].clone(),
        )
    };
    let due_of = |key: &str, account: Value| (json!(key), account, json!(at));
    assert_eq!(
        due.iter().map(of).collect::<Vec<_>>(),
        [
            due_of("account", json!(account)),
            due_of("app", Value::Null)
        ],
    );
    for due in &due {
        let late = due["late-ms"].as_i64().unwrap();
        assert!((HOUR..2 * HOUR).contains(&late), "{due}");
    }

    stage.shared.pass(HOUR);
    stage.a_while().await;
    assert_eq!(seen.payloads(Kind::Due).len(), 2, "each is given once");
}

#[tokio::test]
async fn a_plugin_asks_for_the_accounts_it_is_on_for_and_for_the_computer() {
    let (mut stage, _) = Stage::watched().await;
    let account = stage.account();
    stage.opens().await;
    let accounts = stage
        .asks_for(Function::ChatsAccounts, json!({}))
        .await
        .unwrap();
    let accounts = accounts["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["account"], json!(account));
    assert_eq!(accounts[0]["default"], true);
    assert_eq!(accounts[0]["open"], true);

    let info = stage.asks_for(Function::HostInfo, json!({})).await.unwrap();
    assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(info["os"], std::env::consts::OS);
    assert!(!info["time-zone"].as_str().unwrap().is_empty());
    // The one variable its manifest names, and no other.
    assert_eq!(info["env"], json!({"PATH": std::env::var("PATH").unwrap()}));

    // The user takes the account from it.
    let elsewhere = Scope::Accounts(["other".to_owned()].into());
    let scope = elsewhere.clone();
    stage.shared.files().run(move |files| {
        files.set_access(
            TIMES,
            Accepted {
                scope,
                locked_chats: false,
                drop_waiting: false,
            },
        );
    });
    stage
        .until("the access", |stage| {
            stage.shared.live(TIMES).unwrap().grant().scope == elsewhere
        })
        .await;
    let accounts = stage
        .asks_for(Function::ChatsAccounts, json!({}))
        .await
        .unwrap();
    assert_eq!(accounts, json!({"accounts": []}));
    let request = json!({"key": "a", "account": account, "at": 1});
    let refused = stage.asks_for(Function::ScheduleSet, request).await;
    assert_eq!(refused.unwrap_err().code, code::OUT_OF_SCOPE);
}

/// A plugin that answers whatever it is given with the seconds its clock says.
const CLOCK: &str = r#"
(component
  (import "wasi:clocks/wall-clock@0.2.0" (instance $clock
    (type $fields (record (field "seconds" u64) (field "nanoseconds" u32)))
    (export "datetime" (type $datetime (eq $fields)))
    (export "now" (func (result $datetime)))))

  (core module $Memory
    (memory (export "memory") 2)
    (global $free (mut i32) (i32.const 4096))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $at i32)
      (local.set $at (global.get $free))
      (global.set $free (i32.and
        (i32.add (i32.add (local.get $at) (local.get 3)) (i32.const 7))
        (i32.const -8)))
      (local.get $at)))
  (core instance $memory (instantiate $Memory))
  (core func $now (canon lower (func $clock "now") (memory (core memory $memory "memory"))))
  (core func $task.return (canon task.return
    (result (result string (error string))) (memory (core memory $memory "memory"))))

  (core module $Main
    (import "host" "memory" (memory 1))
    (import "host" "now" (func $now (param i32)))
    (import "host" "task.return" (func $task.return (param i32 i32 i32)))
    (func (export "dispatch") (param i32 i32 i32 i32) (result i32)
      (local $seconds i64) (local $at i32)
      (call $now (i32.const 512))
      (local.set $seconds (i64.load (i32.const 512)))
      (local.set $at (i32.const 640))
      ;; Its digits, from the last to the first.
      (loop $next
        (local.set $at (i32.sub (local.get $at) (i32.const 1)))
        (i32.store8 (local.get $at) (i32.add (i32.const 48)
          (i32.wrap_i64 (i64.rem_u (local.get $seconds) (i64.const 10)))))
        (local.set $seconds (i64.div_u (local.get $seconds) (i64.const 10)))
        (br_if $next (i32.eqz (i64.eqz (local.get $seconds)))))
      (call $task.return
        (i32.const 0) (local.get $at) (i32.sub (i32.const 640) (local.get $at)))
      (i32.const 0))
    (func (export "callback") (param i32 i32 i32) (result i32) (i32.const 0)))
  (core instance $main (instantiate $Main (with "host" (instance
    (export "memory" (memory $memory "memory"))
    (export "now" (func $now))
    (export "task.return" (func $task.return))))))

  (func (export "dispatch") async
    (param "kind" string) (param "call" string) (result (result string (error string)))
    (canon lift (core func $main "dispatch") async
      (memory (core memory $memory "memory")) (realloc (core func $memory "realloc"))
      (callback (core func $main "callback")))))
"#;

#[tokio::test(flavor = "multi_thread")]
async fn the_clock_of_an_instance_that_runs_moves_with_parlos() {
    let (mut stage, seen) = Stage::watched().await;
    stage
        .until("its code", |_| seen.host.lock().unwrap().is_some())
        .await;
    // The very API the host made for the plugin.
    let (mark, api) = seen.host.lock().unwrap().take().unwrap();
    let wasm = Wasm::new(stage.folder.path().join("clock"));
    let code = wat::parse_str(CLOCK).unwrap();
    let clock = wasm.compile(TIMES, &code, mark, api).unwrap();
    let running = clock.start().await.unwrap();
    let reads = async |id: &str| -> i64 {
        let answer = running.dispatch(Given {
            kind: Kind::Hook,
            chat: None,
            call: crate::plugins::types::Call {
                id: id.to_owned(),
                account: None,
                attempt: 0,
                payload: Value::Null,
            },
            began: None,
        });
        let answer = tokio::time::timeout(Duration::from_secs(20), answer).await;
        answer.unwrap().unwrap().unwrap().parse().unwrap()
    };

    let now = jiff::Timestamp::now().as_second();
    let first = reads("first").await;
    assert!((now..now + 60).contains(&first), "{first} is not {now}");
    stage.shared.pass(1000 * HOUR);
    let moved = reads("second").await - first;
    let passed = 1000 * HOUR / 1000;
    assert!((passed..passed + 60).contains(&moved), "{moved}");
    running.stop();
}
