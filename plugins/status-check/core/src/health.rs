//! What is known of one service: how it is, since when, and its last day.
//!
//! One check never changes what the user reads. A change needs two in a row
//! that agree, because a request can fail for reasons of its own.

use serde::{Deserialize, Serialize};

use crate::service::{Seen, Service, Why};

pub const MINUTE: i64 = 60_000;
pub const DAY: i64 = 24 * 60 * MINUTE;

/// Changes kept of a service. One that changes more often than this in a day
/// has a shorter history, not a larger one.
pub const MOST_SPANS: usize = 40;

/// How often and for how long a service has to give no answer at all before it
/// is to blame. Parlo takes up to two minutes to notice that its own connection
/// is dead, and until then says that it has one. Another service that answers
/// proves nothing: it may be on this computer, and nobody here can tell.
const SILENT_TIMES: u32 = 3;
const SILENT_MS: i64 = 150_000;
/// Time without checks is no time without an answer: after more than this, the
/// computer may have slept, and may have woken without a network.
const SILENT_GAP: i64 = 2 * MINUTE;

/// A change was seen when the check before it is at most this much older.
const CLOSE: i64 = 8 * MINUTE;

/// A server that answers 429 is left alone this long.
const LEFT_ALONE: i64 = 15 * MINUTE;

/// The order matters: each is worse than the one before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Well,
    Slow,
    Down,
    /// Not comparable with the others: nothing is known.
    NoData,
}

impl State {
    /// Something the chat should know of.
    pub fn is_problem(self) -> bool {
        matches!(self, Self::Slow | Self::Down)
    }
}

/// It was so from this moment until the next span begins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub state: State,
    pub from: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<Why>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Last {
    pub at: i64,
    /// None when no answer came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<Why>,
}

/// What the last check saw, when it is not what is shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Doubt {
    state: State,
    from: i64,
    why: Option<Why>,
}

/// Checks in a row that nobody answered while Parlo had a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Silence {
    from: i64,
    times: u32,
}

/// The record of a service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Health {
    /// The service as it was asked.
    pub of: Service,
    /// The oldest first; the last one is now.
    #[serde(default)]
    spans: Vec<Span>,
    #[serde(default)]
    pub last: Option<Last>,
    #[serde(default)]
    doubt: Option<Doubt>,
    /// When checks began to say nothing, after one of them.
    #[serde(default)]
    lost: Option<i64>,
    #[serde(default)]
    silence: Option<Silence>,
    /// The problem that goes on, or went on when something was last known. It
    /// reaches over time without data, and over the day that is kept.
    #[serde(default)]
    trouble: Option<Moment>,
    /// When it last became well.
    #[serde(default)]
    recovery: Option<Moment>,
    /// The last check that found it well, and the last that did not.
    #[serde(default)]
    well_at: Option<i64>,
    #[serde(default)]
    ill_at: Option<i64>,
    /// It is not asked before this moment.
    #[serde(default)]
    rests_until: i64,
}

/// What the other services of the same round, and Parlo, know of the network.
#[derive(Clone, Copy, Debug)]
pub struct Network {
    /// Parlo has a connection to WhatsApp.
    pub online: bool,
    /// At least one service answered in this round. It only chooses the words.
    pub answers: bool,
}

/// When a problem began or ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moment {
    /// The first check that found it so.
    pub at: i64,
    /// The last one that did not: the change came after it.
    pub after: Option<i64>,
}

impl Moment {
    /// Whether the change came about then, and not at some time before.
    pub fn is_seen(self) -> bool {
        self.after.is_some_and(|after| self.at - after <= CLOSE)
    }
}

/// How long each state lasted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shares {
    pub well: i64,
    pub slow: i64,
    pub down: i64,
    pub no_data: i64,
}

/// A problem that is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Incident {
    pub state: State,
    pub from: i64,
    pub to: i64,
    pub why: Option<Why>,
}

impl Health {
    pub fn new(of: Service) -> Self {
        Self {
            of,
            spans: Vec::new(),
            last: None,
            doubt: None,
            lost: None,
            silence: None,
            trouble: None,
            recovery: None,
            well_at: None,
            ill_at: None,
            rests_until: 0,
        }
    }

    pub fn state(&self) -> State {
        self.spans.last().map_or(State::NoData, |span| span.state)
    }

    /// When the state that is shown began; none before the first answer.
    pub fn since(&self) -> Option<i64> {
        self.spans.last().map(|span| span.from)
    }

