//! A message's preparation time, drawn once when it becomes the head.

use crate::text::{self, Context};
use crate::{Config, Pacer, Random, ms};

/// The account's stable speed factor, per mille. Drawn once per account and
/// stored by the host; a later configuration clamps it, never redraws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile(u32);

impl Profile {
    /// Draws a new account's profile in `profile_min..=profile_max`.
    pub fn draw<R: Random + ?Sized>(config: &Config, rng: &mut R) -> Self {
        Self(rng.between(config.profile_min, config.profile_max))
    }

    /// A profile the host stored.
    pub fn from_permille(permille: u32) -> Self {
        Self(permille)
    }

    pub fn permille(self) -> u32 {
        self.0
    }
}

/// What is being sent. Only text and captions are typed; a file is ready
/// and costs its kind's preparation, never its length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outgoing<'a> {
    Text(&'a str),
    Photo {
        caption: Option<&'a str>,
    },
    Video {
        caption: Option<&'a str>,
    },
    /// An audio file.
    Audio,
    /// A recorded voice message, sent as a file.
    Voice,
}

/// A message about to start preparing.
#[derive(Clone, Copy, Debug)]
pub struct Draft<'a> {
    pub message: Outgoing<'a>,
    /// What arrived in its chat since the last preparation read it.
    pub context: &'a Context,
    /// The chat has no history at all: no message and no earlier send.
    pub new_chat: bool,
}

/// The modelled durations, in milliseconds, after the profile and the
/// message's variation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Components {
    pub read: u64,
    pub think: u64,
    pub reflect: u64,
    pub typing: u64,
    pub correct: u64,
    pub media: u64,
}

impl Components {
    pub fn sum(&self) -> u64 {
        [
            self.read,
            self.think,
            self.reflect,
            self.typing,
            self.correct,
            self.media,
        ]
        .into_iter()
        .fold(0, u64::saturating_add)
    }
}

/// A message's preparation, made once and stored by the host with the
/// message. Everything [`Pacer::schedule`] needs from the message is here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Plan {
    /// When the preparation started.
    pub started_at: i64,
    /// `started_at` plus the components, capped at `max_prepare_ms`: when it
    /// would end with no rest in between. [`Pacer::prepared_at`] gives the
    /// end with the account's rest.
    pub ready_at: i64,
    pub components: Components,
    /// The profile and the variation applied, per mille.
    pub profile: u32,
    pub variation: u32,
    /// Added to the account interval, and to the end of a rest.
    pub jitter_ms: u64,
    /// The components added up to more than `max_prepare_ms`.
    pub capped: bool,
    pub new_chat: bool,
    /// Context words charged (after `read_max_words`), and messages read.
    pub read_words: u64,
    pub read_messages: u32,
    /// The work counted from here on, and the work done before
    /// ([`Pacer::checkpoint`]): `started_at` and 0 until a checkpoint.
    pub resumed_at: i64,
    pub done_ms: u64,
}

impl Plan {
    /// The preparation's whole work: its length with no rest in between.
    pub fn work_ms(&self) -> u64 {
        u64::try_from(self.ready_at.saturating_sub(self.started_at)).unwrap_or(0)
    }

    /// The work left after the last checkpoint.
    pub fn remaining_ms(&self) -> u64 {
        self.work_ms().saturating_sub(self.done_ms)
    }
}

impl Pacer {
    /// Plans the preparation of `draft` from `start` ([`Pacer::start_at`]).
    /// Draws the message's variation and then its jitter: twice from `rng`,
    /// and never again for this message.
    pub fn plan<R: Random + ?Sized>(
        &self,
        start: i64,
        draft: &Draft<'_>,
        profile: Profile,
        rng: &mut R,
    ) -> Plan {
        let config = &self.config;
        let profile = profile.0.clamp(config.profile_min, config.profile_max);
        let variation = rng.between(config.variation_min, config.variation_max);
        let jitter_ms = u64::from(rng.between(
            0,
            u32::try_from(config.account_jitter_ms).unwrap_or(u32::MAX),
        ));

        let (typed, media) = match draft.message {
            Outgoing::Text(text) => (Some(text), 0),
            Outgoing::Photo { caption } => (caption, config.photo_prepare_ms),
            Outgoing::Video { caption } => (caption, config.video_prepare_ms),
            Outgoing::Audio => (None, config.audio_prepare_ms),
            Outgoing::Voice => (None, config.voice_prepare_ms),
        };
        let typed = typed.unwrap_or_default();
        let (graphemes, words) = (text::graphemes(typed), text::words(typed));
        let read_words = draft.context.words().min(u64::from(config.read_max_words));
        let reading = u64::from(config.reading_wpm);

        let base = Components {
            read: 60_000u64.saturating_mul(read_words).div_ceil(reading),
            think: config.think_ms,
            reflect: config.reflect_max_ms.min(
                config
                    .reflect_ms_per_word
                    .saturating_mul(words.saturating_sub(u64::from(config.reflect_free_words))),
            ),
            typing: 12_000u64
                .saturating_mul(graphemes)
                .div_ceil(u64::from(config.typing_wpm)),
            correct: if graphemes == 0 {
                0
            } else {
                config
                    .correct_fixed_ms
                    .saturating_add(60_000u64.saturating_mul(words).div_ceil(reading))
            },
            media,
        };
        let factor = u64::from(profile) * u64::from(variation);
        let scale = |base: u64| base.saturating_mul(factor).div_ceil(1_000_000);
        let components = Components {
            read: scale(base.read),
            think: scale(base.think),
            reflect: scale(base.reflect),
            typing: scale(base.typing),
            correct: scale(base.correct),
            media: scale(base.media),
        };
        let sum = components.sum();
        Plan {
            started_at: start,
            ready_at: start.saturating_add(ms(sum.min(config.max_prepare_ms))),
            components,
            profile,
            variation,
            jitter_ms,
            capped: sum > config.max_prepare_ms,
            new_chat: draft.new_chat,
            read_words,
            read_messages: draft.context.messages(),
            resumed_at: start,
            done_ms: 0,
        }
    }
}
