//! What comes with time: `app.started`, and the schedules of
//! [`schedules`](super::super::data::schedules). An account's worker keeps those
//! of the account and the files' thread those of the app; both hand them to the
//! engine here.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::super::authorize::{Place, Thing};
use super::super::data::schedules::Due;
use super::super::engine::{Allowed, Reply};
use super::{Shared, gate, lock, read};

/// The soonest a schedule is looked at again: one that could not be given is
/// not tried without a rest.
pub(super) const REST: Duration = Duration::from_secs(1);

impl Shared {
    /// Unix milliseconds, for all that plugins are told or keep.
    pub(crate) fn now_ms(&self) -> i64 {
        jiff::Timestamp::now()
            .as_millisecond()
            .saturating_add(self.ahead_ms.load(Ordering::Relaxed))
    }

    /// Moves the clock on, for a story.
    pub(crate) fn pass(&self, ms: i64) {
        self.ahead_ms.fetch_add(ms, Ordering::Relaxed);
        self.look_at_schedules();
    }

    /// Something may be due now that was not, or could not be given.
    pub(super) fn look_at_schedules(&self) {
        for link in read(&self.links).values() {
            link.send(gate::Op::Schedules);
        }
        self.files.run(|files| files.give_schedules());
    }

    /// The user pressed Resume.
    pub(crate) fn resume(&self, plugin: &str) {
        self.engine.resume(plugin);
        for link in read(&self.links).values() {
            link.send(gate::Op::Resumed);
        }
        self.look_at_schedules();
    }

    /// Whether the archive of this account opened for the first time in this
    /// run.
    pub(super) fn is_launch_of(&self, account: &str) -> bool {
        lock(&self.launch).opened(account)
    }

    /// The user takes the files from the plugin's records, in every account
    /// that is open.
    pub(crate) fn drop_kept(&self, plugin: &str) {
        for link in read(&self.links).values() {
            let plugin = plugin.to_owned();
            link.send(gate::Op::DropKept { plugin });
        }
        let plugin = plugin.to_owned();
        self.files.run(move |files| files.drop_kept(&plugin));
    }

    fn place(account: Option<&str>) -> Place<'_> {
        account.map_or(Place::App, Place::Account)
    }

    /// Whether the plugin can be given a schedule.
    pub(super) fn takes_schedules(&self, plugin: &str, account: Option<&str>) -> bool {
        self.live(plugin)
            .is_some_and(|live| self.allow(&live, Thing::Own, Self::place(account)).is_ok())
            && self
                .engine
                .status(plugin)
                .is_some_and(|status| !status.due_suspended)
    }

    /// `over` gets whether the plugin is done with it. It is called on any
    /// thread, and may be at once.
    pub(super) fn give_schedule(
        self: &Arc<Self>,
        due: &Due,
        account: Option<&str>,
        began: Option<i64>,
        over: impl FnOnce(bool) + Send + 'static,
    ) {
        let reply = Reply::once(move |answer| {
            // An error the handler answers with is an answer.
            over(!answer.is_err_and(|error| Reply::is_unanswered(&error)));
        });
        let Ok(payload) = serde_json::to_value(due.payload(account)) else {
            return;
        };
        let (shared, id) = (Arc::downgrade(self), due.plugin.clone());
        let of = account.map(str::to_owned);
        let allowed: Allowed = Arc::new(move || {
            shared
                .upgrade()
                .is_some_and(|shared| shared.takes_schedules(&id, of.as_deref()))
        });
        self.engine.due(
            &due.plugin,
            due.id(account),
            account.map(str::to_owned),
            payload,
            began,
            allowed,
            due.attempt,
            reply,
        );
    }
}
