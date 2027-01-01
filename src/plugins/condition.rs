//! The one condition grammar, and the one rule for which value of a setting
//! counts.

use serde_json::Value;

use super::manifest::{Setting, SettingScope, Waits};
use super::types::{ChatKind, When};

/// What a condition is asked about. A fact that is not known, such as the
/// message of a chat's menu, makes a condition on it fail.
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts<'a> {
    /// A message kind as the manifest writes it, see [`super::content::kind`].
    pub kind: Option<&'a str>,
    pub from_me: Option<bool>,
    pub chat_kind: Option<ChatKind>,
    /// Whether the text or caption has more than spaces.
    pub has_text: Option<bool>,
    /// Whether the text names one of the plugin's own, see
    /// [`super::mention`].
    pub mention: Option<bool>,
}

/// Whether every condition present holds. `setting` answers whether the named
/// setting [`is_on`] here; it is asked last, and only when it matters.
pub fn holds(when: &When, facts: &Facts<'_>, setting: impl FnOnce(&str) -> bool) -> bool {
    when.kinds.as_ref().is_none_or(|kinds| {
        facts
            .kind
            .is_some_and(|kind| kinds.iter().any(|k| k == kind))
    }) && when
        .from_me
        .is_none_or(|from_me| facts.from_me == Some(from_me))
        && when
            .has_text
            .is_none_or(|has_text| facts.has_text == Some(has_text))
        && when
            .mention
            .is_none_or(|mention| facts.mention == Some(mention))
        && in_chat_kinds(when, facts.chat_kind)
        && when.setting.as_deref().is_none_or(setting)
}

fn in_chat_kinds(when: &When, kind: Option<ChatKind>) -> bool {
    when.chat_kinds
        .as_ref()
        .is_none_or(|kinds| kind.is_some_and(|kind| kinds.contains(&kind)))
}

/// What is saved of one setting, for the app and for the chat asked about.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stored<'a> {
    pub app: Option<&'a Value>,
    pub chat: Option<&'a Value>,
}

/// The value that counts; none when there is none. A setting's scope decides
/// whose value is looked at, since an update can leave behind one that no
/// control shows any more. A saved value that is empty, or not of the setting's
/// type, counts as not saved.
pub fn effective<'a>(setting: &'a Setting, stored: Stored<'a>) -> Option<&'a Value> {
    let usable = |value: &&Value| setting.takes(value);
    let app = stored.app.filter(usable);
    let chat = stored.chat.filter(usable);
    let default = Some(&setting.default).filter(usable);
    match setting.scope {
        SettingScope::App => app.or(default),
        SettingScope::Chat => chat.or(default),
        SettingScope::AppOverChat if overridden(setting, stored.app) => app.or(default),
        SettingScope::AppOverChat => chat.or(app).or(default),
    }
}

/// Whether the app's value decides for every chat, so that a chat's own
/// control shows on and is locked.
pub fn overridden(setting: &Setting, app: Option<&Value>) -> bool {
    setting.scope == SettingScope::AppOverChat
        && app
            .and_then(Value::as_bool)
            .or(setting.default.as_bool())
            .unwrap_or(false)
}

/// Where a setting is asked about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// The app's settings page.
    App,
    /// A chat, of this kind if it is known.
    Chat(Option<ChatKind>),
}

/// Whether a condition on this setting holds: it has a control here, that
/// control is not disabled, and it is a switch that is on or has a value.
/// `stored` gives what is saved under a key.
pub fn is_on<'a>(
    settings: &[Setting],
    key: &str,
    at: At,
    stored: &dyn Fn(&str) -> Stored<'a>,
) -> bool {
    let Some(setting) = settings.iter().find(|setting| setting.key == key) else {
        return false;
    };
    let mut saved = stored(key);
    if at == At::App {
        saved.chat = None;
    }
    is_shown(setting, at)
        && effective(setting, saved).is_some_and(is_set)
        && is_enabled(settings, setting, at, stored)
}

/// Whether the setting has a control here.
pub fn is_shown(setting: &Setting, at: At) -> bool {
    match at {
        At::App => setting.scope != SettingScope::Chat,
        At::Chat(kind) => setting.scope == SettingScope::App || in_chat_kinds(&setting.when, kind),
    }
}

