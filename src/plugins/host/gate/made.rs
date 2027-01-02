//! What plugins send themselves, at an account's worker: their calls, the files
//! they send, and the user's confirmation in the Forward dialog.

use std::collections::BTreeSet;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::sync::mpsc::UnboundedSender;

use super::super::super::authorize::{Place, Thing};
use super::super::super::content;
use super::super::super::data::lifecycle;
use super::super::super::install::disk::patiently;
use super::super::super::manifest::MESSAGES_SEND;
use super::super::super::outbox::{self, Blob, Confirmation, End, Failure, Outbox, Seen};
use super::super::super::types::{
    Error, ForwardConfirmed, Keep, MessageRef, Node, SendRequest, SendStatus, UiKey, code, draft,
};
use super::super::super::ui::Anchor;
use super::super::super::ui::tree;
use super::super::Live;
use super::sends::MaySend;
use super::{Gate, Reply, SetTree};
use crate::archive::Archive;
use crate::backend::Command;
use crate::model::Message;

/// For the worker of an account.
pub enum Op {
    Ask {
        live: Arc<Live>,
        call: Call,
        reply: Reply<Value>,
    },
    /// WhatsApp said whether there is such a number, and the chat it has.
    LookedUp {
        ticket: String,
        answer: Result<Option<String>, Failure>,
    },
    /// The file of a part could not be uploaded, so nothing left.
    Lost {
        ticket: String,
        part: u32,
        why: Failure,
    },
    /// What waits can go on: the chats' locks are known, or the account is
    /// connected again.
    Resume,
    /// The user confirmed the Forward dialog, and these are the messages.
    Forward {
        number: u64,
        plugin: String,
        forward: ForwardConfirmed,
    },
    /// What the plugin made of that.
    Forwarded {
        number: u64,
        answer: Result<String, Error>,
    },
    /// It accepted, and the copies leave from here.
    Confirm {
        number: u64,
        confirmation: Box<Confirmation>,
    },
    /// The chat the user forwarded from was emptied, or with none its account
    /// is gone.
    SourceGone {
        account: String,
        chat: Option<String>,
    },
}

pub enum Call {
    /// `outbox.send`, with its files by the names they get in the folder.
    Send(Box<SendRequest>, Vec<Staged>),
    /// `outbox.status` for a send of the plugin's own.
    Status(SendStatus),
    /// `outbox.withdraw`.
    Withdraw(SendStatus),
}

impl Op {
    /// Has what the window asked name the chat as it is called now. What a
    /// plugin asks for did so before it came here.
    pub fn canonical(&mut self, id: &dyn Fn(&str) -> String) {
        if let Self::Forward { forward, .. } = self {
            forward.from.chat = id(&forward.from.chat);
        }
    }
}

pub(super) fn json(value: &impl Serialize) -> Result<Value, Error> {
    serde_json::to_value(value)
        .map_err(|_| Error::new(code::FAILED, "the answer could not be written"))
}

