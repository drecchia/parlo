//! `parlo <command>` of a plugin: its accounts and the plugins, without a
//! window. Only what the plugin writes goes to standard output.

use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::host::Shared;
use super::super::host::gate::Op;
use super::super::install::{self, bundled::Bundle};
use super::super::types::{Account, AccountState, CliEnd};
use super::super::window::{self, label_text};
use super::run::{self, Typed};
use crate::backend::{Backend, Command, Event, LinkStatus, Waker};
use crate::model::AccountId;
use crate::paths::AppDirs;
use crate::settings::{AccountRoster, Settings};
use crate::single_instance::{self, Outcome};

/// How long the plugin and the archives may take to open.
const STARTUP: Duration = Duration::from_secs(60);
/// How long what the plugin wrote may take to leave after it ended.
const DRAIN: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(20);

/// Runs the command when `arguments`, the first of which is the program, name
/// one, and answers with the code to exit with. `log` starts the log on
/// standard error, for a verbose run or not.
pub fn intercept(
    arguments: &[OsString],
    log: impl FnOnce(&AppDirs, bool) -> Result<(), String>,
) -> Option<i32> {
    let words: Option<Vec<String>> = arguments
        .get(1..)?
        .iter()
        .map(|word| word.to_str().map(str::to_owned))
        .collect();
    let words = words?;
    // The usual starts have nothing to look for.
    let first = words.first()?;
    if !(first.starts_with("--") || first.starts_with(|letter: char| letter.is_ascii_lowercase())) {
        return None;
    }
    let dirs = AppDirs::discover();
    let found = install::typed(
        &dirs.state.join("plugins"),
        &Bundle::of_this_parlo(),
        &words,
    )?;
    super::super::cli::attach_console();
    let done = if found.on {
        run(&found.plugin, &words, dirs, log)
    } else {
        Err(format!(
            "{} answers this command and is off. Open Parlo, and allow it in Settings > Plugins.",
            found.name
        ))
    };
    Some(done.unwrap_or_else(|why| {
        eprintln!("{why}");
        1
    }))
}

struct Opened {
    id: AccountId,
    /// None for one that is not linked: that happens in the window.
    backend: Option<Backend>,
    known: Account,
}

struct Stop {
    shared: Arc<Shared>,
    accounts: Vec<Opened>,
}

impl Drop for Stop {
    fn drop(&mut self) {
        self.shared.close();
        for account in &mut self.accounts {
            if let Some(backend) = &mut account.backend {
                backend.shutdown();
            }
        }
    }
}

