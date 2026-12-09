//! Parlo (fork): the worker's two halves of a forward to another account
//! (see `crate::cross_forward`).
//!
//! On the source account, [`Worker::cross_forward_export`] reads the
//! archived messages and says what each becomes. On the destination
//! account, [`Worker::cross_forward_send`] sends the copies to one chat
//! after the other, as the upstream forward does. Each copy takes the
//! chat's place in line (`send_turn`), as picked files do, so it goes out
//! in order and behind what else was going to that chat. A file is uploaded
//! once and the upload reused for the next chats. When a chat's last copy
//! has gone, the worker reads what WhatsApp answered for each copy from the
//! archive ([`Command::CrossForwardSettle`]) and answers once for the chat,
//! so one chat that fails never stops the others.

use super::*;
use crate::cross_forward::{MediaKind, MediaResend, Outcome, Resend, Unsupported};

/// How often a chat's result is read again while a copy is still pending.
const SETTLE_RETRY: Duration = Duration::from_millis(250);
/// How many times; a copy pending after that went out without an answer yet,
/// and counts as sent, as a bubble still showing its clock does.
const SETTLE_ATTEMPTS: u8 = 20;

/// A copy ready to queue: built here, or a file to upload.
enum Queued {
    /// The archive row and the encoded message.
    Ready(Box<Message>, Vec<u8>),
    /// The item's index, so its upload is shared by every chat.
    Upload(usize, MediaResend),
}

/// A place in a chat's line: the one before it, and this one.
type Place = (Option<oneshot::Receiver<()>>, SendTurn);

/// One destination chat's copies, each with its place in the chat's line,
/// and one more place after them, which frees once the last copy has gone.
struct Line {
    chat: ChatId,
    copies: Vec<(Queued, Place)>,
    after: Place,
}

impl Worker {
    /// Says what each archived message becomes when another account sends it.
    pub(super) fn cross_forward_export(&mut self, job: u64, chat: ChatId, messages: Vec<String>) {
        let items = messages
            .into_iter()
            .map(|id| {
                let item = self.cross_forward_item(&chat, &id);
                (id, item)
            })
            .collect();
        self.emit(Event::CrossForwardExported { job, items });
    }

    fn cross_forward_item(&self, chat: &str, id: &str) -> Result<Resend, Unsupported> {
        let row = self
            .archive
            .message(chat, id)
            .ok()
            .flatten()
            .ok_or(Unsupported::Missing)?;
        // A view-once photo of our own still files as a photo here.
        let once = self
            .archive
            .raw(chat, id)
            .ok()
            .flatten()
            .and_then(|raw| wa::Message::decode_from_slice(&raw).ok())
            .is_some_and(|message| message.is_view_once());
        if once {
            return Err(Unsupported::ViewOnce);
        }
        let mut item = crate::cross_forward::resend_of(&row.content)?;
        // A file cleared from the cache is downloaded again.
        if let Resend::Media(media) = &mut item
            && media.path.as_deref().is_some_and(|path| !path.is_file())
        {
            media.path = None;
        }
        Ok(item)
    }

    /// Why `chat` takes no copy now, if it does not.
    pub(super) fn cross_forward_refusal(&self, chat: &str) -> Option<String> {
        if self.blocklist.contains(&self.canonical_str(chat)) {
            return Some(
                crate::i18n::gettext(self.locale, "Unblock this contact to send messages.")
                    .into_owned(),
            );
        }
        if !self.forward_writable(chat) {
            return Some(
                crate::i18n::gettext(self.locale, "This conversation is read-only in ZapFast")
                    .into_owned(),
            );
        }
        if self.connected_client().is_none() || Self::jid_of(chat).is_none() {
            return Some(
                crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned(),
            );
        }
        None
    }

