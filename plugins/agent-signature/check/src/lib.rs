//! Only for the stories of Signature: another plugin that takes its time before
//! or after it, holds what is sent, or sends a text of its own.

use std::time::Duration;

use parlo_plugin::types::{
    Error, Finding, Findings, Hook, Keep, Menu, MenuItem, PartContent, Ready, SendRequest, SetTree,
    Severity, Star, Tree, UiAction, UiKey, Verdict, code,
};
use parlo_plugin::{Delivery, Plugin, outbox, sleep, ui};

struct Check;
parlo_plugin::export!(Check);

impl Plugin for Check {
    async fn ready(_: Delivery, _: Ready) -> Result<(), Error> {
        let items = vec![MenuItem::action("Send by plugin".into(), "send")];
        ui::set(&SetTree {
            anchor: "chat-menu".to_owned(),
            key: UiKey::Default(Star::Star),
            tree: Some(Tree::Menu(Menu { items })),
            keep: Keep::Stored,
            at: None,
        })
        .await
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        let UiKey::Chat(chat) = action.key else {
            return Err(Error::new(code::INVALID_PARAMS, "only in a chat"));
        };
        let text = PartContent::Text {
            text: "*Assistant:*\nby an agent".to_owned(),
        };
        let request = SendRequest {
            cause: Some(delivery.id.clone()),
            ..SendRequest::new(chat, delivery.id, vec![text.into()])
        };
        outbox::send(&request).await.map(drop)
    }

    async fn transform(_: Delivery, hook: Hook) -> Result<Verdict, Error> {
        if hook.text.contains("TRANSLATE") {
            sleep(Duration::from_secs(4)).await?;
        }
        Ok(Verdict::Continue {
            text: None,
            mentions: None,
        })
    }

    async fn guard(_: Delivery, hook: Hook) -> Result<Findings, Error> {
        if hook.text.contains("SLOW") {
            sleep(Duration::from_secs(5)).await?;
        }
        let held = hook.text.contains("HOLD").then(|| Finding {
            id: "held".to_owned(),
            level: Severity::Warn,
            text: "held".into(),
            answer: None,
        });
        Ok(Findings {
            findings: held.into_iter().collect(),
        })
    }
}
