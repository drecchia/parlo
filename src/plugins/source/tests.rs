use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};

use std::sync::atomic::AtomicU64;

use serde_json::Value;

use super::list::Wanted;
use super::*;
use crate::plugins::manifest::Source;

type Files = Arc<Mutex<BTreeMap<String, (u16, Vec<u8>)>>>;

/// GitHub's file server, on this computer: it has what a test publishes, and
/// remembers what it was asked.
pub(crate) struct GitHub {
    pub base: String,
    /// Of the last list published here.
    pub serial: AtomicU64,
    files: Files,
    asked: Arc<Mutex<Vec<String>>>,
    /// Who asks for a path that ends so gets no answer yet.
    held: Arc<Mutex<Option<String>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl GitHub {
    pub fn new() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let github = Self {
            base: format!("http://{}", listener.local_addr().unwrap()),
            serial: AtomicU64::new(0),
            files: Arc::default(),
            asked: Arc::default(),
            held: Arc::default(),
        };
        let (files, asked) = (Arc::clone(&github.files), Arc::clone(&github.asked));
        let held = Arc::clone(&github.held);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (files, asked) = (Arc::clone(&files), Arc::clone(&asked));
                let held = Arc::clone(&held);
                std::thread::spawn(move || answer(stream, &files, &asked, &held));
            }
        });
        github
    }

    /// Keeps the answer to who asks for a path that ends so, until there is
    /// none to keep.
    pub fn hold(&self, end: Option<&str>) {
        *lock(&self.held) = end.map(str::to_owned);
    }

    /// Puts a file there; with a status other than 200, that is the answer.
    pub fn put(&self, path: &str, status: u16, body: Vec<u8>) {
        lock(&self.files).insert(format!("/{path}"), (status, body));
    }

    /// Takes everything away.
    pub fn delete(&self) {
        lock(&self.files).clear();
    }

    /// Whether there were this many requests since the last [`Self::asked`].
    pub fn has_been_asked(&self, times: usize) -> bool {
        lock(&self.asked).len() >= times
    }

    /// The paths asked for since the last time.
    pub fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.asked))
    }
}

fn answer(
    stream: TcpStream,
    files: &Files,
    asked: &Mutex<Vec<String>>,
    held: &Mutex<Option<String>>,
) -> std::io::Result<()> {
    let mut lines = BufReader::new(stream.try_clone()?).lines();
    let request = lines.next().transpose()?.unwrap_or_default();
    let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
    let mut known = None;
    for line in lines {
        let line = line?.to_ascii_lowercase();
        if line.is_empty() {
            break;
        }
        known = known.or(line.strip_prefix("if-none-match: ").map(str::to_owned));
    }
    lock(asked).push(path.clone());
    while lock(held).as_ref().is_some_and(|end| path.ends_with(end)) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let file = lock(files).get(&path).cloned();
    let (status, body) = file.unwrap_or((404, b"404: Not Found".to_vec()));
    let etag = format!("\"{}\"", manifest::sha256(&body));
    let (status, body) = if known.as_ref() == Some(&etag) {
        (304, Vec::new())
    } else {
        (status, body)
    };
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 {status} Yes\r\nETag: {etag}\r\nLocation: /elsewhere\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(&body)
}

/// A package around this component, or around none that runs.
pub(crate) fn packed(id: &str, version: &str, rest: &str, wasm: &[u8]) -> Vec<u8> {
    let manifest = format!(
        "manifest = 1\nid = \"{id}\"\nname = \"Notes\"\nversion = \"{version}\"\n\
         description = \"Takes notes\"\nlicense = \"MIT\"\napi = \"0.1.0\"\n{rest}"
    );
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, content) in [
        ("parlo-plugin.toml", manifest.as_bytes()),
        ("plugin.wasm", wasm),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(content).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// The package with what `change` makes of each of its files, by their names.
pub(crate) fn rewritten(package: &[u8], change: impl Fn(&str, Vec<u8>) -> Vec<u8>) -> Vec<u8> {
    let mut old = zip::ZipArchive::new(std::io::Cursor::new(package)).unwrap();
    let mut new = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for at in 0..old.len() {
        let mut file = old.by_index(at).unwrap();
        let name = file.name().unwrap().into_owned();
        let mut content = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut content).unwrap();
        let content = change(&name, content);
        let options = zip::write::SimpleFileOptions::default();
        new.start_file(name, options).unwrap();
        new.write_all(&content).unwrap();
    }
    new.finish().unwrap().into_inner()
}

