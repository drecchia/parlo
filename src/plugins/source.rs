//! Plugins from a repository on GitHub: the address the user pastes, the keys
//! that sign, and fetching. What a repository publishes, one plugin or many,
//! is in [`list`].
//!
//! Parlo reads files of the repository and nothing else: it asks no API, sends
//! no account, follows no redirect and runs nothing from it. What it fetched
//! goes through the installer like a file the user picked. When to look, and
//! what to do with what is found, is in `host::updates`.

use std::fmt;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::time::{Duration, Instant};

use reqwest::{StatusCode, blocking, header};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use semver::Version;
use serde::{Deserialize, Serialize};

use super::install::{Candidate, Refusal};
use super::manifest;

pub mod list;

const TO_CONNECT: Duration = Duration::from_secs(20);
const FOR_INDEX: Duration = Duration::from_secs(30);
const FOR_PACKAGE: Duration = Duration::from_secs(600);

/// What the official repository is called, whatever its index says.
pub const OFFICIAL_NAME: &str = "Parlo Plugins Oficial";
/// The public keys that sign the official repository, in lowercase
/// hexadecimal. The owner alone has their private halves.
const OFFICIAL_KEYS: [&str; 2] = [
    // In use.
    "2415746df286e143b8f83c15e9a62073819c693832706cbba69d346d94903ce1",
    // In reserve, for the day the first is lost or known to somebody else.
    "d23202314dac10aa7fcbf61c68912432e0c284d43ade6bcffe936f82afdff5a4",
];

/// A folder of a repository, as of a branch or a tag.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Place {
    pub owner: String,
    pub repository: String,
    /// `HEAD` is the default branch, whatever its name.
    pub reference: String,
    /// Empty for the repository's own.
    pub folder: String,
}

/// GitHub does not tell names apart by their case.
impl PartialEq for Place {
    fn eq(&self, other: &Self) -> bool {
        self.owner.eq_ignore_ascii_case(&other.owner)
            && self.repository.eq_ignore_ascii_case(&other.repository)
            && self.reference == other.reference
            && self.folder == other.folder
    }
}

impl Eq for Place {}

impl Place {
    /// Where the official plugins are.
    pub fn official() -> Self {
        Self {
            owner: "drecchia".into(),
            repository: "parlo-plugins".into(),
            reference: "HEAD".into(),
            folder: String::new(),
        }
    }

    /// Whether it is that place, and not another branch or folder there.
    pub fn is_official(&self) -> bool {
        *self == Self::official()
    }

    /// The same for two that are equal: a name for a file, or to look up by.
    pub fn key(&self) -> String {
        format!(
            "{}/{}/{}/{}",
            self.owner.to_ascii_lowercase(),
            self.repository.to_ascii_lowercase(),
            self.reference,
            self.folder
        )
    }

    /// Reads what the user pasted: a repository's address, or that of a folder
    /// in it, or of the index itself. GitHub writes a branch into an address
    /// without saying where its name ends, so it is taken as one segment.
    pub fn parse(text: &str) -> Result<Self, Trouble> {
        let text = text.trim();
        let text = text.strip_prefix("https://").unwrap_or(text);
        let text = text.strip_prefix("www.").unwrap_or(text);
        let path = text
            .strip_prefix("github.com/")
            .ok_or(Trouble::NoAddress)?
            .split(['?', '#'])
            .next()
            .unwrap_or_default();
        let mut parts = path.split('/').filter(|part| !part.is_empty()).map(plain);
        let mut next = || parts.next().transpose();
        let (Some(owner), Some(repository)) = (next()?, next()?) else {
            return Err(Trouble::NoAddress);
        };
        let repository = repository
            .strip_suffix(".git")
            .map_or(repository.clone(), str::to_owned);
        // GitHub reads these in an address as the way to somewhere else.
        if matches!(&*repository, "" | "." | "..") {
            return Err(Trouble::NoAddress);
        }
        let kind = next()?;
        let reference = next()?;
        let mut folder = parts.collect::<Result<Vec<_>, _>>()?;
        let reference = match (kind.as_deref(), reference) {
            (None, _) => "HEAD".to_owned(),
            (Some("tree"), Some(reference)) => reference,
            (Some("blob"), Some(reference))
                if folder.pop().is_some_and(|file| file == list::LIST) =>
            {
                reference
            }
            _ => return Err(Trouble::NoAddress),
        };
        let is_name = |name: &str, others: &str| {
            name.len() <= 100
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || others.contains(c))
        };
        if !is_name(&owner, "-_") || !is_name(&repository, "-_.") {
            return Err(Trouble::NoAddress);
        }
        if !is_of_the_owner(&reference) {
            return Err(Trouble::NoBranch);
        }
        Ok(Self {
            owner,
            repository,
            reference,
            folder: folder.join("/"),
        })
    }

    /// Whether both are in one repository. Its owner is one author, whatever
    /// the branch and the folder.
    pub fn is_same_repository(&self, other: &Self) -> bool {
        self.owner.eq_ignore_ascii_case(&other.owner)
            && self.repository.eq_ignore_ascii_case(&other.repository)
    }

    /// The same as [`Self::link`], to read: with the branch and the folder,
    /// since who may write there can differ from who the repository is of.
    pub fn name(&self) -> String {
        self.link().replacen("https://", "", 1)
    }

    /// The page of the folder, to look at.
    pub fn link(&self) -> String {
        let mut link = address("https://github.com", [&*self.owner, &*self.repository]);
        if self.reference != "HEAD" || !self.folder.is_empty() {
            let folder = self.folder.split('/').filter(|part| !part.is_empty());
            let rest = ["tree", &*self.reference].into_iter().chain(folder);
            link = address(&link, rest);
        }
        link
    }

    /// Where a file is fetched from, by its path from the folder.
    fn file(&self, base: &str, path: &str) -> String {
        let folder = self.folder.split('/').filter(|part| !part.is_empty());
        let parts = [&*self.owner, &*self.repository, &*self.reference]
            .into_iter()
            .chain(folder)
            .chain(path.split('/'));
        address(base, parts)
    }
}

