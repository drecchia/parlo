//! The providers' API keys in the OS keyring.
//!
//! One entry per provider, under ZapFast's keyring service with an identity
//! of its own (`llm-provider-<id>`), holding `origin\nkey`: the key and the
//! origin of the endpoint it was saved for ([`super::origin`]). Nothing else
//! stores a key: not the settings file, not a log line, not the window once
//! the form is saved.
//!
//! The keyring blocks, so the window never calls [`read`], [`save`] or
//! [`delete`] itself: it asks [`check_in_background`],
//! [`save_in_background`] and [`delete_in_background`], which run them on a
//! thread of their own and leave the outcome in [`status`] (without the key),
//! then wake the window.
//!
//! Tests, and the demo after [`use_memory_store`], keep keys in memory
//! instead and never touch the real keyring.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, PoisonError};

use zeroize::Zeroizing;

use super::ProviderId;

/// Keyring service shared with the archive key and the features' keys, under
/// identities of their own, so no entry can read or replace another.
#[cfg(not(test))]
const SERVICE: &str = "rocks.zapfast.ZapFast";

fn identity(id: &ProviderId) -> String {
    format!("llm-provider-{}", id.as_str())
}

pub const SAVE_FAILED: &str = "Could not save the API key in the OS keyring.";
pub const VERIFY_FAILED: &str =
    "The OS keyring didn't keep the API key. Check that it is unlocked and try again.";
pub const REMOVE_FAILED: &str = "Could not remove the API key from the OS keyring.";
pub const NOT_TEXT: &str = "The saved API key can't be read. Edit the provider and enter it again.";
pub const LOCKED: &str = "Could not read the OS keyring. Unlock it and try again.";

/// Where keys are kept.
trait Store: Send + Sync {
    fn get(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, &'static str>;
    fn set(&self, account: &str, secret: &[u8]) -> Result<(), &'static str>;
    fn delete(&self, account: &str) -> Result<(), &'static str>;
}

/// The OS keyring: Secret Service on Linux, the Keychain on macOS, the
/// Credential Manager on Windows.
#[cfg(not(test))]
struct OsStore;

#[cfg(not(test))]
impl OsStore {
    fn entry(account: &str) -> Result<keyring_core::Entry, &'static str> {
        use keyring_core::api::CredentialStoreApi;
        #[cfg(target_os = "linux")]
        let store = zbus_secret_service_keyring_store::Store::new();
        #[cfg(target_os = "macos")]
        let store = apple_native_keyring_store::keychain::Store::new();
        #[cfg(windows)]
        let store = windows_native_keyring_store::Store::new();
        let store = store.map_err(|_| LOCKED)?;
        store.build(SERVICE, account, None).map_err(|_| LOCKED)
    }
}

#[cfg(not(test))]
impl Store for OsStore {
    fn get(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, &'static str> {
        match Self::entry(account)?.get_secret() {
            Ok(secret) => Ok(Some(Zeroizing::new(secret))),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(_) => Err(LOCKED),
        }
    }

    fn set(&self, account: &str, secret: &[u8]) -> Result<(), &'static str> {
        Self::entry(account)?
            .set_secret(secret)
            .map_err(|_| SAVE_FAILED)
    }

    fn delete(&self, account: &str) -> Result<(), &'static str> {
        match Self::entry(account)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(_) => Err(REMOVE_FAILED),
        }
    }
}

/// Keys in memory, for tests and the demo.
#[cfg(any(test, feature = "demo"))]
#[derive(Default)]
struct MemoryStore(Mutex<HashMap<String, Zeroizing<Vec<u8>>>>);

#[cfg(any(test, feature = "demo"))]
impl Store for MemoryStore {
    fn get(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, &'static str> {
        let map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(map.get(account).cloned())
    }

    fn set(&self, account: &str, secret: &[u8]) -> Result<(), &'static str> {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        map.insert(account.to_owned(), Zeroizing::new(secret.to_vec()));
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<(), &'static str> {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        map.remove(account);
        Ok(())
    }
}

static STORE: OnceLock<Box<dyn Store>> = OnceLock::new();

fn store() -> &'static dyn Store {
    STORE
        .get_or_init(|| {
            #[cfg(test)]
            {
                Box::new(MemoryStore::default())
            }
            #[cfg(not(test))]
            {
                Box::new(OsStore)
            }
        })
        .as_ref()
}

/// Keeps keys in memory for the rest of the process, never in the OS
/// keyring. For the demo; it must come before any key is read.
#[cfg(any(test, feature = "demo"))]
pub fn use_memory_store() {
    let _ = STORE.set(Box::new(MemoryStore::default()));
}

