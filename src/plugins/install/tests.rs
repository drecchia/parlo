use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tempfile::TempDir;

use super::registry::Trouble;
use super::*;
use crate::plugins::data::settings;
use crate::plugins::legacy::calls;
use crate::plugins::source::tests::age;

/// The state folder of a Parlo that is started, crashed and started again.
struct Home(TempDir);

const READS: &str = "[[events]]\nevent = \"message.stored\"\nwhen = { kinds = [\"audio\"] }\n";
const READS_ALL: &str = "[[events]]\nevent = \"message.stored\"\n";

/// The app's database, which holds nobody's settings.
struct Settings(PathBuf);

impl OpenDatabases for Settings {
    fn app(&self, create: bool) -> anyhow::Result<Option<rusqlite::Connection>> {
        Ok((create || self.0.exists())
            .then(|| rusqlite::Connection::open(&self.0))
            .transpose()?)
    }

    fn account(&self, _: &str) -> anyhow::Result<rusqlite::Connection> {
        anyhow::bail!("there is none")
    }
}

/// More than any of these operations makes on the disk.
const MOST_CHANGES: usize = 10;

impl Home {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn plugins(&self) -> PathBuf {
        self.0.path().join("state").join("plugins")
    }

    fn settings(&self) -> Arc<dyn OpenDatabases> {
        Arc::new(Settings(self.0.path().join("settings.db")))
    }

    /// A start of a Parlo that then runs for a while.
    fn start(&self) -> (Store, Start) {
        let (store, start) = self.start_and_end_early();
        store.guard().settled();
        (store, start)
    }

    fn start_and_end_early(&self) -> (Store, Start) {
        Store::open(self.plugins(), self.settings(), false, &Bundle::default())
    }

    /// A start of a Parlo that carries plugins.
    fn start_with(&self, bundle: &Bundle) -> (Store, Start) {
        let (store, start) = Store::open(self.plugins(), self.settings(), false, bundle);
        store.guard().settled();
        (store, start)
    }

    /// What a Parlo with these packages carries: id, version and what else is
    /// in the manifest.
    fn carries(&self, packages: &[(&str, &str, &str)]) -> Bundle {
        bundle(
            packages
                .iter()
                .map(|(id, version, rest)| fs::read(self.zip(id, version, rest)).unwrap()),
        )
    }

    /// A folder with a package, outside of Parlo's.
    fn folder(&self, name: &str, id: &str, version: &str, rest: &str) -> PathBuf {
        let folder = self.0.path().join(name);
        package_in(&folder, id, version, rest);
        folder
    }

    fn zip(&self, id: &str, version: &str, rest: &str) -> PathBuf {
        let folder = self.folder("to-zip", id, version, rest);
        let file = self.0.path().join(format!("{id}-{version}.parlo-plugin"));
        fs::write(&file, manifest::pack(&folder).unwrap().0).unwrap();
        file
    }

    /// One that came with Parlo, whose updates come from the same author.
    fn official(&self, id: &str, version: &str, rest: &str) -> Candidate {
        let archive = fs::read(self.zip(id, version, rest)).unwrap();
        Candidate::new(archive.into(), Origin::Official).unwrap()
    }

    /// The packages on the disk, whole or not. A virus scanner may put an empty
    /// file beside one that is removed, for less than a millisecond: its name in
    /// capitals, with ".tmp" behind. No package, and nothing of Parlo's.
    fn packages(&self) -> usize {
        let of_a_scanner = |name: &str| {
            let name = name.strip_suffix(".tmp");
            name.is_some_and(|name| !name.contains(char::is_lowercase))
        };
        children(&self.plugins().join("packages"), fs::FileType::is_dir)
            .iter()
            .flat_map(|folder| fs::read_dir(folder).unwrap())
            .filter(|file| !of_a_scanner(file.as_ref().unwrap().file_name().to_str().unwrap()))
            .count()
    }

    fn list(&self) -> PathBuf {
        self.plugins().join("installed.json")
    }
}

impl Home {
    /// One from the official repository.
    fn published(&self, version: &str, rest: &str) -> Candidate {
        let archive = fs::read(self.zip(NOTES, version, rest)).unwrap();
        Candidate::from_list(archive, &Place::official(), &Standing::Official).unwrap()
    }

    fn start_now_with(&self, bundle: &Bundle) -> (Store, Start) {
        let (store, start) =
            Store::open_at(self.plugins(), self.settings(), false, bundle, || NOW.get());
        store.guard().settled();
        (store, start)
    }

    /// Version 1.0.0, which came inside Parlo, with what the user chose, and
    /// then 1.1.0 from the official repository.
    fn moved_out(&self) -> (Store, Box<Loaded>) {
        let bundle = self.carries(&[(NOTES, "1.0.0", READS), ("parlo.other", "1.0.0", READS)]);
        let (mut store, _) = self.start_now_with(&bundle);
        allow(&mut store);
        let other = store.bundled("parlo.other").unwrap();
        store.commit(other, yes()).unwrap();
        store.set_ready_owed(NOTES, None).unwrap();
        store.swap_turns(NOTES, "parlo.other").unwrap();
        let access = Accepted {
            scope: Scope::EveryAccount,
            locked_chats: true,
            drop_waiting: true,
        };
        store.set_access(NOTES, access).unwrap();
        let loaded = on(store.commit(self.published("1.1.0", READS), None).unwrap());
        (store, loaded)
    }
}

fn version_of(store: &Store) -> String {
    store.entry(NOTES).unwrap().version.to_string()
}

