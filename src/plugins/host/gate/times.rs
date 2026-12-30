//! What an account's worker does when time passes: it tells plugins that Parlo
//! started, and hands over the schedules of the account that are due.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::super::data::{lifecycle, schedules};
use super::super::super::types::{self, Schedule};
use super::super::times::REST;
use super::{Gate, On, Op};
use crate::archive::Archive;

impl Gate {
    /// The account's chats are known, or a plugin's code is ready.
    pub(super) fn wake_times(&self, archive: &Archive) {
        self.tell_started();
        self.give_schedules(archive);
    }

    /// Those that are on when the archive opens hear of it, each once its code
    /// is ready. One that is turned on later has its `ready`.
    fn tell_started(&self) {
        let Some(on) = &self.on else { return };
        // Until the list is read, it is not known who is on.
        if !on.link.is_ready() || on.shared.is_opening() {
            return;
        }
        let mut starting = self.untold.borrow_mut();
        if on.shared.is_launch_of(&on.account) {
            starting.extend(on.shared.all_live().iter().map(|live| live.id.clone()));
        }
        starting.retain(|plugin| {
            on.shared
                .live(plugin)
                .is_some_and(|live| !on.shared.tell_started(&live, &on.account))
        });
    }

    pub(super) fn give_schedules(&self, archive: &Archive) {
        let Some(on) = &self.on else { return };
        if !on.link.is_ready() {
            return;
        }
        if archive.in_batch() {
            return self.set_alarm(on, REST);
        }
        let connection = archive.plugin_data();
        let now = on.shared.now_ms();
        // Not before `app.started`.
        let may = |plugin: &str| {
            !self.untold.borrow().contains(plugin)
                && on.shared.takes_schedules(plugin, Some(&on.account))
        };
        let began = lifecycle::began();
        let given = {
            let mut schedules = self.schedules.borrow_mut();
            schedules
                .due(connection, now, on.shared.engine.chats(), may)
                .and_then(|due| Ok((due, schedules.pause(connection, now, may)?)))
        };
        let (due, wait) = match given {
            Ok(given) => given,
            Err(error) => {
                log::warn!("could not read the schedules of an account: {error}");
                return self.set_alarm(on, Duration::from_secs(60));
            }
        };
        for one in due {
            let link = Arc::clone(&on.link);
            let seq = one.seq;
            on.shared
                .give_schedule(&one, Some(&on.account), Some(began), move |over| {
                    link.send(Op::ScheduleOver { seq, over });
                });
        }
        if let Some(wait) = wait {
            self.set_alarm(on, wait.max(REST));
        }
    }

    pub(super) fn schedule_over(&self, archive: &Archive, seq: i64, over: bool) {
        let mut schedules = self.schedules.borrow_mut();
        if over {
            schedules.ended(archive.plugin_data(), seq);
        } else {
            schedules.interrupted(seq);
        }
        drop(schedules);
        if let Some(on) = &self.on {
            self.set_alarm(on, REST);
        }
    }

    pub(super) fn set_schedule(
        &self,
        archive: &Archive,
        plugin: &str,
        schedule: &Schedule,
    ) -> Result<(), types::Error> {
        let Schedule { key, at, .. } = schedule;
        schedules::set(archive.plugin_data(), true, plugin, key, *at)?;
        self.give_schedules(archive);
        Ok(())
    }

    /// Comes back after this long, unless that is about to happen anyway.
    fn set_alarm(&self, on: &On, wait: Duration) {
        let now = Instant::now();
        let at = now + wait;
        if self.alarm.get().is_some_and(|set| set > now && set <= at) {
            return;
        }
        self.alarm.set(Some(at));
        // A story has no runtime here, and moves the clock itself.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let link = Arc::clone(&on.link);
            runtime.spawn(async move {
                tokio::time::sleep(wait).await;
                link.send(Op::Schedules);
            });
        }
    }
}