    /// When the problem that goes on began: also before a time without data,
    /// when there was one on both sides of it.
    pub fn trouble(&self) -> Option<Moment> {
        self.trouble.filter(|_| self.state().is_problem())
    }

    /// When it became well, while it is.
    pub fn recovery(&self) -> Option<Moment> {
        self.recovery.filter(|_| self.state() == State::Well)
    }

    /// Whether it is left alone now. A clock that was set back does not make
    /// that longer than it was meant.
    pub fn rests(&self, now: i64) -> bool {
        (now + 1..=now + LEFT_ALONE).contains(&self.rests_until)
    }

    /// Why it is not well, or why nothing is known.
    pub fn why(&self) -> Option<Why> {
        let now = self.spans.last().and_then(|span| span.why);
        match self.state() {
            State::NoData => self.last.and_then(|last| last.why).or(now),
            _ => now,
        }
    }

    /// What the last check saw, while it is being asked again.
    pub fn doubt(&self) -> Option<(State, Option<Why>)> {
        self.doubt.as_ref().map(|doubt| (doubt.state, doubt.why))
    }

    /// How soon the next check has to be, when that is sooner than usual.
    pub fn hurry(&self) -> Option<i64> {
        if self.silence.is_some() && self.state() != State::Down {
            return Some(MINUTE);
        }
        self.doubt.is_some().then_some(MINUTE / 2)
    }

    /// Nothing is known of the time without checks: Parlo was closed, or the
    /// computer slept.
    pub fn skip_gap(&mut self, now: i64, longest: i64) {
        let Some(last) = self.last else {
            return;
        };
        // A clock that was set back makes what is ahead of it meaningless.
        if last.at > now {
            *self = Self::new(std::mem::take(&mut self.of));
        } else if now - last.at > longest {
            self.turn(State::NoData, last.at, Some(Why::Old));
            (self.doubt, self.lost, self.silence) = (None, None, None);
        }
    }

    /// Takes in what a check saw.
    pub fn take(&mut self, seen: Seen, took_ms: u64, at: i64, network: Network) {
        if self.last.is_some_and(|last| at - last.at > SILENT_GAP) {
            self.silence = None;
        }
        let (state, why) = self.meaning(seen, at, network);
        let answered = !matches!(seen, Seen::Silent(_) | Seen::Unknown(_));
        self.last = Some(Last {
            at,
            took_ms: answered.then_some(took_ms),
            why,
        });
        if seen == Seen::Unknown(Why::TooOften) {
            self.rests_until = at + LEFT_ALONE;
            // It is not asked again soon, and the others need not be either.
            self.doubt = None;
        }
        match state {
            State::NoData => self.lose(at, why),
            state => self.hear(state, at, why),
        }
        match state {
            State::Well => self.well_at = Some(at),
            State::Slow | State::Down => self.ill_at = Some(at),
            State::NoData => {}
        }
        self.forget_before(at - DAY);
    }

    /// Tells a service that is silent from a computer without a network.
    fn meaning(&mut self, seen: Seen, at: i64, network: Network) -> (State, Option<Why>) {
        let why = match seen {
            Seen::Silent(why) => why,
            other => {
                self.silence = None;
                return match other {
                    Seen::Slow(why) => (State::Slow, Some(why)),
                    Seen::Down(why) => (State::Down, Some(why)),
                    Seen::Unknown(why) => (State::NoData, Some(why)),
                    _ => (State::Well, None),
                };
            }
        };
        if !network.online {
            self.silence = None;
            return (State::NoData, Some(Why::Offline));
        }
        let mut silence = self.silence.unwrap_or(Silence { from: at, times: 0 });
        silence.times += 1;
        self.silence = Some(silence);
        if self.state() == State::Down {
            return (State::Down, Some(why));
        }
        if silence.times >= SILENT_TIMES && at - silence.from >= SILENT_MS {
            // So many checks are their own confirmation.
            self.turn(State::Down, silence.from, Some(why));
            return (State::Down, Some(why));
        }
        let why = match network.answers {
            true => why,
            false => Why::Network,
        };
        (State::NoData, Some(why))
    }

    /// A check that says nothing. What was known stands for one of them.
    fn lose(&mut self, at: i64, why: Option<Why>) {
        match self.lost {
            None => self.lost = Some(at),
            Some(from) => {
                self.turn(State::NoData, from, why);
                self.doubt = None;
            }
        }
    }

