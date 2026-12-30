//! `parlo plugin`: what whoever writes a plugin works with. None of it opens a
//! window or an account.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clap::{Parser, Subcommand};

use super::host::files::{Wasm, end_of};
use super::manifest::{self, LLM_USE, Package, Source};
use super::runtime::{Limits, Runtime};
use super::source;
use super::story::{self, script};
use crate::paths::AppDirs;

/// Check, test and try out Parlo plugins.
#[derive(Debug, Parser)]
#[command(name = "parlo plugin", no_binary_name = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Check a built package: its manifest, component and translations.
    Validate {
        /// The package's folder, or a .parlo-plugin file.
        package: PathBuf,
    },
    /// Run a built package through stories, in the real host with a made-up
    /// account. It exits with 1 when one fails, and 2 when one cannot be read.
    Test {
        /// The package's folder, or a .parlo-plugin file.
        package: PathBuf,
        /// Stories, or folders of them. Without any, the package's tests/.
        stories: Vec<PathBuf>,
    },
    /// Put a built package into Parlo's development folder, again at every
    /// change, and print the plugin's log. An open Parlo loads it again by
    /// itself; the first time, install it on the Plugins page.
    Dev {
        /// The package's folder.
        folder: PathBuf,
        /// `real` for your own Parlo, or the root folder of another profile.
        #[arg(long)]
        profile: String,
    },
    /// Make the private key you sign your repository with, and print the public
    /// one. Keep the file out of the repository, and a copy somewhere safe:
    /// who has it can publish as you, and without it you cannot update.
    Key {
        /// The file to make. One that is there is not replaced.
        file: PathBuf,
    },
    /// Sign the parlo-plugins.json of your repository, so that Parlo takes
    /// your plugins only from you: the signature goes to parlo-plugins.sig
    /// beside it. Sign again after every change.
    Sign {
        /// The parlo-plugins.json, with every package it names where it says.
        index: PathBuf,
        /// The file `parlo plugin key` made.
        #[arg(long)]
        key: PathBuf,
    },
    /// Print the end of a plugin's log.
    Logs {
        /// The plugin's id.
        id: String,
        /// Go on printing what comes.
        #[arg(long, short)]
        follow: bool,
        /// `real` for your own Parlo, or the root folder of another profile.
        #[arg(long, default_value = "real")]
        profile: String,
    },
}

const FAILED: i32 = 1;
const UNREADABLE: i32 = 2;

/// Does what `arguments` ask and ends the process, when they are for this.
/// The first one is the program.
pub fn intercept(arguments: &[OsString]) {
    let Some((first, rest)) = arguments.get(1..).and_then(<[_]>::split_first) else {
        return;
    };
    if first != "plugin" {
        return;
    }
    attach_console();
    let cli = Cli::parse_from(rest);
    std::process::exit(run(cli.command));
}

fn run(command: Command) -> i32 {
    match command {
        Command::Validate { package } => validate(&package),
        Command::Test { package, stories } => test(&package, stories),
        Command::Dev { folder, profile } => dev(&folder, &profile),
        Command::Key { file } => key(&file),
        Command::Sign { index, key } => sign(&index, &key),
        Command::Logs {
            id,
            follow,
            profile,
        } => logs(&id, follow, &profile),
    }
}

/// A Windows release has no console of its own: this takes the one it was
/// started from, unless its output goes elsewhere.
pub(super) fn attach_console() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
        };
        // SAFETY: neither call takes a pointer. A failure leaves the process
        // without a console, as it was.
        unsafe {
            if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
}

fn key(path: &Path) -> i32 {
    let public = match source::make_key(path) {
        Ok(public) => public,
        Err(why) => {
            println!("error: {why}");
            return FAILED;
        }
    };
    println!("{public}");
    if is_in_git(path) {
        println!(
            "warning: {} is inside a git repository: move it out before you commit, since who has it can publish as you",
            path.display()
        );
    }
    0
}

/// Whether a file lies in a work tree of git, which has a `.git` folder or
/// file at its top.
fn is_in_git(path: &Path) -> bool {
    std::path::absolute(path)
        .is_ok_and(|path| path.ancestors().any(|folder| folder.join(".git").exists()))
}

fn sign(index: &Path, key: &Path) -> i32 {
    match source::sign(index, key) {
        Ok(signed) => {
            println!("{signed}");
            0
        }
        Err(why) => {
            println!("error: {why}");
            FAILED
        }
    }
}

