//! Plugins from a repository on GitHub: the address the user pastes, the index
//! the author publishes beside the package, its signature, and fetching both.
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
use serde_json::Value;

use super::install::{Candidate, Refusal};
use super::manifest::{self, Source};

/// The index's name, in the folder of the package.
pub const INDEX: &str = "parlo-plugin.json";
const FORMAT: u32 = 1;
/// Where a folder that has no index may have it.
const BUILT: &str = "dist";
const MAX_INDEX: u64 = 64 * 1024;
const TO_CONNECT: Duration = Duration::from_secs(20);
const FOR_INDEX: Duration = Duration::from_secs(30);
const FOR_PACKAGE: Duration = Duration::from_secs(600);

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
            (Some("blob"), Some(reference)) if folder.pop().is_some_and(|file| file == INDEX) => {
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

    fn built(&self) -> Self {
        let mut built = self.clone();
        if !built.folder.is_empty() {
            built.folder.push('/');
        }
        built.folder.push_str(BUILT);
        built
    }

    fn file(&self, base: &str, name: &str) -> String {
        let folder = self.folder.split('/').filter(|part| !part.is_empty());
        let parts = [&*self.owner, &*self.repository, &*self.reference]
            .into_iter()
            .chain(folder)
            .chain([name]);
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
    /// It holds another plugin than the one installed.
    Another,
    /// It takes a newer Parlo.
    NewerParlo(Version),
    /// It says who signed it, and they did not.
    BadSignature,
    /// It is not signed, or not by the author the first one was from.
    NotTheAuthor(Version),
    /// The package is refused, in English.
    Package(String),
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
                "There is no plugin at this address. Its author publishes a parlo-plugin.json, in this folder or in its dist folder. A private repository cannot be read, nor a branch with a slash in its name."
            }
            Self::NoAnswer => "GitHub could not be reached. Try again later.",
            Self::Changing => {
                "The plugin at this address is being changed right now. Try again in some minutes."
            }
            Self::Damaged => "The plugin's parlo-plugin.json at this address cannot be read.",
            Self::Another => "There is another plugin at this address now.",
            Self::NewerParlo(_) => "This plugin needs a newer Parlo.",
            Self::BadSignature => {
                "The signature of the plugin at this address is wrong, so it was not installed."
            }
            Self::NotTheAuthor(_) => {
                "The plugin at this address is not signed by the author of the one you have."
            }
            Self::Package(_) => "The plugin cannot be installed: {why}",
        }
    }
}

impl From<Refusal> for Trouble {
    fn from(why: Refusal) -> Self {
        Self::Package(why.to_string())
    }
}

/// What the author publishes beside the package. Names it does not know mean
/// nothing to this Parlo.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Index {
    pub id: String,
    pub name: String,
    pub version: Version,
    pub api: Version,
    /// The package's name, in the same folder.
    pub file: String,
    pub size: u64,
    /// This, the key and the signature in lowercase hexadecimal.
    pub sha256: String,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub signature: Option<String>,
}

impl Index {
    fn read(bytes: &[u8]) -> Result<Self, Trouble> {
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        /// Where a later format would say which version it is of.
        #[derive(Deserialize)]
        struct OfVersion {
            version: Version,
        }
        let damaged = |_| Trouble::Damaged;
        let Format { format } = serde_json::from_slice(bytes).map_err(damaged)?;
        if format > FORMAT {
            let OfVersion { version } = serde_json::from_slice(bytes).map_err(damaged)?;
            return Err(Trouble::NewerParlo(version));
        }
        let index: Self = serde_json::from_slice(bytes).map_err(damaged)?;
        let plain_name = index.file.len() <= 200
            && index.file.ends_with(".parlo-plugin")
            && !index.file.starts_with('.')
            && index
                .file
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c));
        let whole = plain_name
            && manifest::is_safe_id(&index.id)
            && (1..=manifest::MAX_ARCHIVE).contains(&index.size)
            && unhex::<32>(&index.sha256).is_some()
            && index.key.is_some() == index.signature.is_some();
        whole.then_some(index).ok_or(Trouble::Damaged)
    }

    /// Checks who signed it. `known` is the key of the one installed: once an
    /// author signs, every later version has to be theirs.
    fn verify(&self, known: Option<&str>) -> Result<(), Trouble> {
        let signed = match (&self.key, &self.signature) {
            (Some(key), Some(signature)) => {
                known.is_none_or(|known| known == key)
                    && is_signed(key, signature, &self.signed_bytes())
            }
            _ => known.is_none(),
        };
        signed
            .then_some(())
            .ok_or_else(|| Trouble::NotTheAuthor(self.version.clone()))
    }

    /// What the author signs: which plugin, which version, which bytes. The
    /// first line keeps a signature made for something else from counting.
    fn signed_bytes(&self) -> Vec<u8> {
        format!(
            "parlo-plugin 1\n{}\n{}\n{}\n",
            self.id, self.version, self.sha256
        )
        .into_bytes()
    }

    /// Whether these bytes are the package the index is about, and it says of
    /// itself what the index says.
    fn holds(&self, archive: &[u8], source: Source) -> Result<(), Trouble> {
        if archive.len() as u64 != self.size || manifest::sha256(archive) != self.sha256 {
            return Err(Trouble::Changing);
        }
        let package = manifest::unpack(archive, source).map_err(|problem| {
            if problem.newer {
                Trouble::NewerParlo(self.version.clone())
            } else {
                Trouble::Package(problem.to_string())
            }
        })?;
        let manifest = package.manifest;
        let same =
            manifest.id == self.id && manifest.version == self.version && manifest.api == self.api;
        same.then_some(()).ok_or(Trouble::Damaged)
    }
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
    /// The author's key, once there was one.
    pub key: Option<String>,
    /// The newest version that took Parlo down here.
    pub avoided: Option<Version>,
    /// Of the index as it was last seen in this run.
    pub etag: Option<String>,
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
pub struct Repositories(String);