#[test]
fn the_official_repository_updates_what_came_inside_parlo_and_keeps_all_of_it() {
    let home = Home::new();
    let (mut store, loaded) = home.moved_out();
    assert_eq!(loaded.ready, Some(ReadyReason::Updated));
    assert!(loaded.grant.locked_chats && loaded.grant.scope == Scope::EveryAccount);
    assert_eq!(store.order(), ["parlo.other", NOTES]);
    let entry = store.entry(NOTES).unwrap().clone();
    assert!(entry.is_listed() && entry.origin == Origin::Official);
    assert!(entry.follow.is_some_and(|follow| follow.key.is_none()));

    // What asks for more, or calls itself something else, waits.
    let asks = |candidate: &Candidate| store.change_of(candidate).map(|change| change.asks);
    assert_eq!(
        asks(&home.published("1.2.0", READS_ALL)),
        Ok(Some(Asks::Wider))
    );
    let folder = home.folder("renamed", NOTES, "1.2.0", READS);
    fs::create_dir(folder.join("i18n")).unwrap();
    fs::write(folder.join("i18n/de.json"), r#"{"Notes": "Notizen"}"#).unwrap();
    let archive = manifest::pack(&folder).unwrap().0;
    let renamed = Candidate::from_list(archive, &Place::official(), &Standing::Official);
    assert_eq!(asks(&renamed.unwrap()), Ok(Some(Asks::Renamed)));
    assert!(matches!(
        asks(&home.published("1.0.5", READS)),
        Err(Refusal::Downgrade { .. })
    ));

    // The way back is to the one that came inside.
    on(store.go_back(NOTES).unwrap());
    assert_eq!(version_of(&store), "1.0.0");
    assert!(!store.entry(NOTES).unwrap().is_listed());
    store.commit(home.published("1.1.0", READS), None).unwrap();
    assert!(store.entry(NOTES).unwrap().is_listed());
}

#[test]
fn a_later_parlo_puts_back_only_what_is_newer_than_the_repositorys() {
    let other_bytes = format!("{READS}\n# packaged again\n");
    for (carried, rest, stays) in [
        (None, READS, true),
        (Some("1.0.0"), READS, true),
        (Some("1.0.9"), READS, true),
        (Some("1.1.0"), &*other_bytes, true),
        (Some("1.2.0"), READS, false),
    ] {
        let home = Home::new();
        drop(home.moved_out());
        let bundle = match carried {
            Some(version) => home.carries(&[(NOTES, version, rest)]),
            None => Bundle::default(),
        };
        // And at the start after that one.
        for _ in 0..2 {
            let (mut store, start) = home.start_now_with(&bundle);
            let runs = start.plugins.into_iter().find(|(id, _)| id == NOTES);
            on(runs.unwrap().1);
            assert_eq!(store.waiting(NOTES), None, "{carried:?}");
            let entry = store.entry(NOTES).unwrap().clone();
            assert!(entry.grant.locked_chats && entry.origin == Origin::Official);
            assert_eq!(store.order(), ["parlo.other", NOTES]);
            if !stays {
                assert_eq!(Some(&*version_of(&store)), carried);
                assert!(!entry.is_listed());
                continue;
            }
            assert_eq!(version_of(&store), "1.1.0", "{carried:?}");
            assert!(entry.is_listed());
            assert_eq!(entry.before.unwrap().version, Version::new(1, 0, 0));
            // The older one inside Parlo is no update, nor asked about.
            assert!(!store.offers().iter().any(|offer| offer.id == NOTES));
            store.set_ready_owed(NOTES, None).unwrap();
        }
    }
}

/// The repository's version took Parlo down. What is inside Parlo is the way
/// back, and the same version does not come again from there.
#[test]
fn a_version_that_took_parlo_down_does_not_come_back_inside_a_later_one() {
    let home = Home::new();
    let (store, loaded) = home.moved_out();
    drop(store);
    std::mem::forget(loaded.mark.enter());
    let same = home.carries(&[(NOTES, "1.1.0", READS)]);
    for _ in 0..2 {
        let (store, _) = home.start_now_with(&same);
        assert_eq!(version_of(&store), "1.0.0");
        let entry = store.entry(NOTES).unwrap();
        assert!(!entry.is_listed() && !entry.crashed);
        let avoided = entry.follow.as_ref().unwrap().avoided.clone();
        assert_eq!(avoided, Some(Version::new(1, 1, 0)));
    }
    let (store, _) = home.start_now_with(&home.carries(&[(NOTES, "1.2.0", READS)]));
    assert_eq!(version_of(&store), "1.2.0");
}

/// The user left the repository's version. A later Parlo that carries it does
/// not put it back, and the next one after it comes.
#[test]
fn a_version_the_user_left_does_not_come_back_inside_a_later_parlo() {
    let home = Home::new();
    let (mut store, _) = home.moved_out();
    on(store.go_back(NOTES).unwrap());
    drop(store);
    let same = home.carries(&[(NOTES, "1.1.0", READS)]);
    for _ in 0..2 {
        let (store, _) = home.start_now_with(&same);
        assert_eq!(version_of(&store), "1.0.0");
    }
    // The repository offers it again, and who takes it has it.
    let (mut store, _) = home.start_now_with(&same);
    store.commit(home.published("1.1.0", READS), None).unwrap();
    on(store.go_back(NOTES).unwrap());
    drop(store);
    let (store, _) = home.start_now_with(&home.carries(&[(NOTES, "1.2.0", READS)]));
    assert_eq!(version_of(&store), "1.2.0");
}

/// Allowed once more, it is still the version the user went back to.
#[test]
fn a_version_the_user_left_is_known_after_the_other_is_allowed_again() {
    let home = Home::new();
    let (mut store, _) = home.moved_out();
    on(store.go_back(NOTES).unwrap());
    let again = store.bundled(NOTES).unwrap();
    assert_eq!(again.package.manifest.version.to_string(), "1.0.0");
    store.commit(again, yes()).unwrap();
    store.commit(home.published("1.0.0", READS), yes()).unwrap();
    drop(store);
    let (store, _) = home.start_now_with(&home.carries(&[(NOTES, "1.1.0", READS)]));
    assert_eq!(version_of(&store), "1.0.0");
}

/// A Parlo that does not know of repositories writes the list without what it
/// does not know.
#[test]
fn an_older_parlo_in_between_does_not_let_an_equal_version_in() {
    let home = Home::new();
    drop(home.moved_out());
    let text = fs::read_to_string(home.list()).unwrap();
    let mut list: serde_json::Value = serde_json::from_str(&text).unwrap();
    for entry in list["plugins"].as_array_mut().unwrap() {
        if let Some(follow) = entry.get_mut("follow") {
            follow.as_object_mut().unwrap().remove("listed");
        }
    }
    fs::write(home.list(), list.to_string()).unwrap();
    let other = format!("{READS}\n# packaged again\n");
    let before = home.start_now().0.entry(NOTES).unwrap().sha256.clone();
    let (store, _) = home.start_now_with(&home.carries(&[(NOTES, "1.1.0", &other)]));
    assert_eq!(store.entry(NOTES).unwrap().sha256, before);
}

#[test]
fn a_kill_at_any_step_of_the_move_leaves_one_that_works() {
    let (mut old, mut new) = (0, 0);
    for changes in 0..=MOST_CHANGES {
        let home = Home::new();
        let bundle = home.carries(&[(NOTES, "1.0.0", READS)]);
        let (mut store, _) = home.start_with(&bundle);
        allow(&mut store);
        store.disk.left.set(Some(changes));
        let _ = store.commit(home.published("1.1.0", READS), None);
        let crashed = store.disk.left.get() == Some(0);
        drop(store);
        let (store, start) = home.start_with(&bundle);
        match &*only(&start).unwrap() {
            "1.0.0" => old += 1,
            "1.1.0" => new += 1,
            other => panic!("{other}"),
        }
        assert!(store.entry(NOTES).unwrap().grant.scope != Scope::EveryAccount);
        if !crashed {
            break;
        }
        assert!(changes < MOST_CHANGES, "it never finishes");
    }
    assert!(old >= 1 && new >= 1, "{old} {new}");
}

/// The same id from two places is one plugin, and never changes hands unasked.
#[test]
fn nobody_else_takes_the_place_of_an_official_plugin() {
    let home = Home::new();
    let (store, _) = home.moved_out();
    let archive = || fs::read(home.zip(NOTES, "9.0.0", READS)).unwrap();
    let eve = Place::parse("https://github.com/eve/parlo-plugins").unwrap();
    for standing in [Standing::Nobody, Standing::Signed("eve".into())] {
        let refused = Candidate::from_list(archive(), &eve, &standing);
        assert!(matches!(refused, Err(Refusal::Package(_))));
    }
    assert_eq!(version_of(&store), "1.1.0");
}

/// For the rest of the test run, as what is in an executable.
fn bundle(packages: impl IntoIterator<Item = Vec<u8>>) -> Bundle {
    let packages: Vec<(&str, &[u8])> = packages
        .into_iter()
        .map(|bytes| ("some.parlo-plugin", &*bytes.leak()))
        .collect();
    Bundle {
        packages: packages.leak(),
        ..Bundle::default()
    }
}

fn package_in(folder: &Path, id: &str, version: &str, rest: &str) {
    fs::create_dir_all(folder).unwrap();
    let manifest = format!(
        "manifest = 1\nid = \"{id}\"\nname = \"Notes\"\nversion = \"{version}\"\n\
         description = \"Takes notes\"\nlicense = \"MIT\"\napi = \"0.1.0\"\n{rest}"
    );
    fs::write(folder.join("parlo-plugin.toml"), manifest).unwrap();
    let wasm = [b"\0asm\x0d\0\x01\0", version.as_bytes()].concat();
    fs::write(folder.join("plugin.wasm"), wasm).unwrap();
}

fn yes() -> Option<Accepted> {
    Some(Accepted {
        scope: Scope::Accounts(BTreeSet::from(["1".to_owned()])),
        locked_chats: false,
        drop_waiting: false,
    })
}

fn install(store: &mut Store, path: &Path) -> Box<Loaded> {
    let candidate = store.read(path).unwrap();
    on(store.commit(candidate, yes()).unwrap())
}

fn on(status: Status) -> Box<Loaded> {
    match status {
        Status::On(loaded) => loaded,
        Status::Off(why) => panic!("off: {why:?}"),
    }
}

/// The one plugin of a start: its version, or why it is off.
fn only(start: &Start) -> Result<String, Why> {
    assert_eq!(start.plugins.len(), 1);
    match &start.plugins[0].1 {
        Status::On(loaded) => Ok(loaded.package.manifest.version.to_string()),
        Status::Off(why) => Err(why.clone()),
    }
}

#[test]
fn an_installed_plugin_is_there_after_a_start() {
    let home = Home::new();
    let (mut store, start) = home.start();
    assert!(start.plugins.is_empty() && start.trouble.is_none());
    assert!(!home.plugins().exists(), "nothing is written for no plugin");

    let path = home.zip("acme.notes", "1.0.0", READS);
    let candidate = store.read(&path).unwrap();
    assert_eq!(
        store.change_of(&candidate),
        Ok(Change {
            from: None,
            asks: Some(Asks::First),
            inherits: None,
        })
    );
    let loaded = on(store.commit(candidate, yes()).unwrap());
    assert_eq!(loaded.ready, Some(ReadyReason::Enabled));
    store.set_ready_owed("acme.notes", None).unwrap();

    let (store, mut start) = home.start();
    let loaded = on(start.plugins.remove(0).1);
    assert_eq!(loaded.ready, None);
    assert_eq!(loaded.grant.scope, yes().unwrap().scope);
    assert_eq!(store.entries().next().unwrap().origin, Origin::Local);
}

#[test]
fn nothing_is_installed_without_the_users_yes() {
    let home = Home::new();
    let (mut store, _) = home.start();
    let candidate = store.read(&home.zip("acme.notes", "1.0.0", READS)).unwrap();
    assert_eq!(
        store.commit(candidate, None).unwrap_err(),
        Refusal::NeedsConsent(Asks::First)
    );
    assert!(home.start().1.plugins.is_empty());
}

#[test]
fn what_is_installed_is_what_was_read_and_shown() {
    for zipped in [true, false] {
        let home = Home::new();
        let (mut store, _) = home.start();
        let read = |rest| {
            if zipped {
                home.zip("acme.notes", "1.0.0", rest)
            } else {
                home.folder("picked", "acme.notes", "1.0.0", rest)
            }
        };
        let path = read(READS);
        let candidate = store.read(&path).unwrap();
        // While the user reads the consent, the file comes to ask for more.
        assert_eq!(read(READS_ALL), path);
        on(store.commit(candidate, yes()).unwrap());

        let (store, mut start) = home.start();
        let loaded = on(start.plugins.remove(0).1);
        let when = &loaded.package.manifest.events[0].when;
        assert_eq!(when.kinds, Some(vec!["audio".to_owned()]));
        // What is there now is another package, and asks.
        let change = store.change_of(&store.read(&path).unwrap()).unwrap();
        assert_eq!(change.asks, Some(Asks::OtherOrigin));
    }
}

#[test]
fn a_crash_while_installing_leaves_all_of_it_or_nothing() {
    let mut whole = 0;
    for changes in 0..=MOST_CHANGES {
        let home = Home::new();
        let path = home.zip("acme.notes", "1.0.0", READS);
        let (mut store, _) = home.start();
        let candidate = store.read(&path).unwrap();
        store.disk.left.set(Some(changes));
        let finished = store.commit(candidate, yes()).is_ok();
        drop(store);

        let (mut store, start) = home.start();
        assert_eq!(start.trouble, None, "after {changes}");
        if start.plugins.is_empty() {
            assert!(!finished);
            assert_eq!(home.packages(), 0, "after {changes}");
            install(&mut store, &path);
        } else {
            whole += 1;
            assert_eq!(only(&start), Ok("1.0.0".into()));
        }
        assert_eq!(home.packages(), 1);
        if finished {
            assert!(changes >= 3, "the list, the package, the list again");
            break;
        }
        assert!(changes < MOST_CHANGES, "it never finishes");
    }
    assert!(whole >= 1);
}

#[test]
fn a_crash_while_updating_leaves_the_old_or_the_new_version() {
    let (mut old, mut new) = (0, 0);
    for changes in 0..=MOST_CHANGES {
        let home = Home::new();
        let (mut store, _) = home.start();
        store
            .commit(home.official("acme.notes", "1.0.0", READS), yes())
            .unwrap();
        let candidate = home.official("acme.notes", "1.1.0", READS);
        store.disk.left.set(Some(changes));
        let finished = store.commit(candidate, None).is_ok();
        // A crash in the sweep is no failure of the update.
        let crashed = store.disk.left.get() == Some(0);
        drop(store);

        let (_, start) = home.start();
        assert_eq!(start.trouble, None, "after {changes}");
        match only(&start).unwrap().as_str() {
            "1.0.0" => {
                assert!(!finished);
                old += 1;
            }
            "1.1.0" => new += 1,
            other => panic!("{other}"),
        }
        assert_eq!(home.packages(), 1, "after {changes}");
        if finished && !crashed {
            break;
        }
        assert!(changes < MOST_CHANGES, "it never finishes");
    }
    assert!(old >= 2 && new >= 2, "{old} {new}");
}

#[test]
fn a_crash_while_removing_is_finished_and_never_forgets_the_data() {
    let mut resumed = 0;
    for changes in 0..=MOST_CHANGES {
        let home = Home::new();
        let (mut store, _) = home.start();
        install(&mut store, &home.zip("acme.notes", "1.0.0", READS));
        store.disk.left.set(Some(changes));
        let mut data = true;
        let mut remove = |store: &mut Store, removal: &Removal| {
            assert!(removal.data && removal.steps().contains(&Step::ForgetData));
            data = false;
            store.finish_removal(&removal.id)
        };
        let finished = store
            .uninstall("acme.notes", true)
            .and_then(|removal| remove(&mut store, &removal))
            .is_ok();
        let crashed = store.disk.left.get() == Some(0);
        drop(store);

        let (mut store, start) = home.start();
        for removal in &start.removals {
            assert!(start.plugins.is_empty(), "it never starts again");
            resumed += 1;
            remove(&mut store, removal).unwrap();
        }
        if store.entries().next().is_none() {
            assert!(!data, "gone from the list with its data left");
            assert_eq!(home.packages(), 0, "after {changes}");
        } else {
            assert_eq!(only(&start), Ok("1.0.0".into()));
            assert!(data && !finished);
        }
        if finished && !crashed {
            break;
        }
        assert!(changes < MOST_CHANGES, "it never finishes");
    }
    assert!(resumed >= 1);
}

#[test]
fn a_plugin_being_removed_is_not_installed_over() {
    let home = Home::new();
    let (mut store, _) = home.start();
    let path = home.zip("acme.notes", "1.0.0", READS);
    install(&mut store, &path);
    let kept = store.uninstall("acme.notes", false).unwrap();
    assert!(!kept.steps().contains(&Step::ForgetData));
    let again = store.read(&path).unwrap();
    assert_eq!(store.commit(again, yes()).unwrap_err(), Refusal::Removing);
    assert_eq!(
        store.set_enabled("acme.notes", true).unwrap_err(),
        Refusal::Removing
    );
    store.finish_removal("acme.notes").unwrap();
    install(&mut store, &path);
}

#[test]
fn an_update_asks_again_only_for_more() {
    let home = Home::new();
    let (mut store, _) = home.start();
    store
        .commit(home.official("acme.notes", "1.0.0", READS), yes())
        .unwrap();
    store.set_ready_owed("acme.notes", None).unwrap();

    let same = home.official("acme.notes", "1.1.0", READS);
    let loaded = on(store.commit(same, None).unwrap());
    assert_eq!(loaded.ready, Some(ReadyReason::Updated));
    assert_eq!(loaded.grant.scope, yes().unwrap().scope);

    let wider = home.official("acme.notes", "1.2.0", READS_ALL);
    assert_eq!(
        store.commit(wider, None).unwrap_err(),
        Refusal::NeedsConsent(Asks::Wider)
    );
    assert_eq!(only(&home.start().1), Ok("1.1.0".into()));
    let wider = home.official("acme.notes", "1.2.0", READS_ALL);
    store.commit(wider, yes()).unwrap();
    assert_eq!(only(&home.start().1), Ok("1.2.0".into()));
}

#[test]
fn an_update_does_not_turn_on_what_the_user_turned_off() {
    let home = Home::new();
    let (mut store, _) = home.start();
    store
        .commit(home.official("acme.notes", "1.0.0", READS), yes())
        .unwrap();
    store.set_enabled("acme.notes", false).unwrap();
    let update = home.official("acme.notes", "1.1.0", READS);
    let status = store.commit(update, None).unwrap();
    assert!(matches!(status, Status::Off(Why::Disabled)), "{status:?}");
    assert_eq!(only(&home.start().1), Err(Why::Disabled));
}

#[test]
fn a_downgrade_is_refused_except_in_development() {
    let home = Home::new();
    let (mut store, _) = home.start();
    install(&mut store, &home.zip("acme.notes", "1.10.0", READS));
    for older in ["1.9.0", "1.10.0-beta.1"] {
        let path = home.zip("acme.notes", older, READS);
        let candidate = store.read(&path).unwrap();
        let refusal = store.commit(candidate, yes()).unwrap_err();
        assert!(matches!(refusal, Refusal::Downgrade { .. }), "{refusal}");
    }
    assert_eq!(only(&home.start().1), Ok("1.10.0".into()));

    let mine = store.development_folder().join("mine");
    package_in(&mine, "acme.mine", "2.0.0", READS);
    install(&mut store, &mine);
    package_in(&mine, "acme.mine", "1.0.0", READS);
    let candidate = store.read(&mine).unwrap();
    on(store.commit(candidate, None).unwrap());
}

#[test]
fn the_same_id_from_elsewhere_is_one_plugin_and_asks() {
    let home = Home::new();
    let (mut store, _) = home.start();
    let folder = home.folder("picked", "acme.notes", "1.0.0", READS);
    let zip = home.zip("acme.notes", "1.0.0", READS);
    install(&mut store, &folder);
    // The very same package again.
    let candidate = store.read(&folder).unwrap();
    assert_eq!(store.change_of(&candidate).unwrap().asks, None);
    store.commit(candidate, None).unwrap();

    let mine = store.development_folder().join("notes");
    package_in(&mine, "acme.notes", "1.0.0", READS);
    let candidate = store.read(&mine).unwrap();
    assert_eq!(candidate.origin, Origin::Development("notes".into()));
    assert_eq!(
        store.commit(candidate, None).unwrap_err(),
        Refusal::NeedsConsent(Asks::OtherOrigin)
    );
    install(&mut store, &mine);
    assert_eq!(only(&home.start().1), Ok("1.0.0".into()));
    assert_eq!(home.packages(), 1);

    let candidate = store.read(&zip).unwrap();
    assert_eq!(
        store.change_of(&candidate).unwrap().asks,
        Some(Asks::OtherOrigin)
    );
}

#[test]
fn another_picked_file_with_the_same_id_does_not_take_over_unasked() {
    let home = Home::new();
    let (mut store, _) = home.start();
    install(&mut store, &home.zip("acme.notes", "1.0.0", READS));
    let access = Accepted {
        scope: Scope::EveryAccount,
        locked_chats: true,
        drop_waiting: false,
    };
    store.set_access("acme.notes", access).unwrap();

    let path = home.zip("acme.notes", "1.1.0", READS);
    let candidate = store.read(&path).unwrap();
    let change = store.change_of(&candidate).unwrap();
    assert_eq!(change.asks, Some(Asks::OtherOrigin));
    assert_eq!(
        change.inherits,
        Some(Inherits {
            name: "Notes".into(),
            scope: Scope::EveryAccount,
            locked_chats: true,
        })
    );
    assert_eq!(
        store.commit(candidate, None).unwrap_err(),
        Refusal::NeedsConsent(Asks::OtherOrigin)
    );
    assert_eq!(only(&home.start().1), Ok("1.0.0".into()));
}

#[test]
fn official_ids_come_only_with_parlo_or_from_the_development_folder() {
    let home = Home::new();
    let (mut store, _) = home.start();
    let zip = home.zip("parlo.notes", "1.0.0", READS);
    let folder = home.folder("picked", "parlo.notes", "1.0.0", READS);
    // Beside the development folder, by a path that goes through it.
    let development = store.development_folder();
    fs::create_dir_all(&development).unwrap();
    let around = development.join("..").join("beside");
    package_in(&around, "parlo.notes", "1.0.0", READS);
    for path in [&zip, &folder, &around] {
        let Err(Refusal::Package(problem)) = store.read(path) else {
            panic!("{}", path.display());
        };
        assert_eq!(problem.key, "id");
    }
    let mine = development.join("notes");
    package_in(&mine, "parlo.notes", "1.0.0", READS);
    assert_eq!(store.in_development(), std::slice::from_ref(&mine));
    install(&mut store, &mine);
    assert_eq!(only(&home.start().1), Ok("1.0.0".into()));
}

const NOTES: &str = "parlo.notes";

/// Allows the plugin that comes with Parlo.
fn allow(store: &mut Store) -> Box<Loaded> {
    let candidate = store.bundled(NOTES).unwrap();
    on(store.commit(candidate, yes()).unwrap())
}

fn offered(store: &Store) -> Vec<String> {
    let offers = store.offers().into_iter();
    offers
        .map(|offer| format!("{} {}", offer.id, offer.version))
        .collect()
}

#[test]
fn what_comes_with_parlo_is_offered_and_off_until_the_user_allows_it() {
    let home = Home::new();
    let bundle = home.carries(&[(NOTES, "1.0.0", READS), ("acme.other", "2.0.0", READS)]);
    let (mut store, start) = home.start_with(&bundle);
    assert!(start.plugins.is_empty() && start.trouble.is_none());
    assert!(!home.plugins().exists(), "nothing is written before a yes");
    assert_eq!(offered(&store), ["acme.other 2.0.0", "parlo.notes 1.0.0"]);

    let candidate = store.bundled(NOTES).unwrap();
    assert_eq!(
        store.commit(candidate, None).unwrap_err(),
        Refusal::NeedsConsent(Asks::First)
    );
    let loaded = allow(&mut store);
    assert_eq!(loaded.ready, Some(ReadyReason::Enabled));
    assert!(!loaded.package.wasm.is_empty());
    assert_eq!(offered(&store), ["acme.other 2.0.0"]);

    let (store, start) = home.start_with(&bundle);
    assert_eq!(only(&start), Ok("1.0.0".into()));
    assert_eq!(store.waiting(NOTES), None);
}

#[test]
fn a_parlo_without_packages_offers_none_and_keeps_those_allowed_before() {
    let home = Home::new();
    let (store, _) = home.start_with(&Bundle::default());
    assert!(store.offers().is_empty());
    drop(store);
    allow(&mut home.start_with(&home.carries(&[(NOTES, "1.0.0", READS)])).0);
    let (store, start) = home.start_with(&Bundle::default());
    assert_eq!(only(&start), Ok("1.0.0".into()));
    assert!(store.offers().is_empty());
}

#[test]
fn a_new_parlo_updates_what_it_carries_and_keeps_the_users_choices() {
    let home = Home::new();
    let (mut store, _) =
        home.start_with(&home.carries(&[(NOTES, "1.0.0", READS), ("parlo.off", "1.0.0", READS)]));
    allow(&mut store);
    store.set_ready_owed(NOTES, None).unwrap();
    let off = store.bundled("parlo.off").unwrap();
    store.commit(off, yes()).unwrap();
    store.set_enabled("parlo.off", false).unwrap();
    store.swap_turns(NOTES, "parlo.off").unwrap();
    let access = Accepted {
        scope: Scope::EveryAccount,
        locked_chats: true,
        drop_waiting: false,
    };
    store.set_access(NOTES, access).unwrap();
    drop(store);

    let (store, mut start) =
        home.start_with(&home.carries(&[(NOTES, "1.1.0", READS), ("parlo.off", "1.1.0", READS)]));
    let (_, off) = start.plugins.pop().unwrap();
    assert!(matches!(off, Status::Off(Why::Disabled)), "{off:?}");
    let loaded = on(start.plugins.pop().unwrap().1);
    assert_eq!(loaded.package.manifest.version, Version::new(1, 1, 0));
    assert_eq!(loaded.ready, Some(ReadyReason::Updated));
    assert_eq!(loaded.grant.scope, Scope::EveryAccount);
    assert!(loaded.grant.locked_chats);
    assert_eq!(store.order(), ["parlo.off", NOTES]);
    assert!(store.entries().all(|entry| entry.version.minor == 1));
    assert_eq!((home.packages(), store.waiting(NOTES)), (2, None));
}

#[test]
fn an_update_nobody_asked_for_does_not_turn_on_what_took_parlo_down() {
    let home = Home::new();
    let (mut store, _) = home.start_with(&home.carries(&[(NOTES, "1.0.0", READS)]));
    std::mem::forget(allow(&mut store).mark.enter());
    let newer = home.carries(&[(NOTES, "1.1.0", READS)]);
    let (mut store, start) = home.start_with(&newer);
    assert_eq!(only(&start), Err(Why::Crashed));
    assert_eq!(store.entry(NOTES).unwrap().version, Version::new(1, 1, 0));
    on(store.set_enabled(NOTES, true).unwrap());
}

#[test]
fn an_update_that_wants_more_waits_and_the_old_version_goes_on() {
    let home = Home::new();
    allow(&mut home.start_with(&home.carries(&[(NOTES, "1.0.0", READS)])).0);
    let wider = home.carries(&[(NOTES, "1.1.0", READS_ALL)]);
    // Also at the start after, when the user said nothing.
    for _ in 0..2 {
        let (store, start) = home.start_with(&wider);
        assert_eq!(only(&start), Ok("1.0.0".into()));
        let waiting = Some((Version::new(1, 1, 0), Asks::Wider));
        assert_eq!(store.waiting(NOTES), waiting);
        assert!(store.offers().is_empty());
    }
    let (mut store, _) = home.start_with(&wider);
    assert_eq!(
        allow(&mut store).package.manifest.version,
        Version::new(1, 1, 0)
    );
    assert_eq!(store.waiting(NOTES), None);
}

#[test]
fn an_older_parlo_leaves_the_newer_version_alone() {
    let home = Home::new();
    allow(
        &mut home
            .start_with(&home.carries(&[(NOTES, "1.10.0", READS)]))
            .0,
    );
    let (store, start) = home.start_with(&home.carries(&[(NOTES, "1.9.0", READS)]));
    assert_eq!(only(&start), Ok("1.10.0".into()));
    assert_eq!(store.waiting(NOTES), None);
}

#[test]
fn what_was_removed_is_offered_again_and_does_not_come_back_by_itself() {
    let home = Home::new();
    let bundle = home.carries(&[(NOTES, "1.0.0", READS)]);
    let (mut store, _) = home.start_with(&bundle);
    allow(&mut store);
    store.uninstall(NOTES, true).unwrap();
    assert!(store.offers().is_empty(), "not before it is gone");
    store.finish_removal(NOTES).unwrap();
    assert_eq!(offered(&store), ["parlo.notes 1.0.0"]);

    let (mut store, start) = home.start_with(&bundle);
    assert!(start.plugins.is_empty());
    assert_eq!(offered(&store), ["parlo.notes 1.0.0"]);
    allow(&mut store);
    assert_eq!(only(&home.start_with(&bundle).1), Ok("1.0.0".into()));
}

#[test]
fn a_carried_package_that_cannot_be_used_costs_only_itself() {
    let home = Home::new();
    let read = |id, version| fs::read(home.zip(id, version, READS)).unwrap();
    allow(&mut home.start_with(&home.carries(&[(NOTES, "1.0.0", READS)])).0);

    let mut damaged = read(NOTES, "1.1.0");
    damaged.truncate(damaged.len() / 2);
    let folder = home.folder("newer", "parlo.newer", "1.0.0", READS);
    let newer = folder.join("parlo-plugin.toml");
    let text = fs::read_to_string(&newer).unwrap();
    fs::write(&newer, text.replace("manifest = 1", "manifest = 2")).unwrap();
    // Packed by hand: Parlo packs only what it can read.
    let newer = {
        use std::io::Write as _;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for name in ["parlo-plugin.toml", "plugin.wasm"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&fs::read(folder.join(name)).unwrap())
                .unwrap();
        }
        zip.finish().unwrap().into_inner()
    };
    let bundle = bundle([damaged, newer, read("parlo.good", "1.0.0")]);
    let (store, start) = home.start_with(&bundle);
    assert_eq!(only(&start), Ok("1.0.0".into()), "the one from before");
    assert_eq!(offered(&store), ["parlo.good 1.0.0"]);
    let [(_, damaged), (_, newer)] = store.unusable() else {
        panic!("{:?}", store.unusable());
    };
    assert!(
        !damaged.is_empty() && newer.contains("update Parlo"),
        "{newer}"
    );
}