    /// Sends the copies to each chat in turn, answering once per chat.
    pub(super) fn cross_forward_send(
        &mut self,
        job: u64,
        to_chats: Vec<ChatId>,
        items: Vec<Resend>,
    ) {
        let mut lines = Vec::new();
        for chat in to_chats {
            if let Some(error) = self.cross_forward_refusal(&chat) {
                self.emit(Event::CrossForwardSent {
                    job,
                    chat,
                    outcome: Outcome::Failed(error),
                });
                continue;
            }
            let line = self.cross_forward_line(chat, &items);
            lines.push(line);
        }
        let Some(client) = self.connected_client().filter(|_| !lines.is_empty()) else {
            return;
        };
        let commands = self.commands.clone();
        let events = self.events.clone();
        let waker = self.waker.clone();
        let me = self.me();
        let dir = self.dirs.media_cache_dir();
        let locale = self.locale;
        let files = items.len();
        tokio::spawn(async move {
            // Each file is uploaded once, by the first chat that takes it,
            // and kept for the next chats only while one is left.
            let mut uploaded: Vec<Option<Prepared>> = (0..files).map(|_| None).collect();
            // A file whose upload the reader cancelled is not offered again.
            let mut cancelled = vec![false; files];
            let count = lines.len();
            for (position, line) in lines.into_iter().enumerate() {
                let Line {
                    chat,
                    copies,
                    after,
                } = line;
                let keep = position + 1 < count;
                // Earlier chats may have taken long: the chat may have been
                // locked or blocked meanwhile, or the link lost.
                let (reply, answer) = oneshot::channel();
                let _ = commands.send(Command::CrossForwardCheck {
                    chat: chat.clone(),
                    reply,
                });
                if let Ok(Some(error)) = answer.await {
                    // In line behind what the chat sent before this job, then
                    // dropping the places lets what follows in the chat go.
                    let first = match copies.into_iter().next() {
                        Some((_, (previous, _))) => previous,
                        None => after.0,
                    };
                    if let Some(first) = first {
                        let _ = first.await;
                    }
                    let _ = commands.send(Command::CrossForwardSettle {
                        job,
                        chat,
                        ids: Vec::new(),
                        total: 0,
                        error: Some(error),
                        attempt: 0,
                    });
                    continue;
                }
                let mut ids = Vec::new();
                let mut total = 0;
                let mut error = None;
                for (queued, (previous, turn)) in copies {
                    let mut uploading = None;
                    let file = match &queued {
                        Queued::Upload(index, _) => Some(*index),
                        Queued::Ready(..) => None,
                    };
                    let outcome = match queued {
                        Queued::Ready(row, raw) => Some(Ok((*row, raw))),
                        Queued::Upload(index, _) if cancelled[index] => None,
                        Queued::Upload(index, media) => {
                            let prepared = match uploaded[index].take() {
                                Some(done) => {
                                    if keep {
                                        uploaded[index] = Some(duplicate(&done));
                                    }
                                    Ok(done)
                                }
                                None => {
                                    let shown = uploading.insert(Uploading::new(
                                        events.clone(),
                                        waker.clone(),
                                        turn.gate.clone(),
                                        chat.clone(),
                                        upload_name(&media),
                                    ));
                                    let result = upload(&client, &media, Some(shown), locale).await;
                                    if let Ok(done) = &result
                                        && keep
                                    {
                                        uploaded[index] = Some(duplicate(done));
                                    }
                                    result
                                }
                            };
                            Some(match prepared {
                                Ok(prepared) => {
                                    file_outbound(
                                        &client,
                                        &chat,
                                        &me,
                                        &dir,
                                        prepared,
                                        media.caption.clone(),
                                        Vec::new(),
                                    )
                                    .await
                                }
                                Err(failure) => Err(failure),
                            })
                        }
                    };
                    // In line behind what the chat sent before it.
                    if let Some(previous) = previous {
                        let _ = previous.await;
                    }
                    // Cancelled from the strip, here or in an earlier chat:
                    // the reader's choice, not a failure to report. Dropping
                    // the turn lets the next copy go.
                    let Some(outcome) = outcome.filter(|_| !turn.gate.is_cancelled()) else {
                        if let Some(index) = file {
                            cancelled[index] = true;
                            uploaded[index] = None;
                        }
                        continue;
                    };
                    total += 1;
                    match outcome {
                        Ok((mut row, raw)) => {
                            row.timestamp = crate::util::now();
                            ids.push(row.id.clone());
                            let _ = commands.send(Command::Outbound {
                                chat: chat.clone(),
                                row: Box::new(row),
                                raw,
                                turn: Some(turn),
                            });
                        }
                        Err(failure) => {
                            error.get_or_insert(
                                crate::i18n::gettext(locale, "Could not send the file: {error}")
                                    .replace("{error}", &failure_text(locale, &failure)),
                            );
                        }
                    }
                    drop(uploading);
                }
                // The place after the last copy frees once it has gone (sent
                // or failed); then the archive says how each copy did.
                let (last, place) = after;
                if let Some(last) = last {
                    let _ = last.await;
                }
                drop(place);
                let _ = commands.send(Command::CrossForwardSettle {
                    job,
                    chat,
                    ids,
                    total,
                    error,
                    attempt: 0,
                });
            }
        });
    }

