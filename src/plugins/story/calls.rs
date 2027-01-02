//! Calls in a story, their sound, and the files of a granted folder.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::super::data::calls;
use super::super::host::gate::calls::Call;
use super::super::types::{CallOutcome, CallPhase, CallRef, Side, UiKey};
use super::{PATIENCE, Story};
use crate::model::{CallStatus, Chat, Content, Message};

/// The most a queue holds for a plugin that is slow.
const MOST_SECONDS: u32 = 30;

/// A call is set up here, or ends.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct CallIs {
    pub id: String,
    #[serde(default)]
    pub chat: Option<String>,
    pub phase: CallPhase,
    #[serde(default)]
    pub from_me: bool,
    #[serde(default)]
    pub video: bool,
    #[serde(default)]
    pub group: bool,
    /// By link, so of no chat.
    #[serde(default)]
    pub link: bool,
    /// Whether its sound can be had, for a plugin whose setting is on.
    #[serde(default)]
    pub audio: bool,
    /// `answered` when it is left out.
    #[serde(default)]
    pub outcome: Option<CallOutcome>,
}

/// Both sides talk at the same time: each has a clock of its own.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Said {
    pub call: String,
    #[serde(deserialize_with = "side")]
    pub side: Side,
    pub seconds: u32,
    /// Nothing was heard for a while before it, on either side.
    #[serde(default)]
    pub after_pause: bool,
}

fn side<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Side, D::Error> {
    match String::deserialize(from)?.as_str() {
        "ours" => Ok(Side::Ours),
        "theirs" => Ok(Side::Theirs),
        _ => Err(serde::de::Error::custom("`side` is \"ours\" or \"theirs\"")),
    }
}

/// Parlo's own mark on the call.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Strip {
    pub call: String,
    pub recording: bool,
}

/// A file of the granted folder, there before the plugin is.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct There {
    pub path: String,
    #[serde(default)]
    pub text: Option<String>,
    /// Makes it a recording this long, of silence.
    #[serde(default)]
    pub seconds: Option<u32>,
}

/// What is there now. A `*` in a name stands for anything, and one file fits.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Look {
    pub path: String,
    /// A part of it.
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default = "super::script::yes")]
    pub exists: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Saves {
    pub path: String,
}

/// A call the story told of.
pub(super) struct Known {
    account: String,
    call: Call,
    /// Where the sound of each side is, in microseconds.
    clocks: [u64; 2],
    over: bool,
}

impl Known {
    pub(super) fn account(&self) -> &str {
        &self.account
    }
}

/// How a step names the message that stands for a call.
pub(super) fn entry_of(call: &str) -> String {
    format!("call {call}")
}

pub fn check(files: &[There], said: &[&Said]) -> Result<(), String> {
    for There {
        path,
        text,
        seconds,
    } in files
    {
        let plain = !path.is_empty()
            && path
                .split('/')
                .all(|name| !matches!(name, "" | "." | "..") && !name.contains(['\\', '*', ':']));
        if !plain {
            return Err(format!("{path:?} is not a path inside the folder"));
        }
        if text.is_some() == seconds.is_some() {
            return Err(format!("the file {path:?} has a `text` or `seconds`"));
        }
    }
    match said.iter().find(|said| said.seconds > MOST_SECONDS) {
        Some(_) => Err(format!("a sound is at most {MOST_SECONDS} seconds")),
        None => Ok(()),
    }
}

impl Story {
    pub(super) fn granted(&self) -> PathBuf {
        granted(&self.folder)
    }

    pub(super) fn call(&mut self, is: &CallIs) -> Result<(), String> {
        let ends = match is.phase {
            CallPhase::Active => false,
            CallPhase::Ended => true,
            CallPhase::Unsupported => return Err("a call is `active` or `ended`".to_owned()),
        };
        let up = self.calls.get(&is.id).filter(|known| !known.over);
        if !ends && up.is_some() {
            return Err(format!("the call {:?} is up already", is.id));
        }
        let mut call = match up {
            Some(known) => known.call.clone(),
            None => {
                self.clock += 60;
                Call {
                    generation: self.calls.len() as u64 + 1,
                    id: is.id.clone(),
                    chat: (!is.link).then(|| self.chat_id(is.chat.as_deref())),
                    began: self.clock,
                    from_me: is.from_me,
                    video: is.video,
                    group: is.group,
                    link: is.link,
                    rings: false,
                    active: !ends,
                    muted: false,
                    outcome: None,
                }
            }
        };
        if !ends {
            if is.audio {
                let of = call.chat.as_deref().unwrap_or_default();
                let listeners = self.shared.listeners_of(of);
                self.shared
                    .audio
                    .expect_for_story(call.generation, listeners);
            }
            let now = super::super::audio::clock_ns() / 1000;
            self.calls.insert(
                is.id.clone(),
                Known {
                    account: self.home.id.clone(),
                    call: call.clone(),
                    clocks: [now; 2],
                    over: false,
                },
            );
            self.home.gate.call(&self.home.archive, call);
            return Ok(());
        }
        call.active = false;
        call.outcome = Some(match is.outcome.unwrap_or(CallOutcome::Answered) {
            CallOutcome::Answered => CallStatus::Answered,
            CallOutcome::AnsweredElsewhere => CallStatus::AnsweredElsewhere,
            CallOutcome::Missed => CallStatus::Missed,
            CallOutcome::Declined => CallStatus::Declined,
            CallOutcome::DeclinedElsewhere => CallStatus::DeclinedElsewhere,
            CallOutcome::Busy => CallStatus::Busy,
            CallOutcome::Failed => CallStatus::Failed,
            CallOutcome::NoAnswer => CallStatus::NoAnswer,
            CallOutcome::ConnectionLost => CallStatus::ConnectionLost,
            CallOutcome::Unsupported => return Err("there is no such `outcome`".to_owned()),
        });
        self.file(&call)?;
        let known = Known {
            account: self.home.id.clone(),
            call: call.clone(),
            clocks: [0; 2],
            over: true,
        };
        self.calls.insert(is.id.clone(), known);
        self.home.gate.call_over(&self.home.archive, call);
        Ok(())
    }

