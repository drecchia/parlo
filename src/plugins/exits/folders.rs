//! The folders a user grants a plugin in a setting of type `folder`, and what
//! of them it reaches.
//!
//! A plugin names a folder by its `root` and a file by a path inside it. Both
//! are checked twice: as they are written, and once every link is followed, for
//! a link can lead anywhere. In that order: to ask the system about a path can
//! mean to ask another computer, which then learns the path and who asks. What lies in a folder of Parlo's own, or in one
//! that holds credentials, is never reached, not even when the user granted a
//! folder around it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use self::written::{Target, Written, joined};
use super::hex;
use crate::plugins::authorize::out_of_scope;
use crate::plugins::manifest::{Setting, is_device};
use crate::plugins::types::{Error, FileEntry, FileList, Folder, code};

/// Folders that hold keys and logins, wherever they are.
const CREDENTIALS: [&str; 5] = [".ssh", ".gnupg", ".aws", ".kube", ".docker"];
/// Folders whose files are programs that start by themselves. They can be read,
/// not written.
const STARTS: [&str; 5] = [
    "PowerShell",
    "WindowsPowerShell",
    "LaunchAgents",
    "LaunchDaemons",
    "autostart",
];
/// Links followed on the way to a file, as systems have it.
const MAX_LINKS: usize = 40;
/// Bytes of a path, and of a name in it.
const MAX_PATH: usize = 1024;
const MAX_NAME: usize = 255;
/// Entries of one page.
const MOST: usize = 1000;

/// What the setting holds: only the host reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Granted {
    /// The one in use; without it the default is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub now: Option<PathBuf>,
    /// Those that can only be read: chosen before, or added to a list.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<PathBuf>,
}

impl Granted {
    pub fn read(value: Option<&Value>) -> Self {
        let read = value.and_then(|value| Self::deserialize(value).ok());
        read.unwrap_or_default()
    }

    /// Uses `folder` from now on, or the default. The one before stays readable
    /// while it is there.
    pub fn choose(mut self, setting: &Setting, folder: Option<PathBuf>) -> Self {
        let before = self.now.take().or_else(|| default(setting));
        self.now = folder;
        let now = self.now.clone().or_else(|| default(setting));
        self.also.retain(|also| Some(also) != now.as_ref());
        if let Some(before) = before
            && Some(&before) != now.as_ref()
            && before.is_dir()
            && !self.also.contains(&before)
        {
            self.also.insert(0, before);
        }
        self
    }

    pub fn with(mut self, folder: PathBuf) -> Self {
        if !self.also.contains(&folder) {
            self.also.push(folder);
        }
        self
    }

    pub fn take_away(mut self, folder: &Path) -> Self {
        self.also.retain(|also| also != folder);
        self
    }
}

/// One folder a plugin may use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
    /// The same for a folder as long as it is where it is: records name files
    /// by it.
    pub id: String,
    pub path: PathBuf,
    pub writable: bool,
}

impl Root {
    fn new(path: PathBuf, writable: bool) -> Self {
        let digest = Sha256::digest(path.as_os_str().as_encoded_bytes());
        Self {
            id: format!("r_{}", hex(&digest[..8])),
            path,
            writable,
        }
    }

    /// One with an id a story can write.
    pub fn of_story(path: PathBuf, writable: bool) -> Self {
        Self {
            id: "folder".to_owned(),
            path,
            writable,
        }
    }

    pub fn told(&self) -> Folder {
        let name = self.path.file_name().unwrap_or(self.path.as_os_str());
        Folder {
            root: self.id.clone(),
            name: name.to_string_lossy().into_owned(),
            writable: self.writable,
        }
    }
}

/// The folder used while the user picked none.
pub fn default(setting: &Setting) -> Option<PathBuf> {
    in_documents(default_name(setting)?)
}

/// Where that lies in the user's documents, with `/`.
pub fn default_name(setting: &Setting) -> Option<&str> {
    setting.default.get("name")?.as_str()
}

pub fn in_documents(name: &str) -> Option<PathBuf> {
    let user = directories::UserDirs::new()?;
    let base = user.document_dir().unwrap_or_else(|| user.home_dir());
    Some(base.join(native(name)))
}

