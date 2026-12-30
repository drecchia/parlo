//! What a user, or the author of a plugin, would see.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use serde_json::json;
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep, timeout};

use super::fake::*;
use crate::plugins::engine::*;
use crate::plugins::types::{ChatRef, ReadyReason};

/// Whether no timer is pending: with one, the paused clock would jump to it
/// as soon as every task waits.
async fn no_timer_is_pending() -> bool {
    let before = Instant::now();
    let (tell, told) = oneshot::channel();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        let _ = tell.send(());
    });
    told.await.unwrap();
    before == Instant::now()
}

// `ready`

#[tokio::test(start_paused = true)]
async fn ready_comes_before_anything_else_and_alone() {
    let rig = Rig::new(Limits::default());
    rig.enable(Some(ReadyReason::Enabled), |delivery| match delivery.kind {
        Kind::Ready => Act::Answer(secs(20)),
        _ => quick(),
    });
    rig.event("1/a", 1);
    rig.action("1/a", 2);
    sleep(secs(19)).await;
    assert_eq!(rig.world.read().given.len(), 1);
    sleep(secs(2)).await;
    let record = rig.world.read();
    assert_eq!(record.readies(), ["enabled"]);
    assert_eq!((record.events(), record.actions()), (vec![1], vec![2]));
    assert_eq!(record.owed, [None]);
}

#[tokio::test(start_paused = true)]
async fn a_plugin_enabled_long_ago_starts_only_when_it_is_needed() {
    let rig = Rig::enabled(|_| quick());
    assert!(no_timer_is_pending().await);
    assert_eq!(rig.world.read().starts, 0);
    rig.event("1/a", 1);
    sleep(secs(1)).await;
    let record = rig.world.read();
    assert_eq!((record.starts, record.given.len()), (1, 1));
}

#[tokio::test(start_paused = true)]
async fn a_ready_that_traps_twice_waits_for_resume_and_holds_nothing_up() {
    let fixed = Arc::new(AtomicBool::new(false));
    let rig = Rig::new(Limits::default());
    rig.enable(Some(ReadyReason::Enabled), {
        let fixed = Arc::clone(&fixed);
        move |delivery| match delivery.kind {
            Kind::Ready if !fixed.load(Ordering::Relaxed) => Act::Trap(secs(1), true),
            _ => quick(),
        }
    });
    rig.event("1/a", 1);
    sleep(secs(60)).await;
    {
        let record = rig.world.read();
        assert_eq!(record.readies(), ["enabled", "enabled"]);
        assert_eq!(record.events(), [1]);
        // Nothing told Parlo it was handled, so the next launch sends it.
        assert_eq!(record.owed, []);
    }
    assert!(rig.status().ready_given_up);
    fixed.store(true, Ordering::Relaxed);
    rig.engine.resume(PLUGIN);
    sleep(secs(1)).await;
    let record = rig.world.read();
    let readies = record.given.iter().filter(|it| it.kind == Kind::Ready);
    let tries: Vec<_> = readies.map(|it| (it.id.clone(), it.attempt)).collect();
    let id = &tries[0].0;
    assert_eq!(
        tries,
        [(id.clone(), 0), (id.clone(), 1), (id.clone(), 2)],
        "the same delivery each time"
    );
    assert_eq!(record.owed, [None]);
}

#[tokio::test(start_paused = true)]
async fn a_ready_that_answers_an_error_is_sent_again_once() {
    let rig = Rig::new(Limits::default());
    rig.enable(Some(ReadyReason::Enabled), |delivery| match delivery.kind {
        Kind::Ready => Act::Refuse(Duration::ZERO),
        _ => quick(),
    });
    rig.action("1/a", 1);
    sleep(secs(30)).await;
    let record = rig.world.read();
    assert_eq!(record.readies().len(), 2);
    assert_eq!((record.starts, record.actions()), (1, vec![1]));
}

#[tokio::test(start_paused = true)]
async fn a_ready_that_never_answers_is_ended_after_its_limit() {
    let rig = Rig::new(Limits::default());
    rig.enable(Some(ReadyReason::Enabled), |delivery| match delivery.kind {
        Kind::Ready => Act::Hang,
        _ => quick(),
    });
    rig.event("1/a", 1);
    sleep(secs(59)).await;
    assert_eq!(rig.world.read().starts, 1);
    sleep(secs(2 * 60 + 10 - 59)).await;
    let record = rig.world.read();
    assert_eq!((record.starts, record.events()), (3, vec![1]));
    assert!(record.lines.contains(&Line::Ended {
        why: Why::NoAnswer,
        restart_in: secs(1)
    }));
}

