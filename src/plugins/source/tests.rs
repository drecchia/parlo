use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::json;

use super::*;

type Files = Arc<Mutex<BTreeMap<String, (u16, Vec<u8>)>>>;

/// GitHub's file server, on this computer: it has what a test publishes, and
/// remembers what it was asked.
pub(crate) struct GitHub {
    pub base: String,
    files: Files,
    asked: Arc<Mutex<Vec<String>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl GitHub {
    pub fn new() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let github = Self {
            base: format!("http://{}", listener.local_addr().unwrap()),
            files: Arc::default(),
            asked: Arc::default(),
        };
        let (files, asked) = (Arc::clone(&github.files), Arc::clone(&github.asked));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = answer(stream, &files, &asked);
            }
        });
        github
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

    /// Publishes a package in a folder, with its index.
    pub fn publish(&self, folder: &str, package: &[u8], key: Option<&Ed25519KeyPair>) {
        let mut index = index_of(package);
        if let Some(key) = key {
            let read = Index::read(index.to_string().as_bytes()).unwrap();
            index["key"] = hex(key.public_key().as_ref()).into();
            index["signature"] = hex(key.sign(&read.signed_bytes()).as_ref()).into();
        }
        self.publish_as(folder, &index, package);
    }

    pub fn publish_as(&self, folder: &str, index: &Value, package: &[u8]) {
        let file = index["file"].as_str().unwrap();
        self.put(&format!("{folder}/{file}"), 200, package.to_vec());
        let index = index.to_string().into_bytes();
        self.put(&format!("{folder}/{INDEX}"), 200, index);
    }
}

