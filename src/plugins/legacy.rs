//! What the features that were part of Parlo left behind, for the official
//! plugins that take their place: draft D3 in `docs/PLUGINS.md`.
//!
//! The names below are the ones each feature's branch wrote, and the only
//! place that knows them. A manifest cannot name any.
//!
//! 1. `snapshot`, at a start: a build without a feature writes the settings
//!    file without its keys, so they are copied before anything is saved. Until
//!    `DROPS` the file also keeps them, for whoever goes back.
//! 2. `archive::open`, at every open of an archive: the feature's triggers
//!    go, and the texts the tone guard held become held sends.
//! 3. `app` and `archive::adopt_chats`, once the plugin is on: the host
//!    writes the settings, and `legacy.read` hands the rest to the plugin.
//! 4. `archive::finish`: the plugin filed everything.
//!
//! Every step can be cut short at any point and done again. Until `DROPS`,
//! nothing old is deleted.
//!
//! Nothing here logs what it reads: it is the user's text, chats and keys.

pub(crate) mod app;
pub(crate) mod archive;
pub(crate) mod calls;
pub(crate) mod history;
pub(crate) mod jobs;
pub(crate) mod snapshot;
#[cfg(test)]
pub(crate) mod tests;
pub(crate) mod tools;

use std::collections::BTreeSet;
use std::sync::LazyLock;

use serde_json::{Value, json};

use super::data::Error;
use super::doors::Config;
use crate::llm_providers::Kind;

/// Whether what was taken over is deleted from where the feature kept it: only
/// in a build made with `PARLO_DROP_LEGACY` set, which is the release that
/// ships without the feature's branch. A candidate for it runs on a copy of a
/// profile, whose keyring is the real one's.
pub(crate) const DROPS: bool = option_env!("PARLO_DROP_LEGACY").is_some();

/// Whether the feature this official plugin takes the place of is still part of
/// this build. False for any other plugin.
///
/// It is while its keys are in the settings Parlo writes.
pub fn compiled_in(plugin: &str) -> bool {
    feature(plugin).is_some_and(Feature::is_compiled_in)
}

/// Copies the settings of the features that are no longer in this build, before
/// anything reads and then saves the settings files. On an error nothing may
/// save them, so Parlo must not start.
pub fn keep_settings(dirs: &crate::paths::AppDirs) -> std::io::Result<()> {
    snapshot::take(dirs).map_err(|error| {
        let why = format!(
            "The settings of features that are plugins now could not be copied, and starting would lose them ({error}). Check that the disk is not full and that no other program holds the settings files, then start again."
        );
        std::io::Error::new(error.kind(), why)
    })
}

/// Puts what those features had in a settings file back into what is about to
/// be saved there.
pub(crate) fn write_back(path: &std::path::Path, settings: &mut Value) {
    snapshot::write_back(path, settings);
}

/// Notes that a plugin filed what it could see of an account.
pub(crate) fn finish(
    connection: &rusqlite::Connection,
    plugin: &str,
    partly: bool,
) -> Result<(), Error> {
    match left_to(plugin) {
        Some(feature) => Ok(archive::finish(connection, feature, partly, DROPS)?),
        None => Ok(()),
    }
}

/// The feature a plugin takes over from, unless that is still here.
pub(crate) fn left_to(plugin: &str) -> Option<&'static Feature> {
    feature(plugin).filter(|feature| !feature.is_compiled_in())
}

fn feature(plugin: &str) -> Option<&'static Feature> {
    FEATURES.iter().find(|feature| feature.plugin == plugin)
}

/// The keys of the settings file this build writes.
static WRITTEN: LazyLock<BTreeSet<String>> =
    LazyLock::new(
        || match serde_json::to_value(crate::settings::Settings::default()) {
            Ok(Value::Object(settings)) => settings.into_iter().map(|(key, _)| key).collect(),
            _ => BTreeSet::new(),
        },
    );

