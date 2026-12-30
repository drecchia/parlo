//! The storm with plugins that send: what they ask for, the user's
//! confirmations and limits, WhatsApp's answers, and a book of what was allowed
//! kept apart from the outbox's own.

use super::*;
use crate::plugins::types::{Content, Part as Asked, PartState as Told, TicketState};

const STEPS: u32 = 160;
const NOBODY: &str = "15550000099@s.whatsapp.net";
const FRIENDS: &str = "friends@g.us";
const DAY: i64 = 24 * 60 * 60 * 1000;
const PLUGINS: [&str; 2] = [TOOLS, FORWARD];

/// What the user said yes to in the Forward dialog.
struct Yes {
    cause: String,
    chats: Vec<String>,
    /// How many messages, called `<cause>/M<number>`.
    messages: usize,
    until: i64,
}

struct Order {
    plugin: &'static str,
    send: SendRequest,
    /// None while it is not known to be there.
    ticket: Option<String>,
    /// How often each part got to WhatsApp.
    left: BTreeMap<u32, u32>,
}

/// A message WhatsApp has not answered for.
struct Flying {
    chat: String,
    message: String,
    /// Whether it got there. Only the test knows.
    arrived: bool,
}

/// A part handed over without a click.
struct Counted {
    at: i64,
    plugin: String,
    chat: String,
    cold: bool,
}

#[derive(Default)]
pub(super) struct Orders {
    orders: BTreeMap<String, Order>,
    confirmed: Vec<Yes>,
    /// Which ticket has the credit of a message for a chat.
    taken: BTreeMap<(String, String), String>,
    /// Proposals and parked sends the user released, and nothing stopped since.
    clicked: BTreeSet<String>,
    /// Sends whose changed text the user read.
    approved: BTreeSet<String>,
    flying: Vec<Flying>,
    counted: Vec<Counted>,
    last: Option<i64>,
    counter: u32,
    long_waits: u32,
    left: u32,
    /// Steps since each send was looked up.
    steps: u32,
}

impl Orders {
    /// The user pressed the button of the transform that holds it, on its card.
    pub(super) fn approved(&mut self, ticket: &str, clicked: bool) {
        self.approved.insert(ticket.to_owned());
        if clicked {
            self.clicked.insert(ticket.to_owned());
        }
    }
}

/// In a few threads: each has a fuse of its own.
pub(super) fn storms(seeds: u64) {
    const THREADS: u64 = 4;
    let left: u32 = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..THREADS)
            .map(|first| {
                scope.spawn(move || {
                    let seeds = (first..seeds).step_by(THREADS as usize);
                    seeds.map(storm).sum::<u32>()
                })
            })
            .collect();
        threads.into_iter().map(|run| run.join().unwrap()).sum()
    });
    assert!(
        u64::from(left) > seeds * 5,
        "sends do get through: {left} did"
    );
}

fn storm(seed: u64) -> u32 {
    let mut storm = Storm::new(seed);
    storm.world.out.interval = [0, 5_000, 60_000][storm.dice.roll(3)];
    storm.world.out.waits = vec![1_000, 30_000];
    storm.world.out.blobs = [("a", 5), ("b", 5)]
        .map(|(id, size)| (id.to_owned(), size))
        .into();
    storm.world.out.standing.insert(
        NOBODY.into(),
        [Standing::Unknown, Standing::Hidden][storm.dice.roll(2)],
    );
    storm.world.out.caps = storm.some_caps();
    storm.made = Some(Orders::default());
    if storm.dice.once_in(2) {
        // Nothing looks at what is sent, so more of it gets through.
        storm.all.clear();
        storm.world.out.hooks.clear();
    }
    let mut plugins = Written::default();
    for _ in 0..STEPS {
        storm.step(&mut plugins);
        storm.settle();
    }
    storm.calm(&mut plugins);
    storm.orders().steps = 0;
    storm.check_made();
    storm.made.as_ref().unwrap().left
}

impl Storm {
    fn orders(&mut self) -> &mut Orders {
        self.made.as_mut().unwrap()
    }

    fn some_caps(&mut self) -> Caps {
        Caps {
            sends: [2, 200, 200][self.dice.roll(3)],
            sends_to_chat: [1, 3, 60][self.dice.roll(3)],
            cold_chats: [0, 2, 20][self.dice.roll(3)],
            paused: self.dice.once_in(6),
        }
    }

