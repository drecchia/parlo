use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use super::super::tests::{GitHub, author, packed};
use super::*;
use crate::plugins::install::registry::Origin;

const WASM: &[u8] = b"\0asm\x0d\0\x01\0";
const HERE: &str = "ada/shelf/HEAD";

/// What a tool writes of these packages, the plugins in the order of their
/// first one.
pub(crate) fn index_of(serial: u64, packages: &[&[u8]]) -> Value {
    let mut plugins: Vec<Value> = Vec::new();
    for package in packages {
        let manifest = manifest::unpack(package, Source::Development)
            .unwrap()
            .manifest;
        let release = json!({
            "version": manifest.version,
            "api": manifest.api,
            "file": format!("dist/{}-{}.parlo-plugin", manifest.id, manifest.version),
            "size": package.len(),
            "sha256": manifest::sha256(package),
        });
        match plugins.iter_mut().find(|known| known["id"] == manifest.id) {
            Some(known) => known["versions"].as_array_mut().unwrap().push(release),
            None => plugins.push(json!({
                "id": manifest.id,
                "name": manifest.name,
                "description": manifest.description,
                "versions": [release],
            })),
        }
    }
    json!({"format": 1, "name": "A shelf", "serial": serial, "plugins": plugins})
}

pub(crate) fn public(key: &Ed25519KeyPair) -> String {
    hex(key.public_key().as_ref())
}

fn signature_of(index: &[u8], key: &Ed25519KeyPair) -> Vec<u8> {
    let signature = hex(key.sign(&signed_bytes(index)).as_ref());
    json!({"key": public(key), "signature": signature})
        .to_string()
        .into_bytes()
}

impl GitHub {
    /// Publishes a repository of one plugin in one version, newer than what was
    /// there.
    pub(crate) fn publish(&self, folder: &str, package: &[u8], key: Option<&Ed25519KeyPair>) {
        let serial = self.serial.fetch_add(1, Ordering::Relaxed) + 1;
        self.publish_list(folder, serial, &[package], key);
    }

    /// Publishes packages in a folder, with their index and its signature.
    pub(crate) fn publish_list(
        &self,
        folder: &str,
        serial: u64,
        packages: &[&[u8]],
        key: Option<&Ed25519KeyPair>,
    ) {
        let index = index_of(serial, packages);
        self.publish_index(folder, &index, key);
        let files = index["plugins"].as_array().unwrap().iter();
        let files = files.flat_map(|plugin| plugin["versions"].as_array().unwrap());
        for file in files {
            let package = packages
                .iter()
                .find(|package| manifest::sha256(package) == file["sha256"]);
            let file = file["file"].as_str().unwrap();
            self.put(&format!("{folder}/{file}"), 200, package.unwrap().to_vec());
        }
    }

    pub(crate) fn publish_index(&self, folder: &str, index: &Value, key: Option<&Ed25519KeyPair>) {
        let index = index.to_string().into_bytes();
        match key {
            Some(key) => self.put(
                &format!("{folder}/{SIGNATURE}"),
                200,
                signature_of(&index, key),
            ),
            None => self.put(&format!("{folder}/{SIGNATURE}"), 404, Vec::new()),
        }
        self.put(&format!("{folder}/{LIST}"), 200, index);
    }
}

fn notes(version: &str) -> Vec<u8> {
    packed("acme.notes", version, "", WASM)
}

fn read(index: &Value) -> Result<List, Trouble> {
    List::read(index.to_string().as_bytes(), None, Whose::Any(None))
}

fn shelf() -> Wanted {
    Wanted::new(Place::parse("https://github.com/ada/shelf").unwrap())
}

fn ask(installed: &str) -> Ask {
    Ask {
        id: "acme.notes".into(),
        place: shelf().place,
        installed: Version::parse(installed).unwrap(),
        avoided: None,
        etag: None,
    }
}

