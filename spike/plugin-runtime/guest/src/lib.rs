//! The measured guest. Each `kind` is one behaviour the host has to cope with.

use std::cell::RefCell;
use std::hint::black_box;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::{mpsc, oneshot};
use futures::future::{join, join_all};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use wit_bindgen::{StreamResult, spawn_local};

wit_bindgen::generate!({
    path: ["../wit/plugin", "../wit/draft-media", "../wit/draft-serve", "../wit/draft-calls"],
    inline: "
        package spike:guest;
        world guest {
            include parlo:plugin/plugin@0.1.0;
            import parlo:draft-media/media@0.0.1;
            import parlo:draft-serve/serve@0.0.1;
            import parlo:draft-calls/calls@0.0.1;
        }
    ",
    world: "spike:guest/guest",
    generate_all,
});

use parlo::draft_calls::calls;
use parlo::draft_media::media::Blob;
use parlo::draft_serve::serve;
use parlo::plugin::host;

struct Plugin;
export!(Plugin);

#[derive(Deserialize)]
struct Call {
    id: String,
    #[serde(default)]
    payload: Value,
}

impl Guest for Plugin {
    async fn dispatch(kind: String, call: String) -> Result<String, String> {
        let call: Call = serde_json::from_str(&call).map_err(|e| failed("invalid-params", e))?;
        let answer = match kind.as_str() {
            "hook" => hook(parse(call)?),
            "render" => render(parse(call)?)?,
            "sleep" => sleep(parse(call)?).await,
            "spin" => spin(parse(call)?),
            "burn" => burn(parse(call)?).await,
            "grow" => grow(),
            "trap" => trap(parse(call)?).await,
            "queue" => queue(parse(call)?),
            "wake" => wake(parse(call)?).await?,
            "woken" => json!(WOKEN.with_borrow(Clone::clone)),
            "hold-blob" => hold_blob(parse(call)?).await?,
            "sum-blob" => sum_blob(parse(call)?).await?,
            "many-reads" => many_reads(parse(call)?).await?,
            "audio" => audio().await,
            "http" => http(call.id).await?,
            "cli" => cli(call.id).await?,
            other => return Err(failed("unavailable", format_args!("no kind {other}"))),
        };
        Ok(answer.to_string())
    }
}

fn parse<T: serde::de::DeserializeOwned>(call: Call) -> Result<T, String> {
    serde_json::from_value(call.payload).map_err(|e| failed("invalid-params", e))
}

fn failed(code: &str, message: impl std::fmt::Display) -> String {
    json!({ "code": code, "message": message.to_string(), "retryable": false }).to_string()
}

#[derive(Deserialize)]
struct Hook {
    text: String,
}

/// What an outgoing hook does: read the text, answer with another.
fn hook(Hook { text }: Hook) -> Value {
    static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s{2,}").expect("a pattern"));
    static SHOUT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(\p{Lu})(\p{Lu}+)\b").expect("a pattern"));
    let text = SPACES.replace_all(&text, " ");
    let text = SHOUT.replace_all(&text, |found: &regex::Captures| {
        format!("{}{}", &found[1], found[2].to_lowercase())
    });
    json!({ "text": text })
}

#[derive(Deserialize)]
struct Render {
    template: String,
    /// Seconds since 1970, shown in `zone`.
    at: i64,
    zone: String,
}

