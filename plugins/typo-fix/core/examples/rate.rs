//! Asks a real model for the sentences of `tests/sentences.json` and says how
//! many it fixed, through the same request, limit of time and checks as the
//! plugin.
//! It costs what the provider charges for about fifty short requests.
//!
//!     PROVIDER_KEY=... cargo run --example rate -- https://openrouter.ai/api/v1 [model]
//!
//! It calls `curl`. Without PROVIDER_KEY it sends no key, for a local server.

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use typo_fix_core::mask::Masked;
use typo_fix_core::words::Dictionary;
use typo_fix_core::{ask, fix};

enum Answer {
    Used(String),
    ThrownAway,
    TooLate,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let endpoint = args.next().ok_or("give the address of the provider")?;
    let model = args.next().unwrap_or_default();
    let sentences: Value = serde_json::from_str(include_str!("../tests/sentences.json"))?;
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let list = |key: &str| sentences[key].as_array().cloned().unwrap_or_default();

    let (mut right, mut part, mut thrown, mut late) = (0, 0, 0, 0);
    let to_fix = list("fix");
    for pair in &to_fix {
        let (wrong, wanted) = (text(&pair[0]), text(&pair[1]));
        match asked(&endpoint, &model, &wrong)? {
            Answer::Used(fixed) if fixed == wanted => right += 1,
            Answer::Used(fixed) => {
                part += 1;
                println!("not as expected: {wrong}\n  got {fixed}\n  not {wanted}");
            }
            Answer::ThrownAway => {
                thrown += 1;
                println!("thrown away: {wrong}");
            }
            Answer::TooLate => {
                late += 1;
                println!("too late: {wrong}");
            }
        }
    }
    let to_leave = list("leave");
    let mut changed = 0;
    for sentence in to_leave.iter().map(text) {
        if let Answer::Used(fixed) = asked(&endpoint, &model, &sentence)?
            && fixed != sentence
        {
            changed += 1;
            println!("should stay: {sentence}\n  got {fixed}");
        }
    }
    println!("fixed {right} of {}", to_fix.len());
    println!("otherwise {part}, thrown away {thrown}, too late {late}");
    println!("changed {changed} of {} right ones", to_leave.len());
    Ok(())
}

fn asked(endpoint: &str, model: &str, text: &str) -> Result<Answer, Box<dyn std::error::Error>> {
    let dictionary = Dictionary::default();
    let masked = Masked::new(text);
    let (kept, any) = fix::survey(&masked, &dictionary);
    if !any {
        return Ok(Answer::Used(text.to_owned()));
    }
    let request = ask::request(String::new(), model, &masked, &kept);
    let mut body = json!({
        "model": request.model,
        "messages": request.messages,
        "max_tokens": request.options.max_tokens,
        "temperature": request.options.temperature,
    });
    // As Parlo does: others may refuse a field they do not know.
    if endpoint.contains("openrouter.ai") {
        body["reasoning"] = json!({ "effort": "none" });
    }
    // By its standard input, where no other program reads the key.
    let quoted = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
    let mut config = format!(
        "url = \"{}/chat/completions\"\nheader = \"Content-Type: application/json\"\ndata-raw = \"{}\"\n",
        quoted(endpoint.trim_end_matches('/')),
        quoted(&body.to_string()),
    );
    if let Ok(key) = std::env::var("PROVIDER_KEY") {
        config.push_str(&format!(
            "header = \"Authorization: Bearer {}\"\n",
            quoted(&key)
        ));
    }
    let mut curl = Command::new("curl")
        .args(["--silent", "--show-error", "--fail", "--config", "-"])
        .args(["--max-time", &(ask::TIMEOUT_MS / 1000).to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = curl.stdin.take() {
        stdin.write_all(config.as_bytes())?;
    }
    let output = curl.wait_with_output()?;
    // What curl says of a limit that passed.
    if output.status.code() == Some(28) {
        return Ok(Answer::TooLate);
    }
    if !output.status.success() {
        return Err("the provider did not answer".into());
    }
    let answer: Value = serde_json::from_slice(&output.stdout)?;
    let content = answer["choices"][0]["message"]["content"].as_str();
    Ok(
        match fix::read(&masked, content.unwrap_or_default(), &dictionary) {
            Ok(fix) => Answer::Used(fix.text()),
            Err(fix::Reworded) => Answer::ThrownAway,
        },
    )
}