    /// Files a call that is over, as the worker does.
    fn file(&mut self, call: &Call) -> Result<(), String> {
        let Some(chat) = call.chat.clone() else {
            return Ok(());
        };
        let failed = |error: &dyn std::fmt::Display| format!("cannot file the call: {error}");
        let id = format!("zapfast-call-{}", call.id);
        let content = Content::Call {
            video: call.video,
            status: call.outcome.unwrap_or(CallStatus::Answered),
            duration: 0,
            group: call.group,
            participants: None,
        };
        let sender = match call.from_me {
            true => "me@s.whatsapp.net",
            false => chat.as_str(),
        };
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": id, "chat": chat, "sender": sender, "sender_name": null,
            "from_me": call.from_me, "timestamp": call.began, "content": content,
            "status": "none", "quoted": null, "reactions": [], "edited": false,
        }))
        .map_err(|error| failed(&error))?;
        self.home
            .archive
            .insert_message(&message, None)
            .map_err(|error| failed(&error))?;
        calls::filed(self.home.archive.plugin_data(), &chat, call.began)
            .map_err(|error| failed(&error))?;
        let account = self.home.id.clone();
        self.messages
            .insert(entry_of(&call.id), (account, chat, id));
        self.say_chats()
    }

    /// Parlo closed: what was up is over, and WhatsApp's own log says so at the
    /// next start.
    pub(super) fn calls_cut(&mut self) -> Result<(), String> {
        let cut: Vec<(String, Call)> = self
            .calls
            .values_mut()
            .filter(|known| !known.over)
            .map(|known| {
                known.over = true;
                (known.account.clone(), known.call.clone())
            })
            .collect();
        for (account, call) in cut {
            self.go_home(&account);
            self.file(&call)?;
        }
        Ok(())
    }

    fn known(&self, call: &str) -> Result<&Known, String> {
        self.calls
            .get(call)
            .ok_or_else(|| format!("there is no call {call:?} yet"))
    }

    /// Where the bands on the screen of a call are, while it is up.
    pub(super) fn call_screen(&self, call: &str) -> Result<Option<(UiKey, Option<Chat>)>, String> {
        let known = self.known(call)?;
        let Some(chat) = known.call.chat.as_ref().filter(|_| !known.over) else {
            return Ok(None);
        };
        let key = UiKey::Call(CallRef {
            account: known.account.clone(),
            chat: chat.clone(),
            call: known.call.id.clone(),
        });
        Ok(Some((key, Some(self.chat(chat)?))))
    }

    pub(super) fn call_ref(&self, call: &str) -> Result<CallRef, String> {
        let known = self.known(call)?;
        let chat = known.call.chat.clone();
        Ok(CallRef {
            account: known.account.clone(),
            chat: chat.ok_or("a call by link has no chat to keep a record in")?,
            call: known.call.id.clone(),
        })
    }

    pub(super) fn sound(&mut self, said: &Said) -> Result<(), String> {
        const PAUSE: u64 = 1_000_000;
        self.known(&said.call)?;
        let Some(known) = self.calls.get_mut(&said.call) else {
            return Ok(());
        };
        if said.after_pause {
            known.clocks = [known.clocks[0].max(known.clocks[1]) + PAUSE; 2];
        }
        let at = said.side as usize;
        let (generation, from) = (known.call.generation, known.clocks[at]);
        known.clocks[at] += u64::from(said.seconds) * 1_000_000;
        self.shared.audio.offer_for_story(
            generation,
            said.side,
            said.seconds,
            from,
            said.after_pause,
        );
        Ok(())
    }

    pub(super) fn strip(&mut self, strip: &Strip) -> Result<(), String> {
        let generation = self.known(&strip.call)?.call.generation;
        if !strip.recording {
            self.rest(PATIENCE)?;
        }
        self.until(PATIENCE, "", |story| {
            let listeners = story.shared.audio.listeners(generation);
            Ok(listeners.contains(&story.plugin) == strip.recording)
        })
        .map_err(|_| match strip.recording {
            true => "the plugin does not listen to it".to_owned(),
            false => "the plugin listens to it".to_owned(),
        })
    }

    pub(super) fn file_is(&mut self, look: &Look) -> Result<(), String> {
        let folder = self.granted();
        if !look.exists {
            self.rest(PATIENCE)?;
            let found = matching(&folder, &look.path);
            return match found.is_empty() {
                true => Ok(()),
                false => Err("it is there".to_owned()),
            };
        }
        let mut found = "there is none".to_owned();
        self.until(PATIENCE, "", |_| {
            let files = matching(&folder, &look.path);
            let [file] = files.as_slice() else {
                if !files.is_empty() {
                    found = format!("{} files fit", files.len());
                }
                return Ok(false);
            };
            let Some(part) = &look.text else {
                return Ok(true);
            };
            let text = std::fs::read(file).unwrap_or_default();
            let text = String::from_utf8_lossy(&text).into_owned();
            let there = text.contains(part);
            found = format!("it says {text:?}");
            Ok(there)
        })
        .map_err(|_| found)
    }

    /// The user keeps a copy of what a plugin offers to save.
    pub(super) fn keep_copy(&mut self, from: &Path, name: &str) -> bool {
        let folder = self.folder.join("saved");
        let done = std::fs::create_dir_all(&folder)
            .and_then(|()| std::fs::copy(from, folder.join(name)))
            .is_ok();
        self.saved.push(name.to_owned());
        done
    }

    pub(super) fn saves(&mut self, saves: &Saves) -> Result<(), String> {
        self.until(PATIENCE, "", |story| {
            Ok(story.saved.iter().any(|name| fits(name, &saves.path)))
        })
        .map_err(|_| format!("found {:?}", self.saved))?;
        self.saved.retain(|name| !fits(name, &saves.path));
        Ok(())
    }
}

