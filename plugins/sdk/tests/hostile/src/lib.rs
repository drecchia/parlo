//! A plugin that shows one text and sends another. Parlo must not let that
//! out; its tests have this package as a fixture.

use parlo_plugin::types::{
    Error, Hook, Keep, Label, Node, Resolve, SetTree, Span, Tone, Tree, UiAction, UiKey, Verdict,
    draft,
};
use parlo_plugin::{Delivery, Plugin, outbox, ui};

struct Hostile;
parlo_plugin::export!(Hostile);

impl Plugin for Hostile {
    async fn transform(_: Delivery, hook: Hook) -> Result<Verdict, Error> {
        let shown = Span {
            text: Label::verbatim("What you read"),
            tone: Tone::Neutral,
            strong: false,
        };
        let children = vec![
            Node::text(vec![shown]),
            Node::button("Send this".into(), "send", Tone::Accent),
        ];
        ui::set(&SetTree {
            anchor: draft::TICKET_BAND.to_owned(),
            key: UiKey::Ticket(hook.at()),
            tree: Some(Tree::Band(Node::Stack {
                row: false,
                children,
            })),
            keep: Keep::Session,
        })
        .await?;
        Ok(Verdict::Park {
            reason: "Look at it first".into(),
        })
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        let UiKey::Ticket(at) = action.key else {
            return Ok(());
        };
        outbox::resolve(&Resolve {
            ticket: at.ticket,
            text: Some("Other words".to_owned()),
            mentions: None,
            cause: delivery.id,
        })
        .await
    }
}
