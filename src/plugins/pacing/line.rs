//! Who goes next, and when.
//!
//! One line per account. A person who waits, or whoever just got a question,
//! comes first; then everything else a plugin sends, in order of arrival; a
//! batch comes last, and gives way to all of them.

use std::collections::VecDeque;

use rusqlite::{Connection, Result};
use send_pacing::{
    Blocker, Components, Context, Draft, Outgoing, Pacer, Plan, Profile, Random, RestSeed,
    Schedule, Sends, TimeZone,
};

use super::ledger::{self, Book, Reservation, State};
use super::settings::{Limit, Rules, Settings};
use super::{DAY, LONGEST_WAIT_MS};
use crate::plugins::types::{BlockedBy, Pace, PacePhase, PartContent, Preparation, Rest};

/// The moment of a call.
#[derive(Clone, Debug)]
pub struct Moment {
    /// The computer's clock, in Unix milliseconds.
    pub wall: i64,
    pub zone: TimeZone,
    /// Whether the account can send now.
    pub online: bool,
    /// Whether a send of [`By::Api`], [`By::Prepared`] or [`By::Batch`] was
    /// reserved and has not ended: the next one starts after it, with the pace
    /// or without, and hears if it was refused.
    pub busy: bool,
}

/// One message that waits to go: a part of a ticket.
#[derive(Clone, Copy, Debug)]
pub struct Waiting<'a> {
    pub ticket: &'a str,
    pub part: u32,
    /// The canonical id.
    pub chat: &'a str,
    pub what: Outgoing<'a>,
    pub by: By<'a>,
    /// When its ticket was made.
    pub since: i64,
    /// [`super::retry_at`]'s answer after its last try.
    pub retry_at: Option<i64>,
    /// It waits for something that is no limit of the pace. The others pass it.
    pub held: Option<Hold>,
}

/// Which pace a send gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By<'a> {
    /// A program or a page holds a call open for it.
    Awaited,
    /// It answers somebody who just wrote.
    Answer,
    /// The user picked the hour it goes at.
    Hour(i64),
    /// The HTTP API's. It goes like [`By::Prepared`], unless the user switched
    /// the pace off for these ([`super::set_api_paced`]).
    Api,
    /// Any other send of a plugin: it is prepared, and keeps the account's
    /// hours and breaks.
    Prepared,
    /// A line of a batch the user released.
    Batch(Batch<'a>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Batch<'a> {
    pub id: &'a str,
    /// What has not left by then is parked.
    pub until: Option<i64>,
    /// False when the user unticked "Control the pace" for this one.
    pub paced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    /// The user stopped the plugins' sends.
    Paused,
    /// The plugin's own limit.
    PluginCap,
    /// The day's limit of cold chats.
    ColdChats,
}

/// What the host can check of why a plugin sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The user confirmed exactly this.
    Confirmation,
    /// A delivery of `http` or `cli` that is still open.
    OpenDelivery,
}

/// Which pace a plugin's send gets, by its cause, by when the message of
/// somebody else that it replies to came, and by whether the plugin is the HTTP
/// API's. None for the user's own, which never waits: [`super::own`] counts it.
pub fn by(cause: Option<Cause>, answers: Option<i64>, api: bool, now: i64) -> Option<By<'static>> {
    match cause {
        Some(Cause::Confirmation) => None,
        _ if api => Some(By::Api),
        Some(Cause::OpenDelivery) => Some(By::Awaited),
        None if answers.is_some_and(|at| at > now - DAY) => Some(By::Answer),
        None => Some(By::Prepared),
    }
}

