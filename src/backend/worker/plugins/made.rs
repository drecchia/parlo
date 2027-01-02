//! What plugins send, on its way out: each part is built as the composer
//! builds one, without a link preview, and goes through upstream's own path.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use whatsapp_rust::prelude::ProtoMessage as _;

use super::super::{
    Prepared, Worker, attach_quote, file_outbound, outgoing_location, prepare_document,
    prepare_media, prepare_voice, send_outgoing, sticker_pace, wa,
};
use super::{Uploading, not_sent, reply_target};
use crate::backend::Command;
use crate::model::{Content, Delivery, Message, Quoted};
use crate::plugins::host::gate::Op;
use crate::plugins::host::gate::made;
use crate::plugins::host::gate::sends::refusal;
use crate::plugins::outbox::{End, Failure, Made, MadeBy, NOT_SAVED, Outcome, Quote};
use crate::plugins::types::{Label, PartContent, code};

use super::Refusal;

/// Files WhatsApp has already, while a send still needs them: the message of
/// each without its caption and quote, and its row.
pub(super) type Uploads = Arc<Mutex<HashMap<Upload, (Message, wa::Message)>>>;

/// A file and what it is sent as.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Upload {
    blob: String,
    kind: &'static str,
    mime: Option<String>,
    name: Option<String>,
    flag: bool,
}

/// What a part is before anything is uploaded.
struct Going {
    ticket: String,
    number: u32,
    chat: String,
    /// The id of an earlier try.
    id: Option<String>,
    quote: Option<(wa::ContextInfo, Quoted)>,
}

impl Upload {
    fn of(part: &PartContent) -> Option<Self> {
        let (blob, kind, mime, name, flag) = match part {
            PartContent::Image { blob, mime, .. } => (blob, "image", mime, None, false),
            PartContent::Video {
                blob, mime, gif, ..
            } => (blob, "video", mime, None, *gif),
            PartContent::Audio {
                blob,
                mime,
                name,
                voice,
                ..
            } => (blob, "audio", mime, name.clone(), *voice),
            PartContent::Document {
                blob, mime, name, ..
            } => (blob, "document", mime, Some(name.clone()), false),
            PartContent::Text { .. } | PartContent::Location { .. } => return None,
        };
        Some(Self {
            blob: blob.clone(),
            kind,
            mime: mime.clone(),
            name,
            flag,
        })
    }
}

impl Worker {
    /// Hands one part of a plugin's send over. Each part ends in one
    /// `part_ended`, now or once its file is uploaded.
    pub(super) fn send_made(
        &mut self,
        ticket: &str,
        number: u32,
        chat: String,
        made: Made,
        quote: Option<&Quote>,
        by: MadeBy,
    ) {
        let quoting = quote.map(reply_target);
        let quote = match self.quote_target(&chat, quoting.as_ref()) {
            Ok(quote) => quote,
            Err(reason) => {
                self.part_ended(ticket, number, End::Failed(refusal(reason)));
                return;
            }
        };
        let going = Going {
            ticket: ticket.to_owned(),
            number,
            chat,
            id: by.message,
            quote,
        };
        if let Some(upload) = Upload::of(&made.what) {
            self.upload_made(going, made.what, upload);
            return;
        }
        let Going {
            chat, id, quote, ..
        } = going;
        let (context, shown) = quote.unzip();
        let (message, content) = match made.what {
            PartContent::Text { text } => {
                let (message, content, _) = self.compose_text(text, context, &[], None);
                (message, content)
            }
            PartContent::Location {
                latitude,
                longitude,
                name,
                address,
            } => {
                let mut message = outgoing_location(latitude, longitude, context);
                if let Some(location) = message.location_message.as_option_mut() {
                    location.name.clone_from(&name);
                    location.address.clone_from(&address);
                }
                let content = Content::Location {
                    latitude,
                    longitude,
                    name,
                    address,
                };
                (message, content)
            }
            // They have a file.
            _ => return,
        };
        self.send_row(ticket, number, chat, id, message, content, shown);
    }

