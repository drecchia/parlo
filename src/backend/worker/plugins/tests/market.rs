//! Repositories with many plugins, on a server on this computer: the page, what
//! is asked of whom and when, and the look for newer versions of everything.

use super::github::{never, works};
use super::pair::{TONE_PACKAGE, TRANSLATION, TRANSLATION_PACKAGE};
use super::*;
use crate::plugins::host::market::{Group, Have};
use crate::plugins::host::updates::{Followed, Waiting};
use crate::plugins::manifest::{self, Source};
use crate::plugins::source::list::tests::{index_of, public};
use crate::plugins::source::tests::{GitHub, author, packed, rewritten};
use crate::plugins::source::{OFFICIAL_NAME, Place, Trouble};
use ring::signature::Ed25519KeyPair;

const READS: &str = "[[events]]\nevent = \"message.stored\"\n";
const READS_AND_DRAWS: &str = "[[events]]\nevent = \"message.stored\"\n\
     [[contributes.message-band]]\nid = \"band\"\n";
const OFFICIAL: &str = "drecchia/parlo-plugins/HEAD";
const ADA: &str = "ada/shelf/HEAD";
const EVE: &str = "eve/shelf/HEAD";
const SHOW: &str = "Show the plugins there are";

fn built(id: &str, version: &str) -> Vec<u8> {
    packed(id, version, READS, &works())
}

fn carries(id: &str, version: &str) -> Bundle {
    let package: &[u8] = built(id, version).leak();
    Bundle {
        packages: vec![("one.parlo-plugin", package)].leak(),
        ..Bundle::default()
    }
}

fn place(owner: &str) -> Place {
    Place::parse(&format!("https://github.com/{owner}/shelf")).unwrap()
}

impl Stage {
    async fn with_github(github: &GitHub, ours: Option<&Ed25519KeyPair>, bundle: Bundle) -> Self {
        let mut stage = Self::carrying(Limits::default(), bundle);
        stage.reaches(github, ours);
        stage.open_page().await;
        stage
    }

    fn reaches(&self, github: &GitHub, ours: Option<&Ed25519KeyPair>) {
        self.reaches_at(github.base.clone(), ours);
    }

    fn reaches_at(&self, base: String, ours: Option<&Ed25519KeyPair>) {
        self.shared.follow_at(base, never());
        let keys = ours.into_iter().map(public).collect();
        self.shared
            .files()
            .run(move |files| files.official_by(keys));
    }

    /// Adds a repository of `owner` by its address, as the user does.
    async fn add_repository(&mut self, owner: &str) {
        self.click_on("Add").await;
        self.click_on("Add repository…").await;
        let field = self.see("https://github.com/owner/repository").await;
        self.click(field.center()).await;
        let address = Input::Text(format!("https://github.com/{owner}/shelf"));
        self.turn(vec![address]).await;
        self.click_on("Add repository").await;
        let place = place(owner);
        self.until("the repository", |stage| stage.group(&place).is_some())
            .await;
        // Its plugins are on the list, where the user is then.
        self.see_exactly("Available").await;
    }

    pub(super) fn group(&self, place: &Place) -> Option<&Group> {
        let market = &self.app.plugins.listing.market;
        market.iter().find(|group| group.place == *place)
    }

    fn official(&self) -> &Group {
        self.group(&Place::official()).unwrap()
    }

    pub(super) async fn install_listed(&mut self, place: &Place, id: &'static str) {
        let of = place.clone();
        self.shared
            .files()
            .run(move |files| files.install_listed(&of, id));
        self.click_on("Allow and turn on").await;
        self.until(id, |stage| stage.shared.live(id).is_some())
            .await;
    }

    fn version(&self, id: &str) -> String {
        let live = self.shared.live(id);
        live.map_or_else(String::new, |live| live.manifest.version.to_string())
    }

    pub(super) fn followed(&self, id: &str) -> Followed {
        let rows = &self.app.plugins.listing.rows;
        let row = rows.iter().find(|row| row.id == id).unwrap();
        row.followed.clone().unwrap_or_default()
    }

