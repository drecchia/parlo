//! A repository of one plugin or many: its index `parlo-plugins.json`, which
//! names every version there is, and `parlo-plugins.sig`, which signs its exact
//! bytes.
//!
//! What the index says of a plugin is only to choose by. Whether its package is
//! taken, and what the user agrees to, comes from the package.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use ring::signature::{Ed25519KeyPair, KeyPair as _};
use semver::Version;
use serde::{Deserialize, Serialize};

use super::{
    Ask, FOR_INDEX, FOR_PACKAGE, Found, Place, Repositories, Signed, Trouble, hex, is_package,
    is_signed, read_file, unhex,
};
use crate::plugins::host::api;
use crate::plugins::install::Candidate;
use crate::plugins::manifest::{self, Package, Source, fault};
use crate::plugins::text::Titles;

/// The names of the index and of its signature, at the root of the repository
/// or of the folder an address names.
pub const LIST: &str = "parlo-plugins.json";
pub const SIGNATURE: &str = "parlo-plugins.sig";

const FORMAT: u32 = 1;
const MAX_LIST: u64 = 2 * 1024 * 1024;
const MAX_SIGNATURE: u64 = 1024;
const MAX_PLUGINS: usize = 200;
const MAX_VERSIONS: usize = 200;
const MAX_NEEDS: usize = 50;
const MAX_LOCALES: usize = 50;
const MAX_ICON: usize = 4 * 1024;
/// The elements of an icon inside each other. Measured with both versions of
/// resvg here, 16 take up to 70 KiB of stack, or 130 without optimizations; the
/// window's thread has 1 MiB on Windows, and 4 KiB of SVG could nest 575.
const MAX_DEPTH: usize = 16;
/// The largest number every reader of JSON has exactly. It is high enough for a
/// date and time, and low enough to write: a list that is already there is
/// followed by others with the same.
const MAX_SERIAL: u64 = (1 << 53) - 1;
/// What a manifest allows too.
const MAX_NAME: usize = 60;
const MAX_DESCRIPTION: usize = 300;

/// Who stands behind a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    /// It is at the official place, and signed with one of Parlo's own keys.
    Official,
    /// Whoever has the private half of this key.
    Signed(String),
    Nobody,
}

/// Whose list it has to be.
#[derive(Clone, Copy, Debug)]
pub enum Whose<'a> {
    /// One of these keys signs it.
    Official(&'a [String]),
    /// Anybody's, or once it was signed with a key always that one's.
    Any(Option<&'a str>),
}

/// An index that was checked.
#[derive(Clone, Debug)]
pub struct List {
    pub name: String,
    pub serial: u64,
    pub standing: Standing,
    pub plugins: Vec<Listed>,
}

/// A plugin of a list.
#[derive(Clone, Debug)]
pub struct Listed {
    pub id: String,
    pub titles: Titles,
    pub icon: Option<Icon>,
    pub experimental: bool,
    versions: Vec<Release>,
}

/// A picture of plain shapes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Icon {
    /// What egui knows it by, which no other picture has.
    uri: String,
    /// Where it says `currentColor`, it is drawn in the colour of the text.
    svg: Arc<str>,
    of_text: bool,
}

#[derive(Clone, Debug, Deserialize)]
struct Release {
    version: Version,
    api: Version,
    /// Names of `host.has`.
    #[serde(default)]
    needs: Vec<String>,
    /// The package's path from the folder of the index.
    file: String,
    size: u64,
    sha256: String,
}

/// What `parlo-plugins.sig` holds.
#[derive(Debug, Serialize, Deserialize)]
struct Signature {
    key: String,
    signature: String,
}

/// What is signed: the exact bytes, after a line that keeps a signature made
/// for something else from counting.
fn signed_bytes(index: &[u8]) -> Vec<u8> {
    [b"parlo-plugins 1\n".as_slice(), index].concat()
}

