//! Parlo (fork): the tone guard ([`crate::tone_guard`]) on the account's
//! runtime: the held texts in the archive, and the models asked on blocking
//! tasks, where the keyring is read too. Logs name outcomes only, never a
//! text, a reason, a prompt or a key.

use super::*;
use crate::tone_guard::{self as tg, provider::Endpoint};

impl Worker {
    pub(super) fn tone_guard_command(&mut self, command: tg::Command) {
        match command {
            tg::Command::Load => {
                let held = self.archive.tone_guard_held().unwrap_or_else(|error| {
                    log::warn!("tone guard: could not read the held texts: {error}");
                    Vec::new()
                });
                let scenarios = self.archive.tone_guard_scenarios().unwrap_or_else(|error| {
                    log::warn!("tone guard: could not read the chat scenarios: {error}");
                    Vec::new()
                });
                self.emit(Event::ToneGuard(tg::Event::Loaded { held, scenarios }));
            }
            tg::Command::StoreScenario { chat, scenario } => {
                if let Err(error) = self
                    .archive
                    .store_tone_guard_scenario(&chat, scenario.as_ref())
                {
                    log::warn!("tone guard: could not keep a chat scenario: {error}");
                }
            }
            tg::Command::Classify {
                held,
                target,
                compiled,
                threshold,
            } => {
                if let Err(error) = self.archive.hold_tone_guard(&held) {
                    log::warn!("tone guard: could not keep a held text: {error}");
                }
                let id = held.id;
                let (text, mentions) = (held.text, held.mentions);
                let stopped = tg::Event::Verdict {
                    id: id.clone(),
                    result: Err(tg::STOPPED.to_owned()),
                };
                self.ask(stopped, move || {
                    let result = Endpoint::of(&target).and_then(|endpoint| {
                        tg::classify(
                            &endpoint,
                            &target.model,
                            &compiled,
                            threshold,
                            &text,
                            &mentions,
                        )
                    });
                    match &result {
                        Ok(tg::Verdict::Approved) => log::info!("tone guard: approved"),
                        Ok(tg::Verdict::Rejected(_)) => log::info!("tone guard: rejected"),
                        Err(_) => log::warn!("tone guard: the classifier gave no verdict"),
                    }
                    tg::Event::Verdict { id, result }
                });
            }
            tg::Command::Hold(held) => {
                if let Err(error) = self.archive.hold_tone_guard(&held) {
                    log::warn!("tone guard: could not keep a held text: {error}");
                }
            }
            tg::Command::Block { id, reason } => {
                if let Err(error) = self.archive.block_tone_guard(&id, reason.as_deref()) {
                    log::warn!("tone guard: could not mark a text blocked: {error}");
                }
            }
            tg::Command::Forget(id) => {
                if let Err(error) = self.archive.forget_tone_guard(&id) {
                    log::warn!("tone guard: could not drop a held text: {error}");
                }
            }
            tg::Command::ForgetChat(chat) => {
                if let Err(error) = self.archive.forget_tone_guard_chat(Some(&chat)) {
                    log::warn!("tone guard: could not drop a chat's held texts: {error}");
                }
            }
            tg::Command::ForgetAll => {
                if let Err(error) = self.archive.forget_tone_guard_chat(None) {
                    log::warn!("tone guard: could not drop the held texts: {error}");
                }
                if let Err(error) = self.archive.forget_tone_guard_scenarios() {
                    log::warn!("tone guard: could not drop the chat scenarios: {error}");
                }
            }
            tg::Command::Rewrite {
                id,
                text,
                mentions,
                reason,
                rules,
                target,
            } => {
                let stopped = tg::Event::Rewritten {
                    id: id.clone(),
                    result: Err(tg::STOPPED.to_owned()),
                };
                self.ask(stopped, move || {
                    let result = Endpoint::of(&target).and_then(|endpoint| {
                        tg::rewrite(
                            &endpoint,
                            &target.model,
                            &rules,
                            reason.as_deref(),
                            &text,
                            &mentions,
                        )
                    });
                    if result.is_err() {
                        log::warn!("tone guard: a rewrite failed");
                    }
                    tg::Event::Rewritten { id, result }
                });
            }
            tg::Command::Compile {
                scope,
                scenario,
                classifier,
                source,
                target,
            } => {
                let stopped = tg::Event::Compiled {
                    scope: scope.clone(),
                    source: source.clone(),
                    scenario: scenario.clone(),
                    classifier: classifier.clone(),
                    result: Err(tg::STOPPED.to_owned()),
                };
                self.ask(stopped, move || {
                    let result = Endpoint::of(&target)
                        .and_then(|endpoint| tg::compile(&endpoint, &target.model, &scenario));
                    match &result {
                        Ok(_) => log::info!("tone guard: the classifier's questions were compiled"),
                        Err(_) => {
                            log::warn!("tone guard: compiling the classifier's questions failed")
                        }
                    }
                    tg::Event::Compiled {
                        scope,
                        source,
                        scenario,
                        classifier,
                        result,
                    }
                });
            }
            tg::Command::SetKey { kind, origin, key } => self.ask(
                tg::Event::KeySaved(kind, Err(tg::STOPPED.to_owned())),
                move || {
                    let result = tg::provider::set_api_key(kind, &origin, &key.0)
                        .map(|()| !key.0.trim().is_empty())
                        .map_err(|error| format!("{error:#}"));
                    tg::Event::KeySaved(kind, result)
                },
            ),
            tg::Command::CheckKey(kind) => {
                if !tg::provider::claim_key_check(kind) {
                    return;
                }
                let waker = self.waker.clone();
                tokio::task::spawn_blocking(move || {
                    tg::provider::check_key(kind);
                    waker.wake();
                });
            }
        }
    }

