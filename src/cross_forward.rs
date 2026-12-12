//! Parlo (fork): forwarding messages to a chat of another linked account.
//!
//! WhatsApp forwards natively only inside one session: a forward names the
//! original's media keys and forwarding score, which belong to the account
//! that received it. To another account linked here, a message is sent anew
//! by that account instead: text as new text, a location as a new location,
//! and media as a new upload of the file the source account downloaded,
//! keeping its caption, type and file name. The copy arrives without the
//! "Forwarded" label, which is never simulated.
//!
//! The work runs in three steps, each on the account that can do it:
//!
//! 1. The source account's worker reads the archived messages and says what
//!    each one becomes ([`Resend`]) or why it cannot be sent anew
//!    ([`Unsupported`]).
//! 2. Media that is not in the source account's cache is downloaded by the
//!    source account, as a click on its bubble would.
//! 3. The destination account's worker sends the copies to each chat in
//!    turn, and answers once per chat, so one chat that fails never stops
//!    the others.
//!
//! [`Job`] is that sequence as a state machine, kept by the window; this
//! module holds no I/O, so the decisions are tested here.

pub(crate) mod app;
pub mod i18n;
pub(crate) mod ui;

use std::path::PathBuf;

use crate::i18n::Locale;
use crate::model::{AccountId, ChatId, Content};

/// Where a forward goes: inside the account it was chosen in, through
/// WhatsApp's own forward, or to another account, as a new message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// The account on screen: the upstream forward, unchanged.
    Same,
    /// Another linked account, by its index in the window's list.
    Cross(usize),
}

/// Decides the route from the account on screen (`active`) and the account
/// picked in the dialog, if any. A pick that names the account on screen,
/// or an account no longer linked here, is the same-account forward.
pub fn route(accounts: &[AccountId], active: usize, picked: Option<&AccountId>) -> Route {
    let Some(picked) = picked else {
        return Route::Same;
    };
    match accounts.iter().position(|id| id == picked) {
        Some(index) if index != active => Route::Cross(index),
        _ => Route::Same,
    }
}

/// The kind of file a media message holds, which decides how it is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
    Audio,
    Document,
}

/// A media message to upload again from another account.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaResend {
    pub kind: MediaKind,
    /// The decrypted file in the source account's cache, once there.
    pub path: Option<PathBuf>,
    /// The type the original declared; empty when it declared none.
    pub mime: String,
    /// A document's own name.
    pub file_name: Option<String>,
    pub caption: Option<String>,
    /// A voice message (push to talk), sent as one again.
    pub voice_note: bool,
    /// The 64-bar waveform of a voice message.
    pub waveform: Vec<u8>,
    /// How long an audio message lasts, when it said.
    pub seconds: Option<u32>,
    /// A video that plays as a GIF.
    pub gif: bool,
}

/// What one message becomes when another account sends it.
#[derive(Clone, Debug, PartialEq)]
pub enum Resend {
    Text {
        text: String,
    },
    Location {
        latitude: f64,
        longitude: f64,
        name: Option<String>,
        address: Option<String>,
    },
    Media(MediaResend),
}

impl Resend {
    /// The media still to download before it can be sent.
    pub fn needs_download(&self) -> bool {
        matches!(self, Resend::Media(media) if media.path.is_none())
    }
}

/// Why a message cannot go to another account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsupported {
    Poll,
    Sticker,
    ViewOnce,
    LiveLocation,
    Contact,
    /// Buttons, lists and other interactive messages.
    Interactive,
    /// A deleted message, a call, a system row, or anything unknown.
    Other,
    /// The message is no longer in the source account's archive.
    Missing,
}

impl Unsupported {
    /// What the reader is told, in their language.
    pub fn label(self, locale: Locale) -> String {
        let text = match self {
            Unsupported::Poll => "polls",
            Unsupported::Sticker => "stickers",
            Unsupported::ViewOnce => "view-once messages",
            Unsupported::LiveLocation => "live locations",
            Unsupported::Contact => "contact cards",
            Unsupported::Interactive => "interactive messages",
            Unsupported::Other => "deleted messages, calls and other kinds without a copy",
            Unsupported::Missing => "messages no longer on this device",
        };
        i18n::gettext(locale, text).into_owned()
    }
}