impl Gate {
    pub(super) fn made_op(
        &mut self,
        archive: &Archive,
        commands: &UnboundedSender<Command>,
        may_send: MaySend<'_>,
        op: Op,
    ) {
        match op {
            Op::Ask { live, call, reply } => {
                self.asked_to_send(archive, commands, may_send, &live, call, reply);
            }
            Op::LookedUp { ticket, answer } => {
                let Some(answer) = self.number_known(&ticket, answer) else {
                    return;
                };
                self.with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                    outbox.looked_up(db, out, &ticket, answer, now);
                });
            }
            Op::Lost { ticket, part, why } => {
                self.with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                    outbox.ended(db, out, &ticket, part, End::Failed(why), now);
                });
            }
            Op::Resume => {
                if self.on.as_ref().is_some_and(|on| on.link.is_ready()) {
                    self.with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                        outbox.resume(db, out, now);
                    });
                }
            }
            Op::Forward {
                number,
                plugin,
                forward,
            } => self.offer(archive, number, &plugin, forward),
            Op::Forwarded { number, answer } => {
                if let Some(on) = &self.on {
                    on.shared.forward_answered(number, answer);
                }
            }
            Op::Confirm {
                number,
                confirmation,
            } => {
                let kept =
                    outbox::confirm(archive.plugin_data(), &confirmation, self.sends.now().at);
                if let Err(error) = &kept {
                    log::warn!(
                        "a confirmed forward could not be kept: {:?}",
                        error.sqlite_error_code()
                    );
                }
                if let Some(on) = &self.on {
                    on.shared.forward_kept(number, kept.is_ok());
                }
            }
            Op::SourceGone { account, chat } => {
                let gone = outbox::source_gone(archive.plugin_data(), &account, chat.as_deref());
                if let Err(error) = gone {
                    log::warn!(
                        "a confirmation of an emptied chat could not be ended: {:?}",
                        error.sqlite_error_code()
                    );
                }
                self.with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                    outbox.tick(db, out, now);
                });
            }
        }
    }

    fn asked_to_send(
        &mut self,
        archive: &Archive,
        commands: &UnboundedSender<Command>,
        may_send: MaySend<'_>,
        live: &Live,
        call: Call,
        reply: Reply<Value>,
    ) {
        // It may have been turned off since it asked.
        let may = self.on.as_ref().map_or_else(
            || Err(super::super::unavailable("the plugin is off")),
            |on| {
                let place = Place::Account(&on.account);
                on.shared.allow(live, Thing::Call(MESSAGES_SEND), place)
            },
        );
        if let Err(error) = may {
            let _ = reply.send(Err(error));
            return;
        }
        let answer = match call {
            Call::Send(send, files) => {
                let kept = files
                    .into_iter()
                    .try_for_each(|file| self.sends.outgoing.take(file));
                if let Err(error) = kept {
                    let _ = reply.send(Err(not_kept(&error)));
                    return;
                }
                self.with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                    // Asked before the user turned it off: on again, it is new.
                    if outbox.is_ended(&live.id, live.ended) {
                        return Err(super::super::unavailable("the plugin is off"));
                    }
                    outbox.send_made(db, out, &live.id, *send, now)
                })
                .and_then(|ticket| json(&ticket))
            }
            Call::Status(asked) if asked.wait_ms.is_some() => {
                self.sends.last_status += 1;
                let number = self.sends.last_status;
                self.sends.statuses.insert(number, reply);
                self.with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                    outbox.await_status(db, out, &live.id, asked, number, now);
                });
                return;
            }
            Call::Status(asked) => self
                .with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                    outbox.status_of(db, out, &live.id, &asked, now)
                })
                .and_then(|ticket| json(&ticket)),
            Call::Withdraw(asked) => self
                .with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                    outbox.withdraw(db, out, &live.id, &asked, now)
                })
                .and_then(|withdrawn| json(&withdrawn)),
        };
        let _ = reply.send(answer);
    }

    /// Hands the plugin what the user confirmed, with what the messages are at
    /// this moment put down first.
    fn offer(&self, archive: &Archive, number: u64, plugin: &str, forward: ForwardConfirmed) {
        let Some(on) = &self.on else { return };
        let thing = Thing::Tree(draft::FORWARD_DESTINATION);
        let seen = on.live(plugin).and_then(|live| {
            on.allow(archive, &live, thing, &forward.from.chat)?;
            for to in &forward.to {
                on.shared.allow_chat(&live, thing, &to.chat)?;
            }
            forward
                .messages
                .iter()
                .map(|id| {
                    seen(archive, &forward.from.chat, id)
                        .ok_or_else(|| Error::new(code::GONE, "a message was removed"))
                })
                .collect::<Result<Vec<_>, _>>()
        });
        let began = Some(lifecycle::began());
        on.shared
            .offer_forward(number, plugin, forward, seen, began);
    }

    /// Draws what a plugin set with a send under the message that became of it.
    pub(super) fn band_stored(&self, archive: &Archive, message: &Message, made: Banded) {
        let Some(on) = &self.on else { return };
        let Ok(live) = on.live(&made.plugin) else {
            return;
        };
        let anchor = Anchor::MessageBand;
        let drawn = serde_json::to_string(&made.band)
            .map_err(|_| Error::new(code::FAILED, "the tree could not be written"))
            .and_then(|json| Ok((tree::parse(anchor, &json)?, json)));
        let done = drawn.and_then(|(drawing, json)| {
            let set = SetTree {
                live,
                anchor,
                key: UiKey::Message(MessageRef {
                    account: on.account.clone(),
                    chat: message.chat.clone(),
                    id: message.id.clone(),
                }),
                tree: Some((json, drawing)),
                keep: Keep::Stored,
                began: None,
            };
            on.set_tree(archive, &str::to_owned, set)
        });
        if let Err(error) = done {
            log::debug!("a send went without its band: {}", error.code);
        }
    }

    /// WhatsApp refused a send for its rate, as a story says. Inside a
    /// transaction.
    pub fn refuse_rate(&mut self, connection: &rusqlite::Connection) -> rusqlite::Result<()> {
        let now = self.sends.now();
        self.sends.pacer.rate_refused(connection, now)
    }

    /// Whether a send of a plugin's is not over.
    pub fn has_sends(&self) -> bool {
        self.tickets().iter().any(|ticket| ticket.sender.is_some())
    }

    /// Where a file of a plugin's send is.
    pub fn outgoing_file(&self, blob: &str) -> Option<PathBuf> {
        self.sends.outgoing.path(blob)
    }
}