    /// Builds one chat's copies and takes their places in its line.
    fn cross_forward_line(&mut self, chat: ChatId, items: &[Resend]) -> Line {
        let mut copies = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let queued = match item {
                Resend::Text { text } => {
                    let (message, content, thumbnail) =
                        self.compose_text(text.clone(), None, &[], None);
                    let row = self.cross_forward_row(&chat, content, thumbnail);
                    Queued::Ready(Box::new(row), message.encode_to_vec())
                }
                Resend::Location {
                    latitude,
                    longitude,
                    name,
                    address,
                } => {
                    let mut message = outgoing_location(*latitude, *longitude, None);
                    if let Some(location) = message.location_message.as_option_mut() {
                        location.name = name.clone();
                        location.address = address.clone();
                    }
                    let content = Content::Location {
                        latitude: *latitude,
                        longitude: *longitude,
                        name: name.clone(),
                        address: address.clone(),
                    };
                    let row = self.cross_forward_row(&chat, content, None);
                    Queued::Ready(Box::new(row), message.encode_to_vec())
                }
                Resend::Media(media) => Queued::Upload(index, media.clone()),
            };
            let place = self.send_turn(&chat);
            copies.push((queued, place));
        }
        let after = self.send_turn(&chat);
        Line {
            chat,
            copies,
            after,
        }
    }

    /// Answers for one chat from what the archive says of each copy: failed,
    /// missing (never stored: the link went away first), or still pending,
    /// which is read again shortly.
    pub(super) fn cross_forward_settle(
        &mut self,
        job: u64,
        chat: ChatId,
        ids: Vec<String>,
        total: usize,
        error: Option<String>,
        attempt: u8,
    ) {
        let statuses: Vec<Option<Delivery>> = ids
            .iter()
            .map(|id| {
                self.archive
                    .message(&chat, id)
                    .ok()
                    .flatten()
                    .map(|row| row.status)
            })
            .collect();
        if attempt < SETTLE_ATTEMPTS && statuses.contains(&Some(Delivery::Pending)) {
            let commands = self.commands.clone();
            tokio::spawn(async move {
                tokio::time::sleep(SETTLE_RETRY).await;
                let _ = commands.send(Command::CrossForwardSettle {
                    job,
                    chat,
                    ids,
                    total,
                    error,
                    attempt: attempt + 1,
                });
            });
            return;
        }
        let outcome = settled(self.locale, &statuses, total, error);
        self.emit(Event::CrossForwardSent { job, chat, outcome });
    }

    /// The archive row of a copy built here, as a send from the composer
    /// files it.
    fn cross_forward_row(
        &self,
        chat: &str,
        content: Content,
        thumbnail: Option<Vec<u8>>,
    ) -> Message {
        let id = match &self.client {
            Some(client) => client.generate_message_id().into_string(),
            None => String::new(),
        };
        Message {
            id,
            chat: chat.to_owned(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content,
            status: Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            // Never simulated: WhatsApp's label means a native forward.
            forwarded: false,
            thumbnail,
        }
    }
}

