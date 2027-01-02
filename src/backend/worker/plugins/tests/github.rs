//! A repository of one plugin on GitHub, which here is a server on this
//! computer.

use super::*;
use crate::model::Page;
use crate::plugins::host::updates::Pace;
use crate::plugins::source::tests::{GitHub, author, packed as notes};
use crate::plugins::source::{Place, Trouble};
use crate::ui::settings::plugins::updates;

pub(super) const ID: &str = "acme.notes";
pub(super) const HERE: &str = "ada/notes/HEAD";
const ADDRESS: &str = "https://github.com/ada/notes";
const READS: &str = "[[events]]\nevent = \"message.stored\"\n";
const READS_AND_DRAWS: &str = "[[events]]\nevent = \"message.stored\"\n\
     [[contributes.message-band]]\nid = \"band\"\n";

/// The runtime's guest, which answers whatever it is asked.
pub(super) fn works() -> Vec<u8> {
    wat::parse_str(include_str!("../../../../plugins/runtime/tests/guest.wat")).unwrap()
}

/// So late that only what a test asks for happens.
pub(super) fn never() -> Pace {
    let day = Duration::from_secs(24 * 60 * 60);
    Pace {
        first: day..day,
        daily: day..day,
    }
}

impl Stage {
    pub(super) async fn on_github(github: &GitHub, pace: Pace) -> Self {
        let mut stage = Self::new();
        stage.shared.follow_at(github.base.clone(), pace);
        stage.open_page().await;
        stage
    }

    /// Adds the repository and its plugin, and allows it.
    pub(super) async fn add(&mut self) {
        self.shared
            .files()
            .run(|files| files.add_by_address(ADDRESS));
        let place = Place::parse(ADDRESS).unwrap();
        self.until("the repository", |stage| stage.group(&place).is_some())
            .await;
        self.install_listed(&place, ID).await;
        assert!(self.runs("1.0.0"));
    }

    pub(super) fn runs(&self, version: &str) -> bool {
        self.shared
            .live(ID)
            .is_some_and(|live| live.manifest.version.to_string() == version)
    }
}

#[tokio::test]
async fn a_repository_is_added_by_its_address_and_the_consent_says_whose_it_is() {
    let github = GitHub::new();
    github.publish(HERE, &notes(ID, "1.0.0", READS, &works()), None);
    let mut stage = Stage::on_github(&github, never()).await;
    stage.click_on("Add").await;
    stage.click_on("Add repository…").await;
    // The field has the keyboard already.
    stage.see("https://github.com/owner/repository").await;
    let type_in = |text: &str| vec![Input::Text(text.into())];
    stage.turn(type_in(ADDRESS)).await;
    stage.click_on("Add repository").await;
    stage.see_exactly("A shelf").await;
    stage.click_on("Install…").await;

    stage
        .see("From GitHub, not verified by anyone. Install it")
        .await;
    stage.see_exactly("github.com/ada/notes").await;
    assert!(stage.sees("It is not signed: whoever controls").await);
    assert!(
        stage
            .sees("It installs one only when you click Update.")
            .await
    );
    assert!(stage.shared.live(ID).is_none(), "not before the answer");
    stage.click_on("Allow and turn on").await;
    stage
        .see("From GitHub, not verified by anyone · Works in every account")
        .await;
    assert!(stage.runs("1.0.0"));

    for (address, why) in [
        (
            "https://example.com/ada/notes",
            "This is not the address of a repository",
        ),
        (
            "https://github.com/ada/empty",
            "There are no plugins at this address.",
        ),
    ] {
        stage
            .shared
            .files()
            .run(move |files| files.add_by_address(address));
        stage.see(why).await;
    }
}