#[test]
fn what_breaks_the_format_refuses_the_index_whole() {
    let whole = index_of(1, &[&notes("1.0.0"), &notes("1.1.0")]);
    assert_eq!(read(&whole).unwrap().plugins.len(), 1);

    let with = |change: &dyn Fn(&mut Value)| {
        let mut index = whole.clone();
        change(&mut index);
        read(&index).err()
    };
    let in_plugin =
        |name: &str, value: Value| with(&|index| index["plugins"][0][name] = value.clone());
    let in_version = |name: &str, value: Value| {
        with(&|index| index["plugins"][0]["versions"][0][name] = value.clone())
    };
    // A later Parlo may say more.
    assert_eq!(with(&|index| index["later"] = json!({"a": 1})), None);
    assert_eq!(in_plugin("later", json!([1])), None);
    assert_eq!(in_version("later", json!(true)), None);
    assert_eq!(
        with(&|index| index["format"] = 2.into()),
        Some(Trouble::NewerList)
    );

    let long = |length: usize| Value::from("x".repeat(length));
    let same_file = |index: &mut Value| {
        let file = index["plugins"][0]["versions"][1]["file"].clone();
        index["plugins"][0]["versions"][0]["file"] = file;
    };
    for (what, refused) in [
        ("format 0", with(&|index| index["format"] = 0.into())),
        ("no serial", with(&|index| index["serial"] = Value::Null)),
        (
            "a serial below 0",
            with(&|index| index["serial"] = (-1).into()),
        ),
        ("no name", with(&|index| index["name"] = "".into())),
        ("a long name", with(&|index| index["name"] = long(61))),
        (
            "a name that forges a line",
            with(&|index| index["name"] = "A\nParlo's own plugins.".into()),
        ),
        ("no plugins", with(&|index| index["plugins"] = Value::Null)),
        (
            "too many plugins",
            with(&|index| {
                let one = index["plugins"][0].clone();
                let many = (0..=MAX_PLUGINS).map(|n| {
                    let mut one = one.clone();
                    one["id"] = format!("acme.n{n}").into();
                    one["versions"] = json!([one["versions"][0]]);
                    one["versions"][0]["file"] = format!("n{n}.parlo-plugin").into();
                    one
                });
                index["plugins"] = many.collect::<Vec<_>>().into();
            }),
        ),
        (
            "a plugin twice",
            with(&|index| {
                let one = index["plugins"][0].clone();
                index["plugins"].as_array_mut().unwrap().push(one);
            }),
        ),
        ("an id that is a path", in_plugin("id", "../evil".into())),
        ("a device", in_plugin("id", "con.notes".into())),
        ("a long name", in_plugin("name", long(61))),
        ("hidden text", in_plugin("name", "a\u{202e}b".into())),
        ("a long description", in_plugin("description", long(301))),
        ("no description", in_plugin("description", Value::Null)),
        (
            "a long translation",
            in_plugin("i18n", json!({"de": {"name": "x".repeat(61)}})),
        ),
        (
            "a translation with two lines",
            in_plugin("i18n", json!({"de": {"description": "a\nb"}})),
        ),
        ("a large icon", in_plugin("icon", long(MAX_ICON + 1))),
        ("no version", in_plugin("versions", json!([]))),
        (
            "a version twice",
            in_version("version", "1.1.0+other".into()),
        ),
        ("no version at all", in_version("version", "one".into())),
        ("no api", in_version("api", "x".into())),
        (
            "another address",
            in_version("file", "//evil/b.parlo-plugin".into()),
        ),
        ("another kind", in_version("file", "a.exe".into())),
        (
            "the folder above",
            in_version("file", "dist/../../b/a.parlo-plugin".into()),
        ),
        ("a drive", in_version("file", "C:/a.parlo-plugin".into())),
        ("a root", in_version("file", "/a.parlo-plugin".into())),
        (
            "a folder of Windows",
            in_version("file", "a\\b.parlo-plugin".into()),
        ),
        (
            "a question",
            in_version("file", "dist/a.parlo-plugin?b.parlo-plugin".into()),
        ),
        ("one file for two", with(&same_file)),
        ("no size", in_version("size", 0.into())),
        (
            "a large package",
            in_version("size", (manifest::MAX_ARCHIVE + 1).into()),
        ),
        ("a short hash", in_version("sha256", "00".into())),
        (
            "too many needs",
            in_version("needs", vec!["option:a"; MAX_NEEDS + 1].into()),
        ),
        ("a long need", in_version("needs", json!(["x".repeat(101)]))),
    ] {
        assert_eq!(refused, Some(Trouble::Damaged), "{what}");
    }

    let github = GitHub::new();
    let mut index = whole.clone();
    index["later"] = long(MAX_LIST as usize);
    github.publish_index(HERE, &index, None);
    let list = Repositories::at(github.base.clone()).list(&shelf());
    assert_eq!(list.unwrap_err(), Trouble::Damaged, "too large");
}