/// Whether a branch or tag of this name can only be the repository's own.
/// GitHub also finds the commits of every fork and of every pull request in a
/// repository: by their hash, or under `refs/pull` and `pull`. Those are
/// written by anybody, under the owner's name.
fn is_of_the_owner(reference: &str) -> bool {
    let is_commit = (7..=64).contains(&reference.len())
        && reference.bytes().all(|byte| byte.is_ascii_hexdigit());
    let is_other = matches!(reference, "refs" | "pull");
    // Git's own ways to name a commit from another one.
    let is_from_another = reference.contains(['~', '^', ':', '{', '}']) || reference.contains("..");
    !is_commit && !is_other && !is_from_another
}

/// One part of a pasted address, as the name it stands for.
fn plain(part: &str) -> Result<String, Trouble> {
    let mut bytes = Vec::with_capacity(part.len());
    let mut rest = part.bytes();
    while let Some(byte) = rest.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let digits = [rest.next(), rest.next()].map(|digit| digit.and_then(digit_of));
        let [Some(high), Some(low)] = digits else {
            return Err(Trouble::NoAddress);
        };
        bytes.push(high << 4 | low);
    }
    let name = String::from_utf8(bytes).map_err(|_| Trouble::NoAddress)?;
    let steps = name == "." || name == "..";
    if steps || name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        return Err(Trouble::NoAddress);
    }
    Ok(name)
}

/// `base` and these names, each written so that it stays one part.
fn address<'a>(base: &str, parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut address = base.to_owned();
    for part in parts {
        address.push('/');
        for byte in part.bytes() {
            if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
                address.push(byte.into());
            } else {
                address.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    address
}

fn digit_of(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The bytes that lowercase digits stand for, when they are `N`.
fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digits = text.as_bytes();
    if digits.len() != 2 * N || digits.iter().any(u8::is_ascii_uppercase) {
        return None;
    }
    let mut bytes = [0; N];
    for (byte, pair) in bytes.iter_mut().zip(digits.as_chunks::<2>().0) {
        *byte = digit_of(pair[0])? << 4 | digit_of(pair[1])?;
    }
    Some(bytes)
}

/// Why nothing came of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// What was pasted is no address of a repository.
    NoAddress,
    /// It names a commit, which anybody may have written.
    NoBranch,
    /// There is no index at the address, or no repository.
    Nothing,
    /// GitHub did not answer, or not now.
    NoAnswer,
    /// The index and the package do not go together. Normal for some minutes
    /// after the author published: GitHub keeps both for a while.
    Changing,
    /// The index makes no sense.
    Damaged,
    /// It takes a newer Parlo.
    NewerParlo(Version),
    /// It says who signed it, and they did not.
    BadSignature,
    /// The official list without a signature, as before its first one.
    Unsigned,
    /// The package is refused, in English.
    Package(String),
    /// A list written for a newer Parlo.
    NewerList,
    /// A list with a smaller number than one that was taken before.
    Older,
    /// A list that is not signed by who signed it before, or not any more.
    AnotherSigner,
    /// A list with plugins that only the official one may have.
    OfficialIds,
    /// The package is not the one the list names.
    AnotherPackage,
}

