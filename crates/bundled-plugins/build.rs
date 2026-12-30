//! Embeds the packages of the folder `PARLO_BUNDLED_PLUGINS` names. A crate of
//! its own, so that Parlo's `build.rs`, which is upstream's, stays as it is.

use std::fmt::Write as _;
use std::path::Path;

mod list;

const VARIABLE: &str = "PARLO_BUNDLED_PLUGINS";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=list.rs");
    println!("cargo:rerun-if-env-changed={VARIABLE}");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut source = String::from("&[\n");
    if let Some(folder) = list::folder(std::env::var_os(VARIABLE), &root) {
        println!("cargo:rerun-if-changed={}", folder.display());
        // Asked for and not there: better no Parlo than one without them.
        let packages = list::packages(&folder)
            .unwrap_or_else(|error| panic!("{VARIABLE}: {}: {error}", folder.display()));
        if packages.is_empty() {
            println!(
                "cargo:warning={VARIABLE}: no package in {}",
                folder.display()
            );
        }
        for path in packages {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let path = path.to_str().expect("a path in UTF-8");
            writeln!(
                source,
                "    ({name:?}, include_bytes!({path:?}).as_slice()),"
            )
            .expect("a string takes it");
        }
    }
    source.push_str("]\n");
    let out = std::env::var_os("OUT_DIR").expect("set by Cargo");
    std::fs::write(Path::new(&out).join("packages.rs"), source).expect("OUT_DIR can be written");
}