    pub(super) fn made_step(&mut self) {
        if self.dice.once_in(5) {
            // Nothing stays in the way for long.
            let out = &mut self.world.out;
            (out.offline, out.blocked, out.stopped, out.caps.paused) = (false, false, false, false);
            out.revoked.clear();
            self.world.resume();
            self.settle();
        }
        match self.dice.roll(24) {
            0..=6 => self.a_plugin_sends(),
            7 => self.a_plugin_asks_again(),
            8..=12 => self.whatsapp_answers(),
            13 => self.a_number_is_looked_up(),
            14 => self.the_user_confirms(),
            15 => {
                self.orders().counter += 1;
                let message = format!("H{}", self.orders().counter);
                let chat = *self.dice.pick(&[ANA, self.chats[1], FRIENDS]).unwrap();
                if !fuse::burnt() {
                    self.world.hears(chat, &message);
                }
            }
            16 => {
                self.world.out.offline = !self.world.out.offline && self.dice.once_in(2);
                if !self.world.out.offline {
                    self.world.resume();
                }
            }
            17 => self.world.out.caps = self.some_caps(),
            18 => self.a_plugin_goes(),
            19 => self.a_plugin_withdraws(),
            20 => self.world.out.stopped = self.dice.once_in(4),
            21 => self.a_request_ends(),
            _ => self.time_passes(),
        }
    }

    fn time_passes(&mut self) {
        let minutes = if self.orders().long_waits < 4 && self.dice.once_in(8) {
            self.orders().long_waits += 1;
            60 * 20
        } else {
            self.dice.roll(12) as u64
        };
        self.world.wait(Duration::from_secs(minutes * 60));
    }

    fn the_user_confirms(&mut self) {
        self.orders().counter += 1;
        let cause = format!("d{}", self.orders().counter);
        let messages = self.dice.roll(3) + 1;
        let mut chats = vec![self.chats[0].to_owned(), self.chats[1].to_owned()];
        if self.dice.once_in(2) {
            chats.pop();
        }
        let content = |number: usize| Content::Text {
            text: format!("escreve {cause}/M{number}"),
        };
        let confirmation = Confirmation {
            plugin: FORWARD.into(),
            cause: cause.clone(),
            from: ChatRef {
                account: "1".into(),
                chat: "source@g.us".into(),
            },
            messages: (0..messages)
                .map(|n| (format!("{cause}/M{n}"), seen(&content(n), None).unwrap()))
                .collect(),
            to: chats.clone(),
        };
        let now = self.world.now.at;
        if confirm(&self.world.db, &confirmation, now).is_ok() {
            self.orders().confirmed.push(Yes {
                cause,
                chats,
                messages,
                until: now + DAY,
            });
        } else {
            assert!(fuse::burnt());
        }
    }