#[tokio::test(start_paused = true)]
async fn after_a_trap_the_plugin_hears_of_it_before_the_rest_goes_on() {
    let rig = Rig::enabled(|delivery| match delivery.call.attempt {
        0 if number(delivery) == Some(1) => Act::Trap(secs(1), true),
        _ => quick(),
    });
    rig.event("1/a", 1);
    rig.event("1/a", 2);
    sleep(secs(10)).await;
    let record = rig.world.read();
    let order: Vec<_> = record.given.iter().map(|it| it.kind).collect();
    use Kind::*;
    assert_eq!(order, [Event, Ready, Event, Event]);
    assert_eq!(record.readies(), ["restarted"]);
    assert_eq!(record.owed, [Some(ReadyReason::Restarted), None]);
    assert_eq!(record.events(), [1, 1, 2]);
    assert_eq!(record.given[0].id, record.given[2].id);
    assert_eq!(record.given[2].attempt, 1);
}

#[tokio::test(start_paused = true)]
async fn restarts_come_later_and_later() {
    let rig = Rig::enabled(|delivery| match delivery.kind {
        Kind::Ready => quick(),
        _ => Act::Trap(Duration::ZERO, true),
    });
    for number in 0..4 {
        rig.event("1/a", number);
    }
    sleep(secs(20 * 60)).await;
    let delays = |record: &Record| -> Vec<u64> {
        let ends = record.lines.iter().filter_map(|line| match line {
            Line::Ended { restart_in, .. } => Some(restart_in.as_secs()),
            _ => None,
        });
        ends.collect()
    };
    assert_eq!(delays(&rig.world.read()), [1, 5, 30, 30, 30, 30]);
    // A long quiet time forgives.
    rig.action("1/a", 9);
    sleep(secs(1)).await;
    assert_eq!(delays(&rig.world.read()).last(), Some(&1));
}

// `event`

#[tokio::test(start_paused = true)]
async fn a_slow_chat_does_not_hold_another() {
    let rig = Rig::enabled(|delivery| match number(delivery) {
        Some(1) => Act::Answer(secs(100)),
        _ => quick(),
    });
    rig.event("1/slow", 1);
    rig.event("1/slow", 2);
    rig.event("1/quick", 3);
    rig.event("2/slow", 4);
    sleep(secs(1)).await;
    assert_eq!(rig.world.read().events(), [1, 3, 4]);
    sleep(secs(100)).await;
    assert_eq!(rig.world.read().events(), [1, 3, 4, 2]);
}

#[tokio::test(start_paused = true)]
async fn eight_chats_at_once_and_no_more() {
    let rig = Rig::enabled(|_| Act::Answer(secs(1)));
    for number in 0..40 {
        rig.event(&format!("1/{}", number % 20), number);
    }
    sleep(secs(10)).await;
    let record = rig.world.read();
    assert_eq!(record.most_events_at_once, 8);
    assert_eq!(record.events().len(), 40);
}

#[tokio::test(start_paused = true)]
async fn a_full_queue_drops_the_oldest_and_says_so() {
    let rig = Rig::enabled(|_| quick());
    for number in 0..1030 {
        rig.event("1/a", number);
    }
    sleep(secs(60)).await;
    let record = rig.world.read();
    assert_eq!(record.events(), (6..1030).collect::<Vec<_>>());
    assert_eq!(record.lines[0], Line::QueueFull);
    assert_eq!(record.dropped_as(WhyDropped::QueueFull), 6);
}

#[tokio::test(start_paused = true)]
async fn one_message_in_a_hundred_that_traps_costs_only_itself() {
    for known in [true, false] {
        let rig = Rig::enabled(move |delivery| match number(delivery) {
            Some(42) => Act::Trap(Duration::from_millis(5), known),
            _ => quick(),
        });
        for number in 0..100 {
            rig.event(&format!("1/{}", number % 10), number);
        }
        sleep(secs(60)).await;
        let record = rig.world.read();
        assert_eq!(
            record
                .answered
                .iter()
                .filter(|id| id.starts_with("event"))
                .count(),
            99
        );
        let tries = record.events().iter().filter(|it| **it == 42).count();
        assert_eq!((tries, record.dropped(Kind::Event)), (2, 1));
        assert_eq!(record.toasts, []);
    }
}

