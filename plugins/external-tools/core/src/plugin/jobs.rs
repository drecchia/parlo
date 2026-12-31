//! A question to a tool, from the click, the text or the message that asks it
//! to its last answer. Its record says how far it came, so that another
//! instance goes on with it, and never asks a tool twice.

use std::rc::Rc;

use parlo_plugin_types::{
    Accounts, Address, Body, Choices, CompareAndSet, EnsureLocal, Error, Fetch, Fetched,
    ForwardConfirmed, Found, Hook, Interception, Item, Label, Local, Message, MessageRef,
    MessageStored, Messages, Op, Owner, Query, ReadMessages, RecordRef, RestoreText, SharedPage,
    SharedTranscript, Stage as HookStage, Tone, code,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::bubbles::{note_at, put_note, to_draw};
use super::orca::{Reading, TURN_POLL};
use super::replies::{Reply, reply_at};
use super::{Core, chat_of, put, put_again, put_new};
use crate::external_tools::{
    ANSWER_TIME, Answered, AudioTranscription, Conversation, Envelope, MAX_ANSWER, Tool, ToolFile,
    ToolKind, file_name, prompt_to_send, read_answer, sent_media,
};
use crate::host::{HostCall, NO_COPY};
use crate::texts;
use crate::tool_mentions::{
    Asked, Mention, NoteKind, QueryState, askable, auto_reply, incoming, parse, query_state,
};
use crate::transcript::tool_payload;

/// Of a chat, or of the message whose mention asks, with an id after it.
const JOB: &str = "job/";
/// Of a message whose mention was looked at: the same event may come twice.
const SEEN: &str = "asked";
/// How long a question that did not leave may still go after Parlo was
/// closed, in milliseconds. One the user forwarded has the host's own limit.
pub(super) const FRESH: i64 = 10 * 60_000;
/// Messages read, and files fetched, at once.
const READ: usize = 100;
const FETCH: usize = 16;

pub(super) fn key(id: &str) -> String {
    format!("{JOB}{id}")
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) struct Job {
    /// The tool, by its id in Settings, and its name when it was asked.
    pub item: String,
    pub tool: String,
    /// When it was asked for, in Unix milliseconds.
    pub at: i64,
    pub purpose: Purpose,
    pub stage: Stage,
    /// Answers handed over so far.
    #[serde(default)]
    pub turns: u32,
}

/// Why a tool is being asked, which says where its answer goes.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "why", rename_all = "kebab-case")]
pub(super) enum Purpose {
    /// The Forward dialog: the answer becomes a draft.
    Forward {
        /// The user's confirmation, which the host asks for.
        cause: String,
        messages: Vec<String>,
        prompt: Option<String>,
        /// All the tool said, on its way to the message box.
        #[serde(default)]
        answer: Option<String>,
        /// What this put there last.
        #[serde(default)]
        placed: Option<String>,
        /// The box was in use: the answer is a bubble.
        #[serde(default)]
        bubble: bool,
    },
    /// Typed in the message box. Its note has the id of the job.
    Question { prompt: String },
    /// A contact's mention: the answer goes back as a reply to the message
    /// this record belongs to.
    Mention {
        sender: String,
        prefix: String,
        prompt: String,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "at", rename_all = "kebab-case")]
pub(super) enum Stage {
    /// Nothing left this computer yet.
    Queued,
    /// The tool may have it.
    Asking,
    /// An Orca bot has it, and its chat is being read.
    Reading(Reading),
    /// The tool said all it will; the answer is still to be put somewhere.
    Said,
}

/// Why a job goes no further.
pub(super) enum Halt {
    /// Parlo cannot keep records now: the next instance goes on.
    Leave(Error),
    /// Nobody waits for it any more.
    Drop,
    /// The host has no answer from its own dialog yet: the confirmation will
    /// come again.
    Unconfirmed,
    /// The user is told.
    Say(Label),
}

impl From<Error> for Halt {
    fn from(error: Error) -> Self {
        match error.code.as_str() {
            code::GONE | code::OUT_OF_SCOPE => Self::Drop,
            _ => Self::Leave(error),
        }
    }
}

impl Purpose {
    pub fn cause(&self) -> Option<String> {
        match self {
            Self::Forward { cause, .. } => Some(cause.clone()),
            _ => None,
        }
    }

    /// What a refusal for the confirmation means. `None` for any other error.
    pub fn confirmation(&self, error: &Error) -> Option<Halt> {
        self.cause()?;
        match error.code.as_str() {
            code::CANCELLED => Some(Halt::Drop),
            code::NEEDS_GESTURE => Some(Halt::Unconfirmed),
            _ => None,
        }
    }
}

fn refused(reason: Label) -> Error {
    Error {
        detail: Some(json!({ "reason": reason })),
        ..Error::new(code::FAILED, "nothing was sent to the tool")
    }
}

impl Core {
    /// The user sends messages to a tool in the Forward dialog. The dialog
    /// closes once this is done.
    pub(super) async fn confirmed(
        self: Rc<Self>,
        cause: String,
        confirmed: ForwardConfirmed,
    ) -> Result<(), Error> {
        let chat = confirmed.from;
        let at = RecordRef::new(Owner::Chat(chat.clone()), key(&cause));
        if let Some(job) = self.get::<Job>(&at).await? {
            // The instance ended before the dialog heard.
            self.start(at, job);
            return Ok(());
        }
        let tools = self.tools().await?;
        let tool = tools.iter().find(|tool| tool.id == confirmed.row);
        let Some(tool) = tool.filter(|tool| askable(tool)) else {
            return Err(refused(texts::REMOVED.into()));
        };
        let refs = confirmed.messages.iter().map(|id| MessageRef {
            account: chat.account.clone(),
            chat: chat.chat.clone(),
            id: id.clone(),
        });
        if self.read(refs.collect(), false).await?.is_none() {
            return Err(refused(texts::NOT_LOADED.into()));
        }
        let job = Job {
            item: tool.id.clone(),
            tool: tool.fields.name().to_owned(),
            at: (self.now)(),
            purpose: Purpose::Forward {
                cause,
                messages: confirmed.messages,
                prompt: confirmed.prompt.as_deref().and_then(prompt_to_send),
                answer: None,
                placed: None,
                bubble: false,
            },
            stage: Stage::Queued,
            turns: 0,
        };
        self.batch(vec![put(at.owner.clone(), at.key.clone(), &job)])
            .await?;
        self.start(at, job);
        Ok(())
    }

    /// A text the user sends that may be a private question.
    pub(super) async fn intercept(self: Rc<Self>, hook: Hook) -> Result<Interception, Error> {
        if hook.stage != HookStage::Intercept {
            return Err(Error::new(code::INVALID_PARAMS, "not an intercept"));
        }
        let back = |reason: &str| Interception::Stop {
            restore: RestoreText::Original,
            reason: Some(reason.into()),
        };
        let tools = self.tools().await?;
        let (tool, prompt) = match parse(&hook.text, &tools, askable) {
            Mention::None => return Ok(Interception::Continue),
            Mention::Several => return Ok(back(texts::SEVERAL_TOOLS)),
            Mention::Empty { .. } => return Ok(back(texts::NO_QUESTION)),
            Mention::Query { tool, prompt } => (&tools[tool], prompt),
        };
        // The send's own id, so that the same one asks once.
        let (id, chat) = (hook.ticket, hook.chat);
        let at = RecordRef::new(Owner::Chat(chat.clone()), key(&id));
        let mut job = Job {
            item: tool.id.clone(),
            tool: tool.fields.name().to_owned(),
            at: (self.now)(),
            purpose: Purpose::Question { prompt },
            stage: Stage::Queued,
            turns: 0,
        };
        let state = QueryState::Waiting;
        let text = hook.text;
        let note = self.note(&job.tool, NoteKind::Query { text, state });
        let new = note_at(&chat, &id);
        let kept = self.batch(vec![
            put_new(new.owner, new.key, &note),
            put(at.owner.clone(), at.key.clone(), &job),
            to_draw(&chat, &id),
        ]);
        match kept.await {
            // The instance ended before the host heard. Without a job, the
            // question has its answer.
            Err(error) if error.code == code::EXISTS => match self.get(&at).await? {
                Some(kept) => job = kept,
                None => job.stage = Stage::Said,
            },
            kept => kept?,
        }
        self.draw(&chat, &id).await;
        if matches!(job.stage, Stage::Queued) {
            self.start(at, job);
        }
        Ok(Interception::Stop {
            restore: RestoreText::None,
            reason: None,
        })
    }

    /// A new message from someone else that names a tool: asks it if this chat
    /// may, within the tool's hourly limit.
    pub(super) async fn mentioned(self: Rc<Self>, stored: MessageStored) -> Result<(), Error> {
        let of = Owner::Message(stored.message.clone());
        let Some(chat) = chat_of(&RecordRef::new(of.clone(), "")) else {
            return Ok(());
        };
        let allowed: Choices = self.allowed(&chat).await?;
        if allowed.is_empty() {
            return Ok(());
        }
        let tools = self.tools().await?;
        let Some((index, prompt)) = incoming(&stored, &allowed, &tools) else {
            return Ok(());
        };
        let tool = &tools[index];
        let name = tool.fields.name();
        let sender = match stored.details.sender_name.as_str() {
            "" => stored.sender,
            name => name.to_owned(),
        };
        let now = (self.now)();
        let count = RecordRef::new(Owner::Chat(chat.clone()), format!("count/{}", tool.id));
        let mut asked: Asked = self.get(&count).await?.unwrap_or_default();
        let id = format!("{:016x}", crate::random());
        let mut ops = vec![put_new(of.clone(), SEEN, &true)];
        let job = asked.take_turn(tool.fields.limit, now).then(|| Job {
            item: tool.id.clone(),
            tool: name.to_owned(),
            at: now,
            purpose: Purpose::Mention {
                sender: sender.clone(),
                prefix: tool.fields.prefix.clone(),
                prompt,
            },
            stage: Stage::Queued,
            turns: 0,
        });
        match &job {
            Some(job) => ops.extend([
                put(count.owner, count.key, &asked),
                put(of.clone(), key(&id), job),
            ]),
            None => {
                let note = self.note(name, NoteKind::AutoLimited { sender });
                ops.extend(put_note(&chat, &id, &note));
            }
        }
        match self.batch(ops).await {
            Err(error) if error.code == code::EXISTS => return Ok(()),
            kept => kept?,
        }
        match job {
            Some(job) => self.start(RecordRef::new(of, key(&id)), job),
            None => self.draw(&chat, &id).await,
        }
        Ok(())
    }

    /// Works on a job in a task of its own, unless this instance does.
    pub(super) fn start(self: &Rc<Self>, at: RecordRef, job: Job) {
        if !self.take(&at) {
            return;
        }
        let core = Rc::clone(self);
        Rc::clone(self).spawn(async move {
            core.run(&at, job).await;
            core.let_go(&at);
        });
    }

    async fn run(&self, at: &RecordRef, mut job: Job) {
        let mut done = self.work(at, &mut job).await;
        while let Err(Halt::Unconfirmed) = done {
            job.stage = Stage::Queued;
            done = self.save(at, Some(&job), Vec::new()).await;
            // The confirmation came again while this was asking.
            if done.is_ok() && self.asked_again(at) {
                // The host may not have the answer to it yet.
                let _ = self.pause(TURN_POLL).await;
                done = self.work(at, &mut job).await;
            }
        }
        if let Err(Halt::Say(reason)) = done {
            done = self.finish(at, &job, Err(reason)).await;
        }
        match done {
            Err(Halt::Leave(error)) => self.log("a question to a tool", &error),
            Err(Halt::Drop) => {
                let gone = self.batch(vec![Op::Delete(at.clone())]).await;
                if let Err(error) = gone {
                    self.log("a question nobody waits for", &error);
                }
            }
            _ => {}
        }
    }

    async fn work(&self, at: &RecordRef, job: &mut Job) -> Result<(), Halt> {
        if matches!(job.stage, Stage::Queued) {
            let tools = self.tools().await?;
            let tool = tools.into_iter().find(|tool| tool.id == job.item);
            let Some(tool) = tool.filter(|tool| tool.fields.usable()) else {
                return Err(Halt::Say(texts::REMOVED.into()));
            };
            self.may_still(at, job).await?;
            match tool.fields.kind {
                ToolKind::Webhook => self.ask_webhook(at, job, &tool).await?,
                ToolKind::Orca => self.ask_orca(at, job, &tool.fields).await?,
            }
        } else {
            self.place(at, job).await?;
        }
        if matches!(job.stage, Stage::Reading(_)) {
            self.follow(at, job).await?;
        }
        Ok(())
    }

    /// Ends a contact's question once the user took the tool away from the
    /// chat: neither the message nor an answer leaves any more.
    async fn may_still(&self, at: &RecordRef, job: &Job) -> Result<(), Halt> {
        let (Purpose::Mention { .. }, Some(chat)) = (&job.purpose, chat_of(at)) else {
            return Ok(());
        };
        match self.taken_away(&chat, &job.item, &job.tool).await? {
            None => Ok(()),
            // Its people had an answer.
            Some(_) if job.turns > 0 => Err(Halt::Drop),
            Some(why) => Err(Halt::Say(why)),
        }
    }

    /// Goes on with the jobs an earlier instance left. For one from before the
    /// plugin was turned `on`, nothing leaves any more.
    pub(super) async fn resume_jobs(
        self: &Rc<Self>,
        account: Option<&str>,
        on: i64,
    ) -> Result<(), Error> {
        for record in self.list(account, JOB).await? {
            let Ok(job) = serde_json::from_value::<Job>(record.value) else {
                continue;
            };
            let at = record.at;
            let old = (self.now)() - job.at > FRESH;
            let off = job.at <= on;
            let mention = matches!(job.purpose, Purpose::Mention { .. });
            let forward = matches!(job.purpose, Purpose::Forward { .. });
            let goes_on = match &job.stage {
                Stage::Queued => !off && (forward || !old),
                // It may have arrived.
                Stage::Asking => false,
                // Nobody waits for a late reply.
                Stage::Reading(_) => !(mention && (old || off)),
                Stage::Said => true,
            };
            if goes_on {
                self.start(at, job);
            } else if self.take(&at) {
                let ended = self.interrupted(&at, &job).await;
                self.let_go(&at);
                if let Err(Halt::Leave(error)) = ended {
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    /// Ends a job whose tool may have been asked, or was not in time.
    async fn interrupted(&self, at: &RecordRef, job: &Job) -> Result<(), Halt> {
        let chat = chat_of(at).ok_or(Halt::Drop)?;
        let id = self.id_of(at);
        let kind = match &job.purpose {
            Purpose::Question { .. } => {
                return self.end_question(at, id, QueryState::Interrupted).await;
            }
            // Its people had an answer.
            Purpose::Mention { .. } if job.turns > 0 => return self.save(at, None, vec![]).await,
            Purpose::Mention { sender, .. } => NoteKind::AutoFailed {
                sender: sender.clone(),
                reason: texts::CLOSED.into(),
            },
            Purpose::Forward { .. } => NoteKind::ForwardInterrupted,
        };
        let note = self.note(&job.tool, kind);
        self.save(at, None, put_note(&chat, id, &note).into())
            .await?;
        self.draw(&chat, id).await;
        Ok(())
    }

    fn id_of<'a>(&self, at: &'a RecordRef) -> &'a str {
        at.key.strip_prefix(JOB).unwrap_or(&at.key)
    }

    /// Writes how far a job came, or with none that it is over, together with
    /// `more`. Nothing is written once the user cleared the chat or deleted
    /// the question.
    pub(super) async fn save(
        &self,
        at: &RecordRef,
        job: Option<&Job>,
        more: Vec<Op>,
    ) -> Result<(), Halt> {
        let mut ops = vec![put_again(at, &job)];
        if job.is_none() {
            ops.push(Op::Delete(at.clone()));
        }
        ops.extend(more);
        Ok(self.batch(ops).await?)
    }

    /// The tool may have the question from here on.
    pub(super) async fn asking(&self, at: &RecordRef, job: &mut Job) -> Result<(), Halt> {
        job.stage = Stage::Asking;
        self.save(at, Some(job), Vec::new()).await
    }

    async fn ask_webhook(
        &self,
        at: &RecordRef,
        job: &mut Job,
        tool: &Item<Tool>,
    ) -> Result<(), Halt> {
        let (envelope, files) = self.compose(at, job).await?;
        let body = if files.is_empty() {
            Body::Json {
                json: envelope.json(),
            }
        } else {
            Body::Form {
                form: envelope.form(&files),
            }
        };
        self.asking(at, job).await?;
        let fetched = self.call::<Fetched>(HostCall::HttpFetch(Fetch {
            url: Address {
                setting: super::chats::TOOLS.to_owned(),
                item: Some(tool.id.clone()),
                field: Some("url".to_owned()),
            },
            method: "POST".to_owned(),
            headers: Default::default(),
            body: Some(body),
            timeout_ms: Some(ANSWER_TIME.as_millis() as u64),
            // One more says that it is too long.
            max_bytes: Some(MAX_ANSWER as u64 + 1),
            cause: job.purpose.cause(),
        }));
        let fetched = fetched.await.map_err(|error| {
            self.log("a webhook", &error);
            job.purpose.confirmation(&error).unwrap_or_else(|| {
                Halt::Say(match error.code.as_str() {
                    code::TOO_LARGE => texts::large_media(&job.tool),
                    code::REFUSED => texts::WEBHOOK_ADDRESS.into(),
                    code::KEYRING_UNAVAILABLE => texts::KEYRING.into(),
                    _ => texts::unreachable(&job.tool),
                })
            })
        })?;
        let answer = read_answer(
            &tool.fields,
            fetched.status,
            fetched.content_type.as_deref(),
            &fetched.body,
        );
        match answer {
            Ok(Some(text)) => {
                job.stage = Stage::Said;
                self.answered(at, job, text.clone(), text).await
            }
            other => self.finish(at, job, other).await,
        }
    }

    /// Everything the tool is told, and the files, downloaded.
    pub(super) async fn compose(
        &self,
        at: &RecordRef,
        job: &Job,
    ) -> Result<(Envelope, Vec<ToolFile>), Halt> {
        let chat = chat_of(at).ok_or(Halt::Drop)?;
        let accounts = self.call::<Accounts>(HostCall::ChatsAccounts);
        let mut envelope = Envelope::default();
        let mut files = Vec::new();
        match &job.purpose {
            Purpose::Question { prompt } => envelope.prompt = Some(prompt.clone()),
            Purpose::Mention { prompt, .. } => {
                let Owner::Message(message) = &at.owner else {
                    return Err(Halt::Drop);
                };
                let read = self.read(vec![message.clone()], true).await;
                let read = read.map_err(|error| self.unread(&error))?;
                let message = read.and_then(|mut read| read.pop()).ok_or(Halt::Drop)?;
                let copied = message.copy.unwrap_or_default();
                let parlo_plugin_types::Content::Text { text } = message.content else {
                    return Err(Halt::Drop);
                };
                envelope.prompt = Some(prompt.clone());
                // Who asked, as Ctrl+C copies the message.
                envelope.text = copied.header + &text;
            }
            Purpose::Forward {
                messages, prompt, ..
            } => {
                let refs = messages.iter().map(|id| MessageRef {
                    account: chat.account.clone(),
                    chat: chat.chat.clone(),
                    id: id.clone(),
                });
                let read = self.read(refs.collect(), true).await;
                let read = read.map_err(|error| self.unread(&error))?;
                let read = read.ok_or_else(|| Halt::Say(texts::NOT_LOADED.into()))?;
                files = self.files(&job.tool, &read).await?;
                (envelope.text, envelope.messages) = tool_payload(&read);
                let words = self.transcriptions(&read).await;
                for (message, words) in envelope.messages.iter_mut().zip(words) {
                    message.transcription = words;
                }
                envelope.prompt.clone_from(prompt);
                let sending = texts::sending(&job.tool);
                self.toast(sending, Tone::Neutral, None).await;
            }
        }
        let accounts = self.logged("the accounts", accounts).await;
        let own = accounts.and_then(|accounts| {
            let mut accounts = accounts.accounts.into_iter();
            accounts.find(|account| account.account == chat.account)?.id
        });
        envelope.conversation = Conversation {
            key: chat.chat,
            account: own,
        };
        Ok((envelope, files))
    }

    fn unread(&self, error: &Error) -> Halt {
        self.log("the messages for a tool", error);
        let why = if error.code == NO_COPY {
            texts::NO_COPY
        } else {
            texts::NOT_LOADED
        };
        Halt::Say(why.into())
    }

    /// These messages, or nothing when one is not there any more.
    async fn read(
        &self,
        messages: Vec<MessageRef>,
        copy: bool,
    ) -> Result<Option<Vec<Message>>, Error> {
        let mut read = Vec::with_capacity(messages.len());
        for some in messages.chunks(READ) {
            let messages = some.to_vec();
            let found: Messages = self
                .call(HostCall::MessagesRead(ReadMessages { messages, copy }))
                .await?;
            for found in found.messages {
                match found {
                    Found::Message(message) => read.push(message),
                    Found::Error(_) => return Ok(None),
                }
            }
        }
        Ok((!read.is_empty()).then_some(read))
    }

    /// The files a tool receives, downloaded if they are not here.
    async fn files(&self, tool: &str, messages: &[Message]) -> Result<Vec<ToolFile>, Halt> {
        let sent = |message: &&Message| sent_media(&message.content).is_some();
        let sent: Vec<_> = messages.iter().filter(sent).collect();
        let away = |message: &&Message| sent_media(&message.content) == Some(false);
        if sent.iter().any(away) {
            let downloading = texts::downloading(tool);
            self.toast(downloading, Tone::Neutral, None).await;
        }
        let mut files = Vec::with_capacity(sent.len());
        for some in sent.chunks(FETCH) {
            let fetches: Vec<_> = some
                .iter()
                .map(|message| {
                    self.call::<Local>(HostCall::MediaEnsureLocal(EnsureLocal {
                        message: message.message.clone(),
                        manual: true,
                    }))
                })
                .collect();
            for fetch in fetches {
                let local = fetch.await.map_err(|error| {
                    self.log("a download", &error);
                    Halt::Say(texts::no_media(tool))
                })?;
                files.push(ToolFile {
                    name: file_name(files.len(), local.extension.as_deref()),
                    mime: local.mime,
                    blob: local.blob,
                });
            }
        }
        Ok(files)
    }

    /// What another plugin already made of each audio message. One still under
    /// way is no record, and is not waited for.
    async fn transcriptions(&self, messages: &[Message]) -> Vec<Option<AudioTranscription>> {
        let mut found = Vec::with_capacity(messages.len());
        for some in messages.chunks(FETCH) {
            let asked: Vec<_> = some
                .iter()
                .map(|message| {
                    let audio =
                        matches!(message.content, parlo_plugin_types::Content::Audio { .. });
                    audio.then(|| {
                        self.call::<SharedPage>(HostCall::StoreShared(Query {
                            account: Some(message.message.account.clone()),
                            owner: Some(Owner::Message(message.message.clone())),
                            shared: Some("parlo.transcript".to_owned()),
                            limit: Some(READ),
                            ..Query::default()
                        }))
                    })
                })
                .collect();
            for asked in asked {
                let page = match asked {
                    Some(asked) => self.logged("the transcriptions", asked).await,
                    None => None,
                };
                found.push(page.and_then(newest_transcript));
            }
        }
        found
    }

    /// The tool said something: `text` now, `whole` since it was asked. A bot
    /// that answers in several turns (#72) gives the draft all of it, and a
    /// question or a contact only what it said last, as one more bubble or
    /// reply.
    pub(super) async fn answered(
        &self,
        at: &RecordRef,
        job: &mut Job,
        text: String,
        whole: String,
    ) -> Result<(), Halt> {
        self.may_still(at, job).await?;
        let chat = chat_of(at).ok_or(Halt::Drop)?;
        let id = self.id_of(at);
        job.turns += 1;
        let turn = format!("{id}-{}", job.turns);
        let more = match &mut job.purpose {
            Purpose::Question { .. } => {
                let query = note_at(&chat, id);
                // Deleted: so is its answer.
                let mut note: crate::tool_mentions::Note =
                    self.get(&query).await?.ok_or(Halt::Drop)?;
                if let NoteKind::Query { state, .. } = &mut note.kind {
                    *state = QueryState::Answered;
                }
                let query_id = id.to_owned();
                let answer = self.note(
                    &job.tool,
                    NoteKind::Answer {
                        text,
                        query: query_id,
                    },
                );
                let mut ops = vec![put_again(&query, &note), to_draw(&chat, id)];
                ops.extend(put_note(&chat, &turn, &answer));
                self.save_said(at, job, ops).await?;
                self.draw(&chat, id).await;
                self.draw(&chat, &turn).await;
                self.say_answered(&job.tool, &chat).await;
                return Ok(());
            }
            Purpose::Mention { sender, prefix, .. } => {
                let text = auto_reply(prefix, Ok(Some(text))).map_err(Halt::Say)?;
                let reply = Reply {
                    item: job.item.clone(),
                    tool: job.tool.clone(),
                    sender: sender.clone(),
                    text,
                    at: (self.now)(),
                };
                let to = reply_at(at.owner.clone(), &turn);
                let ops = vec![put(to.owner.clone(), to.key.clone(), &reply)];
                self.save_said(at, job, ops).await?;
                self.send_reply(&to, &reply).await;
                return Ok(());
            }
            Purpose::Forward { answer, .. } => {
                *answer = Some(whole);
                Vec::new()
            }
        };
        self.save(at, Some(job), more).await?;
        self.place(at, job).await
    }

    /// Saves a job whose answer is in `ops`: with nothing more to come, it is
    /// over.
    async fn save_said(&self, at: &RecordRef, job: &Job, ops: Vec<Op>) -> Result<(), Halt> {
        let left = (!matches!(job.stage, Stage::Said)).then_some(job);
        self.save(at, left, ops).await
    }

    /// Puts the answer to forwarded messages in the message box while that is
    /// empty or holds what this put there, else in a bubble. It is never sent.
    async fn place(&self, at: &RecordRef, job: &mut Job) -> Result<(), Halt> {
        let said = matches!(job.stage, Stage::Said);
        let Purpose::Forward {
            answer,
            placed,
            bubble,
            ..
        } = &mut job.purpose
        else {
            return Ok(());
        };
        let Some(text) = answer.take() else {
            return Ok(());
        };
        let chat = chat_of(at).ok_or(Halt::Drop)?;
        let mut more = Vec::new();
        let shown = format!("{}-1", self.id_of(at));
        if !*bubble {
            let mut expect = vec![String::new()];
            expect.extend(placed.take());
            // An instance may have ended right after it was put there.
            expect.push(text.clone());
            let set = self.call::<()>(HostCall::ComposerCompareAndSet(CompareAndSet {
                chat: chat.clone(),
                text: text.clone(),
                expect,
                how: None,
                cause: None,
            }));
            match set.await {
                Ok(()) => *placed = Some(text.clone()),
                Err(error) => {
                    self.log("the message box", &error);
                    *bubble = true;
                }
            }
        }
        let in_bubble = *bubble;
        if in_bubble {
            let query = String::new();
            let note = self.note(&job.tool, NoteKind::Answer { text, query });
            more.extend(put_note(&chat, &shown, &note));
        }
        self.save(at, (!said).then_some(&*job), more).await?;
        if in_bubble {
            self.draw(&chat, &shown).await;
            self.say_answered(&job.tool, &chat).await;
        } else {
            let drafted = texts::drafted(&job.tool);
            self.toast(drafted, Tone::Neutral, None).await;
        }
        Ok(())
    }

    /// Not said while the chat is on screen.
    async fn say_answered(&self, tool: &str, chat: &parlo_plugin_types::ChatRef) {
        let text = texts::answered_in(tool, &self.chat_name(chat).await);
        self.toast(text, Tone::Neutral, Some(chat)).await;
    }

    /// Ends a job without an answer: the tool took it and gave none, or
    /// failed.
    pub(super) async fn finish(
        &self,
        at: &RecordRef,
        job: &Job,
        result: Answered,
    ) -> Result<(), Halt> {
        let chat = chat_of(at).ok_or(Halt::Drop)?;
        let id = self.id_of(at);
        match &job.purpose {
            Purpose::Question { .. } => self.end_question(at, id, query_state(&result)).await,
            Purpose::Mention { sender, .. } => {
                let reason = result.err().unwrap_or_else(|| texts::NO_ANSWER.into());
                let sender = sender.clone();
                let note = self.note(&job.tool, NoteKind::AutoFailed { sender, reason });
                self.save(at, None, put_note(&chat, id, &note).into())
                    .await?;
                self.draw(&chat, id).await;
                Ok(())
            }
            Purpose::Forward { .. } => {
                let (text, tone) = match result {
                    Err(reason) => (reason, Tone::Danger),
                    Ok(_) => (texts::sent(&job.tool), Tone::Neutral),
                };
                // An instance that ends here says it again, or that it cannot
                // tell: never nothing.
                self.toast(text, tone, None).await;
                self.save(at, None, Vec::new()).await
            }
        }
    }

    async fn end_question(&self, at: &RecordRef, id: &str, ended: QueryState) -> Result<(), Halt> {
        let chat = chat_of(at).ok_or(Halt::Drop)?;
        let query = note_at(&chat, id);
        let mut note: crate::tool_mentions::Note = self.get(&query).await?.ok_or(Halt::Drop)?;
        if let NoteKind::Query { state, .. } = &mut note.kind {
            *state = ended;
        }
        let ops = vec![put_again(&query, &note), to_draw(&chat, id)];
        self.save(at, None, ops).await?;
        self.draw(&chat, id).await;
        Ok(())
    }
}

/// The words of the newest transcript whose writer read it, when it says
/// something.
fn newest_transcript(page: SharedPage) -> Option<AudioTranscription> {
    let read = |state| state == Some(parlo_plugin_types::Claim::Read);
    let mut records = page.records;
    records.retain(|record| read(record.record.state));
    records.sort_by_key(|record| std::cmp::Reverse(record.at));
    records.into_iter().find_map(|record| {
        let words: SharedTranscript = serde_json::from_value::<Value>(record.record.value)
            .and_then(serde_json::from_value)
            .ok()?;
        AudioTranscription::done(&words.text)
    })
}
