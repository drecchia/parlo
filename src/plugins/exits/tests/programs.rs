//! `process.run` with a program compiled by the test.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::super::process::{self, Run};
use crate::plugins::manifest::commands::{self, Command};

use super::super::program::{self, Found, Held, No, Surroundings, Why};
use super::*;
use crate::plugins::types::{Argument, Error, Ran, code};

/// Does what its first argument says.
const PROGRAM: &str = r#"
use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let me = std::env::current_exe().unwrap();
    match args[0].as_str() {
        "say" => for arg in &args[1..] {
            let hex: String = arg.bytes().map(|b| format!("{b:02x}")).collect();
            println!("[{hex}]");
        },
        "read" => print!("{}|{}", args[1], std::fs::read_to_string(&args[1]).unwrap()),
        "env" => for name in &args[1..] { println!("{:?}", std::env::var(name).ok()) },
        "fail" => { eprint!("no such bot"); std::process::exit(3) }
        "flood" => {
            let line = [b'x'; 65536];
            for _ in 0..48 { std::io::stdout().write_all(&line).unwrap(); std::io::stderr().write_all(&line).unwrap(); }
            println!("end");
        }
        "beat" => loop {
            std::fs::OpenOptions::new().create(true).append(true).open(&args[1]).unwrap().write_all(b"x").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        },
        // Starts one that starts another, and hangs, or goes at once.
        "tree" => {
            std::process::Command::new(&me).args(["nest", &args[1]]).spawn().unwrap();
            if args[2] == "hang" { loop { std::thread::sleep(std::time::Duration::from_secs(1)) } }
            while !std::path::Path::new(&args[1]).exists() { std::thread::sleep(std::time::Duration::from_millis(5)) }
            println!("bye");
        }
        "nest" => { std::process::Command::new(&me).args(["beat", &args[1]]).spawn().unwrap().wait().unwrap(); }
        _ => unreachable!(),
    }
}
"#;

const EXE: &str = std::env::consts::EXE_SUFFIX;

/// The compiled program, once for all tests, beside the test itself.
fn compiled() -> &'static Path {
    static COMPILED: OnceLock<PathBuf> = OnceLock::new();
    COMPILED.get_or_init(|| {
        let folder = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join("exits-program");
        std::fs::create_dir_all(&folder).unwrap();
        let source = folder.join("tool.rs");
        std::fs::write(&source, PROGRAM).unwrap();
        let program = folder.join(format!("tool{EXE}"));
        let built = std::process::Command::new("rustc")
            .args(["--edition", "2021", "-C", "debuginfo=0", "-o"])
            .args([&program, &source])
            .status()
            .unwrap();
        assert!(built.success());
        program
    })
}

/// A folder with the program in it under `name`, as if it were in `PATH`.
struct Place {
    folder: tempfile::TempDir,
    named: Option<OsString>,
    writable: Vec<PathBuf>,
}

impl Place {
    fn new(name: &str) -> Self {
        let place = Self {
            folder: tempfile::tempdir().unwrap(),
            named: None,
            writable: Vec::new(),
        };
        std::fs::copy(compiled(), place.path(name)).unwrap();
        place
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(format!("{name}{EXE}"))
    }

    fn find(&self, command: &Command) -> Result<Found, No> {
        let variable = |name: &str| match name {
            "PATH" => {
                Some(std::env::join_paths([Path::new("relative"), self.folder.path()]).unwrap())
            }
            "TOOL_COMMAND" => self.named.clone(),
            _ => None,
        };
        program::find(
            command,
            Surroundings {
                variable: &variable,
                writable: &self.writable,
            },
        )
    }

    fn run(&self) -> Run {
        Run {
            program: self.find(&tool()).unwrap(),
            arguments: Vec::new(),
            env_remove: Vec::new(),
            folder: self.folder.path().to_owned(),
            private: self.folder.path().join("private"),
            timeout_ms: Some(20_000),
            max_output: None,
        }
    }

    fn runs(&self, arguments: &[&str], change: impl FnOnce(&mut Run)) -> Result<Ran, Error> {
        let mut run = self.run();
        run.arguments = arguments.iter().map(|text| (*text).into()).collect();
        change(&mut run);
        runtime().block_on(process::run(run, std::future::pending()))
    }
}

