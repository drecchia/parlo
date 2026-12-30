//! The requests to the models, and what they cost.

use std::rc::Rc;

use futures_channel::oneshot;
use parlo_plugin_types::{
    ChatOptions, ChatRequest, Completion, Error, Keep, Label, Owner, Reasoning, Role, Sleep, Tone,
    Turn, draft,
};

use super::{Core, EVERY, app, band, put};
use crate::host::HostCall;
use crate::i18n::{error_label, label};
use crate::provider::{llm_error, resolve, test};
use crate::{Admit, Answer, Ended, Job, Limit, Model, PAUSE, RATE_LIMITED, Reply, Usage, run, ui};

pub(super) const USAGE: &str = "usage";

/// What was spent and is not in the record yet.
#[derive(Default)]
pub(super) struct Spending {
    unsaved: Usage,
    /// The counters go back to zero before it.
    reset: bool,
    /// One task at a time writes the record.
    saving: bool,
}

struct Provider<'a> {
    core: &'a Core,
    id: &'a str,
}

impl Model for Provider<'_> {
    async fn ask(
        &self,
        model: &str,
        system: &str,
        user: &str,
        limit: Limit,
    ) -> Result<Reply, String> {
        let turn = |role, content: &str| Turn {
            role,
            content: content.to_owned(),
        };
        let request = ChatRequest {
            provider: self.id.to_owned(),
            model: model.to_owned(),
            messages: vec![turn(Role::System, system), turn(Role::User, user)],
            options: ChatOptions {
                max_tokens: Some(limit.max_tokens()),
                temperature: Some(0.0),
                timeout_ms: u64::try_from(limit.timeout().as_millis()).ok(),
                reasoning: (!limit.reasons()).then_some(Reasoning::None),
            },
        };
        let answer: Result<Completion, Error> = self.core.call(HostCall::LlmChat(request)).await;
        match answer {
            Ok(Completion { text, tokens }) => Ok(Reply { text, tokens }),
            Err(error) => {
                self.core.log("a model request failed", &error);
                Err(llm_error(&error))
            }
        }
    }
}

impl Core {
    /// What the models answer, or `None` when the job was dropped from a full
    /// queue.
    pub(super) async fn ask(
        self: &Rc<Self>,
        account: &str,
        job: Job,
    ) -> Option<Result<Answer, String>> {
        let (sender, answer) = oneshot::channel();
        self.asking.borrow_mut().insert(job.id, sender);
        let (admitted, dropped) = {
            let mut accounts = self.accounts.borrow_mut();
            let jobs = accounts.entry(account.to_owned()).or_default();
            (jobs.admit(job), jobs.take_dropped())
        };
        match admitted {
            Admit::Start(job) => self.request(account, job),
            Admit::Wait => {}
            Admit::Refuse(job) => self.answered(&job, Err(RATE_LIMITED.to_owned())),
        }
        for job in dropped {
            // Whoever waits for it hears that nobody will answer.
            self.asking.borrow_mut().remove(&job.id);
        }
        answer.await.ok()
    }

    fn answered(&self, job: &Job, result: Result<Answer, String>) {
        let waiting = self.asking.borrow_mut().remove(&job.id);
        if let Some(waiting) = waiting {
            let _ = waiting.send(result);
        }
    }

    fn follow(self: &Rc<Self>, account: &str, ended: Ended, result: &Result<Answer, String>) {
        for job in ended.answered {
            self.answered(&job, result.clone());
        }
        for job in ended.refused {
            self.answered(&job, Err(RATE_LIMITED.to_owned()));
        }
        for job in ended.start {
            self.request(account, job);
        }
    }