/// What `content` becomes when another account sends it, or why it cannot.
/// The media path is taken as recorded; the worker drops one whose file is
/// gone, so it downloads again.
pub fn resend_of(content: &Content) -> Result<Resend, Unsupported> {
    let media = |kind, media: &crate::model::Media, caption: &Option<String>| MediaResend {
        kind,
        path: media.path.clone(),
        mime: media.mime.clone(),
        file_name: None,
        caption: caption.clone().filter(|caption| !caption.trim().is_empty()),
        voice_note: false,
        waveform: Vec::new(),
        seconds: None,
        gif: false,
    };
    match content {
        Content::Text { text, .. } if !text.trim().is_empty() => {
            Ok(Resend::Text { text: text.clone() })
        }
        Content::Image {
            caption, media: m, ..
        } => Ok(Resend::Media(media(MediaKind::Image, m, caption))),
        Content::Video {
            caption,
            media: m,
            gif,
            ..
        } => Ok(Resend::Media(MediaResend {
            gif: *gif,
            ..media(MediaKind::Video, m, caption)
        })),
        Content::Audio {
            media: m,
            voice_note,
            waveform,
            seconds,
        } => Ok(Resend::Media(MediaResend {
            voice_note: *voice_note,
            waveform: waveform.clone(),
            seconds: *seconds,
            ..media(MediaKind::Audio, m, &None)
        })),
        Content::Document {
            media: m,
            file_name,
            caption,
            ..
        } => Ok(Resend::Media(MediaResend {
            file_name: Some(file_name.clone()).filter(|name| !name.trim().is_empty()),
            ..media(MediaKind::Document, m, caption)
        })),
        Content::Location {
            latitude,
            longitude,
            name,
            address,
        } => Ok(Resend::Location {
            latitude: *latitude,
            longitude: *longitude,
            name: name.clone().filter(|name| !name.trim().is_empty()),
            address: address.clone().filter(|address| !address.trim().is_empty()),
        }),
        Content::Poll { .. } => Err(Unsupported::Poll),
        Content::Sticker { .. } | Content::StickerPack { .. } => Err(Unsupported::Sticker),
        Content::PhoneOnly {
            live_location: true,
            ..
        }
        | Content::LiveLocation { .. } => Err(Unsupported::LiveLocation),
        Content::PhoneOnly { .. } => Err(Unsupported::ViewOnce),
        Content::Contact { .. } => Err(Unsupported::Contact),
        Content::Interactive { .. } => Err(Unsupported::Interactive),
        Content::Text { .. }
        | Content::Revoked
        | Content::DisappearingTimer { .. }
        | Content::Unsupported { .. }
        | Content::Call { .. } => Err(Unsupported::Other),
    }
}

/// The kinds among `found` that stop a forward to another account, each
/// once, in the order first met.
pub fn blockers(found: impl IntoIterator<Item = Unsupported>) -> Vec<Unsupported> {
    let mut kinds = Vec::new();
    for kind in found {
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    kinds
}

/// Where a job stands.
#[derive(Clone, Debug, PartialEq)]
enum Phase {
    /// Waiting for the source account to say what the messages become.
    Exporting,
    /// Waiting for the source account to download the media named here.
    Downloading(Vec<String>),
    /// Waiting for the destination account's answer for the chats named here.
    Sending(Vec<ChatId>),
}

/// How one destination chat's copies went.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Every copy meant for it went.
    Sent,
    /// The reader cancelled every copy meant for it: neither sent nor failed.
    Skipped,
    /// Why some or all of them did not go.
    Failed(String),
}

/// What the window does next for a job.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Nothing until the next answer.
    Wait,
    /// Ask the source account to download these messages' media.
    Download(Vec<String>),
    /// Hand the copies to the destination account for these chats.
    Send {
        to_chats: Vec<ChatId>,
        items: Vec<Resend>,
    },
    /// Nothing was sent, for this reason.
    Refused(Refusal),
    /// Every chat answered: the titles it reached, and those it did not with
    /// the reason.
    Finished {
        sent: Vec<String>,
        failed: Vec<(String, String)>,
    },
}

/// Why a job sent nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// Some messages cannot be sent anew.
    Unsupported(Vec<Unsupported>),
    /// A file could not be downloaded by the source account.
    Download(String),
    /// None of the messages had anything to send.
    Empty,
}

/// One forward to another account, from the click to every chat's answer.
#[derive(Clone, Debug)]
pub struct Job {
    pub id: u64,
    pub source: AccountId,
    pub target: AccountId,
    pub from_chat: ChatId,
    /// The destination chats, with their titles as the dialog showed them.
    pub to_chats: Vec<(ChatId, String)>,
    /// The messages in the order they go, as the source said, once known.
    items: Vec<(String, Resend)>,
    phase: Phase,
    sent: Vec<String>,
    failed: Vec<(String, String)>,
}