fn tool() -> Command {
    Command {
        name: "tool".into(),
        env_override: Some("TOOL_COMMAND".into()),
        ..Command::default()
    }
}

#[test]
fn a_program_is_found_by_its_whole_path_and_never_in_the_current_folder() {
    let mut place = Place::new("tool");
    let found = place.find(&tool()).unwrap();
    assert!(
        found.shown().contains(place.path("tool").to_str().unwrap()),
        "{found:?}"
    );
    assert!(!found.shown().contains(r"\\?\"), "{found:?}");

    std::fs::copy(compiled(), place.path("other")).unwrap();
    place.named = Some(place.path("other").into());
    assert!(place.find(&tool()).unwrap().path.contains("other"));
    place.named = Some("other".into());
    assert!(place.find(&tool()).unwrap().path.contains("other"));
    for nowhere in ["./other", "../other", "folder/other", "missing", ".", ".."] {
        place.named = Some(nowhere.into());
        assert_eq!(place.find(&tool()), Err(No::Missing), "{nowhere}");
    }
    assert_eq!(Error::from(No::Missing).code, code::NOT_FOUND);
}

#[test]
fn shells_interpreters_and_what_is_no_program_are_refused() {
    let mut place = Place::new("tool");
    for name in ["bash", "PowerShell", "python3.13", "node", "env", "cmd"] {
        std::fs::copy(compiled(), place.path(name)).unwrap();
        place.named = Some(place.path(name).into());
        assert_eq!(
            place.find(&tool()),
            Err(No::Refused(program::INTERPRETER)),
            "{name}"
        );
    }
    // A text would be handed to a shell.
    std::fs::write(place.path("tool"), "echo hi").unwrap();
    place.named = None;
    assert_eq!(
        place.find(&tool()),
        Err(No::Refused(program::NOT_A_PROGRAM))
    );

    for name in ["orca", "orca-ide", "gh", "signal-cli"] {
        assert!(commands::is_name(name), "{name}");
    }
    for name in [
        "", "a/b", "a\\b", "..", ".x", "C:x", "bash", "python3", "-x", "a b", "sh.exe",
    ] {
        assert!(!commands::is_name(name), "{name}");
    }
}

#[cfg(windows)]
#[test]
fn a_batch_file_never_runs() {
    let mut place = Place::new("other");
    for extension in ["cmd", "bat", "ps1"] {
        let script = place.folder.path().join(format!("tool.{extension}"));
        std::fs::write(&script, "MZ").unwrap();
        place.named = None;
        let refused = Err(No::Refused(program::NOT_A_PROGRAM));
        assert_eq!(place.find(&tool()), refused, "{extension}");
        place.named = Some(script.clone().into());
        assert_eq!(place.find(&tool()), refused, "{extension}");
        std::fs::remove_file(script).unwrap();
    }
    // A program further on is found all the same.
    std::fs::write(place.folder.path().join("tool.cmd"), "").unwrap();
    std::fs::copy(compiled(), place.path("tool")).unwrap();
    place.named = None;
    assert!(place.find(&tool()).is_ok());
}

#[cfg(unix)]
#[test]
fn a_script_with_its_own_first_line_runs_and_a_link_to_an_interpreter_does_not() {
    use std::os::unix::fs::PermissionsExt;
    let mut place = Place::new("other");
    let script = place.path("tool");
    std::fs::write(&script, "#!/bin/sh\necho \"$1\"\n").unwrap();
    assert_eq!(place.find(&tool()), Err(No::Missing), "nobody may run it");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        place.runs(&["$HOME `id`"], |_| ()).unwrap().stdout,
        "$HOME `id`\n"
    );

    std::fs::copy(compiled(), place.path("bash")).unwrap();
    std::os::unix::fs::symlink(place.path("bash"), place.path("linked")).unwrap();
    place.named = Some("linked".into());
    assert_eq!(place.find(&tool()), Err(No::Refused(program::INTERPRETER)));
}

#[test]
fn a_program_where_plugins_write_is_refused() {
    let mut place = Place::new("tool");
    place.writable = vec![
        place.folder.path().join("not-there"),
        place.folder.path().to_owned(),
    ];
    assert_eq!(place.find(&tool()), Err(No::Refused(program::IN_REACH)));
}

#[test]
fn a_program_that_changed_or_moved_is_asked_about_again() {
    let mut place = Place::new("tool");
    let app = database();
    let standing = |place: &Place| {
        let mut found = place.find(&tool()).unwrap();
        program::standing(&app, PLUGIN, "tool", &mut found).unwrap()
    };
    assert_eq!(standing(&place), Some(Why::New));
    program::approve(&app, PLUGIN, "tool", &mut place.find(&tool()).unwrap()).unwrap();
    assert_eq!(standing(&place), None);

    // Written again with itself, it is the same program.
    std::fs::remove_file(place.path("tool")).unwrap();
    std::fs::write(place.path("tool"), std::fs::read(compiled()).unwrap()).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(
        place.path("tool"),
        compiled().metadata().unwrap().permissions(),
    )
    .unwrap();
    assert_eq!(standing(&place), None);

    // It is held from the check to the start.
    let found = place.find(&tool()).unwrap();
    let held = Held::hold(&found).unwrap();
    if cfg!(windows) {
        assert!(std::fs::write(place.path("tool"), "MZ").is_err());
    }
    drop(held);
    append(&place.path("tool"));
    let refused = Held::hold(&found).err().unwrap();
    assert_eq!(refused.code, code::REFUSED);
    assert!(!refused.to_string().contains("tool"), "{refused}");
    let mut run = place.run();
    run.program = found;
    run.arguments = vec!["say".into()];
    let ran = runtime().block_on(process::run(run, std::future::pending()));
    assert_eq!(ran.unwrap_err().code, code::REFUSED);
    assert_eq!(standing(&place), Some(Why::Changed));

    // What was shown and what is there when the user says yes may differ.
    let mut shown = place.find(&tool()).unwrap();
    program::standing(&app, PLUGIN, "tool", &mut shown).unwrap();
    append(&place.path("tool"));
    program::approve(&app, PLUGIN, "tool", &mut shown).unwrap();
    assert_eq!(standing(&place), Some(Why::Changed));

    std::fs::copy(place.path("tool"), place.path("other")).unwrap();
    program::approve(&app, PLUGIN, "tool", &mut place.find(&tool()).unwrap()).unwrap();
    place.named = Some("other".into());
    assert_eq!(standing(&place), Some(Why::Moved));
    place.named = None;
    assert_eq!(standing(&place), None);
    program::forget_plugin(&app, PLUGIN).unwrap();
    assert_eq!(standing(&place), Some(Why::New));
}

fn append(path: &Path) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(b"more").unwrap();
}

