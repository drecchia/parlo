//! Assembles the fixtures, and notes what the binary was built with.

use std::path::Path;
use std::process::Command;
use std::{env, fs};

fn main() {
    println!("cargo::rerun-if-changed=fixtures");
    println!("cargo::rerun-if-changed=build.rs");
    let out = env::var("OUT_DIR").expect("cargo sets it");
    let wasm = wat::parse_file("fixtures/memories.wat").expect("a valid component");
    fs::write(Path::new(&out).join("memories.wasm"), wasm).expect("a writable OUT_DIR");

    let rustc = env::var("RUSTC").expect("cargo sets it");
    let version = Command::new(rustc)
        .arg("--version")
        .output()
        .expect("rustc runs")
        .stdout;
    println!(
        "cargo::rustc-env=SPIKE_RUSTC={}",
        String::from_utf8_lossy(&version).trim()
    );
}