    #[expect(clippy::too_many_arguments, reason = "a message and where it goes")]
    fn send_row(
        &mut self,
        ticket: &str,
        number: u32,
        chat: String,
        id: Option<String>,
        mut message: wa::Message,
        content: Content,
        quoted: Option<Quoted>,
    ) {
        let (Some(client), Some(jid)) = (self.connected_client(), Self::jid_of(&chat)) else {
            self.part_ended(ticket, number, End::Failed(refusal(Refusal::Offline)));
            return;
        };
        let expiration = self.apply_ephemeral(&chat, &mut message);
        let id = id.unwrap_or_else(|| client.generate_message_id().into_string());
        let row = Message {
            id: id.clone(),
            chat: chat.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content,
            status: Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };
        self.plugins.hand(ticket, number);
        self.store_message(row, Some(message.encode_to_vec()), None);
        if !self.plugins.handed().stored {
            self.part_ended(ticket, number, End::Failed(Label::from(NOT_SAVED).into()));
            return;
        }
        // Before anything can be heard of it.
        self.part_ended(ticket, number, End::Done);
        tokio::spawn(send_outgoing(
            client,
            self.commands.clone(),
            chat,
            jid,
            id,
            message,
            expiration,
            None,
        ));
    }

    fn upload_made(&mut self, going: Going, what: PartContent, upload: Upload) {
        let path = self.plugins.outgoing_file(&upload.blob);
        let (Some(client), Some(path)) = (self.connected_client(), path) else {
            let why = if self.connected_client().is_none() {
                refusal(Refusal::Offline)
            } else {
                Failure::new(code::GONE, not_sent())
            };
            self.part_ended(&going.ticket, going.number, End::Failed(why));
            return;
        };
        self.plugins.hand(&going.ticket, going.number);
        let (previous, turn) = self.send_turn(&going.chat);
        let mut turn = self.plugin_turn(turn);
        self.plugins.handed();
        let shown = upload.name.clone().unwrap_or_default();
        let uploading = Uploading::new(
            self.events.clone(),
            self.waker.clone(),
            turn.gate.clone(),
            going.chat.clone(),
            shown,
        );
        let commands = self.commands.clone();
        let (dir, me) = (self.dirs.media_cache_dir(), self.me());
        let uploads = Arc::clone(&self.gathering.uploads);
        tokio::spawn(async move {
            let here = |(row, _): &(Message, wa::Message)| {
                let path = row.content.media().and_then(|media| media.path.as_ref());
                path.is_some_and(|path| path.is_file())
            };
            // Whoever deleted the first message took the file along.
            let known = lock(&uploads).get(&upload).cloned().filter(here);
            let outcome = async {
                let (mut row, mut message) = match known {
                    Some(known) => known,
                    None => {
                        let prepared = prepare(&client, &path, &what, &uploading).await?;
                        let (row, raw) = file_outbound(
                            &client,
                            &going.chat,
                            &me,
                            &dir,
                            prepared,
                            None,
                            Vec::new(),
                        )
                        .await?;
                        let message = wa::Message::decode_from_slice(&raw)
                            .map_err(|error| error.to_string())?;
                        lock(&uploads).insert(upload, (row.clone(), message.clone()));
                        (row, message)
                    }
                };
                caption(&mut row.content, &mut message, &what);
                row.quoted = attach_quote(&mut message, going.quote)?;
                row.id = match going.id {
                    Some(id) => id,
                    None => client.generate_message_id().into_string(),
                };
                row.chat.clone_from(&going.chat);
                Ok::<_, String>((row, message.encode_to_vec()))
            }
            .await;
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            match outcome {
                Ok((mut row, raw)) => {
                    row.timestamp = crate::util::now();
                    let _ = commands.send(Command::Outbound {
                        chat: going.chat,
                        row: Box::new(row),
                        raw,
                        turn: Some(turn),
                    });
                }
                // Dropped with the turn, the part says so itself.
                Err(_) if uploading.cancelled() => {}
                Err(error) => {
                    let Some(part) = turn.part.take() else { return };
                    let (ticket, part) = part.arrived();
                    log::warn!("a file of a plugin's send could not be uploaded");
                    let _ = commands.send(Command::Plugin(Box::new(Op::Made(Box::new(
                        made::Op::Lost {
                            ticket,
                            part,
                            why: not_uploaded(&error),
                        },
                    )))));
                }
            }
        });
    }

