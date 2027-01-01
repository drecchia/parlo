//! Holds what the user sends for a few seconds.
//!
//! Parlo asks the plugin about each send and waits for the answer. Until then
//! the message is on a card with Parlo's own **Edit** and **Delete**, so all
//! this has to do is answer late. Nothing is stored: if Parlo closes, the
//! message stays on its card, and only the user sends it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::pin::pin;
use std::time::Duration;

use futures::channel::oneshot;
use futures::future::{Either, select};
use parlo_plugin::types::{
    Error, Findings, Hook, Keep, Label, Node, SetTree, SettingRef, Span, TicketRef, Tone, Tree,
    UiAction, UiKey, code, draft,
};
use parlo_plugin::{Delivery, Plugin, sleep, store, ui};

const SEND_NOW: &str = "send-now";

thread_local! {
    /// How a click reaches the wait it ends: both are deliveries of the same
    /// instance, and run at the same time.
    static WAITING: RefCell<HashMap<TicketRef, oneshot::Sender<()>>> = RefCell::default();
}

struct UndoSend;
parlo_plugin::export!(UndoSend);

impl Plugin for UndoSend {
    /// No findings let the message go. An error does not: with `on-error =
    /// "park"` the message then waits for the user. So every `?` here is safe.
    async fn guard(_: Delivery, hook: Hook) -> Result<Findings, Error> {
        // What a plugin or an agent sends never waits. A Parlo without
        // `option:hook.sender@1` does not say who sends, and then all of it
        // waits: a late message does less harm than one the user counted on
        // being able to stop.
        if hook.sender.is_some() {
            return Ok(Findings::default());
        }
        let ticket = hook.at();
        let clicked = clicks_on(&ticket);
        let setting = SettingRef {
            key: "seconds".to_owned(),
            chat: None,
        };
        let seconds = store::setting(&setting).await?.unwrap_or(5);
        count_down(seconds, clicked, async |left| {
            show(&ticket, Some(countdown(left))).await?;
            sleep(Duration::from_secs(1)).await
        })
        .await?;
        // It may still wait for another check, or for an older message.
        show(&ticket, None).await?;
        Ok(Findings::default())
    }

    async fn ui_action(_: Delivery, action: UiAction) -> Result<(), Error> {
        if let (SEND_NOW, UiKey::Ticket(ticket)) = (action.action.as_str(), &action.key) {
            send_now(ticket);
        }
        Ok(())
    }
}

/// Hears of the click on Send now for this send.
fn clicks_on(ticket: &TicketRef) -> oneshot::Receiver<()> {
    let (click, clicked) = oneshot::channel();
    WAITING.with_borrow_mut(|waiting| {
        // Those whose wait is over.
        waiting.retain(|_, click| !click.is_canceled());
        waiting.insert(ticket.clone(), click);
    });
    clicked
}

/// A second click, or one that comes too late, finds nothing to end.
fn send_now(ticket: &TicketRef) {
    if let Some(click) = WAITING.with_borrow_mut(|waiting| waiting.remove(ticket)) {
        // An error says that the wait just ended by itself.
        let _ = click.send(());
    }
}

/// Runs `second` once for each second left, until there are none or the user
/// clicks. It counts seconds instead of looking at a clock, so a computer that
/// slept for a moment does not skip the rest of the wait. After a longer sleep
/// the hook's `timeout` may be over, and the message waits for the user.
async fn count_down(
    seconds: u32,
    mut clicked: oneshot::Receiver<()>,
    second: impl AsyncFn(u32) -> Result<(), Error>,
) -> Result<(), Error> {
    for left in (1..=seconds).rev() {
        match select(pin!(second(left)), &mut clicked).await {
            Either::Left((passed, _)) => passed?,
            Either::Right((Ok(()), _)) => return Ok(()),
            // The same send is being asked about again, and that wait counts.
            Either::Right((Err(_), _)) => {
                return Err(Error::new(code::CANCELLED, "another wait took its place"));
            }
        }
    }
    Ok(())
}

