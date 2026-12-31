//! The values of a setting of type `list`: what the user adds, in the user's
//! order. Each item is an object with an `id` of the host's own, which never
//! changes and never comes again. A secret is not in it: see [`super::secrets`].
//!
//! Only the user changes a list. `store.set-setting` refuses one, or a plugin
//! could name an address, or tick its own item in a chat.

use serde_json::{Map, Value, json};

use super::random;
use super::secrets::Entry;
use crate::plugins::manifest::{Setting, SettingType, Waits};
use crate::plugins::types::{Error, Secret, SecretState};

/// Items of a list whose manifest names no `max`, and the most it may name.
pub const MOST: usize = 100;
/// Characters of a text in an item.
const LONGEST: usize = 1000;

type Item = Map<String, Value>;

/// Why a change was not made, for the user.
pub const FULL: &str = "This list is full.";
pub const NOT_TAKEN: &str = "This value is not possible here.";
pub const TOO_LONG: &str = "This text is too long.";

/// The items that can be told apart. What is not one is left alone where it
/// is saved, and nobody sees it.
pub fn items(list: &Value) -> impl Iterator<Item = (&str, &Item)> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| Some((id_of(item)?, item.as_object()?)))
}

pub fn item<'a>(list: &'a Value, id: &str) -> Option<&'a Item> {
    items(list)
        .find(|(known, _)| *known == id)
        .map(|(_, item)| item)
}

fn id_of(item: &Value) -> Option<&str> {
    item.get("id")?.as_str().filter(|id| !id.is_empty())
}

/// Adds an item with the fields' defaults, and answers its id.
pub fn add(setting: &Setting, list: &mut Value) -> Result<String, &'static str> {
    if items(list).count() >= setting.max.unwrap_or(MOST) {
        return Err(FULL);
    }
    let id = new_id().map_err(|_| "This computer gave no random number.")?;
    add_as(setting, list, &id);
    Ok(id)
}

/// The same with an id that [`new_id`] made before.
pub(in crate::plugins) fn add_as(setting: &Setting, list: &mut Value, id: &str) {
    let mut item = Item::from_iter([("id".to_owned(), id.into())]);
    item.extend(
        setting
            .fields
            .iter()
            .filter(|field| !field.default.is_null())
            .map(|field| (field.key.clone(), field.default.clone())),
    );
    match list {
        Value::Array(items) => items.push(item.into()),
        list => *list = json!([item]),
    }
}

/// 64 random bits: an id that came again would bring back a removed item's
/// marks and address.
pub(in crate::plugins) fn new_id() -> Result<String, Error> {
    Ok(format!("i_{}", random::<8>()?))
}

/// Changes a field of an item, not a secret one.
pub fn set(
    setting: &Setting,
    list: &mut Value,
    id: &str,
    key: &str,
    value: Value,
) -> Result<(), &'static str> {
    let field = setting
        .fields
        .iter()
        .find(|field| field.key == key)
        .ok_or(NOT_TAKEN)?;
    // An empty text is one too, until the user types another.
    let taken = match field.kind {
        SettingType::String => value.is_string(),
        SettingType::Secret => false,
        _ => field.takes(&value),
    };
    if !taken {
        return Err(NOT_TAKEN);
    }
    if value
        .as_str()
        .is_some_and(|text| text.chars().count() > LONGEST)
    {
        return Err(TOO_LONG);
    }
    list.as_array_mut()
        .into_iter()
        .flatten()
        .find(|item| id_of(item) == Some(id))
        .and_then(Value::as_object_mut)
        .ok_or(super::secrets::ITEM_GONE)?
        .insert(key.to_owned(), value);
    Ok(())
}

/// Takes an item out. Once the list is saved, [`super::secrets::sweep`] and
/// [`super::choices::tidy`] remove what was its own.
pub fn remove(list: &mut Value, id: &str) -> bool {
    let Some(items) = list.as_array_mut() else {
        return false;
    };
    let before = items.len();
    items.retain(|item| id_of(item) != Some(id));
    items.len() < before
}

/// Moves an item to this place among the others.
pub fn place(list: &mut Value, id: &str, index: usize) -> bool {
    let Some(items) = list.as_array_mut() else {
        return false;
    };
    let Some(from) = items.iter().position(|item| id_of(item) == Some(id)) else {
        return false;
    };
    let item = items.remove(from);
    items.insert(index.min(items.len()), item);
    true
}

/// Whether the field is drawn (`shown-when`). One that is not keeps its value.
pub fn is_shown(setting: &Setting, item: &Item, key: &str) -> bool {
    let mut key = key;
    // As long as a chain of fields can be.
    for _ in &setting.fields {
        let Some(field) = setting.fields.iter().find(|field| field.key == key) else {
            return false;
        };
        let Some(Waits { key: other, is }) = &field.shown_when else {
            return true;
        };
        let Some(decides) = setting.fields.iter().find(|field| field.key == *other) else {
            return false;
        };
        let value = value(decides, item);
        let holds = match is {
            Some(is) => value.as_str() == Some(is),
            None => value.as_bool() == Some(true),
        };
        if !holds {
            return false;
        }
        key = other;
    }
    true
}

/// What counts for a field: what is saved, else the default. A saved value the
/// field cannot have any more, after an update, is null: another one in its
/// place could mean something the user did not say.
fn value<'a>(field: &'a Setting, item: &'a Item) -> &'a Value {
    match item.get(&field.key) {
        None => &field.default,
        Some(value) if field.kind == SettingType::String && value.is_string() => value,
        Some(value) if field.takes(value) => value,
        Some(_) => &Value::Null,
    }
}

/// The same by the field's key; null for one there is not.
pub fn value_of<'a>(setting: &'a Setting, item: &'a Item, key: &str) -> &'a Value {
    setting
        .fields
        .iter()
        .find(|field| field.key == key)
        .map_or(&Value::Null, |field| value(field, item))
}

/// The name an item goes by where the host lists it: its field `name`, else
/// its first text.
pub fn name<'a>(setting: &'a Setting, item: &'a Item) -> &'a str {
    let texts = || {
        setting
            .fields
            .iter()
            .filter(|field| field.kind == SettingType::String)
    };
    texts()
        .find(|field| field.key == "name")
        .or_else(|| texts().next())
        .and_then(|field| value(field, item).as_str())
        .unwrap_or_default()
        .trim()
}

/// What `store.setting` answers.
pub fn view(
    setting: &Setting,
    plugin: &str,
    list: &Value,
    state: &mut dyn FnMut(&Entry) -> SecretState,
) -> Value {
    items(list)
        .map(|(id, item)| {
            let mut seen = Item::from_iter([("id".to_owned(), id.into())]);
            for field in &setting.fields {
                let value = match field.kind {
                    SettingType::Secret => {
                        let secret = if is_shown(setting, item, &field.key) {
                            state(&Entry::of_item(plugin, &setting.key, id, &field.key))
                        } else {
                            SecretState::NotSet
                        };
                        json!(Secret { secret })
                    }
                    SettingType::String => value(field, item).as_str().unwrap_or_default().into(),
                    _ => value(field, item).clone(),
                };
                if !value.is_null() {
                    seen.insert(field.key.clone(), value);
                }
            }
            Value::Object(seen)
        })
        .collect()
}