#[test]
fn a_plugin_is_not_offered_nor_run_while_parlo_does_the_same() {
    let home = Home::new();
    let bundle = home.carries(&[(NOTES, "1.0.0", READS)]);
    let built_in = Bundle {
        built_in: |id| id == NOTES,
        ..home.carries(&[(NOTES, "1.1.0", READS), ("parlo.other", "1.0.0", READS)])
    };
    let (mut store, _) = home.start_with(&built_in);
    assert_eq!(offered(&store), ["parlo.other 1.0.0"]);
    assert!(store.bundled(NOTES).is_none());
    let refusal = store.commit(home.official(NOTES, "1.0.0", READS), yes());
    assert_eq!(refusal.unwrap_err(), Refusal::BuiltIn);
    // Whoever develops it runs it all the same.
    let mine = store.development_folder().join("notes");
    package_in(&mine, NOTES, "1.0.0", READS);
    install(&mut store, &mine);
    assert_eq!(only(&home.start_with(&built_in).1), Ok("1.0.0".into()));
    store.uninstall(NOTES, false).unwrap();
    store.finish_removal(NOTES).unwrap();
    drop(store);

    // One allowed in a Parlo without the feature waits for the next such.
    allow(&mut home.start_with(&bundle).0);
    let (store, start) = home.start_with(&built_in);
    assert_eq!(only(&start), Err(Why::BuiltIn));
    assert_eq!(store.waiting(NOTES), None);
    assert_eq!(only(&home.start_with(&bundle).1), Ok("1.0.0".into()));
}