impl Default for Repositories {
    fn default() -> Self {
        Self("https://raw.githubusercontent.com".to_owned())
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
        Self(base)
    }

    /// Fetches the plugin at `place`, or in the `dist` folder there. Its origin
    /// is where it was found.
    pub fn fetch(&self, place: &Place) -> Result<Candidate, Trouble> {
        let index = |place: &Place| {
            let answer = self.get(&place.file(&self.0, INDEX), None, MAX_INDEX, FOR_INDEX)?;
            Index::read(&answer.ok_or(Trouble::NoAnswer)?.body)
        };
        let (place, index) = match index(place) {
            Err(Trouble::Nothing) => {
                let built = place.built();
                let index = index(&built)?;
                (built, index)
            }
            index => (place.clone(), index?),
        };
        index.verify(None).map_err(|_| Trouble::BadSignature)?;
        self.package(place, index)
    }

    /// Looks whether there is a newer version than the one installed.
    pub fn look(&self, ask: &Ask) -> Result<Found, Trouble> {
        let index = ask.place.file(&self.0, INDEX);
        let Some(answer) = self.get(&index, ask.etag.as_deref(), MAX_INDEX, FOR_INDEX)? else {
            return Ok(Found::Unchanged);
        };
        let etag = answer.etag;
        let index = Index::read(&answer.body)?;
        if index.id != ask.id {
            return Err(Trouble::Another);
        }
        let version = &index.version;
        let newer = version.cmp_precedence(&ask.installed).is_gt()
            && (version.pre.is_empty() || !ask.installed.pre.is_empty())
            && ask
                .avoided
                .as_ref()
                .is_none_or(|avoided| version.cmp_precedence(avoided).is_gt());
        if !newer {
            return Ok(Found::Current { etag });
        }
        index.verify(ask.key.as_deref())?;
        if manifest::is_newer_api(&index.api) {
            return Err(Trouble::NewerParlo(index.version));
        }
        let candidate = Box::new(self.package(ask.place.clone(), index)?);
        Ok(Found::Fetched { etag, candidate })
    }

    fn package(&self, place: Place, index: Index) -> Result<Candidate, Trouble> {
        if manifest::is_newer_api(&index.api) {
            return Err(Trouble::NewerParlo(index.version));
        }
        let file = place.file(&self.0, &index.file);
        let answer = match self.get(&file, None, index.size, FOR_PACKAGE) {
            // The index GitHub still has may name one that is gone already.
            Err(Trouble::Nothing | Trouble::Damaged) => return Err(Trouble::Changing),
            answer => answer?.ok_or(Trouble::NoAnswer)?,
        };
        index.holds(&answer.body, Source::Local)?;
        Ok(Candidate::from_github(answer.body, place, index.key)?)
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
        let secure = self.0.starts_with("https://");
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
            status if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS => {
                return Err(Trouble::NoAnswer);
            }
            _ => return Err(Trouble::Nothing),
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

/// Checks the package an index is about and signs the index. Answers what was
/// signed and the public key.
pub fn sign(index: &Path, key: &Path) -> Result<Signed, String> {
    let read = |path: &Path| {
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
    };
    let seed = String::from_utf8(read(key)?).ok();
    let seed = seed.and_then(|seed| unhex::<32>(seed.trim()));
    let pair = seed
        .and_then(|seed| Ed25519KeyPair::from_seed_unchecked(&seed).ok())
        .ok_or_else(|| format!("{} is not a key of `parlo plugin key`", key.display()))?;

    let bytes = read(index)?;
    let not_an_index = |why: &str| format!("{}: {why}", index.display());
    let mut fields: Value =
        serde_json::from_slice(&bytes).map_err(|error| not_an_index(&error.to_string()))?;
    let Some(object) = fields.as_object_mut() else {
        return Err(not_an_index("it is not an index"));
    };
    // Signed before, perhaps with another key: that says nothing now.
    object.remove("key");
    object.remove("signature");
    let read_index = Index::read(object_bytes(object).as_bytes()).map_err(|_| {
        not_an_index("it is not an index this Parlo reads: package the plugin again")
    })?;
    let package = index.with_file_name(&read_index.file);
    read_index
        .holds(&read(&package)?, Source::Development)
        .map_err(|why| {
            let why = match why {
                Trouble::Package(why) => why,
                _ => "it is not the package the index is about: package the plugin again".into(),
            };
            format!("{}: {why}", package.display())
        })?;

    let public = hex(pair.public_key().as_ref());
    let signature = hex(pair.sign(&read_index.signed_bytes()).as_ref());
    object.insert("key".into(), public.clone().into());
    object.insert("signature".into(), signature.into());
    let mut text = object_bytes(object);
    text.push('\n');
    fastframe_file::write(index, text)
        .map_err(|error| format!("cannot write {}: {error}", index.display()))?;
    Ok(Signed {
        id: read_index.id,
        version: read_index.version,
        key: public,
    })
}

fn object_bytes(object: &serde_json::Map<String, Value>) -> String {
    serde_json::to_string_pretty(object).unwrap_or_default()
}

/// What [`sign`] did.
#[derive(Debug, PartialEq, Eq)]
pub struct Signed {
    pub id: String,
    pub version: Version,
    pub key: String,
}

impl fmt::Display for Signed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} is signed by {}", self.id, self.version, self.key)
    }
}

#[cfg(test)]
pub(crate) mod tests;