    fn a_plugin_sends(&mut self) {
        // It runs only once its host does.
        self.world.resume();
        self.orders().counter += 1;
        let number = self.orders().counter;
        let token = format!("t{number}");
        let mut plugin = PLUGINS[self.dice.roll(2)];
        let chat = *self
            .dice
            .pick(&[self.chats[0], self.chats[1], ANA, FRIENDS, NOBODY])
            .unwrap();
        let mut parts = Vec::new();
        for part in 0..=self.dice.roll(3) {
            parts.push(match self.dice.roll(4) {
                0 => photo(["a", "b"][self.dice.roll(2)]),
                _ => says(&format!("escreve {number}/{part}")),
            });
        }
        let mut send = sending(chat, &token, parts);
        send.retry = self.dice.once_in(2);
        if self.dice.once_in(4) {
            send.if_parked = IfParked::Fail;
        }
        match self.dice.roll(8) {
            0 => {
                self.a_plugin_proposes(plugin, send);
                return;
            }
            1 => {
                let cause = format!("r{plugin}{}", self.dice.roll(2));
                self.world.out.causes.insert(cause.clone(), Cause::Awaited);
                send.cause = Some(cause);
            }
            2 => {
                let counter = self.orders().counter as usize;
                send.reply_to = Some(format!("H{}", self.dice.roll(counter)));
            }
            3..=5 if !self.orders().confirmed.is_empty() => {
                plugin = FORWARD;
                let known = self.orders().confirmed.len();
                let at = self.dice.roll(known);
                let yes = &self.made.as_ref().unwrap().confirmed[at];
                let first = self.dice.roll(yes.messages);
                send.cause = Some(yes.cause.clone());
                send.chat = super::chat(&yes.chats[self.dice.roll(yes.chats.len())]);
                send.parts = (first..yes.messages)
                    .map(|n| Asked {
                        what: says(&format!("escreve {}/M{n}", yes.cause)),
                        of: Some(source(&format!("{}/M{n}", yes.cause))),
                    })
                    .collect();
                if self.dice.once_in(8) {
                    // Not what the user saw, or not where they said.
                    if self.dice.once_in(2) {
                        send.parts[0].what = says("escreve something else");
                    } else {
                        send.chat = super::chat(FRIENDS);
                    }
                    let refused = self.world.send_made(plugin, send);
                    assert!(
                        refused.is_err(),
                        "seed {}: nobody confirmed that",
                        self.seed
                    );
                    return;
                }
            }
            _ => {}
        }
        let order = Order {
            plugin,
            send,
            ticket: None,
            left: BTreeMap::new(),
        };
        self.orders().orders.insert(token.clone(), order);
        self.asks(&token);
    }

    /// Calls `outbox.send`, for the first time or once more.
    fn asks(&mut self, token: &str) {
        let order = &self.made.as_ref().unwrap().orders[token];
        let (plugin, send, known) = (order.plugin, order.send.clone(), order.ticket.clone());
        let was = self.ids();
        let answer = self.world.send_made(plugin, send.clone());
        let seed = self.seed;
        let Ok(answer) = answer else {
            assert!(known.is_none(), "seed {seed}: its token is not known");
            assert!(
                self.ids().is_subset(&was),
                "seed {seed}: what is refused is not there"
            );
            return;
        };
        if let Some(known) = known {
            assert_eq!(answer.ticket, known, "seed {seed}: one token, two sends");
            return;
        }
        let orders = self.orders();
        for of in send.parts.iter().filter_map(|part| part.of.as_ref()) {
            let credit = (of.id.clone(), send.chat.chat.clone());
            let other = orders.taken.insert(credit, answer.ticket.clone());
            assert!(other.is_none(), "seed {seed}: a credit was given twice");
        }
        orders.orders.get_mut(token).unwrap().ticket = Some(answer.ticket);
    }

    fn a_plugin_asks_again(&mut self) {
        self.world.resume();
        let tokens: Vec<String> = self.orders().orders.keys().cloned().collect();
        if let Some(token) = self.dice.pick(&tokens).cloned() {
            self.asks(&token);
        }
    }

    fn a_plugin_proposes(&mut self, plugin: &'static str, send: SendRequest) {
        let World {
            db,
            outbox,
            out,
            now,
        } = &mut self.world;
        let proposal = Proposal {
            chat: send.chat.clone(),
            parts: send.parts.clone(),
            reply_to: None,
            client_token: Some(send.client_token.clone()),
            cause: None,
        };
        if let Ok(ticket) = outbox.propose(db, out, plugin, proposal, *now) {
            assert_eq!(ticket.state, TicketState::Parked);
            let token = send.client_token.clone();
            let order = Order {
                plugin,
                send,
                ticket: Some(ticket.ticket),
                left: BTreeMap::new(),
            };
            self.orders().orders.insert(token, order);
        }
    }

    pub(super) fn upstream_takes_made(&mut self, release: &Release, part: u32) {
        let blob = matches!(&release.parts[0].1,
            ReleasedPart::Made(made) if made.blob().is_some());
        let end = match self.dice.roll(8) {
            0 => {
                let retryable = self.dice.once_in(2);
                let why = Failure::new(code::UNREACHABLE, "The upload failed");
                End::Failed(if retryable { why.retryable() } else { why })
            }
            1 if blob => End::Cancelled,
            _ => {
                let kept = release.made_by.as_ref().unwrap().message.clone();
                let message = format!("{}/{part}", release.ticket);
                assert!(kept.is_none_or(|kept| kept == message));
                if !self.world.store(release, part) {
                    assert!(fuse::burnt());
                    return;
                }
                let arrived = !self.dice.once_in(4) && fuse::effect();
                if arrived {
                    self.arrives(&release.ticket, part);
                }
                self.orders().flying.push(Flying {
                    chat: release.chat.clone(),
                    message,
                    arrived,
                });
                End::Done
            }
        };
        if !fuse::burnt() {
            self.world.end(&release.ticket, part, end);
        }
    }