/// Also what a full disk does: nothing more reaches it.
#[test]
fn an_update_cut_short_leaves_the_old_or_the_new_version() {
    let (mut old, mut new) = (0, 0);
    for changes in 0..=MOST_CHANGES {
        let home = Home::new();
        let (mut store, _) = home.start_with(&home.carries(&[(NOTES, "1.0.0", READS)]));
        allow(&mut store);
        store.shelf = Shelf::read(&home.carries(&[(NOTES, "1.1.0", READS)]));
        store.disk.left.set(Some(changes));
        store.update();
        let crashed = store.disk.left.get() == Some(0);
        // This run goes on, with one of them.
        let running = on(store.status(store.entry(NOTES).unwrap()));
        let running = running.package.manifest.version.to_string();
        drop(store);

        let (_, start) = home.start();
        assert_eq!(only(&start), Ok(running.clone()), "after {changes}");
        assert_eq!(home.packages(), 1, "after {changes}");
        match running.as_str() {
            "1.0.0" => old += 1,
            _ => new += 1,
        }
        if !crashed {
            break;
        }
        assert!(changes < MOST_CHANGES, "it never finishes");
    }
    assert!(old >= 2 && new >= 1, "{old} {new}");
}

#[test]
fn a_package_lost_on_the_disk_comes_back_from_the_same_one_in_parlo() {
    let home = Home::new();
    let bundle = home.carries(&[(NOTES, "1.0.0", READS)]);
    let (mut store, _) = home.start_with(&bundle);
    allow(&mut store);
    let package = store.package_path(store.entry(NOTES).unwrap());
    drop(store);
    for damage in [
        (|path| fs::write(path, "damaged").unwrap()) as fn(&Path),
        |path| fs::remove_file(path).unwrap(),
    ] {
        damage(&package);
        assert_eq!(only(&home.start_with(&bundle).1), Ok("1.0.0".into()));
        assert_eq!(only(&home.start().1), Ok("1.0.0".into()), "repaired");
    }
}

#[test]
fn the_one_in_parlo_takes_no_other_ones_place_unasked() {
    let home = Home::new();
    let (mut store, _) = home.start();
    let mine = store.development_folder().join("notes");
    package_in(&mine, NOTES, "1.0.0", READS);
    install(&mut store, &mine);
    let (mut store, start) = home.start_with(&home.carries(&[(NOTES, "1.1.0", READS)]));
    assert_eq!(only(&start), Ok("1.0.0".into()));
    let waiting = Some((Version::new(1, 1, 0), Asks::OtherOrigin));
    assert_eq!(store.waiting(NOTES), waiting);
    allow(&mut store);
    assert_eq!(store.entry(NOTES).unwrap().origin, Origin::Official);
}

#[test]
fn of_two_versions_carried_the_newer_counts() {
    let home = Home::new();
    for versions in [["1.9.0", "1.10.0"], ["1.10.0", "1.9.0"]] {
        let bundle = home.carries(&versions.map(|version| (NOTES, version, READS)));
        assert_eq!(offered(&home.start_with(&bundle).0), ["parlo.notes 1.10.0"]);
    }
}

const DAY: i64 = 24 * 60 * 60;

thread_local! {
    static NOW: std::cell::Cell<i64> = const { std::cell::Cell::new(1_700_000_000) };
}

fn pass(seconds: i64) {
    NOW.set(NOW.get() + seconds);
}

/// Parlos on a computer whose clock the test moves, with a plugin whose
/// repository is on GitHub.
impl Home {
    fn start_now(&self) -> (Store, Start) {
        let (store, start) = Store::open_at(
            self.plugins(),
            self.settings(),
            false,
            &Bundle::default(),
            || NOW.get(),
        );
        store.guard().settled();
        (store, start)
    }

    fn fetched(&self, version: &str, rest: &str, key: Option<&str>) -> Candidate {
        let archive = fs::read(self.zip("acme.notes", version, rest)).unwrap();
        from_repository(archive, "https://github.com/ada/notes", key)
    }

    /// Version 1.0.0 installed, then updated without a question.
    fn updated(&self) -> (Store, Box<Loaded>) {
        let (mut store, _) = self.start_now();
        on(store
            .commit(self.fetched("1.0.0", READS, None), yes())
            .unwrap());
        store.set_ready_owed("acme.notes", None).unwrap();
        let loaded = on(store
            .commit(self.fetched("1.1.0", READS, None), None)
            .unwrap());
        (store, loaded)
    }
}

fn from_repository(archive: Vec<u8>, address: &str, key: Option<&str>) -> Candidate {
    let signed = |key: &str| Standing::Signed(key.to_owned());
    let standing = key.map_or(Standing::Nobody, signed);
    Candidate::from_list(archive, &Place::parse(address).unwrap(), &standing).unwrap()
}

fn follow(store: &Store) -> Follow {
    let entry = store.entry("acme.notes").unwrap();
    entry.follow.clone().unwrap()
}

