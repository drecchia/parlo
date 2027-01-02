//! What the user agrees to when enabling a plugin, computed from its manifest.
//!
//! The text here is source strings for the interface to translate and draw.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::condition;
use super::exits::folders;
use super::manifest::commands::Command;
use super::manifest::shared::{self, Words};
use super::manifest::{
    self, Choice, EventEntry, HookEntry, Manifest, OnError, Setting, SettingScope, SettingType,
    Waits,
};
use super::types::{ChatKind, SendKind, When, draft};

/// Everything a plugin may do. It is stored when the user accepts, and
/// compared with what an update asks for. The order of the manifest does not
/// show in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Consent {
    pub plugin: String,
    /// The name in the manifest. The consent page always shows this one, also
    /// beside its translation. It is not a permission, so it is not compared.
    pub name: String,
    pub capabilities: BTreeSet<String>,
    pub events: BTreeSet<Entry>,
    pub anchors: BTreeSet<Entry>,
    /// What it does with what the user sends. Consents of before there were
    /// hooks have none.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub hooks: BTreeSet<Hook>,
    /// What it may ask of the provider's host beside chats and transcripts.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub paths: BTreeSet<String>,
    /// The variables of the environment it may read.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub env: BTreeSet<String>,
    /// The variables that name folders whose files it may read.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub folders: BTreeSet<String>,
    /// The folders in the user's documents that it has before the user picks any.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub places: BTreeSet<String>,
    /// What its listeners answer to who has no token.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub public: BTreeSet<String>,
    /// The ports its listeners answer at until the user picks another. They open
    /// with the plugin. A consent of before this was kept has none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub listeners: BTreeMap<String, u16>,
    /// The pages that may ask at its listeners.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub origins: BTreeSet<String>,
    /// Its commands on Parlo's command line.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub typed: BTreeSet<String>,
    /// The types of records it shares with other plugins, and those of others
    /// that it reads.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub provides: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub consumes: BTreeSet<String>,
    /// Its requests may go to the local network without encryption.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lan: bool,
    /// The programs it may run.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub commands: BTreeSet<Command>,
}

/// A stage of a send, when the plugin takes part in it, and what happens when
/// it cannot answer.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Hook {
    #[serde(flatten)]
    pub entry: Entry,
    pub sends: BTreeSet<String>,
    #[serde(default)]
    pub unanswered: Unanswered,
    /// What has to be on for the user to be offered to send what it could not
    /// look at: that setting, and those it waits for. Without any, they always
    /// are; so it is in a consent of before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<Vec<Gate>>,
}

/// What becomes of a send that the plugin could not look at.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Unanswered {
    #[default]
    Waits,
    Leaves,
    /// It leaves while a setting is on: that one, and those it waits for.
    LeavesWhile(Vec<Gate>),
}

/// An event or an anchor, and when it is used.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Entry {
    pub name: String,
    /// The setting that has to be on, and those it waits for in turn. All of
    /// them hold together.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<Gate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kinds: Option<BTreeSet<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_me: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_kinds: Option<BTreeSet<String>>,
    /// Only texts that name one of the plugin's own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mention: bool,
}

/// A setting that has to be on, and all that decides whether it is.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Gate {
    pub key: String,
    /// None in a consent of before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SettingType>,
    /// The value it has to have, for one that is more than on or off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is: Option<String>,
    /// It limits less than one the user turns on.
    pub starts_on: bool,
    pub scope: SettingScope,
    /// The chats that have it; in any other it is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_kinds: Option<BTreeSet<String>>,
}

const ENV: &str = "Read these variables that Parlo was started with";
const FOLDERS: &str = "Read the files of the folders named in these variables of your system";
const PLACES: &str = "Read and write in this folder, until you pick another in its settings";
const PUBLIC: &str =
    "Answer these to whoever asks, without the token. They must tell nothing of yours";
const ORIGINS: &str = "Take requests from the pages of these sites, with the token";
const TYPED: &str = "Answer these words after Parlo's name on the command line";
const LAN: &str = "Send what it holds to the addresses you type in its settings, also on your local network, where plain HTTP is not encrypted";
const COMMANDS: &str = "Run these programs, each once you allow it on this plugin's page";
const NAMED_BY: &str = "Run the program these variables name in place of its own";
const STRIPPED: &str = "Start its programs without these variables";
const MENTIONS: &str = "Only texts that name one of its own after @";

/// The types of records a plugin makes for the others, and those of others
/// that it reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sharing {
    pub provides: BTreeSet<String>,
    pub consumes: BTreeSet<String>,
}

impl Sharing {
    /// How it and the plugin of `other` are a pair, as source strings with the
    /// name of that one in `{plugin}`. The user is told and does not agree to
    /// it: whichever plugin comes later, the permissions stay the same.
    pub fn pairs_with<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = &'static str> + 'a {
        type Pair = fn(&Words) -> &'static str;
        let ends: [(Pair, _, _); 2] = [
            (|words| words.read_by, &self.provides, &other.consumes),
            (|words| words.made_by, &other.provides, &self.consumes),
        ];
        ends.into_iter().flat_map(|(source, made, read)| {
            made.intersection(read)
                .filter_map(move |name| Some(source(&shared::kind(name)?.words)))
        })
    }
}

/// What matters most about a plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub reads: bool,
    /// It can send what it holds by itself.
    pub sends: bool,
    /// And elsewhere than to the AI providers.
    pub elsewhere: bool,
    /// It can show links, whose address can hold what it read.
    pub links: bool,
    /// Other plugins get what it finds, and may have a way out of their own.
    pub shares: bool,
}

impl Outcome {
    pub fn source(self) -> &'static str {
        if self.reads && self.shares {
            return match (self.elsewhere, self.sends, self.links) {
                (true, _, false) => {
                    "Can read your chats, send them elsewhere, as said below, and share what it finds with other plugins, which may send it elsewhere too"
                }
                (true, _, true) => {
                    "Can read your chats, send them elsewhere, as said below, and share what it finds with other plugins, which may send it elsewhere too. A link it shows can also carry what it read to a website when you open it"
                }
                (false, true, false) => {
                    "Can read your chats, send them to the AI providers you pick for it, and share what it finds with other plugins, which may send it elsewhere"
                }
                (false, true, true) => {
                    "Can read your chats, send them to the AI providers you pick for it, and share what it finds with other plugins, which may send it elsewhere. A link it shows can also carry what it read to a website when you open it"
                }
                (false, false, false) => {
                    "Can read your chats and share what it finds with other plugins, which may send it elsewhere"
                }
                (false, false, true) => {
                    "Can read your chats and share what it finds with other plugins, which may send it elsewhere. A link it shows can also carry what it read to a website when you open it"
                }
            };
        }
        if self.elsewhere {
            return match (self.reads, self.links) {
                (true, false) => "Can read your chats and send them elsewhere, as said below",
                (true, true) => {
                    "Can read your chats and send them elsewhere, as said below. A link it shows can also carry what it read to a website when you open it"
                }
                (false, _) => "Can send data elsewhere, as said below, and cannot read your chats",
            };
        }
        match (self.reads, self.sends, self.links) {
            (true, true, false) => {
                "Can read your chats and send them to the AI providers you pick for it"
            }
            (true, true, true) => {
                "Can read your chats and send them to the AI providers you pick for it. A link it shows can also carry what it read to a website when you open it"
            }
            (true, false, false) => "Can read your chats, and has no way to send them anywhere",
            (true, false, true) => {
                "Can read your chats. It sends nothing by itself, but a link it shows can carry what it read to a website when you open it"
            }
            // Without reading, a link has nothing of the user's to carry.
            (false, true, _) => {
                "Can send data to the AI providers you pick for it, and cannot read your chats"
            }
            (false, false, _) => "Cannot read your chats, and has no way to send anything",
        }
    }
}