impl Trouble {
    /// What the user is told: a source string of the page's catalog.
    pub fn words(&self) -> &'static str {
        match self {
            Self::NoAddress => {
                "This is not the address of a repository on GitHub. It looks like https://github.com/owner/repository, and may name a folder in it."
            }
            Self::NoBranch => {
                "This address names a commit. GitHub shows there also what other people wrote, under the name of the repository's owner. Use the address of a branch or of a tag."
            }
            Self::Nothing => {
                "There are no plugins at this address. Their author publishes a parlo-plugins.json in this folder. A private repository cannot be read, nor a branch with a slash in its name."
            }
            Self::NoAnswer => "GitHub could not be reached. Try again later.",
            Self::Changing => {
                "What is at this address is being changed right now. Try again in some minutes."
            }
            Self::Damaged => "What the author publishes at this address cannot be read.",
            Self::NewerParlo(_) => "This plugin needs a newer Parlo.",
            Self::BadSignature => {
                "The signature at this address is missing or wrong, so Parlo does not take what is there."
            }
            Self::Unsigned => {
                "What is in this repository is not signed yet, so Parlo offers nothing from it. The plugins you have go on working."
            }
            Self::Package(_) => "The plugin cannot be installed: {why}",
            Self::NewerList => "The list of this repository is for a newer Parlo.",
            Self::Older => {
                "GitHub gave an older list than the one Parlo has, so Parlo keeps its own. Try again later."
            }
            Self::AnotherSigner => {
                "The list of this repository is no longer signed by who signed it before, so Parlo does not take it."
            }
            Self::OfficialIds => {
                "This repository has plugins that call themselves Parlo's own, so Parlo does not take its list."
            }
            Self::AnotherPackage => {
                "What was downloaded is not the plugin its repository lists, so it was not installed."
            }
        }
    }

    /// What goes in the `{why}` of its words.
    pub fn args(&self) -> Vec<(&'static str, String)> {
        match self {
            Self::Package(why) => vec![("why", why.clone())],
            _ => Vec::new(),
        }
    }

    /// Whether somebody may be up to something, which the user hears of also
    /// when they did not ask.
    pub fn is_suspicious(&self) -> bool {
        matches!(
            self,
            Self::BadSignature | Self::AnotherSigner | Self::OfficialIds | Self::AnotherPackage
        )
    }
}

impl From<Refusal> for Trouble {
    fn from(why: Refusal) -> Self {
        Self::Package(why.to_string())
    }
}

/// Whether an index may name a package so: a path of plain names from its own
/// folder, which leads nowhere else, a size that is allowed, and a hash.
fn is_package(file: &str, size: u64, sha256: &str) -> bool {
    let is_name = |name: &str| {
        !name.is_empty()
            && !name.starts_with('.')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c))
    };
    file.len() <= 200
        && file.ends_with(".parlo-plugin")
        && file.split('/').all(is_name)
        && (1..=manifest::MAX_ARCHIVE).contains(&size)
        && unhex::<32>(sha256).is_some()
}

fn is_signed(key: &str, signature: &str, bytes: &[u8]) -> bool {
    let (Some(key), Some(signature)) = (unhex::<32>(key), unhex::<64>(signature)) else {
        return false;
    };
    UnparsedPublicKey::new(&ED25519, key)
        .verify(bytes, &signature)
        .is_ok()
}

/// What to look for: an installed plugin that came from GitHub.
#[derive(Clone, Debug)]
pub struct Ask {
    pub id: String,
    pub place: Place,
    pub installed: Version,
    /// The newest version that took Parlo down here.
    pub avoided: Option<Version>,
    /// Of the index as it was last seen in this run.
    pub etag: Option<String>,
}

impl Ask {
    /// Whether the user can be offered this version: newer than theirs and than
    /// any that took Parlo down, and a prerelease only after another.
    fn wants(&self, version: &Version) -> bool {
        version.cmp_precedence(&self.installed).is_gt()
            && (version.pre.is_empty() || !self.installed.pre.is_empty())
            && self
                .avoided
                .as_ref()
                .is_none_or(|avoided| version.cmp_precedence(avoided).is_gt())
    }
}

/// What there was.
#[derive(Debug)]
pub enum Found {
    /// The index is the one of `etag`.
    Unchanged,
    /// Nothing newer.
    Current { etag: Option<String> },
    /// A newer version and its package.
    Fetched {
        etag: Option<String>,
        candidate: Box<Candidate>,
    },
}

/// GitHub's files, or in a test a server on this computer.
#[derive(Clone, Debug)]
pub struct Repositories {
    base: String,
    /// The keys one of which signs the official repository.
    official: Vec<String>,
}