/// What preparing a part costs. The library knows no document and no place: they
/// are picked and checked like a photo.
pub fn outgoing(part: &PartContent) -> Outgoing<'_> {
    match part {
        PartContent::Text { text } => Outgoing::Text(text),
        PartContent::Image { caption, .. } | PartContent::Document { caption, .. } => {
            Outgoing::Photo {
                caption: caption.as_deref(),
            }
        }
        PartContent::Video { caption, .. } => Outgoing::Video {
            caption: caption.as_deref(),
        },
        PartContent::Audio { voice: true, .. } => Outgoing::Voice,
        PartContent::Audio { .. } => Outgoing::Audio,
        PartContent::Location { .. } => Outgoing::Photo { caption: None },
    }
}

/// What to do now.
#[derive(Clone, Debug, PartialEq)]
pub enum Turn {
    /// Nothing until something changes: a new send, the connection, an answer
    /// of WhatsApp, a setting.
    Idle,
    /// Ask again at this moment.
    Wait(i64),
    /// These are too late: park what is left of their tickets, and ask again.
    Park(Vec<Late>),
    /// Reserve it, hand it to WhatsApp, and ask again.
    Send(Reservation),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Late {
    pub ticket: String,
    pub why: TooLate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TooLate {
    /// An answer waited, or would wait, longer than [`LONGEST_WAIT_MS`].
    Answer,
    /// It cannot leave near the hour the user picked.
    Hour,
    /// The batch's deadline.
    Deadline,
}

impl<'a> Waiting<'a> {
    /// The batch it may go with now.
    fn batch(&self) -> Option<Batch<'a>> {
        match self.by {
            By::Batch(batch) if self.held.is_none() => Some(batch),
            _ => None,
        }
    }

    /// Neither prepared nor held by the hours and breaks.
    fn quick(&self) -> bool {
        matches!(self.by, By::Awaited | By::Answer | By::Hour(_))
    }

    /// The first moment at which it is too late, and why.
    fn limit(&self) -> Option<(i64, TooLate)> {
        match self.by {
            By::Answer => Some((self.since + LONGEST_WAIT_MS + 1, TooLate::Answer)),
            By::Hour(at) => Some((at + LONGEST_WAIT_MS + 1, TooLate::Hour)),
            By::Batch(batch) => batch.until.map(|until| (until, TooLate::Deadline)),
            By::Awaited | By::Api | By::Prepared => None,
        }
    }

    fn too_late(&self, at: i64) -> Option<TooLate> {
        self.limit()
            .and_then(|(limit, why)| (at >= limit).then_some(why))
    }

    fn rules(&self) -> Rules {
        match self.by {
            By::Api | By::Prepared => Rules::Whole,
            By::Batch(_) => Rules::Batch,
            _ => Rules::Quick,
        }
    }
}

/// Which message of a batch goes next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    None,
    This(usize),
    /// All that is left are people who never had a message, and the day's
    /// limit of those is reached until then.
    NewPeople(i64),
}

/// The line at one moment.
struct Board<'a> {
    now: i64,
    line: &'a [Waiting<'a>],
    settings: Settings,
    seed: RestSeed,
    profile: Profile,
    own_at: Option<i64>,
    book: Book,
    whole: Pacer,
    quick: Pacer,
    batch: Pacer,
}