    /// Every request was answered, and the page shows what came of it.
    async fn answered(&mut self) {
        self.shared.files().ask(|_| ()).await.unwrap();
        self.turn(Vec::new()).await;
        self.until("the answers", |stage| !stage.app.plugins.listing.looking)
            .await;
    }

    pub(super) async fn sweep(&mut self) {
        self.click_on("Look for updates").await;
        // What an earlier look left on the page is not the answer.
        self.shared.files().ask(|_| ()).await.unwrap();
        self.turn(Vec::new()).await;
        self.until("the answers", |stage| {
            let listing = &stage.app.plugins.listing;
            !listing.looking && listing.sweep.is_some_and(|sweep| sweep.left == 0)
        })
        .await;
    }
}

#[tokio::test]
async fn the_official_repository_is_read_when_the_user_opens_it_and_installs_from() {
    let github = GitHub::new();
    let ours = author();
    let (notes, calc) = (built("parlo.notes", "1.0.0"), built("parlo.calc", "0.1.0"));
    github.publish_list(OFFICIAL, 1, &[&notes, &calc], Some(&ours));
    let mut stage = Stage::with_github(&github, Some(&ours), Bundle::default()).await;
    assert!(!stage.sees(OFFICIAL_NAME).await);
    assert_eq!(github.asked(), [""; 0], "nobody asked for it");

    stage.click_on(SHOW).await;
    stage.see_exactly(OFFICIAL_NAME).await;
    stage.see_exactly("Notes 1.0.0").await;
    stage.see_exactly("Notes 0.1.0").await;
    assert!(!stage.sees("ot verified").await);
    // What is typed is looked for, here in the id.
    let field = stage.see("Find a plugin").await;
    stage.click(field.center()).await;
    stage.turn(vec![Input::Text("calc".into())]).await;
    stage.see_exactly("Notes 0.1.0").await;
    assert!(!stage.sees("Notes 1.0.0").await);
    github.asked();

    stage.click_on("Install…").await;
    stage
        .see("From Parlo Plugins Oficial, signed by Parlo's own key.")
        .await;
    assert_eq!(
        github.asked(),
        [format!("/{OFFICIAL}/dist/parlo.calc-0.1.0.parlo-plugin")]
    );
    assert!(
        stage.shared.live("parlo.calc").is_none(),
        "not before a yes"
    );
    stage.click_on("Allow and turn on").await;
    stage
        .see("From Parlo Plugins Oficial · Works in every account")
        .await;
    assert_eq!(stage.version("parlo.calc"), "0.1.0");
    assert_eq!(stage.official().items[1].have, Have::Yes);
}

/// As the official repository is before its first signature.
#[tokio::test]
async fn an_official_list_that_nobody_signed_offers_nothing_and_says_so() {
    let github = GitHub::new();
    let notes = built("parlo.notes", "1.1.0");
    github.publish_list(OFFICIAL, 1, &[&notes], None);
    let bundle = Bundle::default();
    let mut stage = Stage::with_github(&github, Some(&author()), bundle).await;
    stage.click_on(SHOW).await;
    stage
        .see("What is in this repository is not signed yet")
        .await;
    assert!(stage.official().items.is_empty());
    let files = stage.shared.files();
    files.run(|files| files.add_by_address("https://github.com/drecchia/parlo-plugins"));
    stage.see("is on this page from the start").await;
}

/// One that is wrongly signed offers nothing, and what is there goes on.
#[tokio::test]
async fn an_official_list_by_somebody_else_changes_nothing() {
    let github = GitHub::new();
    let (ours, eve) = (author(), author());
    let bundle = carries("parlo.notes", "1.0.0");
    let mut stage = Stage::with_github(&github, Some(&ours), bundle).await;
    stage.click_on("Turn on…").await;
    stage.click_on("Allow and turn on").await;
    stage.see("Came with Parlo · Works in every account").await;
    let newer = built("parlo.notes", "6.6.6");
    for (key, why) in [
        (None, Trouble::Unsigned),
        (Some(&eve), Trouble::BadSignature),
    ] {
        github.publish_list(OFFICIAL, 9, &[&newer], key);
        stage.sweep().await;
        let followed = stage.followed("parlo.notes");
        assert_eq!(followed.trouble, Some(why));
        assert!(followed.waiting.is_none());
        assert!(!github.asked().iter().any(|path| path.contains("6.6.6")));
    }
    stage.click_on(SHOW).await;
    stage
        .see("The signature at this address is missing or")
        .await;
    assert!(!stage.sees("6.6.6").await);
    assert_eq!(stage.version("parlo.notes"), "1.0.0");
}

