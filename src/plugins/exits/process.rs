//! `process.run`: a program the user approved, run once, with its outputs cut
//! and everything it started ended with it.
//!
//! Arguments go to the program as they are: there is no shell, and nothing
//! expands them. A text that must not stand on a command line, where every
//! program of the user can read it, goes in a private file.

use std::fs::{File, OpenOptions};
use std::future::Future;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::oneshot;

use super::program::{Found, Held};
use super::random;
use super::web::{cancelled, timed_out};
use crate::plugins::types::{Argument, Error, Ran, code};

#[cfg_attr(windows, path = "process/windows.rs")]
#[cfg_attr(unix, path = "process/unix.rs")]
mod tree;

use tree::Tree;

pub const LONGEST: Duration = Duration::from_secs(5 * 60);
const DEFAULT_TIME: Duration = Duration::from_secs(30);
/// Of each output, and what is kept when the plugin does not say.
pub const MAX_OUTPUT: u64 = 16 * 1024 * 1024;
const DEFAULT_OUTPUT: u64 = 1024 * 1024;
const MAX_ARGUMENTS: usize = 256;
/// Characters of the whole command line: Windows takes 32,767 with the program
/// and the quotes.
const MAX_LINE: usize = 30_000;
/// How long an output may stay open after its program ended. Only something
/// that left the tree holds one.
const LAST_WORDS: Duration = Duration::from_secs(1);

/// What to run, already checked: see [`super::program`].
pub struct Run {
    pub program: Found,
    pub arguments: Vec<Argument>,
    pub env_remove: Vec<String>,
    /// Where it starts. One of the user's own, such as the home folder.
    pub folder: PathBuf,
    /// Where the files of [`Argument::File`] are put, a folder only the host
    /// uses. [`sweep`] empties it at the start.
    pub private: PathBuf,
    pub timeout_ms: Option<u64>,
    pub max_output: Option<u64>,
}

/// Runs it. Ended by `stop` or by its time, or dropped, it takes along all it
/// started. A program that ends with an error is an answer.
pub async fn run(run: Run, stop: impl Future<Output = ()>) -> Result<Ran, Error> {
    let time = run
        .timeout_ms
        .map_or(DEFAULT_TIME, Duration::from_millis)
        .min(LONGEST);
    let work = async {
        // Checking and starting a program read the disk.
        let mut running = tokio::task::spawn_blocking(move || Running::start(run))
            .await
            .map_err(|_| failed())??;
        let ended = (&mut running.ended).await.map_err(|_| failed())?;
        let status = ended.map_err(|_| failed())?;
        Ok(Ran {
            exit: status.code().map(i64::from),
            stdout: running.stdout.text().await,
            stderr: running.stderr.text().await,
        })
    };
    tokio::select! {
        biased;
        () = stop => Err(cancelled()),
        done = tokio::time::timeout(time, work) => done.unwrap_or_else(|_| Err(timed_out())),
    }
}

fn failed() -> Error {
    Error::new(code::FAILED, "the program could not be run")
}

/// A program under way. Dropped, it ends the program first and then removes its
/// files: the fields go in this order.
struct Running {
    /// Held only to end it.
    _tree: Ending,
    ended: oneshot::Receiver<io::Result<ExitStatus>>,
    stdout: Output,
    stderr: Output,
    _files: Vec<PrivateFile>,
}

struct Ending(Arc<Tree>);

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.end();
    }
}

