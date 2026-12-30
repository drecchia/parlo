//! Compiled plugins on disk, so that each is compiled once.
//!
//! It only saves time: where the folder or a file in it cannot be used, as while
//! another program has it open, the plugin is compiled for this run alone.
//!
//! ```text
//! <folder>/<engine>/<plugin>/<sha256 of the component>-<its own sha256>.cwasm
//! ```
//!
//! `<engine>` stands for this Wasmtime, its configuration and this processor.
//! Loading an artifact runs the machine code in it, which is why Wasmtime
//! calls it unsafe: the folder is only Parlo's to write to. The artifact's own
//! hash tells a damaged one from a whole one. It does not stop a program of the
//! user that means harm, which could as well change Parlo.

use std::fmt::Write as _;
use std::hash::{Hash as _, Hasher};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::{fs, io};

use sha2::{Digest as _, Sha256};
use wasmtime::component::Component;
use wasmtime::{Engine, Result};

pub(super) struct Cache(Mutex<Folder>);

/// Of this engine. Held by one thread at a time: a second one that wants the
/// same plugin finds it compiled.
pub(super) struct Folder(PathBuf);

impl Cache {
    /// Also deletes what other engines left, as a Parlo with another Wasmtime.
    pub(super) fn open(folder: PathBuf, engine: &Engine) -> Self {
        let mut key = Digest(Sha256::new());
        engine.precompile_compatibility_hash().hash(&mut key);
        let name = hex(key.0);
        if let Err(error) = fs::create_dir_all(folder.join(&name)) {
            log::warn!("no compiled plugin can be kept: {error}");
        }
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            if entry.file_name() != name.as_str() {
                forgiving(fs::remove_dir_all(entry.path()));
            }
        }
        Self(Mutex::new(Folder(folder.join(name))))
    }

    /// Waits for whoever compiles now.
    pub(super) fn open_folder(&self) -> MutexGuard<'_, Folder> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Folder {
    /// The component `wasm`, compiled now if it was not before. Older versions
    /// of the plugin are deleted.
    pub(super) fn load(&self, engine: &Engine, plugin: &str, wasm: &[u8]) -> Result<Component> {
        let folder = self.0.join(plugin);
        let wanted = hex(Sha256::new_with_prefix(wasm));
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let hashes = path.extension().is_some_and(|it| it == "cwasm");
            let hashes = path.file_stem().filter(|_| hashes);
            let hashes = hashes.and_then(|it| it.to_str()?.split_once('-'));
            match hashes {
                Some((component, artifact)) if component == wanted => {
                    match read(engine, &path, artifact) {
                        Ok(component) => return Ok(component),
                        Err(error) => log::warn!("compiling a plugin again: {error:#}"),
                    }
                }
                _ => {}
            }
            // Damaged, or left by a crash. Or the version an update replaces:
            // while that one is loaded it stays, until the next launch.
            forgiving(fs::remove_file(path));
        }
        let artifact = engine.precompile_component(wasm)?;
        let hash = hex(Sha256::new_with_prefix(&artifact));
        let path = folder.join(format!("{wanted}-{hash}.cwasm"));
        let stored = fs::create_dir_all(&folder).and_then(|()| store(&path, &artifact));
        match stored
            .map_err(Into::into)
            .and_then(|()| read(engine, &path, &hash))
        {
            Ok(component) => Ok(component),
            Err(error) => {
                log::warn!("a compiled plugin is not kept: {error:#}");
                // SAFETY: this engine has just compiled it, and nothing else
                // had it since.
                unsafe { Component::deserialize(engine, &artifact) }
            }
        }
    }

    pub(super) fn forget(&self, plugin: &str) -> io::Result<()> {
        match fs::remove_dir_all(self.0.join(plugin)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            removed => removed,
        }
    }
}

fn read(engine: &Engine, path: &Path, hash: &str) -> Result<Component> {
    let mut digest = Digest(Sha256::new());
    io::copy(&mut fs::File::open(path)?, &mut digest)?;
    wasmtime::ensure!(hex(digest.0) == hash, "the compiled file is damaged");
    // SAFETY: the file is what this engine compiled, whole: only `store`
    // writes here, and its hash is right.
    unsafe { Component::deserialize_file(engine, path) }
}

/// The file is there whole or not at all, also after a crash or a power loss.
/// The name it is written under is nobody else's, in this process or another.
fn store(path: &Path, artifact: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let partial = path.with_extension(format!("{}-{next}.partial", std::process::id()));
    let stored = (|| {
        let mut file = fs::File::create_new(&partial)?;
        file.write_all(artifact)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&partial, path)
    })();
    if stored.is_err() {
        let _ = fs::remove_file(&partial);
    }
    stored
}

/// For files nothing reads any more: they only take room.
fn forgiving(removed: io::Result<()>) {
    if let Err(error) = removed {
        log::info!("an old compiled plugin stays for now: {error}");
    }
}

fn hex(digest: Sha256) -> String {
    let mut text = String::with_capacity(64);
    for byte in digest.finalize() {
        // Writing to a string cannot fail.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Feeds a file, or a `Hash`, into SHA-256: the standard hasher may change with Rust.
struct Digest(Sha256);

impl io::Write for Digest {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Hasher for Digest {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(&self) -> u64 {
        // Nothing asks for it: the digest is the key.
        0
    }
}
