//! Which program a command of the manifest is, and whether the user approved
//! it as it is now.
//!
//! The manifest gives a bare name; the file it stands for is looked for here,
//! shown to the user whole, and kept with a digest of its contents. Another
//! path or other contents ask again. Shells and interpreters are refused, since
//! with one the plugin would choose what runs. A script with a `#!` line is
//! not one: its text is what the user approved.
//!
//! Everything here reads files, so it belongs on a thread that may block.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::secrets::refused;
use super::{hex, stored};
use crate::plugins::manifest::fault;
use crate::plugins::types::{Error, code};

/// An entry of `commands` of the capability `process:exec`.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Command {
    /// What `process.run` calls it, and the program's own name where no other
    /// is given.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linux: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macos: Option<String>,
    /// A variable of the environment that names the program instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_override: Option<String>,
    /// Variables the program does not get.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_remove: Vec<String>,
}

impl Command {
    /// Whether what `other` may run was agreed to with this one: a variable
    /// the program would get now is something new.
    pub fn covers(&self, other: &Self) -> bool {
        let named = |command: &Self| {
            (
                command.name.clone(),
                command.windows.clone(),
                command.linux.clone(),
                command.macos.clone(),
            )
        };
        named(self) == named(other)
            && (other.env_override.is_none() || self.env_override == other.env_override)
            && self
                .env_remove
                .iter()
                .all(|name| other.env_remove.contains(name))
    }

    /// The program's name on this system.
    pub fn program(&self) -> &str {
        let own = if cfg!(windows) {
            &self.windows
        } else if cfg!(target_os = "macos") {
            &self.macos
        } else {
            &self.linux
        };
        own.as_deref().unwrap_or(&self.name)
    }
}

/// Whether this can be a program's name in a manifest: no path, no extension
/// of a script.
pub fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !name.ends_with('.')
        && !is_interpreter(Path::new(name))
}

/// Whether this can be a variable's name.
pub fn is_variable(name: &str) -> bool {
    !name.starts_with(|c: char| c.is_ascii_digit())
        && (1..=100).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub const NOT_A_PROGRAM: &str = "Parlo only runs programs, and no .cmd or .bat file.";
pub const INTERPRETER: &str =
    "This is a shell or an interpreter, with which the plugin could run anything.";
pub const IN_REACH: &str = "This program is in a folder where plugins can write.";
pub const NOT_READ: &str = "Parlo could not read this program.";
pub const ODD_PATH: &str = "The path of this program has characters that cannot be shown.";

/// Why there is no program to run or to ask about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum No {
    Missing,
    /// Why, for the user.
    Refused(&'static str),
}

impl From<No> for Error {
    fn from(no: No) -> Self {
        match no {
            No::Missing => Error::new(code::NOT_FOUND, "the program is not on this computer"),
            No::Refused(reason) => refused(reason, "Parlo does not run this program"),
        }
    }
}

/// Where programs are looked for.
#[derive(Clone, Copy)]
pub struct Surroundings<'a> {
    pub variable: &'a dyn Fn(&str) -> Option<std::ffi::OsString>,
    /// Folders where a plugin can write: Parlo's own state and cache, and every
    /// folder a plugin was given.
    pub writable: &'a [PathBuf],
}

/// A program as it is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Whole. This is what runs.
    pub path: String,
    /// Where its links lead; the same as `path` without any.
    pub target: String,
    /// Its size and times: when they are the same, so are the contents.
    stamp: String,
    /// The SHA-256 of the contents, once somebody read them.
    contents: Option<String>,
}

impl Found {
    /// What the user reads before allowing it.
    pub fn shown(&self) -> String {
        if self.path == self.target {
            self.path.clone()
        } else {
            format!("{} → {}", self.path, self.target)
        }
    }

    fn contents(&mut self) -> Result<String, No> {
        if self.contents.is_none() {
            let read = || {
                let mut digest = Sha256::new();
                let mut file = File::open(&self.target)?;
                let mut buffer = vec![0; 256 * 1024];
                loop {
                    match file.read(&mut buffer)? {
                        0 => return io::Result::Ok(hex(&digest.finalize())),
                        read => digest.update(&buffer[..read]),
                    }
                }
            };
            self.contents = Some(read().map_err(|_| No::Refused(NOT_READ))?);
        }
        Ok(self.contents.clone().unwrap_or_default())
    }
}

/// Looks for the program: the one the command's variable names, else the first
/// of its name in `PATH`. Never in the current folder.
pub fn find(command: &Command, around: Surroundings<'_>) -> Result<Found, No> {
    let named = command
        .env_override
        .as_deref()
        .and_then(around.variable)
        .filter(|value| !value.is_empty());
    let name = named.as_deref().unwrap_or(OsStr::new(command.program()));
    let path = Path::new(name);
    let path = if path.is_absolute() {
        let mut path = path.to_owned();
        if cfg!(windows) && path.extension().is_none() {
            path.set_extension("exe");
        }
        path
    } else if path.components().count() == 1
        && matches!(path.components().next(), Some(Component::Normal(_)))
    {
        in_path(name, (around.variable)("PATH").as_deref())?
    } else {
        // From which folder, nobody could say.
        return Err(No::Missing);
    };
    check(&path, around.writable)
}