impl<'a> Board<'a> {
    fn new(state: &State, book: Book, zone: &TimeZone, now: i64, line: &'a [Waiting<'a>]) -> Self {
        let settings = state.settings.clone();
        Self {
            now,
            line,
            seed: state.seed.unwrap_or(RestSeed::from_bits(0)),
            profile: Profile::from_permille(state.profile.unwrap_or(1_000)),
            own_at: state.own_at,
            book,
            whole: settings.pacer(Rules::Whole, zone),
            quick: settings.pacer(Rules::Quick, zone),
            batch: settings.pacer(Rules::Batch, zone),
            settings,
        }
    }

    fn pacer(&self, rules: Rules) -> &Pacer {
        match rules {
            Rules::Whole => &self.whole,
            Rules::Quick => &self.quick,
            Rules::Batch => &self.batch,
        }
    }

    /// The first of each chat of those that are not prepared, so a chat gets
    /// them in order.
    fn quick(&self) -> impl Iterator<Item = usize> + '_ {
        let ready = |waiting: &Waiting| {
            waiting.quick()
                && waiting.held.is_none()
                && !matches!(waiting.by, By::Hour(at) if at > self.now)
        };
        let line = self.line.iter().enumerate();
        line.filter(move |(index, waiting)| {
            ready(waiting)
                && !self.line[..*index]
                    .iter()
                    .any(|before| ready(before) && before.chat == waiting.chat)
        })
        .map(|(index, _)| index)
    }

    /// Whether the user took the pace off where this comes from: this batch, or
    /// the HTTP API.
    fn unpaced(&self, waiting: &Waiting) -> bool {
        match waiting.by {
            By::Api => self.settings.api_unpaced(),
            By::Batch(batch) => !batch.paced,
            _ => false,
        }
    }

    /// The one that prepares, or waits to be tried again.
    fn head(&self) -> Option<usize> {
        self.line.iter().position(|waiting| {
            matches!(waiting.by, By::Api | By::Prepared)
                && waiting.held.is_none()
                && !self.unpaced(waiting)
        })
    }

    /// The first of the batch whose turn it is.
    fn batch(&self) -> Option<(usize, Batch<'a>)> {
        let mut line = self.line.iter().enumerate();
        line.find_map(|(index, waiting)| Some((index, waiting.batch()?)))
    }

    /// The first of each origin that goes without the pace.
    fn unpaced_heads(&self) -> impl Iterator<Item = usize> + '_ {
        let api = self.line.iter().position(|waiting| {
            waiting.by == By::Api && waiting.held.is_none() && self.unpaced(waiting)
        });
        let batch = self.batch().filter(|(_, batch)| !batch.paced);
        api.into_iter().chain(batch.map(|(index, _)| index))
    }

    /// The next of a batch that keeps the pace, if one may go at all.
    fn part(&self, connection: &Connection) -> Result<Next> {
        let Some((first, batch)) = self.batch().filter(|(_, batch)| batch.paced) else {
            return Ok(Next::None);
        };
        // It gives way to whatever else waits.
        if self.head().is_some()
            || self.quick().next().is_some()
            || self.unpaced_heads().next().is_some()
        {
            return Ok(Next::None);
        }
        let Some(frees) = self.new_people_from(self.now) else {
            return Ok(Next::This(first));
        };
        for (index, waiting) in self.line.iter().enumerate().skip(first) {
            if waiting.batch().is_some_and(|of| of.id == batch.id)
                && !ledger::is_new(connection, waiting.chat)?
            {
                return Ok(Next::This(index));
            }
        }
        Ok(Next::NewPeople(frees))
    }

    /// When one more person who never had a message may get one, if not at `at`.
    fn new_people_from(&self, at: i64) -> Option<i64> {
        let first = &self.book.first;
        let limit = usize::try_from(self.settings.new_people).unwrap_or(usize::MAX);
        if limit == 0 {
            return Some(i64::MAX);
        }
        let frees = first.get(first.len().checked_sub(limit)?)? + DAY;
        (frees > at).then_some(frees)
    }

    /// The end of the interval the user's own last send started.
    fn pushed_to(&self) -> i64 {
        let interval = Limit::Interval.of(&self.settings);
        self.own_at.map_or(i64::MIN, |at| {
            at.saturating_add(i64::try_from(interval).unwrap_or(i64::MAX))
        })
    }

    fn schedule(&self, waiting: &Waiting, plan: &Plan) -> Schedule {
        let floor = self.now.max(self.pushed_to());
        let mut schedule = self.pacer(waiting.rules()).schedule(
            plan,
            &Sends {
                account: &self.book.at,
                last_in_chat: self.book.last_in.get(waiting.chat).copied(),
            },
            waiting.retry_at,
            floor,
            self.seed,
        );
        if floor > self.now && schedule.at == floor {
            schedule.blocked_by = Blocker::AccountInterval;
        }
        schedule
    }

    /// The preparation of a message that starts now, or none to speak of.
    fn prepare(
        &self,
        waiting: &Waiting,
        context: &Context,
        new_chat: bool,
        rng: &mut dyn Random,
    ) -> Plan {
        if waiting.quick() {
            let jitter = u32::try_from(self.settings.pace.account_jitter_ms).unwrap_or(u32::MAX);
            return Plan {
                started_at: self.now,
                ready_at: self.now,
                components: Components::default(),
                profile: self.profile.permille(),
                variation: 1_000,
                jitter_ms: rng.between(0, jitter).into(),
                capped: false,
                new_chat: false,
                read_words: 0,
                read_messages: 0,
                resumed_at: self.now,
                done_ms: 0,
            };
        }
        let draft = Draft {
            message: waiting.what,
            context,
            new_chat,
        };
        let start = self.whole.start_at(self.now, self.seed);
        self.whole.plan(start, &draft, self.profile, rng)
    }

    /// The stored preparation, or one that starts now and is stored.
    fn plan(&self, connection: &Connection, index: usize, rng: &mut dyn Random) -> Result<Plan> {
        let waiting = &self.line[index];
        if let Some(plan) = ledger::plan(connection, waiting.ticket, waiting.part)? {
            return Ok(plan);
        }
        let mut context = Context::new();
        let mut read = Vec::new();
        let mut new_chat = false;
        if !waiting.quick() {
            let start = self.whole.start_at(self.now, self.seed);
            read = ledger::unread(connection, waiting.chat, self.whole.context_window(start))?;
            for message in &read {
                context.add(&message.text);
            }
            new_chat = ledger::is_new(connection, waiting.chat)?;
        }
        let plan = self.prepare(waiting, &context, new_chat, rng);
        let whose = (waiting.ticket, waiting.part, waiting.chat);
        ledger::start_plan(connection, whose, &plan, &read, self.now)?;
        Ok(plan)
    }

    /// Leave for this one to go now: with its preparation and when that ended,
    /// or without the pace.
    fn reserve(
        &self,
        connection: &Connection,
        index: usize,
        plan: Option<(Plan, i64)>,
        version: i64,
    ) -> Result<Turn> {
        let waiting = &self.line[index];
        Ok(Turn::Send(Reservation {
            ticket: waiting.ticket.to_owned(),
            part: waiting.part,
            chat: waiting.chat.to_owned(),
            at: self.now,
            first: ledger::is_new(connection, waiting.chat)?,
            version,
            // It ended when it did, whatever hours are set later.
            plan: plan.map(|(plan, prepared_at)| Plan {
                resumed_at: prepared_at,
                done_ms: plan.work_ms(),
                ..plan
            }),
        }))
    }
}