fn validate(path: &Path) -> i32 {
    let checked = check(path);
    for note in &checked.notes {
        println!("note: {note}");
    }
    for problem in &checked.problems {
        println!("error: {problem}");
    }
    match checked.package {
        Some(package) if checked.problems.is_empty() => {
            let manifest = package.manifest;
            println!(
                "{} {} is a plugin this Parlo can run",
                manifest.id, manifest.version
            );
            0
        }
        _ => FAILED,
    }
}

#[derive(Default)]
struct Checked {
    package: Option<Package>,
    /// It does not run, or does not do what it says.
    problems: Vec<String>,
    /// It runs, and its author may want to know.
    notes: Vec<String>,
}

fn check(path: &Path) -> Checked {
    let mut checked = Checked::default();
    let package = match manifest::load(path, Source::Development) {
        Ok(package) => package,
        Err(problem) => {
            checked.problems.push(problem.to_string());
            return checked;
        }
    };
    // Its stories stay with the author.
    let mut ignored = package.ignored.clone();
    ignored.retain(|name| name != "tests" && !name.starts_with("tests/"));
    if !ignored.is_empty() {
        checked
            .notes
            .push(format!("not part of the package: {}", ignored.join(", ")));
    }
    for skipped in &package.manifest.skipped {
        checked.notes.push(format!(
            "this Parlo skips {:?}: {}",
            skipped.name, skipped.why
        ));
    }
    component(&package, &mut checked);
    translations(&package, &mut checked);
    checked.package = Some(package);
    checked
}

/// What the component imports, against what the manifest asks for.
fn component(package: &Package, checked: &mut Checked) {
    let imports = tempfile::tempdir()
        .map_err(|error| error.to_string())
        .and_then(|folder| {
            Runtime::open(folder.path().to_owned(), Limits::default())
                .and_then(|runtime| runtime.examine(&package.wasm))
                .map_err(|why| why.to_string())
        });
    let imports = match imports {
        Ok(imports) => imports,
        Err(why) => {
            checked.problems.push(format!("plugin.wasm: {why}"));
            return;
        }
    };
    for (function, _) in imports.iter().filter(|(_, here)| !here) {
        checked.notes.push(format!(
            "this Parlo has no {function}: calling it ends the plugin, so ask host.has first"
        ));
    }
    let asks = package.manifest.capabilities.contains(LLM_USE);
    let uses = imports
        .iter()
        .any(|(function, _)| function.starts_with("llm."));
    if uses && !asks {
        checked.problems.push(format!(
            "plugin.wasm calls llm, which the manifest does not ask for: add [[capabilities]] kind = {LLM_USE:?}"
        ));
    }
    if asks && !uses {
        checked.notes.push(format!(
            "the manifest asks for {LLM_USE}, which plugin.wasm never calls: the user is asked for more than it needs"
        ));
    }
}

/// The `{name}`s of a text, sorted.
fn names(text: &str) -> Vec<&str> {
    let mut names: Vec<&str> = text
        .split('{')
        .skip(1)
        .filter_map(|rest| Some(rest.split_once('}')?.0))
        .collect();
    names.sort_unstable();
    names
}

fn translations(package: &Package, checked: &mut Checked) {
    let shown = package
        .manifest
        .settings
        .iter()
        .flat_map(|setting| [Some(&setting.label), setting.description.as_ref()])
        .flatten();
    let shown: Vec<&String> = shown.collect();
    for (locale, texts) in &package.translations {
        for (source, translation) in texts {
            if names(source) != names(translation) {
                checked.problems.push(format!(
                    "i18n/{locale}.json: {source:?} and its translation have different {{names}}"
                ));
            }
        }
        for source in &shown {
            if locale != "en" && !texts.contains_key(*source) {
                checked
                    .notes
                    .push(format!("i18n/{locale}.json: no translation of {source:?}"));
            }
        }
    }
}

/// A package as Parlo installs it, from its folder or its file.
fn package(path: &Path) -> Result<Vec<u8>, manifest::Problem> {
    let bytes = if path.is_dir() {
        manifest::pack(path)?.0
    } else {
        std::fs::read(path).unwrap_or_default()
    };
    manifest::unpack(&bytes, Source::Development)?;
    Ok(bytes)
}