#[tokio::test(start_paused = true)]
async fn a_plugin_that_always_traps_loses_its_events_but_keeps_its_menu() {
    let rig = Rig::enabled(|delivery| match delivery.kind {
        Kind::Action => quick(),
        _ => Act::Trap(Duration::ZERO, true),
    });
    for number in 0..10 {
        rig.event("1/a", number);
    }
    sleep(secs(5 * 60)).await;
    {
        let record = rig.world.read();
        assert_eq!(record.events(), [0, 0, 1, 1, 2, 2]);
        assert_eq!(record.toasts, [Toast::Suspended(Kind::Event)]);
        assert_eq!(record.dropped_as(WhyDropped::Suspended), 7);
    }
    rig.event("1/a", 20);
    rig.event("1/a", 21);
    rig.action("1/a", 22);
    sleep(secs(60)).await;
    assert_eq!(rig.world.read().actions(), [22]);
    assert_eq!(rig.world.read().events().len(), 6);
    let status = rig.status();
    assert_eq!((status.events_suspended, status.missed), (true, 2));
    assert!(status.can_resume() && !status.actions_suspended);

    rig.engine.resume(PLUGIN);
    assert_eq!(rig.world.read().dropped_as(WhyDropped::Suspended), 9);
    rig.event("1/a", 23);
    // Behind the two tries of its `ready`.
    sleep(secs(10)).await;
    assert_eq!(rig.world.read().events().last(), Some(&23));
}

#[tokio::test(start_paused = true)]
async fn failures_far_apart_suspend_nothing() {
    let rig = Rig::enabled(|delivery| match delivery.kind {
        Kind::Event => Act::Trap(Duration::ZERO, true),
        _ => quick(),
    });
    for number in 0..10 {
        rig.event("1/a", number);
        sleep(secs(6 * 60)).await;
    }
    assert_eq!(rig.world.read().toasts, []);
}

#[tokio::test(start_paused = true)]
async fn a_task_left_behind_is_charged_to_the_delivery_that_left_it() {
    for known in [true, false] {
        let rig = Rig::enabled(move |delivery| match delivery.kind {
            Kind::Event => Act::TrapLater(secs(1), known),
            _ => quick(),
        });
        for number in 0..5 {
            rig.event("1/a", number);
            sleep(secs(60)).await;
        }
        let record = rig.world.read();
        // Each was answered, so none comes twice.
        assert_eq!(record.events(), [0, 1, 2]);
        assert_eq!(record.toasts, [Toast::Suspended(Kind::Event)]);
    }
}