/// One line of the consent page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub source: &'static str,
    /// All of them apply together.
    pub limits: Vec<Limit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Limit {
    /// A setting that has to be on; its label is in the manifest. One that
    /// `starts_on` limits nothing until the user turns it off, so the page has
    /// to say so.
    Setting {
        key: String,
        starts_on: bool,
        scope: SettingScope,
        /// Source strings, one per kind of chat that has it; none for all.
        chats: Vec<&'static str>,
    },
    /// Source strings, one per kind of message.
    Messages(Vec<&'static str>),
    /// Source string for whose messages.
    Sender(&'static str),
    /// Source strings, one per kind of chat.
    Chats(Vec<&'static str>),
    /// Paths or variables, as the manifest has them.
    Paths(Vec<String>),
    /// Source strings, one per kind of send.
    Sends(Vec<&'static str>),
    /// Source string for what becomes of what it could not look at, or for who
    /// may send that. With a setting's key, that one has to be on for it.
    Unanswered(&'static str, Option<String>),
}

impl Consent {
    /// Whether other programs can ask it something.
    pub fn has_door(&self) -> bool {
        let door = |entry: &Entry| [draft::LISTENERS, draft::CLI].contains(&entry.name.as_str());
        self.anchors.iter().any(door)
    }

    pub fn of(manifest: &Manifest) -> Self {
        let entry = |name: &str, when: &When| Entry::new(name, when, &manifest.settings);
        Self {
            plugin: manifest.id.clone(),
            name: manifest.name.clone(),
            capabilities: manifest
                .capabilities
                .iter()
                .map(|&name| name.to_owned())
                .collect(),
            events: manifest
                .events
                .iter()
                .map(|e| entry(e.event, &e.when))
                .collect(),
            anchors: {
                let shown = manifest.contributes.iter();
                let mut anchors: BTreeSet<Entry> =
                    shown.map(|c| entry(c.anchor, &c.when)).collect();
                let always = When::default();
                if !manifest.listeners.is_empty() {
                    anchors.insert(entry(draft::LISTENERS, &always));
                }
                if !manifest.cli.is_empty() {
                    anchors.insert(entry(draft::CLI, &always));
                }
                anchors
            },
            hooks: manifest
                .hooks
                .iter()
                .map(|hook| Hook {
                    entry: entry(hook.stage, &hook.when),
                    sends: hook
                        .kinds
                        .iter()
                        .map(|k| send_kind(*k).to_owned())
                        .collect(),
                    unanswered: match &hook.on_error {
                        OnError::Park => Unanswered::Waits,
                        OnError::Pass => Unanswered::Leaves,
                        OnError::Setting(key) => {
                            Unanswered::LeavesWhile(gates(Some(key), &manifest.settings))
                        }
                    },
                    answer: hook
                        .answer
                        .as_deref()
                        .map(|key| gates(Some(key), &manifest.settings)),
                })
                .collect(),
            paths: manifest.paths.clone(),
            env: manifest.env.clone(),
            folders: manifest
                .settings
                .iter()
                .filter_map(|setting| setting.env.clone())
                .collect(),
            places: manifest
                .settings
                .iter()
                .filter_map(folders::default_name)
                .map(str::to_owned)
                .collect(),
            public: manifest
                .listeners
                .iter()
                .flat_map(|listener| &listener.public)
                .map(|(method, path)| format!("{method} /{path}"))
                .collect(),
            listeners: manifest
                .listeners
                .iter()
                .map(|listener| (listener.id.clone(), listener.port))
                .collect(),
            origins: manifest
                .listeners
                .iter()
                .flat_map(|listener| listener.origins.iter().cloned())
                .collect(),
            typed: manifest
                .cli
                .iter()
                .flat_map(|entry| [Some(entry.command.clone()), entry.alias.clone()])
                .flatten()
                .collect(),
            provides: manifest.provides.clone(),
            consumes: manifest.consumes.clone(),
            lan: manifest.lan,
            commands: manifest.commands.iter().cloned().collect(),
        }
    }

    pub fn outcome(&self) -> Outcome {
        let known = || {
            self.capabilities
                .iter()
                .filter_map(|name| manifest::capability(name))
        };
        Outcome {
            reads: known().any(|c| c.reads),
            // Whoever asks it, be it a page or a program, is somewhere else.
            sends: self.has_door() || known().any(|c| c.exit),
            elsewhere: self.has_door() || known().any(|c| c.exit && c.name != manifest::LLM_USE),
            links: self
                .anchors
                .iter()
                .filter_map(|entry| manifest::anchor(&entry.name))
                .any(|anchor| anchor.links),
            shares: !self.provides.is_empty(),
        }
    }

    pub fn sharing(&self) -> Sharing {
        Sharing {
            provides: self.provides.clone(),
            consumes: self.consumes.clone(),
        }
    }

    /// What the consent page says, the outcome first.
    pub fn lines(&self) -> Vec<Line> {
        self.lines_beyond(None)
    }

    /// The same without what was agreed to before. It is what makes
    /// [`widens`] ask that shows here, whether or not its words are new.
    pub fn lines_beyond(&self, agreed: Option<&Self>) -> Vec<Line> {
        let plain = |source| Line {
            source,
            limits: Vec::new(),
        };
        let mut lines = Vec::new();
        if agreed.is_none_or(|agreed| agreed.outcome() != self.outcome()) {
            lines.push(plain(self.outcome().source()));
        }
        lines.extend(
            self.capabilities
                .iter()
                .filter(|name| {
                    agreed.is_none_or(|agreed| {
                        let wider = *name == manifest::NET_HTTP && self.lan && !agreed.lan;
                        !agreed.capabilities.contains(*name) || wider
                    })
                })
                .filter_map(|name| manifest::capability(name))
                .map(|known| {
                    let in_lan = known.name == manifest::NET_HTTP && self.lan;
                    plain(if in_lan { LAN } else { known.may })
                }),
        );
        let is_new = |entry: &Entry, of: fn(&Self) -> &BTreeSet<Entry>| {
            agreed.is_none_or(|agreed| !of(agreed).iter().any(|before| before.covers(entry)))
        };
        let events = self.events.iter();
        let anchors = self.anchors.iter();
        let points = events
            .filter(|entry| is_new(entry, |consent| &consent.events))
            .map(|entry| (entry, manifest::event(&entry.name)))
            .chain(
                anchors
                    .filter(|entry| {
                        is_new(entry, |consent| &consent.anchors)
                            || entry.name == draft::LISTENERS
                                && agreed.is_some_and(|agreed| agreed.opens_less(self))
                    })
                    .map(|entry| (entry, manifest::anchor(&entry.name))),
            );
        lines.extend(points.filter_map(|(entry, known)| {
            Some(Line {
                source: known?.may,
                limits: match entry.name.as_str() {
                    draft::LISTENERS => {
                        let at = |port: &u16| format!("{}:{port}", std::net::Ipv4Addr::LOCALHOST);
                        let known = agreed.map(|agreed| &agreed.listeners);
                        let opens = self.listeners.iter().filter(|(id, port)| {
                            known.is_none_or(|known| known.get(*id) != Some(port))
                        });
                        vec![Limit::Paths(opens.map(|(_, port)| at(port)).collect())]
                    }
                    _ => entry.limits(),
                },
            })
        }));
        let hooks = self.hooks.iter().filter(|hook| {
            agreed.is_none_or(|agreed| !agreed.hooks.iter().any(|before| before.covers(hook)))
        });
        lines.extend(hooks.filter_map(|hook| {
            let mut limits = vec![Limit::Sends(hook.covered())];
            limits.extend(hook.entry.limits());
            limits.push(hook.unanswered.limit());
            limits.extend(hook.answered());
            Some(Line {
                source: manifest::hook(&hook.entry.name)?.may,
                limits,
            })
        }));
        let paths = self
            .paths
            .iter()
            .filter(|path| agreed.is_none_or(|agreed| !agreed.paths.contains(*path)));
        let paths: Vec<String> = paths.cloned().collect();
        if !paths.is_empty() {
            lines.push(Line {
                source: "Send requests of its own making to the providers you pick for it",
                limits: vec![Limit::Paths(paths)],
            });
        }
        type Listed = fn(&Consent) -> &BTreeSet<String>;
        let listed: [(Listed, &'static str); 6] = [
            (|consent| &consent.env, ENV),
            (|consent| &consent.folders, FOLDERS),
            (|consent| &consent.places, PLACES),
            (|consent| &consent.public, PUBLIC),
            (|consent| &consent.origins, ORIGINS),
            (|consent| &consent.typed, TYPED),
        ];
        for (of, source) in listed {
            let names = of(self).iter();
            let names: Vec<String> = names
                .filter(|name| agreed.is_none_or(|agreed| !of(agreed).contains(*name)))
                .map(|name| match source {
                    PLACES => whole_place(name),
                    FOLDERS => named_folders(name),
                    _ => name.clone(),
                })
                .collect();
            if !names.is_empty() {
                lines.push(Line {
                    source,
                    limits: vec![Limit::Paths(names)],
                });
            }
        }
        type Names = fn(&Consent) -> &BTreeSet<String>;
        type Said = fn(&Words) -> &'static str;
        let types: [(Names, Said); 2] = [
            (|consent| &consent.provides, |words| words.provides),
            (|consent| &consent.consumes, |words| words.consumes),
        ];
        for (of, source) in types {
            let new = of(self)
                .iter()
                .filter(|name| agreed.is_none_or(|agreed| !of(agreed).contains(*name)));
            // The manifest has none that Parlo does not know.
            let known = new.filter_map(|name| shared::kind(name));
            lines.extend(known.map(|kind| plain(source(&kind.words))));
        }
        let commands = self.commands.iter().filter(|command| {
            agreed.is_none_or(|agreed| !agreed.commands.iter().any(|b| b.covers(command)))
        });
        let commands: Vec<&Command> = commands.collect();
        let programs = commands.iter().map(|command| command.program().to_owned());
        let variables = commands.iter().filter_map(|c| c.env_override.clone());
        let stripped = commands.iter().flat_map(|c| c.env_remove.iter().cloned());
        for (source, names) in [
            (COMMANDS, programs.collect::<Vec<_>>()),
            (NAMED_BY, variables.collect()),
            (STRIPPED, stripped.collect()),
        ] {
            if !names.is_empty() {
                lines.push(Line {
                    source,
                    limits: vec![Limit::Paths(names)],
                });
            }
        }
        lines
    }

    /// What the plugin checks before it is sent, as source strings.
    pub fn checks(&self) -> Vec<&'static str> {
        let mut checks = Vec::new();
        for hook in self.hooks.iter().filter(|hook| hook.is_guard()) {
            for kind in hook.covered() {
                if !checks.contains(&kind) {
                    checks.push(kind);
                }
            }
        }
        checks
    }

    /// The same for the same permissions, however the manifest orders them,
    /// and across versions of Parlo.
    pub fn fingerprint(&self) -> String {
        // Lengths before the parts, so that no two lists read the same.
        let mut bytes = Vec::new();
        let mut part = |text: &str| {
            bytes.extend((text.len() as u64).to_le_bytes());
            bytes.extend(text.as_bytes());
        };
        let list = |part: &mut dyn FnMut(&str), items: &BTreeSet<String>| {
            part(&items.len().to_string());
            items.iter().for_each(|item| part(item));
        };
        part("parlo-consent-1");
        part(&self.plugin);
        list(&mut part, &self.capabilities);
        let hooks: BTreeSet<Entry> = self.hooks.iter().map(|hook| hook.entry.clone()).collect();
        let mut lists = vec![&self.events, &self.anchors];
        // As it was for a plugin without any.
        if !hooks.is_empty() {
            lists.push(&hooks);
            for hook in &self.hooks {
                part(&hook.entry.name);
                list(&mut part, &hook.sends);
                match &hook.unanswered {
                    Unanswered::Waits => part("waits"),
                    Unanswered::Leaves => part("leaves"),
                    Unanswered::LeavesWhile(gates) => {
                        part("leaves while");
                        part(&gates.len().to_string());
                        for gate in gates {
                            part(&gate.key);
                            part(gate.is.as_deref().unwrap_or_default());
                            part(if gate.starts_on { "on" } else { "off" });
                        }
                    }
                }
                if let Some(gates) = &hook.answer {
                    part("answered while");
                    part(&gates.len().to_string());
                    for gate in gates {
                        part(&gate.key);
                        part(gate.is.as_deref().unwrap_or_default());
                        part(if gate.starts_on { "on" } else { "off" });
                    }
                }
            }
        }
        if !self.paths.is_empty() {
            part("paths");
            list(&mut part, &self.paths);
        }
        for (name, items) in [
            ("env", &self.env),
            ("folders", &self.folders),
            ("places", &self.places),
            ("public", &self.public),
            ("origins", &self.origins),
            ("typed", &self.typed),
            ("provides", &self.provides),
            ("consumes", &self.consumes),
        ] {
            if !items.is_empty() {
                part(name);
                list(&mut part, items);
            }
        }
        if self.lan {
            part("lan");
        }
        if !self.commands.is_empty() {
            part("commands");
            part(&self.commands.len().to_string());
            for command in &self.commands {
                part(&command.name);
                for name in [
                    &command.windows,
                    &command.linux,
                    &command.macos,
                    &command.env_override,
                ] {
                    part(name.as_deref().unwrap_or_default());
                }
                list(&mut part, &command.env_remove.iter().cloned().collect());
            }
        }
        for entries in lists {
            part(&entries.len().to_string());
            for entry in entries {
                part(&entry.name);
                // Each condition present is tagged; the empty tag ends the entry.
                for gate in &entry.settings {
                    part("setting");
                    part(&gate.key);
                    if let Some(is) = &gate.is {
                        part("is");
                        part(is);
                    }
                    part(if gate.starts_on { "on" } else { "off" });
                    part(match gate.scope {
                        SettingScope::App => "app",
                        SettingScope::Chat => "chat",
                        SettingScope::AppOverChat => "app-over-chat",
                    });
                    match &gate.chat_kinds {
                        None => part("every chat"),
                        Some(kinds) => list(&mut part, kinds),
                    }
                }
                if let Some(kinds) = &entry.kinds {
                    part("kinds");
                    list(&mut part, kinds);
                }
                if let Some(from_me) = entry.from_me {
                    part("from-me");
                    part(if from_me { "yes" } else { "no" });
                }
                if let Some(kinds) = &entry.chat_kinds {
                    part("chat-kinds");
                    list(&mut part, kinds);
                }
                if entry.mention {
                    part("mention");
                }
                part("");
            }
        }
        manifest::sha256(&bytes)
    }
}

/// The variable, and what it holds now.
fn named_folders(variable: &str) -> String {
    match std::env::var_os(variable) {
        Some(value) => format!("{variable} ({})", value.display()),
        None => variable.to_owned(),
    }
}

/// The folder as the user finds it.
fn whole_place(name: &str) -> String {
    let place = folders::in_documents(name);
    place.map_or_else(|| name.to_owned(), |place| place.display().to_string())
}

impl Consent {
    /// Whether the other has a listener this one has not, or has elsewhere. Of a
    /// consent that says nothing of them nobody knows.
    fn opens_less(&self, other: &Self) -> bool {
        let mut others = other.listeners.iter();
        !self.listeners.is_empty() && others.any(|(id, port)| self.listeners.get(id) != Some(port))
    }

    /// The same with every gate changed, or without those that go.
    pub fn with_gates(&self, change: impl Fn(Gate) -> Option<Gate>) -> Self {
        let gates =
            |all: &[Gate]| -> Vec<Gate> { all.iter().cloned().filter_map(&change).collect() };
        let entry = |entry: &Entry| Entry {
            settings: gates(&entry.settings),
            ..entry.clone()
        };
        let hook = |hook: &Hook| Hook {
            entry: entry(&hook.entry),
            sends: hook.sends.clone(),
            unanswered: match &hook.unanswered {
                Unanswered::LeavesWhile(all) => Unanswered::LeavesWhile(gates(all)),
                other => other.clone(),
            },
            answer: hook.answer.as_deref().map(gates),
        };
        Self {
            events: self.events.iter().map(entry).collect(),
            anchors: self.anchors.iter().map(entry).collect(),
            hooks: self.hooks.iter().map(hook).collect(),
            ..self.clone()
        }
    }
}

/// Whether `new` may do anything that `old` may not, so that the user has to be
/// asked again.
pub fn widens(old: &Consent, new: &Consent) -> bool {
    let covered = |old: &BTreeSet<Entry>, new: &BTreeSet<Entry>| {
        new.iter()
            .all(|entry| old.iter().any(|before| before.covers(entry)))
    };
    old.plugin != new.plugin
        || !new.capabilities.is_subset(&old.capabilities)
        || !new.paths.is_subset(&old.paths)
        || !new.env.is_subset(&old.env)
        || !new.folders.is_subset(&old.folders)
        || !new.places.is_subset(&old.places)
        || !new.public.is_subset(&old.public)
        || !new.origins.is_subset(&old.origins)
        || !new.typed.is_subset(&old.typed)
        || !new.provides.is_subset(&old.provides)
        || !new.consumes.is_subset(&old.consumes)
        || (new.lan && !old.lan)
        || !new
            .commands
            .iter()
            .all(|command| old.commands.iter().any(|before| before.covers(command)))
        || !covered(&old.events, &new.events)
        || !covered(&old.anchors, &new.anchors)
        || old.opens_less(new)
        || !new
            .hooks
            .iter()
            .all(|hook| old.hooks.iter().any(|before| before.covers(hook)))
}

impl Hook {
    fn covers(&self, other: &Self) -> bool {
        self.entry.covers(&other.entry)
            && other.sends.is_subset(&self.sends)
            // A guard that lets more texts through unchecked is another one.
            && match (&self.unanswered, &other.unanswered) {
                (Unanswered::Leaves, _) | (_, Unanswered::Waits) => true,
                (Unanswered::LeavesWhile(before), Unanswered::LeavesWhile(now)) => before
                    .iter()
                    .all(|gate| now.iter().any(|other| gate.covers(other))),
                _ => false,
            }
            // So is one that offers to send more of them.
            && match (&self.answer, &other.answer) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(before), Some(now)) => before
                    .iter()
                    .all(|gate| now.iter().any(|other| gate.covers(other))),
            }
    }

    fn is_guard(&self) -> bool {
        self.entry.name == draft::GUARD
    }

    /// Who may send what a guard could not look at.
    fn answered(&self) -> Option<Limit> {
        if !self.is_guard() || self.unanswered == Unanswered::Leaves {
            return None;
        }
        Some(match &self.answer {
            None => Limit::Unanswered("You can send that unchecked", None),
            Some(gates) => Limit::Unanswered(
                "You can send that unchecked only while “{setting}” is on",
                gates.first().map(|gate| gate.key.clone()),
            ),
        })
    }

    fn covered(&self) -> Vec<&'static str> {
        let known = [SendKind::Text, SendKind::Edit, SendKind::Media];
        let covered = known
            .into_iter()
            .filter(|kind| self.sends.contains(send_kind(*kind)));
        covered
            .map(|kind| match kind {
                SendKind::Text => "Texts you send",
                SendKind::Edit => "Your edits",
                SendKind::Media => "Files and pictures, with their captions",
            })
            .collect()
    }
}

impl Unanswered {
    fn limit(&self) -> Limit {
        match self {
            Self::Waits => Limit::Unanswered("What it could not look at waits for you", None),
            Self::Leaves => {
                Limit::Unanswered("What it could not look at is sent all the same", None)
            }
            Self::LeavesWhile(gates) => Limit::Unanswered(
                "What it could not look at is sent all the same while “{setting}” is on, and waits for you otherwise",
                gates.first().map(|gate| gate.key.clone()),
            ),
        }
    }
}

impl Entry {
    fn new(name: &str, when: &When, settings: &[Setting]) -> Self {
        Self {
            name: name.to_owned(),
            settings: gates(when.setting.as_deref(), settings),
            kinds: when.kinds.as_ref().map(|k| k.iter().cloned().collect()),
            from_me: when.from_me,
            chat_kinds: chat_kinds(when),
            mention: when.mention == Some(true),
        }
    }

    /// Whether everything that passes `other` passes this one too.
    fn covers(&self, other: &Self) -> bool {
        self.name == other.name
            && self
                .settings
                .iter()
                .all(|gate| other.settings.iter().any(|other| gate.covers(other)))
            && within(&self.kinds, &other.kinds)
            && self
                .from_me
                .is_none_or(|from_me| other.from_me == Some(from_me))
            && within(&self.chat_kinds, &other.chat_kinds)
            && (!self.mention || other.mention)
    }

    fn limits(&self) -> Vec<Limit> {
        let mut limits = Vec::new();
        limits.extend(self.settings.iter().map(|gate| {
            Limit::Setting {
                key: gate.key.clone(),
                starts_on: gate.starts_on,
                scope: gate.scope,
                chats: gate
                    .chat_kinds
                    .as_ref()
                    .map(named_chats)
                    .unwrap_or_default(),
            }
        }));
        if let Some(kinds) = &self.kinds {
            limits.push(Limit::Messages(
                kinds.iter().filter_map(|kind| message_kind(kind)).collect(),
            ));
        }
        if let Some(from_me) = self.from_me {
            limits.push(Limit::Sender(if from_me {
                "Only messages you sent"
            } else {
                "Only messages from other people"
            }));
        }
        if let Some(kinds) = &self.chat_kinds {
            limits.push(Limit::Chats(named_chats(kinds)));
        }
        if self.mention {
            limits.push(Limit::Sender(MENTIONS));
        }
        limits
    }
}

impl Gate {
    /// Whether the other one is never on where this one would be off.
    fn covers(&self, other: &Self) -> bool {
        // In another scope other saved values count, so one the user turned off
        // could come back on.
        self.key == other.key
            && (self.kind.is_none() || self.kind == other.kind)
            && self.is == other.is
            && self.scope == other.scope
            && (self.starts_on || !other.starts_on)
            && within(&self.chat_kinds, &other.chat_kinds)
    }
}

/// Whether everything the second list lets through passes the first one too. No
/// list lets everything through.
fn within(limit: &Option<BTreeSet<String>>, other: &Option<BTreeSet<String>>) -> bool {
    match (limit, other) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(limit), Some(other)) => other.is_subset(limit),
    }
}

