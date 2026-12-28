//! The results as JSON, and as one Markdown table for several systems.

use std::fmt::Write as _;

use serde_json::{Value, json};

pub struct Spec {
    pub id: &'static str,
    pub title: &'static str,
    pub limit: &'static str,
    /// The design falls if this fails.
    pub design: bool,
}

pub const SPECS: [Spec; 18] = [
    spec(
        "M1",
        "size of the host over the baseline",
        "<= 25 MB",
        false,
    ),
    spec("M2", "cold compile of the guest", "<= 2 s", false),
    spec(
        "M3",
        "cached artifact loaded and instantiated",
        "<= 50 ms",
        false,
    ),
    spec(
        "M4",
        "memory of one idle instance, of 10",
        "<= 10 MB",
        false,
    ),
    spec("M5", "10,000 hook round trips, p99", "<= 1 ms", false),
    spec(
        "M6",
        "3 dispatches waiting 200 ms at once",
        "< 350 ms",
        true,
    ),
    spec(
        "M7",
        "a dispatch that waits 5 s under a 2 s turn limit",
        "no trap",
        true,
    ),
    spec(
        "M8",
        "a busy loop traps at the turn limit, the host goes on",
        "yes",
        true,
    ),
    spec(
        "M9",
        "a trap ends the siblings and drops the open blob",
        "yes",
        true,
    ),
    spec(
        "M10",
        "the host names the dispatch that trapped",
        "yes",
        false,
    ),
    spec(
        "M11",
        "64 MiB holds for the sum of an instance's memory",
        "yes",
        false,
    ),
    spec(
        "M12",
        "hook p99 beside two busy plugins",
        "<= 100 ms",
        false,
    ),
    spec(
        "M13",
        "call audio beside 1 s turns, frames dropped",
        "0",
        false,
    ),
    spec(
        "M14",
        "a newer guest on an older host, and the reverse",
        "yes",
        true,
    ),
    spec(
        "M15",
        "a task left behind is woken by a later dispatch",
        "yes",
        true,
    ),
    spec(
        "M16",
        "HTTP and standard input through a stream",
        "yes",
        true,
    ),
    spec("M17", "runs under macOS's hardened runtime", "yes", false),
    spec(
        "M18",
        "stereo Opus encoded in the guest, of one core",
        "<= 5 %",
        false,
    ),
];

const fn spec(id: &'static str, title: &'static str, limit: &'static str, design: bool) -> Spec {
    Spec {
        id,
        title,
        limit,
        design,
    }
}

pub enum Outcome {
    Measured {
        value: f64,
        unit: &'static str,
        pass: bool,
        detail: Value,
    },
    /// Nothing was measured, for this reason.
    NotRun(String),
}

pub fn row(spec: &Spec, outcome: &Outcome) -> Value {
    let mut row = json!({
        "id": spec.id, "title": spec.title, "limit": spec.limit, "design": spec.design,
    });
    match outcome {
        Outcome::Measured {
            value,
            unit,
            pass,
            detail,
        } => {
            row["value"] = json!((value * 1000.0).round() / 1000.0);
            row["unit"] = json!(unit);
            row["pass"] = json!(pass);
            row["detail"] = detail.clone();
        }
        Outcome::NotRun(reason) => {
            row["pass"] = Value::Null;
            row["reason"] = json!(reason);
        }
    }
    row
}

/// One column per result file.
pub fn table(results: &[Value]) -> String {
    let text = |value: &Value| value.as_str().unwrap_or("?").to_owned();
    let mut out = String::from("| Id | Measurement | Pass | Design |");
    for result in results {
        let _ = write!(out, " {} |", text(&result["system"]));
    }
    out.push_str("\n|---|---|---|---|");
    out.push_str(&"---|".repeat(results.len()));
    for spec in &SPECS {
        let design = if spec.design { "yes" } else { "" };
        let _ = write!(
            out,
            "\n| {} | {} | {} | {design} |",
            spec.id, spec.title, spec.limit
        );
        for result in results {
            let rows = result["measurements"].as_array();
            let row = rows.and_then(|rows| rows.iter().find(|row| row["id"] == spec.id));
            let _ = write!(out, " {} |", row.map_or_else(|| "not run".to_owned(), cell));
        }
    }
    out.push('\n');
    out
}

fn cell(row: &Value) -> String {
    let Some(pass) = row["pass"].as_bool() else {
        return format!("not run: {}", row["reason"].as_str().unwrap_or("?"));
    };
    let value = match (row["unit"].as_str().unwrap_or_default(), &row["value"]) {
        ("", _) => if pass { "yes" } else { "no" }.to_owned(),
        (unit, value) => format!("{value} {unit}"),
    };
    if pass {
        value
    } else {
        format!("**{value}, missed**")
    }
}