/// The API before the freeze.
pub(crate) const CANDIDATE: &str = "0.0.1";

/// The package as if it had been built for one version of the API in place of
/// another. Both are as long, so nothing in the component moves.
pub(crate) fn built_for(package: &[u8], from: &str, to: &str) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    rewritten(package, |name, mut content| {
        let versions: Vec<String> = match name {
            "parlo-plugin.toml" => vec![format!("api = \"{from}\"")],
            "plugin.wasm" => ["host", "media", "store", "llm", "ui"]
                .map(|interface| format!("parlo:plugin/{interface}@{from}"))
                .into(),
            _ => Vec::new(),
        };
        for old in versions {
            let new = old.replace(from, to);
            for at in 0..content.len().saturating_sub(old.len() - 1) {
                if content[at..].starts_with(old.as_bytes()) {
                    content[at..at + old.len()].copy_from_slice(new.as_bytes());
                }
            }
        }
        content
    })
}

/// Has the installed plugins whose ids `which` takes be of the API before the
/// freeze, as an earlier Parlo left them in its folder.
pub(crate) fn age(plugins: &std::path::Path, which: impl Fn(&str) -> bool) {
    let list = plugins.join("installed.json");
    let mut installed: Value = serde_json::from_slice(&std::fs::read(&list).unwrap()).unwrap();
    let entries = installed["plugins"].as_array_mut().unwrap().iter_mut();
    for entry in entries.filter(|entry| which(entry["id"].as_str().unwrap())) {
        let folder = plugins.join("packages").join(entry["id"].as_str().unwrap());
        let path = |sha256: &str| folder.join(format!("{sha256}.parlo-plugin"));
        let now = path(entry["sha256"].as_str().unwrap());
        let old = built_for(
            &std::fs::read(&now).unwrap(),
            &manifest::API.to_string(),
            CANDIDATE,
        );
        let refused = manifest::unpack(&old, Source::Development).unwrap_err();
        assert!(refused.outdated, "{refused}");
        let sha256 = manifest::sha256(&old);
        std::fs::write(path(&sha256), old).unwrap();
        std::fs::remove_file(now).unwrap();
        entry["sha256"] = sha256.into();
    }
    std::fs::write(list, installed.to_string()).unwrap();
}

pub(crate) fn author() -> Ed25519KeyPair {
    let seed: [u8; 32] = ring::rand::generate(&ring::rand::SystemRandom::new())
        .unwrap()
        .expose();
    Ed25519KeyPair::from_seed_unchecked(&seed).unwrap()
}

fn place(text: &str) -> Place {
    Place::parse(text).unwrap()
}

fn home() -> Place {
    place("https://github.com/ada/notes")
}

#[test]
fn a_file_that_comes_a_byte_at_a_time_is_given_up() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let head = b"HTTP/1.1 200 Yes\r\nContent-Length: 60000\r\n\r\n";
            let mut sent = stream.write_all(head);
            // Each within the limit of one read.
            while sent.is_ok() {
                std::thread::sleep(Duration::from_millis(50));
                sent = stream.write_all(b" ");
            }
        }
    });
    let began = Instant::now();
    let within = Duration::from_millis(500);
    let answer = Repositories::at(base.clone()).get(&base, None, 64 * 1024, within);
    assert!(matches!(answer, Err(Trouble::NoAnswer)));
    assert!(began.elapsed() < Duration::from_secs(10));
}