    fn arrives(&mut self, ticket: &str, part: u32) {
        let seed = self.seed;
        let orders = self.orders();
        orders.left += 1;
        let of = |order: &&mut Order| order.ticket.as_deref() == Some(ticket);
        let order = orders.orders.values_mut().find(of).unwrap();
        let left = order.left.entry(part).or_default();
        *left += 1;
        assert_eq!(*left, 1, "seed {seed}: part {part} of {ticket} left twice");
    }

    fn whatsapp_answers(&mut self) {
        let flying = self.orders().flying.len();
        if flying == 0 {
            return;
        }
        let at = self.dice.roll(flying);
        let Flying {
            chat,
            message,
            arrived,
        } = self.orders().flying.swap_remove(at);
        let outcome = match (arrived, self.dice.roll(8)) {
            (_, 0) => Outcome::Unknown,
            (true, _) => Outcome::Sent,
            (false, 1) => Outcome::Failed(Failure::new(code::RATE_LIMITED, "Too many")),
            (false, 2) => Outcome::Failed(Failure::new(code::REFUSED, "Never")),
            (false, _) => Outcome::Failed(Failure::new(code::UNREACHABLE, "Lost").retryable()),
        };
        self.world.settle(&chat, &message, outcome);
    }

    fn a_number_is_looked_up(&mut self) {
        let looking = &mut self.world.out.looking;
        if looking.is_empty() {
            return;
        }
        let (ticket, chat) = looking.swap_remove(self.dice.roll(looking.len()));
        let answer = match self.dice.roll(4) {
            0 => Err(Failure::new(code::OFFLINE, "Not connected")),
            1 => Ok(None),
            _ => Ok(Some(chat)),
        };
        let World {
            db,
            outbox,
            out,
            now,
        } = &mut self.world;
        outbox.looked_up(db, out, &ticket, answer, *now);
    }

    fn a_plugin_goes(&mut self) {
        let plugin = PLUGINS[self.dice.roll(2)];
        let revoked = &mut self.world.out.revoked;
        if let Some(at) = revoked.iter().position(|known| known == plugin) {
            revoked.remove(at);
            return;
        }
        if self.dice.once_in(2) {
            revoked.push(plugin.into());
            return;
        }
        let World {
            db,
            outbox,
            out,
            now,
        } = &mut self.world;
        outbox.plugin_gone(db, out, plugin, true, *now);
        assert_eq!(outbox.ending_with(plugin), 0);
    }

    fn a_plugin_withdraws(&mut self) {
        let orders = &self.made.as_ref().unwrap().orders;
        let known: Vec<(&str, &str)> = orders
            .iter()
            .filter(|(_, order)| order.ticket.is_some())
            .map(|(token, order)| (order.plugin, token.as_str()))
            .collect();
        let Some((plugin, token)) = self.dice.pick(&known).copied() else {
            return;
        };
        let asked = SendStatus::of_token("2", token);
        let left = &orders[token].left;
        let World {
            db,
            outbox,
            out,
            now,
        } = &mut self.world;
        let taken = outbox.withdraw(db, out, plugin, &asked, *now).unwrap();
        if taken.withdrawn {
            assert!(left.is_empty(), "seed {}: it had left", self.seed);
            let id = taken.ticket.ticket;
            if !fuse::burnt() {
                self.boxed.insert(id);
            }
        }
    }

    fn a_request_ends(&mut self) {
        let plugin = PLUGINS[self.dice.roll(2)];
        let cause = format!("r{plugin}{}", self.dice.roll(2));
        let World {
            db,
            outbox,
            out,
            now,
        } = &mut self.world;
        out.causes.remove(&cause);
        outbox.cause_over(db, out, plugin, &cause, *now);
    }

