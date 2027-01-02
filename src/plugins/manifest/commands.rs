//! The programs a manifest names. Which file each is, and whether the user
//! approved it, is for [`super::super::exits::program`].

use std::path::Path;

use serde::{Deserialize, Serialize};

/// An entry of `commands` of the capability `process:exec`.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Command {
    /// What `process.run` calls it, and the program's own name where no other
    /// is given.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linux: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macos: Option<String>,
    /// A variable of the environment that names the program instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_override: Option<String>,
    /// Variables the program does not get.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_remove: Vec<String>,
}

impl Command {
    /// Whether what `other` may run was agreed to with this one: a variable
    /// the program would get now is something new.
    pub fn covers(&self, other: &Self) -> bool {
        let named = |command: &Self| {
            (
                command.name.clone(),
                command.windows.clone(),
                command.linux.clone(),
                command.macos.clone(),
            )
        };
        named(self) == named(other)
            && (other.env_override.is_none() || self.env_override == other.env_override)
            && self
                .env_remove
                .iter()
                .all(|name| other.env_remove.contains(name))
    }

    /// The program's name on this system.
    pub fn program(&self) -> &str {
        let own = if cfg!(windows) {
            &self.windows
        } else if cfg!(target_os = "macos") {
            &self.macos
        } else {
            &self.linux
        };
        own.as_deref().unwrap_or(&self.name)
    }
}

/// Whether this can be a program's name in a manifest: no path, no extension
/// of a script.
pub fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !name.ends_with('.')
        && !is_interpreter(Path::new(name))
}

/// Whether this can be a variable's name.
pub fn is_variable(name: &str) -> bool {
    !name.starts_with(|c: char| c.is_ascii_digit())
        && (1..=100).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Programs that run what their arguments say.
const INTERPRETERS: [&str; 62] = [
    "ash",
    "awk",
    "bash",
    "bun",
    "busybox",
    "cmd",
    "command",
    "conhost",
    "cscript",
    "csh",
    "dash",
    "deno",
    "doas",
    "elvish",
    "emacs",
    "env",
    "expect",
    "fish",
    "forfiles",
    "gawk",
    "groovy",
    "java",
    "javaw",
    "jshell",
    "julia",
    "ksh",
    "lua",
    "luajit",
    "mawk",
    "msbuild",
    "mshta",
    "nice",
    "node",
    "nodejs",
    "nohup",
    "npx",
    "nu",
    "osascript",
    "perl",
    "php",
    "pkexec",
    "powershell",
    "pwsh",
    "py",
    "python",
    "pythonw",
    "regsvr32",
    "ruby",
    "rundll32",
    "runas",
    "setsid",
    "sh",
    "ssh",
    "sudo",
    "tclsh",
    "timeout",
    "toybox",
    "vim",
    "wscript",
    "wsl",
    "xargs",
    "zsh",
];

pub fn is_interpreter(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    // `python3.13` and `lua5.4` are the same programs.
    let bare = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '-');
    INTERPRETERS.contains(&name) || INTERPRETERS.contains(&bare)
}