impl Job {
    pub fn new(
        id: u64,
        source: AccountId,
        target: AccountId,
        from_chat: ChatId,
        to_chats: Vec<(ChatId, String)>,
    ) -> Self {
        Self {
            id,
            source,
            target,
            from_chat,
            to_chats,
            items: Vec::new(),
            phase: Phase::Exporting,
            sent: Vec::new(),
            failed: Vec::new(),
        }
    }

    /// The source account said what each message becomes. Any message that
    /// cannot be sent anew refuses the whole job, so a reader never finds
    /// half a selection forwarded without being told.
    pub fn exported(&mut self, items: Vec<(String, Result<Resend, Unsupported>)>) -> Step {
        if self.phase != Phase::Exporting {
            return Step::Wait;
        }
        let refused = blockers(
            items
                .iter()
                .filter_map(|(_, item)| item.as_ref().err().copied()),
        );
        if !refused.is_empty() {
            return Step::Refused(Refusal::Unsupported(refused));
        }
        self.items = items
            .into_iter()
            .filter_map(|(id, item)| item.ok().map(|item| (id, item)))
            .collect();
        if self.items.is_empty() {
            return Step::Refused(Refusal::Empty);
        }
        let missing: Vec<String> = self
            .items
            .iter()
            .filter(|(_, item)| item.needs_download())
            .map(|(id, _)| id.clone())
            .collect();
        if missing.is_empty() {
            return self.send();
        }
        self.phase = Phase::Downloading(missing.clone());
        Step::Download(missing)
    }

    /// The source account answered a download. Answers for other messages,
    /// or after the job moved on, change nothing.
    pub fn downloaded(&mut self, message: &str, result: Result<PathBuf, String>) -> Step {
        let Phase::Downloading(waiting) = &mut self.phase else {
            return Step::Wait;
        };
        if !waiting.iter().any(|id| id == message) {
            return Step::Wait;
        }
        let path = match result {
            Ok(path) => path,
            Err(error) => return Step::Refused(Refusal::Download(error)),
        };
        waiting.retain(|id| id != message);
        for (id, item) in &mut self.items {
            if id == message
                && let Resend::Media(media) = item
            {
                media.path = Some(path.clone());
            }
        }
        if waiting.is_empty() {
            self.send()
        } else {
            Step::Wait
        }
    }

    fn send(&mut self) -> Step {
        let to_chats: Vec<ChatId> = self.to_chats.iter().map(|(id, _)| id.clone()).collect();
        self.phase = Phase::Sending(to_chats.clone());
        Step::Send {
            to_chats,
            items: self.items.iter().map(|(_, item)| item.clone()).collect(),
        }
    }

    /// The destination account answered for one chat.
    pub fn sent(&mut self, chat: &str, outcome: Outcome) -> Step {
        let Phase::Sending(waiting) = &mut self.phase else {
            return Step::Wait;
        };
        let Some(at) = waiting.iter().position(|id| id == chat) else {
            return Step::Wait;
        };
        waiting.remove(at);
        let title = self
            .to_chats
            .iter()
            .find(|(id, _)| id == chat)
            .map(|(_, title)| title.clone())
            .unwrap_or_default();
        match outcome {
            Outcome::Sent => self.sent.push(title),
            Outcome::Skipped => {}
            Outcome::Failed(error) => self.failed.push((title, error)),
        }
        if !waiting.is_empty() {
            return Step::Wait;
        }
        Step::Finished {
            sent: std::mem::take(&mut self.sent),
            failed: std::mem::take(&mut self.failed),
        }
    }
}

/// The window's share of the feature: the account picked in the Forward
/// dialog and the jobs under way.
#[derive(Debug, Default)]
pub struct State {
    /// The account picked in the dialog, and the account on screen when it
    /// was picked; a pick made from another account means nothing.
    pub(crate) picked: Option<(AccountId, AccountId)>,
    pub(crate) jobs: Vec<Job>,
    pub(crate) next_job: u64,
    /// The account on screen while the dialog draws another account's chats.
    pub(crate) shown_from: Option<usize>,
}

