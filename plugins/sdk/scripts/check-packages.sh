#!/usr/bin/env bash
# Reads packages with Parlo's own code, without building Parlo: only what reads
# manifests, src/plugins/manifest.rs with the folder beside it, and
# exits/folders.rs, which says what a folder is called without an answer.
#
#   plugins/sdk/scripts/check-packages.sh <parlo checkout> <package folder or .parlo-plugin>...
#
# The checkout must have src/plugins/, which is on feat/plugin-host.
set -euo pipefail

usage="usage: plugins/sdk/scripts/check-packages.sh <parlo checkout> <package>..."
parlo=${1:?$usage}
shift
: "${1:?$usage}"
root=$(cd "$(dirname "$0")/../../.." && pwd)
types=$root/plugins/sdk/parlo-plugin-types
# Git Bash's /c/... is no path to cargo.
command -v cygpath >/dev/null 2>&1 && types=$(cygpath -m "$types")
work=${CARGO_TARGET_DIR:-$root/target/plugins}/check-packages

rm -rf "$work/src"
mkdir -p "$work/src/plugins/exits"
cp -r "$parlo/src/plugins/manifest.rs" "$parlo/src/plugins/manifest" "$work/src/plugins/"
cp -r "$parlo/src/plugins/exits/folders.rs" "$parlo/src/plugins/exits/folders" "$work/src/plugins/exits/"
cat >"$work/Cargo.toml" <<TOML
[package]
name = "check-packages"
version = "0.0.0"
edition = "2024"

[dependencies]
directories = "6"
parlo-plugin-types = { path = "$types", features = ["phase-6"] }
semver = "1"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
sha2 = "0.11"
toml = "1.1"
zip = { version = "9", default-features = false, features = ["deflate"] }

[target.'cfg(windows)'.dependencies]
windows-sys = { version = "0.60", features = ["Win32_Foundation", "Win32_Storage_FileSystem"] }

[workspace]
TOML
cat >"$work/src/main.rs" <<'RUST'
#![allow(dead_code)]
mod plugins {
    pub mod manifest;
    pub use parlo_plugin_types as types;

    // What folders.rs takes from the rest of Parlo when it opens a file. To
    // read a manifest opens none.
    pub mod exits {
        use super::types::Error;
        pub mod folders;
        fn hex(_: &[u8]) -> String {
            unreachable!("no file is opened here")
        }
        fn random<const N: usize>() -> Result<String, Error> {
            unreachable!("no file is opened here")
        }
    }
    pub mod authorize {
        pub fn out_of_scope() -> super::types::Error {
            unreachable!("no file is opened here")
        }
    }
}
use plugins::manifest::{Source, load};

fn main() {
    let mut refused = false;
    for path in std::env::args().skip(1) {
        match load(path.as_ref(), Source::Development) {
            Ok(package) => println!("{path}: {} {}", package.manifest.id, package.manifest.version),
            Err(problem) => {
                eprintln!("{path}: {problem}");
                refused = true;
            }
        }
    }
    std::process::exit(refused.into());
}
RUST
CARGO_TARGET_DIR=$work/target cargo run --quiet --manifest-path "$work/Cargo.toml" -- "$@"
