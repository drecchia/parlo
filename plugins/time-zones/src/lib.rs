//! Shows how far off a contact's clock is, and asks before a message leaves
//! while it is night there.
//!
//! The band above the message box has the difference and not the time. Parlo
//! keeps what a plugin drew until it draws again, so a time would have to be
//! drawn every minute, and would still be wrong after the computer slept.
//! `look` keeps the difference right, every half hour for all chats at once.
//!
//! What is decided is in `zone`, what is shown in `view`.

#[cfg(test)]
mod stand_in;
mod view;
mod zone;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use parlo_plugin::types::{
    ChatRef, Error, Findings, Hook, Keep, Needed, Node, Op, Open, Owner, Query, Ready, Record,
    RecordRef, Schedule, ScheduleDue, SetSetting, SetTree, SettingRef, Star, Toast, Tone, Tree,
    UiAction, UiKey, code, draft,
};
use parlo_plugin::{Delivery, Level, Plugin};
#[cfg(not(test))]
use parlo_plugin::{chats, info, log, schedule, store, ui};
use serde_json::{Value, json};
#[cfg(test)]
use stand_in::{chats, info, log, now, schedule, store, ui};
use zone::Place;

/// Of a chat: the zone and the difference its band was drawn with.
const DRAWN: &str = "drawn";
/// Of the app: the moment until which nothing is asked.
const PAUSED: &str = "paused-until";
/// The schedule.
const LOOK: &str = "look";

struct TimeZones;
parlo_plugin::export!(TimeZones);

impl Plugin for TimeZones {
    async fn ready(_: Delivery, _: Ready) -> Result<(), Error> {
        ui::set(&SetTree {
            anchor: "chat-menu".to_owned(),
            key: UiKey::Default(Star::Star),
            tree: Some(Tree::Menu(view::menu())),
            keep: Keep::Stored,
            at: None,
        })
        .await
    }

    /// A chat is on the screen without its band.
    async fn ui_needed(_: Delivery, needed: Needed) -> Result<(), Error> {
        match needed.key {
            UiKey::Chat(chat) => draw(&chat).await,
            _ => Ok(()),
        }
    }

    async fn ui_action(delivery: Delivery, used: UiAction) -> Result<(), Error> {
        let UiKey::Chat(chat) = used.key else {
            return Err(Error::new(code::INVALID_PARAMS, "no chat"));
        };
        match used.action.as_str() {
            view::OPEN => show(&chat, Some(delivery.id), None).await,
            view::FIND => {
                let city = used.values.get(view::CITY).map_or("", String::as_str);
                show(&chat, None, Some(zone::search(city))).await
            }
            view::FORGET => correct(&chat, Value::Null).await,
            view::OFF => {
                set(&chat, "warn", false.into(), Some(delivery.id)).await?;
                draw(&chat).await
            }
            view::PAUSE => pause().await,
            view::RESUME => {
                store::batch(vec![Op::Delete(app(PAUSED))]).await?;
                show(&chat, None, None).await
            }
            action => match action.strip_prefix(view::USE) {
                Some(name) => correct(&chat, name.into()).await,
                None => Err(Error::new(code::INVALID_PARAMS, "no such action")),
            },
        }
    }

    /// Parlo calls it only for what the user sends to one person, where the
    /// question is on. No finding lets the message go, and so does an error.
    async fn guard(_: Delivery, hook: Hook) -> Result<Findings, Error> {
        let now = now();
        let nothing = Ok(Findings::default());
        let Some(place) = place_of(&hook.chat).await? else {
            // The band that says so is not there when the question was turned on
            // again in the menu: Parlo does not tell of that.
            redraw(&hook.chat).await;
            return nothing;
        };
        if paused(now).await?.is_some() || is_own(&hook.chat).await? {
            return nothing;
        }
        // Who writes at night to somebody with the same night knows it. Parlo
        // also says UTC of a computer whose zone it cannot name: then it asks.
        let home = home().await?;
        if home.iana_name() != Some("UTC") && zone::ahead(&place.zone, &home, now) == 0 {
            return nothing;
        }
        let from = setting("quiet-from", None).await?.unwrap_or(22);
        let until = setting("quiet-until", None).await?.unwrap_or(7);
        let night = place.is_night(from, until, now);
        let findings = night.then(|| view::night(&place, now));
        Ok(Findings {
            findings: findings.into_iter().collect(),
        })
    }