fn test(path: &Path, mut stories: Vec<PathBuf>) -> i32 {
    let tested = match package(path) {
        Ok(package) => package,
        Err(problem) => {
            println!("error: {problem}");
            return UNREADABLE;
        }
    };
    if stories.is_empty() {
        stories.push(path.join("tests"));
    }
    let stories = match files_of(&stories) {
        Ok(stories) => stories,
        Err(why) => {
            println!("error: {why}");
            return UNREADABLE;
        }
    };
    let compiled = match tempfile::tempdir() {
        Ok(folder) => folder,
        Err(error) => {
            println!("error: no folder to work in: {error}");
            return UNREADABLE;
        }
    };
    let wasm = Arc::new(Wasm::new(compiled.path().to_owned()));
    let mut code = 0;
    for story in stories {
        let name = story.display();
        let script = match script::read(&story) {
            Ok(script) => script,
            Err(why) => {
                println!("{name}: unreadable: {why}");
                code = UNREADABLE;
                continue;
            }
        };
        let beside = match others_of(path, &script) {
            Ok(beside) => beside,
            Err(why) => {
                println!("{name}: unreadable: {why}");
                code = UNREADABLE;
                continue;
            }
        };
        match story::run(&tested, &beside, &script, &wasm) {
            Ok(()) => println!("{name}: ok: {}", script.about),
            Err(why) => {
                println!("{name}: FAILED: {}\n    {why}", script.about);
                code = code.max(FAILED);
            }
        }
    }
    code
}

/// The other plugins a story names, from the folder `path` is in.
fn others_of(path: &Path, script: &script::Script) -> Result<Vec<Vec<u8>>, String> {
    let others = script.with.keys().map(|id| {
        let folder = path.with_file_name(id);
        if !folder.is_dir() {
            return Err(format!(
                "build {id} first: there is no {}",
                folder.display()
            ));
        }
        package(&folder).map_err(|problem| format!("{id}: {problem}"))
    });
    others.collect()
}

/// The stories at `paths`, those of a folder in the order of their names.
fn files_of(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for path in paths {
        if !path.is_dir() {
            files.push(path.clone());
            continue;
        }
        let entries = std::fs::read_dir(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let mut stories: Vec<PathBuf> = entries
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "toml")
            })
            .collect();
        stories.sort();
        files.append(&mut stories);
    }
    if files.is_empty() {
        return Err("there is no story: name .toml files, or put them in tests/".to_owned());
    }
    Ok(files)
}

fn state_of(profile: &str) -> PathBuf {
    if profile == "real" {
        AppDirs::discover().state
    } else {
        AppDirs::under(Path::new(profile)).state
    }
}

