//! Measures whether Wasmtime can carry Parlo's plugins. See `../README.md`.

mod measure;
mod plugin;
mod report;
mod runtime;
mod system;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Value, json};

const USAGE: &str = "\
spike-host [--json] [--guests <folder>] [--only M6,M7]
    Runs the measurements. Fails if one the design depends on does.
spike-host table <results.json>...
    Prints results as one Markdown table.
spike-host echo --guests <folder> --cache <folder>
    Standard input to standard output through the guest (part of M16).";

#[derive(Default)]
struct Args {
    json: bool,
    guests: Option<PathBuf>,
    cache: Option<PathBuf>,
    only: Option<Vec<String>>,
    words: Vec<String>,
}

fn main() -> ExitCode {
    let Some(args) = parse(std::env::args().skip(1)) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::from(2)
        }
    }
}

fn parse(mut words: impl Iterator<Item = String>) -> Option<Args> {
    let mut args = Args::default();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--json" => args.json = true,
            "--guests" => args.guests = Some(words.next()?.into()),
            "--cache" => args.cache = Some(words.next()?.into()),
            "--only" => {
                args.only = Some(words.next()?.split(',').map(str::to_owned).collect());
            }
            flag if flag.starts_with('-') => return None,
            _ => args.words.push(word),
        }
    }
    Some(args)
}

fn run(args: Args) -> wasmtime::Result<bool> {
    let guests = match args.guests {
        Some(guests) => guests,
        None => std::env::current_exe()?.with_file_name("../wasm32-wasip2/release"),
    };
    match args.words.first().map(String::as_str) {
        None => measure_all(&guests, args.only.as_deref(), args.json),
        Some("table") => {
            let results: Vec<Value> = args.words[1..]
                .iter()
                .map(|path| Ok(serde_json::from_slice(&std::fs::read(path)?)?))
                .collect::<wasmtime::Result<_>>()?;
            print!("{}", report::table(&results));
            Ok(true)
        }
        Some("echo") => {
            let cache = args.cache.unwrap_or_else(std::env::temp_dir);
            measure::echo(&guests, &cache)?;
            Ok(true)
        }
        Some(_) => {
            eprintln!("{USAGE}");
            Ok(false)
        }
    }
}

fn measure_all(guests: &Path, only: Option<&[String]>, json: bool) -> wasmtime::Result<bool> {
    let mut lab = measure::Lab::new(guests)?;
    let mut rows = Vec::new();
    let mut sound = true;
    for (spec, outcome, load) in lab.run(|id| only.is_none_or(|only| only.iter().any(|o| o == id)))
    {
        let mut row = report::row(spec, &outcome);
        row["load"] = load;
        sound &= !(spec.design && row["pass"] == json!(false));
        eprintln!("{row}");
        rows.push(row);
    }
    let result = json!({
        "system": format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        "processors": std::thread::available_parallelism().map_or(0, usize::from),
        "commit": std::env::var("GITHUB_SHA").ok(),
        "wasmtime": measure::WASMTIME,
        "rustc": env!("SPIKE_RUSTC"),
        "pulley": cfg!(feature = "pulley"),
        "guests": lab.sizes(),
        "measurements": rows,
    });
    if json {
        println!("{result:#}");
    } else {
        print!("{}", report::table(&[result]));
    }
    Ok(sound)
}