    async fn schedule_due(_: Delivery, _: ScheduleDue) -> Result<(), Error> {
        look().await
    }
}

#[cfg(not(test))]
fn now() -> Timestamp {
    Timestamp::now()
}

/// Draws the band of a chat, and remembers with what.
async fn draw(chat: &ChatRef) -> Result<(), Error> {
    let now = now();
    let place = place_of(chat).await?;
    let asks = setting("warn", Some(chat)).await?.unwrap_or(true);
    let at = RecordRef::new(Owner::Chat(chat.clone()), DRAWN);
    let Some(place) = place else {
        let asks = asks && !is_own(chat).await?;
        set_band(chat, view::band(None, asks)).await?;
        // Time changes nothing here.
        return store::batch(vec![Op::Delete(at)]).await;
    };
    let ahead = zone::ahead(&place.zone, &home().await?, now);
    look_later(now).await?;
    set_band(chat, view::band(Some((&place, ahead)), asks)).await?;
    store::batch(vec![Op::Put(Record::new(at, json!((place.name, ahead))))]).await
}

/// The same beside other work, which a band that cannot be drawn does not stop.
async fn redraw(chat: &ChatRef) {
    if let Err(error) = draw(chat).await {
        log(Level::Warn, &format!("a band: {}", error.code));
    }
}

/// Until Parlo closes: then the chats on the screen are asked for again.
async fn set_band(chat: &ChatRef, band: Node) -> Result<(), Error> {
    ui::set(&SetTree {
        anchor: draft::COMPOSER_BAND.to_owned(),
        key: UiKey::Chat(chat.clone()),
        tree: Some(Tree::Band(band)),
        keep: Keep::Session,
        at: None,
    })
    .await
}

/// Draws the bands again whose difference is another one by now: the clocks
/// changed there or here, or the computer went to another time zone.
async fn look() -> Result<(), Error> {
    let now = now();
    // First, so that a failure below does not end the looks.
    look_later(now).await?;
    let home = home().await?;
    let mut query = Query {
        prefix: DRAWN.to_owned(),
        ..Query::default()
    };
    loop {
        let page = store::list(&query).await?;
        for record in page.records {
            let drawn: Option<(String, i32)> = serde_json::from_value(record.value).ok();
            let (Some((name, ahead)), Owner::Chat(chat)) = (drawn, record.at.owner) else {
                continue;
            };
            let same =
                TimeZone::get(&name).is_ok_and(|there| zone::ahead(&there, &home, now) == ahead);
            if !same {
                redraw(&chat).await;
            }
        }
        query.after = page.after;
        if query.after.is_none() {
            return Ok(());
        }
    }
}

/// The same moment for every chat, so there is one schedule.
async fn look_later(now: Timestamp) -> Result<(), Error> {
    schedule::set(&Schedule {
        key: LOOK.to_owned(),
        account: None,
        at: Some(zone::next_look(now.as_millisecond())),
    })
    .await
}

/// Opens the dialog in answer to the click `cause`, or changes the open one.
async fn show(
    chat: &ChatRef,
    cause: Option<String>,
    found: Option<Vec<String>>,
) -> Result<(), Error> {
    let now = now();
    let place = place_of(chat).await?;
    let changes = cause.is_none();
    let opened = ui::open(&Open {
        anchor: draft::DIALOG.to_owned(),
        key: UiKey::Chat(chat.clone()),
        title: "Time zone of this contact".into(),
        tree: view::dialog(place.as_ref(), now, paused(now).await?, found.as_deref()),
        cause,
    })
    .await;
    // The user may have closed it meanwhile.
    if changes { Ok(()) } else { opened }
}

/// Keeps what the user said of a contact; null goes back to the number.
async fn correct(chat: &ChatRef, zone: Value) -> Result<(), Error> {
    set(chat, "zone", zone, None).await?;
    draw(chat).await?;
    show(chat, None, None).await
}

