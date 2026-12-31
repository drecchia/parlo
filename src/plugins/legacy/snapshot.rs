//! The settings of features that are no longer in this build, copied from the
//! settings files before Parlo saves those.
//!
//! The copy is a file of the user's own, `state/plugins/legacy.json`, until
//! [`super::app`] moves it into the plugins' encrypted database. What was
//! copied once is never copied again: what a Parlo with the feature writes
//! later is only noticed ([`is_newer`]).
//!
//! The settings files keep the old keys as they were ([`write_back`]), for a
//! Parlo with the feature that the user goes back to. So they do every other
//! key this build does not know: a feature may have left it that has no plugin
//! yet.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{FEATURES, Feature};
use crate::model::AccountId;
use crate::paths::AppDirs;
use crate::plugins::manifest::sha256;
use crate::settings::{AccountSettings, Settings};

/// Raised when an older Parlo could not take the file over any more.
const FORMAT: u32 = 1;

/// Old settings by plugin, each an object with the keys it had.
type Kept = BTreeMap<String, Value>;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Snapshot {
    format: u32,
    /// The user was told that these are plugins now.
    told: bool,
    /// There was a settings file that did not read. The texts the tone guard
    /// held may still be there, so the host starts to show them.
    unread: bool,
    pub app: Kept,
    pub accounts: BTreeMap<String, Kept>,
    /// What was copied, by plugin and account, or `""` for the app's: a digest
    /// of it. It stays when the copy moves.
    taken: BTreeMap<String, BTreeMap<String, String>>,
    /// The plugins whose old settings changed since.
    newer: BTreeSet<String>,
    /// Accounts that were unlinked, which the database has still to forget.
    pub gone: BTreeSet<String>,
}

/// One change of the file at a time.
static CHANGING: Mutex<()> = Mutex::new(());

/// The old keys of each settings file, as they were when Parlo started.
static OLD_KEYS: Mutex<BTreeMap<PathBuf, Map<String, Value>>> = Mutex::new(BTreeMap::new());

fn old_keys() -> std::sync::MutexGuard<'static, BTreeMap<PathBuf, Map<String, Value>>> {
    OLD_KEYS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn file(folder: &Path) -> PathBuf {
    folder.join("legacy.json")
}

/// Where a settings file is copied to, whole, when its old keys could not be.
fn copy_of(path: &Path) -> PathBuf {
    path.with_extension("before-plugins.json")
}

/// The settings files there are, each with its account, or `""` for the app's.
fn files(dirs: &AppDirs) -> Vec<(String, PathBuf)> {
    let mut files = vec![(String::new(), dirs.settings_file())];
    let accounts = std::fs::read_dir(dirs.state.join("accounts"));
    for entry in accounts.into_iter().flatten().flatten() {
        if let Some(account) = entry.file_name().to_str().and_then(AccountId::parse) {
            let path = dirs.account(&account).settings_file();
            files.push((account.0, path));
        }
    }
    files
}

fn left() -> impl Iterator<Item = &'static Feature> {
    FEATURES.iter().filter(|feature| !feature.is_compiled_in())
}

fn keys_of(feature: &'static Feature, account: &str) -> &'static [&'static str] {
    match account {
        "" => feature.settings,
        _ => feature.chats.as_slice(),
    }
}

/// Copies what is not copied yet. Runs before the settings are read, so that
/// the copy is there before anything saves them. When that fails, whole copies
/// of the settings files are made beside them, which the next start copies
/// from. An error is that neither worked: then nothing may be saved.
pub(super) fn take(dirs: &AppDirs) -> io::Result<()> {
    let files = files(dirs);
    let taken = try_take(&dirs.state.join("plugins"), &files);
    if let Err(error) = taken {
        // Never the parser's words, which may quote the file.
        log::error!(
            "could not keep the settings of what became plugins: {:?}",
            error.kind()
        );
        for (_, path) in &files {
            copy_whole(path)?;
        }
    } else {
        for (_, path) in &files {
            // One that stays is not read again: all of it is taken.
            let _ = std::fs::remove_file(copy_of(path));
        }
    }
    let (of_app, of_account) = (known::<Settings>(), known::<AccountSettings>());
    for (account, path) in files {
        let Ok(Some(mut old)) = settings(&path) else {
            continue;
        };
        let known = if account.is_empty() {
            of_app
        } else {
            of_account
        };
        let moved = |key: &str| left().any(|feature| keys_of(feature, &account).contains(&key));
        old.retain(|key, _| !known.contains(&key.as_str()) && !(super::DROPS && moved(key)));
        old_keys().insert(path, old);
    }
    Ok(())
}

/// Every key `T` reads: also those it no longer writes, or knows by another
/// name, which would come back if they were kept.
fn known<T: serde::de::DeserializeOwned>() -> &'static [&'static str] {
    struct Asked<'a>(&'a mut &'static [&'static str]);
    impl<'de> serde::Deserializer<'de> for Asked<'_> {
        type Error = serde::de::value::Error;

        fn deserialize_any<V: serde::de::Visitor<'de>>(
            self,
            _: V,
        ) -> Result<V::Value, Self::Error> {
            Err(serde::de::Error::custom("it is no list of fields"))
        }

        fn deserialize_struct<V: serde::de::Visitor<'de>>(
            self,
            _: &'static str,
            fields: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, Self::Error> {
            *self.0 = fields;
            self.deserialize_any(visitor)
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
            option unit unit_struct newtype_struct seq tuple tuple_struct map enum identifier
            ignored_any
        }
    }
    let mut fields: &'static [&'static str] = &[];
    // It only says which there are.
    let _ = T::deserialize(Asked(&mut fields));
    fields
}

