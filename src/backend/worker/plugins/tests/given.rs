//! Files a plugin gives to another program.

use super::*;

#[tokio::test]
async fn a_file_given_to_a_program_goes_after_its_days_while_parlo_stays_open() {
    const DAY: i64 = 24 * 60 * 60 * 1000;
    let mut stage = Stage::new();
    stage.guard("timeout = 60\non-error = \"park\"").await;
    let file = stage.folder.path().join("photo.jpg");
    std::fs::write(&file, b"a photo").unwrap();
    let (reply, given) = tokio::sync::oneshot::channel();
    stage.worker.plugin_op(Op::Hand {
        plugin: "example.guard".into(),
        chat: PEER.into(),
        path: file.clone(),
        name: "1.jpg".into(),
        reply,
    });
    let given = given.await.unwrap().unwrap();
    assert!(given.is_file());
    let now = crate::util::now();
    stage.shared.pass(6 * DAY);
    stage.hears("v1", now, false);
    assert!(given.is_file(), "it has seven days");
    stage.shared.pass(2 * DAY);
    stage.hears("v2", now, false);
    assert!(!given.exists());
    assert!(file.is_file(), "the message keeps its own");
}