#[test]
fn ids_of_parlo_are_refused_from_any_place_but_the_signed_official_one() {
    let package = packed("parlo.notes", "1.0.0", "", WASM);
    let (ours, reserve, eve) = (author(), author(), author());
    let github = GitHub::new();
    let keys = vec![public(&ours), public(&reserve)];
    let repositories = Repositories::at(github.base.clone()).official_by(keys);
    let official = Wanted::new(Place::official());
    let at = "drecchia/parlo-plugins/HEAD";

    for key in [&ours, &reserve] {
        github.publish_list(at, 1, &[&package], Some(key));
        let fresh = repositories.list(&official).unwrap().unwrap();
        assert_eq!(fresh.list.standing, Standing::Official);
        let candidate = repositories
            .fetch_listed(&official, &fresh.list, "parlo.notes")
            .unwrap();
        assert_eq!(candidate.origin, Origin::Official);
    }

    for (key, why) in [
        (None, Trouble::Unsigned),
        (Some(&eve), Trouble::BadSignature),
    ] {
        github.publish_list(at, 2, &[&package], key);
        let refused = repositories.list(&official).unwrap_err();
        assert_eq!(refused, why);
    }
    // The signature is right, and the index another one already.
    github.publish_list(at, 2, &[&package], Some(&ours));
    github.put(
        &format!("{at}/{LIST}"),
        200,
        index_of(3, &[&package]).to_string().into_bytes(),
    );
    let refused = repositories.list(&official).unwrap_err();
    assert_eq!(refused, Trouble::Changing);

    // With no key in this Parlo, nothing is official.
    github.publish_list(at, 3, &[&package], Some(&ours));
    let none = Repositories::at(github.base.clone());
    assert_eq!(none.list(&official).unwrap_err(), Trouble::BadSignature);

    // Parlo's own key makes no other place official, nor another branch there.
    for (place, folder) in [
        (
            "https://github.com/eve/parlo-plugins",
            "eve/parlo-plugins/HEAD",
        ),
        (
            "https://github.com/drecchia/parlo-plugins/tree/main",
            "drecchia/parlo-plugins/main",
        ),
    ] {
        for key in [None, Some(&eve), Some(&ours)] {
            github.publish_list(folder, 1, &[&package], key);
            let wanted = Wanted::new(Place::parse(place).unwrap());
            let refused = repositories.list(&wanted).unwrap_err();
            assert_eq!(refused, Trouble::OfficialIds, "{place}");
        }
    }
    // Nor does a list that got past that: the package says it again.
    let list = List::parse(
        index_of(1, &[&package]).to_string().as_bytes(),
        Standing::Nobody,
    )
    .unwrap();
    let wanted = Wanted::new(Place::parse("https://github.com/eve/parlo-plugins").unwrap());
    let refused = repositories.fetch_listed(&wanted, &list, "parlo.notes");
    assert!(matches!(refused, Err(Trouble::Package(_))), "{refused:?}");
}

