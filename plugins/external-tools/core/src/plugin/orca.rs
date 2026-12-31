//! Hands messages to an Orca bot as a job in the bot's chat about the
//! WhatsApp chat, and reads its answers back from there.

use std::time::Duration;

use parlo_plugin_types::{
    ChatRef, Error, GiveFile, GivenFile, Op, Owner, Ran, RecordRef, Run, Sleep, code,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::jobs::{Halt, Job, Purpose, Stage};
use super::{Core, chat_of, put};
use crate::external_tools::orca_watch::{QUIET_POLL, Step, Watch, ended};
use crate::external_tools::{
    ANSWER_POLL, ANSWER_TIME, CHAT_WAIT, CLAIM_WAIT, Claim, ORCA_OUTPUT, ORCA_TIME, OrcaFailure,
    OrcaThread, Tool, goes_to_a_new_chat, orca_bot, orca_key, orca_message, orca_read_args,
    orca_result, orca_send_args, orca_sender, placed,
};
use crate::host::HostCall;
use crate::texts;

/// How often a send asks whether what it waits for is over.
pub(super) const TURN_POLL: Duration = Duration::from_millis(500);

/// The bot's chat that a job reads.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Reading {
    chat: String,
    /// The bot's name in Orca.
    #[serde(default)]
    bot: String,
    /// When the bot got the message, in Unix seconds.
    start: i64,
    watch: Watch,
}

/// A turn to place messages in a bot's chat. Dropped, the next send goes.
struct Claimed<'a> {
    core: &'a Core,
    key: String,
    chat: Option<String>,
}

impl Drop for Claimed<'_> {
    fn drop(&mut self) {
        let mut chats = self.core.orca_chats.borrow_mut();
        chats.place(&self.key, self.chat.take());
        chats.settle(&self.key);
    }
}

fn secs(span: Duration) -> i64 {
    span.as_secs() as i64
}

/// The bot's chat about a WhatsApp chat, as a record of that chat.
pub(super) fn bot_chat(chat: &ChatRef, bot: &str) -> RecordRef {
    RecordRef::new(Owner::Chat(chat.clone()), format!("orca/{bot}"))
}

impl Core {
    pub(super) async fn ask_orca(
        &self,
        at: &RecordRef,
        job: &mut Job,
        tool: &Tool,
    ) -> Result<(), Halt> {
        let bot = orca_bot(tool).map_err(Halt::Say)?;
        let chat = chat_of(at).ok_or(Halt::Drop)?;
        let (envelope, files) = self.compose(at, job).await?;
        let mut paths = Vec::with_capacity(files.len());
        for file in files {
            let given = self.call::<GivenFile>(HostCall::ProcessFile(GiveFile {
                blob: file.blob,
                name: file.name,
            }));
            let given = given.await.map_err(|error| {
                self.log("a file for a bot", &error);
                Halt::Say(texts::unread_media(&job.tool))
            })?;
            paths.push(given.path);
        }
        let message = orca_message(&envelope, &paths);
        let sender = orca_sender(&self.chat_name(&chat).await, &chat.chat);

        drop(self.filing.turn().await);
        let mut turn = self.claim(&chat, bot).await?;
        if self.is_over(job, turn.chat.as_deref()).await? {
            turn.chat = None;
        }
        let mut thread = OrcaThread {
            sender,
            chat: turn.chat.clone(),
        };
        self.asking(at, job).await?;
        let mut fresh = thread.chat.is_none();
        let known = thread.chat.as_deref();
        let args = orca_send_args(bot, &thread, known, message.clone());
        let mut sent = self.orca(job, args, true).await?;
        if let Err(failure) = &sent
            && goes_to_a_new_chat(failure, !fresh)
        {
            fresh = true;
            let args = orca_send_args(bot, &thread, None, message);
            sent = self.orca(job, args, true).await?;
        }
        let sent = sent.map_err(|failure| Halt::Say(failure.sentence(&job.tool)))?;
        let placed = placed(&mut thread, &sent, fresh);

        // Kept before the bot answers: a second send goes to the same chat.
        let of = bot_chat(&chat, bot);
        let keep = match &thread.chat {
            Some(chat) => put(of.owner, of.key, chat),
            None => Op::Delete(of),
        };
        if let Some(chat) = thread.chat.clone().filter(|_| tool.answer && placed.named) {
            job.stage = Stage::Reading(Reading {
                chat,
                bot: bot.to_owned(),
                start: self.seconds(),
                watch: Watch::new(placed.mark, fresh),
            });
        }
        self.save(at, Some(job), vec![keep]).await?;
        turn.chat = thread.chat;
        drop(turn);
        if !tool.answer {
            return self.finish(at, job, Ok(None)).await;
        }
        if !placed.named {
            return Err(Halt::Say(texts::no_chat_named(&job.tool)));
        }
        Ok(())
    }

    /// Whether the bot's chat ended in an error. It takes messages all the
    /// same, and never gets to them. One that cannot be read is tried.
    async fn is_over(&self, job: &Job, chat: Option<&str>) -> Result<bool, Halt> {
        let Some(args) = chat.and_then(orca_read_args) else {
            return Ok(false);
        };
        let read = self.orca(job, args, false).await?;
        Ok(read.is_ok_and(|read| ended(&read).is_some()))
    }