    /// Runs `work` on a blocking task and hands its event to the window. A
    /// panic there still answers, with `stopped`, so nothing waits forever.
    fn ask(&self, stopped: tg::Event, work: impl FnOnce() -> tg::Event + Send + 'static) {
        let events = self.events.clone();
        let waker = self.waker.clone();
        tokio::task::spawn_blocking(move || {
            let event = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                .unwrap_or_else(|_| {
                    log::warn!("tone guard: a request stopped unexpectedly");
                    stopped
                });
            let _ = events.send(Event::ToneGuard(event));
            waker.wake();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = super::super::receipt_tests::PEER;

    #[test]
    fn held_texts_are_kept_blocked_forgotten_and_loaded() {
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        worker.archive.ensure_chat(CHAT, "Fixture").unwrap();
        let held = tg::Held {
            id: "x".into(),
            chat: CHAT.into(),
            text: "t".into(),
            quoting: None,
            mentions: Vec::new(),
            editing: None,
            preview: None,
            status: tg::Status::Checking,
            at: 1,
            scenario: None,
        };
        worker.archive.hold_tone_guard(&held).unwrap();
        worker.tone_guard_command(tg::Command::Block {
            id: "x".into(),
            reason: Some("r".into()),
        });
        worker.tone_guard_command(tg::Command::Load);
        let loaded = events
            .try_iter()
            .find_map(|event| match event {
                Event::ToneGuard(tg::Event::Loaded { held, .. }) => Some(held),
                _ => None,
            })
            .expect("loaded");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].status, tg::Status::Blocked(Some("r".into())));
        worker.tone_guard_command(tg::Command::Forget("x".into()));
        assert!(worker.archive.tone_guard_held().unwrap().is_empty());
        worker.archive.hold_tone_guard(&held).unwrap();
        worker.tone_guard_command(tg::Command::ForgetChat(held.chat.clone()));
        assert!(worker.archive.tone_guard_held().unwrap().is_empty());
    }

    #[test]
    fn chat_scenarios_are_stored_loaded_and_forgotten_on_unlinking() {
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        worker.archive.ensure_chat(CHAT, "Fixture").unwrap();
        let scenario = tg::ChatScenario {
            text: "casual".into(),
            compiled: None,
        };
        worker.tone_guard_command(tg::Command::StoreScenario {
            chat: CHAT.into(),
            scenario: Some(scenario.clone()),
        });
        worker.tone_guard_command(tg::Command::Load);
        let loaded = events
            .try_iter()
            .find_map(|event| match event {
                Event::ToneGuard(tg::Event::Loaded { scenarios, .. }) => Some(scenarios),
                _ => None,
            })
            .expect("loaded");
        assert_eq!(loaded, vec![(CHAT.to_owned(), scenario)]);
        worker.tone_guard_command(tg::Command::ForgetAll);
        assert!(worker.archive.tone_guard_scenarios().unwrap().is_empty());
    }
}
