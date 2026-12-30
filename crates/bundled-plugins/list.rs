//! Which packages go into Parlo. For the build script, and for the test in
//! `src/plugins/install/bundled.rs`.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// The folder that `PARLO_BUNDLED_PLUGINS` names, from the repository's root;
/// none when it is unset or empty.
pub fn folder(variable: Option<OsString>, root: &Path) -> Option<PathBuf> {
    let variable = variable.filter(|variable| !variable.is_empty())?;
    Some(root.join(variable))
}

/// The packages in `folder` itself, in the order of their names.
pub fn packages(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut packages = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension().is_some_and(|kind| kind == "parlo-plugin") && path.is_file() {
            packages.push(path);
        }
    }
    packages.sort();
    Ok(packages)
}