/// The first copy stays: it is from before anything was saved.
fn copy_whole(path: &Path) -> io::Result<()> {
    let copy = copy_of(path);
    if copy.is_file() {
        return Ok(());
    }
    match std::fs::read(path) {
        Ok(contents) => super::archive::step(|| fastframe_file::write_private(&copy, contents)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Puts the old keys back into what is about to be saved at `path`, for a
/// Parlo that has the features.
pub(crate) fn write_back(path: &Path, settings: &mut Value) {
    let Some(settings) = settings.as_object_mut() else {
        return;
    };
    for (key, value) in old_keys().get(path).into_iter().flatten() {
        settings
            .entry(key.as_str())
            .or_insert_with(|| value.clone());
    }
}

fn try_take(folder: &Path, files: &[(String, PathBuf)]) -> io::Result<()> {
    let mut all = Vec::new();
    for (account, path) in files {
        let copy = copy_of(path);
        let path = if copy.is_file() { &copy } else { path };
        all.push((account, settings(path)?));
    }
    if let Err(error) = read(folder)
        && error.kind() == io::ErrorKind::InvalidData
    {
        // The settings files still have it all, or what was moved is in the
        // database.
        std::fs::rename(file(folder), folder.join("legacy.damaged.json"))?;
    }
    let done = change(folder, |snapshot| {
        for (account, old) in all {
            let Some(old) = old else {
                snapshot.unread |= account.is_empty();
                continue;
            };
            for feature in left() {
                let mut old = pick(&old, keys_of(feature, account));
                if !account.is_empty() {
                    old.retain(|_, chats| {
                        chats.as_object().is_some_and(|chats| !chats.is_empty())
                            || chats.as_array().is_some_and(|chats| !chats.is_empty())
                    });
                }
                snapshot.keep(feature, account, Value::Object(old));
            }
        }
    });
    match done {
        // Of a newer Parlo, which took it all.
        Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(()),
        done => done,
    }
}

impl Snapshot {
    fn keep(&mut self, feature: &Feature, account: &str, old: Value) {
        let digest = sha256(old.to_string().as_bytes());
        let taken = self.taken.get(feature.plugin);
        if let Some(taken) = taken.and_then(|taken| taken.get(account)) {
            if *taken != digest {
                self.newer.insert(feature.plugin.to_owned());
            }
            return;
        }
        let nothing = old.as_object().is_none_or(Map::is_empty);
        if nothing || (account.is_empty() && feature.is_untouched(&old)) {
            return;
        }
        let plugin = feature.plugin.to_owned();
        let taken = self.taken.entry(plugin.clone()).or_default();
        taken.insert(account.to_owned(), digest);
        let kept = match account {
            "" => {
                // One that left the build later than the others.
                self.told = false;
                &mut self.app
            }
            account => self.accounts.entry(account.to_owned()).or_default(),
        };
        kept.entry(plugin).or_insert(old);
    }
}

/// None for a file that is there and is no list of settings, which Parlo
/// replaces by its defaults. One that is not there has none.
fn settings(path: &Path) -> io::Result<Option<Map<String, Value>>> {
    match std::fs::read(path) {
        Ok(contents) => Ok(serde_json::from_slice(&contents).ok()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Some(Map::new())),
        Err(error) => Err(error),
    }
}

fn pick(old: &Map<String, Value>, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|key| Some(((*key).to_owned(), old.get(*key)?.clone())))
        .collect()
}

/// Changes the file, if there is something to change.
fn change(folder: &Path, change: impl FnOnce(&mut Snapshot)) -> io::Result<()> {
    let _one = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    let before = read(folder)?;
    let mut after = before.clone().unwrap_or_default();
    change(&mut after);
    if before.as_ref() == Some(&after) || (before.is_none() && after == Snapshot::default()) {
        return Ok(());
    }
    after.format = FORMAT;
    super::archive::step(|| {
        fastframe_file::write_private(&file(folder), serde_json::to_vec_pretty(&after)?)
    })
}

/// None when there is no file. One that does not read, or of a newer Parlo,
/// stays as it is.
pub(crate) fn read(folder: &Path) -> io::Result<Option<Snapshot>> {
    let contents = match std::fs::read(file(folder)) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let snapshot: Value =
        serde_json::from_slice(&contents).map_err(|_| io::ErrorKind::InvalidData)?;
    // Before the rest, which may look different there.
    if snapshot["format"].as_u64() > Some(FORMAT.into()) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let snapshot = serde_json::from_value(snapshot).map_err(|_| io::ErrorKind::InvalidData)?;
    Ok(Some(snapshot))
}

/// What it held is in the database now, but for `gone`, which that did.
pub(super) fn moved(folder: &Path) -> io::Result<()> {
    change(folder, |snapshot| {
        snapshot.app.clear();
        snapshot.accounts.clear();
        snapshot.unread = false;
        snapshot.gone.clear();
    })
}

/// Whether something waits for its plugin: then the host starts, though no
/// plugin is installed, and shows the sends the tone guard held.
pub(crate) fn waits(folder: &Path) -> bool {
    match read(folder) {
        Ok(Some(snapshot)) => {
            snapshot.unread || !snapshot.app.is_empty() || !snapshot.accounts.is_empty()
        }
        Ok(None) => false,
        Err(_) => true,
    }
}

/// Whether a Parlo with the feature changed its settings after they were
/// copied.
pub(crate) fn is_newer(folder: &Path, plugin: &str) -> bool {
    read(folder).is_ok_and(|snapshot| snapshot.is_some_and(|kept| kept.newer.contains(plugin)))
}

/// The features that were on when they left, the first time it is asked: the
/// plugin that takes the place of each, and its name.
/// Those whose plugin the user has are not among them.
pub(crate) fn paused(
    folder: &Path,
    installed: impl Fn(&str) -> bool,
) -> Vec<(&'static str, &'static str)> {
    let mut paused = Vec::new();
    if !waits(folder) {
        return paused;
    }
    let told = change(folder, |snapshot| {
        if !std::mem::replace(&mut snapshot.told, true) {
            let on = FEATURES.iter().filter(|feature| {
                let old = snapshot.app.get(feature.plugin);
                old.is_some_and(|old| (feature.is_on)(old)) && !installed(feature.plugin)
            });
            paused.extend(on.map(|feature| (feature.plugin, feature.name)));
        }
    });
    if told.is_err() {
        // It would be said at every start.
        paused.clear();
    }
    paused
}

/// The database forgot the account.
pub(crate) fn is_gone(folder: &Path, account: &str) {
    let done = change(folder, |snapshot| {
        snapshot.gone.remove(account);
    });
    if let Err(error) = done {
        // It is only done again.
        log::warn!("could not note a forgotten account: {:?}", error.kind());
    }
}

/// The account was unlinked or removed: which chats it had is nobody's
/// business any more, neither here nor in the settings file of the account,
/// which is saved again without them. `accounts` is the folder all of them are
/// in. The database hears of it from `gone`, unless the host is there to do it.
pub(crate) fn forget_account(folder: &Path, account: &str) {
    if let Some(state) = folder.parent() {
        let of_account = state.join("accounts").join(account);
        old_keys().retain(|path, _| !path.starts_with(&of_account));
    }
    let moved = folder.join("data.db").exists();
    if !moved && !file(folder).exists() {
        return;
    }
    let forgotten = change(folder, |snapshot| {
        snapshot.accounts.remove(account);
        if moved {
            snapshot.gone.insert(account.to_owned());
        }
    });
    if let Err(error) = forgotten {
        log::warn!(
            "could not forget an account's old chats: {:?}",
            error.kind()
        );
    }
}