    /// WhatsApp answered for a message. Only what surely did not leave counts
    /// as failed: a plugin may send that again.
    pub(super) fn plugin_sent(&mut self, id: &str, error: Option<&str>) {
        if id.is_empty() || !self.plugins.has_sends() {
            return;
        }
        let outcome = error.map_or(Outcome::Sent, outcome);
        self.outbox(|outbox, db, out, now| outbox.settled(db, out, id, outcome, now));
    }

    /// Asks WhatsApp for the numbers plugins write to for the first time.
    pub(super) fn look_up_numbers(&mut self) {
        for (ticket, chat) in self.plugins.take_lookups() {
            let commands = self.commands.clone();
            let client = self.connected_client();
            tokio::spawn(async move {
                let answer = match (client, Self::jid_of(&chat)) {
                    (Some(client), Some(jid)) => client
                        .contacts()
                        .is_on_whatsapp(&[jid])
                        .await
                        .map(|results| {
                            let known = results.iter().find(|result| result.is_registered);
                            known.map(|result| {
                                let jid = result.pn_jid.as_ref().unwrap_or(&result.jid);
                                jid.to_non_ad_string()
                            })
                        })
                        .map_err(|error| not_uploaded(&error.to_string())),
                    _ => Err(refusal(Refusal::Offline)),
                };
                let _ = commands.send(Command::Plugin(Box::new(Op::Made(Box::new(
                    made::Op::LookedUp { ticket, answer },
                )))));
            });
        }
        let plugins = &self.plugins;
        lock(&self.gathering.uploads)
            .retain(|upload, _| plugins.outgoing_file(&upload.blob).is_some());
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn prepare(
    client: &super::super::Client,
    path: &PathBuf,
    what: &PartContent,
    uploading: &Uploading,
) -> Result<Prepared, String> {
    // The path stays out of it: this can end in a plugin's log.
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|error| error.kind().to_string())?;
    let mime = |mime: &Option<String>, otherwise: &str| match mime {
        Some(mime) => mime.clone(),
        None => otherwise.to_owned(),
    };
    match what {
        PartContent::Image { mime: kind, .. } => {
            let kind = mime(kind, "image/jpeg");
            prepare_media(client, bytes, &kind, None, false, Some(uploading)).await
        }
        PartContent::Video {
            mime: kind, gif, ..
        } => {
            let kind = mime(kind, "video/mp4");
            prepare_media(client, bytes, &kind, None, *gif, Some(uploading)).await
        }
        PartContent::Audio {
            voice: true,
            seconds,
            waveform,
            ..
        } => {
            let (seconds, waveform) = (*seconds, waveform.clone());
            let (bytes, seconds, waveform) = tokio::task::spawn_blocking(move || {
                if let (Some(seconds), false) = (seconds, waveform.is_empty()) {
                    return Ok((bytes, seconds, waveform));
                }
                let samples = crate::voice::decode(&bytes)?;
                let rate = f64::from(crate::voice::RATE);
                let long = (samples.len() as f64 / rate).round().max(1.0) as u32;
                let waveform = crate::voice::waveform(&samples);
                let bytes = crate::voice::encode(&samples)?;
                Ok::<_, String>((bytes, long, waveform))
            })
            .await
            .map_err(|error| error.to_string())??;
            prepare_voice(client, bytes, seconds, waveform, None).await
        }
        PartContent::Audio {
            mime: kind,
            name,
            seconds,
            ..
        } => {
            let kind = mime(kind, "audio/mpeg");
            let name = name.as_deref();
            let mut prepared =
                prepare_media(client, bytes, &kind, name, false, Some(uploading)).await?;
            if let Content::Audio { seconds: shown, .. } = &mut prepared.content {
                *shown = *seconds;
            }
            if let Some(audio) = prepared.message.audio_message.as_option_mut() {
                audio.seconds = *seconds;
            }
            Ok(prepared)
        }
        PartContent::Document {
            name, mime: kind, ..
        } => {
            let kind = mime(kind, "application/octet-stream");
            prepare_document(client, bytes, &kind, Some(name), Some(uploading)).await
        }
        PartContent::Text { .. } | PartContent::Location { .. } => Err("it has no file".to_owned()),
    }
}

/// Writes the caption of a part into a message of its file.
fn caption(content: &mut Content, message: &mut wa::Message, what: &PartContent) {
    let words = match what {
        PartContent::Image { caption, .. }
        | PartContent::Video { caption, .. }
        | PartContent::Document { caption, .. } => caption.clone().filter(|text| !text.is_empty()),
        _ => None,
    };
    if words.is_none() {
        return;
    }
    if let Some(image) = message.image_message.as_option_mut() {
        image.caption.clone_from(&words);
    } else if let Some(video) = message.video_message.as_option_mut() {
        video.caption.clone_from(&words);
    } else if let Some(document) = message.document_message.as_option_mut() {
        document.caption.clone_from(&words);
    }
    if let Content::Image { caption, .. }
    | Content::Video { caption, .. }
    | Content::Document { caption, .. } = content
    {
        *caption = words;
    }
}

/// Nothing left: the upload comes before the message.
fn not_uploaded(error: &str) -> Failure {
    let code = if sticker_pace::rate_limited(error) {
        code::RATE_LIMITED
    } else {
        code::UNAVAILABLE
    };
    Failure::new(code, not_sent())
}

/// What an error of [`send_outgoing`] says of the message.
fn outcome(error: &str) -> Outcome {
    if sticker_pace::rate_limited(error) {
        return Outcome::Failed(Failure::new(code::RATE_LIMITED, not_sent()));
    }
    let nowhere = ["client is not connected", "client is not logged in"];
    if nowhere.iter().any(|known| error.contains(known)) {
        return Outcome::Failed(refusal(Refusal::Offline));
    }
    // WhatsApp's own refusal, and what fails here before anything is sent.
    let refused = [
        "received a server error response",
        "Could not save the group message recipients",
    ];
    if refused.iter().any(|known| error.contains(known)) {
        return Outcome::Failed(not_sent().into());
    }
    Outcome::Unknown
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::prelude::MessageField;

    use super::*;

    #[test]
    fn only_what_surely_did_not_leave_counts_as_failed() {
        let retryable = |error| match outcome(error) {
            Outcome::Failed(why) => Some((why.code, why.retryable)),
            _ => None,
        };
        let not_connected = retryable("client is not connected");
        assert_eq!(not_connected, Some((code::OFFLINE.to_owned(), true)));
        let slow_down = "received a server error response: code=429, text=rate-overlimit";
        assert_eq!(
            retryable(slow_down),
            Some((code::RATE_LIMITED.to_owned(), true))
        );
        let refused = "received a server error response: code=403, text=forbidden";
        assert_eq!(retryable(refused), Some((code::FAILED.to_owned(), false)));
        assert_eq!(outcome("socket error: closed"), Outcome::Unknown);
        assert_eq!(outcome("IQ request timed out"), Outcome::Unknown);
    }

    #[test]
    fn a_caption_is_in_the_message_and_in_its_row() {
        let what = PartContent::Image {
            blob: "a".into(),
            mime: None,
            caption: Some("The door".into()),
        };
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(wa::message::ImageMessage::default());
        let mut content = Content::Image {
            caption: None,
            media: super::super::super::media(None, None, None, None),
            motion: None,
        };
        caption(&mut content, &mut message, &what);
        let sent = message.image_message.as_option().unwrap();
        assert_eq!(sent.caption.as_deref(), Some("The door"));
        assert!(
            matches!(content, Content::Image { caption: Some(text), .. } if text == "The door")
        );
    }
}