#[test]
fn a_repositorys_update_asks_for_more_or_another_name_and_never_goes_down() {
    let home = Home::new();
    let (mut store, _) = home.updated();
    let asks = |store: &Store, candidate: &Candidate| store.change_of(candidate).map(|c| c.asks);
    let wider = home.fetched("1.2.0", READS_ALL, None);
    assert_eq!(asks(&store, &wider), Ok(Some(Asks::Wider)));
    let older = home.fetched("1.0.5", READS, None);
    assert!(matches!(
        asks(&store, &older),
        Err(Refusal::Downgrade { .. })
    ));

    let folder = home.folder("renamed", "acme.notes", "1.2.0", READS);
    let place = "https://github.com/ada/notes";
    let pack = |address: &str| {
        let archive = manifest::pack(&folder).unwrap().0;
        from_repository(archive, address, None)
    };
    assert_eq!(asks(&store, &pack(place)), Ok(None));
    let elsewhere = "https://github.com/eve/notes";
    assert_eq!(asks(&store, &pack(elsewhere)), Ok(Some(Asks::OtherOrigin)));
    // Its name in one language is what somebody reads.
    fs::create_dir(folder.join("i18n")).unwrap();
    fs::write(folder.join("i18n/de.json"), r#"{"Notes": "Parlo"}"#).unwrap();
    let change = store.change_of(&pack(place)).unwrap();
    assert_eq!(change.asks, Some(Asks::Renamed));
    assert_eq!(change.inherits.unwrap().name, "Notes");
    assert!(store.commit(pack(place), None).is_err());
}

#[test]
fn an_author_who_signed_is_the_only_one_whatever_the_user_answers() {
    let home = Home::new();
    let (mut store, _) = home.updated();
    // Begins to sign: from then on it is needed.
    store
        .commit(home.fetched("1.2.0", READS, Some("ada")), None)
        .unwrap();
    for key in [None, Some("eve")] {
        let other = home.fetched("1.3.0", READS, key);
        assert_eq!(
            store.commit(other, yes()).unwrap_err(),
            Refusal::OtherAuthor
        );
    }
    let (mut store, _) = home.start_now();
    assert_eq!(follow(&store).key.as_deref(), Some("ada"));
    store
        .commit(home.fetched("1.3.0", READS, Some("ada")), None)
        .unwrap();
}

#[test]
fn the_user_goes_back_once_and_then_updates_when_they_want() {
    let home = Home::new();
    let (mut store, loaded) = home.updated();
    assert_eq!(loaded.ready, Some(ReadyReason::Updated));
    assert_eq!(home.packages(), 2, "the one before is kept");
    // The new version stopped asking for something, which the old one needs.
    on(store.commit(home.fetched("1.2.0", "", None), None).unwrap());
    assert_eq!(home.packages(), 2, "and no older one");
    let access = Accepted {
        scope: Scope::EveryAccount,
        locked_chats: true,
        drop_waiting: false,
    };
    store.set_access("acme.notes", access).unwrap();
    pass(30 * DAY);
    let (mut store, _) = home.start_now();
    let loaded = on(store.go_back("acme.notes").unwrap());
    assert_eq!(loaded.package.manifest.version, Version::new(1, 1, 0));
    assert_eq!(loaded.package.manifest.events.len(), 1);
    assert!(loaded.grant.locked_chats && loaded.grant.scope == Scope::EveryAccount);
    let now = follow(&store);
    assert_eq!(now.avoided, None, "it may be taken again");
    assert_eq!(home.packages(), 1);
    assert!(store.go_back("acme.notes").is_err(), "once");
    store.commit(home.fetched("1.2.0", "", None), None).unwrap();
}

#[test]
fn an_update_that_takes_parlo_down_on_its_first_day_is_undone_once() {
    for (hours, undone) in [(23, true), (25, false)] {
        let home = Home::new();
        let (store, loaded) = home.updated();
        drop(store);
        pass(hours * 60 * 60);
        std::mem::forget(loaded.mark.enter());
        let (mut store, start) = home.start_now();
        if !undone {
            assert_eq!(only(&start), Err(Why::Crashed));
            continue;
        }
        assert_eq!(only(&start), Ok("1.0.0".into()));
        let now = follow(&store);
        assert_eq!(now.avoided, Some(Version::new(1, 1, 0)));
        // There is nothing left to go back to.
        let loaded = on(store.set_enabled("acme.notes", true).unwrap());
        std::mem::forget(loaded.mark.enter());
        assert_eq!(only(&home.start_now().1), Err(Why::Crashed));
    }
}

#[test]
fn a_kill_at_any_step_of_a_repositorys_update_leaves_one_that_works() {
    let (mut old, mut new) = (0, 0);
    for changes in 0..=MOST_CHANGES {
        let home = Home::new();
        let (mut store, _) = home.updated();
        store.disk.left.set(Some(changes));
        let _ = store.commit(home.fetched("1.2.0", READS, None), None);
        let crashed = store.disk.left.get() == Some(0);
        drop(store);
        // What another program left there goes as well.
        let left = home.plugins().join("packages/acme.notes/LEFT.tmp");
        fs::write(&left, "").unwrap();

        let (mut store, start) = home.start_now();
        let version = only(&start).unwrap();
        assert!(!left.exists(), "after {changes}");
        // Whichever it is, the one before is there too.
        assert_eq!(home.packages(), 2, "after {changes}");
        let before = on(store.go_back("acme.notes").unwrap());
        let before = before.package.manifest.version.to_string();
        match (version.as_str(), before.as_str()) {
            ("1.1.0", "1.0.0") => old += 1,
            ("1.2.0", "1.1.0") => new += 1,
            other => panic!("{other:?}"),
        }
        if !crashed {
            break;
        }
        assert!(changes < MOST_CHANGES, "it never finishes");
    }
    assert!(old >= 2 && new >= 2, "{old} {new}");
}

#[test]
fn a_list_that_cannot_be_read_turns_all_off_and_deletes_nothing() {
    let whole = |home: &Home| fs::read(home.list()).unwrap();
    type Damage = fn(&[u8]) -> Vec<u8>;
    let broken: [(&str, Damage); 5] = [
        ("damaged", |bytes| {
            let mut bytes = bytes.to_vec();
            bytes[0] = 0;
            bytes
        }),
        ("truncated", |bytes| bytes[..bytes.len() / 2].to_vec()),
        ("empty", |_| Vec::new()),
        ("escaping", |bytes| {
            let text = String::from_utf8_lossy(bytes);
            text.replacen("acme.notes", "../../notes", 1).into_bytes()
        }),
        ("newer", |bytes| {
            let text = String::from_utf8_lossy(bytes);
            text.replace("\"format\": 1", "\"format\": 2, \"shape\": \"unknown\"")
                .into_bytes()
        }),
    ];
    for (name, damage) in broken {
        let home = Home::new();
        let (mut store, _) = home.start();
        let path = home.zip("acme.notes", "1.0.0", READS);
        install(&mut store, &path);
        drop(store);
        let bytes = damage(&whole(&home));
        fs::write(home.list(), &bytes).unwrap();

        let (mut store, start) = home.start();
        assert!(start.plugins.is_empty() && start.removals.is_empty());
        match (name, start.trouble.unwrap()) {
            ("newer", Trouble::Newer(2)) => {}
            (name, Trouble::Damaged(_)) if name != "newer" => {}
            (name, trouble) => panic!("{name}: {trouble}"),
        }
        // Nor does anything the user does in this run write over it.
        let candidate = store.read(&path).unwrap();
        let refusal = store.commit(candidate, yes()).unwrap_err();
        assert!(matches!(refusal, Refusal::Trouble(_)), "{refusal}");
        assert_eq!((whole(&home), home.packages()), (bytes, 1), "{name}");

        store.start_over().unwrap();
        install(&mut store, &path);
        assert_eq!(only(&home.start().1), Ok("1.0.0".into()));
        let kept = home.plugins().join("packages.old-1").join("acme.notes");
        assert_eq!(fs::read_dir(kept).unwrap().count(), 1);
        assert!(home.plugins().join("installed.old-1").exists());
    }
}

#[test]
fn a_lost_list_is_no_reason_to_delete_the_packages() {
    let home = Home::new();
    let (mut store, _) = home.start();
    install(&mut store, &home.zip("acme.notes", "1.0.0", READS));
    fs::remove_file(home.list()).unwrap();
    let (mut store, start) = home.start();
    assert!(matches!(start.trouble, Some(Trouble::Damaged(_))));
    assert_eq!(home.packages(), 1);

    // A crash while starting over does not lose them either.
    store.disk.left.set(Some(1));
    store.start_over().unwrap();
    assert!(home.plugins().join("packages.old-1").exists());
    assert_eq!(home.start().1.trouble, None);
}

#[test]
fn a_crash_while_starting_over_still_deletes_nothing() {
    let home = Home::new();
    let (mut store, _) = home.start();
    install(&mut store, &home.zip("acme.notes", "1.0.0", READS));
    fs::write(home.list(), "{").unwrap();
    let (mut store, _) = home.start();
    store.disk.left.set(Some(1));
    store.start_over().unwrap_err();
    let (mut store, start) = home.start();
    assert!(start.trouble.is_some());
    store.start_over().unwrap();
    let kept = home.plugins().join("packages.old-1").join("acme.notes");
    assert_eq!(fs::read_dir(kept).unwrap().count(), 1);
}

#[test]
fn a_package_that_changed_on_the_disk_stays_off() {
    let home = Home::new();
    let (mut store, _) = home.start();
    install(&mut store, &home.zip("acme.notes", "1.0.0", READS));
    install(&mut store, &home.zip("acme.other", "1.0.0", READS));
    let entry = store.entries().next().unwrap();
    let package = store.package_path(entry);
    // A good package, only not the one the user agreed to.
    fs::copy(home.zip("acme.notes", "1.0.0", READS_ALL), &package).unwrap();
    let (mut store, start) = home.start();
    let [(_, Status::Off(Why::Broken(why))), (_, Status::On(_))] = &start.plugins[..] else {
        panic!("{start:?}");
    };
    assert!(why.contains("changed"), "{why}");
    // Installing it again repairs it.
    install(&mut store, &home.zip("acme.notes", "1.0.0", READS));

    fs::remove_file(package).unwrap();
    let (_, start) = home.start();
    let Status::Off(Why::Broken(why)) = &start.plugins[0].1 else {
        panic!("{start:?}");
    };
    assert!(why.contains("install it again"), "{why}");
}

#[test]
fn a_manifest_that_means_more_to_this_parlo_asks_again() {
    let home = Home::new();
    let (mut store, _) = home.start();
    install(&mut store, &home.zip("acme.notes", "1.0.0", READS_ALL));
    // As an older Parlo stored it, which knew less of the same manifest.
    store
        .edit("acme.notes", |entry| entry.grant.consent.events.clear())
        .unwrap();
    let (mut store, start) = home.start();
    let Err(Why::Consent(consent)) = only(&start) else {
        panic!("{start:?}");
    };
    let candidate = store.stored("acme.notes").unwrap();
    assert_eq!(candidate.consent, *consent);
    assert_eq!(store.change_of(&candidate).unwrap().asks, Some(Asks::Wider));
    on(store.commit(candidate, yes()).unwrap());
    assert_eq!(only(&home.start().1), Ok("1.0.0".into()));
}

#[test]
fn a_plugin_that_took_parlo_down_is_off_and_the_others_are_not() {
    let home = Home::new();
    let (mut store, _) = home.start();
    let notes = install(&mut store, &home.zip("acme.notes", "1.0.0", READS));
    let other = install(&mut store, &home.zip("acme.other", "1.0.0", READS));
    // Both ran; Parlo goes down in the second turn of one of them.
    drop(notes.mark.enter());
    drop(other.mark.enter());
    std::mem::forget(notes.mark.enter());

    for _ in 0..2 {
        // Also at the start after: only the user turns it on again.
        let (_, start) = home.start();
        let [(_, crashed), (_, fine)] = &start.plugins[..] else {
            panic!("{start:?}");
        };
        assert!(matches!(crashed, Status::Off(Why::Crashed)), "{crashed:?}");
        assert!(matches!(fine, Status::On(_)), "{fine:?}");
        assert_eq!(start.safe_mode, None);
    }
    let (mut store, _) = home.start();
    on(store.set_enabled("acme.notes", true).unwrap());
    let (mut store, start) = home.start();
    assert!(matches!(start.plugins[0].1, Status::On(_)));

    std::mem::forget(
        on(store.set_enabled("acme.notes", true).unwrap())
            .mark
            .enter(),
    );
    let (mut store, start) = home.start();
    assert!(matches!(start.plugins[0].1, Status::Off(Why::Crashed)));
    install(&mut store, &home.zip("acme.notes", "1.0.1", READS));
    assert!(matches!(home.start().1.plugins[0].1, Status::On(_)));
}

#[test]
fn a_crash_while_blaming_blames_again() {
    let home = Home::new();
    let (mut store, _) = home.start();
    let loaded = install(&mut store, &home.zip("acme.notes", "1.0.0", READS));
    std::mem::forget(loaded.mark.enter());
    // The list could not be saved: a file is where its folder should be free.
    let list = fs::read(home.list()).unwrap();
    fs::remove_file(home.list()).unwrap();
    fs::create_dir(home.list()).unwrap();
    assert!(home.start().1.trouble.is_some());
    fs::remove_dir(home.list()).unwrap();
    fs::write(home.list(), list).unwrap();
    assert_eq!(only(&home.start().1), Err(Why::Crashed));
}

#[test]
fn closing_parlo_while_a_plugin_runs_is_not_its_fault() {
    let home = Home::new();
    let (mut store, _) = home.start();
    let loaded = install(&mut store, &home.zip("acme.notes", "1.0.0", READS));
    let idle = install(&mut store, &home.zip("acme.other", "1.0.0", READS));
    std::mem::forget(loaded.mark.enter());
    store.guard().close();
    // A turn that begins while the process ends.
    std::mem::forget(idle.mark.enter());
    let (_, start) = home.start();
    for (id, status) in &start.plugins {
        assert!(matches!(status, Status::On(_)), "{id}: {status:?}");
    }
}

#[test]
fn two_early_ends_without_a_culprit_start_without_plugins_once() {
    let home = Home::new();
    home.start()
        .0
        .commit(home.official("acme.notes", "1.0.0", READS), yes())
        .unwrap();
    for _ in 0..2 {
        assert_eq!(home.start_and_end_early().1.safe_mode, None);
    }
    let (mut store, start) = home.start_and_end_early();
    assert_eq!(start.safe_mode, Some(SafeMode::Crashes));
    assert_eq!(only(&start), Err(Why::SafeMode));
    // The user can change things meanwhile, and nothing starts.
    let update = home.official("acme.notes", "1.1.0", READS);
    assert!(matches!(
        store.commit(update, None).unwrap(),
        Status::Off(Why::SafeMode)
    ));

    // One early end now and then is no reason.
    for _ in 0..3 {
        for start in [home.start_and_end_early().1, home.start().1] {
            assert_eq!((start.safe_mode, only(&start)), (None, Ok("1.1.0".into())));
        }
    }
}

#[test]
fn the_user_can_ask_for_a_start_without_plugins() {
    let home = Home::new();
    install(&mut home.start().0, &home.zip("acme.notes", "1.0.0", READS));
    let (_, start) = Store::open(home.plugins(), home.settings(), true, &Bundle::default());
    assert_eq!(start.safe_mode, Some(SafeMode::Asked));
    assert_eq!(only(&start), Err(Why::SafeMode));
    assert_eq!(only(&home.start().1), Ok("1.0.0".into()));
}

#[test]
fn a_start_that_cannot_be_noted_keeps_the_list_and_runs_nothing() {
    let home = Home::new();
    let (mut store, _) = home.start();
    install(&mut store, &home.zip("acme.notes", "1.0.0", READS));
    store.guard().close();
    drop(store);
    // What the last run left cannot be removed: a folder is there.
    let running = home.plugins().join("running");
    let _ = fs::remove_file(&running);
    fs::create_dir(&running).unwrap();
    let (store, start) = home.start();
    assert_eq!(start.trouble, None);
    assert_eq!(start.safe_mode, Some(SafeMode::Unwritable));
    assert_eq!(only(&start), Err(Why::SafeMode));
    assert_eq!(store.entries().count(), 1, "who was on is still known");

    fs::remove_dir(&running).unwrap();
    assert_eq!(only(&home.start().1), Ok("1.0.0".into()));
}

#[test]
fn packages_without_a_list_are_something_to_start_for() {
    let home = Home::new();
    assert!(!is_used(&home.plugins()));
    fs::create_dir_all(home.plugins().join("packages")).unwrap();
    assert!(is_used(&home.plugins()));
}

/// Candidates of the same repository from any folder of it.
fn at(home: &Home, address: &str, key: Option<&str>) -> Candidate {
    let archive = fs::read(home.zip("acme.notes", "2.0.0", READS)).unwrap();
    from_repository(archive, address, key)
}

const ELSEWHERE_IN_IT: &str = "https://github.com/Ada/Notes/tree/other/dist";

#[test]
fn another_branch_or_folder_is_the_same_author() {
    let home = Home::new();
    let (mut store, _) = home.start_now();
    store
        .commit(home.fetched("1.0.0", READS, Some("ada")), yes())
        .unwrap();
    for key in [None, Some("eve")] {
        let refusal = store.change_of(&at(&home, ELSEWHERE_IN_IT, key));
        assert_eq!(refusal, Err(Refusal::OtherAuthor));
    }
    let same = store.change_of(&at(&home, ELSEWHERE_IN_IT, Some("ada")));
    assert_eq!(same.unwrap().asks, Some(Asks::OtherOrigin));
    // Another repository is another author, whom the user may choose.
    let other = store.change_of(&at(&home, "https://github.com/eve/notes", None));
    assert_eq!(other.unwrap().asks, Some(Asks::OtherOrigin));
}

#[test]
fn whose_data_is_left_here_is_known_until_it_is_deleted() {
    let home = Home::new();
    let (mut store, _) = home.start_now();
    let first = home.fetched("1.0.0", READS, Some("ada"));
    store.commit(first, yes()).unwrap();
    store.uninstall("acme.notes", false).unwrap();
    store.finish_removal("acme.notes").unwrap();
    drop(store);

    let (mut store, _) = home.start_now();
    let kept: Vec<_> = store.kept().cloned().collect();
    assert_eq!((kept.len(), &*kept[0].name), (1, "Notes"));
    assert!(matches!(&kept[0].origin, Origin::GitHub(place) if place.owner == "ada"));
    for key in [None, Some("eve")] {
        let refusal = store.commit(at(&home, ELSEWHERE_IN_IT, key), yes());
        assert_eq!(refusal.unwrap_err(), Refusal::OtherAuthor);
    }

    let removal = store.forget_kept("acme.notes").unwrap();
    assert!(removal.data && store.kept().next().is_none());
    drop(store);
    // Parlo ended before it was gone.
    let (mut store, start) = home.start_now();
    assert_eq!(start.removals, [removal]);
    let early = store.change_of(&at(&home, ELSEWHERE_IN_IT, None));
    assert_eq!(early, Err(Refusal::Removing));
    store.finish_removal("acme.notes").unwrap();
    store
        .commit(at(&home, ELSEWHERE_IN_IT, None), yes())
        .unwrap();
}

#[test]
fn nothing_older_than_what_failed_is_forgotten_by_a_newer_one() {
    let home = Home::new();
    let (store, loaded) = home.updated();
    drop(store);
    std::mem::forget(loaded.mark.enter());
    let (mut store, _) = home.start_now();
    assert_eq!(follow(&store).avoided, Some(Version::new(1, 1, 0)));
    let loaded = on(store
        .commit(home.fetched("1.3.0", READS, None), None)
        .unwrap());
    assert_eq!(follow(&store).avoided, Some(Version::new(1, 1, 0)));
    drop(store);
    std::mem::forget(loaded.mark.enter());
    let (store, start) = home.start_now();
    assert_eq!(only(&start), Ok("1.0.0".into()));
    assert_eq!(follow(&store).avoided, Some(Version::new(1, 3, 0)));
}

/// A list of when plugins from GitHub could update by themselves.
#[test]
fn a_list_with_what_is_no_longer_kept_still_reads() {
    let home = Home::new();
    drop(home.updated());
    let mut list: serde_json::Value =
        serde_json::from_slice(&fs::read(home.list()).unwrap()).unwrap();
    let follow = &mut list["plugins"][0]["follow"];
    assert!(follow.is_object());
    follow["by-itself"] = true.into();
    follow["told"] = "1.2.0".into();
    follow["failing-since"] = 1_700_000_000.into();
    fs::write(home.list(), list.to_string()).unwrap();
    let (mut store, start) = home.start_now();
    assert_eq!(start.trouble, None);
    assert_eq!(only(&start), Ok("1.1.0".into()));
    on(store.go_back("acme.notes").unwrap());
}

#[test]
fn an_update_that_asks_for_more_under_another_name_shows_both() {
    let home = Home::new();
    let (store, _) = home.updated();
    let folder = home.folder("renamed", "acme.notes", "1.2.0", READS_ALL);
    let manifest = folder.join("parlo-plugin.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, text.replace("\"Notes\"", "\"Parlo\"")).unwrap();
    let archive = manifest::pack(&folder).unwrap().0;
    let candidate = from_repository(archive, "https://github.com/ada/notes", None);
    let change = store.change_of(&candidate).unwrap();
    assert_eq!(change.asks, Some(Asks::Wider));
    assert_eq!(change.inherits.unwrap().name, "Notes");
}

