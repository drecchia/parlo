//! A plugin built for a newer Parlo than the one it may meet. What the host
//! may lack it asks for with `host.has` and calls only then.

use serde::Deserialize;
use serde_json::{Value, json};

wit_bindgen::generate!({
    path: ["../wit-next/plugin", "../wit-next/draft-notify"],
    inline: "
        package spike:guest-next;
        world guest-next {
            include parlo:plugin/plugin@0.1.1;
            import parlo:draft-notify/notify@0.0.1;
        }
    ",
    world: "spike:guest-next/guest-next",
    generate_all,
});

use parlo::draft_notify::notify::{self, Notice};
use parlo::plugin::{host, labels};

struct Plugin;
export!(Plugin);

#[derive(Deserialize)]
struct Call {
    #[serde(default)]
    payload: Value,
}

impl Guest for Plugin {
    async fn dispatch(kind: String, call: String) -> Result<String, String> {
        let call: Call = serde_json::from_str(&call).map_err(|e| failed("invalid-params", e))?;
        match kind.as_str() {
            "probe" => {
                // `force` calls without asking, as a careless plugin would.
                let force = call
                    .payload
                    .get("force")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                probe(force).await
            }
            other => Err(failed("unavailable", format_args!("no kind {other}"))),
        }
    }
}

async fn probe(force: &str) -> Result<String, String> {
    let may = |name: &str| force == name || host::has(name);
    let now = may("host.now").then(host::now);
    let labels = if may("labels.count") {
        Some(labels::count().await)
    } else {
        None
    };
    let shown = if may("notify.show") {
        let notice = Notice::new("hello");
        notify::show(&notice).await?;
        Some(notice.clicked().await.collect().await.len())
    } else {
        None
    };
    host::sleep(1).await;
    Ok(json!({ "now": now, "labels": labels, "shown": shown }).to_string())
}

fn failed(code: &str, message: impl std::fmt::Display) -> String {
    json!({ "code": code, "message": message.to_string(), "retryable": false }).to_string()
}