/// The plugins that came inside Parlo, when a later one carries none.
#[tokio::test]
async fn what_came_inside_parlo_is_updated_from_the_repository_and_goes_on_without_it() {
    let github = GitHub::new();
    let ours = author();
    let bundle = carries("parlo.notes", "1.0.0");
    let mut stage = Stage::with_github(&github, Some(&ours), bundle).await;
    stage.click_on("Turn on…").await;
    stage.click_on("Allow and turn on").await;
    stage.see("Came with Parlo · Works in every account").await;
    let newer = built("parlo.notes", "1.0.1");
    github.publish_list(OFFICIAL, 1, &[&newer], Some(&ours));
    stage.sweep().await;
    stage.see_exactly("From 1.0.0 to 1.0.1").await;
    assert!(stage.app.plugins.question.is_none());
    stage.click_on("Update").await;
    stage
        .until("the update", |stage| {
            stage.version("parlo.notes") == "1.0.1"
        })
        .await;
    stage.see_exactly("Updated from 1.0.0 to 1.0.1").await;

    github.delete();
    for bundle in [carries("parlo.notes", "1.0.0"), Bundle::default()] {
        stage.bundle = bundle;
        stage.restart().await;
        stage.reaches(&github, Some(&ours));
        stage.open_page().await;
        stage
            .until("the plugin", |stage| {
                stage.version("parlo.notes") == "1.0.1"
            })
            .await;
        assert!(!stage.sees("Turn on…").await);
    }
    stage.configure("parlo.notes");
    stage.click_in_view("Go back to 1.0.0").await;
    stage
        .until("the one before", |stage| {
            stage.version("parlo.notes") == "1.0.0"
        })
        .await;
    stage.open_page().await;
    stage.see("Came with Parlo · Works in every account").await;
}

/// The nine plugins of Parlo's own, as they came inside one of before.
const INSIDE: Bundle = Bundle {
    packages: &[
        ("a.parlo-plugin", adoption::TRANSCRIPTION_PACKAGE),
        ("b.parlo-plugin", TRANSLATION_PACKAGE),
        ("c.parlo-plugin", TONE_PACKAGE),
        ("d.parlo-plugin", adoption::HISTORY_PACKAGE),
        ("e.parlo-plugin", adoption::TOOLS_PACKAGE),
        (
            "f.parlo-plugin",
            include_bytes!(
                "../../../../../tests/fixtures/plugins/parlo.http-api-0.0.1.parlo-plugin"
            ),
        ),
        (
            "g.parlo-plugin",
            include_bytes!("../../../../../tests/fixtures/plugins/parlo.mcp-0.0.1.parlo-plugin"),
        ),
        (
            "h.parlo-plugin",
            include_bytes!(
                "../../../../../tests/fixtures/plugins/parlo.call-transcription-0.0.1.parlo-plugin"
            ),
        ),
        (
            "i.parlo-plugin",
            include_bytes!(
                "../../../../../tests/fixtures/plugins/parlo.cross-account-forward-0.0.1.parlo-plugin"
            ),
        ),
    ],
    built_in: |_| false,
};

impl Stage {
    /// What the user chose and what the plugins keep: the list of them without
    /// what each is still to be told, their settings and their records.
    fn kept(&self) -> (serde_json::Value, Vec<String>, Vec<String>) {
        let list = self.folder.path().join("plugins/installed.json");
        let mut list: serde_json::Value =
            serde_json::from_slice(&std::fs::read(list).unwrap()).unwrap();
        for entry in list["plugins"].as_array_mut().unwrap() {
            entry.as_object_mut().unwrap().remove("ready");
        }
        let rows = |data: &Connection, query: &str| {
            let mut rows = data.prepare(query).unwrap();
            let rows = rows.query_map([], |row| row.get(0)).unwrap();
            rows.collect::<Result<Vec<String>, _>>().unwrap()
        };
        let app = Connection::open(self.folder.path().join("plugins.db")).unwrap();
        let settings = "SELECT plugin || ' ' || key || ' ' || chat || ' ' || value
                        FROM plugin_settings ORDER BY 1";
        // A plugin may write others of its own at any time.
        let records = "SELECT plugin || ' ' || value FROM plugin_records
                       WHERE key = 'kept' ORDER BY 1";
        let archive = self.worker.archive.plugin_data();
        (list, rows(&app, settings), rows(archive, records))
    }

