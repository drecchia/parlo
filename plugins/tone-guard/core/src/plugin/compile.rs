//! Compiling scenarios, once however many sends wait for the same one.

use std::future::poll_fn;
use std::task::Poll;

use parlo_plugin_types::{ChatOptions, ChatRequest, Completion, Label, Op, Role, Turn};

use super::*;
use crate::{Ask, Compiled, Target, compile_request, compiled};

/// A scenario being compiled: the account's when it is a chat's own.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Job {
    account: Option<String>,
    source: String,
}

impl Job {
    pub fn of(standing: &Standing, chat: Option<&ChatRef>) -> Self {
        Self {
            account: chat
                .filter(|_| standing.own.is_some())
                .map(|chat| chat.account.clone()),
            source: standing.source(),
        }
    }
}

/// Ends the job also when the work is dropped, so that whoever waits looks
/// again.
struct Running<'a> {
    jobs: &'a RefCell<HashMap<Job, Vec<Waker>>>,
    job: Job,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let waiting = self.jobs.borrow_mut().remove(&self.job);
        for waker in waiting.into_iter().flatten() {
            waker.wake();
        }
    }
}

impl<H: Host> Plugin<H> {
    pub(super) async fn compile_missing(&self, chat: Option<&ChatRef>) -> Result<(), Error> {
        self.compile_in_force(None).await?;
        match chat {
            Some(_) => self.compile_in_force(chat).await,
            None => Ok(()),
        }
    }

    /// The global scenario, or the chat's own, until nothing is left to try:
    /// it may change while it compiles.
    async fn compile_in_force(&self, chat: Option<&ChatRef>) -> Result<(), Error> {
        loop {
            let standing = self.standing(chat).await?;
            if !standing.to_compile() || (chat.is_some() && standing.own.is_none()) {
                return Ok(());
            }
            self.compile(&standing, chat).await?;
        }
    }

    pub(super) async fn compile_all(&self) -> Result<(), Error> {
        self.compile_in_force(None).await?;
        for (chat, _) in self.kept(None).await? {
            // One chat that is gone does not stop the others.
            if let Err(error) = self.compile_in_force(Some(&chat)).await {
                self.host.log(&format!("a chat's scenario: {}", error.code));
            }
        }
        Ok(())
    }

    /// Draws the chats with a scenario of their own again: what an older version
    /// drew may depend on a setting that is gone.
    pub(super) async fn redraw_chats(&self) {
        let drawn = async {
            for (chat, _) in self.kept(None).await? {
                if let Err(error) = self.draw_chat(&chat).await {
                    self.host.log(&format!("a chat: {}", error.code));
                }
            }
            Ok::<_, Error>(())
        };
        if let Err(error) = drawn.await {
            self.host.log(&format!("the chats: {}", error.code));
        }
    }

    /// Compiles the scenario in force, or waits for whoever does. Look again
    /// afterwards: questions, or a failure, are in the records then.
    pub(super) async fn compile(
        &self,
        standing: &Standing,
        chat: Option<&ChatRef>,
    ) -> Result<(), Error> {
        let job = Job::of(standing, chat);
        if self.compiling.borrow().contains_key(&job) {
            self.ended(&job).await;
            return Ok(());
        }
        self.compiling.borrow_mut().insert(job.clone(), Vec::new());
        let running = Running {
            jobs: &self.compiling,
            job,
        };
        let own = chat.filter(|_| standing.own.is_some());
        self.draw(own).await;
        let made = self.questions(standing, own).await;
        let filed = match made {
            Err(error) if error.code == code::CANCELLED => Err(error),
            made => {
                let made = made
                    .map_err(|error| host_error(&error))
                    .and_then(|made| made);
                self.host.log(match made {
                    Ok(_) => "a scenario was compiled",
                    Err(_) => "a scenario did not compile",
                });
                let said = made.as_ref().map(drop).map_err(Clone::clone);
                let filed = match own {
                    Some(chat) => self.file_own(standing, chat, made).await,
                    None => self.file_global(standing, made).await,
                };
                if matches!(filed, Ok(true)) {
                    self.say_compiled(own.is_some(), said).await;
                }
                filed.map(drop)
            }
        };
        drop(running);
        self.draw(own).await;
        filed
    }

    async fn ended(&self, job: &Job) {
        poll_fn(|context| match self.compiling.borrow_mut().get_mut(job) {
            Some(waiting) => {
                waiting.push(context.waker().clone());
                Poll::Pending
            }
            None => Poll::Ready(()),
        })
        .await;
    }

    /// A tree that cannot be shown does not stop a compilation.
    async fn draw(&self, chat: Option<&ChatRef>) {
        let drawn = match chat {
            Some(chat) => self.draw_chat(chat).await,
            None => self.draw_global().await,
        };
        if let Err(error) = drawn {
            self.host.log(&format!("drawing: {}", error.code));
        }
    }