fn answer(stream: TcpStream, files: &Files, asked: &Mutex<Vec<String>>) -> std::io::Result<()> {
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

/// What `package.py` writes beside a package.
fn index_of(package: &[u8]) -> Value {
    let manifest = manifest::unpack(package, Source::Development)
        .unwrap()
        .manifest;
    json!({
        "format": 1,
        "id": manifest.id,
        "name": manifest.name,
        "version": manifest.version,
        "api": manifest.api,
        "file": format!("{}-{}.parlo-plugin", manifest.id, manifest.version),
        "size": package.len(),
        "sha256": manifest::sha256(package),
    })
}

const ID: &str = "acme.notes";
const WASM: &[u8] = b"\0asm\x0d\0\x01\0";
const DIST: &str = "ada/notes/HEAD/dist";

fn notes(version: &str) -> Vec<u8> {
    packed(ID, version, "", WASM)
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

fn fetch(github: &GitHub) -> Result<Candidate, Trouble> {
    Repositories::at(github.base.clone()).fetch(&home())
}

/// Looks for a newer one than 1.0.0, installed from `dist`.
fn ask() -> Ask {
    Ask {
        id: ID.into(),
        place: home().built(),
        installed: Version::new(1, 0, 0),
        key: None,
        avoided: None,
        etag: None,
    }
}

fn look(github: &GitHub, ask: &Ask) -> Result<Found, Trouble> {
    Repositories::at(github.base.clone()).look(ask)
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
    let answer = Repositories::at(base.clone()).get(&base, None, MAX_INDEX, within);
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
            "https://github.com/ada/notes/blob/main/dist/parlo-plugin.json",
            "/ada/notes/main/dist/x",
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
    let folder = "https://github.com/ada/notes/tree/HEAD/dist";
    assert_eq!(home().built().link(), folder);
    assert_eq!(place(folder), home().built());
}

#[test]
fn a_plugin_is_found_in_its_folder_or_in_the_dist_of_it() {
    let github = GitHub::new();
    assert_eq!(fetch(&github).unwrap_err(), Trouble::Nothing);
    github.publish(DIST, &notes("1.0.0"), None);
    github.asked();
    let candidate = fetch(&github).unwrap();
    assert_eq!(
        candidate.origin,
        super::super::install::registry::Origin::GitHub(home().built())
    );
    assert_eq!(candidate.key, None);
    assert_eq!(
        github.asked(),
        [
            "/ada/notes/HEAD/parlo-plugin.json",
            "/ada/notes/HEAD/dist/parlo-plugin.json",
            "/ada/notes/HEAD/dist/acme.notes-1.0.0.parlo-plugin",
        ]
    );
    github.publish("ada/notes/HEAD", &notes("2.0.0"), None);
    let candidate = fetch(&github).unwrap();
    assert_eq!(candidate.package.manifest.version, Version::new(2, 0, 0));
}

#[test]
fn a_package_is_the_one_its_index_says_or_none() {
    let package = notes("1.0.0");
    let wrong = |change: &dyn Fn(&mut Value)| {
        let github = GitHub::new();
        let mut index = index_of(&package);
        change(&mut index);
        github.publish_as(DIST, &index, &package);
        fetch(&github).unwrap_err()
    };
    // As when GitHub still has one of the two from before.
    for size in [package.len() - 1, package.len() + 1] {
        assert_eq!(
            wrong(&|index| index["size"] = size.into()),
            Trouble::Changing
        );
    }
    assert_eq!(
        wrong(&|index| index["sha256"] = "0".repeat(64).into()),
        Trouble::Changing
    );
    let gone = GitHub::new();
    gone.publish(DIST, &package, None);
    gone.put(&format!("{DIST}/{ID}-1.0.0.parlo-plugin"), 404, Vec::new());
    assert_eq!(fetch(&gone).unwrap_err(), Trouble::Changing);

    for (key, value) in [
        ("id", json!("acme.other")),
        ("version", json!("1.0.1")),
        ("api", json!("0.0.0")),
        ("size", json!(0)),
        ("size", json!(manifest::MAX_ARCHIVE + 1)),
        ("sha256", json!("0".repeat(63))),
        ("format", json!("1")),
        ("key", json!("0".repeat(64))),
        ("signature", json!("0".repeat(128))),
    ] {
        let why = wrong(&|index| index[key] = value.clone());
        assert_eq!(why, Trouble::Damaged, "{key} = {value}");
    }
    for file in [
        "../notes.parlo-plugin",
        "a/b.parlo-plugin",
        "a\\b.parlo-plugin",
        ".parlo-plugin",
        "https://evil.example/a.parlo-plugin",
        "a%2Fb.parlo-plugin",
        "notes.zip",
    ] {
        let why = wrong(&|index| index["file"] = file.into());
        assert_eq!(why, Trouble::Damaged, "{file}");
    }
    let newer = Trouble::NewerParlo(Version::new(1, 0, 0));
    assert_eq!(wrong(&|index| index["api"] = "9.0.0".into()), newer);
    assert_eq!(wrong(&|index| index["format"] = 2.into()), newer);
}

#[test]
fn an_official_id_never_comes_from_github() {
    let github = GitHub::new();
    let package = packed("parlo.notes", "1.0.0", "", WASM);
    github.publish(DIST, &package, None);
    let Err(Trouble::Package(why)) = fetch(&github) else {
        panic!("it was taken");
    };
    assert!(why.contains("come with Parlo"), "{why}");
}

#[test]
fn an_answer_larger_than_it_may_be_is_not_read_to_its_end() {
    let github = GitHub::new();
    let index = format!("{DIST}/{INDEX}");
    github.put(&index, 200, vec![b' '; MAX_INDEX as usize + 1]);
    assert_eq!(fetch(&github).unwrap_err(), Trouble::Damaged);
}

#[test]
fn a_redirect_is_not_followed_and_no_answer_says_so() {
    let github = GitHub::new();
    let index = format!("{DIST}/{INDEX}");
    github.put(&index, 302, Vec::new());
    assert_eq!(fetch(&github).unwrap_err(), Trouble::Nothing);
    assert!(!github.asked().contains(&"/elsewhere".to_owned()));
    for status in [429, 500, 503] {
        github.put(&index, status, Vec::new());
        assert_eq!(fetch(&github).unwrap_err(), Trouble::NoAnswer, "{status}");
    }
    let nobody = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}", nobody.local_addr().unwrap());
    drop(nobody);
    let offline = Repositories::at(base).fetch(&home());
    assert_eq!(offline.unwrap_err(), Trouble::NoAnswer);
}

#[test]
fn whoever_signs_once_has_to_sign_every_version() {
    let github = GitHub::new();
    let (ada, eve) = (author(), author());
    let key = hex(ada.public_key().as_ref());
    let known = Ask {
        key: Some(key.clone()),
        ..ask()
    };
    let refused = Trouble::NotTheAuthor(Version::new(1, 1, 0));

    github.publish(DIST, &notes("1.1.0"), Some(&ada));
    assert_eq!(fetch(&github).unwrap().key, Some(key.clone()));
    // Also from an author who begins to sign.
    for ask in [&known, &ask()] {
        let Ok(Found::Fetched { candidate, .. }) = look(&github, ask) else {
            panic!("a good signature is refused");
        };
        assert_eq!(candidate.key, Some(key.clone()));
    }
    for other in [None, Some(&eve)] {
        github.publish(DIST, &notes("1.1.0"), other);
        assert_eq!(look(&github, &known).unwrap_err(), refused);
    }

    // The author's signature of another version, of another plugin, and one
    // that is none.
    let signed_for = |id: &str, version: &str| {
        let package = packed(id, version, "", WASM);
        let mut index = Index::read(index_of(&package).to_string().as_bytes()).unwrap();
        index.sha256 = manifest::sha256(&notes("1.1.0"));
        hex(ada.sign(&index.signed_bytes()).as_ref())
    };
    for signature in [
        signed_for(ID, "1.0.0"),
        signed_for("acme.other", "1.1.0"),
        "0".repeat(128),
        "none".into(),
    ] {
        let mut index = index_of(&notes("1.1.0"));
        index["key"] = key.clone().into();
        index["signature"] = signature.into();
        github.publish_as(DIST, &index, &notes("1.1.0"));
        github.asked();
        assert_eq!(look(&github, &known).unwrap_err(), refused);
        assert_eq!(look(&github, &ask()).unwrap_err(), refused);
        assert_eq!(github.asked().len(), 2, "the package is not fetched");
        assert_eq!(fetch(&github).unwrap_err(), Trouble::BadSignature);
    }
}

#[test]
fn only_a_newer_version_is_taken_and_a_seen_index_is_not_read_again() {
    let github = GitHub::new();
    let is_newer = |published: &str, installed: &str| {
        github.publish(DIST, &notes(published), None);
        let ask = Ask {
            installed: Version::parse(installed).unwrap(),
            ..ask()
        };
        match look(&github, &ask).unwrap() {
            Found::Fetched { candidate, .. } => {
                let version = &candidate.package.manifest.version;
                assert_eq!(version.to_string(), published);
                true
            }
            Found::Current { .. } => false,
            other => panic!("{other:?}"),
        }
    };
    assert!(is_newer("1.10.0", "1.9.0"));
    assert!(is_newer("2.0.0-beta.2", "2.0.0-beta.1"));
    assert!(is_newer("2.0.0", "2.0.0-beta.1"));
    for (published, installed) in [
        ("1.0.0", "1.0.0"),
        ("1.0.0+2", "1.0.0+1"),
        ("0.9.0", "1.0.0"),
        ("2.0.0-beta.1", "1.0.0"),
    ] {
        assert!(!is_newer(published, installed), "{published} {installed}");
    }

    github.publish(DIST, &notes("1.1.0"), None);
    let avoided = Ask {
        avoided: Some(Version::new(1, 1, 0)),
        ..ask()
    };
    github.asked();
    let Found::Current { etag } = look(&github, &avoided).unwrap() else {
        panic!("a version that did not work is taken again");
    };
    assert_eq!(github.asked().len(), 1);
    let seen = Ask { etag, ..ask() };
    assert!(matches!(look(&github, &seen), Ok(Found::Unchanged)));

    let other = Ask {
        id: "acme.other".into(),
        ..ask()
    };
    assert_eq!(look(&github, &other).unwrap_err(), Trouble::Another);
}

#[test]
fn an_author_makes_a_key_and_signs_with_it() {
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str| folder.path().join(name);
    let public = make_key(&file("key")).unwrap();
    let private = std::fs::read_to_string(file("key")).unwrap();
    assert!(!private.contains(&public));
    assert!(make_key(&file("key")).unwrap_err().contains("not replaced"));
    assert_eq!(std::fs::read_to_string(file("key")).unwrap(), private);

    let package = notes("1.0.0");
    let name = format!("{ID}-1.0.0.parlo-plugin");
    std::fs::write(file(&name), &package).unwrap();
    let mut index = index_of(&package);
    index["later"] = "kept".into();
    std::fs::write(file(INDEX), index.to_string()).unwrap();
    let signed = sign(&file(INDEX), &file("key")).unwrap();
    assert_eq!((signed.id.as_str(), &signed.key), (ID, &public));

    let github = GitHub::new();
    let publish = || {
        let index: Value = serde_json::from_slice(&std::fs::read(file(INDEX)).unwrap()).unwrap();
        assert_eq!(index["later"], "kept");
        github.publish_as(DIST, &index, &package);
        fetch(&github).unwrap().key
    };
    assert_eq!(publish(), Some(public));
    // Another key takes the place of the first.
    let other = make_key(&file("other")).unwrap();
    sign(&file(INDEX), &file("other")).unwrap();
    assert_eq!(publish(), Some(other));

    let before = std::fs::read(file(INDEX)).unwrap();
    std::fs::write(file(&name), notes("1.0.1")).unwrap();
    let why = sign(&file(INDEX), &file("key")).unwrap_err();
    assert!(why.contains("package the plugin again"), "{why}");
    assert!(sign(&file(INDEX), &file(&name)).is_err(), "no key");
    assert_eq!(std::fs::read(file(INDEX)).unwrap(), before);
}

#[test]
fn nothing_up_to_the_newest_that_failed_is_taken() {
    let github = GitHub::new();
    let ask = Ask {
        avoided: Some(Version::new(1, 2, 0)),
        ..ask()
    };
    for (version, taken) in [("1.1.0", false), ("1.2.0", false), ("1.2.1", true)] {
        github.publish(DIST, &notes(version), None);
        let found = look(&github, &ask).unwrap();
        assert_eq!(matches!(found, Found::Fetched { .. }), taken, "{version}");
    }
}