fn in_path(name: &OsStr, folders: Option<&OsStr>) -> Result<PathBuf, No> {
    let mut script = false;
    for folder in std::env::split_paths(folders.unwrap_or_default()) {
        if !folder.is_absolute() {
            continue;
        }
        let path = folder.join(name);
        if !cfg!(windows) {
            if is_program(&path) {
                return Ok(path);
            }
            continue;
        }
        let with = |extension: &str| {
            let mut path = path.clone().into_os_string();
            path.push(extension);
            PathBuf::from(path)
        };
        let exe = if has_extension(&path, "exe") {
            path.clone()
        } else {
            with(".exe")
        };
        if is_program(&exe) {
            return Ok(exe);
        }
        script |= [".cmd", ".bat", ".ps1"]
            .iter()
            .any(|extension| with(extension).is_file());
    }
    Err(if script {
        No::Refused(NOT_A_PROGRAM)
    } else {
        No::Missing
    })
}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(path: &Path) -> bool {
    path.is_file()
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|own| own.eq_ignore_ascii_case(extension))
}

fn check(path: &Path, writable: &[PathBuf]) -> Result<Found, No> {
    if !is_program(path) {
        return Err(No::Missing);
    }
    let target = path.canonicalize().map_err(|_| No::Refused(NOT_READ))?;
    if cfg!(windows)
        && ![path, &target]
            .iter()
            .all(|path| has_extension(path, "exe"))
    {
        return Err(No::Refused(NOT_A_PROGRAM));
    }
    if is_interpreter(path) || is_interpreter(&target) {
        return Err(No::Refused(INTERPRETER));
    }
    // A folder that does not exist holds no program.
    let inside = |folder: &PathBuf| {
        folder
            .canonicalize()
            .is_ok_and(|folder| target.starts_with(folder))
            || path.starts_with(folder)
    };
    if writable.iter().any(inside) {
        return Err(No::Refused(IN_REACH));
    }
    let mut start = [0; 4];
    let read = File::open(&target).and_then(|mut file| file.read(&mut start));
    let read = read.map_err(|_| No::Refused(NOT_READ))?;
    if !starts_a_program(&start[..read]) {
        return Err(No::Refused(NOT_A_PROGRAM));
    }
    let text = |path: &Path| {
        path.to_str()
            .map(plain)
            .filter(|path| fault(path).is_none())
            .ok_or(No::Refused(ODD_PATH))
    };
    Ok(Found {
        path: text(path)?,
        target: text(&target)?,
        stamp: stamp(&target).map_err(|_| No::Refused(NOT_READ))?,
        contents: None,
    })
}

/// A path as people write it, without what Windows puts before a resolved one.
fn plain(path: &str) -> String {
    match path.strip_prefix(r"\\?\") {
        Some(rest) if rest.starts_with("UNC\\") => format!(r"\\{}", &rest[4..]),
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        _ => path.to_owned(),
    }
}

/// Whether the system runs a file that starts so by itself. A text without
/// `#!` would be handed to a shell.
fn starts_a_program(start: &[u8]) -> bool {
    if cfg!(windows) {
        return start.starts_with(b"MZ");
    }
    let mach = [
        [0xcf, 0xfa, 0xed, 0xfe],
        [0xce, 0xfa, 0xed, 0xfe],
        [0xca, 0xfe, 0xba, 0xbe],
    ];
    start.starts_with(b"#!") || start == b"\x7fELF" || mach.iter().any(|magic| start == magic)
}

/// Programs that run what their arguments say.
const INTERPRETERS: [&str; 62] = [
    "ash",
    "awk",
    "bash",
    "bun",
    "busybox",
    "cmd",
    "command",
    "conhost",
    "cscript",
    "csh",
    "dash",
    "deno",
    "doas",
    "elvish",
    "emacs",
    "env",
    "expect",
    "fish",
    "forfiles",
    "gawk",
    "groovy",
    "java",
    "javaw",
    "jshell",
    "julia",
    "ksh",
    "lua",
    "luajit",
    "mawk",
    "msbuild",
    "mshta",
    "nice",
    "node",
    "nodejs",
    "nohup",
    "npx",
    "nu",
    "osascript",
    "perl",
    "php",
    "pkexec",
    "powershell",
    "pwsh",
    "py",
    "python",
    "pythonw",
    "regsvr32",
    "ruby",
    "rundll32",
    "runas",
    "setsid",
    "sh",
    "ssh",
    "sudo",
    "tclsh",
    "timeout",
    "toybox",
    "vim",
    "wscript",
    "wsl",
    "xargs",
    "zsh",
];