/// The demo's Forward dialog with another account: `forward-account` picks
/// the second account (made by the `accounts` parts), and
/// `forward-account-blocked` forwards a poll, which disables its chip.
#[cfg(any(test, feature = "demo"))]
pub fn demo(app: &mut crate::app::App, part: &str) {
    if part == "forward-account-blocked" {
        let poll = app.conversations.iter().find_map(|(chat, conversation)| {
            conversation
                .messages
                .iter()
                .any(|message| matches!(message.content, Content::Poll { .. }))
                .then(|| chat.clone())
                .zip(conversation.messages.iter().find_map(|message| {
                    matches!(message.content, Content::Poll { .. }).then(|| message.id.clone())
                }))
        });
        if let Some((chat, message)) = poll {
            app.dialog = Some(crate::model::Dialog::Forward {
                chat,
                messages: vec![message],
            });
        }
        return;
    }
    if let (Some(source), Some(target)) = (app.accounts.get(app.active), app.accounts.get(1))
        && source.id != target.id
    {
        app.cross_forward.picked = Some((source.id.clone(), target.id.clone()));
        app.forward_recipients.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Media, Motion};

    fn account(id: &str) -> AccountId {
        AccountId(id.into())
    }

    fn media(path: Option<&str>) -> Media {
        Media {
            mime: "image/png".into(),
            size: 0,
            width: None,
            height: None,
            album: None,
            path: path.map(PathBuf::from),
            state: Default::default(),
        }
    }

    #[test]
    fn route_is_same_account_unless_another_linked_account_is_picked() {
        let accounts = [account("1"), account("2")];
        assert_eq!(route(&accounts, 0, None), Route::Same);
        assert_eq!(route(&accounts, 0, Some(&account("1"))), Route::Same);
        assert_eq!(route(&accounts, 0, Some(&account("2"))), Route::Cross(1));
        assert_eq!(route(&accounts, 1, Some(&account("1"))), Route::Cross(0));
        // An account removed meanwhile falls back to the upstream forward.
        assert_eq!(route(&accounts, 0, Some(&account("3"))), Route::Same);
    }

    #[test]
    fn text_and_location_are_sent_anew() {
        assert_eq!(
            resend_of(&Content::text("hello".to_owned())),
            Ok(Resend::Text {
                text: "hello".into()
            })
        );
        assert_eq!(
            resend_of(&Content::Location {
                latitude: -23.5,
                longitude: -46.6,
                name: Some("Office".into()),
                address: Some(" ".into()),
            }),
            Ok(Resend::Location {
                latitude: -23.5,
                longitude: -46.6,
                name: Some("Office".into()),
                address: None,
            })
        );
        assert_eq!(
            resend_of(&Content::text("  ".to_owned())),
            Err(Unsupported::Other)
        );
    }

    #[test]
    fn media_keeps_caption_type_and_name() {
        let Ok(Resend::Media(image)) = resend_of(&Content::Image {
            caption: Some("look".into()),
            media: media(Some("/cache/a.png")),
            motion: Some(Motion::default()),
        }) else {
            panic!("an image is sent anew");
        };
        assert_eq!(image.kind, MediaKind::Image);
        assert_eq!(image.caption.as_deref(), Some("look"));
        assert_eq!(image.mime, "image/png");
        assert_eq!(image.path, Some(PathBuf::from("/cache/a.png")));

        let Ok(Resend::Media(document)) = resend_of(&Content::Document {
            media: Media {
                mime: "application/pdf".into(),
                ..media(None)
            },
            file_name: "tax return.pdf".into(),
            caption: None,
            pages: Some(2),
        }) else {
            panic!("a document is sent anew");
        };
        assert_eq!(document.kind, MediaKind::Document);
        assert_eq!(document.file_name.as_deref(), Some("tax return.pdf"));
        assert_eq!(document.mime, "application/pdf");
        assert!(Resend::Media(document).needs_download());

        let Ok(Resend::Media(voice)) = resend_of(&Content::Audio {
            media: media(None),
            seconds: Some(3),
            voice_note: true,
            waveform: vec![1, 2, 3],
        }) else {
            panic!("a voice message is sent anew");
        };
        assert!(voice.voice_note);
        assert_eq!(voice.waveform, vec![1, 2, 3]);
        assert_eq!(voice.seconds, Some(3));

        let Ok(Resend::Media(gif)) = resend_of(&Content::Video {
            caption: None,
            media: media(None),
            seconds: None,
            gif: true,
            note: false,
        }) else {
            panic!("a video is sent anew");
        };
        assert_eq!(gif.kind, MediaKind::Video);
        assert!(gif.gif);
    }

    #[test]
    fn kinds_without_a_copy_are_named() {
        let poll = Content::Poll {
            question: "?".into(),
            options: vec!["a".into()],
            state: Default::default(),
        };
        assert_eq!(resend_of(&poll), Err(Unsupported::Poll));
        // Read from JSON rather than built by hand: upstream adds fields to
        // a sticker (`audio`, upstream #1168), and those default when absent.
        let sticker: Content = serde_json::from_value(serde_json::json!({
            "kind": "sticker",
            "media": media(None),
            "animated": true,
        }))
        .unwrap();
        assert_eq!(resend_of(&sticker), Err(Unsupported::Sticker));
        let once = Content::PhoneOnly {
            view_once: true,
            live_location: false,
            once: None,
        };
        assert_eq!(resend_of(&once), Err(Unsupported::ViewOnce));
        let live = Content::PhoneOnly {
            view_once: false,
            live_location: true,
            once: None,
        };
        assert_eq!(resend_of(&live), Err(Unsupported::LiveLocation));
        assert_eq!(resend_of(&Content::Revoked), Err(Unsupported::Other));
        assert_eq!(
            blockers([Unsupported::Poll, Unsupported::Sticker, Unsupported::Poll]),
            vec![Unsupported::Poll, Unsupported::Sticker]
        );
        assert!(!Unsupported::Poll.label(Locale::English).is_empty());
    }

    fn job() -> Job {
        Job::new(
            7,
            account("1"),
            account("2"),
            "a@s.whatsapp.net".into(),
            vec![
                ("x@s.whatsapp.net".into(), "Ada".into()),
                ("y@g.us".into(), "Team".into()),
            ],
        )
    }

    #[test]
    fn a_job_downloads_missing_media_then_sends_to_every_chat() {
        let mut job = job();
        let photo = resend_of(&Content::Image {
            caption: Some("look".into()),
            media: media(None),
            motion: None,
        });
        let step = job.exported(vec![
            ("m1".into(), Ok(Resend::Text { text: "hi".into() })),
            ("m2".into(), photo),
        ]);
        assert_eq!(step, Step::Download(vec!["m2".into()]));
        // Another message's answer, or one for the text, changes nothing.
        assert_eq!(job.downloaded("other", Ok("/x".into())), Step::Wait);
        let Step::Send { to_chats, items } = job.downloaded("m2", Ok("/cache/m2.png".into()))
        else {
            panic!("every file is here");
        };
        assert_eq!(to_chats.len(), 2);
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[1], Resend::Media(media)
            if media.path.as_deref() == Some(std::path::Path::new("/cache/m2.png"))));
        // A late download answer is ignored once sending.
        assert_eq!(job.downloaded("m2", Err("late".into())), Step::Wait);

        assert_eq!(job.sent("x@s.whatsapp.net", Outcome::Sent), Step::Wait);
        assert_eq!(job.sent("unknown", Outcome::Sent), Step::Wait);
        assert_eq!(
            job.sent("y@g.us", Outcome::Failed("read-only".into())),
            Step::Finished {
                sent: vec!["Ada".into()],
                failed: vec![("Team".into(), "read-only".into())],
            }
        );
    }

    #[test]
    fn a_job_with_everything_cached_sends_at_once() {
        let mut job = job();
        let step = job.exported(vec![(
            "m1".into(),
            Ok(Resend::Location {
                latitude: 1.0,
                longitude: 2.0,
                name: None,
                address: None,
            }),
        )]);
        assert!(matches!(step, Step::Send { .. }));
    }

    #[test]
    fn a_job_refuses_unsupported_kinds_and_failed_downloads() {
        let mut job = job();
        assert_eq!(
            job.exported(vec![
                ("m1".into(), Ok(Resend::Text { text: "hi".into() })),
                ("m2".into(), Err(Unsupported::Poll)),
            ]),
            Step::Refused(Refusal::Unsupported(vec![Unsupported::Poll]))
        );

        let mut job = self::job();
        assert_eq!(job.exported(Vec::new()), Step::Refused(Refusal::Empty));

        let mut job = self::job();
        let video = resend_of(&Content::Video {
            caption: None,
            media: media(None),
            seconds: None,
            gif: false,
            note: false,
        });
        job.exported(vec![("m1".into(), video)]);
        assert_eq!(
            job.downloaded("m1", Err("expired".into())),
            Step::Refused(Refusal::Download("expired".into()))
        );
    }
}