/// The plugin's part of the card. The button comes first: a control that moves
/// takes no click for half a second, and the text changes its width.
fn countdown(left: u32) -> Node {
    let seconds = left.to_string().into();
    Node::Stack {
        row: true,
        align: None,
        children: vec![
            Node::button("Send now".into(), SEND_NOW, Tone::Accent),
            Node::text(vec![Span {
                text: Label::with("Sending in {seconds} s", [("seconds", seconds)]),
                tone: Tone::Secondary,
                strong: false,
                background: None,
                strike: false,
            }]),
        ],
    }
}

async fn show(ticket: &TicketRef, tree: Option<Node>) -> Result<(), Error> {
    ui::set(&SetTree {
        anchor: draft::TICKET_BAND.to_owned(),
        key: UiKey::Ticket(ticket.clone()),
        tree: tree.map(Tree::Band),
        keep: Keep::Session,
        at: None,
    })
    .await
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;

    use super::*;

    fn ticket(id: &str) -> TicketRef {
        TicketRef {
            account: "a".to_owned(),
            chat: "c".to_owned(),
            ticket: id.to_owned(),
        }
    }

    /// Counts down from 3 and does `each` in every second. Answers how it went
    /// and the seconds that began.
    fn run(
        clicked: oneshot::Receiver<()>,
        each: impl AsyncFn(u32) -> Result<(), Error>,
    ) -> (Result<(), Error>, Vec<u32>) {
        let began = RefCell::new(Vec::new());
        let result = block_on(count_down(3, clicked, async |left| {
            began.borrow_mut().push(left);
            each(left).await
        }));
        (result, began.into_inner())
    }

    #[test]
    fn without_a_click_every_second_passes() {
        let clicked = clicks_on(&ticket("1"));
        assert_eq!(run(clicked, async |_| Ok(())), (Ok(()), vec![3, 2, 1]));
    }

    #[test]
    fn a_click_ends_the_second_that_is_passing() {
        let clicked = clicks_on(&ticket("1"));
        let second = async |left| {
            if left == 2 {
                send_now(&ticket("1"));
                std::future::pending::<()>().await;
            }
            Ok(())
        };
        assert_eq!(run(clicked, second), (Ok(()), vec![3, 2]));
    }

    #[test]
    fn a_click_is_for_one_message_only() {
        let (one, two) = (clicks_on(&ticket("1")), clicks_on(&ticket("2")));
        send_now(&ticket("2"));
        assert_eq!(run(one, async |_| Ok(())).1, [3, 2, 1]);
        let waits = async |_| std::future::pending().await;
        assert_eq!(run(two, waits), (Ok(()), vec![3]));
        // A second click, and one after the end.
        send_now(&ticket("2"));
        send_now(&ticket("1"));
    }

    #[test]
    fn a_wait_cut_short_is_an_error_and_never_lets_it_go() {
        let clicked = clicks_on(&ticket("1"));
        let cut = async |_| Err(Error::new(code::CANCELLED, "nobody waits"));
        let (result, began) = run(clicked, cut);
        assert_eq!(
            (result.unwrap_err().code.as_str(), began),
            ("cancelled", vec![3])
        );

        let (old, new) = (clicks_on(&ticket("1")), clicks_on(&ticket("1")));
        let waits = async |_| std::future::pending().await;
        assert!(run(old, waits).0.is_err());
        send_now(&ticket("1"));
        assert!(run(new, waits).0.is_ok());
    }

    #[test]
    fn the_button_does_not_move_while_the_time_goes_down() {
        for left in [10, 9] {
            let Node::Stack { children, .. } = countdown(left) else {
                panic!("a row");
            };
            assert!(matches!(&children[0], Node::Button { action, .. } if action == SEND_NOW));
        }
    }
}