    fn all_run(&self, ids: &[String], version: &str) -> bool {
        ids.iter().all(|id| self.version(id) == version)
    }
}

/// Parlo's own plugins left its executable. Who has them keeps them as they
/// are, and gets newer ones from the repository.
#[tokio::test]
async fn what_came_inside_goes_on_in_a_parlo_with_nothing_inside() {
    let mut stage = Stage::carrying(Limits::default(), INSIDE);
    stage.connect().await;
    let ids: Vec<String> = INSIDE
        .packages
        .iter()
        .map(|(_, package)| {
            manifest::unpack(package, Source::Official)
                .unwrap()
                .manifest
                .id
        })
        .collect();
    for id in ids.clone() {
        let offered = id.clone();
        stage
            .shared
            .files()
            .run(move |files| files.propose_bundled(&offered));
        stage
            .until("the consent", |stage| stage.app.plugins.question.is_some())
            .await;
        stage.shared.files().run(|files| {
            files.answer(Some(Accepted {
                scope: Scope::EveryAccount,
                locked_chats: false,
                drop_waiting: false,
            }));
        });
        stage
            .until(&id, |stage| stage.version(&id) == "0.0.1")
            .await;
        let record = "INSERT INTO plugin_records (plugin, key, chat, message, value)
                      VALUES (?1, 'kept', '', '', '1')";
        let archive = stage.worker.archive.plugin_data();
        crate::plugins::data::ensure_tables(archive).unwrap();
        archive.execute(record, [&id]).unwrap();
    }
    stage
        .shared
        .files()
        .run(|files| files.set_setting(TRANSLATION, "my-language", serde_json::json!("fr")));
    stage.shared.files().ask(|_| ()).await.unwrap();
    let before = stage.kept();
    assert!(
        before.1.iter().any(|saved| saved.contains("fr")),
        "{before:?}"
    );

    stage.bundle = Bundle::default();
    stage.restart().await;
    stage.connect().await;
    stage
        .until("the plugins", |stage| stage.all_run(&ids, "0.0.1"))
        .await;
    assert!(stage.app.plugins.question.is_none());
    assert_eq!(stage.kept(), before);
    let github = GitHub::new();
    // Before there is a key, and before the list is there.
    stage
        .app
        .actions
        .push(Action::Open(crate::model::Page::Plugins));
    for ours in [None, Some(author())] {
        stage.reaches(&github, ours.as_ref());
        stage.see_exactly("Installed").await;
        stage.see("Came with Parlo · Works in every account").await;
        stage.sweep().await;
        assert!(stage.all_run(&ids, "0.0.1"));
    }

    let newer: Vec<Vec<u8>> = INSIDE
        .packages
        .iter()
        .map(|(_, package)| {
            rewritten(package, |name, content| {
                if name != "parlo-plugin.toml" {
                    return content;
                }
                let text = String::from_utf8(content).unwrap();
                text.replacen("version = \"0.0.1\"", "version = \"0.0.2\"", 1)
                    .into_bytes()
            })
        })
        .collect();
    let newer: Vec<&[u8]> = newer.iter().map(Vec::as_slice).collect();
    let ours = author();
    github.publish_list(OFFICIAL, 1, &newer, Some(&ours));
    stage.reaches(&github, Some(&ours));
    stage.sweep().await;
    for id in &ids {
        let waiting = stage.followed(id).waiting;
        assert!(
            matches!(waiting, Some(Waiting::Update(_))),
            "{id}: {waiting:?}"
        );
    }
    stage.shared.files().run(|files| files.update_all());
    stage
        .until("the updates", |stage| stage.all_run(&ids, "0.0.2"))
        .await;
    let (_, settings, records) = stage.kept();
    assert_eq!((settings, records), (before.1, before.2));
}