    /// Those another chat has for the same scenario, else a model's.
    async fn questions(
        &self,
        standing: &Standing,
        own: Option<&ChatRef>,
    ) -> Result<Result<Compiled, String>, Error> {
        if let Some(chat) = own {
            let kept = self.kept(Some(&chat.account)).await?;
            let known = kept.iter().filter_map(|(_, kept)| kept.compiled.as_ref());
            if let Some(made) = scenario::cached(&standing.settings, known, &standing.source()) {
                return Ok(Ok(made));
            }
        }
        self.ask_for_questions(standing).await
    }

    /// The outer error is the host's, the inner one what the model answered.
    async fn ask_for_questions(
        &self,
        standing: &Standing,
    ) -> Result<Result<Compiled, String>, Error> {
        let ask = match compile_request(standing.scenario()) {
            Ok(ask) => ask,
            Err(error) => return Ok(Err(error)),
        };
        let reply = match self.ask(&standing.settings.preparer(), ask).await? {
            Ok(reply) => reply,
            Err(error) => return Ok(Err(error)),
        };
        Ok(compiled(&reply).map(|questions| Compiled {
            questions,
            scenario: standing.scenario().to_owned(),
            model: standing.settings.classifier_model(),
            source: standing.source(),
            at: self.host.now(),
        }))
    }

    /// Asks a chat model. The inner error is a provider not chosen.
    pub(super) async fn ask(
        &self,
        target: &Target,
        ask: Ask,
    ) -> Result<Result<String, String>, Error> {
        let provider = match &target.provider {
            Ok(provider) => provider.clone(),
            Err(error) => return Ok(Err((*error).to_owned())),
        };
        let turn = |role, content| Turn { role, content };
        let request = ChatRequest {
            provider,
            model: target.model.clone(),
            messages: vec![turn(Role::System, ask.system), turn(Role::User, ask.user)],
            options: ChatOptions {
                max_tokens: Some(ask.purpose.max_tokens()),
                temperature: Some(0.0),
                timeout_ms: Some(u64::from(ask.purpose.timeout_secs()) * 1000),
                reasoning: None,
            },
        };
        let answer = self.host.call(HostCall::LlmChat(request)).await?;
        let answer: Completion = serde_json::from_value(answer).map_err(|_| unreadable())?;
        Ok(Ok(answer.text))
    }

    /// False when the scenario or the classifier changed meanwhile: what was
    /// made is for an older one.
    async fn file_global(
        &self,
        before: &Standing,
        made: Result<Compiled, String>,
    ) -> Result<bool, Error> {
        let mut now = self.settings(None).await?;
        let source = before.source();
        if now.source() != source {
            return Ok(false);
        }
        let failed = records::of_app(records::FAILED);
        let ops = match made {
            Ok(compiled) => {
                now.file_compiled(compiled);
                let in_use = InUse {
                    compiled: now.compiled,
                    threshold_model: now.threshold_model,
                };
                vec![
                    put(records::of_app(records::IN_USE), in_use),
                    Op::Delete(failed),
                ]
            }
            Err(error) => vec![put(failed, Failure { source, error })],
        };
        self.write(ops).await?;
        Ok(true)
    }

    async fn file_own(
        &self,
        before: &Standing,
        chat: &ChatRef,
        made: Result<Compiled, String>,
    ) -> Result<bool, Error> {
        let now = self.standing(Some(chat)).await?;
        let source = before.source();
        let Some(own) = now.own.filter(|own| own.source(&now.settings) == source) else {
            return Ok(false);
        };
        let kept = match made {
            Ok(compiled) => Kept {
                compiled: Some(compiled),
                failed: None,
            },
            Err(error) => Kept {
                compiled: own.compiled,
                failed: Some(Failure { source, error }),
            },
        };
        self.write(vec![put(records::of_chat(chat), kept)]).await?;
        Ok(true)
    }

    async fn say_compiled(&self, own: bool, made: Result<(), String>) {
        let (done, failed) = if own {
            (
                "This chat's scenario was compiled",
                "Could not compile this chat's scenario",
            )
        } else {
            (
                "Tone guard questions compiled",
                "Could not compile the tone guard questions",
            )
        };
        match made {
            Ok(()) => self.toast(done.into(), Tone::Success).await,
            Err(error) => {
                let text = Label::with(
                    "{context}: {cause}",
                    [
                        ("context", Label::from(failed).into()),
                        ("cause", error_text(&error).into()),
                    ],
                );
                self.toast(text, Tone::Danger).await;
            }
        }
    }
}