impl Standing {
    /// Of an index and its signature, before anything in the index is read.
    fn of(index: &[u8], signature: Option<&[u8]>, whose: Whose<'_>) -> Result<Self, Trouble> {
        let signature = signature
            .map(|signature| {
                let signature = serde_json::from_slice::<Signature>(signature).ok()?;
                let is_one = unhex::<32>(&signature.key).is_some()
                    && unhex::<64>(&signature.signature).is_some();
                is_one.then_some(signature)
            })
            .map(|signature| signature.ok_or(Trouble::BadSignature))
            .transpose()?;
        let (is_theirs, missing) = match (whose, &signature) {
            (Whose::Official(keys), Some(signed)) => {
                (keys.contains(&signed.key), Trouble::BadSignature)
            }
            (Whose::Official(_), None) => (false, Trouble::BadSignature),
            (Whose::Any(known), signed) => (
                known.is_none_or(|known| signed.as_ref().is_some_and(|signed| signed.key == known)),
                Trouble::AnotherSigner,
            ),
        };
        if !is_theirs {
            return Err(missing);
        }
        let Some(Signature { key, signature }) = signature else {
            return Ok(Self::Nobody);
        };
        // By the right key, of other bytes: for some minutes after the author
        // published, GitHub may have only one of the two files.
        if !is_signed(&key, &signature, &signed_bytes(index)) {
            return Err(Trouble::Changing);
        }
        Ok(match whose {
            Whose::Official(_) => Self::Official,
            Whose::Any(_) => Self::Signed(key),
        })
    }
}

impl List {
    /// Checks an index, just fetched or kept on this computer.
    pub fn read(index: &[u8], signature: Option<&[u8]>, whose: Whose<'_>) -> Result<Self, Trouble> {
        let standing = Standing::of(index, signature, whose)?;
        let list = Self::parse(index, standing)?;
        let official = list.standing == Standing::Official;
        if !official
            && list
                .plugins
                .iter()
                .any(|plugin| manifest::is_parlos(&plugin.id))
        {
            return Err(Trouble::OfficialIds);
        }
        Ok(list)
    }

    /// Reads an index whole or not at all.
    pub(in crate::plugins) fn parse(index: &[u8], standing: Standing) -> Result<Self, Trouble> {
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        #[derive(Deserialize)]
        struct Raw {
            name: String,
            serial: u64,
            plugins: Vec<Plugin>,
        }
        let damaged = |_| Trouble::Damaged;
        let Format { format } = serde_json::from_slice(index).map_err(damaged)?;
        if format > FORMAT {
            return Err(Trouble::NewerList);
        }
        let raw: Raw = serde_json::from_slice(index).map_err(damaged)?;
        let (mut ids, mut files) = (BTreeSet::new(), BTreeSet::new());
        let whole = format == FORMAT
            && raw.serial <= MAX_SERIAL
            && is_text(&raw.name, MAX_NAME)
            && raw.plugins.len() <= MAX_PLUGINS
            && raw.plugins.iter().all(|plugin| {
                plugin.is_whole()
                    && ids.insert(&plugin.id)
                    && plugin
                        .versions
                        .iter()
                        .all(|release| files.insert(&release.file))
            });
        if !whole {
            return Err(Trouble::Damaged);
        }
        Ok(Self {
            name: raw.name,
            serial: raw.serial,
            standing,
            plugins: raw.plugins.into_iter().map(Listed::from).collect(),
        })
    }

    pub fn plugin(&self, id: &str) -> Option<&Listed> {
        self.plugins.iter().find(|plugin| plugin.id == id)
    }
}

/// A plugin as the index has it.
#[derive(Deserialize)]
struct Plugin {
    id: String,
    name: String,
    description: String,
    #[serde(default)]
    i18n: BTreeMap<String, Words>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    experimental: bool,
    versions: Vec<Release>,
}