/// A chat's answer: sent when every copy went, skipped when the reader
/// cancelled them all; else the first error met preparing one when none
/// went, or how many of the `total` did not go (never handed over, refused
/// by WhatsApp, or never stored).
fn settled(
    locale: crate::i18n::Locale,
    statuses: &[Option<Delivery>],
    total: usize,
    error: Option<String>,
) -> Outcome {
    let failed = total.saturating_sub(statuses.len())
        + statuses
            .iter()
            .filter(|status| matches!(status, None | Some(Delivery::Failed)))
            .count();
    let count = || {
        crate::cross_forward::i18n::gettext(locale, "Messages not sent: {count} of {total}")
            .replace("{count}", &failed.to_string())
            .replace("{total}", &total.max(failed).to_string())
    };
    match error {
        None if total == 0 => Outcome::Skipped,
        None if failed == 0 => Outcome::Sent,
        None => Outcome::Failed(count()),
        Some(error) if failed >= total => Outcome::Failed(error),
        Some(error) => Outcome::Failed(format!("{} ({error})", count())),
    }
}

/// A second copy of an upload, for the next chat: the same media keys, as a
/// forward on WhatsApp reuses them.
fn duplicate(prepared: &Prepared) -> Prepared {
    Prepared {
        message: prepared.message.clone(),
        content: prepared.content.clone(),
        thumbnail: prepared.thumbnail.clone(),
        bytes: prepared.bytes.clone(),
        mime: prepared.mime.clone(),
        file_name: prepared.file_name.clone(),
    }
}