/// Whether a setting decides something the user agreed to: what the plugin
/// hears, holds or draws, and what becomes of what it could not look at.
pub fn decides(manifest: &Manifest, key: &str) -> bool {
    let events = manifest.events.iter().map(|entry| &entry.when);
    let anchors = manifest.contributes.iter().map(|entry| &entry.when);
    let hooks = manifest.hooks.iter().map(|entry| &entry.when);
    let conditions = events.chain(anchors).chain(hooks);
    let named = conditions.filter_map(|when| when.setting.as_deref());
    let passing = manifest.hooks.iter().flat_map(|hook| {
        let unanswered = match &hook.on_error {
            OnError::Setting(key) => Some(key.as_str()),
            OnError::Pass | OnError::Park => None,
        };
        [unanswered, hook.answer.as_deref()].into_iter().flatten()
    });
    let listens = manifest.hears_with();
    named.chain(passing).chain(listens).any(|first| {
        gates(Some(first), &manifest.settings)
            .iter()
            .any(|gate| gate.key == key)
    })
}

impl Consent {
    /// A manifest with the hooks and the events of the change log agreed to,
    /// and the settings they name, for a plugin that is on and whose package
    /// does not run: what it would have looked at waits for it.
    pub fn hooks_alone(&self) -> Manifest {
        let mut settings: Vec<Setting> = Vec::new();
        let mut add = |gates: &[Gate]| {
            for (at, gate) in gates.iter().enumerate() {
                let known = settings.iter_mut().find(|setting| setting.key == gate.key);
                let is = gate.is.iter().map(|value| Choice {
                    value: value.clone(),
                    label: value.clone(),
                });
                if let Some(known) = known {
                    known.choices.extend(is);
                    continue;
                }
                let kind = gate.kind.unwrap_or(SettingType::Bool);
                settings.push(Setting {
                    key: gate.key.clone(),
                    label: gate.key.clone(),
                    description: None,
                    kind,
                    default: match &gate.is {
                        Some(is) if gate.starts_on => is.as_str().into(),
                        None if kind == SettingType::Bool => gate.starts_on.into(),
                        _ => serde_json::Value::Null,
                    },
                    scope: gate.scope,
                    when: When {
                        chat_kinds: named_kinds(gate.chat_kinds.as_ref()),
                        ..When::default()
                    },
                    enabled_when: gates.get(at + 1).map(|next| Waits {
                        key: next.key.clone(),
                        is: next.is.clone(),
                    }),
                    shown_when: None,
                    choices: is.collect(),
                    fields: Vec::new(),
                    max: None,
                    from: None,
                    empty: None,
                    unusable: None,
                    range: None,
                    placeholder: None,
                    hidden: false,
                    multiple: false,
                    env: None,
                });
            }
        };
        let mut events = Vec::new();
        for entry in &self.events {
            let logged = [draft::MESSAGE_EDITED, draft::MESSAGE_REVOKED];
            let Some(event) = logged.into_iter().find(|event| *event == entry.name) else {
                continue;
            };
            add(&entry.settings);
            events.push(EventEntry {
                event,
                when: When {
                    setting: entry.settings.first().map(|gate| gate.key.clone()),
                    kinds: entry
                        .kinds
                        .as_ref()
                        .map(|kinds| kinds.iter().cloned().collect()),
                    from_me: entry.from_me,
                    chat_kinds: named_kinds(entry.chat_kinds.as_ref()),
                    mention: entry.mention.then_some(true),
                    ..When::default()
                },
                keys: Vec::new(),
            });
        }
        let mut hooks = Vec::new();
        for hook in &self.hooks {
            let Some(known) = manifest::hook(&hook.entry.name) else {
                continue;
            };
            add(&hook.entry.settings);
            let on_error = match &hook.unanswered {
                Unanswered::Waits => OnError::Park,
                Unanswered::Leaves => OnError::Pass,
                Unanswered::LeavesWhile(gates) => {
                    add(gates);
                    gates
                        .first()
                        .map_or(OnError::Park, |gate| OnError::Setting(gate.key.clone()))
                }
            };
            if let Some(gates) = &hook.answer {
                add(gates);
            }
            let kinds = [SendKind::Text, SendKind::Edit, SendKind::Media];
            hooks.push(HookEntry {
                stage: known.name,
                kinds: kinds
                    .into_iter()
                    .filter(|kind| hook.sends.contains(send_kind(*kind)))
                    .collect(),
                when: When {
                    setting: hook.entry.settings.first().map(|gate| gate.key.clone()),
                    chat_kinds: named_kinds(hook.entry.chat_kinds.as_ref()),
                    mention: hook.entry.mention.then_some(true),
                    ..When::default()
                },
                on_error,
                // As the user has it, so that who runs it no longer does not
                // decide who may send past it.
                answer: hook
                    .answer
                    .as_ref()
                    .and_then(|gates| Some(gates.first()?.key.clone())),
                timeout: std::time::Duration::ZERO,
            });
        }
        Manifest {
            id: self.plugin.clone(),
            name: self.name.clone(),
            version: semver::Version::new(0, 0, 0),
            description: String::new(),
            license: String::new(),
            authors: Vec::new(),
            homepage: None,
            repository: None,
            icon: None,
            api: semver::Version::new(0, 0, 0),
            capabilities: BTreeSet::new(),
            paths: BTreeSet::new(),
            env: BTreeSet::new(),
            provides: BTreeSet::new(),
            consumes: BTreeSet::new(),
            lan: false,
            commands: Vec::new(),
            calls_audio: None,
            events,
            settings,
            contributes: Vec::new(),
            listeners: Vec::new(),
            cli: Vec::new(),
            hooks,
            skipped: Vec::new(),
        }
    }
}