#[derive(Deserialize)]
struct Words {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

/// Whether Parlo shows it: on one line, with nothing hidden in it.
fn is_text(text: &str, most: usize) -> bool {
    text.chars().count() <= most && fault(text).is_none()
}

impl Plugin {
    fn is_whole(&self) -> bool {
        let names = self.i18n.values().filter_map(|words| words.name.as_deref());
        let descriptions = self
            .i18n
            .values()
            .filter_map(|words| words.description.as_deref());
        manifest::is_safe_id(&self.id)
            && [&*self.name]
                .into_iter()
                .chain(names)
                .all(|name| is_text(name, MAX_NAME))
            && [&*self.description]
                .into_iter()
                .chain(descriptions)
                .all(|text| is_text(text, MAX_DESCRIPTION))
            && self.i18n.len() <= MAX_LOCALES
            && self.icon.as_ref().is_none_or(|icon| icon.len() <= MAX_ICON)
            && (1..=MAX_VERSIONS).contains(&self.versions.len())
            && self.versions.iter().enumerate().all(|(at, release)| {
                release.is_whole()
                    && self.versions[..at]
                        .iter()
                        .all(|other| release.version.cmp_precedence(&other.version).is_ne())
            })
    }
}

impl From<Plugin> for Listed {
    fn from(plugin: Plugin) -> Self {
        let mut titles = Titles::new(&plugin.name, &plugin.description);
        for (locale, words) in plugin.i18n {
            titles.translate(locale, words.name, words.description);
        }
        Self {
            id: plugin.id,
            titles,
            icon: plugin.icon.and_then(|icon| Icon::of(&icon)),
            experimental: plugin.experimental,
            versions: plugin.versions,
        }
    }
}

impl Release {
    fn is_whole(&self) -> bool {
        self.needs.len() <= MAX_NEEDS
            && self.needs.iter().all(|name| is_text(name, 100))
            && is_package(&self.file, self.size, &self.sha256)
    }

    /// Whether this Parlo has all it says it needs.
    fn runs_here(&self) -> bool {
        manifest::is_served_api(&self.api) && self.needs.iter().all(|name| api::has(name))
    }

    /// Whether these are the bytes the index names.
    fn is_of(&self, archive: &[u8]) -> bool {
        archive.len() as u64 == self.size && manifest::sha256(archive) == self.sha256
    }

    /// Whether these bytes are the package the index names, of the plugin `id`,
    /// and it says of itself what the index says. A package is never changed
    /// once it is published.
    fn check(&self, id: &str, archive: &[u8], source: Source) -> Result<(), Trouble> {
        if !self.is_of(archive) {
            return Err(Trouble::AnotherPackage);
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
            manifest.id == id && manifest.version == self.version && manifest.api == self.api;
        same.then_some(()).ok_or(Trouble::AnotherPackage)
    }
}

/// The newest of these.
fn newest<'a>(versions: impl Iterator<Item = &'a Release>) -> Option<&'a Release> {
    versions.max_by(|one, other| one.version.cmp_precedence(&other.version))
}

impl Listed {
    /// The version to install for who has none: the newest this Parlo runs, and
    /// a prerelease only where there is nothing else. None when all of them
    /// need a newer Parlo.
    fn to_install(&self) -> Option<&Release> {
        let run = || self.versions.iter().filter(|release| release.runs_here());
        newest(run().filter(|release| release.version.pre.is_empty())).or_else(|| newest(run()))
    }

    pub fn installs(&self) -> Option<&Version> {
        self.to_install().map(|release| &release.version)
    }

    /// The version to update to, or none. An error when there are only some
    /// that this Parlo does not run.
    fn to_update(&self, ask: &Ask) -> Result<Option<&Release>, Trouble> {
        let wanted = || {
            self.versions
                .iter()
                .filter(|release| ask.wants(&release.version))
        };
        match newest(wanted().filter(|release| release.runs_here())) {
            Some(release) => Ok(Some(release)),
            None => match newest(wanted()) {
                Some(release) => Err(Trouble::NewerParlo(release.version.clone())),
                None => Ok(None),
            },
        }
    }
}