/// Its author signs it, and it asks for nothing: it waits all the same.
#[tokio::test]
async fn a_signed_update_is_only_told_of_until_the_user_takes_it() {
    let github = GitHub::new();
    let ada = author();
    github.publish(HERE, &notes(ID, "1.0.0", READS, &works()), Some(&ada));
    let mut stage = Stage::on_github(&github, never()).await;
    stage.add().await;
    stage.click_on("Look for updates").await;
    stage.see("No newer version was found.").await;
    assert_eq!(updates(&stage.app), 0);

    github.publish(HERE, &notes(ID, "1.1.0", READS, &works()), Some(&ada));
    // A start, then one day after the other.
    stage.restart().await;
    stage.shared.follow_at(github.base.clone(), always());
    stage.app.actions.push(Action::Open(Page::Plugins));
    stage.see_exactly("From 1.0.0 to 1.1.0").await;
    stage.see_exactly("Version 1.1.0 is available.").await;
    assert_eq!(updates(&stage.app), 1);
    github.asked();
    stage
        .until("more looks", |_| github.has_been_asked(3))
        .await;
    assert!(stage.runs("1.0.0"), "nobody asked for it");
    assert!(stage.app.toasts.is_empty(), "it is said nowhere else");
    assert!(stage.app.plugins.question.is_none());

    stage.click_on("Update").await;
    stage.until("the update", |stage| stage.runs("1.1.0")).await;
    stage.see_exactly("Updated from 1.0.0 to 1.1.0").await;
    assert_eq!(updates(&stage.app), 0);
    assert!(stage.app.plugins.question.is_none());

    // Somebody else has the repository now.
    github.publish(HERE, &notes(ID, "1.2.0", READS, &works()), None);
    stage
        .until("the refusal", |stage| {
            stage.followed(ID).trouble == Some(Trouble::AnotherSigner)
        })
        .await;
    assert_eq!(updates(&stage.app), 0, "there is nothing to take");

    github.publish(HERE, &notes(ID, "1.1.0", READS, &works()), Some(&ada));
    stage
        .until("the author again", |stage| {
            stage.followed(ID).trouble.is_none()
        })
        .await;
    stage.configure(ID);
    stage.see_in_view("Updated from 1.0.0").await;
    stage.click_in_view("Go back to 1.0.0").await;
    stage
        .until("the one before", |stage| stage.runs("1.0.0"))
        .await;
    stage
        .see_in_view("It asks for nothing more than the one you have.")
        .await;
    assert!(stage.runs("1.0.0"));
}

#[tokio::test]
async fn an_update_that_asks_for_more_waits_and_shows_only_that() {
    let github = GitHub::new();
    github.publish(HERE, &notes(ID, "1.0.0", READS, &works()), None);
    let mut stage = Stage::on_github(&github, never()).await;
    stage.add().await;
    github.publish(HERE, &notes(ID, "1.1.0", READS_AND_DRAWS, &works()), None);
    stage.click_on("Look for updates").await;
    stage.see_exactly("Version 1.1.0 is available.").await;
    stage.see("It asks for more than you agreed to: ").await;
    assert_eq!(updates(&stage.app), 1);
    assert!(stage.app.toasts.is_empty());
    assert!(stage.runs("1.0.0"));

    stage.click_on("Review the update").await;
    stage
        .see("This version asks for more than the one you have")
        .await;
    let question = stage.app.plugins.question.as_ref().unwrap();
    let all = crate::plugins::consent::Consent::of(&stage.shared.live(ID).unwrap().manifest);
    assert!(!question.lines.is_empty());
    assert!(
        question
            .lines
            .iter()
            .all(|line| !all.lines().contains(line))
    );
    stage.click_on("Allow and update").await;
    stage.until("the update", |stage| stage.runs("1.1.0")).await;
}

/// The user took it, so the user decides what comes next.
#[tokio::test]
async fn an_update_that_cannot_start_says_so_and_can_be_undone() {
    let github = GitHub::new();
    github.publish(HERE, &notes(ID, "1.0.0", READS, &works()), None);
    let mut stage = Stage::on_github(&github, never()).await;
    stage.add().await;
    let broken = b"\0asm\x0d\0\x01\0 and nothing that runs";
    github.publish(HERE, &notes(ID, "1.1.0", READS, broken), None);
    stage.click_on("Look for updates").await;
    stage.click_on("Update").await;
    stage.see("It cannot run: ").await;
    stage.configure(ID);
    stage.click_in_view("Go back to 1.0.0").await;
    stage
        .until("the one before", |stage| stage.runs("1.0.0"))
        .await;
}

#[tokio::test]
async fn without_the_repository_the_plugin_goes_on() {
    let github = GitHub::new();
    github.publish(HERE, &notes(ID, "1.0.0", READS, &works()), None);
    let mut stage = Stage::on_github(&github, never()).await;
    stage.add().await;
    github.delete();
    stage.click_on("Look for updates").await;
    stage.see("There are no plugins at this address.").await;
    assert!(stage.runs("1.0.0"));
    // It holds another plugin now.
    let other = notes("acme.other", "9.0.0", READS, &works());
    github.publish(HERE, &other, None);
    stage.click_on("Look for updates").await;
    stage
        .see("Its repository does not have this plugin any more.")
        .await;
    assert!(stage.runs("1.0.0"));

    let nobody = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}", nobody.local_addr().unwrap());
    drop(nobody);
    stage.shared.follow_at(base, never());
    stage.click_on("Look for updates").await;
    stage.see("GitHub could not be reached").await;
    assert!(stage.runs("1.0.0"));
}

