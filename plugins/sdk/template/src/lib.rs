//! Adds "Say hello" to the menu of every message. A click shows a greeting
//! under the message.

use parlo_plugin::types::{
    Error, Keep, Label, Menu, MenuItem, Node, Ready, SetTree, Span, Star, Tone, Tree, UiAction,
    UiKey,
};
use parlo_plugin::{Delivery, Plugin, ui};

struct Hello;
parlo_plugin::export!(Hello);

impl Plugin for Hello {
    /// Parlo keeps the menu, so it opens without asking the plugin.
    async fn ready(_: Delivery, _: Ready) -> Result<(), Error> {
        let item = MenuItem::action("Say hello".into(), "hello");
        ui::set(&SetTree {
            anchor: "message-menu".to_owned(),
            key: UiKey::Default(Star::Star),
            tree: Some(Tree::Menu(Menu { items: vec![item] })),
            keep: Keep::Stored,
        })
        .await
    }

    /// `action.key` is the message whose menu was used.
    async fn ui_action(_: Delivery, action: UiAction) -> Result<(), Error> {
        ui::set(&SetTree {
            anchor: "message-band".to_owned(),
            key: action.key,
            tree: Some(Tree::Band(greeting("world"))),
            keep: Keep::Stored,
        })
        .await
    }
}

fn greeting(who: &str) -> Node {
    // The key is the English text; `i18n/` translates it.
    let text = Label::with("Hello, {who}!", [("who", who.into())]);
    Node::text(vec![Span {
        text,
        tone: Tone::Neutral,
        strong: false,
    }])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_greeting_names_who_it_is_for() {
        let Node::Text { spans, .. } = greeting("Ana") else {
            panic!("a line of text");
        };
        let Label::Key { args, .. } = &spans[0].text else {
            panic!("a text with a name in it");
        };
        assert_eq!(args["who"], "Ana".into());
    }
}