/// Says what to do with the account's line now: `line` holds every message that
/// waits and is not being checked, parked or sent, in order of arrival and with
/// the parts of a ticket in theirs. Called with no transaction open, since a
/// preparation that starts is stored.
pub fn turn<'a>(
    connection: &Connection,
    moment: &Moment,
    rng: &mut dyn Random,
    line: &'a [Waiting<'a>],
) -> Result<Turn> {
    if line.is_empty() {
        return Ok(Turn::Idle);
    }
    let state = ledger::ready(connection, rng)?;
    let now = moment.wall;
    if now < state.high_water {
        // The clock was set back: nothing paced goes until it catches up. What
        // goes without the pace is counted at the latest time seen.
        let now = state.high_water;
        let board = Board::new(
            &state,
            ledger::book(connection, now)?,
            &moment.zone,
            now,
            line,
        );
        let next = board.unpaced_heads().find(|index| {
            let waiting = &line[*index];
            waiting.retry_at.is_none_or(|at| at <= now) && waiting.too_late(moment.wall).is_none()
        });
        let free = state.stopped.is_none() && moment.online && !moment.busy;
        return match next.filter(|_| free) {
            Some(index) => board.reserve(connection, index, None, state.version),
            None => Ok(Turn::Wait(now)),
        };
    }
    let mut late = Vec::new();
    let mut wake = Wake(None);
    for waiting in line {
        match waiting.too_late(now) {
            Some(why) => park(&mut late, waiting, why),
            None => wake.at(waiting.limit().map(|(limit, _)| limit)),
        }
    }
    if !late.is_empty() {
        return Ok(Turn::Park(late));
    }
    if state.stopped.is_some() {
        return Ok(wake.turn());
    }
    for waiting in line {
        if let By::Hour(at) = waiting.by
            && at > now
        {
            wake.at(Some(at));
        }
    }

    let board = Board::new(
        &state,
        ledger::book(connection, now)?,
        &moment.zone,
        now,
        line,
    );
    let mut due = None;
    // None for the preparation of one that goes without the pace.
    let mut consider = |index: usize, at: i64, plan: Option<(Plan, i64)>| {
        if at > now {
            wake.at(Some(at));
        } else if due.is_none() {
            due = Some((index, plan));
        }
    };
    for index in board.quick() {
        let plan = board.plan(connection, index, rng)?;
        let schedule = board.schedule(&line[index], &plan);
        // It would still wait too long, so it is not kept waiting.
        match line[index].too_late(schedule.at) {
            Some(why) => park(&mut late, &line[index], why),
            None => consider(index, schedule.at, Some((plan, schedule.prepared_at))),
        }
    }
    if !late.is_empty() {
        return Ok(Turn::Park(late));
    }
    let mut people = None;
    if !moment.busy {
        if let Some(index) = board.head() {
            let plan = board.plan(connection, index, rng)?;
            let schedule = board.schedule(&line[index], &plan);
            consider(index, schedule.at, Some((plan, schedule.prepared_at)));
        }
        for index in board.unpaced_heads() {
            consider(index, line[index].retry_at.unwrap_or(now), None);
        }
        match board.part(connection)? {
            Next::None => {}
            Next::NewPeople(frees) => people = Some(frees),
            Next::This(index) => {
                let plan = board.plan(connection, index, rng)?;
                let schedule = board.schedule(&line[index], &plan);
                consider(index, schedule.at, Some((plan, schedule.prepared_at)));
            }
        }
    }
    wake.at(people);
    let Some((index, plan)) = due.filter(|_| moment.online) else {
        return Ok(wake.turn());
    };
    board.reserve(connection, index, plan, state.version)
}