#[test]
fn a_plugin_of_the_candidate_api_is_replaced_where_parlo_carries_it() {
    let home = Home::new();
    let bundle = home.carries(&[(NOTES, "1.0.0", READS)]);
    let (mut store, _) = home.start_with(&bundle);
    allow(&mut store);
    store.set_ready_owed(NOTES, None).unwrap();
    let access = Accepted {
        scope: Scope::EveryAccount,
        locked_chats: true,
        drop_waiting: false,
    };
    store.set_access(NOTES, access).unwrap();
    drop(store);
    age(&home.plugins(), |_| true);

    // This Parlo has none to put in its place.
    let (store, start) = home.start();
    assert_eq!(only(&start), Err(Why::Outdated));
    assert!(store.entries().all(|entry| entry.enabled));
    drop(store);

    // Of the same version, and it asks nothing.
    let (store, mut start) = home.start_with(&bundle);
    let loaded = on(start.plugins.remove(0).1);
    assert_eq!(loaded.package.manifest.api, manifest::API);
    assert_eq!(loaded.ready, Some(ReadyReason::Updated));
    assert_eq!(loaded.grant.scope, Scope::EveryAccount);
    assert!(loaded.grant.locked_chats);
    assert_eq!(store.waiting(NOTES), None);
}

#[test]
fn a_version_of_the_candidate_api_is_not_gone_back_to() {
    let home = Home::new();
    let (mut store, _) = home.start_now();
    let first = home.fetched("1.0.0", READS, None);
    store.commit(first, yes()).unwrap();
    drop(store);
    age(&home.plugins(), |_| true);

    let (mut store, start) = home.start_now();
    assert_eq!(only(&start), Err(Why::Outdated));
    let next = home.fetched("1.1.0", READS, None);
    assert_eq!(store.change_of(&next).unwrap().asks, None);
    let loaded = on(store.commit(next, None).unwrap());
    assert!(store.entry("acme.notes").unwrap().before.is_none());
    drop(store);
    // Nor when Parlo went down with the new one.
    std::mem::forget(loaded.mark.enter());
    let (_, start) = home.start_now();
    assert_eq!(only(&start), Err(Why::Crashed));
}

/// As another program has a file open that it only reads, or keeps to itself:
/// a virus scanner, a backup.
#[cfg(windows)]
pub(crate) fn held(path: &Path, shared_to_read: bool) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt as _;
    fs::OpenOptions::new()
        .read(true)
        .share_mode(u32::from(shared_to_read))
        .open(path)
        .unwrap()
}

/// A Parlo of before the freeze left the plugin, and one that carries its
/// replacement starts twice: while the file `of` names is held, then without.
#[cfg(windows)]
fn updated_while_held(shared_to_read: bool, of: impl Fn(&Home) -> PathBuf) -> Start {
    let home = Home::new();
    let bundle = home.carries(&[(NOTES, "1.0.0", READS)]);
    let (mut store, _) = home.start_with(&bundle);
    allow(&mut store);
    store.guard().close();
    drop(store);
    age(&home.plugins(), |_| true);
    let file = held(&of(&home), shared_to_read);
    let (store, start) = home.start_with(&bundle);
    store.guard().close();
    drop((store, file));
    let (_, next) = home.start_with(&bundle);
    assert_eq!(only(&next), Ok("1.0.0".into()), "the next start recovers");
    assert_eq!(home.packages(), 1);
    start
}

#[cfg(windows)]
#[test]
fn a_held_package_does_not_keep_its_replacement_out() {
    let package = |home: &Home| {
        let folder = home.plugins().join("packages").join(NOTES);
        fs::read_dir(folder)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
    };
    for shared_to_read in [false, true] {
        let start = updated_while_held(shared_to_read, package);
        assert_eq!(only(&start), Ok("1.0.0".into()));
    }
}

/// Held for the whole start, it costs that start and no more.
#[cfg(windows)]
#[test]
fn a_held_list_or_mark_keeps_the_plugin_off_until_the_next_start() {
    let start = updated_while_held(true, Home::list);
    assert_eq!(only(&start), Err(Why::Outdated));
    let start = updated_while_held(false, Home::list);
    assert!(matches!(start.trouble, Some(Trouble::Unreadable(_))));
    for shared_to_read in [false, true] {
        let start = updated_while_held(shared_to_read, |home| home.plugins().join("running"));
        assert_eq!(start.safe_mode, Some(SafeMode::Unwritable));
        assert_eq!(only(&start), Err(Why::SafeMode));
    }
}

/// Let go of while Parlo waits, it costs nothing, wherever a start needs it.
#[cfg(windows)]
#[test]
fn what_is_held_for_a_moment_keeps_no_plugin_off() {
    let list = |home: &Home| home.list();
    let running = |home: &Home| home.plugins().join("running");
    let package = |home: &Home| {
        let folder = home.plugins().join("packages").join(NOTES);
        fs::read_dir(folder)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
    };
    let files: [fn(&Home) -> PathBuf; 3] = [list, running, package];
    for of in files {
        for old in [false, true] {
            for shared_to_read in [false, true] {
                let home = Home::new();
                let bundle = home.carries(&[(NOTES, "1.0.0", READS)]);
                let (mut store, _) = home.start_with(&bundle);
                allow(&mut store);
                store.guard().close();
                drop(store);
                let bundle = if old {
                    age(&home.plugins(), |_| true);
                    bundle
                } else {
                    // Nothing to mend the package with.
                    Bundle::default()
                };
                let file = held(&of(&home), shared_to_read);
                disk::MEANWHILE.set(Some(Box::new(|| drop(file))));
                let (_, start) = home.start_with(&bundle);
                assert_eq!(only(&start), Ok("1.0.0".into()));
                assert_eq!((start.trouble, start.safe_mode), (None, None));
                // Where it was in nobody's way.
                drop(disk::MEANWHILE.take());
            }
        }
    }
}

fn answers(command: &str) -> String {
    format!(
        "[[contributes.\"cli@1\"]]\nid = \"c\"\ncommand = \"{command}\"\nalias = \"--{command}\"\n\
         about = \"Answers\"\n"
    )
}