/// One feature, as its branch kept it.
pub(crate) struct Feature {
    pub plugin: &'static str,
    pub name: &'static str,
    /// Its keys in `settings.json`.
    settings: &'static [&'static str],
    /// Its key in each account's.
    chats: Option<&'static str>,
    /// Those of `settings.json` in a profile that never used it.
    unused: fn() -> Value,
    /// Whether it did anything.
    is_on: fn(&Value) -> bool,
    /// The place of an old setting, the declared one that receives it, and how.
    app: &'static [(&'static str, &'static str, Turn)],
    /// Addresses it had of its own, before Settings > Providers.
    addresses: &'static [Address],
    /// What the value under `chats` says, by chat.
    of_chats: fn(&Value) -> Vec<Chosen>,
    /// Settings of chats that are rows of a table, by chat: the table, the
    /// column with the value, or none where the row itself says "on", and the
    /// declared setting.
    chat_tables: &'static [(&'static str, Option<&'static str>, &'static str)],
    /// Other tables whose rows are about a chat, by `chat`.
    chat_rows: &'static [&'static str],
    /// Those of them that go when the chat is cleared, and not only with it.
    chat_content: &'static [&'static str],
    /// Tables whose rows are about a message, by `chat` and the column named
    /// here.
    message_tables: &'static [(&'static str, &'static str)],
    /// Its texts waiting to be sent become held sends.
    held: bool,
    triggers: &'static [&'static str],
    /// Its entries in the OS keyring, for the release that deletes them.
    pub keys: &'static [&'static str],
    /// A key of `settings.json` of another feature that reads its tables.
    read_by: Option<&'static str>,
    /// The address at which it answered other programs.
    pub door: Option<Door>,
    pub items: &'static [Item],
}