/// Whether what the setting waits for (`enabled-when`) is on. While it is not,
/// the control is disabled and the setting counts as off.
pub fn is_enabled<'a>(
    settings: &[Setting],
    setting: &Setting,
    at: At,
    stored: &dyn Fn(&str) -> Stored<'a>,
) -> bool {
    setting
        .enabled_when
        .as_ref()
        .is_none_or(|waits| has_come(settings, setting, waits, at, stored))
}

/// Whether the setting is drawn here: it has a control, and what it is shown
/// for (`shown-when`) holds. One that is not keeps its value, which counts.
pub fn is_drawn<'a>(
    settings: &[Setting],
    setting: &Setting,
    at: At,
    stored: &dyn Fn(&str) -> Stored<'a>,
) -> bool {
    is_shown(setting, at)
        && setting
            .shown_when
            .as_ref()
            .is_none_or(|waits| has_come(settings, setting, waits, at, stored))
}

/// Whether what `setting` waits for has come.
fn has_come<'a>(
    settings: &[Setting],
    setting: &Setting,
    waits: &Waits,
    at: At,
    stored: &dyn Fn(&str) -> Stored<'a>,
) -> bool {
    // A setting of the app is the same in every chat, so what it waits for is
    // asked about the app too.
    let at = match setting.scope {
        SettingScope::App => At::App,
        SettingScope::Chat | SettingScope::AppOverChat => at,
    };
    let Some(is) = &waits.is else {
        return is_on(settings, &waits.key, at, stored);
    };
    let Some(other) = settings.iter().find(|other| other.key == waits.key) else {
        return false;
    };
    let mut saved = stored(&waits.key);
    if at == At::App {
        saved.chat = None;
    }
    is_shown(other, at)
        && effective(other, saved).and_then(Value::as_str) == Some(is)
        && is_enabled(settings, other, at, stored)
}

/// A setting and those it waits for in turn, each with the value it has to
/// have when that is more than on. The manifest has no circle of them.
fn chain<'a>(
    settings: &'a [Setting],
    key: &str,
) -> impl Iterator<Item = (&'a Setting, Option<&'a str>)> {
    let named = |key: &str| settings.iter().find(|setting| setting.key == key);
    let first = named(key).map(|setting| (setting, None));
    std::iter::successors(first, move |(setting, _)| {
        let waits = setting.enabled_when.as_ref()?;
        let next = settings.iter().find(|setting| setting.key == waits.key)?;
        Some((next, waits.is.as_deref()))
    })
}

fn is_met(setting: &Setting, is: Option<&str>, saved: Stored<'_>) -> bool {
    let value = effective(setting, saved);
    match is {
        Some(is) => value.and_then(Value::as_str) == Some(is),
        None => value.is_some_and(is_set),
    }
}

/// Whether a setting may be on in a chat for all that is known. `unknown` says
/// whether what is saved of one is not all there is; one that is known to be
/// off settles it.
pub fn may_be_on<'a>(
    settings: &[Setting],
    key: &str,
    stored: &dyn Fn(&str) -> Stored<'a>,
    unknown: impl Fn(&Setting, Stored<'_>) -> bool,
) -> bool {
    let mut chain = chain(settings, key).peekable();
    chain.peek().is_some()
        && chain.all(|(setting, is)| {
            let saved = stored(&setting.key);
            unknown(setting, saved) || is_met(setting, is, saved)
        })
}

/// The setting to turn on first for this one to be on.
pub fn to_turn_on<'a, 's>(
    settings: &'s [Setting],
    key: &str,
    stored: &dyn Fn(&str) -> Stored<'a>,
) -> Option<&'s Setting> {
    chain(settings, key)
        .filter(|(setting, is)| !is_met(setting, *is, stored(&setting.key)))
        .last()
        .map(|(setting, _)| setting)
}

/// Whether the setting is on before the user touches it.
pub fn starts_on(setting: &Setting) -> bool {
    effective(setting, Stored::default()).is_some_and(is_set)
}