/// A band that waits for its message to be stored.
#[derive(Clone, Debug)]
pub struct Banded {
    pub plugin: String,
    pub band: Node,
}

/// A message as the user sees it now. The file of one that does not say what is
/// in it is read.
fn seen(archive: &Archive, chat: &str, id: &str) -> Option<Seen> {
    let message = archive.message(chat, id).ok().flatten()?;
    let said = archive.plugin_file_hash(chat, id).ok().flatten();
    let file = said.or_else(|| {
        let path = message.content.media()?.path.as_ref()?;
        let mut hash = Sha256::new();
        copy(path, |bytes| {
            hash.update(bytes);
            Ok(())
        })
        .ok()?;
        Some(hash.finalize().to_vec())
    });
    outbox::seen(&content::content(&message.content), file.as_deref())
}

fn not_kept(error: &io::Error) -> Error {
    if error.kind() == io::ErrorKind::StorageFull {
        return Error::new(code::FULL, "there is no room for the file");
    }
    Error::new(code::FAILED, "the file could not be kept").retryable()
}

fn copy(from: &Path, mut take: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
    let mut file = std::fs::File::open(from)?;
    let mut bytes = vec![0; 256 * 1024];
    loop {
        match file.read(&mut bytes)? {
            0 => return Ok(()),
            read => take(&bytes[..read])?,
        }
    }
}

/// A copy of a file that no send names yet. Dropped, it goes.
#[derive(Debug)]
pub struct Staged {
    path: PathBuf,
    /// The SHA-256 of what is in it.
    pub name: String,
}

impl Staged {
    /// Copies a file into `folder`. It reads and writes all of it: call it on
    /// no thread anybody waits for.
    pub fn new(folder: &Path, from: &Path) -> Result<Self, Error> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let made = || -> io::Result<Self> {
            std::fs::create_dir_all(folder)?;
            let number = LAST.fetch_add(1, Ordering::Relaxed);
            let mut staged = Self {
                path: folder.join(format!("{number}.{PART}")),
                name: String::new(),
            };
            let mut hash = Sha256::new();
            let mut to = std::fs::File::create(&staged.path)?;
            copy(from, |bytes| {
                hash.update(bytes);
                to.write_all(bytes)
            })?;
            to.sync_all()?;
            staged.name = hash
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            Ok(staged)
        };
        made().map_err(|error| not_kept(&error))
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

const PART: &str = "part";

/// The files that the sends of plugins still need, each under the SHA-256 of
/// what is in it. Only the worker names or removes one.
#[derive(Default)]
pub(super) struct Outgoing {
    folder: Option<PathBuf>,
    kept: BTreeSet<String>,
}

impl Outgoing {
    /// Removes what a run before this one left.
    pub fn open(&mut self, folder: PathBuf, outbox: &Outbox) {
        if self.folder.replace(folder).is_some() {
            return;
        }
        let files = self.folder.iter().flat_map(std::fs::read_dir).flatten();
        self.kept = files
            .flatten()
            .filter_map(|file| file.file_name().into_string().ok())
            .collect();
        self.keep(outbox);
    }