#[test]
fn only_the_owners_keys_sign_the_official_list() {
    let keys = super::super::OFFICIAL_KEYS.map(str::to_owned);
    assert_ne!(keys[0], keys[1]);
    for key in &keys {
        assert!(unhex::<32>(key).is_some(), "{key}");
    }
    let eve = author();
    let list = index_of(1, &[&packed("parlo.notes", "1.0.0", "", WASM)]).to_string();
    let signature = eve.sign(&signed_bytes(list.as_bytes()));
    let signature: String = signature
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let read = |key: &str| {
        let signed = json!({"key": key, "signature": signature}).to_string();
        List::read(
            list.as_bytes(),
            Some(signed.as_bytes()),
            Whose::Official(&keys),
        )
    };
    assert_eq!(read(&public(&eve)).unwrap_err(), Trouble::BadSignature);
    // Nor does it help to name one of them.
    for key in &keys {
        assert!(read(key).is_err(), "{key}");
    }
    let unsigned = List::read(list.as_bytes(), None, Whose::Official(&keys));
    assert_eq!(unsigned.unwrap_err(), Trouble::Unsigned);
}

#[test]
fn a_list_that_was_signed_once_is_always_signed_by_the_same() {
    let (ada, eve) = (author(), author());
    let github = GitHub::new();
    let repositories = Repositories::at(github.base.clone());
    let known = Wanted {
        key: Some(public(&ada)),
        ..shelf()
    };
    let one = notes("1.0.0");
    github.publish_list(HERE, 1, &[&one], None);
    let fresh = repositories.list(&shelf()).unwrap().unwrap();
    assert_eq!(fresh.list.standing, Standing::Nobody);
    assert_eq!(
        repositories.list(&known).unwrap_err(),
        Trouble::AnotherSigner
    );
    github.publish_list(HERE, 1, &[&one], Some(&eve));
    assert_eq!(
        repositories.list(&known).unwrap_err(),
        Trouble::AnotherSigner
    );
    github.publish_list(HERE, 1, &[&one], Some(&ada));
    for wanted in [&known, &shelf()] {
        let fresh = repositories.list(wanted).unwrap().unwrap();
        assert_eq!(fresh.list.standing, Standing::Signed(public(&ada)));
        let candidate = repositories.fetch_listed(wanted, &fresh.list, "acme.notes");
        assert_eq!(candidate.unwrap().key, Some(public(&ada)));
    }
    // What is no signature is not the same as none.
    let none = json!({"key": "ada", "signature": "trust me"}).to_string();
    for body in [b"{".to_vec(), none.into_bytes(), vec![b' '; 2000]] {
        github.put(&format!("{HERE}/{SIGNATURE}"), 200, body);
        let refused = repositories.list(&shelf()).unwrap_err();
        assert_eq!(refused, Trouble::BadSignature);
    }
    // Only one of the two files is new.
    github.publish_list(HERE, 1, &[&one], Some(&ada));
    let newer = index_of(2, &[&one]).to_string().into_bytes();
    github.put(&format!("{HERE}/{LIST}"), 200, newer);
    for wanted in [&known, &shelf()] {
        assert_eq!(repositories.list(wanted).unwrap_err(), Trouble::Changing);
    }
}

#[test]
fn an_older_list_is_refused_and_the_same_one_is_not_read_again() {
    let github = GitHub::new();
    let repositories = Repositories::at(github.base.clone());
    github.publish_list(HERE, 11, &[&notes("1.0.0")], None);
    let at = |serial, etag| Wanted {
        serial,
        etag,
        ..shelf()
    };
    assert_eq!(
        repositories.list(&at(12, None)).unwrap_err(),
        Trouble::Older
    );
    let fresh = repositories.list(&at(11, None)).unwrap().unwrap();
    github.asked();
    let same = repositories.list(&at(11, fresh.kept.etag)).unwrap();
    assert!(same.is_none());
    // One that nobody signed may be signed meanwhile.
    assert_eq!(github.asked().len(), 2);
}

