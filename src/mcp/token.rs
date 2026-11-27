//! The MCP endpoint's bearer token, kept in the OS keyring beside the
//! archive keys and never in the settings file or the log.

use anyhow::{Context, Result, anyhow};
use keyring_core::api::CredentialStoreApi;

const SERVICE: &str = "rocks.zapfast.ZapFast";
const USER: &str = "mcp-token";

/// Held across a keyring read or write and the cache update after it, so a
/// server starting and a new token being made leave both alike.
pub(super) static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The stored token, or a new one stored now.
pub(super) fn load_or_create() -> Result<String> {
    let entry = entry()?;
    match entry.get_secret() {
        Ok(secret) => {
            if let Ok(token) = String::from_utf8(secret)
                && valid(&token)
            {
                return Ok(token);
            }
        }
        Err(keyring_core::Error::NoEntry) => {}
        Err(error) => {
            return Err(anyhow!("{error}")).context("The OS keyring could not read the MCP token");
        }
    }
    store(&entry)
}

/// A new token, replacing the stored one.
pub(super) fn regenerate() -> Result<String> {
    store(&entry()?)
}

fn store(entry: &keyring_core::Entry) -> Result<String> {
    let token = generate()?;
    entry
        .set_secret(token.as_bytes())
        .map_err(|error| anyhow!("{error}"))
        .context("Could not save the MCP token in the OS keyring")?;
    Ok(token)
}

/// 32 random bytes in hex.
fn generate() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| anyhow!("{error}"))?;
    Ok(hex(&bytes))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

fn valid(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn entry() -> Result<keyring_core::Entry> {
    #[cfg(target_os = "linux")]
    let store = zbus_secret_service_keyring_store::Store::new();
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new();
    #[cfg(windows)]
    let store = windows_native_keyring_store::Store::new();
    let store = store
        .map_err(|error| anyhow!("{error}"))
        .context("Unlock your OS keyring")?
        as std::sync::Arc<dyn CredentialStoreApi>;
    store
        .build(SERVICE, USER, None)
        .map_err(|error| anyhow!("{error}"))
        .context("The OS keyring could not open the MCP token")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_made_token_is_long_hex() {
        let token = generate().unwrap();
        assert!(valid(&token), "{}", token.len());
        assert_ne!(token, generate().unwrap());
        assert!(!valid("short"));
        assert!(!valid(&"g".repeat(64)));
    }
}