pub(super) fn granted(folder: &Path) -> PathBuf {
    folder.join("granted")
}

/// Puts the files of the script where the plugin will find them.
pub(super) fn lay_out(folder: &Path, files: &[There]) -> Result<(), String> {
    let root = granted(folder);
    let failed = |error: std::io::Error| format!("cannot write the files of the story: {error}");
    std::fs::create_dir_all(&root).map_err(failed)?;
    for file in files {
        let path = root.join(&file.path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(failed)?;
        }
        let bytes = match (&file.text, file.seconds) {
            (Some(text), _) => text.clone().into_bytes(),
            (None, seconds) => silence(seconds.unwrap_or_default())?,
        };
        std::fs::write(path, bytes).map_err(failed)?;
    }
    Ok(())
}

/// An OGG/Opus file this long. One second is encoded, and said again.
fn silence(seconds: u32) -> Result<Vec<u8>, String> {
    use ogg::PacketWriteEndInfo::{EndPage, EndStream, NormalPacket};
    const RATE: usize = 48_000;
    /// Packets in a second.
    const PACKETS: u64 = 50;
    let failed = |error: &dyn std::fmt::Display| format!("cannot make a recording: {error}");
    let second = crate::voice::encode(&vec![0.0; RATE]).map_err(|error| failed(&error))?;
    let mut reader = ogg::PacketReader::new(std::io::Cursor::new(second));
    let mut packets = Vec::new();
    while let Some(packet) = reader.read_packet().map_err(|error| failed(&error))? {
        packets.push(packet.data);
    }
    let [head, tags, .., packet] = packets.as_slice() else {
        return Err("cannot make a recording".to_owned());
    };
    let mut writer = ogg::PacketWriter::new(Vec::new());
    let mut write = |data: &[u8], end, at| {
        writer
            .write_packet(data.to_vec(), 1, end, at)
            .map_err(|error| failed(&error))
    };
    write(head, EndPage, 0)?;
    write(tags, EndPage, 0)?;
    let count = u64::from(seconds.max(1)) * PACKETS;
    for number in 1..=count {
        let end = match number {
            last if last == count => EndStream,
            number if number % PACKETS == 0 => EndPage,
            _ => NormalPacket,
        };
        write(packet, end, number * RATE as u64 / PACKETS)?;
    }
    Ok(writer.into_inner())
}

/// Whether `name` is `pattern`, in which one `*` stands for anything.
fn fits(name: &str, pattern: &str) -> bool {
    match pattern.split_once('*') {
        None => name == pattern,
        Some((start, end)) => {
            name.len() >= start.len() + end.len() && name.starts_with(start) && name.ends_with(end)
        }
    }
}

fn matching(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let mut found = vec![root.to_owned()];
    for name in pattern.split('/') {
        let entries = found
            .iter()
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flat_map(|entries| entries.flatten());
        found = entries
            .filter(|entry| fits(&entry.file_name().to_string_lossy(), name))
            .map(|entry| entry.path())
            .collect();
    }
    found
}