/// The folders a setting grants, the one in use first. `named` is what the
/// variable holds that the setting names.
pub fn roots(setting: &Setting, granted: Granted, named: Option<std::ffi::OsString>) -> Vec<Root> {
    let mut roots: Vec<Root> = Vec::new();
    let mut add = |root: Root| {
        if root.path.is_absolute() && !roots.iter().any(|known| known.id == root.id) {
            roots.push(root);
        }
    };
    if let Some(now) = granted.now.or_else(|| default(setting)) {
        add(Root::new(now, true));
    }
    for path in granted.also {
        add(Root::new(path, false));
    }
    for path in named.iter().flat_map(std::env::split_paths) {
        add(Root::new(path, false));
    }
    roots
}

/// What asks the system where a path leads, which can reach another computer.
trait Disk: Send + Sync {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        fs::canonicalize(path)
    }

    /// Whether something is there, be it a link that leads nowhere.
    fn is_there(&self, path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok()
    }

    /// Where a link leads, as it is written. None for anything else.
    fn link(&self, path: &Path) -> io::Result<Option<PathBuf>> {
        match fs::symlink_metadata(path) {
            Ok(about) if about.is_symlink() => fs::read_link(path).map(Some),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

struct System;

impl Disk for System {}

/// What no plugin reaches: Parlo's own folders, and credentials.
#[derive(Clone)]
pub struct Fence {
    own: Vec<PathBuf>,
    disk: std::sync::Arc<dyn Disk>,
}

impl Fence {
    pub fn new(own: &[PathBuf]) -> Self {
        Self::on(std::sync::Arc::new(System), own)
    }

    fn on(disk: std::sync::Arc<dyn Disk>, own: &[PathBuf]) -> Self {
        let real = |own: &PathBuf| disk.canonicalize(own).unwrap_or_else(|_| own.clone());
        Self {
            own: own.iter().map(real).collect(),
            disk,
        }
    }

    /// The path with every link followed. Its end need not exist, but then it
    /// leads through no link that leads nowhere: whoever writes there would be
    /// sent on.
    fn real(&self, path: &Path) -> io::Result<PathBuf> {
        let mut there = path;
        let mut rest = Vec::new();
        loop {
            match self.disk.canonicalize(there) {
                Ok(mut real) => {
                    real.extend(rest.iter().rev());
                    return Ok(real);
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    if self.disk.is_there(there) {
                        // A link to nowhere, unless it was made between the two
                        // looks: a plugin writes two files of a new folder at once.
                        self.disk.canonicalize(there)?;
                        continue;
                    }
                    let (Some(name), Some(parent)) = (there.file_name(), there.parent()) else {
                        return Err(error);
                    };
                    rest.push(name.to_owned());
                    there = parent;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// The place these plain names lead to in `base`, a folder without links,
    /// with each link on the way followed. None when one leads out of the
    /// folder, which is not followed: it can lead to another computer. The user
    /// may have another name for the folder, `alias`, that a link goes by.
    fn follow(&self, base: &Path, alias: &Path, names: &[String]) -> Option<PathBuf> {
        let folders = [base, alias].map(Written::of);
        let mut at: Vec<String> = Vec::new();
        // The last one first.
        let mut left: Vec<String> = names.iter().rev().cloned().collect();
        let mut links = 0;
        while let Some(name) = left.pop() {
            if name == ".." {
                at.pop()?;
                continue;
            }
            at.push(name);
            let Some(target) = self.disk.link(&joined(base, &at)).ok()? else {
                continue;
            };
            links += 1;
            if links > MAX_LINKS {
                return None;
            }
            at.pop();
            match Target::read(&target)? {
                Target::Whole(target) => {
                    let mut folders = folders.iter().flatten();
                    let names = folders.find_map(|folder| folder.names_to(&target))?;
                    at.clear();
                    left.extend(names.iter().rev().cloned());
                }
                Target::Steps(steps) => left.extend(steps.into_iter().rev()),
            }
        }
        Some(joined(base, &at))
    }

    /// The path of these plain names in `base`, which has no links, with every
    /// link followed.
    fn real_in(&self, base: &Path, alias: &Path, names: &[String]) -> Result<PathBuf, Error> {
        let there = self.follow(base, alias, names).ok_or_else(out_of_scope)?;
        let real = self.real(&there).map_err(|_| out_of_scope())?;
        (real.starts_with(base) && self.lets(&real))
            .then_some(real)
            .ok_or_else(out_of_scope)
    }

    /// `real` has no links left.
    fn lets(&self, real: &Path) -> bool {
        !self.own.iter().any(|own| real.starts_with(own))
            && !real.components().any(|part| {
                let part = part.as_os_str();
                CREDENTIALS
                    .iter()
                    .any(|name| part.eq_ignore_ascii_case(name))
            })
    }

    /// Whether the user can grant this folder.
    pub fn may_grant(&self, folder: &Path) -> bool {
        folder.is_absolute() && self.real(folder).is_ok_and(|real| self.lets(&real))
    }
}

/// A path in a folder, checked. What lies there may be nothing yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// Without links.
    pub real: PathBuf,
    /// As the plugin names it.
    pub path: String,
}

/// The place `path` names in `root`.
pub fn place(root: &Root, path: &str, fence: &Fence) -> Result<Place, Error> {
    check(path)?;
    let base = fence.real(&root.path).map_err(|_| out_of_scope())?;
    let names: Vec<String> = path.split('/').map(str::to_owned).collect();
    Ok(Place {
        real: fence.real_in(&base, &root.path, &names)?,
        path: path.to_owned(),
    })
}

/// The place a whole path names, if it lies in one of the folders. One outside
/// gets the same answer whether it is there or not, and the system is not asked
/// about it.
pub fn whole(roots: &[Root], path: &str, fence: &Fence) -> Result<Place, Error> {
    if path.len() > 4 * MAX_PATH {
        return Err(out_of_scope());
    }
    let asked = Written::read(path).ok_or_else(out_of_scope)?;
    Ok(Place {
        real: granted(roots, &asked, fence)?,
        path: path.to_owned(),
    })
}

/// Where a file that was opened in one of the folders is now, if it still lies
/// in one.
pub fn still(roots: &[Root], real: &Path, fence: &Fence) -> Result<PathBuf, Error> {
    let asked = Written::of(real).ok_or_else(out_of_scope)?;
    granted(roots, &asked, fence)
}

fn granted(roots: &[Root], asked: &Written, fence: &Fence) -> Result<PathBuf, Error> {
    for root in roots {
        let Ok(base) = fence.real(&root.path) else {
            continue;
        };
        // The name the user has for the folder, and the one it has without links.
        let folders = [&root.path, &base].map(|folder| Written::of(folder));
        let names = folders
            .iter()
            .flatten()
            .find_map(|folder| folder.names_to(asked));
        let Some(names) = names.filter(|names| !names.is_empty()) else {
            continue;
        };
        if let Ok(real) = fence.real_in(&base, &root.path, names) {
            return Ok(real);
        }
    }
    Err(out_of_scope())
}

fn native(path: &str) -> PathBuf {
    path.split('/').collect()
}

fn check(path: &str) -> Result<(), Error> {
    let whole = !path.is_empty() && path.len() <= MAX_PATH && path.split('/').all(is_name);
    whole.then_some(()).ok_or_else(|| {
        Error::new(
            code::INVALID_PARAMS,
            "write a path inside the folder, with `/` and without `..`",
        )
    })
}

/// Whether this is the name of a file, and nothing more: no way to another
/// folder, and not a drive, a stream of another file, or a device. What one
/// system does not take is a name on none, but for the colon, which the files of
/// the others may well have.
fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && !name.ends_with(['.', ' '])
        && !name.contains(|c: char| c.is_control() || r#"/\<>"|?*"#.contains(c))
        && !(cfg!(windows) && name.contains(':'))
        && !is_device(name)
}

fn failed(error: &io::Error) -> Error {
    match error.kind() {
        ErrorKind::NotFound => Error::new(code::NOT_FOUND, "there is no such file"),
        ErrorKind::AlreadyExists => Error::new(code::EXISTS, "there is such a file already"),
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
            Error::new(code::FULL, "the disk is full")
        }
        // The system's own words can name the path.
        _ => Error::new(
            code::REFUSED,
            format!("the system refused it: {:?}", error.kind()),
        ),
    }
}

/// The file at a place, open, with its size. A folder is `not-a-file`.
pub fn open(place: &Place) -> Result<(File, u64), Error> {
    let not_a_file = || Error::new(code::NOT_A_FILE, "the path names no file");
    // Before opening it: a pipe would hold the thread until someone writes.
    let about = fs::metadata(&place.real).map_err(|error| failed(&error))?;
    if !about.is_file() {
        return Err(not_a_file());
    }
    Ok((open_real(&place.real)?, about.len()))
}

/// The file at a path that was checked and has no links.
pub fn open_real(real: &Path) -> Result<File, Error> {
    let file = File::open(real).map_err(|error| failed(&error))?;
    still_at(&file, real)?;
    Ok(file)
}

/// Refuses a file that is not the one at `real`: whoever can also write in the
/// folder may have put a link on the way once the path was checked.
fn still_at(file: &File, real: &Path) -> Result<(), Error> {
    is_at(file, real)
        .unwrap_or_default()
        .then_some(())
        .ok_or_else(out_of_scope)
}

#[cfg(windows)]
fn is_at(file: &File, real: &Path) -> io::Result<bool> {
    use std::os::windows::ffi::OsStringExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;

    let mut path = vec![0_u16; 2 * MAX_PATH];
    loop {
        // SAFETY: the handle is open as long as `file`, and the system writes no
        // more than the length it is given.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle().cast(),
                path.as_mut_ptr(),
                path.len() as u32,
                0,
            )
        } as usize;
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        if let Some(path) = path.get(..length) {
            // `real` is what the same call answered for the folder.
            return Ok(Path::new(&std::ffi::OsString::from_wide(path)) == real);
        }
        path.resize(length + 1, 0);
    }
}

#[cfg(not(windows))]
fn is_at(file: &File, real: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;

    let (open, there) = (file.metadata()?, fs::symlink_metadata(real)?);
    Ok((open.dev(), open.ino()) == (there.dev(), there.ino()) && fs::canonicalize(real)? == real)
}

/// One page of what is in a folder, or in the root itself. What leads out of
/// it, or has a name no other call takes, is left out.
pub fn list(
    root: &Root,
    path: Option<&str>,
    after: Option<&str>,
    limit: usize,
    fence: &Fence,
) -> Result<FileList, Error> {
    let folder = match path {
        Some(path) => place(root, path, fence)?.real,
        None => {
            let real = fence.real(&root.path).map_err(|_| out_of_scope())?;
            fence.lets(&real).then_some(real).ok_or_else(out_of_scope)?
        }
    };
    let mut names = Vec::new();
    for entry in fs::read_dir(folder).map_err(|error| failed(&error))? {
        let name = entry.map_err(|error| failed(&error))?.file_name();
        if let Some(name) = name.to_str().filter(|name| is_name(name)) {
            let path = path.map_or_else(|| name.to_owned(), |folder| format!("{folder}/{name}"));
            if after.is_none_or(|after| path.as_str() > after) {
                names.push(path);
            }
        }
    }
    names.sort();
    let limit = limit.clamp(1, MOST);
    let mut entries: Vec<FileEntry> = Vec::new();
    let mut names = names.into_iter();
    for path in names.by_ref() {
        let Ok(there) = place(root, &path, fence) else {
            continue;
        };
        let Ok(about) = fs::metadata(&there.real) else {
            continue;
        };
        if entries.len() == limit {
            let after = entries.last().map(|entry| entry.path.clone());
            return Ok(FileList { entries, after });
        }
        let modified = about.modified().ok();
        let modified = modified.and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
        entries.push(FileEntry {
            path,
            folder: about.is_dir(),
            size: if about.is_dir() { 0 } else { about.len() },
            modified_at: modified
                .and_then(|at| at.as_millis().try_into().ok())
                .unwrap_or_default(),
        });
    }
    Ok(FileList {
        entries,
        after: None,
    })
}

fn writable(root: &Root) -> Result<(), Error> {
    root.writable
        .then_some(())
        .ok_or_else(|| Error::new(code::REFUSED, "this folder can only be read"))
}

/// Whether a file there could be one that the system or a shell runs by itself.
/// What is hidden in the folder is someone's settings.
fn starts_by_itself(there: &Place) -> bool {
    let mut before = None;
    there.path.split('/').any(|name| name.starts_with('.'))
        || there.real.components().any(|part| {
            let part = part.as_os_str();
            let in_programs = before.is_some_and(|before: &std::ffi::OsStr| {
                before.eq_ignore_ascii_case("Programs") && part.eq_ignore_ascii_case("Startup")
            });
            before = Some(part);
            in_programs || STARTS.iter().any(|name| part.eq_ignore_ascii_case(name))
        })
}

/// Makes the folders on the way, and says again where the path leads: one of
/// them may have been put there as a link in between.
fn prepared(root: &Root, path: &str, fence: &Fence) -> Result<Place, Error> {
    writable(root)?;
    let there = place(root, path, fence)?;
    if starts_by_itself(&there) {
        return Err(Error::new(
            code::REFUSED,
            "no plugin writes hidden files, or where programs start by themselves",
        ));
    }
    if let Some(folder) = there.real.parent() {
        fs::create_dir_all(folder).map_err(|error| failed(&error))?;
    }
    place(root, path, fence)
}

/// A new file, open for writing.
pub fn create(root: &Root, path: &str, fence: &Fence) -> Result<File, Error> {
    let there = prepared(root, path, fence)?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&there.real)
        .map_err(|error| failed(&error))?;
    still_at(&file, &there.real)?;
    Ok(file)
}

/// Writes a whole file over what is there, or nothing.
pub fn write(root: &Root, path: &str, text: &str, fence: &Fence) -> Result<(), Error> {
    let there = prepared(root, path, fence)?;
    if there.real.is_dir() {
        return Err(Error::new(code::NOT_A_FILE, "the path names a folder"));
    }
    let folder = there.real.parent().ok_or_else(out_of_scope)?;
    let (mut file, name) = tempfile_in(folder).map_err(|error| failed(&error))?;
    still_at(&file, &name)?;
    let written = {
        let written = file
            .write_all(text.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        let moved = written.and_then(|()| fs::rename(&name, &there.real));
        if moved.is_err() {
            let _ = fs::remove_file(&name);
        }
        moved
    };
    written.map_err(|error| failed(&error))
}

fn tempfile_in(folder: &Path) -> io::Result<(File, PathBuf)> {
    let random = super::random::<8>().map_err(|error| io::Error::other(error.message))?;
    let name = folder.join(format!(".parlo-{random}.part"));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&name)?;
    Ok((file, name))
}

/// What a program of the system may be handed: a text, or media whose content
/// is what its name says. Anything else is only shown in its folder.
pub fn is_harmless(place: &Place) -> bool {
    let extension = place.real.extension().and_then(|end| end.to_str());
    let extension = extension.unwrap_or_default().to_ascii_lowercase();
    let Ok((file, _)) = open(place) else {
        return false;
    };
    let mut start = Vec::new();
    if io::Read::read_to_end(&mut io::Read::take(file, 4096), &mut start).is_err() {
        return false;
    }
    let at = |from: usize, what: &[u8]| start.get(from..).is_some_and(|s| s.starts_with(what));
    match extension.as_str() {
        "md" | "txt" | "json" => !start.contains(&0),
        "ogg" | "opus" | "oga" => at(0, b"OggS"),
        "mp3" => at(0, b"ID3") || matches!(start[..], [0xff, second, ..] if second & 0xe0 == 0xe0),
        "wav" => at(0, b"RIFF") && at(8, b"WAVE"),
        "flac" => at(0, b"fLaC"),
        "m4a" | "mp4" | "mov" => at(4, b"ftyp"),
        "webm" | "mkv" => at(0, &[0x1a, 0x45, 0xdf, 0xa3]),
        "jpg" | "jpeg" => at(0, &[0xff, 0xd8, 0xff]),
        "png" => at(0, b"\x89PNG\r\n\x1a\n"),
        "gif" => at(0, b"GIF8"),
        "webp" => at(0, b"RIFF") && at(8, b"WEBP"),
        _ => false,
    }
}

mod written;

#[cfg(test)]
mod tests;