fn render(Render { template, at, zone }: Render) -> Result<Value, String> {
    let bad = |e: &dyn std::fmt::Display| failed("invalid-params", e);
    let at = jiff::Timestamp::from_second(at).map_err(|e| bad(&e))?;
    let at = at.in_tz(&zone).map_err(|e| bad(&e))?;
    let at = at.strftime("%Y-%m-%d %H:%M").to_string();
    let text = minijinja::Environment::new()
        .render_str(&template, minijinja::context! { at })
        .map_err(|e| bad(&e))?;
    Ok(json!({ "text": text }))
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Sleep {
    ms: u32,
    /// Blocks the task in the call, as a language without async would.
    #[serde(default)]
    blocking: bool,
    /// Work before and after the wait.
    #[serde(default)]
    spin_ms: u64,
}

async fn sleep(
    Sleep {
        ms,
        blocking,
        spin_ms,
    }: Sleep,
) -> Value {
    work(Duration::from_millis(spin_ms));
    if blocking {
        wit_bindgen::block_on(host::sleep(ms));
    } else {
        host::sleep(ms).await;
    }
    work(Duration::from_millis(spin_ms));
    json!({ "slept": ms })
}

fn work(time: Duration) {
    let start = Instant::now();
    let mut n = 0u64;
    while start.elapsed() < time {
        // Mostly guest code: a clock read is a call to the host.
        for _ in 0..100_000 {
            n = black_box(n.wrapping_mul(31).wrapping_add(7));
        }
    }
}

#[derive(Deserialize)]
struct Spin {
    /// Absent: for ever.
    #[serde(default)]
    ms: Option<u64>,
}

fn spin(Spin { ms }: Spin) -> Value {
    match ms {
        Some(ms) => work(Duration::from_millis(ms)),
        None => {
            let mut n = 0u64;
            loop {
                n = black_box(n.wrapping_add(1));
            }
        }
    }
    json!({})
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Burn {
    for_ms: u64,
    turn_ms: u64,
}

/// Long turns, one after another, with the shortest wait between them.
async fn burn(Burn { for_ms, turn_ms }: Burn) -> Value {
    let start = Instant::now();
    let mut turns = 0;
    while start.elapsed() < Duration::from_millis(for_ms) {
        work(Duration::from_millis(turn_ms));
        turns += 1;
        host::sleep(1).await;
    }
    json!({ "turns": turns })
}

fn grow() -> Value {
    let mut kept: Vec<Vec<u8>> = Vec::new();
    loop {
        kept.push(black_box(vec![1; 1 << 20]));
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct TrapCall {
    #[serde(default)]
    after_ms: u32,
    /// Answers first and traps from the task it left behind.
    #[serde(default)]
    late: bool,
}

async fn trap(TrapCall { after_ms, late }: TrapCall) -> Value {
    if late {
        spawn_local(async move {
            host::sleep(after_ms).await;
            panic!("trap on request, late");
        });
        return json!({ "left": true });
    }
    host::sleep(after_ms).await;
    panic!("trap on request");
}

struct Item {
    text: String,
    answer: Option<oneshot::Sender<String>>,
}

thread_local! {
    static WORK: RefCell<Option<mpsc::UnboundedSender<Item>>> = const { RefCell::new(None) };
    static WOKEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

#[derive(Deserialize)]
struct Queue {
    items: usize,
}

/// Leaves a task behind that handles `items` items from later dispatches.
fn queue(Queue { items }: Queue) -> Value {
    let (tx, rx) = mpsc::unbounded::<Item>();
    WORK.set(Some(tx));
    spawn_local(async move {
        let mut rx = rx.take(items);
        while let Some(item) = rx.next().await {
            // A wait in the middle: the task goes on after the dispatch that
            // woke it is over.
            host::sleep(50).await;
            let done = format!("did {}", item.text);
            WOKEN.with_borrow_mut(|woken| woken.push(done.clone()));
            if let Some(answer) = item.answer {
                // The dispatch that asked may be gone; the work is done anyway.
                let _ = answer.send(done);
            }
        }
    });
    json!({ "queued": true })
}

#[derive(Deserialize)]
struct Wake {
    text: String,
    /// Waits for the task's answer: a wake in each direction.
    #[serde(default)]
    wait: bool,
}

async fn wake(Wake { text, wait }: Wake) -> Result<Value, String> {
    let (tx, rx) = oneshot::channel();
    let item = Item {
        text,
        answer: wait.then_some(tx),
    };
    let sent = WORK.with_borrow(|work| {
        work.as_ref()
            .is_some_and(|work| work.unbounded_send(item).is_ok())
    });
    if !sent {
        return Err(failed("gone", "no task is waiting"));
    }
    if !wait {
        return Ok(json!({ "sent": true }));
    }
    match rx.await {
        Ok(done) => Ok(json!({ "done": done })),
        Err(_) => Err(failed("gone", "the task ended")),
    }
}

#[derive(Deserialize)]
struct HoldBlob {
    blob: String,
    ms: u32,
}

async fn hold_blob(HoldBlob { blob, ms }: HoldBlob) -> Result<Value, String> {
    let blob = Blob::open(&blob)?;
    host::sleep(ms).await;
    Ok(json!({ "size": blob.size() }))
}

#[derive(Deserialize)]
struct SumBlob {
    blob: String,
    piece: u32,
}

async fn sum_blob(SumBlob { blob, piece }: SumBlob) -> Result<Value, String> {
    let blob = Blob::open(&blob)?;
    let size = blob.size();
    let (mut at, mut sum) = (0, 0u64);
    while at < size {
        let bytes = blob.read(at, piece).await?;
        if bytes.is_empty() {
            return Err(failed("failed", format_args!("nothing at {at} of {size}")));
        }
        at += bytes.len() as u64;
        sum = bytes
            .iter()
            .fold(sum, |sum, byte| sum.wrapping_add(u64::from(*byte)));
    }
    Ok(json!({ "read": at, "sum": sum }))
}

#[derive(Deserialize)]
struct ManyReads {
    blob: String,
    count: u32,
    len: u32,
}

/// Reads at once, for the bytes the host holds while they are on their way.
async fn many_reads(ManyReads { blob, count, len }: ManyReads) -> Result<Value, String> {
    let blob = Blob::open(&blob)?;
    let reads = (0..count).map(|n| {
        let blob = &blob;
        async move {
            blob.read(u64::from(n) * u64::from(len), len)
                .await
                .map(|bytes| bytes.len())
        }
    });
    let (mut read, mut refused) = (0, 0);
    for result in join_all(reads).await {
        match result {
            Ok(_) => read += 1,
            Err(error) if error.contains("too-large") => refused += 1,
            Err(error) => return Err(error),
        }
    }
    Ok(json!({ "read": read, "refused": refused }))
}

/// Takes the call's frames until it ends. Each frame starts with its number.
async fn audio() -> Value {
    let (mut frames, mut out_of_order, mut next) = (0u32, 0u32, 0i16);
    loop {
        let batch = calls::next_frames(8).await;
        if batch.is_empty() {
            return json!({ "frames": frames, "out-of-order": out_of_order });
        }
        for frame in batch {
            if frame.len() != 960 || frame[0] != next {
                out_of_order += 1;
            }
            next = frame.first().map_or(next, |n| n.wrapping_add(1));
            frames += 1;
        }
    }
}

/// Answers a request in three pieces, `gap` apart, echoing its body.
async fn http(id: String) -> Result<Value, String> {
    let body = serve::input(id.clone()).await.collect().await;
    let (mut out, body_out) = wit_stream::new::<u8>();
    let head = json!({ "status": 200, "content-type": "text/plain" }).to_string();
    let write = async {
        for n in 0..3 {
            if n > 0 {
                host::sleep(200).await;
            }
            let mut piece = format!("{n}:").into_bytes();
            piece.extend_from_slice(&body);
            piece.push(b'\n');
            if !out.write_all(piece).await.is_empty() {
                break; // The client went away.
            }
        }
        drop(out);
    };
    let (answer, ()) = join(serve::respond(id, head, body_out), write).await;
    answer?;
    Ok(json!({ "echoed": body.len() }))
}

/// Echoes standard input to standard output as it comes.
async fn cli(id: String) -> Result<Value, String> {
    let mut input = serve::input(id.clone()).await;
    let (mut out, body_out) = wit_stream::new::<u8>();
    let copy = async {
        let mut copied = 0;
        loop {
            let (result, piece) = input.read(Vec::with_capacity(4096)).await;
            copied += piece.len();
            if !piece.is_empty() && !out.write_all(piece).await.is_empty() {
                break;
            }
            if matches!(result, StreamResult::Dropped) {
                break;
            }
        }
        drop(out);
        copied
    };
    let (answer, copied) = join(serve::respond(id, "{}".into(), body_out), copy).await;
    answer?;
    Ok(json!({ "copied": copied }))
}