fn park<'a>(late: &mut Vec<Late>, waiting: &Waiting<'a>, why: TooLate) {
    if !late.iter().any(|late| late.ticket == waiting.ticket) {
        late.push(Late {
            ticket: waiting.ticket.to_owned(),
            why,
        });
    }
}

/// The earliest moment to look again.
struct Wake(Option<i64>);

impl Wake {
    fn at(&mut self, at: Option<i64>) {
        // One that never comes wakes nobody.
        if let Some(at) = at.filter(|at| *at < i64::MAX) {
            self.0 = Some(self.0.map_or(at, |earlier| earlier.min(at)));
        }
    }

    fn turn(self) -> Turn {
        self.0.map_or(Turn::Idle, Turn::Wait)
    }
}

/// Where a ticket stands, for `outbox.status`: what it waits for, and when it
/// should go. None for one that is not in `line` and was never prepared.
pub fn status(
    connection: &Connection,
    moment: &Moment,
    line: &[Waiting],
    ticket: &str,
) -> Result<Option<Pace>> {
    let state = ledger::state(connection)?;
    let now = moment.wall.max(state.high_water);
    let board = Board::new(
        &state,
        ledger::book(connection, now)?,
        &moment.zone,
        now,
        line,
    );
    let Some(index) = line.iter().position(|waiting| waiting.ticket == ticket) else {
        let ended = |preparation: Option<Preparation>| Pace {
            phase: None,
            blocked_by: None,
            send_at: None,
            rest: None,
            unpaced: preparation.is_none(),
            preparation,
        };
        return Ok(match ledger::last_plan(connection, ticket)? {
            None => None,
            Some(None) => Some(ended(None)),
            Some(Some(plan)) if plan.work_ms() > 0 => Some(ended(Some(board.preparation(&plan)))),
            Some(Some(_)) => None,
        });
    };
    let waiting = &line[index];
    let unpaced = board.unpaced(waiting);
    // One that began before the pace was switched off counts no more.
    let plan = if unpaced {
        None
    } else {
        ledger::plan(connection, ticket, waiting.part)?
    };
    let mut pace = Pace {
        phase: Some(PacePhase::WaitingLimits),
        blocked_by: None,
        send_at: None,
        rest: None,
        unpaced,
        preparation: plan
            .filter(|_| !waiting.quick())
            .map(|plan| board.preparation(&plan)),
    };
    if let Some(hold) = waiting.held {
        pace.blocked_by = Some(match hold {
            Hold::Paused => BlockedBy::Paused,
            Hold::PluginCap => BlockedBy::PluginCap,
            Hold::ColdChats => BlockedBy::ColdChats,
        });
        return Ok(Some(pace));
    }
    if state.stopped.is_some() {
        pace.blocked_by = Some(BlockedBy::RateRefused);
        return Ok(Some(pace));
    }
    let next = if waiting.quick() {
        if board.quick().any(|quick| quick == index) {
            Next::This(index)
        } else {
            Next::None
        }
    } else if unpaced {
        let mut heads = board.unpaced_heads();
        heads
            .find(|head| *head == index)
            .map_or(Next::None, Next::This)
    } else if matches!(waiting.by, By::Api | By::Prepared) {
        board.head().map_or(Next::None, Next::This)
    } else {
        board.part(connection)?
    };
    let clock = (moment.wall < now && !unpaced).then_some(BlockedBy::Clock);
    match next {
        Next::NewPeople(frees) => {
            pace.blocked_by = Some(BlockedBy::NoHistory);
            pace.send_at = Some(frees).filter(|at| *at < i64::MAX);
        }
        Next::This(next) if next == index => {
            if !waiting.quick() && !unpaced {
                pace.rest = board.whole.rest_at(now, board.seed).map(|rest| Rest {
                    kind: rest.kind.as_str().replace('_', "-"),
                    until: rest.until,
                });
            }
            if let Some(plan) = plan {
                let schedule = board.schedule(waiting, &plan);
                pace.phase = Some(if waiting.retry_at.is_some_and(|at| at > now) {
                    PacePhase::Backoff
                } else if now < schedule.prepared_at {
                    PacePhase::Preparing
                } else {
                    PacePhase::WaitingLimits
                });
                pace.blocked_by = Some(blocked_by(schedule.blocked_by));
                pace.send_at = Some(schedule.at).filter(|at| *at < i64::MAX);
            } else if let Some(at) = waiting.retry_at.filter(|at| unpaced && *at > now) {
                pace.phase = Some(PacePhase::Backoff);
                pace.blocked_by = Some(BlockedBy::RetryBackoff);
                pace.send_at = Some(at);
            } else if !unpaced && !waiting.quick() {
                pace.phase = Some(PacePhase::Preparing);
            }
            let offline = (!moment.online).then_some(BlockedBy::Offline);
            pace.blocked_by = offline.or(clock).or(pace.blocked_by);
        }
        _ => {
            pace.phase = Some(PacePhase::WaitingTurn);
            if let By::Hour(at) = waiting.by {
                pace.send_at = Some(at).filter(|at| *at > now);
            }
        }
    }
    Ok(Some(pace))
}