fn run(
    plugin: &str,
    words: &[String],
    dirs: AppDirs,
    log: impl FnOnce(&AppDirs, bool) -> Result<(), String>,
) -> Result<i32, String> {
    let waker = Waker::default();
    // It must not raise the window of a running copy, and has none to show to
    // whoever starts Parlo meanwhile.
    let _instance = match single_instance::acquire_without_window(&dirs.runtime, &waker) {
        Outcome::Only(guard) => guard,
        _ => {
            return Err(
                "Parlo is already running and holds the session. Turn on what the plugin offers \
                 other programs in Settings > Plugins and use the address shown there, or close \
                 Parlo to run this command."
                    .to_owned(),
            );
        }
    };
    let words_of = |error: &dyn std::fmt::Display| error.to_string();
    dirs.adopt_previous_names().map_err(|why| words_of(&why))?;
    dirs.ensure().map_err(|why| words_of(&why))?;
    log(
        &dirs,
        words.iter().any(|word| word == "--verbose" || word == "-v"),
    )?;
    dirs.adopt_single_account().map_err(|why| words_of(&why))?;
    super::super::legacy::keep_settings(&dirs).map_err(|why| words_of(&why))?;
    let settings = Settings::load(&dirs.settings_file());
    crate::proxy::configure(&settings.proxy);
    crate::util::prepare_phone_formats();

    let shared = window::start_without_window(&dirs, &waker);
    // The listeners are the window's, and so is what other plugins do.
    shared.only_run(plugin);
    shared.set_lock_set(settings.app_lock_hash.is_some());
    let locale = crate::i18n::resolve(settings.interface_language);
    shared.set_locale(locale);
    shared.set_providers(crate::llm_providers::list(&settings));
    let mut stop = Stop {
        shared,
        accounts: Vec::new(),
    };
    stop.shared.files().run(|_| {});
    let live = wait(&mut stop, "The plugin could not be started.", |stop| {
        if stop.shared.is_opening() {
            return None;
        }
        // The list was gone through: one that is not on now will not be, such as
        // after a crash.
        let Some(live) = stop.shared.live(plugin) else {
            return Some(Err(
                "The plugin is off. Open Parlo and look at it in Settings > Plugins.".to_owned(),
            ));
        };
        let known = stop.shared.engine().status(plugin);
        known.map(|_| Ok(live))
    })??;
    let entry = live
        .manifest
        .cli
        .iter()
        .find(|entry| {
            let names = [Some(entry.command.as_str()), entry.alias.as_deref()];
            run::is_for(&names.into_iter().flatten().collect::<Vec<_>>(), words)
        })
        .ok_or("The plugin has no such command.")?
        .clone();
    let args = match run::read(&entry, words)? {
        Typed::Help => {
            println!("{}", run::help(&entry));
            return Ok(0);
        }
        Typed::Run(args) => args,
    };
    if stop.shared.is_shut(plugin) {
        return Err(format!(
            "Parlo has an app lock, and {} would read chats without it. Nothing was opened. To \
             allow it, turn on “Also while an app lock is set” on its page in Settings > Plugins.",
            live.name
        ));
    }

    let roster = AccountRoster::load(&dirs.accounts_file()).map_err(|why| words_of(&why))?;
    let asked: Vec<&str> = entry
        .args
        .iter()
        .filter(|arg| arg.opens_accounts)
        .flat_map(|arg| args.get(&arg.name).into_iter().flatten())
        .map(String::as_str)
        .collect();
    for (at, id) in chosen(&roster, &asked)?.into_iter().enumerate() {
        let opened = open(&dirs, id, &settings, &waker, at == 0)?;
        stop.accounts.push(opened);
    }
    follow(&mut stop);
    for account in &stop.accounts {
        if let Some(backend) = &account.backend {
            backend.send(Command::Plugin(Box::new(Op::Attach {
                shared: Arc::clone(&stop.shared),
                account: account.id.0.clone(),
            })));
        }
    }
    wait(&mut stop, "The account could not be opened.", |stop| {
        let is_there = |account: &Opened| {
            account.backend.is_none()
                || matches!(
                    account.known.state,
                    AccountState::NeedsLinking | AccountState::LoggedOut | AccountState::Failed
                )
                || stop.shared.is_open(&account.known.account)
        };
        stop.accounts.iter().all(is_there).then_some(())
    })?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("parlo-command")
        .enable_all()
        .build()
        .map_err(|why| words_of(&why))?;
    let ended = runtime.spawn(asked_to_end());
    let (written, drained) = write_out();
    let started = stop
        .shared
        .run_command(&live, &entry, args, run::flow(read_in()), written);
    let (asked, mut answered) = started.map_err(|why| why.message)?;
    let answer = loop {
        follow(&mut stop);
        match answered.try_recv() {
            Ok(answer) => break answer,
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                return Err("The plugin did not answer.".to_owned());
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {}
        }
        if ended.is_finished() || stop.shared.live(plugin).is_none() {
            return Ok(1);
        }
        std::thread::sleep(POLL);
    };
    drop(asked);
    let _ = drained.recv_timeout(DRAIN);
    let end: CliEnd = answer
        .map_err(|why| why.message)
        .and_then(|answer| serde_json::from_str(&answer).map_err(|why| words_of(&why)))?;
    if let Some(why) = &end.error {
        let words = |source: &str| live.translated(locale, source).map(str::to_owned);
        eprintln!("{}", label_text(locale, why, &words, 2_000));
    }
    Ok(end.exit.into())
}

/// Waits until `ready` has an answer, while the accounts go on.
fn wait<T>(
    stop: &mut Stop,
    late: &str,
    mut ready: impl FnMut(&Stop) -> Option<T>,
) -> Result<T, String> {
    let until = Instant::now() + STARTUP;
    loop {
        follow(stop);
        if let Some(found) = ready(stop) {
            return Ok(found);
        }
        if Instant::now() >= until {
            return Err(late.to_owned());
        }
        std::thread::sleep(POLL);
    }
}