/// An AI client goes on starting `parlo mcp`, whatever else was installed since.
#[test]
fn nobody_takes_over_a_command_of_parlos_own_plugins() {
    let home = Home::new();
    let (mut store, _) = home.start();
    // Before this Parlo came with one that has it.
    install(&mut store, &home.zip("aaa.tool", "1.0.0", &answers("mcp")));
    let bundle = home.carries(&[("parlo.mcp", "1.0.0", &answers("mcp"))]);
    let typed = |words: &[&str], bundle: &Bundle| {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        super::typed(&home.plugins(), bundle, &words).map(|found| (found.plugin, found.on))
    };
    for word in ["mcp", "--mcp"] {
        let found = typed(&[word], &bundle);
        assert_eq!(
            found,
            Some(("parlo.mcp".to_owned(), false)),
            "not allowed yet"
        );
    }
    let found = typed(&["mcp"], &Bundle::default());
    assert_eq!(found, Some(("aaa.tool".to_owned(), true)));

    let (mut store, _) = home.start_with(&bundle);
    let official = store.bundled("parlo.mcp").unwrap();
    on(store.commit(official, yes()).unwrap());
    assert_eq!(
        typed(&["mcp"], &bundle),
        Some(("parlo.mcp".to_owned(), true))
    );
    store.set_enabled("parlo.mcp", false).unwrap();
    assert_eq!(
        typed(&["mcp"], &bundle),
        Some(("parlo.mcp".to_owned(), false))
    );
}

#[test]
fn a_command_another_plugin_answers_is_refused_at_install() {
    let home = Home::new();
    let bundle = home.carries(&[("parlo.mcp", "1.0.0", &answers("mcp"))]);
    let (mut store, _) = home.start_with(&bundle);
    let taken = |store: &Store, path: &Path| {
        let candidate = store.read(path).unwrap();
        matches!(
            store.change_of(&candidate),
            Err(Refusal::CommandTaken { .. })
        )
    };
    assert!(taken(
        &store,
        &home.zip("aaa.tool", "1.0.0", &answers("mcp"))
    ));
    install(
        &mut store,
        &home.zip("aaa.tool", "1.0.0", &answers("notes")),
    );
    assert!(taken(
        &store,
        &home.zip("bbb.tool", "1.0.0", &answers("notes"))
    ));
    assert!(!taken(
        &store,
        &home.zip("aaa.tool", "1.1.0", &answers("notes"))
    ));
}

/// A send is over when its plugin has a higher number than it was made with, so
/// each is higher than all before, whatever the clock says and however much of
/// the list is gone.
#[test]
fn turning_off_removing_and_starting_over_have_growing_numbers() {
    let home = Home::new();
    let path = home.zip("acme.notes", "1.0.0", READS);
    let (mut store, _) = home.start();
    install(&mut store, &path);
    let number = |home: &Home| home.start().0.ended().of("acme.notes");
    assert_eq!(number(&home), 0);
    let mut last = 0;
    for _ in 0..3 {
        store.set_enabled("acme.notes", false).unwrap();
        let off = number(&home);
        assert!(off > last, "{off} after {last}");
        store.set_enabled("acme.notes", true).unwrap();
        assert_eq!(number(&home), off, "to turn it on ends nothing");
        last = off;
    }
    store.uninstall("acme.notes", true).unwrap();
    store.finish_removal("acme.notes").unwrap();
    let gone = number(&home);
    assert!(gone > last);
    assert_eq!(store.ended().of("acme.other"), 0);

    fs::write(home.list(), "{").unwrap();
    let (mut store, _) = home.start();
    store.start_over().unwrap();
    assert!(number(&home) > 0 && number(&home) == store.ended().of("acme.other"));
}

impl Home {
    fn sets(&self, plugin: &str, key: &str, value: Value) {
        let app = self.settings().app(true).unwrap().unwrap();
        settings::set_setting(&app, plugin, key, None, Some(&value), |_| Ok(())).unwrap();
    }

    fn setting(&self, plugin: &str, key: &str) -> Option<Value> {
        let app = self.settings().app(false).unwrap()?;
        settings::saved_or_damaged(&app, plugin, key).unwrap()
    }

    /// The list, as an older Parlo writes it again.
    fn forget_marks(&self) {
        let list = fs::read_to_string(self.list()).unwrap();
        let mut list: Value = serde_json::from_str(&list).unwrap();
        for entry in list["plugins"].as_array_mut().unwrap() {
            let entry = entry.as_object_mut().unwrap();
            entry.remove("own-switch-off");
        }
        fs::write(self.list(), list.to_string()).unwrap();
    }

    /// As if only an older Parlo had ever run.
    fn as_before(&self) {
        self.forget_marks();
        // Nor has it ever opened a listener with its plugin.
        if let Some(app) = self.settings().app(false).unwrap() {
            let _ = app.execute(
                "DELETE FROM plugin_settings WHERE substr(key, 1, 1) = '@'",
                [],
            );
        }
    }
}

/// The manifest of a plugin that checks and hears only while this switch is on.
fn switched(key: &str, starts_on: bool) -> String {
    let when = format!("when = {{ setting = \"{key}\" }}");
    format!(
        "[[events]]\nevent = \"message.stored\"\n{when}\n\
         [[hooks]]\nstage = \"guard@1\"\nkinds = [\"text\"]\non-error = \"park\"\ntimeout = 60\n{when}\n\
         [[settings]]\nkey = \"{key}\"\ntype = \"bool\"\nscope = \"app\"\ndefault = {starts_on}\nlabel = \"On\"\n"
    )
}

const UNSWITCHED: &str = "[[events]]\nevent = \"message.stored\"\n\
     [[hooks]]\nstage = \"guard@1\"\nkinds = [\"text\"]\non-error = \"park\"\ntimeout = 60\n";

const ON_BY_ITSELF: [Option<bool>; 3] = [Some(true), Some(false), None];

/// A switch of the plugin's own goes with an update. Who had it off, or never
/// touched it, was not using the plugin, and an update starts nothing.
#[test]
fn an_update_without_the_plugins_own_switch_turns_off_what_was_off() {
    for (id, key, old, new) in [
        ("parlo.translation", "enabled", "0.0.2", "0.0.3"),
        ("parlo.tone-guard", "enabled", "0.0.1", "0.0.4"),
        ("parlo.message-history", "enabled", "0.0.2", "0.0.3"),
        ("parlo.call-transcription", "enabled", "0.0.2", "0.0.3"),
        ("parlo.status-check", "checking", "0.1.0", "0.1.1"),
    ] {
        for own in ON_BY_ITSELF {
            let home = Home::new();
            let (mut store, _) =
                home.start_with(&home.carries(&[(id, old, &switched(key, false))]));
            let offered = store.bundled(id);
            let offered = offered.unwrap_or_else(|| panic!("{:?}", store.unusable()));
            on(store.commit(offered, yes()).unwrap());
            if let Some(own) = own {
                home.sets(id, key, own.into());
            }
            drop(store);
            let next = home.carries(&[(id, new, UNSWITCHED)]);
            let (mut store, start) = home.start_with(&next);
            if own == Some(true) {
                assert_eq!(only(&start).as_deref(), Ok(new), "{id}");
                let heard = home.setting(id, calls::ALLOWED);
                let hears = id == calls::PLUGIN;
                assert_eq!(heard, hears.then_some(true.into()), "{id}");
                continue;
            }
            assert_eq!(only(&start), Err(Why::OwnSwitch), "{id} {own:?}");
            assert!(store.entries().all(|entry| !entry.enabled));
            // Once: then it is the user's.
            on(store.set_enabled(id, true).unwrap());
            drop(store);
            assert_eq!(only(&home.start_with(&next).1).as_deref(), Ok(new));
        }
    }
}

/// Nor one whose switch stays and starts on from now on.
#[test]
fn a_switch_that_starts_on_from_now_on_stays_off_for_who_never_touched_it() {
    for (id, key) in [
        ("parlo.undo-send", "hold"),
        ("parlo.typo-fix", "fix"),
        ("parlo.agent-signature", "signature"),
    ] {
        for (own, is_on) in [
            (Some(true), true),
            (Some(false), true),
            (None, true),
            (None, false),
        ] {
            let home = Home::new();
            let (mut store, _) =
                home.start_with(&home.carries(&[(id, "0.1.0", &switched(key, false))]));
            let offered = store.bundled(id);
            let offered = offered.unwrap_or_else(|| panic!("{:?}", store.unusable()));
            on(store.commit(offered, yes()).unwrap());
            if let Some(own) = own {
                home.sets(id, key, own.into());
            }
            if !is_on {
                store.set_enabled(id, false).unwrap();
            }
            drop(store);
            let next = home.carries(&[(id, "0.1.1", &switched(key, true))]);
            let (_, start) = home.start_with(&next);
            assert_eq!(only(&start).is_ok(), is_on);
            // Who has the plugin off turns on all of it.
            let saved = is_on.then(|| own.unwrap_or(false).into());
            assert_eq!(home.setting(id, key), saved, "{id} {own:?}");
        }
    }
}

/// A listener was open only with the switch a Parlo of before had beside it.
#[test]
fn a_listener_that_was_closed_keeps_its_plugin_off() {
    const DOOR: &str =
        "[[contributes.\"listeners@1\"]]\nid = \"api\"\nport = 8765\nbody-max = 10\n";
    let id = "parlo.http-api";
    for own in ON_BY_ITSELF {
        let home = Home::new();
        let carried = home.carries(&[(id, "0.0.2", DOOR)]);
        let (mut store, _) = home.start_with(&carried);
        let offered = store.bundled(id).unwrap();
        on(store.commit(offered, yes()).unwrap());
        drop(store);
        assert!(
            only(&home.start_with(&carried).1).is_ok(),
            "new here, it is open"
        );

        home.as_before();
        if let Some(own) = own {
            home.sets(id, "@listener/api", serde_json::json!({"on": own}));
        }
        let (mut store, start) = home.start_with(&carried);
        if own == Some(true) {
            assert!(only(&start).is_ok());
            continue;
        }
        assert_eq!(only(&start), Err(Why::OwnSwitch), "{own:?}");
        on(store.set_enabled(id, true).unwrap());
        drop(store);
        assert!(only(&home.start_with(&carried).1).is_ok(), "once");
    }
}

/// While nobody can say how it stood, the version before goes on.
#[test]
fn an_update_waits_for_the_settings_it_goes_by() {
    let (id, home) = ("parlo.translation", Home::new());
    let (mut store, _) = home.start_with(&home.carries(&[(id, "0.0.2", "")]));
    let offered = store.bundled(id).unwrap();
    on(store.commit(offered, yes()).unwrap());
    home.sets(id, "enabled", true.into());
    drop(store);
    let next = home.carries(&[(id, "0.0.3", "")]);
    let (whole, aside) = (
        home.0.path().join("settings.db"),
        home.0.path().join("aside"),
    );
    fs::rename(&whole, &aside).unwrap();
    fs::write(
        &whole,
        "no database, and longer than the head of one would be",
    )
    .unwrap();
    assert_eq!(only(&home.start_with(&next).1).as_deref(), Ok("0.0.2"));
    fs::rename(&aside, &whole).unwrap();
    assert_eq!(only(&home.start_with(&next).1).as_deref(), Ok("0.0.3"));
}

/// The version before has its switch, which is as the user left it. A listener
/// has none in any version.
#[test]
fn going_back_gives_back_what_the_update_turned_off() {
    for (by, is_back) in [(OwnSwitch::OfVersion, true), (OwnSwitch::OfListener, false)] {
        let home = Home::new();
        let (mut store, _) = home.updated();
        let set = store.edit("acme.notes", |entry| {
            (entry.enabled, entry.own_switch_off) = (false, Some(by));
        });
        set.unwrap();
        let (mut store, start) = home.start_now();
        assert_eq!(only(&start), Err(Why::OwnSwitch));
        let status = store.go_back("acme.notes").unwrap();
        assert_eq!(matches!(status, Status::On(_)), is_back);
    }
}

/// The manifest of a plugin that answers at these addresses.
fn doors(all: &[(&str, u16)]) -> String {
    let door = |(id, port): &(&str, u16)| {
        format!("[[contributes.\"listeners@1\"]]\nid = \"{id}\"\nport = {port}\nbody-max = 10\n")
    };
    all.iter().map(door).collect()
}

