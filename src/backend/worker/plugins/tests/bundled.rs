//! Settings > Plugins with what comes with Parlo, and with a file the user
//! picked.

use super::*;
use crate::model::Page;

const CARRIED: Bundle = Bundle {
    packages: &[("parlo.sample-0.0.1.parlo-plugin", SAMPLE)],
    built_in: |_| false,
};

impl Stage {
    pub(super) async fn open_page(&mut self) {
        self.app.actions.push(Action::Open(Page::Settings));
        let search = Action::SearchSettings("Plugins".into());
        self.app.actions.push(search);
        self.see_exactly("Install from a file…").await;
    }

    pub(super) async fn click_on(&mut self, label: &str) {
        let button = self.see_exactly(label).await;
        self.click(button.center()).await;
    }
}

#[tokio::test]
async fn a_plugin_that_comes_with_parlo_is_allowed_removed_and_added_again() {
    let mut stage = Stage::carrying(Limits::default(), CARRIED);
    stage.open_page().await;
    for _ in 0..2 {
        stage.see("Sample 0.0.1").await;
        stage.see("Comes with Parlo, off").await;
        assert!(stage.shared.live(PLUGIN).is_none());
        stage.click_on("Turn on…").await;
        stage.see("Allow and turn on").await;
        assert!(stage.sees("Comes with Parlo").await);
        assert!(!stage.sees("not verified").await);
        assert!(stage.shared.live(PLUGIN).is_none(), "not before the answer");
        stage.click_on("Allow and turn on").await;
        stage
            .until("the plugin", |stage| stage.shared.live(PLUGIN).is_some())
            .await;
        stage.see("Comes with Parlo · Works in every account").await;
        assert!(!stage.sees("Comes with Parlo, off").await);

        stage.click_on("Remove").await;
        stage.see("Also delete what it keeps").await;
        // The answer comes after the button that asked.
        let output = stage.turn(Vec::new()).await;
        let nth = std::cell::Cell::new(0);
        let answer = found(&output, &|text| {
            nth.set(nth.get() + usize::from(text == "Remove"));
            nth.get() == 2
        });
        stage.click(answer.unwrap().center()).await;
    }
    stage.see("Comes with Parlo, off").await;
}

#[tokio::test]
async fn a_plugin_from_a_file_is_marked_as_not_verified() {
    let mut stage = Stage::new();
    let guest = include_str!("../../../../plugins/runtime/tests/guest.wat");
    let file = stage.folder.path().join("letters-1.0.0.parlo-plugin");
    std::fs::write(&file, packed(LETTERS, &wat::parse_str(guest).unwrap())).unwrap();
    stage.open_page().await;
    stage.shared.files().run(move |files| files.propose(&file));
    stage
        .see("From a file, not verified by anyone. Install it only if you trust who made it.")
        .await;
    assert!(stage.shared.live("example.letters").is_none());
    stage.click_on("Allow and turn on").await;
    stage
        .see("From a file, not verified by anyone · Works in every account")
        .await;

    // Nor can it pass for one of Parlo's.
    let file = stage.folder.path().join("sample.parlo-plugin");
    std::fs::write(&file, SAMPLE).unwrap();
    stage.shared.files().run(move |files| files.propose(&file));
    stage
        .see("belongs to the plugins that come with Parlo")
        .await;
    assert!(stage.app.plugins.question.is_none());
}