/// Takes in what the accounts and the plugins say. There is nobody to show it
/// to, so a question among it is dropped, which answers no.
fn follow(stop: &mut Stop) {
    for account in &mut stop.accounts {
        let Some(backend) = &account.backend else {
            continue;
        };
        for event in backend.poll() {
            match event {
                Event::Link(status) => {
                    (account.known.state, account.known.reason) = window::state_of(&status);
                }
                Event::Me { id, name, .. } => {
                    account.known.id = Some(id);
                    if let Some(name) = name {
                        account.known.name = name;
                    }
                }
                _ => {}
            }
        }
    }
    let now = stop.accounts.iter().map(|account| account.known.clone());
    stop.shared.set_accounts(now.collect());
    drop(stop.shared.take_news());
}

fn open(
    dirs: &AppDirs,
    id: AccountId,
    settings: &Settings,
    waker: &Waker,
    default: bool,
) -> Result<Opened, String> {
    let account_dirs = dirs.account(&id);
    account_dirs.ensure().map_err(|why| why.to_string())?;
    let is_linked = account_dirs.session_db().exists();
    let backend = is_linked.then(|| {
        let locale = crate::i18n::resolve(settings.interface_language);
        let mut backend = Backend::spawn(account_dirs, locale, waker.clone());
        backend.send(Command::SetKeepChatsArchived(settings.keep_chats_archived));
        // The window waits for its first frame before it opens storage.
        if let Some(startup) = backend.take_startup() {
            let _ = startup.send(());
        }
        backend
    });
    let (state, reason) = if is_linked {
        window::state_of(&LinkStatus::Starting)
    } else {
        (AccountState::NeedsLinking, None)
    };
    Ok(Opened {
        known: Account {
            account: id.0.clone(),
            id: None,
            name: id.0.clone(),
            default,
            open: false,
            state,
            reason,
        },
        id,
        backend,
    })
}

/// The accounts to open: those asked for, or the one the window used last.
fn chosen(roster: &AccountRoster, asked: &[&str]) -> Result<Vec<AccountId>, String> {
    let mut order: Vec<&str> = roster.order.iter().map(String::as_str).collect();
    if order.is_empty() {
        order.push("1");
    }
    let last = order.iter().find(|id| **id == roster.active);
    let last = [*last.unwrap_or(&order[0])];
    let mut ids: Vec<AccountId> = Vec::new();
    for id in if asked.is_empty() { &last } else { asked } {
        let known = AccountId::parse(id).filter(|_| order.contains(id));
        let Some(known) = known else {
            let there = order.join(", ");
            return Err(format!(
                "There is no account {id:?}. This computer has: {there}."
            ));
        };
        if !ids.contains(&known) {
            ids.push(known);
        }
    }
    Ok(ids)
}

/// Standard input in pieces, on a thread of its own: it can block for ever.
fn read_in() -> tokio::sync::mpsc::Receiver<Vec<u8>> {
    let (sender, pieces) = tokio::sync::mpsc::channel(4);
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        let mut piece = vec![0; 64 << 10];
        while let Ok(read @ 1..) = input.read(&mut piece) {
            if sender.blocking_send(piece[..read].to_vec()).is_err() {
                break;
            }
        }
    });
    pieces
}

/// Standard output, and what hears that all of it was written.
fn write_out() -> (
    tokio::sync::mpsc::Sender<Vec<u8>>,
    std::sync::mpsc::Receiver<()>,
) {
    let (sender, mut pieces) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
    let (done, drained) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut output = std::io::stdout().lock();
        while let Some(piece) = pieces.blocking_recv() {
            if output
                .write_all(&piece)
                .and_then(|()| output.flush())
                .is_err()
            {
                break;
            }
        }
        let _ = done.send(());
    });
    (sender, drained)
}

/// Resolves when the user or the system ends the program.
async fn asked_to_end() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_accounts_asked_for_are_opened() {
        let roster = AccountRoster {
            next_id: 9,
            active: "2".into(),
            order: vec!["1".into(), "2".into(), "5".into()],
        };
        let ids = |asked: &[&str]| {
            chosen(&roster, asked).map(|ids| ids.into_iter().map(|id| id.0).collect::<Vec<_>>())
        };
        assert_eq!(ids(&[]).unwrap(), ["2"], "the one the window used last");
        assert_eq!(ids(&["5", "1", "5"]).unwrap(), ["5", "1"]);
        assert!(ids(&["3"]).is_err());
        assert!(ids(&["../1"]).is_err());
    }
}