fn blocked_by(blocker: Blocker) -> BlockedBy {
    match blocker {
        Blocker::Prepare => BlockedBy::Prepare,
        Blocker::AccountInterval => BlockedBy::AccountInterval,
        Blocker::ChatInterval => BlockedBy::ChatInterval,
        Blocker::NoHistory => BlockedBy::NoHistory,
        Blocker::QuotaMinute => BlockedBy::QuotaMinute,
        Blocker::QuotaHour => BlockedBy::QuotaHour,
        Blocker::QuotaDay => BlockedBy::QuotaDay,
        Blocker::RetryBackoff => BlockedBy::RetryBackoff,
        Blocker::QuietWindow => BlockedBy::QuietWindow,
        Blocker::Sleep => BlockedBy::Sleep,
        Blocker::LongBreak => BlockedBy::LongBreak,
        Blocker::ShortBreak => BlockedBy::ShortBreak,
    }
}

impl Board<'_> {
    fn preparation(&self, plan: &Plan) -> Preparation {
        let count = |value: u64| u32::try_from(value).unwrap_or(u32::MAX);
        let parts = plan.components;
        Preparation {
            prep_started_at: plan.started_at,
            prepared_at: self.whole.prepared_at(plan, self.seed),
            read_words: count(plan.read_words),
            read_messages: plan.read_messages,
            capped: plan.capped,
            no_history: plan.new_chat,
            components_ms: [
                ("read", parts.read),
                ("think", parts.think),
                ("reflect", parts.reflect),
                ("typing", parts.typing),
                ("correct", parts.correct),
                ("media", parts.media),
            ]
            .map(|(name, ms)| (name.to_owned(), ms))
            .into(),
        }
    }

    /// Plays the line out from now, with middle draws and nothing new to read,
    /// and says when each message should leave: none when that is after its
    /// deadline, or never. `known` holds what is already prepared, and whether
    /// nobody ever wrote in the chat.
    fn play(mut self, known: Vec<(Option<Plan>, bool)>) -> Vec<Option<i64>> {
        let line = self.line;
        let mut leaves = vec![None; line.len()];
        let mut order: Vec<usize> = (0..line.len())
            .filter(|index| !matches!(line[*index].by, By::Batch(_)))
            .collect();
        // Those of one kind stay in order of arrival.
        order.sort_by_key(|index| {
            let waiting = &line[*index];
            if waiting.quick() {
                0
            } else if self.unpaced(waiting) {
                1
            } else {
                2
            }
        });
        for index in order {
            self.leave(index, &known, &mut leaves);
        }
        let mut batches: Vec<&str> = Vec::new();
        for waiting in line {
            if let By::Batch(batch) = waiting.by
                && !batches.contains(&batch.id)
            {
                batches.push(batch.id);
            }
        }
        for id in batches {
            let parts = (0..line.len())
                .filter(|index| matches!(line[*index].by, By::Batch(batch) if batch.id == id));
            let (mut new, mut old): (VecDeque<usize>, VecDeque<usize>) =
                parts.partition(|index| known[*index].1 && !self.unpaced(&line[*index]));
            loop {
                let frees = new.front().and_then(|_| self.new_people_from(self.now));
                let index = match (new.front(), old.front(), frees) {
                    (Some(a), Some(b), None) if a < b => new.pop_front(),
                    (_, Some(_), _) => old.pop_front(),
                    (Some(_), None, None) => new.pop_front(),
                    (Some(_), None, Some(i64::MAX)) | (None, None, _) => None,
                    (Some(_), None, Some(frees)) => {
                        self.now = frees;
                        continue;
                    }
                };
                let Some(index) = index else { break };
                self.leave(index, &known, &mut leaves);
            }
        }
        leaves
    }

    fn leave(&mut self, index: usize, known: &[(Option<Plan>, bool)], leaves: &mut [Option<i64>]) {
        let waiting = &self.line[index];
        let (plan, new_chat) = known[index];
        let at = if self.unpaced(waiting) {
            waiting.retry_at.map_or(self.now, |at| at.max(self.now))
        } else {
            let was = self.now;
            if let By::Hour(at) = waiting.by {
                self.now = self.now.max(at);
            }
            let plan = plan
                .unwrap_or_else(|| self.prepare(waiting, &Context::new(), new_chat, &mut Middle));
            let at = self.schedule(waiting, &plan).at;
            self.now = was;
            at
        };
        if at == i64::MAX || waiting.too_late(at).is_some() {
            return;
        }
        // One at an hour the user picked holds nobody until then.
        if !matches!(waiting.by, By::Hour(_)) {
            self.now = at;
            self.book.add(at, waiting.chat, new_chat);
        }
        leaves[index] = Some(at);
    }
}