const CHAT_KINDS: [ChatKind; 4] = [
    ChatKind::Direct,
    ChatKind::Group,
    ChatKind::Broadcast,
    ChatKind::Channel,
];

/// The source strings of these kinds of chat.
fn named_chats(kinds: &BTreeSet<String>) -> Vec<&'static str> {
    CHAT_KINDS
        .into_iter()
        .map(chat_kind)
        .filter(|(name, _)| kinds.contains(*name))
        .map(|(_, source)| source)
        .collect()
}

fn named_kinds(names: Option<&BTreeSet<String>>) -> Option<Vec<ChatKind>> {
    let named = |names: &BTreeSet<String>| {
        CHAT_KINDS
            .into_iter()
            .filter(|kind| names.contains(chat_kind(*kind).0))
            .collect()
    };
    names.map(named)
}

/// The named setting, then what it waits for, and so on. The manifest has no
/// circle of them.
fn gates(first: Option<&str>, settings: &[Setting]) -> Vec<Gate> {
    let named = |key: &str| settings.iter().find(|setting| setting.key == key);
    let first = first.and_then(named).map(|setting| (setting, None));
    std::iter::successors(first, |(setting, _)| {
        let waits = setting.enabled_when.as_ref()?;
        Some((named(&waits.key)?, waits.is.clone()))
    })
    .map(|(setting, is)| Gate {
        key: setting.key.clone(),
        kind: Some(setting.kind),
        starts_on: match &is {
            Some(is) => setting.default.as_str() == Some(is),
            None => condition::starts_on(setting),
        },
        is,
        scope: setting.scope,
        chat_kinds: chat_kinds(&setting.when),
    })
    .collect()
}