/// A repository, and everything that can become of a look at many.
#[tokio::test]
async fn update_all_takes_what_asks_nothing_and_one_failure_stops_no_other() {
    let github = GitHub::new();
    let ada = author();
    let ids = ["acme.one", "acme.two", "acme.more", "acme.wrong"];
    let old = ids.map(|id| built(id, "1.0.0"));
    let old: Vec<&[u8]> = old.iter().map(Vec::as_slice).collect();
    github.publish_list(ADA, 1, &old, Some(&ada));
    github.publish_list(EVE, 1, &[&built("eve.away", "1.0.0")], None);
    let mut stage = Stage::with_github(&github, None, Bundle::default()).await;
    stage.add_repository("ada").await;
    stage
        .see("Not verified by anyone. Its author signs it.")
        .await;
    for id in ids {
        stage.install_listed(&place("ada"), id).await;
    }
    stage.add_repository("eve").await;
    stage.install_listed(&place("eve"), "eve.away").await;
    // Nobody is asked about one from a file, which the page says.
    let file = stage.folder.path().join("alone.parlo-plugin");
    std::fs::write(&file, built("ada.alone", "1.0.0")).unwrap();
    stage.shared.files().run(move |files| files.propose(&file));
    stage.click_on("Allow and turn on").await;
    stage
        .until("the lone one", |stage| {
            stage.version("ada.alone") == "1.0.0"
        })
        .await;
    stage.sweep().await;
    stage.see("From a file, so nobody was asked: Notes.").await;
    stage.see_exactly("No newer version was found.").await;

    let new = [
        built("acme.one", "1.1.0"),
        built("acme.two", "1.1.0"),
        packed("acme.more", "1.1.0", READS_AND_DRAWS, &works()),
        built("acme.wrong", "1.1.0"),
    ];
    let new: Vec<&[u8]> = new.iter().map(Vec::as_slice).collect();
    github.publish_list(ADA, 2, &new, Some(&ada));
    let wrong = format!("{ADA}/dist/acme.wrong-1.1.0.parlo-plugin");
    github.put(&wrong, 200, built("acme.wrong", "6.6.6"));
    github.put(&format!("{EVE}/parlo-plugins.json"), 503, Vec::new());
    github.asked();
    stage.sweep().await;
    let asked = github.asked();
    let lists = asked
        .iter()
        .filter(|path| path.ends_with("parlo-plugins.json"));
    assert_eq!(lists.count(), 2, "one for each repository: {asked:?}");
    stage.see("It asks for more than you agreed to: ").await;
    stage.see("What was downloaded is not the plugin").await;
    stage.see("GitHub could not be reached").await;
    assert!(stage.app.toasts.is_empty());
    let all = ids.iter().chain(&["eve.away", "ada.alone"]);
    assert!(all.clone().all(|id| stage.version(id) == "1.0.0"));

    stage.click_on("Update all").await;
    for id in ["acme.one", "acme.two"] {
        stage.until(id, |stage| stage.version(id) == "1.1.0").await;
    }
    assert!(!stage.sees("Update all").await);
    for id in ["acme.more", "acme.wrong", "eve.away", "ada.alone"] {
        assert_eq!(stage.version(id), "1.0.0", "{id}");
    }
    let trouble = |stage: &Stage, id| stage.followed(id).trouble;
    assert_eq!(trouble(&stage, "acme.wrong"), Some(Trouble::AnotherPackage));
    assert_eq!(trouble(&stage, "eve.away"), Some(Trouble::NoAnswer));
    assert!(stage.app.plugins.question.is_none(), "it asked for nothing");

    stage.click_on("Review the update").await;
    stage.click_on("Allow and update").await;
    stage
        .until("the other", |stage| stage.version("acme.more") == "1.1.0")
        .await;
}

