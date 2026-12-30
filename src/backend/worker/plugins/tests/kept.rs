//! The files a plugin's records keep, from the message they come from to the
//! account's folder, and away with that message.

use serde_json::{Value, json};

use super::pilot::ID;
use super::*;
use crate::plugins::host::api::Api;
use crate::plugins::runtime::{Function, HostApi as _};

impl Stage {
    async fn call(&mut self, function: Function, request: Value) -> Result<Value, Error> {
        let api = Api::new(Arc::downgrade(&self.shared), self.shared.live(ID).unwrap());
        self.ask_until_open(&api, function, request).await
    }

    /// How many files the account's records have in their folder.
    fn kept_files(&self) -> usize {
        std::fs::read_dir(self.folder.path().join("plugins/records"))
            .map(|files| files.count())
            .unwrap_or(0)
    }
}

#[tokio::test]
async fn a_record_keeps_the_file_of_its_message_and_goes_with_it() {
    let mut stage = Stage::new();
    let voice = stage.voice("v1", FIRST + 120, true);
    stage.worker.archive.insert_message(&voice, None).unwrap();
    stage.install_from(super::pilot::PILOT, ID).await;
    let account = stage.app.accounts[0].id.0.clone();
    let message = json!({"account": account, "chat": PEER, "id": "v1"});

    let asked = json!({"message": message, "manual": true});
    let local = stage.call(Function::EnsureLocal, asked).await.unwrap();
    let put = |blob: &Value| {
        json!({"ops": [{
            "op": "put", "owner": message, "key": "file", "value": {"v": 1},
            "if-absent": true, "blobs": {"file": blob},
        }]})
    };
    let batch = put(&local["blob"]);
    stage
        .call(Function::StoreBatch, batch.clone())
        .await
        .unwrap();
    assert_eq!(stage.kept_files(), 1);

    // The second loses, and leaves nothing on the disk.
    let refused = stage.call(Function::StoreBatch, batch).await.unwrap_err();
    assert_eq!(refused.code, code::EXISTS);
    assert_eq!(stage.kept_files(), 1);

    // What a list gives can be kept again.
    let query = json!({"account": account, "prefix": "", "limit": 10});
    let page = stage.call(Function::StoreList, query).await.unwrap();
    let blob = &page["records"][0]["blobs"]["file"];
    assert!(blob.is_string(), "{page}");
    let mut again = put(blob);
    again["ops"][0]["key"] = "second".into();
    stage.call(Function::StoreBatch, again).await.unwrap();

    // The user's own file stays where it is.
    let own = stage.folder.path().join("v1.ogg");
    assert!(own.exists());
    stage.worker.archive.delete_message(PEER, "v1").unwrap();
    stage.worker.emit(Event::MessageDeleted {
        chat: PEER.into(),
        id: "v1".into(),
    });
    // The records go at once, their files once who was given them ended.
    stage
        .until("its records to go", |stage| stage.records() == 0)
        .await;
    let live = stage.shared.live(ID).unwrap();
    Api::new(Arc::downgrade(&stage.shared), live).instance_ended(0);
    stage
        .until("its files to go", |stage| stage.kept_files() == 0)
        .await;
}
