//! The types of records plugins can share. They are here because this folder is
//! all that `plugins/sdk/scripts/check-packages.sh` needs of Parlo.

use serde::Deserialize;
use serde_json::Value;

use super::super::types::SharedTranscript;

/// A type Parlo knows. It only ever gains optional fields: a new meaning is a
/// new name.
pub struct Kind {
    pub name: &'static str,
    /// What its reader needs beside, because the content came from there.
    pub needs: &'static str,
    pub fits: fn(&Value) -> bool,
    pub words: Words,
}

/// What a person reads of a type, whose name says nothing to them. Source
/// strings, each a whole sentence: the words around the type agree with it in
/// other languages.
pub struct Words {
    /// The permissions, on the consent page.
    pub provides: &'static str,
    pub consumes: &'static str,
    /// The plugin at the other end, `{plugin}`, seen from the one that makes
    /// the records and from the one that reads them.
    pub read_by: &'static str,
    pub made_by: &'static str,
}

pub const KINDS: [Kind; 1] = [Kind {
    name: "parlo.transcript",
    needs: "messages:read",
    fits: |value| SharedTranscript::deserialize(value).is_ok(),
    words: Words {
        provides: "Let the other plugins you turn on read the transcriptions of voice messages it makes",
        consumes: "Read the transcriptions of voice messages that other plugins make",
        read_by: "{plugin} reads the transcriptions of voice messages this one makes",
        made_by: "This one reads the transcriptions of voice messages {plugin} makes",
    },
}];

pub fn kind(name: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|kind| kind.name == name)
}