impl Running {
    fn start(run: Run) -> Result<Self, Error> {
        if run.arguments.len() > MAX_ARGUMENTS {
            return Err(Error::new(code::TOO_LARGE, "too many arguments"));
        }
        let mut command = std::process::Command::new(&run.program.path);
        let mut files = Vec::new();
        let mut line = 0;
        for argument in &run.arguments {
            let argument = match argument {
                Argument::Text(text) => text.clone(),
                Argument::File { file } => {
                    let file = PrivateFile::write(&run.private, file)
                        .map_err(|_| Error::new(code::FAILED, "a file could not be written"))?;
                    let path = file.path().ok_or_else(failed)?;
                    files.push(file);
                    path
                }
            };
            if argument.contains('\0') {
                return Err(Error::new(code::INVALID_PARAMS, "an argument has a NUL"));
            }
            // A quote or a backslash may take two.
            line += argument.encode_utf16().count() + 3;
            line += argument.bytes().filter(|b| b"\"\\".contains(b)).count();
            command.arg(argument);
        }
        if line > MAX_LINE {
            return Err(Error::new(code::TOO_LARGE, "the arguments are too long"));
        }
        command
            .current_dir(&run.folder)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in &run.env_remove {
            command.env_remove(name);
        }
        let most = run
            .max_output
            .unwrap_or(DEFAULT_OUTPUT)
            .min(MAX_OUTPUT)
            .try_into()
            .unwrap_or(usize::MAX);

        let held = Held::hold(&run.program)?;
        let (tree, mut child) = Tree::spawn(&mut command).map_err(|error| {
            // Neither says the path: the system's text may.
            if error.kind() == io::ErrorKind::NotFound {
                Error::new(code::NOT_FOUND, "the program is not on this computer")
            } else {
                failed()
            }
        })?;
        drop(held);
        let tree = Arc::new(tree);
        let ending = Ending(Arc::clone(&tree));
        let stdout = Output::read(child.stdout.take(), most)?;
        let stderr = Output::read(child.stderr.take(), most)?;
        let (tell, ended) = oneshot::channel();
        thread(move || {
            let _ = tell.send(tree.wait(child));
        })?;
        Ok(Self {
            _tree: ending,
            ended,
            stdout,
            stderr,
            _files: files,
        })
    }
}

fn thread(work: impl FnOnce() + Send + 'static) -> Result<(), Error> {
    std::thread::Builder::new()
        .name("plugin command".to_owned())
        .spawn(work)
        .map(drop)
        .map_err(|_| failed())
}

/// An output of the program, read to its end and kept up to a size, so that a
/// program that says more does not wait for a reader for ever.
struct Output {
    kept: Arc<Mutex<Vec<u8>>>,
    done: oneshot::Receiver<()>,
}

impl Output {
    fn read(pipe: Option<impl Read + Send + 'static>, most: usize) -> Result<Self, Error> {
        let mut pipe = pipe.ok_or_else(failed)?;
        let kept = Arc::<Mutex<Vec<u8>>>::default();
        let (tell, done) = oneshot::channel();
        let filled = Arc::clone(&kept);
        thread(move || {
            let mut buffer = [0; 16 * 1024];
            loop {
                match pipe.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        let mut kept = filled.lock().unwrap_or_else(PoisonError::into_inner);
                        let room = most - kept.len();
                        kept.extend_from_slice(&buffer[..read.min(room)]);
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            let _ = tell.send(());
        })?;
        Ok(Self { kept, done })
    }

    async fn text(&mut self) -> String {
        let _ = tokio::time::timeout(LAST_WORDS, &mut self.done).await;
        let kept = std::mem::take(&mut *self.kept.lock().unwrap_or_else(PoisonError::into_inner));
        String::from_utf8_lossy(&kept).into_owned()
    }
}

/// A text for the program alone, deleted with the call.
struct PrivateFile(PathBuf);

impl PrivateFile {
    fn write(folder: &Path, text: &str) -> io::Result<Self> {
        private_folder(folder)?;
        let name = random::<16>().map_err(io::Error::other)?;
        let path = folder.join(format!("{name}.txt"));
        let mut file = private_file(&path)?;
        let written = Self(path);
        file.write_all(text.as_bytes())?;
        Ok(written)
    }

    /// `None` for one the host cannot write in an argument.
    fn path(&self) -> Option<String> {
        self.0.to_str().map(str::to_owned)
    }
}

impl Drop for PrivateFile {
    fn drop(&mut self) {
        if std::fs::remove_file(&self.0).is_ok() {
            return;
        }
        // Windows keeps the file while a program that was just ended goes.
        let path = std::mem::take(&mut self.0);
        let _ = thread(move || {
            for _ in 0..50 {
                std::thread::sleep(Duration::from_millis(100));
                if std::fs::remove_file(&path).is_ok() || !path.exists() {
                    return;
                }
            }
        });
    }
}

/// Removes the files a killed Parlo left, before any command runs.
pub fn sweep(private: &Path) {
    for file in std::fs::read_dir(private).into_iter().flatten().flatten() {
        let _ = std::fs::remove_file(file.path());
    }
}

/// Makes a folder that only the user opens.
pub(super) fn private_folder(folder: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

fn private_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}