/// A setting a chat had: the chat, the declared setting, the value.
pub(crate) type Chosen = (String, &'static str, Value);

#[derive(Clone, Copy)]
enum Turn {
    Same,
    /// 0.7 becomes 70.
    Percent,
    /// `block_and_rewrite` becomes `block-and-rewrite`.
    Dashes,
    /// A path becomes the folder in use.
    Folder,
    /// A number from 1 to 1000.
    Thousand,
    /// How many days, or null for no end, becomes one of the choices the
    /// history has.
    Retention,
    /// The same, for the number beside the choice `other`.
    OtherDays,
}

pub(crate) struct Door {
    /// The listener the plugin declares, and where its settings are.
    pub listener: &'static str,
    pub setting: &'static str,
    /// Whether it was on, and what the user had set.
    of: fn(&Value) -> (bool, Config),
    /// The entry of its token in the OS keyring.
    pub token: &'static str,
    /// It answered while an app lock was set.
    pub despite_lock: bool,
}

/// An address, a port and a switch of the settings as they are saved now.
fn door(on: &Value, address: &Value, port: &Value, needs_token: bool) -> (bool, Config) {
    let address = address
        .as_str()
        .and_then(|address| address.trim().parse().ok());
    let port = port.as_u64().and_then(|port| u16::try_from(port).ok());
    let usual = Config::default();
    let on = on == true;
    let config = Config {
        // One that nobody reached is not opened to the network now.
        address: address.filter(|_| on).unwrap_or(usual.address),
        port: port.filter(|port| *port >= 1024),
        without_token: !needs_token,
    };
    (on, config)
}

pub(crate) struct Address {
    /// The declared setting that names the provider.
    setting: &'static str,
    /// The address, `None` when the feature had none left of its own.
    of: fn(&Value) -> Option<String>,
    /// The keyring entry of its key, where the feature itself would have made
    /// a provider of it.
    key: Option<&'static str>,
    /// What that provider is called.
    name: &'static str,
}

/// Something `legacy.read` hands over.
pub(crate) struct Item {
    pub name: &'static str,
    pub rows: Rows,
}

pub(crate) enum Rows {
    /// Of `settings.json`: at most one.
    App(fn(&Value) -> Option<Value>),
    /// Of each account's archive: the table, and the query [`archive::page`]
    /// runs.
    Archive {
        table: &'static str,
        query: &'static str,
        row: fn(&str, &rusqlite::Row<'_>) -> rusqlite::Result<Value>,
        /// The files that go with a row, for those that have any.
        files: Option<fn(&rusqlite::Row<'_>) -> rusqlite::Result<history::Held>>,
    },
}

/// Where a feature with an address of its own sent everything when that was
/// left empty.
const OPENROUTER: &str = "https://openrouter.ai/api/v1";

pub(crate) const FEATURES: [Feature; 8] = [
    // `origin/feat/remote-transcription`: `src/settings.rs`, `src/archive.rs`,
    // `src/transcribe/migration.rs`.
    Feature {
        plugin: "parlo.remote-transcription",
        name: "Transcription",
        settings: &[
            "transcription_llm_provider",
            "transcription_model",
            "transcription_auto",
            "transcription_migration",
            "transcription_provider",
            "transcription_base_url",
        ],
        chats: None,
        unused: || {
            json!({
                "transcription_llm_provider": null,
                "transcription_model": "",
                "transcription_auto": false,
                "transcription_migration": {"legacy_key": false, "choose_provider": false},
            })
        },
        is_on: |old| !old["transcription_llm_provider"].is_null(),
        app: &[
            ("/transcription_llm_provider", "provider", Turn::Same),
            ("/transcription_model", "model", Turn::Same),
            ("/transcription_auto", "auto", Turn::Same),
        ],
        addresses: &[Address {
            setting: "provider",
            of: |old| {
                let usual = match old["transcription_provider"].as_str()? {
                    "openai" => Kind::OpenAi,
                    "grok" => Kind::Grok,
                    "gemini" => Kind::Gemini,
                    _ => return None,
                };
                let typed = old["transcription_base_url"].as_str().map(str::trim);
                let typed = typed.filter(|address| !address.is_empty());
                Some(typed.unwrap_or(usual.default_endpoint()).to_owned())
            },
            key: None,
            name: "Transcription",
        }],
        of_chats: |_| Vec::new(),
        chat_tables: &[("auto_transcribe_chats", None, "auto")],
        chat_rows: &[],
        chat_content: &[],
        message_tables: &[("transcriptions", "message")],
        held: false,
        triggers: &[],
        keys: &["transcription-api-key"],
        read_by: Some("external_tools"),
        door: None,
        items: &[Item {
            name: "transcription.messages",
            rows: Rows::Archive {
                table: "transcriptions",
                query: "SELECT t.rowid, m.chat, m.id, t.text, t.provider_kind, t.model
                     FROM transcriptions t JOIN messages m ON m.chat = {chat} AND m.id = t.message
                     WHERE t.rowid > ?1 ORDER BY t.rowid",
                row: |account, row| {
                    Ok(json!({
                        "message": message(account, row)?,
                        "text": row.get::<_, String>(3)?,
                        "provider": row.get::<_, String>(4)?,
                        "model": row.get::<_, String>(5)?,
                    }))
                },
                files: None,
            },
        }],
    },
    // `origin/feat/translation`: `src/translation.rs`,
    // `src/archive/translations.rs`, `src/translation/provider.rs`.
    Feature {
        plugin: "parlo.translation",
        name: "Translation",
        settings: &["translation"],
        chats: Some("translation_chats"),
        unused: || {
            json!({"translation": {
                "enabled": false, "provider": null, "classifier_model": "", "model": "",
                "my_language": "", "preview_before_send": true, "recent": [],
                "usage": {"calls": 0, "tokens": 0},
            }})
        },
        is_on: |old| old["translation"]["enabled"] == true,
        app: &[
            ("/translation/enabled", "enabled", Turn::Same),
            ("/translation/provider", "provider", Turn::Same),
            (
                "/translation/classifier_model",
                "classifier-model",
                Turn::Same,
            ),
            ("/translation/model", "model", Turn::Same),
            ("/translation/my_language", "my-language", Turn::Same),
            ("/translation/preview_before_send", "preview", Turn::Same),
        ],
        addresses: &[Address {
            setting: "provider",
            of: |old| Some(or_openrouter(old["translation"]["base_url"].as_str()?)),
            key: None,
            name: "Translation",
        }],
        of_chats: |chats| {
            let mut chosen = Vec::new();
            for (chat, languages) in chats.as_object().into_iter().flatten() {
                for (old, new) in [
                    ("contact", "contact-language"),
                    ("mine", "chat-language"),
                    ("on", "auto"),
                ] {
                    chosen.push((chat.clone(), new, languages[old].clone()));
                }
            }
            chosen
        },
        chat_tables: &[],
        chat_rows: &[],
        chat_content: &[],
        message_tables: &[("parlo_translations_v2", "message")],
        held: false,
        triggers: &["parlo_delete_translations_v2", "parlo_delete_translations"],
        keys: &["translation-api-key"],
        read_by: None,
        door: None,
        items: &[
            Item {
                name: "translation.usage",
                rows: Rows::App(|old| {
                    let usage = &old["translation"]["usage"];
                    usage.is_object().then(|| usage.clone())
                }),
            },
            Item {
                name: "translation.recent",
                rows: Rows::App(|old| {
                    let languages = old["translation"]["recent"].as_array()?;
                    (!languages.is_empty()).then(|| json!({ "languages": languages }))
                }),
            },
            Item {
                name: "translation.messages",
                rows: Rows::Archive {
                    table: "parlo_translations_v2",
                    // `created_at` is in seconds. An answer that replaced
                    // another kept its row, so the newest is not the last one.
                    query: "SELECT t.rowid, m.chat, m.id, t.target, t.source, t.text,
                            t.created_at * 1000,
                            t.text IS NOT NULL AND NOT EXISTS (
                                SELECT 1 FROM parlo_translations_v2 n
                                WHERE n.chat = t.chat AND n.message = t.message
                                AND n.text IS NOT NULL
                                AND (n.created_at, n.rowid) > (t.created_at, t.rowid))
                         FROM parlo_translations_v2 t
                         JOIN messages m ON m.chat = {chat} AND m.id = t.message
                         WHERE t.rowid > ?1 ORDER BY t.rowid",
                    row: |account, row| {
                        Ok(json!({
                            "message": message(account, row)?,
                            "target": row.get::<_, String>(3)?,
                            "source": row.get::<_, String>(4)?,
                            "text": row.get::<_, Option<String>>(5)?,
                            "at": row.get::<_, i64>(6)?,
                            "newest": row.get::<_, bool>(7)?,
                        }))
                    },
                    files: None,
                },
            },
            Item {
                name: "translation.chats",
                rows: Rows::Archive {
                    table: "plugin_settings",
                    query: "SELECT max(seq), chat FROM plugin_settings
                         WHERE plugin = 'parlo.translation' AND chat <> ''
                         GROUP BY chat HAVING max(seq) > ?1 ORDER BY 1",
                    row: |account, row| Ok(json!({ "chat": chat_ref(account, row)? })),
                    files: None,
                },
            },
        ],
    },
    // `origin/feat/tone-guard`: `src/tone_guard.rs`,
    // `src/archive/tone_guard.rs`, `src/tone_guard/legacy.rs`.
    Feature {
        plugin: "parlo.tone-guard",
        name: "Tone guard",
        settings: &["tone_guard"],
        chats: Some("tone_guard_chats"),
        unused: || {
            json!({"tone_guard": {
                "enabled": false, "all_chats": true, "provider": null, "classifier_model": "",
                "scenario": "", "compiled": null, "threshold": 0.7, "threshold_model": "",
                "mode": "block", "fail_open": false, "allow_send_anyway": false,
                "rewrite_provider": null, "rewrite_model": "", "rewrite_prompt": "",
                "preparation_model": "",
            }})
        },
        is_on: |old| old["tone_guard"]["enabled"] == true,
        app: &[
            ("/tone_guard/enabled", "enabled", Turn::Same),
            ("/tone_guard/all_chats", "guarded", Turn::Same),
            ("/tone_guard/provider", "provider", Turn::Same),
            (
                "/tone_guard/classifier_model",
                "classifier-model",
                Turn::Same,
            ),
            ("/tone_guard/scenario", "scenario", Turn::Same),
            ("/tone_guard/threshold", "threshold", Turn::Percent),
            ("/tone_guard/mode", "mode", Turn::Dashes),
            ("/tone_guard/fail_open", "fail-open", Turn::Same),
            (
                "/tone_guard/allow_send_anyway",
                "allow-send-anyway",
                Turn::Same,
            ),
            (
                "/tone_guard/rewrite_provider",
                "rewrite-provider",
                Turn::Same,
            ),
            ("/tone_guard/rewrite_model", "rewrite-model", Turn::Same),
            ("/tone_guard/rewrite_prompt", "rewrite-prompt", Turn::Same),
            (
                "/tone_guard/preparation_model",
                "preparation-model",
                Turn::Same,
            ),
        ],
        addresses: &[
            Address {
                setting: "provider",
                of: |old| Some(or_openrouter(old["tone_guard"]["base_url"].as_str()?)),
                key: Some("tone-guard-api-key"),
                name: "Tone guard",
            },
            Address {
                setting: "rewrite-provider",
                of: |old| {
                    let address = old["tone_guard"]["rewrite_base_url"].as_str()?.trim();
                    (!address.is_empty()).then(|| address.to_owned())
                },
                key: Some("tone-guard-rewrite-api-key"),
                name: "Tone guard (rewriting)",
            },
        ],
        of_chats: |chats| {
            let chats = chats.as_array().into_iter().flatten();
            chats
                .filter_map(|chat| Some((chat.as_str()?.to_owned(), "guarded", true.into())))
                .collect()
        },
        chat_tables: &[(
            "parlo_tone_guard_scenarios",
            Some("scenario"),
            "chat-scenario",
        )],
        chat_rows: &[],
        chat_content: &[],
        message_tables: &[],
        held: true,
        triggers: &[
            "parlo_tone_guard_chat_gone",
            "parlo_tone_guard_scenario_chat_gone",
        ],
        keys: &["tone-guard-api-key", "tone-guard-rewrite-api-key"],
        read_by: None,
        door: None,
        items: &[
            Item {
                name: "tone-guard.compiled",
                rows: Rows::App(|old| {
                    let guard = &old["tone_guard"];
                    let compiled = &guard["compiled"];
                    let model = guard["threshold_model"].as_str().unwrap_or_default();
                    (compiled.is_object() || !model.is_empty())
                        .then(|| json!({ "compiled": compiled, "threshold-model": model }))
                }),
            },
            Item {
                // Each chat with a scenario of its own, also one whose
                // questions were not made yet.
                name: "tone-guard.compiled-chats",
                rows: Rows::Archive {
                    table: "parlo_tone_guard_scenarios",
                    query: "SELECT t.rowid, c.id, t.compiled FROM parlo_tone_guard_scenarios t
                         JOIN chats c ON c.id = {chat}
                         WHERE t.rowid > ?1 ORDER BY t.rowid",
                    row: |account, row| {
                        // What does not read is compiled again.
                        let compiled: Option<String> = row.get(2)?;
                        let compiled: Value = compiled
                            .and_then(|compiled| serde_json::from_str(&compiled).ok())
                            .unwrap_or_default();
                        Ok(json!({ "chat": chat_ref(account, row)?, "compiled": compiled }))
                    },
                    files: None,
                },
            },
        ],
    },
    // `origin/feat/message-history`: `src/message_history.rs`,
    // `src/archive/message_history.rs`.
    Feature {
        plugin: history::PLUGIN,
        name: "Message history",
        settings: &["message_history", "message_history_days"],
        chats: None,
        unused: || json!({"message_history": false, "message_history_days": 30}),
        is_on: |old| old["message_history"] == true,
        app: &[
            ("/message_history", "enabled", Turn::Same),
            ("/message_history_days", "retention", Turn::Retention),
            ("/message_history_days", "days", Turn::OtherDays),
        ],
        addresses: &[],
        of_chats: |_| Vec::new(),
        chat_tables: &[],
        chat_rows: &[],
        chat_content: &[],
        message_tables: &[(history::VERSIONS, "id")],
        held: false,
        triggers: &[
            "message_history_edit",
            "message_history_revoke",
            "message_history_follow",
        ],
        keys: &[],
        read_by: None,
        door: None,
        items: &[Item {
            name: "message-history.versions",
            rows: Rows::Archive {
                table: history::VERSIONS,
                // The triggers added a row for each version as it came, so
                // the order of the rows is that of the times.
                query: "SELECT t.rowid, m.chat, m.id, t.number, t.kind, t.content, t.at * 1000,
                        t.thumbnail
                     FROM message_revisions t JOIN messages m ON m.chat = {chat} AND m.id = t.id
                     WHERE t.rowid > ?1 ORDER BY t.rowid",
                row: history::version,
                files: Some(history::held),
            },
        }],
    },
    // `origin/feat/external-tools`: `src/external_tools.rs`,
    // `src/tool_mentions.rs`, `src/archive/tool_notes.rs`.
    Feature {
        plugin: tools::PLUGIN,
        name: "External tools",
        settings: &["external_tools", "tool_mentions"],
        chats: None,
        unused: || json!({"external_tools": [], "tool_mentions": false}),
        is_on: |old| {
            let tools = old["external_tools"].as_array();
            tools.is_some_and(|tools| !tools.is_empty())
        },
        // The list itself is moved by `tools`.
        app: &[("/tool_mentions", "mentions", Turn::Same)],
        addresses: &[],
        of_chats: |_| Vec::new(),
        chat_tables: &[],
        chat_rows: &[tools::TOOLS, tools::CHATS, tools::ORCA, tools::NOTES],
        chat_content: &[tools::ORCA, tools::NOTES],
        message_tables: &[],
        held: false,
        triggers: &[],
        keys: &[],
        read_by: None,
        door: None,
        items: &[
            Item {
                name: "external-tools.chats",
                rows: Rows::Archive {
                    table: "plugin_settings",
                    query: "SELECT max(seq), chat FROM plugin_settings
                         WHERE plugin = 'parlo.external-tools' AND key = 'allowed' AND chat <> ''
                         GROUP BY chat HAVING max(seq) > ?1 ORDER BY 1",
                    row: |account, row| Ok(json!({ "chat": chat_ref(account, row)? })),
                    files: None,
                },
            },
            Item {
                name: "external-tools.orca-chats",
                rows: Rows::Archive {
                    table: tools::ORCA,
                    query: "SELECT t.rowid, c.id, t.bot, t.orca_chat FROM tool_orca_chats t
                         JOIN chats c ON c.id = {chat}
                         WHERE t.rowid > ?1 ORDER BY t.rowid",
                    row: |account, row| {
                        Ok(json!({
                            "chat": chat_ref(account, row)?,
                            "bot": row.get::<_, String>(2)?,
                            "orca-chat": row.get::<_, String>(3)?,
                        }))
                    },
                    files: None,
                },
            },
            Item {
                name: "external-tools.notes",
                rows: Rows::Archive {
                    table: tools::NOTES,
                    query: "SELECT t.rowid, c.id, t.body FROM tool_notes t
                         JOIN chats c ON c.id = {chat}
                         WHERE t.rowid > ?1 ORDER BY t.rowid",
                    row: tools::note,
                    files: None,
                },
            },
        ],
    },
    // `origin/feat/call-transcription`: `src/call_transcription.rs`,
    // `src/archive/call_transcriptions.rs`.
    Feature {
        plugin: calls::PLUGIN,
        name: "Call transcription",
        settings: &["call_transcription"],
        chats: None,
        unused: || {
            json!({"call_transcription": {
                "enabled": false, "transcribe": false, "folder": null, "model": "",
                "channels": "mono",
            }})
        },
        is_on: |old| old["call_transcription"]["enabled"] == true,
        app: &[
            ("/call_transcription/enabled", "enabled", Turn::Same),
            ("/call_transcription/transcribe", "transcribe", Turn::Same),
            ("/call_transcription/folder", "folder", Turn::Folder),
            ("/call_transcription/llm_provider", "provider", Turn::Same),
            ("/call_transcription/model", "model", Turn::Same),
            ("/call_transcription/channels", "channels", Turn::Same),
        ],
        addresses: &[Address {
            setting: "provider",
            of: |old| {
                let old = &old["call_transcription"];
                let usual = match old["provider"].as_str()? {
                    "openai" => Kind::OpenAi,
                    "grok" => Kind::Grok,
                    "gemini" => Kind::Gemini,
                    _ => return None,
                };
                let typed = old["base_url"].as_str().map(str::trim);
                let typed = typed.filter(|address| !address.is_empty());
                Some(typed.unwrap_or(usual.default_endpoint()).to_owned())
            },
            key: None,
            name: "Call transcription",
        }],
        of_chats: |_| Vec::new(),
        chat_tables: &[],
        chat_rows: &[calls::TABLE],
        chat_content: &[calls::TABLE],
        message_tables: &[],
        held: false,
        triggers: &[],
        keys: &[],
        read_by: None,
        door: None,
        items: &[Item {
            name: "call-transcription.calls",
            rows: Rows::Archive {
                table: calls::TABLE,
                query:
                    "SELECT t.rowid, c.id, t.call_id, t.began * 1000, t.from_me, t.state, t.text,
                        t.error, t.audio
                     FROM call_transcriptions t JOIN chats c ON c.id = {chat}
                     WHERE t.rowid > ?1 ORDER BY t.rowid",
                row: calls::call,
                files: None,
            },
        }],
    },
    // `origin/feat/http-api`: `src/http_api.rs`, `src/archive/http_queue.rs`,
    // `src/archive/http_pacing.rs`.
    Feature {
        plugin: jobs::PLUGIN,
        name: "HTTP API",
        settings: &[
            "http_api",
            "http_api_address",
            "http_api_port",
            "http_api_queue_limit",
            "http_api_pacing",
        ],
        chats: None,
        unused: || {
            json!({
                "http_api": false, "http_api_address": "127.0.0.1", "http_api_port": 8765,
                "http_api_queue_limit": 500, "http_api_pacing": send_pacing::Config::default(),
            })
        },
        is_on: |old| old["http_api"] == true,
        app: &[("/http_api_queue_limit", "queue-limit", Turn::Thousand)],
        addresses: &[],
        of_chats: |_| Vec::new(),
        chat_tables: &[],
        chat_rows: &[],
        chat_content: &[],
        message_tables: &[],
        held: false,
        triggers: &[],
        keys: &["http-api-token"],
        read_by: None,
        door: Some(Door {
            listener: "api",
            setting: "@listener/api",
            of: |old| {
                let [on, address, port] = ["http_api", "http_api_address", "http_api_port"];
                door(&old[on], &old[address], &old[port], true)
            },
            token: "http-api-token",
            despite_lock: true,
        }),
        items: &[Item {
            name: jobs::ITEM,
            rows: Rows::Archive {
                table: jobs::TABLE,
                query: "SELECT t.seq, {chat}, t.id, t.kind, t.idempotency_key, t.created_at
                     FROM http_api_jobs t WHERE t.seq > ?1 ORDER BY t.seq",
                row: jobs::job,
                files: None,
            },
        }],
    },
    // `origin/feat/mcp`: `src/mcp.rs`, `src/mcp/host.rs`, `src/mcp/token.rs`.
    Feature {
        plugin: "parlo.mcp",
        name: "MCP server",
        settings: &[
            "mcp_server",
            "mcp_allow_write",
            "mcp_address",
            "mcp_port",
            "mcp_require_token",
        ],
        chats: None,
        unused: || {
            json!({
                "mcp_server": false, "mcp_allow_write": false, "mcp_address": "127.0.0.1",
                "mcp_port": 8766, "mcp_require_token": true,
            })
        },
        is_on: |old| old["mcp_server"] == true,
        app: &[("/mcp_allow_write", "allow-write", Turn::Same)],
        addresses: &[],
        of_chats: |_| Vec::new(),
        chat_tables: &[],
        chat_rows: &[],
        chat_content: &[],
        message_tables: &[],
        held: false,
        triggers: &[],
        keys: &["mcp-token"],
        read_by: None,
        door: Some(Door {
            listener: "mcp",
            setting: "@listener/mcp",
            of: |old| {
                let token = old["mcp_require_token"] != false;
                door(
                    &old["mcp_server"],
                    &old["mcp_address"],
                    &old["mcp_port"],
                    token,
                )
            },
            token: "mcp-token",
            despite_lock: false,
        }),
        items: &[],
    },
];

/// The chat of a row whose second column names it.
fn chat_ref(account: &str, row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({ "account": account, "chat": row.get::<_, String>(1)? }))
}

/// The message of a row whose second and third columns name it.
fn message(account: &str, row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let (chat, id): (String, String) = (row.get(1)?, row.get(2)?);
    Ok(json!({ "account": account, "chat": chat, "id": id }))
}

fn or_openrouter(address: &str) -> String {
    match address.trim() {
        "" => OPENROUTER.to_owned(),
        address => address.to_owned(),
    }
}

impl Feature {
    fn is_compiled_in(&self) -> bool {
        self.settings.iter().any(|key| WRITTEN.contains(*key))
    }

    /// Whether what it wrote says no more than a profile that never used it.
    fn is_untouched(&self, old: &Value) -> bool {
        fn within(old: &Value, unused: &Value) -> bool {
            match (old, unused) {
                (Value::Object(old), Value::Object(unused)) => old
                    .iter()
                    .all(|(key, old)| unused.get(key).is_some_and(|unused| within(old, unused))),
                _ => old == unused,
            }
        }
        within(old, &(self.unused)())
    }

    pub fn item(&self, name: &str) -> Option<&'static Item> {
        self.items.iter().find(|item| item.name == name)
    }

    /// Its tables, whatever they hold.
    fn tables(&self) -> impl Iterator<Item = &'static str> {
        let held = self.held.then_some(archive::HELD);
        self.message_tables
            .iter()
            .map(|(table, _)| *table)
            .chain(self.by_chat())
            .chain(held)
    }

    /// Those that go with a chat.
    fn by_chat(&self) -> impl Iterator<Item = &'static str> {
        let settings = self.chat_tables.iter().map(|(table, ..)| *table);
        settings.chain(self.chat_rows.iter().copied())
    }
}