#[tokio::test]
async fn the_last_lists_are_there_without_a_network_until_somebody_changes_them() {
    let github = GitHub::new();
    let ours = author();
    let notes = built("parlo.notes", "1.0.0");
    github.publish_list(OFFICIAL, 5, &[&notes], Some(&ours));
    github.publish_list(ADA, 5, &[&built("acme.one", "1.0.0")], None);
    let mut stage = Stage::with_github(&github, Some(&ours), Bundle::default()).await;
    stage.add_repository("ada").await;
    stage.see("List of: Today, ").await;
    stage
        .until("both lists", |stage| {
            let market = &stage.app.plugins.listing.market;
            market.iter().all(|group| group.seen.is_some())
        })
        .await;

    let nobody = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}", nobody.local_addr().unwrap());
    drop(nobody);
    let forge = |folder: &Path| {
        let kept = std::fs::read_dir(folder.join("plugins/repositories")).unwrap();
        for file in kept.flatten() {
            let text = std::fs::read_to_string(file.path()).unwrap();
            let changed = text.replace("Takes notes", "Takes money");
            assert_ne!(changed, text);
            std::fs::write(file.path(), changed).unwrap();
        }
    };
    for (forged, items) in [(false, 1), (true, 0)] {
        stage
            .restart_after(|folder| {
                if forged {
                    forge(folder);
                }
            })
            .await;
        stage.reaches_at(base.clone(), Some(&ours));
        stage.open_page().await;
        // The list is still open: this is the same thread's page.
        stage.shared.files().run(|files| files.show_market());
        stage.see_exactly(OFFICIAL_NAME).await;
        if !forged {
            stage.see("List of: Today, ").await;
            stage.click_on("Read the lists again").await;
        }
        stage.see("GitHub could not be reached").await;
        for place in [Place::official(), place("ada")] {
            let group = stage.group(&place).unwrap();
            assert_eq!(group.items.len(), items, "{}", group.name);
            assert_eq!(group.seen.is_some(), items > 0);
        }
        assert!(!stage.sees("Takes money").await);
    }
}

/// The same id in two repositories is one plugin, and the user hears whose
/// place the other would take.
#[tokio::test]
async fn two_repositories_with_the_same_id_are_told_apart() {
    let github = GitHub::new();
    github.publish_list(ADA, 1, &[&built("acme.one", "1.0.0")], None);
    github.publish_list(EVE, 1, &[&built("acme.one", "2.0.0")], None);
    let mut stage = Stage::with_github(&github, None, Bundle::default()).await;
    stage.add_repository("ada").await;
    stage.install_listed(&place("ada"), "acme.one").await;
    stage.add_repository("eve").await;
    let have = |stage: &Stage, owner| stage.group(&place(owner)).unwrap().items[0].have;
    assert_eq!(have(&stage, "ada"), Have::Yes);
    assert_eq!(have(&stage, "eve"), Have::Another);
    // No update comes from there.
    stage.sweep().await;
    assert!(stage.followed("acme.one").waiting.is_none());

    stage
        .shared
        .files()
        .run(|files| files.install_listed(&place("eve"), "acme.one"));
    stage
        .see("It comes from another place than the one you have.")
        .await;
    stage.click_on("Not now").await;
    assert_eq!(stage.version("acme.one"), "1.0.0");

    // Without the repository the plugin goes on, and says why it is not updated.
    github.publish_list(ADA, 2, &[&built("acme.one", "1.1.0")], None);
    stage
        .shared
        .files()
        .run(|files| files.remove_repository(&place("ada")));
    stage.see("You took its repository from the list").await;
    github.asked();
    stage.shared.files().run(|files| files.look_for_updates());
    stage
        .until("the other's answer", |stage| {
            github.has_been_asked(1) && !stage.app.plugins.listing.looking
        })
        .await;
    assert!(github.asked().iter().all(|path| path.starts_with("/eve/")));
    assert_eq!(stage.version("acme.one"), "1.0.0");
    stage.add_repository("ada").await;
    stage.sweep().await;
    stage.see_exactly("From 1.0.0 to 1.1.0").await;
}

