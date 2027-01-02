//! Moving about the Plugins page: into it, one step back at a time, and not
//! away from what is not saved.

use super::*;
use crate::model::Page;
use crate::ui::settings::plugins::{At, open_page, page};

const HERE: &str = "Where it works";
const UNSAVED: &str = "What you changed here is not saved.";

fn key(key: egui::Key, modifiers: egui::Modifiers) -> Vec<Input> {
    vec![Input::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }]
}

impl Stage {
    async fn escape(&mut self) {
        self.turn(key(egui::Key::Escape, egui::Modifiers::NONE))
            .await;
        self.turn(Vec::new()).await;
    }
}

#[tokio::test]
async fn escape_goes_one_step_back_at_a_time() {
    let mut stage = Stage::new();
    stage.install().await;
    let rail = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
    stage.turn(key(egui::Key::Num5, rail)).await;
    stage.see_exactly("Available").await;
    stage
        .turn(key(egui::Key::F, egui::Modifiers::COMMAND))
        .await;
    stage.turn(Vec::new()).await;
    stage.turn(vec![Input::Text("sam".into())]).await;
    stage.see_exactly("Sample 0.0.1").await;

    stage.configure(PLUGIN);
    stage.see_exactly(HERE).await;
    stage.escape().await;
    // The list as it was left.
    stage.see_exactly("sam").await;
    stage.escape().await;
    assert!(!stage.sees("sam").await);
    assert_eq!(stage.app.page, Page::Plugins);
    stage.escape().await;
    assert_eq!(stage.app.page, Page::Chats);

    // The rail leads to the list, also from a page inside it.
    stage.configure(PLUGIN);
    stage.see_exactly(HERE).await;
    stage.app.actions.push(Action::Open(Page::Plugins));
    stage.see_exactly("Available").await;
}

#[tokio::test]
async fn what_is_not_saved_goes_only_when_the_user_says_so() {
    let mut stage = Stage::new();
    stage.install().await;
    stage.configure(PLUGIN);
    stage.click_in_view("Change where it works").await;
    stage.click_in_view("In some chats").await;
    for answer in ["Stay here", "Leave without saving"] {
        stage.app.actions.push(Action::Open(Page::Chats));
        stage.see_exactly(UNSAVED).await;
        assert_eq!(stage.app.page, Page::Plugins);
        stage.click_on(answer).await;
        assert!(!stage.sees(UNSAVED).await);
    }
    assert_eq!(stage.app.page, Page::Chats);

    // What was not touched is not asked about.
    stage.configure(PLUGIN);
    stage.click_in_view("Change where it works").await;
    open_page(&mut stage.app, At::Pace);
    stage.see("How fast plugins send from each number").await;
    assert!(!stage.sees(UNSAVED).await);
}

#[tokio::test]
async fn a_package_dropped_on_the_page_is_as_good_as_picked() {
    let mut stage = Stage::new();
    stage.open_page().await;
    let guest = include_str!("../../../../plugins/runtime/tests/guest.wat");
    let package = packed(LETTERS, &wat::parse_str(guest).unwrap());
    let file = stage.folder.path().join("letters.parlo-plugin");
    std::fs::write(&file, package).unwrap();
    let other = stage.folder.path().join("letters.txt");
    page::dropped(&mut stage.app, vec![other, file]);
    stage.see("From a file, not verified by anyone.").await;
    stage.escape().await;
    assert!(stage.app.plugins.question.is_none());
    assert_eq!(stage.app.page, Page::Plugins);
    assert!(stage.shared.live("example.letters").is_none());
}

#[tokio::test]
async fn settings_has_one_line_that_leads_to_the_page() {
    let mut stage = Stage::new();
    stage.install().await;
    for (search, seen) in [
        ("Sample", "Available"),
        ("pace of what", "Messages a day, for each plugin"),
    ] {
        stage.app.actions.push(Action::Open(Page::Settings));
        stage
            .app
            .actions
            .push(Action::SearchSettings(search.into()));
        stage.click_on("Open Plugins").await;
        stage.see_exactly(seen).await;
        assert_eq!(stage.app.page, Page::Plugins);
    }
}
