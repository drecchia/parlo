//! A whole path as it is written, taken apart once: where it starts, and plain
//! names from there. Systems read the same text in more than one way, and one
//! of them is another computer, which would learn who the user is by being
//! asked for it. So no text is used again once it was read here: a path is only
//! ever put together from a folder the user granted and these names.

use std::path::{Path, PathBuf};

use super::is_name;

/// A path, by its parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Written {
    start: Start,
    names: Vec<String>,
}

/// Where a whole path starts.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Start {
    /// The one file system.
    Root,
    Drive(char),
    /// A folder another computer shares.
    Share(String, String),
}

impl Written {
    /// What a plugin or a link names. None for what is no whole path, or
    /// starts in another way than a folder of the user's does.
    pub(super) fn read(text: &str) -> Option<Self> {
        match cfg!(windows) {
            true => Self::of_windows(text),
            false => Some(Self {
                start: Start::Root,
                names: names(text.strip_prefix('/')?, &['/'])?,
            }),
        }
    }

    /// A folder the user picked, or what the system answered for one. That may
    /// be of a shared folder in the system's own way to write it.
    pub(super) fn of(folder: &Path) -> Option<Self> {
        let text = folder.to_str()?;
        match text.strip_prefix(r"\\?\UNC\").filter(|_| cfg!(windows)) {
            Some(share) => Self::share(share, &['\\']),
            None => Self::read(text),
        }
    }

    fn of_windows(text: &str) -> Option<Self> {
        let either = &['/', '\\'];
        // After this only one of the two separates names, and the other is
        // part of one.
        if let Some(text) = text.strip_prefix(r"\\?\") {
            return Self::drive(text, &['\\']);
        }
        match text
            .strip_prefix(either)
            .and_then(|text| text.strip_prefix(either))
        {
            Some(share) => Self::share(share, either),
            None => Self::drive(text, either),
        }
    }

    fn drive(text: &str, separators: &[char]) -> Option<Self> {
        let mut start = text.chars();
        let letter = start.next().filter(char::is_ascii_alphabetic)?;
        let rest = start.as_str().strip_prefix(':')?;
        Some(Self {
            start: Start::Drive(letter.to_ascii_lowercase()),
            names: names(rest.strip_prefix(separators)?, separators)?,
        })
    }

    fn share(text: &str, separators: &[char]) -> Option<Self> {
        let mut parts = text.splitn(3, separators);
        let mut name = || parts.next().filter(|name| !name.is_empty()).map(folded);
        let start = Start::Share(name()?, name()?);
        Some(Self {
            start,
            names: names(parts.next().unwrap_or_default(), separators)?,
        })
    }

    /// The names that lead from this folder to `path`, if it lies in it and each
    /// is a name by the same rule as in a path from the folder on. They go by how
    /// both are written: no system is asked.
    pub(super) fn names_to<'a>(&self, path: &'a Self) -> Option<&'a [String]> {
        let (known, rest) = path.names.split_at_checked(self.names.len())?;
        let is_same = |(one, other): (&String, &String)| folded(one) == folded(other);
        let lies_in = self.start == path.start && self.names.iter().zip(known).all(is_same);
        (lies_in && rest.iter().all(|name| is_name(name))).then_some(rest)
    }
}

/// What is written between the separators. None when something of it leads back.
fn names(text: &str, separators: &[char]) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for name in text.split(separators) {
        match name {
            "" | "." => {}
            ".." => return None,
            name => names.push(name.to_owned()),
        }
    }
    Some(names)
}

/// The same for two ways to write one name.
fn folded(name: &str) -> String {
    match cfg!(any(windows, target_os = "macos")) {
        true => name.to_lowercase(),
        false => name.to_owned(),
    }
}

/// Where a link leads.
pub(super) enum Target {
    Whole(Written),
    /// From the folder it lies in, one step at a time: plain names, and `..`.
    Steps(Vec<String>),
}

impl Target {
    pub(super) fn read(target: &Path) -> Option<Self> {
        let text = target.to_str()?;
        let separators: &[char] = match cfg!(windows) {
            true => &['/', '\\'],
            false => &['/'],
        };
        if text.starts_with(separators) || cfg!(windows) && text.contains(':') {
            return Written::read(text).map(Self::Whole);
        }
        let steps = text.split(separators);
        let steps = steps.filter(|step| !matches!(*step, "" | "."));
        let plain = |step: &str| (step == ".." || is_name(step)).then(|| step.to_owned());
        steps.map(plain).collect::<Option<_>>().map(Self::Steps)
    }
}

/// The path of these plain names in a folder.
pub(super) fn joined(base: &Path, names: &[String]) -> PathBuf {
    let mut path = base.to_owned();
    path.extend(names);
    path
}
