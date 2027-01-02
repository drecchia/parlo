//! The plugins that come with this Parlo, inside its executable. They are off
//! until the user agrees to them, and nothing of them is on the disk before.

use std::borrow::Cow;
use std::collections::BTreeMap;

use super::registry::Origin;
use super::{Candidate, Version};
use crate::plugins::source::list::Icon;
use crate::plugins::text::Titles;

/// What the build script picks the packages with, for its test.
#[cfg(test)]
#[path = "../../../crates/bundled-plugins/list.rs"]
mod list;

/// What this Parlo carries, and what it does without a plugin.
#[derive(Clone, Copy, Debug)]
pub struct Bundle {
    /// Each package's file name and bytes.
    pub packages: &'static [(&'static str, &'static [u8])],
    /// Whether the feature this official plugin replaces is compiled in. Both
    /// at once would do everything twice, so then the plugin is off.
    pub built_in: fn(&str) -> bool,
}

impl Bundle {
    pub fn of_this_parlo() -> Self {
        Self {
            packages: bundled_plugins::PACKAGES,
            built_in: crate::plugins::legacy::compiled_in,
        }
    }
}

/// No plugin, and no feature that one replaces.
impl Default for Bundle {
    fn default() -> Self {
        Self {
            packages: &[],
            built_in: |_| false,
        }
    }
}

/// One that is not installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub id: String,
    pub version: Version,
    pub titles: Titles,
    pub icon: Option<Icon>,
}

/// A package this Parlo carries and cannot use, by its file name, and why.
pub type Unusable = (String, String);

/// The packages of a bundle as they were read, by id. Those whose feature is
/// compiled in are left out.
#[derive(Debug, Default)]
pub(super) struct Shelf {
    pub plugins: BTreeMap<String, Candidate>,
    pub unusable: Vec<Unusable>,
}

impl Shelf {
    pub fn read(bundle: &Bundle) -> Self {
        let mut shelf = Self::default();
        for (file, archive) in bundle.packages {
            let mut candidate = match Candidate::new(Cow::Borrowed(*archive), Origin::Official) {
                Ok(candidate) => candidate,
                Err(why) => {
                    log::warn!("{file} comes with Parlo and cannot be used: {why}");
                    shelf.unusable.push(((*file).to_owned(), why.to_string()));
                    continue;
                }
            };
            // Megabytes nobody reads here: what runs is read again from the
            // archive once it is installed.
            candidate.package.wasm = Vec::new();
            let manifest = &candidate.package.manifest;
            let older = shelf.plugins.get(&manifest.id).is_some_and(|other| {
                let other = &other.package.manifest.version;
                manifest.version.cmp_precedence(other).is_lt()
            });
            if !older && !(bundle.built_in)(&manifest.id) {
                shelf.plugins.insert(manifest.id.clone(), candidate);
            }
        }
        shelf
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn only_the_packages_of_the_folder_named_at_build_time_are_embedded() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(list::folder(None, root.path()), None);
        assert_eq!(list::folder(Some("".into()), root.path()), None);

        let folder = list::folder(Some("out".into()), root.path()).unwrap();
        assert!(list::packages(&folder).is_err(), "it does not exist");
        std::fs::create_dir_all(folder.join("parlo.b")).unwrap();
        assert!(list::packages(&folder).unwrap().is_empty());
        for name in [
            "parlo.b-1.0.0.parlo-plugin",
            "parlo.a-1.0.0.parlo-plugin",
            "parlo.b/plugin.wasm",
            "notes.txt",
        ] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        let names: Vec<_> = list::packages(&folder)
            .unwrap()
            .iter()
            .map(|path| path.strip_prefix(&folder).unwrap().to_owned())
            .collect();
        assert_eq!(
            names,
            [
                Path::new("parlo.a-1.0.0.parlo-plugin"),
                Path::new("parlo.b-1.0.0.parlo-plugin")
            ]
        );
    }

    /// None in an ordinary build. One with `PARLO_BUNDLED_PLUGINS` set checks
    /// here that it can use what it was given.
    #[test]
    fn this_parlo_can_use_all_that_was_embedded() {
        let bundle = Bundle::of_this_parlo();
        if option_env!("PARLO_BUNDLED_PLUGINS").is_none_or(str::is_empty) {
            assert!(bundle.packages.is_empty());
        }
        let shelf = Shelf::read(&bundle);
        assert_eq!(shelf.unusable, []);
        for candidate in shelf.plugins.values() {
            assert_eq!(candidate.origin, Origin::Official);
        }
    }
}