/// One that comes with Parlo goes by its name in the reader's language, and
/// what the user agrees to also by its author's.
#[tokio::test]
async fn a_plugin_is_offered_in_the_readers_language() {
    use std::io::Write as _;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, content) in [
        ("parlo-plugin.toml", LETTERS),
        ("plugin.wasm", "\0asm\r\0\u{1}\0"),
        (
            "i18n/pt-BR.json",
            r#"{"Letters": "Letras", "Does what it is told": "Faz o que mandam"}"#,
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    let package: &[u8] = zip.finish().unwrap().into_inner().leak();
    let bundle = Bundle {
        packages: vec![("letters.parlo-plugin", package)].leak(),
        ..Bundle::default()
    };
    let mut stage = Stage::carrying(Limits::default(), bundle);
    stage.app.locale = crate::i18n::Locale::PortugueseBrazil;
    stage.app.actions.push(Action::Open(Page::Settings));
    let search = Action::SearchSettings("Plugins".into());
    stage.app.actions.push(search);
    stage.see_exactly("Letras 1.0.0").await;
    stage.see_exactly("Faz o que mandam").await;
    stage.click_on("Ativar…").await;
    stage.see_exactly("Letras (Letters) 1.0.0").await;
}

/// What comes with a newer Parlo and asks for more waits in the same quiet
/// place as a version on GitHub.
#[tokio::test]
async fn an_update_that_comes_with_parlo_and_asks_for_more_is_marked_in_settings() {
    use crate::plugins::source::tests::packed;
    let reads = "[[events]]\nevent = \"message.stored\"\n";
    let more = format!("{reads}[[contributes.message-band]]\nid = \"band\"\n");
    let guest = include_str!("../../../../plugins/runtime/tests/guest.wat");
    let guest = wat::parse_str(guest).unwrap();
    let carries = |version: &str, rest: &str| {
        let package: &[u8] = packed("parlo.notes", version, rest, &guest).leak();
        Bundle {
            packages: vec![("notes.parlo-plugin", package)].leak(),
            ..Bundle::default()
        }
    };
    let mut stage = Stage::carrying(Limits::default(), carries("1.0.0", reads));
    stage.open_page().await;
    stage.click_on("Turn on…").await;
    stage.click_on("Allow and turn on").await;
    stage.see("Comes with Parlo · Works in every account").await;
    assert!(!stage.sees("Plugins · 1 update").await);

    stage.bundle = carries("1.1.0", &more);
    stage.restart().await;
    stage.open_page().await;
    stage.see_exactly("Plugins · 1 update").await;
    stage
        .see("Version 1.1.0 is available. It came with this Parlo")
        .await;
    assert!(stage.app.toasts.is_empty());

    // The section is far down the page; a line at its top leads there.
    let search = Action::SearchSettings(String::new());
    stage.app.actions.push(search);
    let line = "1 plugin update is available";
    stage.see_exactly("Appearance").await;
    let offscreen = |output: &egui::FullOutput| {
        found(output, &|text| text == "Plugins · 1 update")
            .is_none_or(|heading| heading.top() > 900.0)
    };
    assert!(offscreen(&stage.turn(Vec::new()).await));
    stage.click_on(line).await;
    for _ in 0..40 {
        stage.turn(Vec::new()).await;
    }
    assert!(!offscreen(&stage.turn(Vec::new()).await));
    let search = Action::SearchSettings("Plugins".into());
    stage.app.actions.push(search);
    stage.click_on("Review the update").await;
    stage.click_on("Allow and update").await;
    stage
        .until("the update", |stage| {
            let live = stage.shared.live("parlo.notes");
            live.is_some_and(|live| live.manifest.version.to_string() == "1.1.0")
        })
        .await;
    assert!(!stage.sees("Plugins · 1 update").await);
    assert!(!stage.sees(line).await);
}

/// The button that asks is far down the page, and nobody may agree to what
/// was above the view.
#[tokio::test]
async fn a_consent_opens_at_its_beginning() {
    let mut stage = Stage::carrying(Limits::default(), CARRIED);
    stage.open_page().await;
    stage.see("Sample 0.0.1").await;
    stage
        .app
        .actions
        .push(Action::SearchSettings(String::new()));
    stage.see_exactly("Appearance").await;
    let title = |output: &egui::FullOutput| found(output, &|text| text == "Sample 0.0.1");
    stage
        .shared
        .files()
        .run(|files| files.propose_bundled(PLUGIN));
    stage
        .until("the question", |stage| stage.app.plugins.question.is_some())
        .await;
    for _ in 0..60 {
        stage.turn(Vec::new()).await;
    }
    let output = stage.turn(Vec::new()).await;
    let top = title(&output).expect("its beginning is in view").top();
    assert!(top < 200.0, "{top}");
}
