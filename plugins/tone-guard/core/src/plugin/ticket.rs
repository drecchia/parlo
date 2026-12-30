//! One held send: its check, why it is held, and its rewrite.

use parlo_plugin_types::{Post, PostOptions, Posted, Restore, Ticket};

use super::*;
use crate::records::Held;
use crate::report::Report;
use crate::scenario::Readiness;
use crate::view::Rewrite;
use crate::{
    Compiled, DECIDE_TIMEOUT_SECS, DECISIONS_PATH, Verdict, classified, classify_request, explain,
    rewrite_request, rewritten,
};

impl<H: Host> Plugin<H> {
    pub(super) async fn check(&self, hook: &Hook) -> Result<Findings, Error> {
        let ticket = hook.at();
        loop {
            let standing = self.standing(Some(&hook.chat)).await?;
            let settings = &standing.settings;
            if !(settings.enabled && settings.guarded) {
                return Ok(Findings::default());
            }
            let ready =
                scenario::readiness(settings, standing.own.as_ref(), standing.failed.as_ref());
            let (own, compiled) = match ready {
                Readiness::Check { own, compiled } => (own, compiled),
                Readiness::Wait => {
                    if let Err(error) = self.compile(&standing, Some(&hook.chat)).await {
                        if error.code == code::CANCELLED {
                            return Err(error);
                        }
                        return self.unjudged(settings, &ticket, host_error(&error)).await;
                    }
                    continue;
                }
                Readiness::Unjudged(error) => {
                    return self.unjudged(settings, &ticket, error).await;
                }
                Readiness::Inactive => return Ok(Findings::default()),
            };
            let verdict = match self.classify(settings, compiled, hook).await {
                Err(error) if error.code == code::CANCELLED => return Err(error),
                Err(error) => Err(host_error(&error)),
                Ok(verdict) => verdict,
            };
            self.host.log(match &verdict {
                Ok(Verdict::Approved) => "approved",
                Ok(Verdict::Rejected(_)) => "rejected",
                Err(_) => "the classifier gave no verdict",
            });
            return match verdict {
                Err(error) => self.unjudged(settings, &ticket, error).await,
                Ok(verdict) => {
                    if let Verdict::Rejected(report) = &verdict {
                        let held = Held {
                            reason: Some(report.encode()),
                            scenario: own.map(str::to_owned),
                            error: None,
                            questions: Some(compiled.questions.clone()),
                        };
                        self.explain_hold(settings, &ticket, held).await;
                    }
                    findings::outcome(settings, Ok(verdict))
                }
            };
        }
    }

    /// The outer error is the host's, the inner one what the classifier
    /// answered.
    async fn classify(
        &self,
        settings: &Settings,
        compiled: &Compiled,
        hook: &Hook,
    ) -> Result<Result<Verdict, String>, Error> {
        let target = settings.judge(compiled);
        let provider = match target.provider {
            Ok(provider) => provider,
            Err(error) => return Ok(Err(error.to_owned())),
        };
        let body = match classify_request(&target.model, compiled, &hook.text, &hook.mentions) {
            Ok(body) => body,
            Err(error) => return Ok(Err(error)),
        };
        let post = Post {
            provider,
            path: DECISIONS_PATH.to_owned(),
            body,
            options: PostOptions {
                timeout_ms: Some(u64::from(DECIDE_TIMEOUT_SECS) * 1000),
            },
        };
        let answer = self.host.call(HostCall::LlmRequest(post)).await?;
        let Posted { body } = serde_json::from_value(answer).map_err(|_| unreadable())?;
        Ok(classified(compiled, settings.threshold(), &body))
    }

    async fn unjudged(
        &self,
        settings: &Settings,
        ticket: &TicketRef,
        error: String,
    ) -> Result<Findings, Error> {
        let answer = findings::unjudged(settings, &error);
        if answer.is_ok() {
            let held = Held {
                error: Some(error),
                ..Held::default()
            };
            self.explain_hold(settings, ticket, held).await;
        }
        answer
    }

    /// Keeps and draws why. The verdict stands without it.
    async fn explain_hold(&self, settings: &Settings, ticket: &TicketRef, held: Held) {
        let tree = view::ticket(&held, &Rewrite::None, settings.mode);
        let kept = self
            .write(vec![put(records::of_ticket(ticket, records::HELD), held)])
            .await;
        let drawn = self.set_ticket(ticket, tree).await;
        if let Err(error) = kept.and(drawn) {
            self.host
                .log(&format!("why a text is held: {}", error.code));
        }
    }

    async fn set_ticket(&self, ticket: &TicketRef, tree: Node) -> Result<(), Error> {
        let key = UiKey::Ticket(ticket.clone());
        self.set_band(draft::TICKET_BAND, key, tree, Keep::Session)
            .await
    }

    /// Draws it from the records: after a restart, or for a text held before
    /// the tone guard was a plugin. With none it is empty.
    pub(super) async fn draw_ticket(&self, ticket: &TicketRef) -> Result<(), Error> {
        let suggestion: Option<String> = self
            .get(records::of_ticket(ticket, records::REWRITE))
            .await?;
        let rewrite = if self.rewriting.borrow().contains(ticket) {
            Rewrite::Asking
        } else {
            suggestion.map_or(Rewrite::None, Rewrite::Ready)
        };
        self.draw_rewrite(ticket, &rewrite).await
    }

