//! What a client may change. Reading is always on; everything else is off
//! until the user allows it, and a value that cannot be read is a no.

use std::collections::BTreeMap;

use crate::tools::ToolError;

pub(crate) const ALLOW_WRITE: &str = "ZAPFAST_MCP_ALLOW_WRITE";
/// Narrows writing: `false` turns `whatsapp_send_message` off.
pub(crate) const ALLOW_SEND: &str = "ZAPFAST_MCP_ALLOW_SEND";
pub(crate) const ALLOW_FILES: &str = "ZAPFAST_MCP_ALLOW_FILES";
pub(crate) const FILE_ROOTS: &str = "ZAPFAST_MCP_FILE_ROOTS";

/// Which way a client came in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Door {
    /// Parlo's settings say what it may do.
    Http,
    /// Its own environment does, which whoever starts it writes.
    Stdio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Write {
    Message,
    File,
    ReadMark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Permissions {
    write: bool,
    message: bool,
    file: bool,
}

impl Permissions {
    /// `allowed` and `folders` are of the settings: whether agents may write,
    /// and whether the user picked a folder to send files from.
    pub fn new(door: Door, env: &BTreeMap<String, String>, allowed: bool, folders: bool) -> Self {
        let flag = |name: &str| env.get(name).map(|value| is_true(value));
        let write = match door {
            Door::Http => allowed,
            Door::Stdio => flag(ALLOW_WRITE).unwrap_or(false),
        };
        // Picking a folder in the settings is the permission to send from it.
        let file = flag(ALLOW_FILES).unwrap_or(door == Door::Http && folders);
        Self {
            write,
            message: write && flag(ALLOW_SEND).unwrap_or(true),
            file: write && file,
        }
    }

    pub fn allows(self, what: Write) -> bool {
        self.check(what).is_ok()
    }

    pub fn check(self, what: Write) -> Result<(), ToolError> {
        let denied = |message: String| Err(ToolError::new("permission_denied", message));
        if !self.write {
            return denied(format!(
                "Write tools are disabled: this Parlo MCP server is read-only. The owner can \
                 enable them with \"Let AI agents send messages\" in Settings, Plugins, MCP \
                 server, or for `zapfast --mcp` by starting it with {ALLOW_WRITE}=true."
            ));
        }
        match what {
            Write::Message if !self.message => denied(format!(
                "Sending messages is disabled by {ALLOW_SEND}=false."
            )),
            Write::File if !self.file => denied(format!(
                "Sending files is disabled. The owner can enable it with \"Folders AI agents may \
                 send files from\" in Settings, Plugins, MCP server, or for `zapfast --mcp` with \
                 {ALLOW_FILES}=true and the folders in {FILE_ROOTS}."
            )),
            _ => Ok(()),
        }
    }
}

fn is_true(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}