impl Default for Repositories {
    fn default() -> Self {
        // A test never asks GitHub for it: it names a key and a server.
        let keys: &[&str] = if cfg!(test) { &[] } else { &OFFICIAL_KEYS };
        Self {
            base: "https://raw.githubusercontent.com".to_owned(),
            official: keys.iter().map(|key| (*key).to_owned()).collect(),
        }
    }
}

/// An answer with something in it.
struct Answer {
    body: Vec<u8>,
    etag: Option<String>,
}

impl Repositories {
    #[cfg(test)]
    pub fn at(base: String) -> Self {
        Self {
            base,
            official: Vec::new(),
        }
    }

    /// The same, with these keys in place of those compiled in.
    #[cfg(test)]
    pub fn official_by(self, official: Vec<String>) -> Self {
        Self { official, ..self }
    }

    /// Whether there is an official repository: always, but in some tests.
    pub fn has_official(&self) -> bool {
        !self.official.is_empty()
    }

    /// Reads one file, of no more than `most` bytes, and takes little more
    /// than `within` in all. None when it is still the one of `etag`.
    fn get(
        &self,
        address: &str,
        etag: Option<&str>,
        most: u64,
        within: Duration,
    ) -> Result<Option<Answer>, Trouble> {
        let began = Instant::now();
        crate::proxy::https_ready();
        let secure = self.base.starts_with("https://");
        let mut client = blocking::Client::builder()
            .https_only(secure)
            .user_agent("Parlo")
            .connect_timeout(TO_CONNECT)
            .timeout(within)
            // To no other host than the one the user was told of.
            .redirect(reqwest::redirect::Policy::none());
        if !secure {
            client = client.no_proxy();
        } else if let Some(proxy) = crate::proxy::reqwest_proxy().map_err(|_| Trouble::NoAnswer)? {
            client = client.proxy(proxy);
        }
        // reqwest's own words name the address, which says which plugins there
        // are; they stay out of the log.
        let client = client.build().map_err(|_| Trouble::NoAnswer)?;
        let mut request = client.get(address);
        if let Some(etag) = etag {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        let answer = request.send().map_err(|_| Trouble::NoAnswer)?;
        match answer.status() {
            StatusCode::OK => {}
            StatusCode::NOT_MODIFIED if etag.is_some() => return Ok(None),
            // No other answer says that the file is not there.
            StatusCode::NOT_FOUND => return Err(Trouble::Nothing),
            _ => return Err(Trouble::NoAnswer),
        }
        let etag = answer
            .headers()
            .get(header::ETAG)
            .and_then(|etag| etag.to_str().ok())
            .map(str::to_owned);
        let mut body = Vec::new();
        // One byte more than allowed, to know that there is more.
        let mut answer = answer.take(most + 1);
        let mut part = vec![0; 64 * 1024];
        // The client's limit is for each read, so one that sends a byte now
        // and then would never reach it.
        loop {
            let read = answer.read(&mut part).map_err(|_| Trouble::NoAnswer)?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&part[..read]);
            if began.elapsed() > within {
                return Err(Trouble::NoAnswer);
            }
        }
        if body.len() as u64 > most {
            return Err(Trouble::Damaged);
        }
        Ok(Some(Answer { body, etag }))
    }
}

/// Makes the private key of an author, in a new file, and answers the public
/// one.
pub fn make_key(path: &Path) -> Result<String, String> {
    let seed: [u8; 32] = ring::rand::generate(&ring::rand::SystemRandom::new())
        .map_err(|_| "this computer gives no random numbers")?
        .expose();
    let pair = Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|error| error.to_string())?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(path)
        .and_then(|mut file| {
            writeln!(file, "{}", hex(&seed))?;
            file.sync_all()
        })
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => {
                format!("{} is there already: it is not replaced", path.display())
            }
            _ => format!("cannot write {}: {error}", path.display()),
        })?;
    Ok(hex(pair.public_key().as_ref()))
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

fn read_key(path: &Path) -> Result<Ed25519KeyPair, String> {
    let seed = String::from_utf8(read_file(path)?).ok();
    let seed = seed.and_then(|seed| unhex::<32>(seed.trim()));
    seed.and_then(|seed| Ed25519KeyPair::from_seed_unchecked(&seed).ok())
        .ok_or_else(|| format!("{} is not a key of `parlo plugin key`", path.display()))
}

/// Checks every package of a repository and signs its index. Answers what was
/// signed and the public key.
pub fn sign(index: &Path, key: &Path) -> Result<Signed, String> {
    list::sign(index, &read_key(key)?)
}

/// What [`sign`] did.
#[derive(Debug, PartialEq, Eq)]
pub struct Signed {
    pub what: String,
    pub key: String,
}

impl fmt::Display for Signed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is signed by {}", self.what, self.key)
    }
}

#[cfg(test)]
pub(crate) mod tests;