/// The user stops trusting an author after Parlo saw a newer version.
#[tokio::test]
async fn a_repository_that_was_removed_installs_nothing_more() {
    let github = GitHub::new();
    let old = [built("acme.one", "1.0.0"), built("acme.two", "1.0.0")];
    github.publish_list(ADA, 1, &[&old[0], &old[1]], None);
    let mut stage = Stage::with_github(&github, None, Bundle::default()).await;
    stage.add_repository("ada").await;
    stage.install_listed(&place("ada"), "acme.one").await;
    github.publish_list(ADA, 2, &[&built("acme.one", "1.1.0"), &old[1]], None);
    stage.sweep().await;
    assert!(stage.followed("acme.one").waiting.is_some());

    github.asked();
    stage.shared.files().run(|files| {
        // Its download is under way.
        files.install_listed(&place("ada"), "acme.two");
        files.remove_repository(&place("ada"));
        files.update("acme.one");
        files.update_all();
    });
    stage
        .until("the download", |_| github.has_been_asked(1))
        .await;
    stage.see("You took its repository from the list").await;
    assert!(!stage.sees("Allow and turn on").await);
    assert!(stage.app.plugins.question.is_none());
    assert_eq!(stage.version("acme.one"), "1.0.0");
    assert!(stage.followed("acme.one").waiting.is_none());
    assert_eq!(crate::ui::settings::plugins::updates(&stage.app), 0);
    // Added again, it is looked at anew.
    stage.add_repository("ada").await;
    assert!(stage.followed("acme.one").waiting.is_none());
}

/// What a plugin did behind a switch of its own, the user agreed to. An update
/// without the switch does not call it new.
#[tokio::test]
async fn the_list_of_updates_names_only_what_is_new() {
    const ID: &str = "parlo.status-check";
    let github = GitHub::new();
    let ours = author();
    let switched = "[[events]]\nevent = \"message.stored\"\nwhen = { setting = \"checking\" }\n\
         [[settings]]\nkey = \"checking\"\ntype = \"bool\"\nscope = \"app\"\n\
         default = false\nlabel = \"On\"\n";
    let old = packed(ID, "0.1.0", switched, &works());
    github.publish_list(OFFICIAL, 1, &[&old], Some(&ours));
    let mut stage = Stage::with_github(&github, Some(&ours), Bundle::default()).await;
    stage.shared.files().run(|files| files.read_repositories());
    stage.answered().await;
    stage.install_listed(&Place::official(), ID).await;
    let new = packed(ID, "0.1.1", READS_AND_DRAWS, &works());
    github.publish_list(OFFICIAL, 2, &[&new], Some(&ours));
    stage.sweep().await;
    let Some(Waiting::Consent { more, .. }) = stage.followed(ID).waiting else {
        panic!("{:?}", stage.followed(ID));
    };
    assert!(more.contains(&"Show content of its own under messages"));
    let known = "Run whenever a message is received or sent";
    assert!(!more.contains(&known), "{more:?}");
}

/// What waits for a call to end, or for an answer, goes with its repository.
#[tokio::test]
async fn what_waits_goes_with_the_repository_that_is_removed() {
    let github = GitHub::new();
    let old = ["acme.one", "acme.two", "acme.three"].map(|id| built(id, "1.0.0"));
    github.publish_list(ADA, 1, &[&old[0], &old[1], &old[2]], None);
    github.publish_list(EVE, 1, &[&built("acme.four", "1.0.0")], None);
    let mut stage = Stage::with_github(&github, None, Bundle::default()).await;
    stage.add_repository("ada").await;
    stage.add_repository("eve").await;
    stage.install_listed(&place("ada"), "acme.one").await;
    github.publish_list(
        ADA,
        2,
        &[&built("acme.one", "1.1.0"), &old[1], &old[2]],
        None,
    );
    stage.sweep().await;

    let call_over = stage.shared.hears_for_test("acme.one");
    stage.shared.files().run(|files| files.update("acme.one"));
    stage.see("is updated once that is over").await;
    for (owner, id) in [
        ("ada", "acme.two"),
        ("ada", "acme.three"),
        ("eve", "acme.four"),
    ] {
        stage
            .shared
            .files()
            .run(move |files| files.install_listed(&place(owner), id));
        stage.answered().await;
    }
    let asks = |stage: &Stage| {
        stage
            .app
            .plugins
            .question
            .as_ref()
            .map(|asks| asks.id.clone())
    };
    assert_eq!(asks(&stage).as_deref(), Some("acme.two"));

    stage
        .shared
        .files()
        .run(|files| files.remove_repository(&place("ada")));
    stage.answered().await;
    assert_eq!(asks(&stage).as_deref(), Some("acme.four"));
    call_over();
    stage.answered().await;
    assert_eq!(stage.version("acme.one"), "1.0.0");
    stage.click_on("Not now").await;
    stage.answered().await;
    assert_eq!(asks(&stage), None);
}

