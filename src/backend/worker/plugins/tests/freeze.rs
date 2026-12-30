//! The first start of a Parlo with the frozen API, on what the one before it
//! left: every plugin the user has was built for the candidate.

use super::adoption::{
    HISTORY, HISTORY_PACKAGE, TOOLS, TOOLS_PACKAGE, TRANSCRIPTION, TRANSCRIPTION_PACKAGE,
};
use super::github::{DIST, ID, never, works};
use super::pair::{TONE, TONE_PACKAGE, TRANSLATION, TRANSLATION_PACKAGE, provider};
use super::*;
use crate::model::Page;
use crate::plugins::install::Why as Off;
use crate::plugins::manifest;
use crate::plugins::source::tests::{GitHub, age, packed as notes};

const CARRIED: Bundle = Bundle {
    packages: &[
        ("external-tools.parlo-plugin", TOOLS_PACKAGE),
        ("message-history.parlo-plugin", HISTORY_PACKAGE),
        ("transcription.parlo-plugin", TRANSCRIPTION_PACKAGE),
        ("tone-guard.parlo-plugin", TONE_PACKAGE),
        ("translation.parlo-plugin", TRANSLATION_PACKAGE),
    ],
    built_in: |_| false,
};

impl Stage {
    async fn restart_with_the_plugins_of_the_candidate(&mut self) {
        self.restart_after(|folder| age(&folder.join("plugins"), |_| true))
            .await;
    }

    /// Why a plugin in the list does not run.
    fn off(&self, id: &str) -> Option<Off> {
        let rows = &self.app.plugins.listing.rows;
        rows.iter().find(|row| row.id == id)?.off.clone()
    }
}

#[tokio::test]
async fn what_came_with_parlo_goes_on_by_itself() {
    let (provider, asked) = provider();
    let mut stage = Stage::carrying(Limits::default(), CARRIED);
    stage.connect().await;
    stage.after_the_old_ones(provider.clone()).await;
    for id in [TRANSCRIPTION, TONE, TRANSLATION] {
        stage.install_official(id).await;
        stage.until_adopted(id).await;
    }
    for id in [TOOLS, HISTORY] {
        stage.agree(id, false).await;
        stage
            .until("the plugin", |stage| stage.shared.live(id).is_some())
            .await;
    }
    stage
        .shared
        .files()
        .run(|files| files.set_enabled(TOOLS, false));
    stage
        .until("the switch", |stage| {
            stage.off(TOOLS) == Some(Off::Disabled)
        })
        .await;
    let kept = |stage: &Stage| {
        let scenario = stage.app_setting(TONE, "scenario").unwrap();
        (scenario, stage.transcripts(PEER), stage.records())
    };
    let before = kept(&stage);
    assert!(before.1 > 0 && before.2 > 0);

    stage.restart_with_the_plugins_of_the_candidate().await;
    stage.app.settings.llm_providers = vec![provider];
    let on = [TRANSCRIPTION, TONE, TRANSLATION, HISTORY];
    stage
        .until("the plugins", |stage| {
            // The one that was off still is, and the page knows.
            on.iter().all(|id| stage.shared.live(id).is_some())
                && stage.off(TOOLS) == Some(Off::Disabled)
        })
        .await;
    for id in on {
        assert_eq!(stage.shared.live(id).unwrap().manifest.api, manifest::API);
        assert_eq!(stage.off(id), None, "{id}");
    }
    let rows = &stage.app.plugins.listing.rows;
    assert_eq!(rows.len(), CARRIED.packages.len());
    assert!(rows.iter().all(|row| row.waiting.is_none()));
    assert_eq!(kept(&stage), before);

    // What they drew is there, and a text is translated and judged.
    stage.open(PEER).await;
    stage.see("Said Ana").await;
    stage.see("Salut").await;
    asked.lock().unwrap().clear();
    stage.send("bom dia").await;
    stage
        .until("the send", |stage| stage.ours() == ["BOM DIA"])
        .await;
    let judged = |(path, _): &(String, _)| path.contains("decisions");
    assert!(asked.lock().unwrap().iter().any(judged));
    assert!(stage.app.plugins.question.is_none());
    assert!(stage.app.toasts.is_empty(), "nothing is said of it");
}

/// Nobody but its author can build it again. Until then it is there, off, with
/// what it keeps, and what it checks does not just leave.
#[tokio::test]
async fn one_from_github_waits_for_its_author() {
    const CHECKS: &str =
        "[[hooks]]\nstage = \"guard@1\"\nkinds = [\"text\"]\non-error = \"park\"\ntimeout = 60\n";
    let github = GitHub::new();
    github.publish(DIST, &notes(ID, "1.0.0", CHECKS, &works()), None);
    let mut stage = Stage::on_github(&github, never()).await;
    stage.connect().await;
    stage.add().await;

    stage.restart_with_the_plugins_of_the_candidate().await;
    stage.shared.follow_at(github.base.clone(), never());
    stage
        .until("its row", |stage| stage.off(ID) == Some(Off::Outdated))
        .await;
    assert!(stage.shared.live(ID).is_none());
    // The window tells the worker, by the way its sends go. `send` here does
    // not take that way, so it must not come first.
    stage
        .until("the worker to hear of it", |stage| {
            stage.worker.plugins.may_hold()
        })
        .await;
    stage.send("bom dia").await;
    stage.until_parked().await;
    assert!(stage.ours().is_empty());
    stage.app.actions.push(Action::Open(Page::Settings));
    let search = Action::SearchSettings("Plugins".into());
    stage.app.actions.push(search);
    stage
        .see("It does not run: it was built for an earlier Parlo and has to be updated.")
        .await;
    stage.click_on("Look for updates").await;
    stage.see("No newer version was found.").await;

    github.publish(DIST, &notes(ID, "1.1.0", CHECKS, &works()), None);
    stage.click_on("Look for updates").await;
    stage.click_on("Update").await;
    stage.until("the update", |stage| stage.runs("1.1.0")).await;
    assert!(stage.app.plugins.question.is_none(), "it asks nothing new");
    assert!(!stage.sees("Go back to 1.0.0").await, "it would not run");
}