fn dev(folder: &Path, profile: &str) -> i32 {
    let state = state_of(profile);
    let mut loaded = Vec::new();
    let mut log: Option<Tail> = None;
    loop {
        match manifest::pack(folder) {
            Ok((bytes, _)) if bytes != loaded => {
                match put(&bytes, &state.join("plugins").join("development")) {
                    Ok(id) => {
                        println!("{id}: in the development folder");
                        let path = log_of(&state, &id);
                        log.get_or_insert_with(|| Tail::from_end(path));
                    }
                    Err(why) => println!("error: {why}"),
                }
                loaded = bytes;
            }
            Ok(_) => {}
            // A build writes it in parts.
            Err(problem) if log.is_none() => {
                println!("error: {problem}");
                return FAILED;
            }
            Err(_) => {}
        }
        if let Some(log) = &mut log {
            log.print();
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Writes a checked package into the development folder, under its id.
fn put(package: &[u8], development: &Path) -> Result<String, String> {
    let id = manifest::unpack(package, Source::Development)
        .map_err(|problem| problem.to_string())?
        .manifest
        .id;
    let folder = development.join(&id);
    let written = || -> Result<(), String> {
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        zip::ZipArchive::new(std::io::Cursor::new(package))
            .and_then(|mut zip| zip.extract(&folder))
            .map_err(|error| error.to_string())
    };
    written().map_err(|error| format!("cannot write {}: {error}", folder.display()))?;
    Ok(id)
}

fn log_of(state: &Path, id: &str) -> PathBuf {
    state.join("logs").join("plugins").join(format!("{id}.log"))
}

fn logs(id: &str, follow: bool, profile: &str) -> i32 {
    // It names a file.
    if !manifest::is_safe_id(id) {
        println!("error: {id:?} is not the id of a plugin");
        return UNREADABLE;
    }
    let path = log_of(&state_of(profile), id);
    if !path.is_file() && !follow {
        println!("error: {id} has no log");
        return FAILED;
    }
    let mut tail = Tail::from_end(path.clone());
    let end = end_of(&path, 200);
    if !end.is_empty() {
        println!("{end}");
    }
    if !follow {
        return 0;
    }
    loop {
        tail.print();
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// What is added to a log from now on.
struct Tail {
    path: PathBuf,
    at: u64,
}

impl Tail {
    fn from_end(path: PathBuf) -> Self {
        let at = std::fs::metadata(&path).map_or(0, |file| file.len());
        Self { path, at }
    }

    fn print(&mut self) {
        print!("{}", self.next());
    }

    fn next(&mut self) -> String {
        use std::io::{Read as _, Seek as _, SeekFrom};
        let read = |at: u64| -> std::io::Result<Vec<u8>> {
            let mut file = std::fs::File::open(&self.path)?;
            // Started over: the one before was full.
            let at = if file.metadata()?.len() < at { 0 } else { at };
            file.seek(SeekFrom::Start(at))?;
            let mut new = at.to_le_bytes().to_vec();
            file.read_to_end(&mut new)?;
            Ok(new)
        };
        let Ok(read) = read(self.at) else {
            return String::new();
        };
        let (at, new) = read.split_at(8);
        let at = u64::from_le_bytes(at.try_into().unwrap_or_default());
        self.at = at + new.len() as u64;
        String::from_utf8_lossy(new).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &[u8] =
        include_bytes!("../../tests/fixtures/plugins/parlo.sample-0.0.1.parlo-plugin");
    const PILOT: &[u8] = include_bytes!(
        "../../tests/fixtures/plugins/parlo.remote-transcription-0.0.1.parlo-plugin"
    );

    fn unpacked(package: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let id = put(package, root.path()).unwrap();
        let folder = root.path().join(id);
        (root, folder)
    }

    #[test]
    fn the_fixtures_are_valid_and_a_plugin_that_hides_a_call_is_not() {
        for package in [SAMPLE, PILOT] {
            let (_root, folder) = unpacked(package);
            let checked = check(&folder);
            assert_eq!(checked.problems, [""; 0]);
        }
        let (_root, folder) = unpacked(PILOT);
        let manifest = folder.join("parlo-plugin.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        // Without the capability, and without the setting that implies it.
        let mut kept = String::new();
        for block in text.split("\n[[") {
            if block.contains("llm:use")
                || block.contains("\"provider\"")
                || block.contains("setting =")
            {
                continue;
            }
            if !kept.is_empty() {
                kept.push_str("\n[[");
            }
            kept.push_str(block);
        }
        std::fs::write(&manifest, kept).unwrap();
        let problems = check(&folder).problems;
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("llm:use"), "{problems:?}");
    }

    #[test]
    fn a_translation_that_loses_a_name_is_a_problem() {
        let (_root, folder) = unpacked(SAMPLE);
        let i18n = r#"{"Clicks on this message: {count}": "Cliques: {conta}"}"#;
        std::fs::write(folder.join("i18n/pt-BR.json"), i18n).unwrap();
        let problems = check(&folder).problems;
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("pt-BR"), "{problems:?}");
    }

    #[test]
    fn a_log_is_printed_as_it_grows_and_from_its_start_when_it_started_over() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.log");
        std::fs::write(&path, "old\n").unwrap();
        let mut tail = Tail::from_end(path.clone());
        assert_eq!(tail.next(), "");
        std::fs::write(&path, "old\nnew\n").unwrap();
        assert_eq!(tail.next(), "new\n");
        std::fs::write(&path, "1\n").unwrap();
        assert_eq!(tail.next(), "1\n");
        assert_eq!(end_of(&path, 5), "1");
    }

    #[test]
    fn other_command_lines_are_left_alone() {
        intercept(&["parlo".into()]);
        intercept(&["parlo".into(), "--verbose".into(), "plugin".into()]);
        assert!(Cli::try_parse_from(["validate", "folder"]).is_ok());
        assert!(
            Cli::try_parse_from(["dev", "folder"]).is_err(),
            "no profile"
        );
    }
}