    /// Has the next message to the bot start a new chat, unless one did.
    async fn forget_chat(&self, at: &RecordRef, reading: &Reading) -> Result<(), Halt> {
        let known = bot_chat(&chat_of(at).ok_or(Halt::Drop)?, &reading.bot);
        if self.get::<String>(&known).await?.as_ref() == Some(&reading.chat) {
            self.batch(vec![Op::Delete(known)]).await?;
        }
        Ok(())
    }

    fn seconds(&self) -> i64 {
        (self.now)().div_euclid(1000)
    }

    /// Waits until the send before this one placed its messages, and takes
    /// the bot's chat they went to.
    async fn claim(&self, chat: &ChatRef, bot: &str) -> Result<Claimed<'_>, Halt> {
        let stored = self.get(&bot_chat(chat, bot)).await?;
        let key = orca_key(&format!("{}\n{}", chat.account, chat.chat), bot);
        self.orca_chats.borrow_mut().enter(&key, stored);
        let mut waited = Duration::ZERO;
        loop {
            let claim = self.orca_chats.borrow_mut().claim(&key, waited);
            if let Claim::Go(chat) = claim {
                return Ok(Claimed {
                    core: self,
                    key,
                    chat,
                });
            }
            waited = match self.pause(TURN_POLL).await {
                Ok(()) => waited + TURN_POLL,
                Err(_) => CLAIM_WAIT,
            };
        }
    }

    pub(super) async fn pause(&self, span: Duration) -> Result<(), Error> {
        let ms = span.as_millis() as u64;
        self.call(HostCall::Sleep(Sleep { ms })).await
    }

    /// Runs one command. `sends`: it tells the bot something, which needs the
    /// user's confirmation where there is one.
    async fn orca(
        &self,
        job: &Job,
        args: Vec<parlo_plugin_types::Argument>,
        sends: bool,
    ) -> Result<Result<Value, OrcaFailure>, Halt> {
        let ran = self.call::<Ran>(HostCall::ProcessRun(Run {
            command: "orca".to_owned(),
            args,
            timeout_ms: Some(ORCA_TIME.as_millis() as u64),
            max_output: Some(ORCA_OUTPUT as u64),
            cause: job.purpose.cause().filter(|_| sends),
        }));
        let error = match ran.await {
            Ok(ran) => return Ok(orca_result(&ran)),
            Err(error) => error,
        };
        self.log("the Orca command", &error);
        if let Some(halt) = job.purpose.confirmation(&error).filter(|_| sends) {
            return Err(halt);
        }
        Ok(Err(match error.code.as_str() {
            code::NOT_FOUND => OrcaFailure::Missing,
            code::REFUSED => OrcaFailure::NotAllowed,
            // Whatever else went wrong, it may have run.
            _ => OrcaFailure::TimedOut,
        }))
    }

    /// Reads the bot's chat: every 2 seconds until its first answer, then for
    /// what it says in later turns, until the chat goes quiet.
    pub(super) async fn follow(&self, at: &RecordRef, job: &mut Job) -> Result<(), Halt> {
        let Stage::Reading(mut reading) = job.stage.clone() else {
            return Ok(());
        };
        loop {
            let args = orca_read_args(&reading.chat).ok_or(Halt::Drop)?;
            let read = self.orca(job, args, false).await?;
            let now = self.seconds();
            let first = !reading.watch.answered();
            match read {
                Ok(read) => {
                    if let Step::Answered { text, whole } = reading.watch.read(&read, now) {
                        job.stage = Stage::Reading(reading.clone());
                        self.answered(at, job, text, whole).await?;
                    }
                    let waited = now - reading.start >= secs(CHAT_WAIT);
                    if let Some(stopped) = reading.watch.stopped(&read, waited) {
                        self.forget_chat(at, &reading).await?;
                        // A contact who had an answer waits for nothing more.
                        let told = matches!(job.purpose, Purpose::Mention { .. }) && job.turns > 0;
                        if told || !stopped.ours {
                            break;
                        }
                        let reason = stopped.reason.as_deref();
                        return Err(Halt::Say(texts::bot_stopped(&job.tool, reason)));
                    }
                }
                // The first answer is out, and the rest stays in Orca.
                Err(_) if !first => break,
                // The new chat may take a moment to be readable.
                Err(_) if now - reading.start < secs(CHAT_WAIT) => {}
                Err(failure) => return Err(Halt::Say(failure.sentence(&job.tool))),
            }
            let answered = reading.watch.answered();
            let poll = if answered { QUIET_POLL } else { ANSWER_POLL };
            if !answered && now + secs(poll) >= reading.start + secs(ANSWER_TIME) {
                return Err(Halt::Say(texts::late(&job.tool)));
            }
            self.pause(poll).await.map_err(Halt::Leave)?;
            if answered && !reading.watch.keep_following(reading.start, self.seconds()) {
                break;
            }
        }
        self.save(at, None, Vec::new()).await
    }
}