    pub(super) fn clicked(&mut self, ticket: String) {
        self.orders().clicked.insert(ticket);
    }

    pub(super) fn made_parked(&mut self, ticket: &str) {
        if let Some(made) = &mut self.made {
            made.clicked.remove(ticket);
        }
    }

    pub(super) fn made_restarted(&mut self) {
        if let Some(made) = &mut self.made {
            made.clicked.clear();
            made.flying.clear();
        }
    }

    pub(super) fn made_moved(&mut self) {
        let Some(made) = &mut self.made else {
            return;
        };
        let moves = |chat: &mut String| {
            if chat == LID {
                NUMBER.clone_into(chat);
            }
        };
        made.counted
            .iter_mut()
            .for_each(|sent| moves(&mut sent.chat));
        made.flying
            .iter_mut()
            .for_each(|sent| moves(&mut sent.chat));
        for order in made.orders.values_mut() {
            moves(&mut order.send.chat.chat);
        }
        made.confirmed
            .iter_mut()
            .flat_map(|yes| &mut yes.chats)
            .for_each(moves);
        made.taken = std::mem::take(&mut made.taken)
            .into_iter()
            .map(|((message, mut chat), ticket)| {
                moves(&mut chat);
                ((message, chat), ticket)
            })
            .collect();
    }

    /// Whether the user allowed what was just handed over.
    pub(super) fn made_may_leave(&mut self, release: &Release) {
        let (seed, now) = (self.seed, self.world.now.at);
        let id = &release.ticket;
        let out = &self.world.out;
        assert!(!out.blocked && !out.offline, "seed {seed}: it cannot leave");
        let made = self.made.as_mut().unwrap();
        // One whose `outbox.send` was cut short by the kill is not known here.
        let Some(order) = made
            .orders
            .values()
            .find(|order| order.ticket.as_ref() == Some(id))
        else {
            assert!(fuse::burnt() || self.world.outbox.tickets().is_empty());
            return;
        };
        let (part, ReleasedPart::Made(_)) = &release.parts[0] else {
            panic!("it is a plugin's");
        };
        let ticket = self
            .world
            .outbox
            .tickets()
            .iter()
            .find(|held| held.id == *id);
        if let Some(ticket) = ticket {
            let mut before = ticket.parts.iter().take(*part as usize);
            assert!(
                before.all(|part| part.state != PartState::Waiting),
                "seed {seed}: its parts are out of order"
            );
        }
        let last = made.last.replace(now);
        if made.clicked.contains(id) {
            return;
        }
        let plugin = order.plugin;
        assert!(!out.revoked.iter().any(|off| off == plugin), "seed {seed}");
        let cause = order.send.cause.as_deref().unwrap_or_default();
        if let Some(yes) = made.confirmed.iter().find(|yes| yes.cause == cause) {
            assert!(now < yes.until, "seed {seed}: the confirmation is over");
            let of = order.send.parts[*part as usize].of.as_ref().unwrap();
            let credit = (of.id.clone(), release.chat.clone());
            assert_eq!(made.taken.get(&credit), Some(id), "seed {seed}: no credit");
            assert!(
                release.text == format!("escreve {}", of.id) || made.approved.contains(id),
                "seed {seed}: the user did not see {:?}",
                release.text
            );
            return;
        }
        if cause.starts_with('r') {
            let waits = out.causes.get(cause) == Some(&Cause::Awaited);
            assert!(waits, "seed {seed}: nobody waits for it any more");
        }
        assert!(
            !out.caps.paused && !out.stopped,
            "seed {seed}: it was stopped"
        );
        assert!(
            last.is_none_or(|last| now - last >= out.interval),
            "seed {seed}: it did not wait for its pace"
        );
        let answers = release.quote.as_ref().map(|quote| quote.id.clone());
        let heard = "SELECT count(*) FROM messages WHERE chat = ?1 AND from_me = 0
            AND timestamp > ?2 AND (?3 = '' OR id = ?3)";
        let group = release.chat == FRIENDS;
        let only = answers.filter(|_| group).unwrap_or_default();
        let since = (now - DAY) / 1000;
        let heard: i64 = self
            .world
            .db
            .query_row(heard, params![release.chat, since, only], |row| row.get(0))
            .unwrap();
        // The quote goes with the first part, and is the whole send's.
        let answered = order.send.reply_to.is_some() || !group;
        let cold = heard == 0 || !answered;
        let today = || made.counted.iter().filter(|sent| sent.at > now - DAY);
        let own = || today().filter(|sent| sent.plugin == plugin);
        let to_chat = own().filter(|sent| sent.chat == release.chat).count();
        let cold_chats: BTreeSet<&str> = today()
            .filter(|sent| sent.cold)
            .map(|sent| sent.chat.as_str())
            .collect();
        // One that was counted before a kill, and never handed over, has its
        // place among them.
        let counted = "SELECT count(*) FROM plugin_sent WHERE cold AND chat = ?1 AND at > ?2";
        let counted: i64 = self
            .world
            .db
            .query_row(counted, params![release.chat, now - DAY], |row| row.get(0))
            .unwrap();
        assert!(
            own().count() < out.caps.sends as usize,
            "seed {seed}: too many"
        );
        assert!(
            to_chat < out.caps.sends_to_chat as usize,
            "seed {seed}: too many"
        );
        assert!(
            !cold || counted > 1 || cold_chats.len() < out.caps.cold_chats as usize,
            "seed {seed}: one cold chat too many"
        );
        made.counted.push(Counted {
            at: now,
            plugin: plugin.to_owned(),
            chat: release.chat.clone(),
            cold,
        });
    }

