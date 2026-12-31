mod forward;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use futures_channel::oneshot;
use parlo_plugin_types::{
    Account, AccountChange, Accounts, Error, Event, ForwardConfirmed, Keep, Op, Owner, Page, Query,
    Ready, ReadyReason, Record, RecordRef, SetTree, Star, Toast, Tree, UiKey, code, draft,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::host::{HostCall, Output};
use crate::job::Job;
use crate::tasks::{Tasks, Turns};
use crate::text::{Notice, Refusal};

/// A job is a record of the app: removing one of its accounts must not take
/// away what the user is still to be told.
const JOBS: &str = "job/";
const PAGE: usize = 50;

/// One instance's memory. It may end at any moment: what must outlive it is
/// in records.
#[derive(Default)]
pub struct Plugin {
    core: Rc<Core>,
}

#[derive(Default)]
struct Core {
    tasks: Tasks,
    out: RefCell<Vec<Output>>,
    calls: RefCell<HashMap<u64, oneshot::Sender<Result<Value, Error>>>>,
    /// Numbers calls.
    last: Cell<u64>,
    /// Deliveries without a result yet.
    open: RefCell<HashSet<String>>,

    /// The jobs not over yet. Their records follow this.
    jobs: RefCell<BTreeMap<String, Job>>,
    loaded: Cell<bool>,
    loading: Turns,
    /// Held while records are written, so that the last write has the last
    /// word.
    saving: Turns,
    /// Jobs somebody goes on with, and those to look at again after that.
    working: RefCell<HashSet<String>>,
    again: RefCell<HashSet<String>>,
    /// Tickets waiting for WhatsApp's answer.
    watching: RefCell<HashSet<(String, usize)>>,
    /// The places to forward to, as they were last set.
    shown: RefCell<Option<Tree>>,
    showing: Turns,
}

impl Plugin {
    /// Takes a `ready` delivery, by its id. As for the others, its result
    /// comes as an [`Output::Done`], now or from a later [`Plugin::answer`].
    #[must_use]
    pub fn ready(&mut self, delivery: String, ready: Ready) -> Vec<Output> {
        self.deliver(delivery, |core| async move {
            // First: what comes after a start that failed goes on with the jobs.
            if ready.reason == ReadyReason::Enabled {
                core.turned_on().await?;
            }
            core.show().await?;
            core.go_on_with_all();
            Ok(())
        })
    }

    #[must_use]
    pub fn event(&mut self, delivery: String, event: Event) -> Vec<Output> {
        self.deliver(delivery, |core| async move {
            match event {
                Event::AppStarted(_) => {}
                Event::AccountChanged(changed) => {
                    if changed.change == AccountChange::Removed {
                        core.account_removed(&changed.account).await?;
                    }
                }
                Event::TicketChanged(changed) => return core.ticket_changed(changed.ticket).await,
                _ => return Ok(()),
            }
            core.go_on_with_all();
            core.show().await
        })
    }

    /// Takes a `forward.confirmed` delivery. No error accepts it.
    #[must_use]
    pub fn forward_confirmed(
        &mut self,
        delivery: String,
        confirmed: ForwardConfirmed,
    ) -> Vec<Output> {
        let id = delivery.clone();
        self.deliver(delivery, |core| core.confirmed(id, confirmed))
    }

    /// Takes the answer to a call.
    #[must_use]
    pub fn answer(&mut self, id: u64, answer: Result<Value, Error>) -> Vec<Output> {
        let waiting = self.core.calls.borrow_mut().remove(&id);
        if let Some(waiting) = waiting {
            // Whoever asked may have given up.
            let _ = waiting.send(answer);
        }
        self.core.go_on()
    }

    fn deliver<F>(&mut self, delivery: String, work: impl FnOnce(Rc<Core>) -> F) -> Vec<Output>
    where
        F: Future<Output = Result<(), Error>> + 'static,
    {
        if !self.core.open.borrow_mut().insert(delivery.clone()) {
            return Vec::new();
        }
        let core = Rc::clone(&self.core);
        let work = work(Rc::clone(&core));
        self.core.tasks.spawn(async move {
            let result = match core.load().await {
                Ok(()) => work.await,
                Err(error) => Err(error),
            };
            if let Err(error) = &result {
                core.log("a delivery failed", error);
            }
            core.open.borrow_mut().remove(&delivery);
            core.out
                .borrow_mut()
                .push(Output::Done { delivery, result });
        });
        self.core.go_on()
    }
}

impl Core {
    fn go_on(&self) -> Vec<Output> {
        self.tasks.run();
        self.out.take()
    }

    fn spawn(self: Rc<Self>, task: impl Future<Output = ()> + 'static) {
        self.tasks.spawn(task);
    }

    /// Reads the jobs an earlier instance left.
    async fn load(&self) -> Result<(), Error> {
        let _turn = self.loading.turn().await;
        if self.loaded.get() {
            return Ok(());
        }
        let mut jobs = BTreeMap::new();
        let mut after = None;
        loop {
            let page: Page = self
                .call(HostCall::StoreList(Query {
                    prefix: JOBS.to_owned(),
                    after,
                    limit: Some(PAGE),
                    ..Query::default()
                }))
                .await?;
            for record in page.records {
                match serde_json::from_value::<Job>(record.value) {
                    Ok(job) => {
                        jobs.insert(job.id.clone(), job);
                    }
                    Err(_) => self.note("a forward from another version was left alone".into()),
                }
            }
            after = page.after;
            if after.is_none() {
                break;
            }
        }
        self.jobs.replace(jobs);
        self.loaded.set(true);
        Ok(())
    }

    /// The user turned the plugin on again, so they had turned it off, or
    /// Parlo had: nothing not yet handed over goes by itself now.
    async fn turned_on(&self) -> Result<(), Error> {
        self.for_each_job(|job| job.stop(&Refusal::TurnedOff)).await
    }

    async fn account_removed(&self, account: &str) -> Result<(), Error> {
        self.for_each_job(|job| job.unlinked(account)).await
    }

    async fn for_each_job(&self, change: impl Fn(&mut Job)) -> Result<(), Error> {
        self.jobs.borrow_mut().values_mut().for_each(&change);
        let ids: Vec<String> = self.jobs.borrow().keys().cloned().collect();
        for id in ids {
            self.save(&id).await?;
        }
        Ok(())
    }

    fn go_on_with_all(self: &Rc<Self>) {
        let ids: Vec<String> = self.jobs.borrow().keys().cloned().collect();
        for id in ids {
            let core = Rc::clone(self);
            Rc::clone(self).spawn(async move { core.forward(id, false).await });
        }
    }

    /// Offers the linked accounts in the Forward dialog.
    async fn show(&self) -> Result<(), Error> {
        let _turn = self.showing.turn().await;
        let tree = Tree::Destinations(crate::destinations(&self.accounts().await?));
        if self.shown.borrow().as_ref() == Some(&tree) {
            return Ok(());
        }
        self.call::<()>(HostCall::UiSet(SetTree {
            anchor: draft::FORWARD_DESTINATION.to_owned(),
            key: UiKey::Default(Star::Star),
            tree: Some(tree.clone()),
            keep: Keep::Stored,
            at: None,
        }))
        .await?;
        self.shown.replace(Some(tree));
        Ok(())
    }

    async fn accounts(&self) -> Result<Vec<Account>, Error> {
        let answer: Accounts = self.call(HostCall::Accounts).await?;
        Ok(answer.accounts)
    }

    /// Changes a job that is not over yet, in memory.
    fn change<T>(&self, id: &str, change: impl FnOnce(&mut Job) -> T) -> Option<T> {
        self.jobs.borrow_mut().get_mut(id).map(change)
    }

    /// Writes a job as it is by then.
    async fn save(&self, id: &str) -> Result<(), Error> {
        let _turn = self.saving.turn().await;
        let Some(op) = self.change(id, |job| put(job)) else {
            return Ok(());
        };
        self.call(HostCall::StoreBatch(vec![op])).await
    }

    /// Makes the call at once, and gives back where its answer comes.
    fn ask(&self, call: HostCall) -> oneshot::Receiver<Result<Value, Error>> {
        let (sender, answer) = oneshot::channel();
        self.last.set(self.last.get() + 1);
        let id = self.last.get();
        self.calls.borrow_mut().insert(id, sender);
        self.out.borrow_mut().push(Output::Call { id, call });
        answer
    }

    async fn call<T: DeserializeOwned>(&self, call: HostCall) -> Result<T, Error> {
        read(self.ask(call)).await
    }

    fn log(&self, what: &str, error: &Error) {
        self.note(format!("{what}: {}", error.code));
    }

    fn note(&self, line: String) {
        // Nobody waits for it.
        drop(self.ask(HostCall::Log(line)));
    }

    async fn toast(&self, notice: Notice) -> Result<(), Error> {
        self.call(HostCall::UiToast(Toast {
            text: notice.text,
            tone: notice.tone,
            chat: None,
        }))
        .await
    }
}

async fn read<T: DeserializeOwned>(
    answer: oneshot::Receiver<Result<Value, Error>>,
) -> Result<T, Error> {
    let answer = answer
        .await
        .unwrap_or_else(|_| Err(Error::new(code::CANCELLED, "the call was dropped")))?;
    serde_json::from_value(answer)
        .map_err(|_| Error::new(code::FAILED, "Parlo's answer was not understood"))
}

fn at(id: &str) -> RecordRef {
    RecordRef::new(Owner::default(), format!("{JOBS}{id}"))
}

fn put(job: &Job) -> Op {
    Op::Put(Record::new(at(&job.id), json!(job)))
}