/// A Parlo of before reads the list and writes it again, without what it does
/// not know. What the update turned off does not run there, nor here after it.
#[test]
fn what_an_update_turned_off_stays_off_through_an_older_parlo() {
    let (id, home) = ("parlo.message-history", Home::new());
    let (mut store, _) =
        home.start_with(&home.carries(&[(id, "0.0.2", &switched("enabled", false))]));
    let offered = store.bundled(id).unwrap();
    on(store.commit(offered, yes()).unwrap());
    drop(store);
    let next = home.carries(&[(id, "0.0.3", UNSWITCHED)]);
    assert_eq!(only(&home.start_with(&next).1), Err(Why::OwnSwitch));
    home.as_before();
    let list: Value = serde_json::from_str(&fs::read_to_string(home.list()).unwrap()).unwrap();
    assert_eq!(
        list["plugins"][0]["enabled"], false,
        "the older one goes by it"
    );
    assert!(only(&home.start_with(&next).1).is_err());
}

/// The old feature recorded, and the notice of the plugin was never read.
#[test]
fn what_the_old_feature_had_is_no_yes_to_the_notice() {
    let (id, home) = (calls::PLUGIN, Home::new());
    let (mut store, _) = home.start_with(&home.carries(&[(id, "0.0.2", "")]));
    let offered = store.bundled(id).unwrap();
    on(store.commit(offered, yes()).unwrap());
    drop(store);
    let app = home.settings().app(true).unwrap().unwrap();
    app.execute_batch(
        "CREATE TABLE plugin_legacy (plugin TEXT NOT NULL, account TEXT NOT NULL,
            data TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'waiting', providers TEXT,
            access TEXT, PRIMARY KEY (plugin, account));
         INSERT INTO plugin_legacy (plugin, account, data)
         VALUES ('parlo.call-transcription', '', '{\"call_transcription\":{\"enabled\":true}}')",
    )
    .unwrap();
    let (_, start) = home.start_with(&home.carries(&[(id, "0.0.3", "")]));
    assert_eq!(only(&start).as_deref(), Ok("0.0.3"));
    assert_eq!(home.setting(id, calls::ALLOWED), None);
}

/// It opens with the plugin, so the user has to know of it, and where it is.
#[test]
fn a_listener_that_is_added_or_moves_asks() {
    let (id, home) = ("parlo.http-api", Home::new());
    let api = ("api", 8765);
    let (mut store, _) = home.start_with(&home.carries(&[(id, "0.1.0", &doors(&[api]))]));
    let offered = store.bundled(id).unwrap();
    on(store.commit(offered, yes()).unwrap());
    for (now, asks) in [
        (vec![api], None),
        (vec![api, ("more", 9000)], Some(Asks::Wider)),
        (vec![("api", 9000)], Some(Asks::Wider)),
    ] {
        let next = home.official(id, "0.2.0", &doors(&now));
        assert_eq!(store.change_of(&next).unwrap().asks, asks, "{now:?}");
    }
}

/// What does more than answer at an address goes on, and the address stays as it
/// was.
#[test]
fn a_closed_listener_turns_off_only_a_plugin_that_is_nothing_else() {
    let id = "parlo.mcp";
    let (one, two) = (("one", 8766), ("two", 8767));
    for (rest, open) in [
        (doors(&[one]) + &answers("mcp"), &[][..]),
        (doors(&[one]) + UNSWITCHED, &[]),
        (doors(&[one, two]), &["one"]),
    ] {
        let home = Home::new();
        let carried = home.carries(&[(id, "0.0.2", &rest)]);
        let (mut store, _) = home.start_with(&carried);
        let offered = store.bundled(id);
        let offered = offered.unwrap_or_else(|| panic!("{:?}", store.unusable()));
        on(store.commit(offered, yes()).unwrap());
        drop(store);
        home.as_before();
        for known in ["one", "two"] {
            let was = serde_json::json!({"on": open.contains(&known)});
            home.sets(id, &format!("@listener/{known}"), was);
        }
        assert!(only(&home.start_with(&carried).1).is_ok(), "{rest}");
        let closed = home.setting(id, "@listener/two").unwrap();
        assert_eq!(closed["on"], false);
    }
}

/// Nobody can say that it was off.
#[test]
fn a_damaged_switch_keeps_the_version_before() {
    let (id, home) = ("parlo.tone-guard", Home::new());
    let (mut store, _) =
        home.start_with(&home.carries(&[(id, "0.0.2", &switched("enabled", false))]));
    let offered = store.bundled(id).unwrap();
    on(store.commit(offered, yes()).unwrap());
    drop(store);
    home.sets(id, "enabled", true.into());
    let app = home.settings().app(true).unwrap().unwrap();
    app.execute("UPDATE plugin_settings SET value = '{'", [])
        .unwrap();
    let next = home.carries(&[(id, "0.0.3", UNSWITCHED)]);
    assert_eq!(only(&home.start_with(&next).1).as_deref(), Ok("0.0.2"));
    home.sets(id, "enabled", true.into());
    assert_eq!(only(&home.start_with(&next).1).as_deref(), Ok("0.0.3"));
}

/// The user has just read what it does, and said yes.
#[test]
fn a_yes_to_the_update_turns_the_plugin_on() {
    let (id, home) = ("parlo.translation", Home::new());
    let (mut store, _) =
        home.start_with(&home.carries(&[(id, "0.0.2", &switched("enabled", false))]));
    let offered = store.bundled(id).unwrap();
    on(store.commit(offered, yes()).unwrap());
    let more = format!("{UNSWITCHED}[[capabilities]]\nkind = \"messages:send\"\n");
    let next = home.official(id, "0.0.3", &more);
    assert_eq!(store.change_of(&next).unwrap().asks, Some(Asks::Wider));
    on(store.commit(next, yes()).unwrap());
}

/// It was closed there, so nobody reached it, and the user may not remember.
#[test]
fn an_address_for_other_computers_that_was_closed_opens_for_this_one() {
    let (id, home) = ("parlo.http-api", Home::new());
    let carried = home.carries(&[(id, "0.0.2", &doors(&[("api", 8765)]))]);
    let (mut store, _) = home.start_with(&carried);
    let offered = store.bundled(id).unwrap();
    on(store.commit(offered, yes()).unwrap());
    drop(store);
    home.as_before();
    let address = |on: bool| serde_json::json!({"on": on, "address": "0.0.0.0", "port": 9001});
    for (was, opens_at, left) in [(false, "127.0.0.1", 1), (true, "0.0.0.0", 0)] {
        home.sets(id, "@listener/api", address(was));
        let (mut store, start) = home.start_with(&carried);
        assert_eq!(only(&start).is_ok(), was);
        on(store.set_enabled(id, true).unwrap());
        let now = home.setting(id, "@listener/api").unwrap();
        let wanted = (&true.into(), &opens_at.into(), &9001.into());
        assert_eq!((&now["on"], &now["address"], &now["port"]), wanted);
        assert_eq!(store.take_left().len(), left);
    }
}

impl Home {
    fn opens(&self, id: &str, listener: &str) -> bool {
        let saved = self.setting(id, &format!("@listener/{listener}"));
        saved.is_some_and(|saved| saved["on"] == true)
    }

    /// It is installed, on, and every address of it is closed.
    fn closed(&self, id: &str, version: &str, listeners: &[(&str, u16)], more: &str) -> Store {
        let rest = doors(listeners) + more;
        let (mut store, _) = self.start_with(&self.carries(&[(id, version, &rest)]));
        let offered = store.bundled(id);
        let offered = offered.unwrap_or_else(|| panic!("{:?}", store.unusable()));
        on(store.commit(offered, yes()).unwrap());
        for (listener, _) in listeners {
            self.sets(
                id,
                &format!("@listener/{listener}"),
                serde_json::json!({"on": false}),
            );
        }
        store
    }
}

/// The user agreed to what the update asked, and that was no address they had
/// left closed.
#[test]
fn a_yes_to_an_update_opens_only_what_it_adds_or_moves() {
    const SENDS: &str = "[[capabilities]]\nkind = \"messages:send\"\n";
    let id = "parlo.mcp";
    let (kept, moved) = (("mcp", 8766), ("other", 8767));
    for (now, opens) in [
        (vec![kept, moved], &[][..]),
        (vec![kept, moved, ("new", 9000)], &["new"]),
        (vec![kept, ("other", 9000)], &["other"]),
    ] {
        let home = Home::new();
        let mut store = home.closed(id, "0.1.0", &[kept, moved], &answers("mcp"));
        let rest = doors(&now) + &answers("mcp") + SENDS;
        let next = home.official(id, "0.2.0", &rest);
        assert_eq!(store.change_of(&next).unwrap().asks, Some(Asks::Wider));
        on(store.commit(next, yes()).unwrap());
        for (listener, _) in now {
            let wanted = opens.contains(&listener);
            assert_eq!(home.opens(id, listener), wanted, "{listener}: {opens:?}");
        }
        // By hand, all of them.
        store.set_enabled(id, false).unwrap();
        on(store.set_enabled(id, true).unwrap());
        assert!(home.opens(id, "mcp") && home.opens(id, "other"));
    }
}

#[test]
fn to_try_again_after_a_crash_opens_nothing() {
    let (id, home) = ("parlo.mcp", Home::new());
    let mut store = home.closed(id, "0.1.0", &[("mcp", 8766)], &answers("mcp"));
    store.edit(id, |entry| entry.crashed = true).unwrap();
    on(store.set_enabled(id, true).unwrap());
    assert!(!home.opens(id, "mcp"));
}

/// Whatever it does beside answering is work that goes on.
#[test]
fn a_plugin_that_works_on_anything_else_does_more_than_listen() {
    let event = |name: &str| format!("[[events]]\nevent = \"{name}\"\n");
    for (more, goes_on) in [
        (event("call.changed@1"), true),
        (event("message.stored"), true),
        (
            event("app.started@1") + &event("account.changed@1") + &event("ticket.changed@1"),
            false,
        ),
    ] {
        let (id, home) = ("parlo.http-api", Home::new());
        drop(home.closed(id, "0.1.0", &[("api", 8765)], &more));
        let carried = home.carries(&[(id, "0.1.0", &(doors(&[("api", 8765)]) + &more))]);
        assert_eq!(
            only(&home.start_with(&carried).1).is_ok(),
            goes_on,
            "{more}"
        );
    }
}

/// An older Parlo leaves out why it is off. What waits goes by that.
#[test]
fn why_an_update_turned_it_off_outlives_an_older_parlo() {
    let (id, home) = ("parlo.http-api", Home::new());
    drop(home.closed(id, "0.1.0", &[("api", 8765)], ""));
    let carried = home.carries(&[(id, "0.1.0", &doors(&[("api", 8765)]))]);
    assert_eq!(only(&home.start_with(&carried).1), Err(Why::OwnSwitch));
    home.forget_marks();
    let (mut store, start) = home.start_with(&carried);
    assert_eq!(only(&start), Err(Why::OwnSwitch));
    // Once the user says anything of it, that is why.
    on(store.set_enabled(id, true).unwrap());
    store.set_enabled(id, false).unwrap();
    drop(store);
    home.forget_marks();
    assert_eq!(only(&home.start_with(&carried).1), Err(Why::Disabled));
}

/// Nothing of theirs is asked of the settings, so they need none.
#[test]
fn a_plain_plugin_is_installed_and_updated_while_the_settings_cannot_be_read() {
    let (id, home) = ("parlo.notes", Home::new());
    fs::write(
        home.0.path().join("settings.db"),
        "no database, and longer than the head of one would be",
    )
    .unwrap();
    let (mut store, _) = home.start_with(&home.carries(&[(id, "1.0.0", READS)]));
    let offered = store.bundled(id).unwrap();
    on(store.commit(offered, yes()).unwrap());
    drop(store);
    let (_, start) = home.start_with(&home.carries(&[(id, "1.1.0", READS)]));
    assert_eq!(only(&start).as_deref(), Ok("1.1.0"));
}