/// Asks nothing until midnight, in every chat.
async fn pause() -> Result<(), Error> {
    let until = zone::end_of_day(now(), &home().await?)
        .map_err(|error| Error::new(code::FAILED, error.to_string()))?;
    store::batch(vec![Op::Put(Record::new(app(PAUSED), until.into()))]).await?;
    ui::toast(&Toast {
        text: "Nothing is asked in any chat until midnight.".into(),
        tone: Tone::Neutral,
        chat: None,
    })
    .await
}

/// The moment until which nothing is asked, while it is still to come.
async fn paused(now: Timestamp) -> Result<Option<i64>, Error> {
    let until: Option<i64> = store::get(&app(PAUSED)).await?;
    Ok(until.filter(|until| now.as_millisecond() < *until))
}

async fn place_of(chat: &ChatRef) -> Result<Option<Place>, Error> {
    let said: Option<String> = setting("zone", Some(chat)).await?;
    Ok(Place::of(&said.unwrap_or_default(), &chat.chat))
}

/// Whether it is the chat with the user's own number.
async fn is_own(chat: &ChatRef) -> Result<bool, Error> {
    let accounts = chats::accounts().await?;
    let mut ids = accounts.iter().filter_map(|account| account.id.as_ref());
    Ok(ids.any(|id| *id == chat.chat))
}

/// Where the user is, as far as this computer knows. Parlo shows the reason when
/// a message goes without a look at it.
async fn home() -> Result<TimeZone, Error> {
    let name = info().await?.time_zone;
    TimeZone::get(&name).map_err(|_| Error {
        detail: Some(json!({ "reason": "The time zone of this computer is not known." })),
        ..Error::new(code::FAILED, "the computer's zone is not known")
    })
}

async fn setting<T: serde::de::DeserializeOwned>(
    key: &str,
    chat: Option<&ChatRef>,
) -> Result<Option<T>, Error> {
    store::setting(&SettingRef {
        key: key.to_owned(),
        chat: chat.cloned(),
    })
    .await
}

/// Changes a setting of a chat. The one that holds messages takes the click it
/// answers as its `cause`.
async fn set(chat: &ChatRef, key: &str, value: Value, cause: Option<String>) -> Result<(), Error> {
    store::set_setting(&SetSetting {
        key: key.to_owned(),
        chat: Some(chat.clone()),
        value,
        cause,
    })
    .await
}

fn app(key: &str) -> RecordRef {
    RecordRef::new(Owner::default(), key)
}

#[cfg(test)]
mod tests {
    use parlo_plugin::types::{SendKind, Stage};

    use super::*;
    use stand_in::{chat, records_of, run, with};

    const NEW_YORK: &str = "12125550123";
    const RIO: &str = "5521987654321";
    const MOSCOW: &str = "79161234567";

    /// The user is in Sao Paulo, three hours behind UTC all year.
    fn at(moment: &str) {
        with(|parlo| {
            parlo.now = moment.parse().unwrap();
            parlo.home = "America/Sao_Paulo".to_owned();
        });
    }

    fn delivery() -> Delivery {
        Delivery {
            id: "1".to_owned(),
            account: None,
            attempt: 0,
        }
    }

    fn sees(number: &str) {
        let needed = Needed {
            anchor: draft::COMPOSER_BAND.to_owned(),
            key: UiKey::Chat(chat(number)),
        };
        run(TimeZones::ui_needed(delivery(), needed)).unwrap();
    }

    fn band(number: &str) -> Option<String> {
        with(|parlo| {
            parlo
                .bands
                .get(&chat(number).chat)
                .map(|band| json!(band).to_string())
        })
    }

    /// Lets the time pass to a moment, with each schedule on the way.
    fn passes(until: &str) {
        let until: Timestamp = until.parse().unwrap();
        while let Some(at) = with(|parlo| parlo.due.filter(|at| *at <= until.as_millisecond())) {
            with(|parlo| {
                parlo.now = Timestamp::from_millisecond(at).unwrap();
                parlo.due = None;
            });
            let due = ScheduleDue {
                key: LOOK.to_owned(),
                account: None,
                at,
                late_ms: 0,
            };
            run(TimeZones::schedule_due(delivery(), due)).unwrap();
        }
        with(|parlo| parlo.now = until);
    }