/// GitHub may have the index before its signature, and an author may begin to
/// sign: the index is the one that was read, and now it has a key.
#[test]
fn a_signature_that_comes_after_its_list_is_noticed() {
    let (ada, eve) = (author(), author());
    let github = GitHub::new();
    let repositories = Repositories::at(github.base.clone());
    let index = index_of(3, &[&notes("1.0.0")]);
    github.publish_index(HERE, &index, None);
    let fresh = repositories.list(&shelf()).unwrap().unwrap();
    assert_eq!(fresh.list.standing, Standing::Nobody);
    let again = Wanted {
        serial: 3,
        etag: fresh.kept.etag,
        ..shelf()
    };
    assert!(repositories.list(&again).unwrap().is_none());
    // Only a file that is not there is no signature.
    let signature = format!("{HERE}/{SIGNATURE}");
    for status in [302, 403, 500] {
        github.put(&signature, status, Vec::new());
        for wanted in [&again, &shelf()] {
            let refused = repositories.list(wanted).unwrap_err();
            assert_eq!(refused, Trouble::NoAnswer, "{status}");
        }
    }

    github.publish_index(HERE, &index, Some(&ada));
    let fresh = repositories.list(&again).unwrap().unwrap();
    assert_eq!(fresh.list.standing, Standing::Signed(public(&ada)));
    // From then on the same index asks for one file alone, and another key is
    // refused once the index changes.
    let known = Wanted {
        key: Some(public(&ada)),
        etag: fresh.kept.etag,
        ..again
    };
    github.asked();
    assert!(repositories.list(&known).unwrap().is_none());
    assert_eq!(github.asked().len(), 1);
    github.publish_list(HERE, 4, &[&notes("1.0.0")], Some(&eve));
    assert_eq!(
        repositories.list(&known).unwrap_err(),
        Trouble::AnotherSigner
    );
}

#[test]
fn a_serial_past_the_last_one_is_refused() {
    let whole = index_of(MAX_SERIAL, &[&notes("1.0.0")]);
    assert_eq!(read(&whole).unwrap().serial, MAX_SERIAL);
    for serial in [MAX_SERIAL + 1, u64::MAX] {
        let past = index_of(serial, &[&notes("1.0.0")]);
        assert_eq!(read(&past).unwrap_err(), Trouble::Damaged, "{serial}");
    }
}

#[test]
fn a_package_is_the_one_its_list_names_or_none() {
    let github = GitHub::new();
    let repositories = Repositories::at(github.base.clone());
    let good = notes("1.1.0");
    let publish = |index: &Value, package: Option<&[u8]>| {
        github.publish_index(HERE, index, None);
        let file = format!("{HERE}/dist/acme.notes-1.1.0.parlo-plugin");
        match package {
            Some(package) => github.put(&file, 200, package.to_vec()),
            None => github.put(&file, 404, Vec::new()),
        }
        let list = repositories.list(&shelf()).unwrap().unwrap().list;
        let installs = repositories
            .fetch_listed(&shelf(), &list, "acme.notes")
            .err();
        let updates = repositories
            .look_in(&shelf(), &list, None, &ask("1.0.0"))
            .err();
        assert_eq!(installs, updates);
        installs
    };
    let index = index_of(1, &[&good]);
    assert_eq!(publish(&index, Some(&good)), None);
    // For some minutes the list may be there without it.
    assert_eq!(publish(&index, None), Some(Trouble::Changing));

    let other = Some(Trouble::AnotherPackage);
    let mut changed = good.clone();
    *changed.last_mut().unwrap() ^= 1;
    assert_eq!(publish(&index, Some(&changed)), other);
    assert_eq!(publish(&index, Some(&good[..good.len() - 1])), other);
    assert_eq!(publish(&index, Some(&[&good[..], b"more"].concat())), other);

    // The hash is right, and the package says it is something else.
    for (what, package) in [
        ("id", packed("acme.other", "1.1.0", "", WASM)),
        ("version", notes("1.2.0")),
    ] {
        let mut index = index.clone();
        let release = &mut index["plugins"][0]["versions"][0];
        release["size"] = package.len().into();
        release["sha256"] = manifest::sha256(&package).into();
        assert_eq!(publish(&index, Some(&package)), other, "{what}");
    }
}

