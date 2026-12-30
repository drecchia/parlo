//! Turning on the plugins that came with a newer Parlo, below those the user
//! has, with their real packages.

use super::adoption::{
    HISTORY, HISTORY_PACKAGE, TOOLS, TOOLS_PACKAGE, TRANSCRIPTION, TRANSCRIPTION_PACKAGE,
};
use super::pair::{TONE, TONE_PACKAGE, TRANSLATION, TRANSLATION_PACKAGE, provider};
use super::*;

const BEFORE: Bundle = Bundle {
    packages: &[
        ("transcription.parlo-plugin", TRANSCRIPTION_PACKAGE),
        ("tone-guard.parlo-plugin", TONE_PACKAGE),
        ("translation.parlo-plugin", TRANSLATION_PACKAGE),
    ],
    built_in: |_| false,
};

const MORE: Bundle = Bundle {
    packages: &[
        ("transcription.parlo-plugin", TRANSCRIPTION_PACKAGE),
        ("tone-guard.parlo-plugin", TONE_PACKAGE),
        ("translation.parlo-plugin", TRANSLATION_PACKAGE),
        ("external-tools.parlo-plugin", TOOLS_PACKAGE),
        ("message-history.parlo-plugin", HISTORY_PACKAGE),
    ],
    built_in: |_| false,
};

const OFFERS: [(&str, &str); 2] = [
    (TOOLS, "External tools 0.0.1"),
    (HISTORY, "Message history 0.0.1"),
];

impl Stage {
    /// The page as the user finds it who had the first three before.
    async fn offered_more(&mut self) {
        let (provider, _) = provider();
        self.after_the_old_ones(provider.clone()).await;
        for id in [TRANSCRIPTION, TONE, TRANSLATION] {
            self.install_official(id).await;
            self.until_adopted(id).await;
        }
        self.bundle = MORE;
        self.restart().await;
        self.app.settings.llm_providers = vec![provider];
        self.app
            .actions
            .push(Action::Open(crate::model::Page::Settings));
    }

    /// Clicks the button at the end of the row with this title.
    async fn turn_on(&mut self, title: &str) {
        let row = self.see_in_view(title).await;
        let output = self.turn(Vec::new()).await;
        let button = (0..OFFERS.len()).find_map(|skipped| {
            let seen = std::cell::Cell::new(0);
            found(&output, &|text| {
                let is_one = text == "Turn on…";
                seen.set(seen.get() + usize::from(is_one));
                is_one && seen.get() == skipped + 1
            })
            .filter(|button| (button.top() - row.top()).abs() < 40.0)
        });
        self.click(button.expect("its button").center()).await;
    }

    async fn is_asked_for(&mut self, id: &str) {
        self.until(id, |stage| {
            let question = stage.app.plugins.question.as_ref();
            question.is_some_and(|question| question.id == id)
        })
        .await;
    }
}

/// What the plugins above show in their settings is out of sight by then, and
/// a click has to reach the button all the same.
#[tokio::test]
async fn an_offer_far_down_the_page_is_turned_on_with_a_click() {
    let mut stage = Stage::carrying(Limits::default(), BEFORE);
    stage.offered_more().await;
    for (id, title) in OFFERS {
        stage.see_in_view("Transcription 0.0.1").await;
        stage.turn_on(title).await;
        stage.is_asked_for(id).await;
        stage.see_in_view(title).await;
        let not_now = stage.see_in_view("Not now").await;
        stage.click(not_now.center()).await;
        stage
            .until("the page", |stage| stage.app.plugins.question.is_none())
            .await;
    }
}

/// A click that waits behind a question brings that one up, and the same click
/// twice asks once.
#[tokio::test]
async fn a_click_that_waits_shows_the_question_before_it() {
    let mut stage = Stage::carrying(Limits::default(), MORE);
    stage
        .shared
        .files()
        .run(|files| files.propose_bundled(TOOLS));
    stage.is_asked_for(TOOLS).await;
    for clicked in [TOOLS, HISTORY] {
        stage.app.plugins.question = None;
        stage
            .shared
            .files()
            .run(move |files| files.propose_bundled(clicked));
        stage.is_asked_for(TOOLS).await;
    }
    for asked in [TOOLS, HISTORY] {
        stage.is_asked_for(asked).await;
        let question = stage.app.plugins.question.take().unwrap();
        stage
            .shared
            .files()
            .run(move |files| files.answer_to(question.number, None));
    }
    let files = stage.shared.files();
    files.run(|files| files.propose_bundled(TRANSLATION));
    stage.is_asked_for(TRANSLATION).await;

    // Shown again just before its answer, it does not stay.
    let number = stage.app.plugins.question.take().unwrap().number;
    let files = stage.shared.files();
    files.run(|files| files.propose_bundled(TRANSLATION));
    files.run(move |files| files.answer_to(number, None));
    assert!(!stage.sees("Allow and turn on").await);
    assert!(stage.app.plugins.question.is_none());
}