    async fn draw_rewrite(&self, ticket: &TicketRef, rewrite: &Rewrite) -> Result<(), Error> {
        let held: Option<Held> = self.get(records::of_ticket(ticket, records::HELD)).await?;
        let tree = match held {
            Some(held) => view::ticket(&held, rewrite, self.settings(None).await?.mode),
            None => Node::Stack {
                row: false,
                children: Vec::new(),
            },
        };
        self.set_ticket(ticket, tree).await
    }

    pub(super) async fn ticket_action(
        &self,
        ticket: &TicketRef,
        action: &str,
        cause: &str,
    ) -> Result<Option<Later>, Error> {
        let rewrite = records::of_ticket(ticket, records::REWRITE);
        match action {
            view::REWRITE => return Ok(Some(Later::Rewrite(ticket.clone()))),
            view::USE => self.use_rewrite(ticket, cause).await?,
            view::DISCARD => {
                self.write(vec![Op::Delete(rewrite)]).await?;
                self.draw_ticket(ticket).await?;
            }
            view::EDIT_SCENARIO => {
                let chat = ChatRef {
                    account: ticket.account.clone(),
                    chat: ticket.chat.clone(),
                };
                self.open_editor(&chat, cause, false).await?;
            }
            _ => return Err(unknown_action()),
        }
        Ok(None)
    }

    /// Asks for a better text and shows it. It is sent only if the user puts
    /// it in the message box and sends it, and is checked again then.
    pub(super) async fn rewrite(&self, ticket: &TicketRef) -> Result<(), Error> {
        if !self.rewriting.borrow_mut().insert(ticket.clone()) {
            return Ok(());
        }
        let asking = Asking {
            all: &self.rewriting,
            ticket,
        };
        let made = self.ask_rewrite(ticket).await;
        drop(asking);
        let rewrite = match made {
            // Sent, edited or deleted meanwhile, or never offered.
            Ok(None) => return Ok(()),
            Err(error) if matches!(error.code.as_str(), code::GONE | code::CANCELLED) => {
                return Err(error);
            }
            Ok(Some(Ok(text))) => {
                self.write(vec![put(
                    records::of_ticket(ticket, records::REWRITE),
                    &text,
                )])
                .await?;
                Rewrite::Ready(text)
            }
            Ok(Some(Err(error))) => Rewrite::Failed(error),
            Err(error) => Rewrite::Failed(host_error(&error)),
        };
        if matches!(rewrite, Rewrite::Failed(_)) {
            self.host.log("a rewrite failed");
        }
        self.draw_rewrite(ticket, &rewrite).await
    }

    /// `None` when Settings does not offer rewrites, or the text is not one
    /// of ours.
    async fn ask_rewrite(
        &self,
        ticket: &TicketRef,
    ) -> Result<Option<Result<String, String>>, Error> {
        let settings = self.settings(None).await?;
        let held: Option<Held> = self.get(records::of_ticket(ticket, records::HELD)).await?;
        let Some(held) = held.filter(|_| settings.mode == Mode::BlockAndRewrite) else {
            return Ok(None);
        };
        self.draw_rewrite(ticket, &Rewrite::Asking).await?;
        let Ticket { text, mentions, .. } = self.status(ticket).await?;
        // The scenario that judged it: the chat's own, or the global rules.
        let rules = held
            .scenario
            .as_deref()
            .unwrap_or_else(|| settings.rewrite_rules());
        let reason = held
            .reason
            .as_deref()
            .filter(|reason| Report::parse(reason).is_some())
            .map(|reason| match &held.questions {
                Some(questions) => explain(reason, questions).join("; "),
                None => crate::summary(reason),
            });
        let (ask, pairs) = match rewrite_request(rules, reason.as_deref(), &text, &mentions) {
            Ok(request) => request,
            Err(error) => return Ok(Some(Err(error))),
        };
        let reply = self.ask(&settings.rewriter(), ask).await?;
        Ok(Some(reply.and_then(|reply| rewritten(&reply, &pairs))))
    }

    async fn status(&self, ticket: &TicketRef) -> Result<Ticket, Error> {
        let call = HostCall::TicketStatus(ticket.ticket.clone());
        serde_json::from_value(self.host.call(call).await?).map_err(|_| unreadable())
    }

    /// Puts the suggestion in the message box, which ends the held send. On
    /// an error everything stays as it was.
    async fn use_rewrite(&self, ticket: &TicketRef, cause: &str) -> Result<(), Error> {
        let at = records::of_ticket(ticket, records::REWRITE);
        let Some(text) = self.get::<String>(at).await? else {
            return self.draw_ticket(ticket).await;
        };
        let mut mentions = self.status(ticket).await?.mentions;
        mentions.retain(|id| crate::mentioned(&text, id));
        let restore = Restore {
            ticket: ticket.ticket.clone(),
            text: Some(text),
            mentions: Some(mentions),
            cause: cause.to_owned(),
        };
        let Err(error) = self.host.call(HostCall::Restore(restore)).await else {
            return Ok(());
        };
        match error.code.as_str() {
            code::GONE => return Ok(()),
            code::BUSY | code::NOT_OPEN => {
                let text = "Empty the message box first to use the suggestion";
                self.toast(text.into(), Tone::Warning).await;
            }
            _ => {
                self.toast(error_text(&host_error(&error)), Tone::Danger)
                    .await
            }
        }
        Ok(())
    }
}

/// Forgets the rewrite also when the work is dropped.
struct Asking<'a> {
    all: &'a RefCell<HashSet<TicketRef>>,
    ticket: &'a TicketRef,
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.all.borrow_mut().remove(self.ticket);
    }
}