    fn hear(&mut self, state: State, at: i64, why: Option<Why>) {
        self.lost = None;
        let now = self.state();
        if state == now {
            self.doubt = None;
            return;
        }
        // What was known before nothing was.
        let known = match now {
            State::NoData => self.known_before().unwrap_or(match self.trouble {
                Some(_) => State::Down,
                None => State::Well,
            }),
            now => now,
        };
        if now == State::NoData && state == State::Well && known == State::Well {
            self.turn(state, at, None);
            self.doubt = None;
            return;
        }
        let next = Doubt {
            state,
            from: at,
            why,
        };
        let Some(first) = self.doubt.replace(next) else {
            return;
        };
        let Some(agreed) = agreed(known, first.state, state) else {
            return;
        };
        let why = if agreed == first.state {
            first.why
        } else {
            why
        };
        self.turn(agreed, first.from, why);
        if agreed == state {
            self.doubt = None;
        }
    }

    fn known_before(&self) -> Option<State> {
        let states = self.spans.iter().rev().map(|span| span.state);
        states.into_iter().find(|state| *state != State::NoData)
    }

    fn turn(&mut self, state: State, from: i64, why: Option<Why>) {
        // What is known now holds from then on, whatever was shown meanwhile.
        while self.spans.last().is_some_and(|span| span.from >= from) {
            self.spans.pop();
        }
        if self.state() == state && !self.spans.is_empty() {
            return;
        }
        self.spans.push(Span { state, from, why });
        let since = |after: Option<i64>| Moment {
            at: from,
            after: after.filter(|after| *after < from),
        };
        if state == State::Well {
            self.recovery = Some(since(self.ill_at));
            self.trouble = None;
        } else if state.is_problem() && self.trouble.is_none() {
            self.trouble = Some(since(self.well_at));
        }
        let over = self.spans.len().saturating_sub(MOST_SPANS);
        self.spans.drain(..over);
    }

    fn forget_before(&mut self, start: i64) {
        // The one that was going on at that moment stays.
        let ended = self
            .spans
            .iter()
            .skip(1)
            .take_while(|next| next.from <= start);
        let ended = ended.count();
        self.spans.drain(..ended);
    }

    /// Each span with its end, clipped to the last 24 hours.
    fn day(&self, now: i64) -> impl DoubleEndedIterator<Item = Incident> + '_ {
        let start = now - DAY;
        self.spans.iter().enumerate().map(move |(at, span)| {
            let to = self.spans.get(at + 1).map_or(now, |next| next.from);
            Incident {
                state: span.state,
                from: span.from.max(start),
                to: to.clamp(start, now.max(start)),
                why: span.why,
            }
        })
    }

    pub fn shares(&self, now: i64) -> Shares {
        let mut shares = Shares::default();
        for span in self.day(now) {
            let share = match span.state {
                State::Well => &mut shares.well,
                State::Slow => &mut shares.slow,
                State::Down => &mut shares.down,
                State::NoData => &mut shares.no_data,
            };
            *share += (span.to - span.from).max(0);
        }
        shares
    }

    /// The problems of the last 24 hours that are over, the newest first.
    pub fn incidents(&self, now: i64) -> Vec<Incident> {
        let over = self.spans.len().saturating_sub(1);
        let spans = self.day(now).take(over);
        let mut problems: Vec<_> = spans
            .filter(|span| span.state.is_problem() && span.to > span.from)
            .collect();
        problems.reverse();
        problems
    }
}