#[tokio::test(start_paused = true)]
async fn work_resumed_after_a_restart_that_always_traps_comes_to_rest() {
    let rig = Rig::enabled(|delivery| match delivery.kind {
        Kind::Ready => Act::TrapLater(secs(1), true),
        _ if delivery.call.attempt == 0 => Act::Trap(Duration::ZERO, true),
        _ => Act::Answer(secs(3)),
    });
    rig.event("1/a", 1);
    sleep(secs(10 * 60)).await;
    let record = rig.world.read();
    // The event is not to blame, and is handled once the other gives up.
    assert_eq!(record.readies().len(), 3);
    assert_eq!(record.toasts, [Toast::Suspended(Kind::Ready)]);
    assert_eq!(record.dropped(Kind::Event), 0);
    assert_eq!(
        record
            .answered
            .iter()
            .filter(|id| id.starts_with("event"))
            .count(),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn a_chat_locked_while_its_event_waits_is_not_delivered() {
    let open = Arc::new(AtomicBool::new(true));
    let rig = Rig::enabled(|_| Act::Answer(secs(1)));
    for number in 0..3 {
        let open = Arc::clone(&open);
        let allowed: Allowed = Arc::new(move || open.load(Ordering::Relaxed));
        rig.event_if("1/a", number, allowed);
    }
    sleep(Duration::from_millis(1500)).await;
    open.store(false, Ordering::Relaxed);
    sleep(secs(10)).await;
    let record = rig.world.read();
    assert_eq!(record.events(), [0, 1]);
    assert_eq!(record.dropped_as(WhyDropped::NotAllowed), 1);
}

#[tokio::test(start_paused = true)]
async fn what_changes_while_permission_is_asked_counts() {
    let nothing: fn(&Rig) = |_| {};
    let cancel: fn(&Rig) = |rig| drop(rig.engine.cancel(&Place::Chat(place("1/a"))));
    let disable: fn(&Rig) = |rig| drop(rig.engine.disable(PLUGIN));
    let update: fn(&Rig) = |rig| {
        let new = rig.component(2, |_| quick());
        rig.engine.update(PLUGIN, Arc::new(new));
    };
    for (change, given_to, dropped) in [
        (nothing, vec![1], 0),
        (cancel, vec![], 1),
        (disable, vec![], 1),
        (update, vec![2], 0),
    ] {
        let rig = Arc::new(Rig::enabled(|_| quick()));
        let weak = Arc::downgrade(&rig);
        let asked = AtomicBool::new(false);
        let allowed: Allowed = Arc::new(move || {
            if !asked.swap(true, Ordering::Relaxed) {
                change(&weak.upgrade().unwrap());
            }
            true
        });
        rig.event_if("1/a", 1, allowed);
        sleep(secs(1)).await;
        let record = rig.world.read();
        let events = record.given.iter().filter(|it| it.kind == Kind::Event);
        let versions: Vec<_> = events.map(|it| it.version).collect();
        assert_eq!((versions, record.dropped(Kind::Event)), (given_to, dropped));
    }
}

#[tokio::test(start_paused = true)]
async fn nothing_is_kept_of_a_message_that_is_over() {
    let rig = Rig::enabled(|delivery| match number(delivery) {
        Some(0) => quick(),
        _ => Act::Trap(Duration::ZERO, true),
    });
    let kept: Vec<_> = (0..9)
        .map(|number| {
            let content = Arc::new(());
            let kept = Arc::downgrade(&content);
            let allowed: Allowed = Arc::new(move || Arc::strong_count(&content) > 0);
            rig.event_if("1/a", number, allowed);
            kept
        })
        .collect();
    sleep(Duration::from_millis(500)).await;
    assert!(kept[0].upgrade().is_none());
    assert!(kept[1].upgrade().is_some());
    sleep(secs(5 * 60)).await;
    assert!(rig.status().events_suspended);
    assert!(kept.iter().all(|kept| kept.upgrade().is_none()));
}

// Handlers that never answer

#[tokio::test(start_paused = true)]
async fn eight_stuck_chats_give_way_to_a_ninth() {
    let rig = Rig::enabled(|delivery| match number(delivery) {
        Some(0..8) => Act::Stuck,
        _ => quick(),
    });
    for number in 0..8 {
        rig.event(&format!("1/{number}"), number);
    }
    rig.event("1/9", 9);
    // Behind a stuck one of its own chat.
    rig.event("1/0", 10);
    sleep(secs(599)).await;
    assert_eq!(rig.world.read().events().len(), 8);
    sleep(secs(3)).await;
    let record = rig.world.read();
    assert_eq!(record.events()[8..], [9, 10]);
    assert_eq!(record.dropped_as(WhyDropped::NoAnswer), 8);
    assert_eq!((record.starts, record.toasts.len()), (2, 0));
}

#[tokio::test(start_paused = true)]
async fn one_hang_after_another_suspends_the_events_but_not_the_menu() {
    let rig = Rig::enabled(|delivery| match delivery.kind {
        Kind::Event => Act::Stuck,
        _ => quick(),
    });
    for number in 0..5 {
        rig.event("1/a", number);
    }
    sleep(secs(31 * 60)).await;
    assert!(rig.status().events_suspended);
    rig.action("1/a", 9);
    sleep(secs(60)).await;
    let record = rig.world.read();
    assert_eq!(
        (record.events(), record.actions()),
        (vec![0, 1, 2], vec![9])
    );
    assert_eq!(record.toasts, [Toast::Suspended(Kind::Event)]);
}

#[tokio::test(start_paused = true)]
async fn a_stuck_click_is_said_and_the_innocent_go_again_together() {
    let rig = Rig::enabled(|delivery| match (delivery.kind, delivery.call.attempt) {
        (Kind::Action, _) => Act::Stuck,
        (Kind::Event, 0) => Act::Answer(secs(60)),
        _ => Act::Answer(secs(5)),
    });
    rig.action("1/a", 1);
    sleep(secs(570)).await;
    for number in 2..5 {
        rig.event(&format!("1/{number}"), number);
    }
    // The restart, the 5 s of `ready`, and 5 s for all three at once.
    sleep(secs(30 + 1 + 5 + 6)).await;
    let record = rig.world.read();
    assert_eq!(record.toasts, [Toast::ActionLost]);
    assert_eq!(record.events(), [2, 3, 4, 2, 3, 4]);
    let answered = record.answered.iter().filter(|id| id.starts_with("event"));
    assert_eq!((answered.count(), record.dropped(Kind::Event)), (3, 0));
}

#[tokio::test(start_paused = true)]
async fn a_task_may_outlive_the_deadline_of_its_handler() {
    let rig = Rig::enabled(|_| Act::Work(secs(60 * 60)));
    rig.event("1/a", 1);
    sleep(secs(59 * 60)).await;
    let record = rig.world.read();
    assert_eq!((record.alive, record.starts, record.lines.len()), (1, 1, 0));
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_stuck_handler_returns_and_charges_nobody() {
    let rig = Rig::enabled(|delivery| match number(delivery) {
        Some(0..4) => Act::Stuck,
        _ => Act::Answer(secs(12)),
    });
    for round in 0..4 {
        rig.event("1/a", round);
        rig.event("2/a", 10 + round);
        sleep(secs(1)).await;
        let before = Instant::now();
        rig.engine.cancel(&Place::Account("1".to_owned())).await;
        assert_eq!(before.elapsed(), secs(10));
        sleep(secs(60)).await;
    }
    let record = rig.world.read();
    // The other account's went again each time.
    let rounds = (0..4).flat_map(|round| [round, 10 + round, 10 + round]);
    assert_eq!(record.events(), rounds.collect::<Vec<_>>());
    let answered = record.answered.iter().filter(|id| id.starts_with("event"));
    assert_eq!(answered.count(), 4);
    assert!(record.toasts.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_night_asleep_makes_nothing_late() {
    let rig = Rig::enabled(|_| Act::Hang);
    rig.event("1/a", 1);
    sleep(secs(60)).await;
    tokio::time::advance(secs(8 * 60 * 60)).await;
    sleep(secs(8 * 60)).await;
    assert_eq!(rig.world.read().dropped(Kind::Event), 0);
    sleep(secs(2 * 60)).await;
    assert_eq!(rig.world.read().dropped(Kind::Event), 1);
}

// `ui.action`

#[tokio::test(start_paused = true)]
async fn clicks_on_one_message_wait_for_each_other_and_for_nothing_else() {
    let rig = Rig::enabled(|_| Act::Answer(secs(10)));
    for number in 0..9 {
        rig.event(&format!("1/{number}"), number);
    }
    sleep(secs(1)).await;
    rig.action("1/a", 10);
    rig.action("1/a", 11);
    rig.action("1/b", 12);
    sleep(secs(1)).await;
    assert_eq!(rig.world.read().actions(), [10, 12]);
    sleep(secs(10)).await;
    assert_eq!(rig.world.read().actions(), [10, 12, 11]);
}

#[tokio::test(start_paused = true)]
async fn a_click_that_dies_is_said_and_not_replayed() {
    let rig = Rig::enabled(|delivery| match number(delivery) {
        Some(1) => Act::Trap(secs(1), false),
        _ => quick(),
    });
    rig.action("1/a", 1);
    rig.action("1/a", 2);
    sleep(secs(1) + Duration::from_millis(1)).await;
    assert_eq!(rig.world.read().toasts, [Toast::ActionLost]);
    sleep(secs(10)).await;
    let record = rig.world.read();
    assert_eq!(record.actions(), [1, 2]);
    assert_eq!(record.toasts, [Toast::ActionLost]);
}

#[tokio::test(start_paused = true)]
async fn clicks_that_always_trap_do_not_suspend_the_events() {
    let rig = Rig::enabled(|delivery| match delivery.kind {
        Kind::Action => Act::Trap(Duration::ZERO, true),
        _ => quick(),
    });
    for number in 0..4 {
        rig.action("1/a", number);
        sleep(secs(60)).await;
    }
    rig.event("1/a", 9);
    sleep(secs(1)).await;
    let record = rig.world.read();
    assert_eq!(
        (record.actions(), record.events()),
        (vec![0, 1, 2], vec![9])
    );
    let lost = record.toasts.iter().filter(|it| **it == Toast::ActionLost);
    assert_eq!(lost.count(), 4, "the refused click is said too");
    assert!(record.toasts.contains(&Toast::Suspended(Kind::Action)));
}

// Starting, stopping, replacing

#[tokio::test(start_paused = true)]
async fn an_idle_plugin_is_stopped_and_costs_no_timer() {
    let rig = Rig::enabled(|_| Act::Work(secs(20 * 60)));
    rig.event("1/a", 1);
    // It works on in a task of its own, which is not idling.
    sleep(secs(24 * 60)).await;
    assert_eq!(rig.world.read().alive, 1);
    sleep(secs(2 * 60)).await;
    assert_eq!(rig.world.read().alive, 0);
    assert!(no_timer_is_pending().await);
    rig.event("1/a", 2);
    sleep(secs(1)).await;
    let record = rig.world.read();
    assert_eq!((record.starts, record.events()), (2, vec![1, 2]));
    assert_eq!(record.readies(), [""; 0]);
}

#[tokio::test(start_paused = true)]
async fn a_component_that_never_starts_is_given_up() {
    let rig = Rig::new(Limits::default());
    let mut component = rig.component(1, |_| quick());
    component.start = Box::new(|| (secs(1), false));
    let owed = Some(ReadyReason::Enabled);
    rig.engine
        .enable(PLUGIN, Arc::new(component), owed)
        .unwrap();
    rig.event("1/a", 1);
    rig.action("1/a", 2);
    sleep(secs(60 * 60)).await;
    assert!(no_timer_is_pending().await);
    let record = rig.world.read();
    assert!(record.starts <= 6, "{} starts", record.starts);
    assert_eq!(
        (record.dropped(Kind::Event), record.dropped(Kind::Action)),
        (1, 1)
    );
    assert!(record.toasts.contains(&Toast::ActionLost));
}

/// Its start function waits for something that never comes.
#[tokio::test(start_paused = true)]
async fn a_component_that_hangs_as_it_starts_is_given_up() {
    let rig = Rig::new(Limits::default());
    let mut component = rig.component(1, |_| quick());
    component.start = Box::new(|| (secs(365 * 24 * 60 * 60), true));
    rig.engine
        .enable(PLUGIN, Arc::new(component), None)
        .unwrap();
    rig.action("1/a", 1);
    sleep(secs(61)).await;
    let record = rig.world.read();
    assert_eq!(record.dropped(Kind::Action), 1);
    let ends = record
        .lines
        .iter()
        .any(|line| matches!(line, Line::Ended { why, .. } if *why == Why::NoAnswer));
    assert!(ends, "{:?}", record.lines);
}

#[tokio::test(start_paused = true)]
async fn an_account_removed_while_its_message_is_handled() {
    let rig = Rig::enabled(|delivery| match number(delivery) {
        // The host fails its calls, and then it traps over it.
        Some(1) => Act::Trap(secs(5), false),
        Some(2) => Act::Hang,
        _ => Act::Answer(secs(9)),
    });
    rig.event("1/a", 1);
    rig.event("1/b", 2);
    rig.event("1/a", 3);
    rig.event("2/a", 4);
    rig.action("1/a", 5);
    rig.action("1/a", 6);
    sleep(secs(1)).await;
    let account = Place::Account("1".to_owned());
    let over = rig.engine.cancel(&account);
    assert!(timeout(secs(2), over).await.is_err(), "one still runs");
    let over = rig.engine.cancel(&account);
    assert!(timeout(secs(3), over).await.is_ok());
    sleep(secs(60)).await;
    let record = rig.world.read();
    assert_eq!(record.cancelled[0], account);
    // Only the other account's is tried again, and nobody hears of the rest.
    assert_eq!(record.events(), [1, 2, 4, 4]);
    assert_eq!((record.actions(), record.toasts.len()), (vec![5], 0));
}

#[tokio::test(start_paused = true)]
async fn a_deleted_chat_takes_only_its_own_with_it() {
    let rig = Rig::enabled(|_| Act::Answer(secs(1)));
    for (number, chat) in (0..).zip(["1/a", "1/b", "1/a", "1/b", "2/a"]) {
        rig.event(chat, number);
    }
    sleep(Duration::from_millis(500)).await;
    let chat: ChatRef = place("1/a");
    drop(rig.engine.cancel(&Place::Chat(chat)));
    sleep(secs(9)).await;
    let mut events = rig.world.read().events();
    events.sort_unstable();
    assert_eq!(events, [0, 1, 3, 4]);
}

#[tokio::test(start_paused = true)]
async fn an_update_during_a_restart_delay_starts_at_once() {
    let rig = Rig::enabled(|delivery| match delivery.kind {
        Kind::Ready => quick(),
        _ => Act::Trap(Duration::ZERO, true),
    });
    rig.event("1/a", 1);
    rig.event("1/a", 2);
    sleep(secs(8)).await;
    // 1 was dropped, and the next start is seconds away.
    assert_eq!(rig.world.read().alive, 0);
    rig.engine
        .update(PLUGIN, Arc::new(rig.component(2, |_| quick())));
    sleep(Duration::from_millis(100)).await;
    let record = rig.world.read();
    assert_eq!(record.readies().last().unwrap(), "updated");
    let last = record.given.last().unwrap();
    assert_eq!((last.version, last.payload["n"].as_u64()), (2, Some(2)));
    assert_eq!(record.owed.last(), Some(&None));
}

#[tokio::test(start_paused = true)]
async fn an_update_lets_the_old_version_finish_but_not_for_ever() {
    let rig = Rig::enabled(|delivery| match number(delivery) {
        Some(1) => Act::Answer(secs(5)),
        _ => Act::Hang,
    });
    rig.event("1/a", 1);
    rig.event("1/b", 2);
    rig.action("1/a", 3);
    sleep(secs(1)).await;
    rig.event("1/a", 4);
    rig.engine
        .update(PLUGIN, Arc::new(rig.component(2, |_| quick())));
    sleep(secs(9)).await;
    assert_eq!(rig.world.read().starts, 1);
    sleep(secs(2)).await;
    let record = rig.world.read();
    let new: Vec<_> = record.given.iter().filter(|it| it.version == 2).collect();
    assert_eq!(new[0].payload, json!({ "reason": "updated" }));
    let events: Vec<_> = new[1..].iter().map(|it| it.payload["n"].as_u64()).collect();
    assert_eq!(events, [Some(2), Some(4)]);
    assert_eq!(record.toasts, [Toast::ActionLost]);
}

#[tokio::test(start_paused = true)]
async fn an_update_brings_back_what_was_suspended() {
    let rig = Rig::enabled(|delivery| match delivery.kind {
        Kind::Event => Act::Trap(Duration::ZERO, true),
        _ => quick(),
    });
    for number in 0..3 {
        rig.event("1/a", number);
    }
    sleep(secs(5 * 60)).await;
    assert!(rig.status().events_suspended);
    rig.engine
        .update(PLUGIN, Arc::new(rig.component(2, |_| quick())));
    rig.event("1/a", 9);
    sleep(secs(1)).await;
    assert!(!rig.status().can_resume());
    assert_eq!(rig.world.read().events().last(), Some(&9));
}

#[tokio::test(start_paused = true)]
async fn a_plugin_disabled_and_enabled_again_while_it_works() {
    let rig = Rig::enabled(|_| Act::Answer(secs(30)));
    rig.event("1/a", 1);
    rig.event("1/a", 2);
    sleep(secs(1)).await;
    let gone = rig.engine.disable(PLUGIN);
    rig.event("1/a", 3);
    assert_eq!(rig.engine.status(PLUGIN), None);
    rig.enable(Some(ReadyReason::Enabled), |_| quick());
    rig.event("1/a", 4);
    // That there are never two instances is checked by the fake.
    gone.await;
    sleep(secs(1)).await;
    let record = rig.world.read();
    assert_eq!(record.events(), [1, 4]);
    assert_eq!(record.dropped_as(WhyDropped::Closed), 2);
}

#[tokio::test(start_paused = true)]
async fn closing_parlo_waits_for_what_is_in_hand_but_not_past_the_deadline() {
    let rig = Rig::enabled(|_| Act::Answer(secs(2)));
    rig.event("1/a", 1);
    rig.event("1/a", 2);
    sleep(secs(1)).await;
    let before = Instant::now();
    rig.engine.shutdown(secs(10)).await;
    assert_eq!(before.elapsed(), secs(1));
    assert_eq!(rig.world.read().answered.len(), 1);
    assert_eq!(rig.world.read().alive, 0);

    let rig = Rig::enabled(|_| Act::Hang);
    rig.event("1/a", 1);
    sleep(secs(1)).await;
    let before = Instant::now();
    rig.engine.shutdown(secs(10)).await;
    assert_eq!((before.elapsed(), rig.world.read().alive), (secs(5), 0));

    let rig = Rig::new(Limits::default());
    let mut component = rig.component(1, |_| Act::Hang);
    component.deaf = true;
    rig.engine
        .enable(PLUGIN, Arc::new(component), None)
        .unwrap();
    rig.event("1/a", 1);
    sleep(secs(1)).await;
    let before = Instant::now();
    rig.engine.shutdown(secs(10)).await;
    assert_eq!(before.elapsed(), secs(10));
}

/// Tells when the thread it was made on ends.
struct Farewell(mpsc::Sender<Option<String>>);

impl Drop for Farewell {
    fn drop(&mut self) {
        let _ = self.0.send(None);
    }
}

thread_local! {
    static FAREWELL: std::cell::RefCell<Option<Farewell>> = const { std::cell::RefCell::new(None) };
}

/// On threads of its own and the real clock.
#[test]
fn the_threads_live_as_long_as_a_plugin_is_enabled() {
    let world = Arc::new(World::default());
    let engine = Engine::new(Limits::default(), Arc::clone(&world) as Arc<dyn Outside>);
    let (tell, told) = mpsc::channel();
    let tries = Arc::new(AtomicU32::new(0));
    for round in 1..=3 {
        let component = Fake {
            world: Arc::clone(&world),
            version: round,
            start: Box::new(|| (Duration::ZERO, true)),
            script: Arc::new({
                let (tell, tries) = (tell.clone(), Arc::clone(&tries));
                move |_| {
                    tries.fetch_add(1, Ordering::Relaxed);
                    let name = std::thread::current().name().map(str::to_owned);
                    FAREWELL.set(Some(Farewell(tell.clone())));
                    tell.send(name).unwrap();
                    Act::Answer(Duration::ZERO)
                }
            }),
            deaf: false,
            lag: Duration::ZERO,
        };
        let owed = Some(ReadyReason::Enabled);
        engine.enable(PLUGIN, Arc::new(component), owed).unwrap();
        let limit = secs(10);
        let name = told.recv_timeout(limit).expect("it runs");
        assert_eq!(name.as_deref(), Some("parlo-plugins"));
        if round == 2 {
            // Also from a thread that has no runtime.
            let (done, over) = mpsc::channel();
            let shutdown = engine.shutdown(secs(5));
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap()
                    .block_on(shutdown);
                done.send(()).unwrap();
            });
            over.recv_timeout(limit).expect("it shuts down");
        } else {
            drop(engine.disable(PLUGIN));
        }
        let gone = told.recv_timeout(limit).expect("its thread ends");
        assert_eq!(gone, None);
    }
    assert_eq!(tries.load(Ordering::Relaxed), 3);
}

/// Plugins that hold every thread they run on. On the real clock.
#[test]
fn closing_parlo_does_not_wait_for_a_thread_a_plugin_holds() {
    let world = Arc::new(World::default());
    let engine = Engine::new(Limits::default(), Arc::clone(&world) as Arc<dyn Outside>);
    let component = Fake {
        world: Arc::clone(&world),
        version: 1,
        start: Box::new(|| (Duration::ZERO, true)),
        script: Arc::new(|_| Act::Hold(secs(20))),
        deaf: false,
        lag: Duration::ZERO,
    };
    engine.enable(PLUGIN, Arc::new(component), None).unwrap();
    for chat in 1..=4 {
        let allowed: Allowed = Arc::new(|| true);
        let payload = serde_json::json!({ "n": chat });
        engine.event(
            PLUGIN,
            Some(place(&format!("1/{chat}"))),
            payload,
            Some(chat),
            allowed,
            None,
        );
    }
    let start = std::time::Instant::now();
    while world.read().given.len() < 2 {
        assert!(start.elapsed() < secs(10), "it runs");
        std::thread::sleep(Duration::from_millis(5));
    }
    // Both threads have picked one up by now.
    std::thread::sleep(Duration::from_millis(200));
    let (done, over) = mpsc::channel();
    let shutdown = engine.shutdown(secs(1));
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(shutdown);
        done.send(()).unwrap();
    });
    let closed = over.recv_timeout(secs(10));
    closed.expect("it closes although both threads are held");
}

// What is given once

/// A reply, and where what it said goes.
fn told() -> (
    Reply,
    mpsc::Receiver<Result<String, crate::plugins::types::Error>>,
) {
    let (say, said) = mpsc::channel();
    let reply = Reply::once(move |answer| {
        let _ = say.send(answer);
    });
    (reply, said)
}

fn due(rig: &Rig, number: u64, attempt: u32) -> Option<bool> {
    let (reply, said) = told();
    let name = format!("{NAMED}1-{number}");
    let payload = json!({ "n": number });
    let began = Some(number as i64);
    let account = Some("1".to_owned());
    let allowed: Allowed = Arc::new(|| true);
    rig.engine.due(
        PLUGIN, name, account, payload, began, allowed, attempt, reply,
    );
    // Whether it was turned away at once.
    let said = said.try_recv().ok()?;
    Some(Reply::is_unanswered(&said.unwrap_err()))
}

#[tokio::test(start_paused = true)]
async fn a_schedule_keeps_its_id_and_its_failures_suspend_only_its_kind() {
    let rig = Rig::new(Limits::default());
    rig.enable(None, |delivery| match (delivery.kind, number(delivery)) {
        (Kind::Due, Some(1)) => quick(),
        (Kind::Due, _) => Act::Trap(Duration::ZERO, true),
        _ => quick(),
    });
    assert_eq!(due(&rig, 1, 2), None);
    sleep(secs(1)).await;
    {
        let record = rig.world.read();
        let given = &record.given[0];
        assert_eq!((given.id.as_str(), given.attempt), ("schedule-1-1", 2));
    }
    for number in 2..5 {
        assert_eq!(due(&rig, number, 0), None);
        sleep(secs(60)).await;
    }
    assert!(rig.status().due_suspended && !rig.status().events_suspended);
    assert_eq!(due(&rig, 5, 0), Some(true), "it was never given");
    rig.event("1/a", 9);
    sleep(secs(60)).await;
    let record = rig.world.read();
    let dues = record.given.iter().filter(|given| given.kind == Kind::Due);
    assert_eq!(dues.count(), 4, "each was given once");
    assert_eq!(record.events(), [9]);
}

#[tokio::test(start_paused = true)]
async fn an_entry_is_given_once_and_its_failures_are_not_the_plugins() {
    let rig = Rig::new(Limits::default());
    rig.enable(None, |_| Act::Trap(Duration::ZERO, true));
    let entry = |number: u64| {
        let (reply, said) = told();
        rig.engine.entry(
            PLUGIN,
            place("1/a"),
            json!({ "n": number }),
            Some(number as i64),
            Arc::new(|| true),
            0,
            reply,
        );
        said
    };
    for number in 1..5 {
        let said = entry(number);
        sleep(secs(60)).await;
        let error = said.try_recv().unwrap().unwrap_err();
        assert_eq!(error.code, "failed");
        assert!(Reply::is_unanswered(&error));
    }
    assert_eq!(rig.world.read().events(), [1, 2, 3, 4]);
    assert!(!rig.status().events_suspended);
    // Waiting for the restart when the plugin goes: it never had this one.
    let first = entry(5);
    sleep(secs(5)).await;
    let waiting = entry(6);
    drop(rig.engine.disable(PLUGIN));
    sleep(secs(1)).await;
    assert_eq!(first.try_recv().unwrap().unwrap_err().code, "failed");
    assert_eq!(waiting.try_recv().unwrap().unwrap_err().code, "cancelled");
}