impl Icon {
    /// The icon its manifest names.
    pub fn of_package(package: &Package) -> Option<Self> {
        let svg = package.assets.get(package.manifest.icon.as_ref()?)?;
        let svg = (svg.len() <= MAX_ICON).then_some(svg)?;
        Self::of(std::str::from_utf8(svg).ok()?)
    }

    /// An icon of shapes and nothing else, or none. Whoever wrote it may be
    /// anybody, and an SVG can name other files, here or elsewhere, and itself
    /// many times over.
    fn of(svg: &str) -> Option<Self> {
        const SHAPES: [&str; 10] = [
            "svg", "g", "path", "circle", "ellipse", "rect", "line", "polyline", "polygon", "title",
        ];
        let mut tags = svg.split('<').skip(1).map(|tag| {
            let tag = tag.strip_prefix('/').unwrap_or(tag);
            let end = tag.find(|c: char| !c.is_ascii_alphanumeric());
            &tag[..end.unwrap_or(tag.len())]
        });
        let small = svg.to_ascii_lowercase();
        let plain = is_shallow(svg)
            && tags.all(|tag| SHAPES.contains(&tag))
            && ["href", "url", "style", "dash", "&"]
                .iter()
                .all(|word| !small.contains(word));
        let reads = || resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()).is_ok();
        if !plain || !reads() {
            return None;
        }
        let svg = in_text_color(svg);
        Some(Self {
            uri: format!("bytes://plugin-icon/{}", manifest::sha256(svg.as_bytes())),
            of_text: svg.contains(OF_TEXT),
            svg: svg.into(),
        })
    }

    /// What egui knows it by while the text has this colour, as `#rrggbb`.
    pub fn uri(&self, text: &str) -> String {
        let text = if self.of_text { text } else { "" };
        format!("{}-{}.svg", self.uri, text.trim_start_matches('#'))
    }

    /// The picture itself, for a text of this colour.
    pub fn svg(&self, text: &str) -> Vec<u8> {
        self.svg.replace(OF_TEXT, text).into_bytes()
    }
}

/// What an SVG calls the colour of the text around it.
const OF_TEXT: &str = "currentColor";

/// An icon all in white, as those of Parlo's own plugins are, or all in black,
/// as one is that names no colour, would not be seen on a page as light or as
/// dark: it is drawn in the colour of the text. Any other stays as it is.
fn in_text_color(svg: &str) -> Cow<'_, str> {
    const WHITE: [&str; 3] = ["#ffffff", "#fff", "white"];
    const BLACK: [&str; 3] = ["#000000", "#000", "black"];
    let colors: BTreeSet<&str> = svg
        .split(['<', ' ', '\n', '\r', '\t'])
        .filter_map(|part| {
            let value = part
                .strip_prefix("fill=")
                .or_else(|| part.strip_prefix("stroke="))?;
            value.split(['"', '\'']).nth(1)
        })
        .filter(|color| *color != "none")
        .collect();
    let all = |known: [&str; 3]| {
        let mut colors = colors.iter();
        colors.all(|color| known.iter().any(|known| color.eq_ignore_ascii_case(known)))
    };
    let black = all(BLACK);
    if !black && !all(WHITE) {
        return svg.into();
    }
    let mut svg = svg.to_owned();
    for color in colors {
        for quote in ['"', '\''] {
            svg = svg.replace(
                &format!("{quote}{color}{quote}"),
                &format!("{quote}{OF_TEXT}{quote}"),
            );
        }
    }
    // What names no colour is filled with black.
    let root = svg.split('>').next().unwrap_or_default();
    if black
        && !root
            .split_whitespace()
            .any(|part| part.starts_with("fill="))
    {
        svg = svg.replacen("<svg", &format!("<svg fill=\"{OF_TEXT}\""), 1);
    }
    svg.into()
}