#[test]
fn every_form_of_an_address_names_its_folder() {
    let raw = |text| place(text).file("", "x");
    for (text, path) in [
        ("https://github.com/ada/notes", "/ada/notes/HEAD/x"),
        (" https://github.com/ada/notes/ ", "/ada/notes/HEAD/x"),
        ("https://github.com/ada/notes.git", "/ada/notes/HEAD/x"),
        ("github.com/ada/my.notes", "/ada/my.notes/HEAD/x"),
        (
            "https://www.github.com/ada/notes?tab=readme#a",
            "/ada/notes/HEAD/x",
        ),
        (
            "https://github.com/ada/notes/tree/v1.2",
            "/ada/notes/v1.2/x",
        ),
        (
            "https://github.com/ada/notes/tree/main/plugins/my%20notes/",
            "/ada/notes/main/plugins/my%20notes/x",
        ),
        (
            "https://github.com/ada/notes/blob/main/shelf/parlo-plugins.json",
            "/ada/notes/main/shelf/x",
        ),
        (
            "https://github.com/ada/notes/tree/a%23b/c%3Fd",
            "/ada/notes/a%23b/c%3Fd/x",
        ),
    ] {
        assert_eq!(raw(text), path, "{text}");
    }
    for text in [
        "",
        "notes",
        "ada/notes",
        "https://github.com/ada",
        "http://github.com/ada/notes",
        "https://gitlab.com/ada/notes",
        "https://github.com.evil.example/ada/notes",
        "https://evil.example/github.com/ada/notes",
        "https://ada@github.com/ada/notes",
        "https://github.com/ada/notes/issues/1",
        "https://github.com/ada/notes/tree",
        "https://github.com/ada/notes/blob/main/src/lib.rs",
        "https://github.com/ada/../notes",
        "https://github.com/ada/notes/tree/main/../../other",
        "https://github.com/ada/notes/tree/main/%2e%2e/other",
        "https://github.com/ada/notes/tree/main/a%2Fb",
        "https://github.com/ada/notes/tree/main/a%0Ab",
        "https://github.com/ada/notes/tree/main/%zz",
        "https://github.com/a:b/notes",
        "https://github.com/ada/.git",
        "https://github.com/ada/..git",
        "https://github.com/ada/...git",
        "https://github.com/ada/...git/tree/main/dist",
    ] {
        assert_eq!(Place::parse(text), Err(Trouble::NoAddress), "{text}");
    }
    // What a fork or a pull request holds answers under the owner's name.
    for reference in [
        "0123456789abcdef0123456789abcdef01234567",
        "0123456789ABCDEF0123456789ABCDEF01234567",
        "0123456",
        "refs/pull/1/head",
        "pull/1/head",
        "main~1",
        "main%5E",
    ] {
        let text = format!("https://github.com/ada/notes/tree/{reference}/dist");
        assert_eq!(Place::parse(&text), Err(Trouble::NoBranch), "{text}");
    }
    let place_of = |text: &str| place(text).name();
    assert_eq!(
        place_of("https://github.com/ada/notes"),
        "github.com/ada/notes"
    );
    assert_eq!(
        place_of("https://github.com/ada/notes/tree/eve/a%20b"),
        "github.com/ada/notes/tree/eve/a%20b"
    );
    assert_eq!(home(), place("https://github.com/Ada/Notes"));
    assert_eq!(home().link(), "https://github.com/ada/notes");
}

#[test]
fn a_redirect_is_not_followed_and_no_answer_says_so() {
    let github = GitHub::new();
    let list = |base: &str| {
        let list = Repositories::at(base.to_owned()).list(&Wanted::new(home()));
        list.unwrap_err()
    };
    let index = "ada/notes/HEAD/parlo-plugins.json";
    assert_eq!(list(&github.base), Trouble::Nothing);
    github.put(index, 302, Vec::new());
    assert_eq!(list(&github.base), Trouble::NoAnswer);
    assert!(!github.asked().contains(&"/elsewhere".to_owned()));
    for status in [403, 429, 500, 503] {
        github.put(index, status, Vec::new());
        assert_eq!(list(&github.base), Trouble::NoAnswer, "{status}");
    }
    let nobody = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}", nobody.local_addr().unwrap());
    drop(nobody);
    assert_eq!(list(&base), Trouble::NoAnswer);
}

#[test]
fn a_key_is_made_once_and_never_shown() {
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str| folder.path().join(name);
    let public = make_key(&file("key")).unwrap();
    let private = std::fs::read_to_string(file("key")).unwrap();
    assert!(!private.contains(&public));
    assert!(make_key(&file("key")).unwrap_err().contains("not replaced"));
    assert_eq!(std::fs::read_to_string(file("key")).unwrap(), private);
}