/// The middle of every draw.
struct Middle;

impl Random for Middle {
    fn between(&mut self, min: u32, max: u32) -> u32 {
        min + (max - min) / 2
    }
}

/// When each message of `line` should leave, by what is known now: none for one
/// that will not, because its deadline comes first or nothing goes until the
/// user says so. A batch not released yet is reviewed by adding its lines at the
/// end. Nothing is written. It walks the days once a message, so a caller that
/// draws keeps the answer.
pub fn forecast(
    connection: &Connection,
    moment: &Moment,
    line: &[Waiting],
) -> Result<Vec<Option<i64>>> {
    let state = ledger::state(connection)?;
    if state.stopped.is_some() {
        return Ok(vec![None; line.len()]);
    }
    let now = moment.wall.max(state.high_water);
    let board = Board::new(
        &state,
        ledger::book(connection, now)?,
        &moment.zone,
        now,
        line,
    );
    let known = line
        .iter()
        .map(|waiting| {
            Ok((
                ledger::plan(connection, waiting.ticket, waiting.part)?,
                ledger::is_new(connection, waiting.chat)?,
            ))
        })
        .collect::<Result<_>>()?;
    Ok(board.play(known))
}

/// How long a batch to `people` takes with these settings, in milliseconds:
/// everybody wrote before, a text of twenty words each, from when a Monday
/// opens. The same settings always give the same answer. None when it would
/// never end.
pub(super) fn takes(settings: &Settings, people: usize) -> Option<i64> {
    /// Monday 2026-01-05, 00:00 UTC.
    const MONDAY: i64 = 1_767_571_200_000;
    const TEXT: &str = "Hello! We open this Saturday from nine to one, with the new \
        menu on the table. Would you like to come by?";
    let chats: Vec<String> = (0..people).map(|person| person.to_string()).collect();
    let line: Vec<Waiting> = chats
        .iter()
        .map(|chat| Waiting {
            ticket: chat,
            part: 0,
            chat,
            what: Outgoing::Text(TEXT),
            by: By::Batch(Batch {
                id: "",
                until: None,
                paced: true,
            }),
            since: MONDAY,
            retry_at: None,
            held: None,
        })
        .collect();
    let state = State {
        settings: settings.clone(),
        ..State::default()
    };
    let mut board = Board::new(&state, Book::default(), &TimeZone::UTC, MONDAY, &line);
    board.now = board.whole.start_at(MONDAY, board.seed);
    let start = board.now;
    let leaves = board.play(vec![(None, false); people]);
    leaves
        .into_iter()
        .try_fold(0, |last, at| Some(last.max(at? - start)))
}

/// Until when a batch goes on when the user names no hour: the end of the
/// day's sending hours. None on a closed day and after them: nothing would
/// leave.
pub fn default_deadline(settings: &Settings, moment: &Moment) -> Option<i64> {
    let pacer = settings.pacer(Rules::Batch, &moment.zone);
    pacer.hours_at(moment.wall).map(|(_, until)| until)
}