/// Whether no element of an SVG is too deep in others. Looked at before any
/// reader of XML is, which goes as deep as the file does.
fn is_shallow(svg: &str) -> bool {
    let mut depth = 0_usize;
    svg.split('<').skip(1).all(|tag| {
        if tag.starts_with('/') {
            depth = depth.saturating_sub(1);
        } else if !is_closed(tag) {
            depth += 1;
        }
        depth <= MAX_DEPTH
    })
}

/// Whether an element ends in its own tag. A value may have a `/>` too.
fn is_closed(tag: &str) -> bool {
    let (mut quote, mut last) = (None, ' ');
    for char in tag.chars() {
        match (quote, char) {
            (Some(open), _) if open == char => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(char),
            (None, '>') => return last == '/',
            (None, _) => {}
        }
        last = char;
    }
    false
}

/// The list to look for.
#[derive(Clone, Debug)]
pub struct Wanted {
    pub place: Place,
    /// Who signed the last one.
    pub key: Option<String>,
    /// The number of the last one.
    pub serial: u64,
    /// Of the last one, when it is still at hand.
    pub etag: Option<String>,
}

impl Wanted {
    pub fn new(place: Place) -> Self {
        Self {
            place,
            key: None,
            serial: 0,
            etag: None,
        }
    }
}

/// The files of a list as they came, to keep and to check again.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Kept {
    #[serde(default)]
    pub etag: Option<String>,
    pub index: String,
    #[serde(default)]
    pub signature: Option<String>,
}

/// A list that was fetched and checked.
#[derive(Debug)]
pub struct Fresh {
    pub list: Arc<List>,
    pub kept: Kept,
}

impl Repositories {
    /// Whose the list at a place has to be.
    pub fn whose<'a>(&'a self, place: &Place, key: Option<&'a str>) -> Whose<'a> {
        if place.is_official() {
            Whose::Official(&self.official)
        } else {
            Whose::Any(key)
        }
    }

    /// Fetches a list. None when it is the one there was.
    pub fn list(&self, wanted: &Wanted) -> Result<Option<Fresh>, Trouble> {
        let index = wanted.place.file(&self.base, LIST);
        let Some(index) = self.get(&index, wanted.etag.as_deref(), MAX_LIST, FOR_INDEX)? else {
            // The same that nobody signed may be signed since: then it is read
            // anew, for its key to count from now on.
            let unsigned = wanted.key.is_none() && !wanted.place.is_official();
            if unsigned && self.signature(&wanted.place)?.is_some() {
                let anew = Wanted {
                    etag: None,
                    ..wanted.clone()
                };
                return self.list(&anew);
            }
            return Ok(None);
        };
        let signature = self.signature(&wanted.place)?;
        let whose = self.whose(&wanted.place, wanted.key.as_deref());
        let list = List::read(&index.body, signature.as_deref(), whose)?;
        if list.serial < wanted.serial {
            return Err(Trouble::Older);
        }
        let text = |bytes| String::from_utf8(bytes).map_err(|_| Trouble::Damaged);
        Ok(Some(Fresh {
            list: Arc::new(list),
            kept: Kept {
                etag: index.etag,
                index: text(index.body)?,
                signature: signature.map(text).transpose()?,
            },
        }))
    }

    /// Fetches the signature of a list, or none when there is no such file.
    fn signature(&self, place: &Place) -> Result<Option<Vec<u8>>, Trouble> {
        let signature = place.file(&self.base, SIGNATURE);
        match self.get(&signature, None, MAX_SIGNATURE, FOR_INDEX) {
            Ok(signature) => Ok(signature.map(|signature| signature.body)),
            Err(Trouble::Nothing) => Ok(None),
            Err(Trouble::Damaged) => Err(Trouble::BadSignature),
            Err(why) => Err(why),
        }
    }

