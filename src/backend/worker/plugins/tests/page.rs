//! Moving about the Plugins page: into it, one step back at a time, and not
//! away from what is not saved.

use super::*;
use crate::model::Page;
use crate::paths::AppDirs;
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

/// The form's own Save answers the question too.
#[tokio::test]
async fn a_question_about_what_is_not_saved_ends_with_the_save() {
    let mut stage = Stage::new();
    stage.install().await;
    stage.configure(PLUGIN);
    stage.click_in_view("Change where it works").await;
    stage.click_in_view("Include locked chats").await;
    stage.escape().await;
    stage.see_exactly(UNSAVED).await;
    stage.click_in_view("Save").await;
    assert!(!stage.sees(UNSAVED).await);
    stage.escape().await;
    stage.see_exactly("Available").await;
}

#[tokio::test]
async fn another_number_is_not_shown_over_an_unsaved_pace() {
    let mut stage = Stage::new();
    stage.install().await;
    let dirs = AppDirs::under(stage.folder.path());
    let id = crate::model::AccountId::parse("2").unwrap();
    let (mut second, _events) =
        crate::account::Account::detached(&dirs, id, Default::default()).unwrap();
    second.me_name = Some("Second number".into());
    stage.app.accounts.push(second);
    open_page(&mut stage.app, At::Pace);
    let stop = stage
        .see_exactly("Stop everything plugins send from this number")
        .await;
    let switch = egui::pos2(1066.0, stop.center().y);
    stage.click(switch).await;
    for answer in ["Stay here", "Leave without saving"] {
        stage.click_on("Second number").await;
        stage.see_exactly(UNSAVED).await;
        assert!(
            stage
                .sees("Stop everything plugins send from this number")
                .await
        );
        stage.click_on(answer).await;
    }
    stage.see("Reading the settings of this number").await;
    assert!(!stage.sees(UNSAVED).await);
}

/// The second click of two in a row is not an answer to what the first asked,
/// and another plugin's question is not in the way of this one's.
#[tokio::test]
async fn a_double_click_asks_once_and_deletes_nothing() {
    let mut stage = Stage::new();
    stage.install().await;
    let guest = include_str!("../../../../plugins/runtime/tests/guest.wat");
    let package = packed(LETTERS, &wat::parse_str(guest).unwrap());
    stage.install_from(&package, "example.letters").await;
    stage.configure(PLUGIN);
    let button = stage.see_in_view("Uninstall…").await.center();
    let press = |pressed| Input::PointerButton {
        pos: button,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    stage.turn(vec![Input::PointerMoved(button)]).await;
    for pressed in [true, false, true, false] {
        stage.turn(vec![press(pressed)]).await;
    }
    stage.see_exactly("Also delete what it keeps").await;
    assert!(stage.shared.live(PLUGIN).is_some());

    stage.configure("example.letters");
    stage.see_in_view("Uninstall…").await;
    assert!(!stage.sees("Also delete what it keeps").await);
    stage.escape().await;
    stage.see_exactly("Available").await;

    stage.configure(PLUGIN);
    stage.turn(vec![Input::PointerMoved(button)]).await;
    let button = stage.see_in_view("Uninstall…").await.center();
    for pressed in [true, false, true, false] {
        let again = Input::PointerButton {
            pos: button,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        stage.turn(vec![again]).await;
    }
    stage.click_in_view("Uninstall").await;
    stage.see("Removed. What it kept is still here.").await;
}

/// What is open in the chats is not on screen, so Escape does not close it.
#[tokio::test]
async fn escape_leaves_what_is_open_in_the_chats_alone() {
    let mut stage = Stage::new();
    stage.install().await;
    stage.app.show_starred = true;
    stage.configure(PLUGIN);
    stage.see_exactly(HERE).await;
    stage.escape().await;
    stage.see_exactly("Available").await;
    assert!(stage.app.show_starred);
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