fn is_interpreter(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    // `python3.13` and `lua5.4` are the same programs.
    let bare = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '-');
    INTERPRETERS.contains(&name) || INTERPRETERS.contains(&bare)
}

#[cfg(unix)]
fn stamp(path: &Path) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let file = path.metadata()?;
    // Nobody but the system sets the time of the change.
    Ok(format!(
        "{}:{}:{}:{}.{}",
        file.dev(),
        file.ino(),
        file.size(),
        file.ctime(),
        file.ctime_nsec()
    ))
}

#[cfg(windows)]
fn stamp(path: &Path) -> io::Result<String> {
    use std::os::windows::fs::MetadataExt;
    let file = path.metadata()?;
    Ok(format!(
        "{}:{}:{}",
        file.file_size(),
        file.creation_time(),
        file.last_write_time()
    ))
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS plugin_programs (
    plugin TEXT NOT NULL,
    command TEXT NOT NULL,
    path TEXT NOT NULL,
    target TEXT NOT NULL,
    contents TEXT NOT NULL,
    stamp TEXT NOT NULL,
    PRIMARY KEY (plugin, command)
) WITHOUT ROWID;
";

/// In the app's database.
pub fn ensure_table(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(SCHEMA)
}

/// Why the user is asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    New,
    /// The command stands for a program somewhere else.
    Moved,
    /// The same path, with other contents.
    Changed,
}

/// Whether the program may run. `Some` says what to ask the user about, on the
/// Plugins page and never from the call; the call is refused with
/// [`not_approved`].
pub fn standing(
    connection: &Connection,
    plugin: &str,
    command: &str,
    found: &mut Found,
) -> Result<Option<Why>, Error> {
    ensure_table(connection).map_err(stored)?;
    let approved = connection
        .prepare_cached(
            "SELECT path, target, contents, stamp FROM plugin_programs
             WHERE plugin = ?1 AND command = ?2",
        )
        .and_then(|mut statement| {
            statement
                .query_row([plugin, command], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                })
                .optional()
        })
        .map_err(stored)?;
    let Some((path, target, contents, stamp)) = approved else {
        return Ok(Some(Why::New));
    };
    if path != found.path || target != found.target {
        return Ok(Some(Why::Moved));
    }
    if stamp == found.stamp {
        return Ok(None);
    }
    if contents != found.contents()? {
        return Ok(Some(Why::Changed));
    }
    // Copied over with itself, or only touched.
    approve(connection, plugin, command, found)?;
    Ok(None)
}

pub fn not_approved(why: Why) -> Error {
    let reason = match why {
        Why::New => "Allow this program on the plugin's page first",
        Why::Moved | Why::Changed => "This program changed: allow it again on the plugin's page",
    };
    refused(
        reason,
        "the user has not approved this program as it is now",
    )
}

/// The user allowed what [`Found::shown`] said. `found` is the one that was
/// shown: what changed since then is asked about again.
pub fn approve(
    connection: &Connection,
    plugin: &str,
    command: &str,
    found: &mut Found,
) -> Result<(), Error> {
    let contents = found.contents()?;
    ensure_table(connection)
        .and_then(|()| {
            connection.execute(
                "INSERT INTO plugin_programs (plugin, command, path, target, contents, stamp)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT DO UPDATE SET path = excluded.path, target = excluded.target,
                     contents = excluded.contents, stamp = excluded.stamp",
                params![
                    plugin,
                    command,
                    found.path,
                    found.target,
                    contents,
                    found.stamp
                ],
            )
        })
        .map(drop)
        .map_err(stored)
}

/// The plugin is removed, or the user takes the permission back.
pub fn forget_plugin(connection: &Connection, plugin: &str) -> Result<(), Error> {
    ensure_table(connection)
        .and_then(|()| {
            connection.execute("DELETE FROM plugin_programs WHERE plugin = ?1", [plugin])
        })
        .map(drop)
        .map_err(stored)
}

/// Keeps a program as it was checked until it has started. Windows holds the
/// file against a change; elsewhere the moment between the two stays open.
pub struct Held {
    _file: Option<File>,
}

impl Held {
    /// Holds the program and checks that it is still the one that was found.
    pub fn hold(found: &Found) -> Result<Self, Error> {
        let target = Path::new(&found.target);
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 1;
            let file = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(target)
                .map_err(|_| No::Refused(NOT_READ))?;
            Some(file)
        };
        #[cfg(not(windows))]
        let file = None;
        if stamp(target).ok().as_ref() != Some(&found.stamp) {
            return Err(not_approved(Why::Changed));
        }
        Ok(Self { _file: file })
    }
}