    /// Fetches a plugin of a list, for who has none of it.
    pub fn fetch_listed(
        &self,
        wanted: &Wanted,
        list: &List,
        id: &str,
    ) -> Result<Candidate, Trouble> {
        let plugin = list.plugin(id).ok_or(Trouble::Nothing)?;
        let release = plugin
            .to_install()
            .ok_or_else(|| match newest(plugin.versions.iter()) {
                Some(release) => Trouble::NewerParlo(release.version.clone()),
                None => Trouble::Nothing,
            })?;
        self.release(wanted, list, plugin, release)
    }

    /// Looks in a list whether there is a newer version than the one installed.
    /// `etag` is the list's: of the one the plugin was looked for in last there
    /// is nothing new to say.
    pub fn look_in(
        &self,
        wanted: &Wanted,
        list: &List,
        etag: Option<String>,
        ask: &Ask,
    ) -> Result<Found, Trouble> {
        if etag.is_some() && etag == ask.etag {
            return Ok(Found::Unchanged);
        }
        // One that is no longer there goes on as it is.
        let release = match list.plugin(&ask.id) {
            Some(plugin) => plugin.to_update(ask)?.map(|release| (plugin, release)),
            None => None,
        };
        let Some((plugin, release)) = release else {
            return Ok(Found::Current { etag });
        };
        let candidate = Box::new(self.release(wanted, list, plugin, release)?);
        Ok(Found::Fetched { etag, candidate })
    }

    /// Fetches a package, which has to be the one its list names.
    fn release(
        &self,
        wanted: &Wanted,
        list: &List,
        plugin: &Listed,
        release: &Release,
    ) -> Result<Candidate, Trouble> {
        let file = wanted.place.file(&self.base, &release.file);
        let answer = match self.get(&file, None, release.size, FOR_PACKAGE) {
            // The list may be there before the package is.
            Err(Trouble::Nothing) => return Err(Trouble::Changing),
            Err(Trouble::Damaged) => return Err(Trouble::AnotherPackage),
            answer => answer?.ok_or(Trouble::NoAnswer)?,
        };
        let source = match list.standing {
            Standing::Official => Source::Official,
            Standing::Signed(_) | Standing::Nobody => Source::Local,
        };
        release.check(&plugin.id, &answer.body, source)?;
        Ok(Candidate::from_list(
            answer.body,
            &wanted.place,
            &list.standing,
        )?)
    }
}

/// Checks every package an index names and writes its signature beside the
/// index.
pub(super) fn sign(path: &Path, pair: &Ed25519KeyPair) -> Result<Signed, String> {
    let bytes = read_file(path)?;
    let list = List::parse(&bytes, Standing::Nobody).map_err(|_| {
        format!(
            "{}: it is not an index this Parlo reads, or something in it is not allowed",
            path.display()
        )
    })?;
    for plugin in &list.plugins {
        for release in &plugin.versions {
            let package = path.with_file_name("").join(&release.file);
            let archive = read_file(&package)?;
            // One for another Parlo cannot be read by this one.
            let same = if manifest::is_served_api(&release.api) {
                release
                    .check(&plugin.id, &archive, Source::Development)
                    .is_ok()
            } else {
                release.is_of(&archive)
            };
            if !same {
                return Err(format!(
                    "{}: it is not the package the index names: write the index again",
                    package.display()
                ));
            }
        }
    }
    let key = hex(pair.public_key().as_ref());
    let signature = Signature {
        key: key.clone(),
        signature: hex(pair.sign(&signed_bytes(&bytes)).as_ref()),
    };
    let mut text = serde_json::to_string_pretty(&signature).unwrap_or_default();
    text.push('\n');
    let beside = path.with_file_name(SIGNATURE);
    fastframe_file::write(&beside, text)
        .map_err(|error| format!("cannot write {}: {error}", beside.display()))?;
    Ok(Signed {
        what: format!("{} {}", list.name, list.serial),
        key,
    })
}

#[cfg(test)]
pub(crate) mod tests;