/// What was asked before a repository was removed is no answer to who adds it
/// again.
#[tokio::test]
async fn a_repository_that_was_added_again_starts_over() {
    let github = GitHub::new();
    let (old, new) = (built("acme.one", "1.0.0"), built("acme.one", "1.1.0"));
    github.publish_list(ADA, 1, &[&old], None);
    let mut stage = Stage::with_github(&github, None, Bundle::default()).await;
    stage.add_repository("ada").await;
    stage.install_listed(&place("ada"), "acme.one").await;
    github.publish_list(ADA, 2, &[&new], None);
    // It knows this list, so the look gets a 304 and only the package is new.
    stage.shared.files().run(|files| files.read_repositories());
    stage.answered().await;
    github.asked();
    github.hold(Some(".parlo-plugin"));
    stage.click_on("Look for updates").await;
    stage
        .until("the download", |_| github.has_been_asked(3))
        .await;

    stage
        .shared
        .files()
        .run(|files| files.remove_repository(&place("ada")));
    stage.see("You took its repository from the list").await;
    github.publish_list(ADA, 3, &[&old], None);
    // The page does not offer this while it looks.
    stage
        .shared
        .files()
        .run(|files| files.add_by_address("https://github.com/ada/shelf"));
    stage
        .until("the repository", |stage| {
            stage.group(&place("ada")).is_some()
        })
        .await;
    github.hold(None);
    stage.answered().await;
    let followed = stage.followed("acme.one");
    assert_eq!((followed.waiting, followed.trouble), (None, None));
    assert_eq!(stage.app.plugins.listing.sweep.unwrap().left, 0);
}

#[tokio::test]
async fn a_newer_version_for_a_newer_parlo_is_not_called_none() {
    let github = GitHub::new();
    github.publish_list(ADA, 1, &[&built("acme.one", "1.0.0")], None);
    let mut stage = Stage::with_github(&github, None, Bundle::default()).await;
    stage.add_repository("ada").await;
    stage.install_listed(&place("ada"), "acme.one").await;
    let (old, new) = (built("acme.one", "1.0.0"), built("acme.one", "2.0.0"));
    let mut index = index_of(2, &[&old, &new]);
    index["plugins"][0]["versions"][1]["needs"] = ["option:tomorrow@1"].as_slice().into();
    github.publish_index(ADA, &index, None);
    stage.sweep().await;
    stage
        .see_exactly("Version 2.0.0 needs a newer Parlo.")
        .await;
    assert!(!stage.sees("No newer version was found.").await);
}

#[tokio::test]
async fn a_repository_that_names_plugins_of_parlo_is_not_added() {
    let github = GitHub::new();
    let eve = author();
    github.publish_list(EVE, 1, &[&built("parlo.notes", "1.0.0")], Some(&eve));
    let mut stage = Stage::with_github(&github, Some(&author()), Bundle::default()).await;
    stage
        .shared
        .files()
        .run(|files| files.add_by_address("https://github.com/eve/shelf"));
    stage.see("plugins that call themselves Parlo's own").await;
    assert!(stage.group(&place("eve")).is_none());
    // Neither is an index that grows one later taken.
    github.publish_list(EVE, 1, &[&built("eve.fine", "1.0.0")], Some(&eve));
    stage.add_repository("eve").await;
    let mut index = index_of(2, &[&built("eve.fine", "1.0.0")]);
    index["plugins"][0]["id"] = "parlo.fine".into();
    github.publish_index(EVE, &index, Some(&eve));
    stage.shared.files().run(|files| files.read_repositories());
    stage
        .until("the refusal", |stage| {
            let group = stage.group(&place("eve")).unwrap();
            group.trouble == Some(Trouble::OfficialIds)
        })
        .await;
    assert_eq!(stage.group(&place("eve")).unwrap().items[0].id, "eve.fine");
}