    fn asks(number: &str) -> Result<bool, Error> {
        let hook = Hook {
            stage: Stage::Guard,
            ticket: "t".to_owned(),
            chat: chat(number),
            kind: SendKind::Text,
            text: "hi".to_owned(),
            mentions: Vec::new(),
            accepted: Vec::new(),
        };
        run(TimeZones::guard(delivery(), hook)).map(|found| !found.findings.is_empty())
    }

    #[test]
    fn a_band_follows_both_changes_of_the_clocks() {
        at("2026-03-08T04:10:00Z");
        sees(NEW_YORK);
        assert!(band(NEW_YORK).unwrap().contains("\"2 h\""));
        passes("2026-03-08T06:59:59Z");
        assert!(band(NEW_YORK).unwrap().contains("\"2 h\""));
        passes("2026-03-08T07:00:00Z");
        assert!(band(NEW_YORK).unwrap().contains("\"1 h\""));
        at("2026-11-01T05:59:59Z");
        passes("2026-11-01T06:00:00Z");
        assert!(band(NEW_YORK).unwrap().contains("\"2 h\""));
    }

    #[test]
    fn a_band_follows_the_computer_to_another_zone() {
        at("2026-05-11T12:00:00Z");
        sees(NEW_YORK);
        with(|parlo| parlo.home = "Europe/Lisbon".to_owned());
        passes("2026-05-11T12:30:00Z");
        assert!(band(NEW_YORK).unwrap().contains("\"5 h\""));
    }

    #[test]
    fn nothing_is_asked_where_both_clocks_show_the_same_time() {
        // 23:30 in Sao Paulo and Rio, 22:30 in New York.
        at("2026-05-12T02:30:00Z");
        assert_eq!(asks(RIO), Ok(false));
        assert_eq!(asks(NEW_YORK), Ok(true));
        with(|parlo| parlo.home = "America/New_York".to_owned());
        assert_eq!(asks(RIO), Ok(true));
        assert_eq!(asks(NEW_YORK), Ok(false));
    }

    #[test]
    fn a_computer_in_utc_may_be_one_without_a_name_so_it_asks() {
        // 23:30 in Lisbon in winter.
        at("2026-01-15T23:30:00Z");
        with(|parlo| parlo.home = "UTC".to_owned());
        assert_eq!(asks("351912345678"), Ok(true));
        with(|parlo| parlo.home = "Etc/UTC".to_owned());
        assert_eq!(asks("351912345678"), Ok(false));
    }

    #[test]
    fn nothing_is_asked_in_the_users_own_chat() {
        at("2026-05-12T02:30:00Z");
        with(|parlo| parlo.me = Some(chat(NEW_YORK).chat));
        assert_eq!(asks(NEW_YORK), Ok(false));
        with(|parlo| parlo.me = Some(chat(MOSCOW).chat));
        sees(MOSCOW);
        assert!(!band(MOSCOW).unwrap().contains("not known"));
        assert_eq!(asks(NEW_YORK), Ok(true));
    }

    #[test]
    fn a_message_that_cannot_be_asked_about_brings_the_band_that_says_so() {
        at("2026-05-12T02:30:00Z");
        assert_eq!(asks(MOSCOW), Ok(false));
        assert!(band(MOSCOW).unwrap().contains("not known"));
        assert_eq!(records_of(&chat(MOSCOW)), 0);
    }

    #[test]
    fn a_computer_without_a_known_zone_draws_nothing_and_says_why_nothing_was_checked() {
        at("2026-05-12T02:30:00Z");
        with(|parlo| parlo.home = "Nowhere/At_All".to_owned());
        let error = asks(NEW_YORK).unwrap_err();
        assert!(error.detail.unwrap()["reason"].is_string());
        assert_eq!(band(NEW_YORK), None);
    }
}