    /// Whether each send still is, and tells the truth of its parts.
    pub(super) fn check_made(&mut self) {
        let Some(made) = &mut self.made else {
            return;
        };
        // Not after every step: an ended one is read from the archive.
        made.steps += 1;
        if made.steps % 8 != 1 {
            return;
        }
        let made = &*made;
        let status = |plugin: &str, token: &str| {
            let World {
                db, outbox, now, ..
            } = &self.world;
            outbox.find(db, plugin, None, Some(token), "2", *now)
        };
        for (token, order) in &made.orders {
            let Some(id) = &order.ticket else {
                continue;
            };
            let told = status(order.plugin, token);
            let told = told.unwrap_or_else(|_| panic!("seed {}: {token} is lost", self.seed));
            assert_eq!(told.ticket, *id);
            assert_eq!(told.parts.len(), order.send.parts.len());
            for (number, part) in (0..).zip(&told.parts) {
                let left = order.left.contains_key(&number);
                let true_of = match part.state {
                    Told::Sent => left,
                    Told::Failed | Told::Cancelled | Told::Waiting => !left,
                    Told::Sending | Told::Unknown => true,
                };
                assert!(
                    true_of,
                    "seed {}: part {number} of {token} is told {:?}, and left: {left}",
                    self.seed, part.state
                );
            }
        }
    }

    /// Everything that held a send is over: each ends, or waits for a click.
    pub(super) fn calm_made(&mut self, plugins: &mut dyn Plugins) {
        if self.made.is_none() {
            return;
        }
        self.world.out.caps = Caps::default();
        self.world.out.stopped = false;
        self.world.out.offline = false;
        self.world.out.blocked = false;
        self.world.resume();
        self.settle();
        for _ in 0..400 {
            let busy = !self.sending.is_empty()
                || !self.world.out.calls.is_empty()
                || !self.world.out.looking.is_empty()
                || !self.orders().flying.is_empty();
            while !self.sending.is_empty() {
                self.upstream_goes_on();
                self.settle();
            }
            while !self.orders().flying.is_empty() {
                self.whatsapp_answers();
                self.world.out.stopped = false;
                self.settle();
            }
            while !self.world.out.looking.is_empty() {
                self.a_number_is_looked_up();
                self.world.resume();
                self.settle();
            }
            if !self.world.out.calls.is_empty() {
                self.hook_answers(plugins);
                self.settle();
            }
            let held = self.world.outbox.tickets().iter();
            let mut waits = held.filter(|ticket| ticket.sender.is_some());
            if !busy && waits.all(|ticket| ticket.state == State::Parked) {
                return;
            }
            self.world.wait(Duration::from_secs(60));
            self.settle();
        }
        panic!(
            "seed {}: stuck: {:?}",
            self.seed,
            self.world.outbox.tickets()
        );
    }
}
