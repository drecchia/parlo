//! ZapFast internals exposed for diagnostics and tests.

// Parlo (fork): the tone guard, apart from the sorted list below so that
// features adding a module there never conflict.
pub mod tone_guard;

pub mod a11y;
pub mod account;
pub mod animation;
pub mod announcer;
pub mod app;
pub mod app_lock;
#[cfg(target_os = "linux")]
pub mod appearance;
pub mod archive;
pub mod audio;
pub mod autostart;
pub mod backdrop;
pub mod backend;
pub mod bidi;
pub mod blocking;
pub mod bounded_image;
pub mod brand;
pub mod call_audio;
pub mod call_diag;
pub mod call_tones;
// Parlo (fork): recording and transcribing calls.
pub mod call_transcription;
pub mod calls;
pub mod camera;
pub mod caret;
#[cfg(target_os = "linux")]
pub mod clipboard;
// parlo: cross-account forward
pub mod cross_forward;
#[cfg(any(test, feature = "demo"))]
pub mod demo;
pub mod diagnostics;
pub mod downloaded;
pub mod emoji;
pub mod external_tools;
pub mod geo;
pub mod group_admin;
pub mod http_api;
pub mod i18n;
pub mod image_cache;
pub mod image_preview;
pub mod ime;
pub mod keep_awake;
// Parlo (fork): the text calls of the fork's own screens.
pub mod fork_text;
// Parlo (fork): the language model providers in Settings.
pub mod llm_providers;
pub mod lottie;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod markup;
pub mod mcp;
pub mod media_pause;
pub mod mentions;
pub mod message_history;
pub mod model;
pub mod motion;
pub mod nav;
pub mod new_group;
pub mod notify;
pub mod opener;
pub mod paths;
pub mod privacy;
pub mod proxy;
pub mod qr;
pub mod safety;
pub mod settings;
pub mod single_instance;
pub mod sounds;
pub mod sticker_meta;
pub mod sticker_search;
pub mod target;
pub mod theme;
pub mod timestretch;
pub mod tls;
pub mod transcribe;
pub mod transcript;
pub mod transport;
// Parlo (fork): translating messages.
pub mod translation;
pub mod ui;
pub mod updates;
pub mod util;
pub mod video;
pub mod video_rate;
pub mod voice;
pub mod wallpaper;

// Fork: kept apart from the sorted list above, so features that add a module
// beside it never conflict with this line.
pub mod tool_mentions;