    /// Something put files there beside it.
    pub fn look_again(&mut self) {
        let files = self.folder.iter().flat_map(std::fs::read_dir).flatten();
        let files = files.flatten();
        self.kept
            .extend(files.filter_map(|file| file.file_name().into_string().ok()));
    }

    fn take(&mut self, file: Staged) -> io::Result<()> {
        let Some(folder) = &self.folder else {
            return Err(io::ErrorKind::NotFound.into());
        };
        let path = folder.join(&file.name);
        if !path.is_file() {
            patiently(|| std::fs::rename(&file.path, &path))?;
        }
        self.kept.insert(file.name.clone());
        Ok(())
    }

    /// Removes what no send names any more.
    pub fn keep(&mut self, outbox: &Outbox) {
        let Some(folder) = &self.folder else { return };
        if self.kept.is_empty() {
            return;
        }
        let needed = outbox.blobs();
        let needed: BTreeSet<&str> = needed.iter().map(|(_, blob)| *blob).collect();
        self.kept.retain(|name| {
            needed.contains(name.as_str()) || {
                // One that is being read on Windows goes at a later start.
                let _ = patiently(|| std::fs::remove_file(folder.join(name)));
                false
            }
        });
    }

    pub fn blob(&self, name: &str) -> Option<Blob> {
        let size = std::fs::metadata(self.path(name)?).ok()?.len();
        let hash = (0..name.len() / 2).map(|at| u8::from_str_radix(&name[at * 2..at * 2 + 2], 16));
        Some(Blob {
            size,
            hash: hash.collect::<Result<_, _>>().ok()?,
        })
    }

    pub fn path(&self, name: &str) -> Option<PathBuf> {
        self.kept
            .contains(name)
            .then(|| self.folder.as_ref().map(|folder| folder.join(name)))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_there_as_long_as_a_send_names_it() {
        let folder = tempfile::tempdir().unwrap();
        let from = folder.path().join("photo.jpg");
        std::fs::write(&from, b"a photo").unwrap();
        let sends = folder.path().join("sends");
        let names = || std::fs::read_dir(&sends).unwrap().count();
        let outbox = Outbox::default();
        let mut outgoing = Outgoing::default();
        outgoing.open(sends.clone(), &outbox);

        drop(Staged::new(&sends, &from).unwrap());
        assert_eq!(names(), 0, "nobody took it");
        let staged = Staged::new(&sends, &from).unwrap();
        let name = staged.name.clone();
        outgoing.take(staged).unwrap();
        // It is the plugin's to send, whatever becomes of the original.
        std::fs::write(&from, b"another").unwrap();
        let blob = outgoing.blob(&name).unwrap();
        assert_eq!((blob.size, blob.hash.len()), (7, 32));
        assert_eq!(
            std::fs::read(outgoing.path(&name).unwrap()).unwrap(),
            b"a photo"
        );
        assert!(outgoing.path("../archive.db").is_none());

        // A run that ended leaves it, and half of another.
        std::fs::write(sends.join("9.part"), b"a ph").unwrap();
        let mut next = Outgoing::default();
        next.open(sends.clone(), &outbox);
        assert_eq!(names(), 0);
        assert!(next.blob(&name).is_none());
    }
}
