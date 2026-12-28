//! Compiled components on disk, so that a plugin is compiled once.
//!
//! `Component::deserialize_file` runs whatever machine code the file holds,
//! which is why it is unsafe. The folder must be one only the host writes to:
//! not the plugin's own, and never a path a package names.

use std::hash::{Hash as _, Hasher};
use std::path::{Path, PathBuf};
use std::{fs, io};

use sha2::{Digest as _, Sha256};
use wasmtime::component::Component;
use wasmtime::{Engine, Result};

pub struct Cache {
    folder: PathBuf,
}

/// Whether the component came from the cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Compiled,
    Cached,
}

impl Cache {
    pub fn new(folder: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&folder)?;
        Ok(Self { folder })
    }

    /// The component of `wasm`, compiled now if there is no artifact of these
    /// bytes for this Wasmtime, this configuration and this processor.
    pub fn load(&self, engine: &Engine, wasm: &[u8]) -> Result<(Component, Source)> {
        let path = self.path(engine, wasm);
        if path.exists() {
            // SAFETY: only `store` writes to the folder, with what this
            // engine compiled, and it renames complete files into place.
            match unsafe { Component::deserialize_file(engine, &path) } {
                Ok(component) => return Ok((component, Source::Cached)),
                // Left by something the key does not see. Compile again.
                Err(_) => fs::remove_file(&path)?,
            }
        }
        store(&path, &engine.precompile_component(wasm)?)?;
        // SAFETY: as above.
        let component = unsafe { Component::deserialize_file(engine, &path)? };
        Ok((component, Source::Compiled))
    }

    fn path(&self, engine: &Engine, wasm: &[u8]) -> PathBuf {
        let mut key = Key(Sha256::new_with_prefix(wasm));
        engine.precompile_compatibility_hash().hash(&mut key);
        let key: String = key
            .0
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        self.folder.join(key).with_extension("cwasm")
    }
}

/// A file is in place whole or not at all, also after a crash.
fn store(path: &Path, artifact: &[u8]) -> io::Result<()> {
    let partial = path.with_extension(format!("{}.partial", std::process::id()));
    fs::write(&partial, artifact)?;
    match fs::rename(&partial, path) {
        // Another process compiled the same and has it open.
        Err(_) if path.exists() => fs::remove_file(&partial),
        renamed => renamed,
    }
}

/// Feeds a `Hash` into SHA-256: the standard hasher may change with Rust.
struct Key(Sha256);

impl Hasher for Key {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(&self) -> u64 {
        // Nothing asks for it: the digest is the key.
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::engine::config;

    #[test]
    fn a_damaged_artifact_is_compiled_again() -> Result<()> {
        let wasm = include_bytes!(concat!(env!("OUT_DIR"), "/memories.wasm"));
        let folder = std::env::temp_dir().join(format!("parlo-cache-{}", std::process::id()));
        let cache = Cache::new(folder.clone())?;
        let engine = Engine::new(&config())?;
        assert_eq!(cache.load(&engine, wasm)?.1, Source::Compiled);
        assert_eq!(cache.load(&engine, wasm)?.1, Source::Cached);

        fs::write(cache.path(&engine, wasm), b"half a fi")?;
        assert_eq!(cache.load(&engine, wasm)?.1, Source::Compiled);
        assert_eq!(cache.load(&engine, wasm)?.1, Source::Cached);

        // Another configuration makes other code.
        let other = Engine::new(config().epoch_interruption(false))?;
        assert_eq!(cache.load(&other, wasm)?.1, Source::Compiled);
        fs::remove_dir_all(folder)?;
        Ok(())
    }
}