fn is_set(value: &Value) -> bool {
    value.as_bool().unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::super::manifest::{Choice, SettingType};
    use super::*;
    use serde_json::json;

    fn setting(key: &str, kind: SettingType, scope: SettingScope) -> Setting {
        Setting {
            key: key.into(),
            label: "Label".into(),
            description: None,
            kind,
            default: match kind {
                SettingType::Bool => json!(false),
                _ => Value::Null,
            },
            scope,
            when: When::default(),
            enabled_when: None,
            shown_when: None,
            fields: Vec::new(),
            max: None,
            from: None,
            empty: None,
            unusable: None,
            choices: Vec::new(),
            range: None,
            placeholder: None,
            hidden: false,
            multiple: false,
            env: None,
        }
    }

    fn switch(scope: SettingScope) -> Setting {
        setting("auto", SettingType::Bool, scope)
    }

    /// Whether a lone setting is on in a direct chat.
    fn on(setting: &Setting, app: Option<Value>, chat: Option<Value>) -> bool {
        is_on(
            std::slice::from_ref(setting),
            &setting.key,
            At::Chat(Some(ChatKind::Direct)),
            &|_| Stored {
                app: app.as_ref(),
                chat: chat.as_ref(),
            },
        )
    }

    #[test]
    fn every_condition_present_must_hold() {
        let when = When {
            setting: Some("auto".into()),
            kinds: Some(vec!["audio".into(), "video".into()]),
            from_me: Some(false),
            chat_kinds: Some(vec![ChatKind::Direct]),
            has_text: Some(true),
            mention: None,
        };
        let facts = Facts {
            kind: Some("audio"),
            from_me: Some(false),
            chat_kind: Some(ChatKind::Direct),
            has_text: Some(true),
            mention: None,
        };
        let on = |key: &str| key == "auto";
        assert!(holds(&when, &facts, on));
        assert!(!holds(&when, &facts, |_| false));
        for other in [
            Facts {
                kind: Some("text"),
                ..facts
            },
            Facts {
                kind: None,
                ..facts
            },
            Facts {
                from_me: Some(true),
                ..facts
            },
            Facts {
                chat_kind: Some(ChatKind::Group),
                ..facts
            },
            Facts {
                has_text: Some(false),
                ..facts
            },
            Facts::default(),
        ] {
            assert!(!holds(&when, &other, on), "{other:?}");
        }
        assert!(holds(&When::default(), &Facts::default(), |_| false));
    }

    #[test]
    fn the_app_switch_decides_for_every_chat_only_while_it_is_on() {
        let auto = switch(SettingScope::AppOverChat);
        let (yes, no) = (Some(json!(true)), Some(json!(false)));
        assert!(on(&auto, yes.clone(), no.clone()));
        assert!(on(&auto, no.clone(), yes.clone()));
        assert!(!on(&auto, no.clone(), no.clone()));
        assert!(!on(&auto, no.clone(), None));
        assert!(overridden(&auto, yes.as_ref()));
        assert!(!overridden(&auto, None));

        let on_from_the_start = Setting {
            default: json!(true),
            ..auto
        };
        assert!(on(&on_from_the_start, None, no.clone()));
        assert!(!on(&on_from_the_start, no, None));
    }

    /// An update can change the scope and leave the other value behind.
    #[test]
    fn only_the_value_its_scope_shows_counts() {
        let (yes, no) = (Some(json!(true)), Some(json!(false)));
        let app = switch(SettingScope::App);
        assert!(!on(&app, no.clone(), yes.clone()));
        assert!(on(&app, yes.clone(), no.clone()));
        let chat = switch(SettingScope::Chat);
        assert!(!on(&chat, yes.clone(), None));
        assert!(!on(&chat, yes.clone(), no.clone()));
        assert!(on(&chat, no, yes));
    }

    #[test]
    fn a_setting_is_off_in_a_chat_that_has_no_control_for_it() {
        for scope in [SettingScope::Chat, SettingScope::AppOverChat] {
            let auto = [Setting {
                default: json!(true),
                when: When {
                    chat_kinds: Some(vec![ChatKind::Direct]),
                    ..When::default()
                },
                ..switch(scope)
            }];
            let at = |at| is_on(&auto, "auto", at, &|_| Stored::default());
            assert!(at(At::Chat(Some(ChatKind::Direct))));
            assert!(!at(At::Chat(Some(ChatKind::Group))), "{scope:?}");
            assert!(!at(At::Chat(None)), "{scope:?}");
        }
    }

    #[test]
    fn a_setting_is_off_while_what_it_waits_for_is() {
        let (yes, no, groq) = (json!(true), json!(false), json!("groq"));
        let settings = [
            Setting {
                enabled_when: Some(Waits {
                    key: "provider".into(),
                    is: None,
                }),
                ..switch(SettingScope::Chat)
            },
            setting("provider", SettingType::Provider, SettingScope::App),
        ];
        let auto = |provider| {
            is_on(
                &settings,
                "auto",
                At::Chat(Some(ChatKind::Direct)),
                &|key: &str| match key {
                    "auto" => Stored {
                        app: None,
                        chat: Some(&yes),
                    },
                    _ => Stored {
                        app: provider,
                        chat: None,
                    },
                },
            )
        };
        assert!(auto(Some(&groq)));
        assert!(!auto(None));

        // What the app's setting waits for is not one chat's choice.
        let settings = [
            Setting {
                enabled_when: Some(Waits {
                    key: "auto".into(),
                    is: None,
                }),
                ..setting("loud", SettingType::Bool, SettingScope::App)
            },
            switch(SettingScope::AppOverChat),
        ];
        let loud = is_on(&settings, "loud", At::Chat(None), &|key: &str| {
            if key == "loud" {
                Stored {
                    app: Some(&yes),
                    chat: None,
                }
            } else {
                Stored {
                    app: Some(&no),
                    chat: Some(&yes),
                }
            }
        });
        assert!(!loud);
    }

    /// The number beside a choice "other": not drawn for the rest, but what it
    /// is set to stays.
    #[test]
    fn a_setting_is_drawn_while_what_it_is_shown_for_holds() {
        let choice = |value: &str| Choice {
            value: value.into(),
            label: value.into(),
        };
        let kept = Setting {
            default: json!("30"),
            choices: vec![choice("30"), choice("other")],
            ..setting("retention", SettingType::Enum, SettingScope::App)
        };
        let days = Setting {
            default: json!(30),
            shown_when: Some(Waits {
                key: "retention".into(),
                is: Some("other".into()),
            }),
            ..setting("days", SettingType::Integer, SettingScope::App)
        };
        let settings = [kept, days];
        let (other, three) = (json!("other"), json!(3));
        let drawn = |retention: Option<&Value>| {
            let stored = |key: &str| Stored {
                app: if key == "days" {
                    Some(&three)
                } else {
                    retention
                },
                chat: None,
            };
            assert!(is_on(&settings, "days", At::App, &stored));
            is_drawn(&settings, &settings[1], At::App, &stored)
        };
        assert!(!drawn(None));
        assert!(drawn(Some(&other)));
    }

    #[test]
    fn a_setting_that_is_not_a_switch_holds_when_it_has_a_value() {
        let provider = setting("provider", SettingType::Provider, SettingScope::App);
        assert!(!on(&provider, None, None));
        assert!(!on(&provider, Some(json!(" ")), None));
        assert!(on(&provider, Some(json!("groq")), None));

        let model = Setting {
            default: json!("small"),
            ..setting("model", SettingType::String, SettingScope::App)
        };
        // Cleared, or saved when the setting was still a switch.
        for saved in [json!(""), json!(true)] {
            let stored = Stored {
                app: Some(&saved),
                chat: None,
            };
            assert_eq!(effective(&model, stored), Some(&json!("small")));
        }
    }

    /// What is known to be off settles it, and only that does.
    #[test]
    fn a_setting_whose_saved_value_is_missing_may_be_on() {
        let enabled = setting("enabled", SettingType::Bool, SettingScope::App);
        let guarded = Setting {
            enabled_when: Some(Waits {
                key: "enabled".into(),
                is: None,
            }),
            ..setting("guarded", SettingType::Bool, SettingScope::AppOverChat)
        };
        let settings = [enabled, guarded];
        let (on, off) = (json!(true), json!(false));
        let may_be = |enabled: Option<&Value>, chat: Option<&Value>| {
            let stored = |key: &str| match key {
                "enabled" => Stored {
                    app: enabled,
                    chat: None,
                },
                _ => Stored { app: None, chat },
            };
            // Of a chat whose own values did not come yet.
            may_be_on(&settings, "guarded", &stored, |setting, saved| {
                setting.scope != SettingScope::App && saved.chat.is_none()
            })
        };
        assert!(may_be(Some(&on), None));
        assert!(may_be(Some(&on), Some(&on)));
        assert!(!may_be(Some(&on), Some(&off)), "chosen since");
        assert!(!may_be(Some(&off), None) && !may_be(None, None));

        let stored = |_: &str| Stored::default();
        let first = to_turn_on(&settings, "guarded", &stored).unwrap();
        assert_eq!(first.key, "enabled");
    }
}
