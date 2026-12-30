//! The plugin packages built into this Parlo: those of the folder that
//! `PARLO_BUNDLED_PLUGINS` named when it was compiled, or none.

/// Each package's file name and bytes.
pub const PACKAGES: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/packages.rs"));