/// The name the upload strip shows.
fn upload_name(media: &MediaResend) -> String {
    media
        .file_name
        .clone()
        .or_else(|| {
            media
                .path
                .as_deref()
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
}

/// The type a copy is sent with: the original's, else the file's own.
fn upload_mime(media: &MediaResend, path: &Path) -> String {
    if base_mime(&media.mime).contains('/') {
        return media.mime.trim().to_owned();
    }
    mime_guess2::from_path(path)
        .first_or_octet_stream()
        .to_string()
}

/// A type without its parameters (`audio/ogg; codecs=opus` is `audio/ogg`),
/// as the composer's dispatch matches them.
fn base_mime(mime: &str) -> &str {
    mime.split(';').next().unwrap_or_default().trim()
}

/// Uploads one media copy from the destination account.
async fn upload(
    client: &Client,
    media: &MediaResend,
    uploading: Option<&Uploading>,
    locale: crate::i18n::Locale,
) -> Result<Prepared, String> {
    let path = media.path.clone().ok_or_else(|| {
        crate::cross_forward::i18n::gettext(locale, "the file is not downloaded").into_owned()
    })?;
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|error| error.to_string())?;
    let mime = upload_mime(media, &path);
    let prepared = match media.kind {
        MediaKind::Document => {
            prepare_document(client, bytes, &mime, media.file_name.as_deref(), uploading).await?
        }
        MediaKind::Audio if media.voice_note => {
            voice_copy(client, bytes, &mime, media, uploading).await?
        }
        // The composer's own dispatch: what WhatsApp would not play inline
        // (a `.mov`, a HEIC photo) goes as a document, as when attached.
        MediaKind::Image | MediaKind::Video | MediaKind::Audio => {
            let mut prepared = prepare_media(
                client,
                bytes,
                base_mime(&mime),
                media.file_name.as_deref(),
                media.gif,
                uploading,
            )
            .await?;
            // An audio file keeps the length the original declared.
            if let Some(seconds) = media.seconds
                && let Some(audio) = prepared.message.audio_message.as_option_mut()
            {
                audio.seconds.get_or_insert(seconds);
                if let Content::Audio { seconds: shown, .. } = &mut prepared.content {
                    shown.get_or_insert(seconds);
                }
            }
            prepared
        }
    };
    if uploading.is_some_and(Uploading::cancelled) {
        return Err(UPLOAD_CANCELLED.to_owned());
    }
    Ok(prepared)
}

/// A voice message sent as one: push to talk, with its type, length and
/// waveform, as a recording from the composer goes (`prepare_voice`).
async fn voice_copy(
    client: &Client,
    bytes: Vec<u8>,
    mime: &str,
    media: &MediaResend,
    uploading: Option<&Uploading>,
) -> Result<Prepared, String> {
    let size = bytes.len() as u64;
    let mime = mime.to_owned();
    let upload = upload_media(client, bytes.clone(), MediaType::Audio, uploading).await?;
    let message = audio_message(upload, {
        let mut options = AudioOptions::default()
            .with_mimetype(mime.clone())
            .with_ptt(true)
            .with_waveform(media.waveform.clone());
        if let Some(seconds) = media.seconds {
            options = options.with_duration_seconds(seconds);
        }
        options
    });
    Ok(Prepared {
        message,
        content: Content::Audio {
            media: super::media(Some(&mime), Some(size), None, None),
            seconds: media.seconds,
            voice_note: true,
            waveform: media.waveform.clone(),
        },
        thumbnail: None,
        bytes,
        mime,
        file_name: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(mime: &str, file_name: Option<&str>) -> MediaResend {
        MediaResend {
            kind: MediaKind::Document,
            path: Some(PathBuf::from("/cache/abc-tax_return.pdf")),
            mime: mime.into(),
            file_name: file_name.map(str::to_owned),
            caption: None,
            voice_note: false,
            waveform: Vec::new(),
            seconds: None,
            gif: false,
        }
    }

    #[test]
    fn copies_keep_the_declared_type_and_name() {
        let path = Path::new("/cache/abc-tax_return.pdf");
        let voice = upload_mime(&media("audio/ogg; codecs=opus", None), path);
        assert_eq!(voice, "audio/ogg; codecs=opus");
        // The dispatch reads the type without its parameters, so Opus audio
        // stays audio rather than falling through to a document.
        assert_eq!(base_mime(&voice), "audio/ogg");
        assert_eq!(whatsapp_audio_mime(base_mime(&voice)), Some("audio/ogg"));
        // A message that declared no type takes the file's.
        assert_eq!(upload_mime(&media("", None), path), "application/pdf");
        assert_eq!(
            upload_name(&media("application/pdf", Some("tax return.pdf"))),
            "tax return.pdf"
        );
        assert_eq!(
            upload_name(&media("application/pdf", None)),
            "abc-tax_return.pdf"
        );
    }

    #[test]
    fn a_chat_answers_with_what_failed() {
        let locale = crate::i18n::Locale::English;
        let failed = |text: &str| Outcome::Failed(text.to_owned());
        // Every copy handed over and none refused (a pending one went out).
        assert_eq!(
            settled(
                locale,
                &[Some(Delivery::Sent), Some(Delivery::Pending)],
                2,
                None
            ),
            Outcome::Sent
        );
        // The reader cancelled every copy: neither sent nor failed.
        assert_eq!(settled(locale, &[], 0, None), Outcome::Skipped);
        // One refused by WhatsApp, one never stored.
        assert_eq!(
            settled(
                locale,
                &[Some(Delivery::Sent), Some(Delivery::Failed), None],
                3,
                None
            ),
            failed("Messages not sent: 2 of 3")
        );
        // Nothing went: the reason alone.
        assert_eq!(
            settled(locale, &[], 1, Some("upload".into())),
            failed("upload")
        );
        // A chat refused before its copies.
        assert_eq!(
            settled(locale, &[], 0, Some("blocked".into())),
            failed("blocked")
        );
        // Some went: how many did not, and why.
        assert_eq!(
            settled(locale, &[Some(Delivery::Sent)], 2, Some("upload".into())),
            failed("Messages not sent: 1 of 2 (upload)")
        );
    }

    fn sent(events: &std::sync::mpsc::Receiver<Event>) -> Vec<(ChatId, Outcome)> {
        events
            .try_iter()
            .filter_map(|event| match event {
                Event::CrossForwardSent {
                    job: 7,
                    chat,
                    outcome,
                } => Some((chat, outcome)),
                _ => None,
            })
            .collect()
    }

    /// Each chat answers once, with its own reason, and nothing is filed in
    /// a chat that takes no copy.
    #[tokio::test]
    async fn every_refused_chat_answers_with_its_reason() {
        use crate::backend::worker::receipt_tests::worker;
        let (mut worker, events, _inbox, _wa) = worker();
        let blocked = "15550000001@s.whatsapp.net".to_owned();
        let locked = "15550000002@s.whatsapp.net".to_owned();
        let offline = "15550000003@s.whatsapp.net".to_owned();
        worker.blocklist.ids = Some([blocked.clone()].into_iter().collect());
        worker.archive.ensure_chat(&locked, "Locked").unwrap();
        worker.archive.set_locked(&locked, true).unwrap();
        worker
            .handle_command(Command::CrossForwardSend {
                job: 7,
                to_chats: vec![blocked.clone(), locked.clone(), offline.clone()],
                items: vec![Resend::Text {
                    text: "hello".to_owned(),
                }],
            })
            .await;
        let english = |text| crate::i18n::gettext(crate::i18n::Locale::English, text).into_owned();
        assert_eq!(
            sent(&events),
            vec![
                (
                    blocked.clone(),
                    Outcome::Failed(english("Unblock this contact to send messages."))
                ),
                (
                    locked.clone(),
                    Outcome::Failed(english("This conversation is read-only in ZapFast"))
                ),
                (
                    offline.clone(),
                    Outcome::Failed(english("Not connected to WhatsApp"))
                ),
            ]
        );
        for chat in [&blocked, &locked, &offline] {
            assert!(worker.archive.messages(chat, None, 10).unwrap().is_empty());
        }
        // Asked again before a chat's copies, the same answer.
        let (reply, answer) = oneshot::channel();
        worker
            .handle_command(Command::CrossForwardCheck {
                chat: locked.clone(),
                reply,
            })
            .await;
        assert_eq!(
            answer.await.unwrap(),
            Some(english("This conversation is read-only in ZapFast"))
        );
    }

    /// A chat's answer waits while a copy is pending, then counts the copies
    /// refused or never stored.
    #[tokio::test]
    async fn a_chat_is_answered_once_its_copies_settle() {
        use crate::backend::worker::receipt_tests::{PEER, own_message, worker};
        let (mut worker, events, mut inbox, _wa) = worker();
        let mut pending = own_message("pending", 1);
        pending.status = Delivery::Pending;
        let mut failed = own_message("failed", 2);
        failed.status = Delivery::Failed;
        worker.archive.insert_message(&pending, None).unwrap();
        worker.archive.insert_message(&failed, None).unwrap();
        let ids = vec!["pending".to_owned(), "failed".to_owned(), "gone".to_owned()];
        worker.cross_forward_settle(7, PEER.into(), ids.clone(), 3, None, 0);
        assert!(sent(&events).is_empty(), "a pending copy is read again");
        let again = tokio::time::timeout(Duration::from_secs(5), inbox.recv())
            .await
            .expect("read again shortly");
        assert!(matches!(
            again,
            Some(Command::CrossForwardSettle {
                attempt: 1,
                total: 3,
                ..
            })
        ));
        // Still pending after the last try: it went out, as a bubble with its
        // clock did.
        worker.cross_forward_settle(7, PEER.into(), ids, 3, None, SETTLE_ATTEMPTS);
        assert_eq!(
            sent(&events),
            vec![(
                PEER.to_owned(),
                Outcome::Failed("Messages not sent: 2 of 3".to_owned())
            )]
        );
    }
}
