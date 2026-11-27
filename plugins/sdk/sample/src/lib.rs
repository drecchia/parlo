//! A small plugin to start from. It adds "Count a click" to every message's
//! menu; each click adds one to a number kept with that message, and a band
//! under it shows the number.

use parlo_plugin::types::{
    Error, Keep, Label, Menu, MenuItem, MessageRef, Node, Op, Owner, Ready, Record, RecordRef,
    SetTree, Span, Star, Tone, Tree, UiAction, UiKey, code,
};
use parlo_plugin::{Delivery, Level, Plugin, has, log, store, ui};
use serde_json::json;

struct Sample;
parlo_plugin::export!(Sample);

const COUNT: &str = "count";

impl Plugin for Sample {
    /// Publishes the menu item for every message. The host keeps it, so the
    /// menu opens without asking the plugin.
    async fn ready(_: Delivery, _: Ready) -> Result<(), Error> {
        if !has("anchor:message-band") {
            // Nowhere to show the number, so nothing to offer.
            log(Level::Warn, "this Parlo has no bands under messages");
            return Ok(());
        }
        let item = MenuItem::action("Count a click".into(), COUNT);
        ui::set(&SetTree {
            anchor: "message-menu".to_owned(),
            key: UiKey::Default(Star::Star),
            tree: Some(Tree::Menu(Menu { items: vec![item] })),
            keep: Keep::Stored,
        })
        .await
    }

    async fn ui_action(_: Delivery, action: UiAction) -> Result<(), Error> {
        match action.key {
            UiKey::Message(message) if action.action == COUNT => count(message).await,
            _ => Err(Error::new(code::INVALID_PARAMS, "unknown action")),
        }
    }
}

/// The host delivers the clicks on one message one at a time, so none is lost
/// between reading the number and writing it.
async fn count(message: MessageRef) -> Result<(), Error> {
    let at = RecordRef {
        account: None,
        owner: Owner::Message(message.clone()),
        key: "clicks".to_owned(),
    };
    let clicks = store::get::<u64>(&at).await?.unwrap_or(0) + 1;
    let value = json!(clicks);
    store::batch(vec![Op::Put(Record { at, value })]).await?;
    ui::set(&SetTree {
        anchor: "message-band".to_owned(),
        key: UiKey::Message(message),
        tree: Some(Tree::Band(band(clicks))),
        keep: Keep::Stored,
    })
    .await
}

fn band(clicks: u64) -> Node {
    let text = Label::with(
        "Clicks on this message: {count}",
        [("count", clicks.to_string().into())],
    );
    Node::text(vec![Span {
        text,
        tone: Tone::Accent,
        strong: false,
    }])
}