#[test]
fn the_newest_version_this_parlo_runs_is_the_one_offered() {
    let packages = ["1.0.0", "1.3.0", "1.1.0", "1.2.0", "2.0.0-beta.1"].map(notes);
    let packages = packages.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let mut index = index_of(1, &packages);
    let set = |index: &mut Value, at: usize, name: &str, value: Value| {
        index["plugins"][0]["versions"][at][name] = value;
    };
    let installs = |index: &Value| {
        let list = read(index).unwrap();
        list.plugins[0].installs().map(Version::to_string)
    };
    assert_eq!(installs(&index).as_deref(), Some("1.3.0"));
    set(
        &mut index,
        1,
        "needs",
        json!(["option:hook.sender@1", "option:tomorrow@1"]),
    );
    assert_eq!(installs(&index).as_deref(), Some("1.2.0"));
    set(&mut index, 3, "api", "0.9.0".into());
    assert_eq!(installs(&index).as_deref(), Some("1.1.0"));
    let here = [
        "option:hook.sender@1",
        "event:message.stored",
        "store.batch",
    ];
    set(&mut index, 2, "needs", json!(here));
    assert_eq!(installs(&index).as_deref(), Some("1.1.0"));

    let list = read(&index).unwrap();
    let update = |installed: &str, avoided: Option<&str>| {
        let ask = Ask {
            avoided: avoided.map(|avoided| Version::parse(avoided).unwrap()),
            ..ask(installed)
        };
        let release = list.plugins[0].to_update(&ask);
        release.map(|release| release.map(|release| release.version.to_string()))
    };
    assert_eq!(update("1.0.0", None), Ok(Some("1.1.0".into())));
    let newer = |version: &str| Err(Trouble::NewerParlo(Version::parse(version).unwrap()));
    assert_eq!(update("1.1.0", None), newer("1.3.0"));
    assert_eq!(update("1.0.0", Some("1.1.0")), newer("1.3.0"));
    assert_eq!(update("1.3.0", None), Ok(None));
    assert_eq!(update("2.0.0-alpha", None), Ok(Some("2.0.0-beta.1".into())));

    for at in [0, 2, 4] {
        set(&mut index, at, "needs", json!(["component:Tomorrow"]));
    }
    assert_eq!(installs(&index), None);
}

/// The colours of the two pixels an icon paints, for a text of this colour.
fn painted(icon: &Icon, text: &str) -> [[u8; 3]; 2] {
    let tree =
        resvg::usvg::Tree::from_data(&icon.svg(text), &resvg::usvg::Options::default()).unwrap();
    let mut pixels = resvg::tiny_skia::Pixmap::new(2, 1).unwrap();
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixels.as_mut(),
    );
    [0, 1].map(|x| {
        let pixel = pixels.pixel(x, 0).unwrap();
        [pixel.red(), pixel.green(), pixel.blue()]
    })
}