/// Looks at once, and again and again.
fn always() -> Pace {
    let soon = Duration::from_millis(250);
    Pace {
        first: soon..soon,
        daily: soon..soon,
    }
}

#[tokio::test]
async fn no_repository_means_no_request_and_one_is_looked_at_by_itself() {
    let github = GitHub::new();
    let mut stage = Stage::on_github(&github, always()).await;
    stage.install().await;
    assert!(!stage.sees("No newer version").await);
    assert_eq!(github.asked(), [""; 0]);

    github.publish(HERE, &notes(ID, "1.0.0", READS, &works()), None);
    stage.add().await;
    github.publish(HERE, &notes(ID, "1.1.0", READS, &works()), None);
    stage.see_exactly("Version 1.1.0 is available.").await;
    assert!(stage.runs("1.0.0"));
}

/// The start waits for no answer: here there never is one.
#[tokio::test]
async fn a_start_does_not_wait_for_github() {
    let github = GitHub::new();
    github.publish(HERE, &notes(ID, "1.0.0", READS, &works()), None);
    let mut stage = Stage::on_github(&github, never()).await;
    stage.add().await;
    stage.restart().await;
    let silent = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}", silent.local_addr().unwrap());
    stage.shared.follow_at(base, always());
    stage.shared.files().run(|files| files.look_for_updates());
    stage
        .until("the request", |stage| stage.app.plugins.listing.looking)
        .await;
    let began = Instant::now();
    stage.until("the plugin", |stage| stage.runs("1.0.0")).await;
    // Longer than a slow computer takes, far less than the request's limit.
    assert!(began.elapsed() < Duration::from_secs(15));
    assert!(stage.app.plugins.listing.looking);
}

/// A Parlo that does not know of repositories ran in between and wrote the list
/// of plugins without what it does not know.
#[tokio::test]
async fn an_older_parlo_in_between_does_not_end_the_updates() {
    let github = GitHub::new();
    github.publish(HERE, &notes(ID, "1.0.0", READS, &works()), None);
    let mut stage = Stage::on_github(&github, never()).await;
    stage.add().await;
    stage.restart_after(unlisted).await;
    stage.shared.follow_at(github.base.clone(), never());
    github.publish(HERE, &notes(ID, "1.1.0", READS, &works()), None);
    stage.open_page().await;
    stage.sweep().await;
    stage.click_on("Update").await;
    stage.until("the update", |stage| stage.runs("1.1.0")).await;
    assert!(!stage.followed(ID).old_address);
}

/// Takes from the list of plugins that they are from a repository.
fn unlisted(folder: &Path) {
    let list = folder.join("plugins/installed.json");
    let text = std::fs::read_to_string(&list).unwrap();
    let mut entries: serde_json::Value = serde_json::from_str(&text).unwrap();
    let follow = entries["plugins"][0]["follow"].as_object_mut().unwrap();
    assert!(follow.remove("listed").is_some());
    std::fs::write(&list, entries.to_string()).unwrap();
}

/// Parlo took a plugin from an address of its own once, and has no list of a
/// repository that says so.
#[tokio::test]
async fn one_from_an_address_of_its_own_stays_and_says_where_newer_ones_are() {
    let github = GitHub::new();
    github.publish(HERE, &notes(ID, "1.0.0", READS, &works()), None);
    let mut stage = Stage::on_github(&github, never()).await;
    stage.add().await;
    stage
        .restart_after(|folder| {
            std::fs::remove_file(folder.join("plugins/repositories.json")).unwrap();
            unlisted(folder);
        })
        .await;
    stage.shared.follow_at(github.base.clone(), never());
    github.publish(HERE, &notes(ID, "1.1.0", READS, &works()), None);
    github.asked();
    stage.open_page().await;
    stage.see("It came from an address of one plugin").await;
    assert!(stage.runs("1.0.0"));
    stage.sweep().await;
    assert_eq!(github.asked(), [""; 0]);

    // The repository of the same author takes it over.
    stage
        .shared
        .files()
        .run(|files| files.add_by_address(ADDRESS));
    stage
        .until("its row", |stage| !stage.followed(ID).old_address)
        .await;
    stage.sweep().await;
    stage.click_on("Update").await;
    stage
        .until("the newer one", |stage| stage.runs("1.1.0"))
        .await;
}