impl Item {
    pub fn is_app(&self) -> bool {
        matches!(self.rows, Rows::App(_))
    }

    /// Its row, if it is one of `settings.json`.
    pub fn of_app(&self, old: &Value) -> Option<Value> {
        match self.rows {
            Rows::App(row) => row(old),
            Rows::Archive { .. } => None,
        }
    }
}

impl Turn {
    /// None for what is not such a value: the default stands.
    fn turn(self, old: &Value) -> Option<Value> {
        match self {
            Self::Same => Some(old.clone()),
            Self::Percent => {
                let part = old.as_f64().filter(|part| part.is_finite())?;
                Some(((part * 100.0).round() as i64).clamp(50, 99).into())
            }
            Self::Dashes => Some(old.as_str()?.replace('_', "-").into()),
            Self::Folder => Some(json!({ "now": old.as_str().filter(|path| !path.is_empty())? })),
            Self::Thousand => Some(old.as_u64()?.clamp(1, 1000).into()),
            Self::Retention => Some(match old {
                Value::Null => "never".into(),
                old => match old.as_u64()? {
                    days @ (7 | 30 | 90) => days.to_string().into(),
                    _ => "other".into(),
                },
            }),
            Self::OtherDays => {
                let days = old.as_u64()?;
                Some(days.clamp(1, 36_500).into())
            }
        }
    }
}