/// Seen on a light page and on a dark one: in the colour of the text, and what
/// its author drew in another colour in that.
#[test]
fn an_icon_is_in_the_colour_of_the_text_where_it_has_none_of_its_own() {
    const TEXT: [u8; 3] = [0x11, 0x22, 0x33];
    const RED: [u8; 3] = [0xff, 0, 0];
    let of = |root: &str, first: &str, second: &str| {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1" viewBox="0 0 2 1" {root}><rect width="1" height="1" {first}/><rect x="1" width="1" height="1" {second}/></svg>"#
        );
        Icon::of(&svg).unwrap()
    };
    let red = r##"fill="#ff0000""##;
    for (icon, expected) in [
        (of(r#"fill="currentColor""#, "", ""), [TEXT, TEXT]),
        (of(r#"fill="currentColor""#, "", red), [TEXT, RED]),
        (of(r##"fill="#FFFFFF""##, "", "fill='white'"), [TEXT, TEXT]),
        (of(r#"fill="black""#, "", r##"fill="#000""##), [TEXT, TEXT]),
        (of("", "", ""), [TEXT, TEXT]),
        (of("", red, red), [RED, RED]),
    ] {
        assert_eq!(painted(&icon, "#112233"), expected);
    }
    // A picture of another theme is another picture.
    let (text, own) = (of("", "", ""), of("", red, red));
    assert_ne!(text.uri("#112233"), text.uri("#ffffff"));
    assert_eq!(own.uri("#112233"), own.uri("#ffffff"));
}

#[test]
fn an_icon_is_plain_shapes_or_none() {
    let icon = |shapes: &str| {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="currentColor">{shapes}</svg>"#
        );
        let mut index = index_of(1, &[&notes("1.0.0")]);
        index["plugins"][0]["icon"] = svg.into();
        read(&index).unwrap().plugins[0].icon.clone()
    };
    assert!(icon(r#"<path d="M1 1h9"/>"#).is_some());
    for shapes in [
        r#"<image href="//evil.example/a.svg"/>"#,
        r#"<image xlink:href="C:/a.svg"/>"#,
        r#"<path d="M1 1h9" fill="url(#a)"/>"#,
        r##"<use href="#a"/>"##,
        "<style>*{}</style>",
        "<script>1</script>",
        "<text>Parlo</text>",
        r#"<path d="M1 1h9" stroke-dasharray="0.0001"/>"#,
        "<!-- a -->",
        "&a;",
        "<path",
    ] {
        assert_eq!(icon(shapes), None, "{shapes}");
    }
}

/// Each level takes the stack of who reads and draws it.
#[test]
fn an_icon_is_not_nested_deep() {
    let icon = |depth: usize, open: &str| {
        let inside = format!(
            "{}<path d='M1 1h9'/>{}",
            open.repeat(depth),
            "</g>".repeat(depth)
        );
        Icon::of(&format!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'>{inside}</svg>"
        ))
    };
    // With the svg itself.
    assert!(icon(MAX_DEPTH - 1, "<g>").is_some());
    for open in ["<g>", "<g id='/>'>", "<g id=\"a'/>\">"] {
        assert!(icon(MAX_DEPTH, open).is_none(), "{open}");
    }
    let flat = "<g/><path d='M1 1h9'></path>".repeat(50);
    let flat = format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'>{flat}</svg>");
    assert!(Icon::of(&flat).is_some());
}

#[test]
fn what_a_repository_is_called_in_another_language_is_read() {
    use crate::i18n::Locale;
    let mut index = index_of(1, &[&notes("1.0.0")]);
    index["plugins"][0]["i18n"] =
        json!({"pt-BR": {"name": "Notas", "description": "Toma notas"}, "de": {}});
    index["plugins"][0]["experimental"] = true.into();
    let list = read(&index).unwrap();
    let plugin = &list.plugins[0];
    assert!(plugin.experimental);
    let pt = Locale::PortugueseBrazil;
    assert_eq!(plugin.titles.both_names(pt), "Notas (Notes)");
    assert_eq!(plugin.titles.description(pt), "Toma notas");
    assert_eq!(plugin.titles.name(Locale::German), "Notes");
}

#[test]
fn a_repository_is_signed_once_every_package_is_the_one_it_names() {
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str| folder.path().join(name);
    let key = super::super::make_key(&file("key")).unwrap();
    let (one, two) = (notes("1.0.0"), notes("1.1.0"));
    let index = index_of(7, &[&one, &two]).to_string();
    std::fs::create_dir(file("dist")).unwrap();
    std::fs::write(file(LIST), &index).unwrap();
    std::fs::write(file("dist/acme.notes-1.0.0.parlo-plugin"), &one).unwrap();
    let sign = || super::super::sign(&file(LIST), &file("key"));
    assert!(sign().unwrap_err().contains("acme.notes-1.1.0"));
    std::fs::write(file("dist/acme.notes-1.1.0.parlo-plugin"), &one).unwrap();
    assert!(sign().unwrap_err().contains("write the index again"));
    assert!(!file(SIGNATURE).exists());

    std::fs::write(file("dist/acme.notes-1.1.0.parlo-plugin"), &two).unwrap();
    assert_eq!(sign().unwrap().what, "A shelf 7");
    assert_eq!(std::fs::read_to_string(file(LIST)).unwrap(), index);
    let signature = std::fs::read(file(SIGNATURE)).unwrap();
    let list = List::read(index.as_bytes(), Some(&signature), Whose::Any(Some(&key)));
    assert_eq!(list.unwrap().standing, Standing::Signed(key));
}