/// A key as saved: the origin it belongs to, and the key.
pub struct Saved {
    pub origin: String,
    pub key: Zeroizing<String>,
}

/// The key saved for `id`, `None` when there is none. Blocks on the keyring.
pub fn read(id: &ProviderId) -> Result<Option<Saved>, String> {
    read_named(&identity(id))
}

/// The same for an entry a feature had of its own, by its identity.
pub(crate) fn read_named(identity: &str) -> Result<Option<Saved>, String> {
    let Some(secret) = store().get(identity)? else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&secret).map_err(|_| NOT_TEXT)?;
    let (origin, key) = text.split_once('\n').unwrap_or(("", text));
    Ok(Some(Saved {
        origin: origin.to_owned(),
        key: Zeroizing::new(key.to_owned()),
    }))
}

/// Saves `key` for `origin` and reads it back. Blocks on the keyring.
pub fn save(id: &ProviderId, origin: &str, key: &str) -> Result<(), &'static str> {
    let account = identity(id);
    let secret = Zeroizing::new(format!("{origin}\n{}", key.trim()));
    store().set(&account, secret.as_bytes())?;
    let saved = store().get(&account).map_err(|_| VERIFY_FAILED)?;
    if saved.as_deref().map(Vec::as_slice) != Some(secret.as_bytes()) {
        return Err(VERIFY_FAILED);
    }
    Ok(())
}

/// Removes the key saved for `id`, if any. Blocks on the keyring.
pub fn delete(id: &ProviderId) -> Result<(), &'static str> {
    store().delete(&identity(id))
}

/// An entry of a plugin's, as it was saved. Blocks on the keyring.
pub(crate) fn get_named(identity: &str) -> Result<Option<Zeroizing<Vec<u8>>>, &'static str> {
    store().get(identity)
}

pub(crate) fn set_named(identity: &str, secret: &[u8]) -> Result<(), &'static str> {
    store().set(identity, secret)
}

/// Removes an entry a feature had of its own.
pub(crate) fn delete_named(identity: &str) -> Result<(), &'static str> {
    store().delete(identity)
}

/// Saves an entry as a feature did, for a test.
#[cfg(test)]
pub(crate) fn save_named(identity: &str, secret: &str) {
    save_named_bytes(identity, secret.as_bytes());
}

#[cfg(test)]
pub(crate) fn save_named_bytes(identity: &str, secret: &[u8]) {
    store().set(identity, secret).unwrap();
}

/// What the window knows of a provider's key, never the key itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// The keyring is being read.
    Checking,
    /// A key is being saved, or removed.
    Saving,
    /// No key is saved.
    Absent,
    /// A key is saved for this origin.
    Saved { origin: String },
    /// The keyring failed; the message is one of this module's.
    Failed(&'static str),
}

fn statuses() -> &'static Mutex<HashMap<ProviderId, Status>> {
    static STATUSES: OnceLock<Mutex<HashMap<ProviderId, Status>>> = OnceLock::new();
    STATUSES.get_or_init(Default::default)
}

/// What is known of `id`'s key; `None` until it is read. Never touches the
/// keyring.
pub fn status(id: &ProviderId) -> Option<Status> {
    statuses()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(id)
        .cloned()
}

fn set_status(id: &ProviderId, status: Option<Status>) {
    let mut map = statuses().lock().unwrap_or_else(PoisonError::into_inner);
    match status {
        Some(status) => map.insert(id.clone(), status),
        None => map.remove(id),
    };
}

/// Sets what is known of a key without the keyring, for the demo.
#[cfg(any(test, feature = "demo"))]
pub fn set_status_for_demo(id: &ProviderId, status: Option<Status>) {
    set_status(id, status);
}

/// Forgets what is known of `id`'s key, so that the window reads it again.
pub fn forget(id: &ProviderId) {
    set_status(id, None);
}

/// Claims a read of `id`'s key while nothing is known: true for the caller
/// that should start it.
fn claim(id: &ProviderId, next: Status) -> bool {
    let mut map = statuses().lock().unwrap_or_else(PoisonError::into_inner);
    if map.contains_key(id) {
        return false;
    }
    map.insert(id.clone(), next);
    true
}

/// Runs `work` off the window's thread, then wakes it.
fn spawn(work: impl FnOnce() + Send + 'static, wake: impl Fn() + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("llm-provider-key".into())
        .spawn(move || {
            work();
            wake();
        });
    if let Err(error) = spawned {
        log::warn!("Could not start the provider keyring thread: {error}");
    }
}

