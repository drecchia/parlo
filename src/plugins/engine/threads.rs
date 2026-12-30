//! The threads plugins run on. They exist only while something uses them.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::runtime::{Builder, Handle, Runtime};

pub(super) struct Threads {
    shared: Option<Handle>,
    own: Mutex<Own>,
}

#[derive(Default)]
struct Own {
    runtime: Option<Runtime>,
    tasks: usize,
}

impl Threads {
    pub(super) fn own() -> Self {
        Self {
            shared: None,
            own: Mutex::default(),
        }
    }

    pub(super) fn of(runtime: Handle) -> Self {
        Self {
            shared: Some(runtime),
            own: Mutex::default(),
        }
    }

    /// Runs `work`, on a new runtime if there is none. The runtime goes with
    /// the last task.
    pub(super) fn spawn(
        self: &Arc<Self>,
        work: impl Future<Output = ()> + Send + 'static,
    ) -> io::Result<()> {
        if let Some(runtime) = &self.shared {
            runtime.spawn(work);
            return Ok(());
        }
        let own = &mut *self.lock();
        let runtime = match &own.runtime {
            Some(runtime) => runtime,
            None => own.runtime.insert(build()?),
        };
        own.tasks += 1;
        let task = Task(Arc::clone(self));
        runtime.spawn(async move {
            let _task = task;
            work.await;
        });
        Ok(())
    }

    /// Runs `work` where no plugin can hold it up: on a thread of its own, if
    /// the plugins' threads are ours. Without one `work` is dropped, and the
    /// plugins with it.
    pub(super) fn watch(&self, work: impl Future<Output = ()> + Send + 'static) {
        if let Some(runtime) = &self.shared {
            runtime.spawn(work);
            return;
        }
        let started = Builder::new_current_thread()
            .enable_time()
            .build()
            .and_then(|runtime| {
                std::thread::Builder::new()
                    .name("parlo-plugins-close".to_owned())
                    .spawn(move || runtime.block_on(work))
            });
        if started.is_err() {
            self.abandon();
        }
    }

    /// Drops every task where it stands. A shared runtime is its owner's to
    /// stop.
    pub(super) fn abandon(&self) {
        let runtime = self.lock().runtime.take();
        if let Some(runtime) = runtime {
            runtime.shutdown_background();
        }
    }

    fn lock(&self) -> MutexGuard<'_, Own> {
        self.own.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn build() -> io::Result<Runtime> {
    Builder::new_multi_thread()
        // One plugin's guest code never runs on two at once.
        .worker_threads(2)
        // A guest that yields is ready again at once, on its thread's own
        // queue. Without this, two busy plugins keep a third waiting.
        .global_queue_interval(1)
        .thread_name("parlo-plugins")
        .enable_all()
        .build()
}

struct Task(Arc<Threads>);

impl Drop for Task {
    fn drop(&mut self) {
        let mut own = self.0.lock();
        own.tasks -= 1;
        // Taken under the lock: a plugin enabled now gets a new runtime.
        let runtime = if own.tasks == 0 {
            own.runtime.take()
        } else {
            None
        };
        drop(own);
        if let Some(runtime) = runtime {
            runtime.shutdown_background();
        }
    }
}