/// What two checks in a row agree on: the same, or, when both are worse than
/// what was known, or both better, the one nearer to it.
fn agreed(known: State, first: State, second: State) -> Option<State> {
    if first == second {
        Some(first)
    } else if first > known && second > known {
        Some(first.min(second))
    } else if first < known && second < known {
        Some(first.max(second))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UP: Network = Network {
        online: true,
        answers: true,
    };
    const ALONE: Network = Network {
        online: true,
        answers: false,
    };
    const OFF: Network = Network {
        online: false,
        answers: false,
    };
    const BAD: Seen = Seen::Down(Why::Status(500));
    const LATE: Seen = Seen::Slow(Why::Slow(4_000));
    const MUTE: Seen = Seen::Silent(Why::Unreachable);

    /// The state after each check, one minute apart from minute 1 on.
    fn story(health: &mut Health, checks: &[(Seen, Network)]) -> Vec<State> {
        let start = health.last.map_or(0, |last| last.at);
        let steps = checks.iter().zip(1..);
        steps
            .map(|((seen, network), minute)| {
                health.take(*seen, 10, start + minute * MINUTE, *network);
                health.state()
            })
            .collect()
    }

    fn well() -> Health {
        let mut health = Health::new(Service::default());
        story(&mut health, &[(Seen::Well, UP)]);
        health
    }

    #[test]
    fn one_failure_changes_nothing_and_two_in_a_row_are_down_since_the_first() {
        let mut health = well();
        let states = story(&mut health, &[(BAD, UP), (Seen::Well, UP), (BAD, UP)]);
        assert_eq!(states, [State::Well; 3]);
        assert_eq!(health.since(), Some(MINUTE));
        assert_eq!(health.hurry(), Some(MINUTE / 2));
        assert_eq!(story(&mut health, &[(BAD, UP)]), [State::Down]);
        assert_eq!(health.since(), Some(4 * MINUTE));
        assert_eq!(health.why(), Some(Why::Status(500)));
        assert_eq!(health.hurry(), None);
    }

    #[test]
    fn it_is_not_back_after_one_good_answer() {
        let mut health = well();
        let states = story(
            &mut health,
            &[
                (BAD, UP),
                (BAD, UP),
                (Seen::Well, UP),
                (BAD, UP),
                (Seen::Well, UP),
                (Seen::Well, UP),
            ],
        );
        use State::{Down, Well};
        assert_eq!(states, [Well, Down, Down, Down, Down, Well]);
        assert_eq!(health.since(), Some(6 * MINUTE));
    }

    /// A service that is down and slow in turns is not well, though no two
    /// checks say the same.
    #[test]
    fn two_bad_answers_that_differ_agree_on_the_milder() {
        let mut health = well();
        assert_eq!(
            story(&mut health, &[(BAD, UP), (LATE, UP)]),
            [State::Well, State::Slow]
        );
        assert_eq!(health.since(), Some(2 * MINUTE));
        // On the way up, the worse of the two.
        let states = story(&mut health, &[(BAD, UP), (BAD, UP), (LATE, UP)]);
        assert_eq!(states, [State::Slow, State::Down, State::Down]);
        let began = Moment {
            at: 2 * MINUTE,
            after: Some(MINUTE),
        };
        assert_eq!(health.trouble(), Some(began));
        assert_eq!(story(&mut health, &[(Seen::Well, UP)]), [State::Slow]);
        assert_eq!(story(&mut health, &[(Seen::Well, UP)]), [State::Well]);
    }

    #[test]
    fn without_a_connection_nothing_is_known_and_nothing_is_down() {
        let mut health = well();
        let states = story(&mut health, &[(MUTE, OFF); 10]);
        assert_eq!(states[0], State::Well);
        assert!(states[1..].iter().all(|state| *state == State::NoData));
        assert_eq!(health.why(), Some(Why::Offline));
        assert_eq!(health.hurry(), None, "asking more often helps nobody");
        // It was well before, so one good answer is enough.
        assert_eq!(story(&mut health, &[(Seen::Well, UP)]), [State::Well]);
    }

    #[test]
    fn another_answer_changes_only_the_words() {
        let mut health = well();
        let states = story(&mut health, &[(MUTE, UP); 3]);
        assert_eq!(states, [State::Well, State::NoData, State::NoData]);
        assert_eq!(health.why(), Some(Why::Unreachable));
        assert_eq!(story(&mut health, &[(MUTE, UP)]), [State::Down]);
        assert_eq!(health.since(), Some(2 * MINUTE));
    }

    /// Parlo may not know yet that the network is gone.
    #[test]
    fn it_takes_longer_to_blame_a_silent_service() {
        let mut health = well();
        let states = story(&mut health, &[(MUTE, ALONE); 3]);
        assert_eq!(states, [State::Well, State::NoData, State::NoData]);
        assert_eq!(health.why(), Some(Why::Network));
        assert_eq!(health.hurry(), Some(MINUTE));
        assert_eq!(story(&mut health, &[(MUTE, ALONE)]), [State::Down]);
        // And it began with the first of them.
        assert_eq!(health.since(), Some(2 * MINUTE));
        assert_eq!(health.why(), Some(Why::Unreachable));
        // A connection that was lost in between proves nothing.
        let mut health = well();
        let checks = [(MUTE, ALONE), (MUTE, OFF), (MUTE, ALONE), (MUTE, ALONE)];
        let states = story(&mut health, &checks);
        assert_eq!(states[1..], [State::NoData; 3]);
    }

    #[test]
    fn it_has_to_be_down_twice_also_after_nothing_was_known() {
        let mut health = Health::new(Service::default());
        assert_eq!(
            story(&mut health, &[(BAD, UP), (BAD, UP)]),
            [State::NoData, State::Down]
        );
        // It was down before the gap: one good answer does not end that.
        let states = story(&mut health, &[(MUTE, OFF), (MUTE, OFF), (Seen::Well, UP)]);
        assert_eq!(states, [State::Down, State::NoData, State::NoData]);
        assert_eq!(story(&mut health, &[(Seen::Well, UP)]), [State::Well]);
    }

    #[test]
    fn time_without_checks_is_time_without_data() {
        let mut health = well();
        health.skip_gap(8 * 60 * MINUTE, 10 * MINUTE);
        assert_eq!(
            (health.state(), health.since()),
            (State::NoData, Some(MINUTE))
        );
        assert_eq!(health.why(), Some(Why::Old));
        health.take(Seen::Well, 10, 8 * 60 * MINUTE, UP);
        let shares = health.shares(9 * 60 * MINUTE);
        assert_eq!(shares.well, 60 * MINUTE);
        assert_eq!(shares.no_data, (8 * 60 - 1) * MINUTE);

        let mut health = well();
        health.skip_gap(5 * MINUTE, 10 * MINUTE);
        assert_eq!(health.state(), State::Well);
        // The clock was set back.
        health.skip_gap(0, 10 * MINUTE);
        assert_eq!((health.state(), health.last), (State::NoData, None));
    }

    #[test]
    fn a_problem_reaches_over_a_gap_and_not_over_a_recovery() {
        let mut health = Health::new(Service::default());
        story(&mut health, &[(BAD, UP), (BAD, UP)]);
        let moment = |minute, after: Option<i64>| {
            let at = minute * MINUTE;
            let after = after.map(|after| after * MINUTE);
            Some(Moment { at, after })
        };
        assert_eq!(health.trouble(), moment(1, None), "it was so at once");
        health.skip_gap(60 * MINUTE, 10 * MINUTE);
        assert_eq!(health.trouble(), None);
        for minute in [60, 61] {
            health.take(BAD, 1, minute * MINUTE, UP);
        }
        assert_eq!(health.trouble(), moment(1, None));
        story(&mut health, &[(Seen::Well, UP), (Seen::Well, UP)]);
        assert_eq!(health.recovery(), moment(62, Some(61)));
        story(&mut health, &[(LATE, UP), (LATE, UP)]);
        assert_eq!(health.trouble(), moment(64, Some(63)));
        assert_eq!(health.recovery(), None);
        health.skip_gap(90 * MINUTE, 10 * MINUTE);
        for minute in [90, 91] {
            health.take(Seen::Well, 1, minute * MINUTE, UP);
        }
        let back = health.recovery();
        assert_eq!(back, moment(90, Some(65)));
        assert!(!back.unwrap().is_seen());
    }

    #[test]
    fn a_service_that_is_asked_too_often_is_left_alone() {
        let mut health = well();
        health.take(Seen::Unknown(Why::TooOften), 1, 2 * MINUTE, UP);
        assert_eq!(health.state(), State::Well);
        assert!(health.rests(2 * MINUTE) && health.rests(16 * MINUTE));
        assert!(!health.rests(17 * MINUTE) && !health.rests(0));
    }

    #[test]
    fn the_last_day_says_how_long_and_what_is_over() {
        let mut health = well();
        story(&mut health, &[(BAD, UP), (BAD, UP), (Seen::Well, UP)]);
        story(&mut health, &[(Seen::Well, UP), (LATE, UP), (LATE, UP)]);
        let now = 10 * MINUTE;
        let shares = health.shares(now);
        assert_eq!(shares.down, 2 * MINUTE);
        assert_eq!(shares.well, 3 * MINUTE);
        assert_eq!(shares.slow, 4 * MINUTE);
        let over = [Incident {
            state: State::Down,
            from: 2 * MINUTE,
            to: 4 * MINUTE,
            why: Some(Why::Status(500)),
        }];
        assert_eq!(health.incidents(now), over, "what goes on is not over");
        // A day later only what reaches into it counts.
        let later = now + DAY;
        assert_eq!(health.incidents(later), []);
        assert_eq!(health.shares(later).slow, DAY);
    }

    #[test]
    fn the_history_has_a_limit() {
        let mut health = well();
        for _ in 0..MOST_SPANS {
            story(&mut health, &[(BAD, UP), (BAD, UP)]);
            story(&mut health, &[(Seen::Well, UP), (Seen::Well, UP)]);
        }
        assert_eq!(health.spans.len(), MOST_SPANS);
        assert!(serde_json::to_string(&health).unwrap().len() < 4_096);
        // And what is older than a day goes by itself.
        let now = health.last.unwrap().at + 2 * DAY;
        health.take(Seen::Well, 1, now, UP);
        assert_eq!(health.spans.len(), 1);
    }
}