#[test]
fn arguments_arrive_as_they_were_given() {
    let place = Place::new("tool");
    let given = [
        "say",
        "",
        " ",
        "a b",
        "a\"b",
        "\"",
        "\"\"",
        "a\\",
        "a b\\",
        "a\\\"b",
        "a\\\\\" b\\\\",
        "%PATH%",
        "!x!",
        "^&|<>()",
        "$(id) `id` $HOME",
        "'single'",
        "*",
        "--name=\"x y\"",
        "/c calc",
        "tab\there",
        "two\nlines\r\n",
        "é 🎉 \u{202e}",
        "@file",
    ];
    let ran = place.runs(&given, |_| ()).unwrap();
    let arrived: Vec<Vec<u8>> = ran
        .stdout
        .lines()
        .map(|line| {
            let hex = line.trim_matches(['[', ']']);
            (0..hex.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
                .collect()
        })
        .collect();
    let given: Vec<&[u8]> = given[1..].iter().map(|text| text.as_bytes()).collect();
    assert_eq!(arrived, given);
    assert_eq!(ran.exit, Some(0));

    let error = place.runs(&["say", "a\0b"], |_| ()).unwrap_err();
    assert_eq!(error.code, code::INVALID_PARAMS);
    let long = "\"".repeat(16_000);
    assert_eq!(
        place.runs(&["say", &long], |_| ()).unwrap_err().code,
        code::TOO_LARGE
    );
    let long = "x".repeat(29_000);
    assert!(place.runs(&["say", &long], |_| ()).is_ok());
}

#[test]
fn a_text_in_a_file_is_gone_when_the_command_ends() {
    let place = Place::new("tool");
    let ran = place
        .runs(&["read"], |run| {
            run.arguments.push(Argument::File {
                file: "Olá\nAda".into(),
            });
        })
        .unwrap();
    let (path, text) = ran.stdout.split_once('|').unwrap();
    assert_eq!(text, "Olá\nAda");
    assert!(Path::new(path).starts_with(place.folder.path().join("private")));
    assert!(!Path::new(path).exists());

    // What a killed Parlo left goes at the next start.
    let left = place.folder.path().join("private/left.txt");
    std::fs::write(&left, "Olá").unwrap();
    process::sweep(&place.folder.path().join("private"));
    assert!(!left.exists());
    process::sweep(&place.folder.path().join("nowhere"));
}

#[test]
fn a_failure_is_an_answer_and_a_variable_can_be_kept_from_it() {
    let place = Place::new("tool");
    let ran = place.runs(&["fail"], |_| ()).unwrap();
    assert_eq!(ran.exit, Some(3));
    assert_eq!(
        (ran.stdout.as_str(), ran.stderr.as_str()),
        ("", "no such bot")
    );

    // Cargo sets both for its tests.
    let ran = place
        .runs(&["env", "CARGO_PKG_NAME", "CARGO_PKG_VERSION"], |run| {
            run.env_remove = vec!["CARGO_PKG_NAME".into()];
        })
        .unwrap();
    let lines: Vec<&str> = ran.stdout.lines().collect();
    assert_eq!(lines[0], "None");
    assert!(lines[1].starts_with("Some("), "{lines:?}");
}

#[test]
fn an_output_is_cut_and_the_program_still_ends() {
    let place = Place::new("tool");
    let ran = place
        .runs(&["flood"], |run| run.max_output = Some(1000))
        .unwrap();
    assert_eq!((ran.stdout.len(), ran.stderr.len()), (1000, 1000));
    assert_eq!(ran.exit, Some(0));
}

/// The file `beat` writes to stops growing.
fn is_still(beat: &Path) -> bool {
    let size = || beat.metadata().map_or(0, |file| file.len());
    std::thread::sleep(Duration::from_millis(200));
    let before = size();
    std::thread::sleep(Duration::from_millis(300));
    before == size()
}

#[test]
fn a_hanging_program_ends_with_all_it_started() {
    let place = Place::new("tool");
    let beat = place.folder.path().join("beat");
    let beat_text = beat.to_str().unwrap();
    // Starting three programs takes a busy computer a while.
    for time in [1000, 5000, 25_000] {
        let began = Instant::now();
        let error = place
            .runs(&["tree", beat_text, "hang"], |run| {
                run.timeout_ms = Some(time)
            })
            .unwrap_err();
        assert_eq!(
            (error.code.as_str(), error.retryable),
            (code::TIMED_OUT, false)
        );
        assert!(began.elapsed() < Duration::from_millis(time + 10_000));
        if beat.exists() {
            break;
        }
    }
    assert!(beat.exists(), "the grandchild ran");
    assert!(is_still(&beat), "it was ended");
}

#[test]
fn a_program_that_ends_takes_along_what_it_left_running() {
    let place = Place::new("tool");
    let beat = place.folder.path().join("beat");
    let began = Instant::now();
    let ran = place
        .runs(&["tree", beat.to_str().unwrap(), "go"], |_| ())
        .unwrap();
    assert_eq!((ran.exit, ran.stdout.trim()), (Some(0), "bye"));
    // The one left had the output open too.
    assert!(began.elapsed() < Duration::from_secs(10));
    assert!(is_still(&beat));
}

#[test]
fn a_program_ends_with_its_cause_and_with_who_asked() {
    let place = Place::new("tool");
    let runtime = runtime();
    for dropped in [false, true] {
        let beat = place.folder.path().join(format!("beat-{dropped}"));
        let mut run = place.run();
        run.arguments = ["tree", beat.to_str().unwrap(), "hang"]
            .map(Argument::from)
            .into();
        let there = || async {
            while !beat.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        runtime.block_on(async {
            if dropped {
                tokio::select! {
                    _ = process::run(run, std::future::pending()) => panic!("it hangs"),
                    () = there() => {}
                }
            } else {
                let ran = process::run(run, there()).await;
                assert_eq!(ran.unwrap_err().code, code::CANCELLED);
            }
        });
        assert!(is_still(&beat), "dropped: {dropped}");
    }
}
