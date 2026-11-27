//! Counts the words of each chat and shows the total in the chat's menu.

use std::collections::BTreeMap;

use parlo_plugin::types::{
    ChatRef, Content, Error, Event, Keep, Label, Menu, MenuItem, Op, Owner, Record, RecordRef,
    SetTree, Tree, UiKey,
};
use parlo_plugin::{Delivery, Plugin, store, ui};
use serde_json::json;

struct WordCounter;
parlo_plugin::export!(WordCounter);

/// A chat's total, and the last message counted.
const TOTAL: &str = "total";
const LAST: &str = "last";

impl Plugin for WordCounter {
    async fn event(_: Delivery, event: Event) -> Result<(), Error> {
        let Event::MessageStored(stored) = event else {
            return Ok(());
        };
        let Content::Text { text } = stored.content else {
            return Ok(());
        };
        let first = text.split_whitespace().next().expect(&text);
        let words = text.split_whitespace().count() as u64;
        let chat = ChatRef {
            account: stored.message.account,
            chat: stored.message.chat,
        };

        let at = RecordRef {
            account: None,
            owner: Owner::Chat(chat.clone()),
            key: TOTAL.to_owned(),
        };
        let total = store::get::<u64>(&at).await?.unwrap_or(0) + words;
        let value = json!(total);
        store::batch(vec![Op::Put(Record { at, value })]).await?;

        let at = RecordRef {
            account: None,
            owner: Owner::default(),
            key: format!("{LAST}/{}", chat.chat),
        };
        let value = json!({ "first": first, "text": text });
        store::batch(vec![Op::Put(Record { at, value })]).await?;

        let label = Label::Key {
            key: "Words: {count}".to_owned(),
            args: BTreeMap::from([("count".to_owned(), total.to_string())]),
        };
        let item = MenuItem::Action {
            label,
            action: TOTAL.to_owned(),
            icon: None,
            when: None,
        };
        ui::set(&SetTree {
            anchor: "chat-menu".to_owned(),
            key: UiKey::Chat(chat),
            tree: Some(Tree::Menu(Menu { items: vec![item] })),
            keep: Keep::Stored,
        })
        .await
    }
}