/// Reads whether `id` has a key, unless that is known or being read.
pub fn check_in_background(id: &ProviderId, wake: impl Fn() + Send + 'static) {
    if !claim(id, Status::Checking) {
        return;
    }
    let id = id.clone();
    spawn(
        move || {
            let status = match read(&id) {
                Ok(Some(saved)) => Status::Saved {
                    origin: saved.origin,
                },
                Ok(None) => Status::Absent,
                Err(_) => Status::Failed(LOCKED),
            };
            set_status(&id, Some(status));
        },
        wake,
    );
}

/// Saves `key` for `origin` as `id`'s key.
pub fn save_in_background(
    id: &ProviderId,
    origin: String,
    key: Zeroizing<String>,
    wake: impl Fn() + Send + 'static,
) {
    set_status(id, Some(Status::Saving));
    let id = id.clone();
    spawn(
        move || {
            let status = match save(&id, &origin, &key) {
                Ok(()) => Status::Saved { origin },
                Err(error) => {
                    log::warn!("A provider's API key could not be saved: {error}");
                    Status::Failed(error)
                }
            };
            set_status(&id, Some(status));
        },
        wake,
    );
}

/// Removes `id`'s key. `gone` says the provider itself was removed, so
/// nothing about it is kept, unless its key stays behind: then it is listed
/// in [`leftovers`] until a later removal succeeds.
pub fn delete_in_background(id: &ProviderId, gone: bool, wake: impl Fn() + Send + 'static) {
    set_status(id, Some(Status::Saving));
    set_leftover(id, false);
    let id = id.clone();
    spawn(
        move || {
            let status = match delete(&id) {
                Ok(()) if gone => None,
                Ok(()) => Some(Status::Absent),
                Err(error) => {
                    log::warn!("A provider's API key could not be removed: {error}");
                    if gone {
                        set_leftover(&id, true);
                    }
                    (!gone).then_some(Status::Failed(error))
                }
            };
            set_status(&id, status);
        },
        wake,
    );
}

fn leftover_list() -> &'static Mutex<Vec<ProviderId>> {
    static LEFTOVERS: OnceLock<Mutex<Vec<ProviderId>>> = OnceLock::new();
    LEFTOVERS.get_or_init(Default::default)
}

fn set_leftover(id: &ProviderId, left: bool) {
    let mut list = leftover_list()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    list.retain(|other| other != id);
    if left {
        list.push(id.clone());
    }
}

/// Removed providers whose key could not be deleted from the keyring, this
/// session.
pub fn leftovers() -> Vec<ProviderId> {
    leftover_list()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_kept_with_its_origin_and_removed() {
        let id = ProviderId::new();
        assert!(read(&id).unwrap().is_none());
        save(&id, "https://api.openai.com", " sk-1 ").unwrap();
        let saved = read(&id).unwrap().unwrap();
        assert_eq!(saved.origin, "https://api.openai.com");
        assert_eq!(saved.key.as_str(), "sk-1");
        delete(&id).unwrap();
        assert!(read(&id).unwrap().is_none());
        delete(&id).unwrap();
    }

    #[test]
    fn each_provider_has_an_entry_of_its_own() {
        let a = ProviderId::new();
        assert_eq!(identity(&a), format!("llm-provider-{a}"));
        assert_ne!(identity(&a), identity(&ProviderId::new()));
    }

    #[test]
    fn background_work_leaves_a_status_without_the_key() {
        let id = ProviderId::new();
        let (done, wait) = std::sync::mpsc::channel();
        let wake = move || done.send(()).unwrap();
        check_in_background(&id, wake.clone());
        wait.recv().unwrap();
        assert_eq!(status(&id), Some(Status::Absent));
        // Known already: no second read.
        check_in_background(&id, || unreachable!("read twice"));

        save_in_background(
            &id,
            "https://a.example".into(),
            Zeroizing::new("sk".into()),
            wake.clone(),
        );
        wait.recv().unwrap();
        assert_eq!(
            status(&id),
            Some(Status::Saved {
                origin: "https://a.example".into()
            })
        );
        assert!(!format!("{:?}", status(&id)).contains("sk\""));

        delete_in_background(&id, false, wake.clone());
        wait.recv().unwrap();
        assert_eq!(status(&id), Some(Status::Absent));
        delete_in_background(&id, true, wake);
        wait.recv().unwrap();
        assert_eq!(status(&id), None);
    }
}