    fn request(self: &Rc<Self>, account: &str, job: Job) {
        let (core, account) = (Rc::clone(self), account.to_owned());
        Rc::clone(self).spawn(async move {
            let (result, usage) = match resolve(&job.config) {
                Ok(id) => {
                    let provider = Provider { core: &core, id };
                    run(
                        &provider,
                        &job.config,
                        &job.text,
                        &job.target,
                        job.mode.classifies(),
                    )
                    .await
                }
                Err(error) => (Err(error), Usage::default()),
            };
            core.count(usage);
            let limited = result.as_ref().is_err_and(|error| error == RATE_LIMITED);
            let ended = core.jobs(&account, |jobs| jobs.finished(job, &result));
            core.follow(&account, ended, &result);
            if limited {
                let ms = u64::try_from(PAUSE.as_millis()).unwrap_or(u64::MAX);
                let pause = core.call(HostCall::Sleep(Sleep { ms }));
                let _: Option<()> = core.logged("a pause", pause).await;
                let ended = core.jobs(&account, crate::Jobs::resume);
                core.follow(&account, ended, &Err(RATE_LIMITED.to_owned()));
            }
        });
    }

    fn jobs<T>(&self, account: &str, work: impl FnOnce(&mut crate::Jobs) -> T) -> T {
        let mut accounts = self.accounts.borrow_mut();
        work(accounts.entry(account.to_owned()).or_default())
    }

    fn count(self: &Rc<Self>, usage: Usage) {
        if usage.calls == 0 {
            return;
        }
        self.note(format!(
            "{} model request(s), {} tokens",
            usage.calls, usage.tokens
        ));
        self.spending.borrow_mut().unsaved.add(usage);
        self.save_usage();
    }

    pub(super) fn reset_usage(self: &Rc<Self>) {
        {
            let mut spending = self.spending.borrow_mut();
            spending.reset = true;
            spending.unsaved = Usage::default();
        }
        self.save_usage();
    }

    fn save_usage(self: &Rc<Self>) {
        if std::mem::replace(&mut self.spending.borrow_mut().saving, true) {
            return;
        }
        let core = Rc::clone(self);
        Rc::clone(self).spawn(async move {
            while let Some((reset, spent)) = core.unsaved() {
                let _ = core
                    .logged("the usage", core.write_usage(reset, spent))
                    .await;
            }
        });
    }

    /// What is to be written, or the end of the writing.
    fn unsaved(&self) -> Option<(bool, Usage)> {
        let mut spending = self.spending.borrow_mut();
        let reset = std::mem::take(&mut spending.reset);
        let spent = std::mem::take(&mut spending.unsaved);
        spending.saving = reset || spent != Usage::default();
        spending.saving.then_some((reset, spent))
    }

    async fn write_usage(&self, reset: bool, spent: Usage) -> Result<(), Error> {
        let mut usage = if reset {
            Usage::default()
        } else {
            self.get(app(USAGE)).await?.unwrap_or_default()
        };
        usage.add(spent);
        self.batch(vec![put(Owner::default(), USAGE, &usage)])
            .await?;
        self.draw_usage(Some(usage)).await
    }

    /// The counters and the connection test, in Settings.
    pub(super) async fn draw_usage(&self, usage: Option<Usage>) -> Result<(), Error> {
        let usage = match usage {
            Some(usage) => usage,
            None => self.get(app(USAGE)).await?.unwrap_or_default(),
        };
        let tree = band(ui::usage(usage));
        self.set_tree(draft::SETTINGS_BAND, EVERY, tree, Keep::Stored)
            .await
    }

    /// "Test connection".
    pub(super) async fn test(self: Rc<Self>) {
        let result = match self.config().await {
            Ok(config) => match resolve(&config) {
                Ok(id) => {
                    self.toast("Testing the connection…".into(), Tone::Neutral)
                        .await;
                    let provider = Provider { core: &self, id };
                    let (result, usage) = test(&provider, &config).await;
                    self.count(usage);
                    result.map_err(|error| failed(error_label(&error)))
                }
                Err(error) => Err(error_label(&error)),
            },
            Err(error) => Err(failed(error_label(&llm_error(&error)))),
        };
        match result {
            Ok(()) => {
                let works = "Translation works: the endpoint and both models answered";
                self.toast(works.into(), Tone::Success).await;
            }
            Err(why) => self.toast(why, Tone::Danger).await,
        }
    }
}

fn failed(why: Label) -> Label {
    label(
        "{head}: {tail}",
        [
            ("head", Label::from("Translation test failed").into()),
            ("tail", why.into()),
        ],
    )
}