fn chat_kinds(when: &When) -> Option<BTreeSet<String>> {
    let kinds = when.chat_kinds.as_ref()?;
    Some(kinds.iter().map(|k| chat_kind(*k).0.to_owned()).collect())
}

fn send_kind(kind: SendKind) -> &'static str {
    match kind {
        SendKind::Text => "text",
        SendKind::Edit => "edit",
        SendKind::Media => "media",
    }
}

fn message_kind(name: &str) -> Option<&'static str> {
    Some(match name {
        "text" => "Text messages",
        "audio" => "Voice messages and audio",
        "image" => "Photos",
        "video" => "Videos",
        "document" => "Documents",
        "sticker" => "Stickers",
        "sticker-pack" => "Sticker packs",
        "interactive" => "Messages with buttons or lists",
        "location" => "Locations",
        "live-location" => "Live locations",
        "contact" => "Contact cards",
        "poll" => "Polls",
        "group-invitation" => "Group invitations",
        "call" => "Calls",
        "disappearing-timer" => "Changes of the disappearing messages timer",
        "phone-only" => "Messages that only the phone shows",
        "revoked" => "Deleted messages",
        "unsupported" => "Messages Parlo cannot show",
        _ => return None,
    })
}

/// The name in a manifest, and the source string.
fn chat_kind(kind: ChatKind) -> (&'static str, &'static str) {
    match kind {
        ChatKind::Direct => ("direct", "Direct chats"),
        ChatKind::Group => ("group", "Groups"),
        ChatKind::Broadcast => ("broadcast", "Broadcast lists"),
        ChatKind::Channel => ("channel", "Channels"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::manifest::tests::with;
    use super::super::text::fork_words;
    use super::*;

    const AUTO: &str = "[[settings]]\nkey = \"auto\"\nlabel = \"Auto\"\ntype = \"bool\"\n";

    fn consent(rest: &str) -> Consent {
        Consent::of(&with(rest).unwrap())
    }

    #[test]
    fn a_wider_way_out_is_asked_about_again_and_named() {
        let reach = |lan: &str, command: &str| {
            consent(&format!(
                "[[capabilities]]\nkind = \"net:http\"\nuser-origins = true\n{lan}\n\
                 [[capabilities]]\nkind = \"process:exec\"\ncommands = [{command}]"
            ))
        };
        let own = "{ name = \"orca\", env-remove = [\"SECRET\"] }";
        let before = reach("", own);
        assert!(!widens(&before, &reach("lan = false", own)));
        assert_ne!(before.outcome().source(), consent("").outcome().source());
        let asked = |after: &Consent| -> Vec<&str> {
            assert!(widens(&before, after));
            assert_ne!(before.fingerprint(), after.fingerprint());
            let lines = after.lines_beyond(Some(&before));
            lines.iter().map(|line| line.source).collect()
        };
        assert_eq!(asked(&reach("lan = true", own)), [LAN]);
        // The program would get the variable now.
        assert_eq!(asked(&reach("", "{ name = \"orca\" }")), [COMMANDS]);
        let another = format!("{own}, {{ name = \"git\" }}");
        assert_eq!(asked(&reach("", &another)), [COMMANDS]);
    }

    #[test]
    fn what_a_plugin_may_do_is_said_in_portuguese_too() {
        let points = [manifest::EVENTS, manifest::ANCHORS, manifest::HOOKS];
        let points = points.into_iter().flatten().map(|point| point.may);
        for may in points.chain(manifest::CAPABILITIES.iter().map(|one| one.may)) {
            let said = fork_words(crate::i18n::Locale::PortugueseBrazil, may);
            assert!(said.is_some(), "{may}");
        }
        for source in [ENV, LAN, COMMANDS, NAMED_BY, STRIPPED, MENTIONS] {
            let said = fork_words(crate::i18n::Locale::PortugueseBrazil, source);
            assert!(said.is_some(), "{source}");
        }
    }

    #[test]
    fn a_shared_type_goes_by_its_name_for_people() {
        let ends = consent(
            "[[provides]]\ntype = \"parlo.transcript\"\n\
             [[consumes]]\ntype = \"parlo.transcript\"\noptional = true",
        );
        let lines = ends.lines();
        for kind in shared::KINDS {
            let words = kind.words;
            for source in [words.provides, words.consumes] {
                let line = lines.iter().find(|line| line.source == source);
                assert!(line.is_some_and(|line| line.limits.is_empty()), "{lines:?}");
            }
            let pairs: Vec<_> = ends.sharing().pairs_with(&ends.sharing()).collect();
            assert_eq!(pairs, [words.read_by, words.made_by]);
            for source in [words.provides, words.consumes, words.read_by, words.made_by] {
                let said = fork_words(crate::i18n::Locale::PortugueseBrazil, source);
                let said = said.unwrap_or_else(|| panic!("{source}"));
                assert_eq!(said.contains("{plugin}"), source.contains("{plugin}"));
            }
        }
    }

    fn event(when: &str) -> Consent {
        consent(&format!(
            "{AUTO}[[events]]\nevent = \"message.stored\"\nwhen = {when}"
        ))
    }

    #[test]
    fn the_outcome_comes_first_and_says_what_can_leave() {
        let reads_and_sends = consent(
            "[[capabilities]]\nkind = \"llm:use\"\n[[events]]\nevent = \"message.stored\"\nwhen = { kinds = [\"audio\"], from-me = false }",
        );
        let lines = reads_and_sends.lines();
        assert!(
            lines[0]
                .source
                .starts_with("Can read your chats and send them to"),
            "{lines:?}"
        );
        assert_eq!(
            lines.last().unwrap().limits,
            [
                Limit::Messages(vec!["Voice messages and audio"]),
                Limit::Sender("Only messages from other people")
            ]
        );
        // A place that is drawn for a message tells the plugin about it.
        let menu = consent("[[contributes.chat-menu]]\nid = \"a\"");
        let nothing = Outcome {
            reads: false,
            sends: false,
            elsewhere: false,
            links: false,
            shares: false,
        };
        assert_eq!(
            menu.outcome(),
            Outcome {
                reads: true,
                ..nothing
            }
        );
        // Picking a provider is what lets the plugin use it.
        let provider =
            consent("[[settings]]\nkey = \"p\"\nlabel = \"Provider\"\ntype = \"provider\"");
        assert_eq!(
            provider.outcome(),
            Outcome {
                sends: true,
                ..nothing
            }
        );
        assert_eq!(consent("").outcome(), nothing);
    }

    #[test]
    fn a_folder_nobody_picked_is_named_and_agreed_to() {
        let folder = |name: &str| {
            consent(&format!(
                "[[capabilities]]\nkind = \"files:folders\"\n[[settings]]\nkey = \"f\"\n\
                 label = \"Folder\"\ntype = \"folder@1\"\n\
                 default = {{ place = \"documents\", name = \"{name}\" }}"
            ))
        };
        let (one, other) = (folder("Notes"), folder("PowerShell"));
        assert!(widens(&one, &other));
        assert_ne!(one.fingerprint(), other.fingerprint());
        let named = |consent: &Consent, name: &str| {
            let lines = consent.lines();
            lines.iter().any(|line| {
                line.limits.iter().any(|limit| {
                    matches!(limit, Limit::Paths(paths) if paths.iter().any(|path| path.ends_with(name)))
                })
            })
        };
        assert!(named(&one, "Notes") && named(&other, "PowerShell"));
        // Whole, and in a folder of the plugin's own.
        let place = one.places.first().unwrap();
        assert_eq!(*place, format!("Parlo plugins/{}/Notes", one.plugin));
        assert!(fork_words(crate::i18n::Locale::PortugueseBrazil, PLACES).is_some());
    }

    #[test]
    fn a_plugin_others_can_ask_is_not_said_to_keep_everything_here() {
        let reads = "[[capabilities]]\nkind = \"messages:read\"\n";
        for door in [
            "[[contributes.\"listeners@1\"]]\nid = \"a\"\nport = 8800\nbody-max = 10\n",
            "[[contributes.\"cli@1\"]]\nid = \"a\"\ncommand = \"ask\"\nabout = \"Asks\"\n",
        ] {
            let outcome = consent(&format!("{reads}{door}")).outcome();
            assert!(
                outcome.reads && outcome.sends && outcome.elsewhere,
                "{door}"
            );
        }
    }

    #[test]
    fn a_plugin_that_can_show_a_link_is_not_said_to_keep_everything_here() {
        let band = "[[contributes.message-band]]\nid = \"a\"\n";
        for rest in [
            band.to_owned(),
            format!("{band}[[capabilities]]\nkind = \"llm:use\""),
        ] {
            let first = consent(&rest).lines()[0].source;
            assert!(first.contains("link"), "{first}");
            assert!(!first.contains("no way"), "{first}");
        }
    }

    #[test]
    fn a_plugin_that_shares_what_it_reads_is_said_to() {
        let menu = "[[contributes.chat-menu]]\nid = \"a\"\n";
        let band = "[[contributes.message-band]]\nid = \"b\"\n";
        let providers = "[[capabilities]]\nkind = \"llm:use\"\n";
        let web = "[[capabilities]]\nkind = \"net:http\"\nuser-origins = true\n";
        let shares = "[[provides]]\ntype = \"parlo.transcript\"\n";
        for place in [menu, band] {
            for exit in ["", providers, web] {
                let first = consent(&[place, exit, shares].concat()).lines()[0].source;
                assert!(
                    first.contains("share what it finds with other plugins, which may send it"),
                    "{first}"
                );
                assert_eq!(first.contains("AI providers"), exit == providers, "{first}");
                assert_eq!(first.contains("as said below"), exit == web, "{first}");
                assert_eq!(first.contains("A link it shows"), place == band, "{first}");
                let said = fork_words(crate::i18n::Locale::PortugueseBrazil, first);
                assert!(said.is_some(), "{first}");
            }
        }
    }

    /// As it is on the disk of whoever allowed it before the page said more.
    #[test]
    fn who_allowed_a_plugin_that_shares_is_not_asked_again() {
        let given = r#"{"plugin": "acme.notes", "name": "Notes",
            "capabilities": ["messages:read"], "events": [],
            "anchors": [{"name": "chat-menu"}], "provides": ["parlo.transcript"]}"#;
        let given: Consent = serde_json::from_str(given).unwrap();
        let now = consent(
            "[[contributes.chat-menu]]\nid = \"a\"\n[[provides]]\ntype = \"parlo.transcript\"",
        );
        assert!(!widens(&given, &now));
        assert!(now.lines_beyond(Some(&given)).is_empty());
        assert_eq!(given.fingerprint(), now.fingerprint());
    }

    #[test]
    fn a_setting_that_is_already_on_is_said_to_be() {
        let starts_on = |default: &str| {
            let on = consent(&format!(
                "{AUTO}default = {default}\n[[events]]\nevent = \"message.stored\"\nwhen = {{ setting = \"auto\" }}"
            ));
            on.lines().pop().unwrap().limits
        };
        for (default, starts_on_said) in [("true", true), ("false", false)] {
            assert_eq!(
                starts_on(default),
                [Limit::Setting {
                    key: "auto".into(),
                    starts_on: starts_on_said,
                    scope: SettingScope::App,
                    chats: Vec::new(),
                }]
            );
        }
    }

    #[test]
    fn consent_names_the_plugin_as_its_manifest_does() {
        assert_eq!(consent("").name, "Notes");
    }

    /// The condition stays the same; what the setting means does not.
    #[test]
    fn loosening_the_setting_a_condition_names_asks_again() {
        let with_setting = |more: &str| {
            consent(&format!(
                "[[settings]]\nkey = \"provider\"\nlabel = \"P\"\ntype = \"provider\"\n\
                 [[settings]]\nkey = \"other\"\nlabel = \"O\"\ntype = \"bool\"\n\
                 {AUTO}{more}\n[[events]]\nevent = \"message.stored\"\nwhen = {{ setting = \"auto\" }}"
            ))
        };
        let chat = with_setting("scope = \"chat\"\ndefault = true");
        let over = with_setting("scope = \"app\"\ndefault = true\noverrides = \"chat\"");
        // A chat the user turned off would be on again.
        assert!(widens(&chat, &over));
        assert_ne!(chat.fingerprint(), over.fingerprint());

        let some = with_setting(
            "scope = \"chat\"\nwhen = { chat-kinds = [\"direct\"] }\nenabled-when = \"provider\"",
        );
        for wider in [
            "scope = \"chat\"\nenabled-when = \"provider\"",
            "scope = \"chat\"\nwhen = { chat-kinds = [\"direct\", \"group\"] }\nenabled-when = \"provider\"",
            "scope = \"chat\"\nwhen = { chat-kinds = [\"direct\"] }",
            "scope = \"chat\"\nwhen = { chat-kinds = [\"direct\"] }\nenabled-when = \"other\"",
        ] {
            let wider = with_setting(wider);
            assert!(widens(&some, &wider));
            assert_ne!(some.fingerprint(), wider.fingerprint());
        }
        let any = with_setting("scope = \"chat\"");
        assert!(!widens(&any, &some), "more limits than before");
    }

    #[test]
    fn every_kind_and_place_of_the_manifest_has_its_words() {
        for kind in manifest::MESSAGE_KINDS {
            assert!(message_kind(kind).is_some(), "{kind}");
        }
    }

    #[test]
    fn each_kind_of_widening_asks_again() {
        let narrow = "{ setting = \"auto\", kinds = [\"audio\"], from-me = false, chat-kinds = [\"direct\"] }";
        let old = event(narrow);
        assert!(!widens(&old, &old));
        for wider in [
            "{ kinds = [\"audio\"], from-me = false, chat-kinds = [\"direct\"] }",
            "{ setting = \"auto\", from-me = false, chat-kinds = [\"direct\"] }",
            "{ setting = \"auto\", kinds = [\"audio\", \"text\"], from-me = false, chat-kinds = [\"direct\"] }",
            "{ setting = \"auto\", kinds = [\"audio\"], chat-kinds = [\"direct\"] }",
            "{ setting = \"auto\", kinds = [\"audio\"], from-me = true, chat-kinds = [\"direct\"] }",
            "{ setting = \"auto\", kinds = [\"audio\"], from-me = false }",
            "{ setting = \"auto\", kinds = [\"audio\"], from-me = false, chat-kinds = [\"direct\", \"group\"] }",
        ] {
            assert!(widens(&old, &event(wider)), "{wider}");
        }
        let entry = format!("[[events]]\nevent = \"message.stored\"\nwhen = {narrow}\n");
        for (what, more) in [
            ("a capability", "[[capabilities]]\nkind = \"llm:use\""),
            ("an anchor", "[[contributes.message-band]]\nid = \"a\""),
            ("a second entry", "[[events]]\nevent = \"message.stored\""),
        ] {
            let new = consent(&format!("{AUTO}{entry}{more}"));
            assert!(widens(&old, &new), "{what}");
            assert!(!widens(&new, &old), "less than before: {what}");
        }
        let starts_on = consent(&format!("{AUTO}default = true\n{entry}"));
        assert!(widens(&old, &starts_on));
        assert!(!widens(&starts_on, &old));
        // The first event of a plugin that only had a menu.
        let menu = consent("[[contributes.chat-menu]]\nid = \"a\"");
        let both = consent(&format!(
            "{AUTO}{entry}[[contributes.chat-menu]]\nid = \"a\""
        ));
        assert!(widens(&menu, &both));
    }

    #[test]
    fn another_order_is_the_same_consent() {
        let provider = "[[capabilities]]\nkind = \"llm:use\"\n";
        let read = "[[capabilities]]\nkind = \"messages:read\"\n";
        let audio =
            "[[events]]\nevent = \"message.stored\"\nwhen = { kinds = [\"audio\", \"video\"] }\n";
        let mine = "[[events]]\nevent = \"message.stored\"\nwhen = { from-me = true }\n";
        let band = "[[contributes.message-band]]\nid = \"a\"\n";
        let menu = "[[contributes.chat-menu]]\nid = \"b\"\n";
        let one = consent(&[provider, read, audio, mine, band, menu].concat());
        let audio = audio.replace("\"audio\", \"video\"", "\"video\", \"audio\"");
        let other = consent(&[menu, mine, &audio, band, read, provider].concat());
        assert!(!widens(&one, &other) && !widens(&other, &one));
        assert_eq!(one.fingerprint(), other.fingerprint());

        let stored = serde_json::to_string(&one).unwrap();
        assert_eq!(serde_json::from_str::<Consent>(&stored).unwrap(), one);
    }

    #[test]
    fn a_different_permission_has_a_different_fingerprint() {
        let all = [
            event("{}"),
            event("{ setting = \"auto\" }"),
            event("{ kinds = [\"audio\"] }"),
            event("{ from-me = true }"),
            event("{ from-me = false }"),
            event("{ chat-kinds = [\"group\"] }"),
            consent("[[capabilities]]\nkind = \"messages:read\""),
            consent("[[capabilities]]\nkind = \"llm:use\""),
            consent("[[contributes.chat-menu]]\nid = \"a\""),
            consent(""),
        ];
        let distinct: BTreeSet<_> = all.iter().map(Consent::fingerprint).collect();
        assert_eq!(distinct.len(), all.len());
    }

    const GUARD: &str = "[[settings]]\nkey = \"open\"\nlabel = \"Open\"\ntype = \"bool\"\n[[settings]]\nkey = \"starts\"\nlabel = \"Starts\"\ntype = \"bool\"\ndefault = true\n";

    fn guard(on_error: &str) -> Consent {
        consent(&format!(
            "{GUARD}[[hooks]]\nstage = \"guard@1\"\nkinds = [\"text\", \"edit\"]\ntimeout = 60\non-error = {on_error}"
        ))
    }

    #[test]
    fn a_hook_says_what_it_covers_and_what_happens_without_it() {
        let limits = |on_error| guard(on_error).lines().pop().unwrap().limits;
        let covered = Limit::Sends(vec!["Texts you send", "Your edits"]);
        let waits = Limit::Unanswered("What it could not look at waits for you", None);
        let sends = Limit::Unanswered("You can send that unchecked", None);
        assert_eq!(limits("\"park\""), [covered.clone(), waits, sends]);
        let leaves = Limit::Unanswered("What it could not look at is sent all the same", None);
        assert_eq!(limits("\"pass\""), [covered, leaves]);
        let open = limits("{ setting = \"open\" }");
        let Limit::Unanswered(_, key) = &open[1] else {
            panic!("it is not said")
        };
        assert_eq!(key.as_deref(), Some("open"));
        assert_eq!(guard("\"park\"").checks(), ["Texts you send", "Your edits"]);
    }

    #[test]
    fn a_guard_that_offers_to_send_what_it_did_not_check_is_asked_again() {
        let answered = |answer: &str| guard(&format!("\"park\"\n{answer}"));
        let only = answered("answer = { setting = \"open\" }");
        let already = answered("answer = { setting = \"starts\" }");
        let always = answered("");
        for wider in [&already, &always] {
            assert!(widens(&only, wider));
            assert_ne!(only.fingerprint(), wider.fingerprint());
            assert_eq!(wider.lines_beyond(Some(&only)).len(), 1, "and it is said");
        }
        assert!(!widens(&always, &only));
        // One of before this was kept reads as the widest.
        let mut stored = serde_json::to_value(&only).unwrap();
        assert!(
            stored["hooks"][0]
                .as_object_mut()
                .unwrap()
                .remove("answer")
                .is_some()
        );
        let old: Consent = serde_json::from_value(stored).unwrap();
        assert!(!widens(&old, &only) && !widens(&old, &always));
        // The switch the user left off counts while the package does not run.
        let hook = &only.hooks_alone().hooks[0];
        assert_eq!(hook.answer.as_deref(), Some("open"));
    }

    /// Whatever makes Parlo ask is on the page, also where the old and the new
    /// line read the same.
    #[test]
    fn all_that_is_new_in_a_wider_consent_is_said() {
        let when = |setting: &str| {
            consent(&format!(
                "[[settings]]\nkey = \"auto\"\nlabel = \"Auto\"\ntype = \"bool\"\n{setting}\n\
                 [[events]]\nevent = \"message.stored\"\nwhen = {{ setting = \"auto\" }}"
            ))
        };
        let old = when("scope = \"chat\"\nwhen = { chat-kinds = [\"direct\"] }");
        for wider in [
            "scope = \"chat\"\nwhen = { chat-kinds = [\"direct\", \"group\"] }",
            "scope = \"app\"\noverrides = \"chat\"\nwhen = { chat-kinds = [\"direct\"] }",
        ] {
            let new = when(wider);
            assert!(widens(&old, &new), "{wider}");
            let lines = new.lines_beyond(Some(&old));
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(!old.lines().contains(&lines[0]), "{lines:?}");
        }
        assert!(old.lines_beyond(Some(&old)).is_empty());
        let both = consent(&format!(
            "{GUARD}[[capabilities]]\nkind = \"llm:use\"\n[[events]]\nevent = \"message.stored\""
        ));
        let sources = both.lines_beyond(Some(&consent(GUARD)));
        assert_eq!(
            sources.len(),
            4,
            "the outcome, both permissions and the event: {sources:?}"
        );
    }

    /// Each lets more texts through unchecked than those before it.
    #[test]
    fn any_step_of_on_error_towards_pass_is_asked_again() {
        let steps = [
            "\"park\"",
            "{ setting = \"open\" }",
            "{ setting = \"starts\" }",
            "\"pass\"",
        ];
        for (at, old) in steps.iter().enumerate() {
            for new in &steps[at + 1..] {
                assert!(widens(&guard(old), &guard(new)), "{old} to {new}");
            }
            assert!(!widens(&guard(old), &guard(old)));
            assert!(!widens(&guard("\"pass\""), &guard(old)));
            assert!(!widens(&guard(old), &guard("\"park\"")));
        }
    }

    /// What stands in for a package that does not run covers the same sends.
    #[test]
    fn the_hooks_agreed_to_can_be_told_from_the_consent_alone() {
        let whole = with(&format!(
            "{GUARD}[[settings]]\nkey = \"on\"\nlabel = \"On\"\ntype = \"bool\"\nenabled-when = \"starts\"\n[[hooks]]\nstage = \"guard@1\"\nkinds = [\"text\"]\ntimeout = 60\non-error = {{ setting = \"open\" }}\nwhen = {{ setting = \"on\", chat-kinds = [\"group\"] }}"
        ))
        .unwrap();
        let alone = Consent::of(&whole).hooks_alone();
        let (whole, alone) = (&whole.hooks[0], &alone.hooks[0]);
        assert_eq!((alone.stage, &alone.kinds), (whole.stage, &whole.kinds));
        assert_eq!(
            (&alone.when, &alone.on_error),
            (&whole.when, &whole.on_error)
        );
    }
}
