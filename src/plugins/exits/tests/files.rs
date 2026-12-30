//! `process.file`: files that stay after the command that named them.

use std::path::Path;

use super::super::handed::{self, KEPT, Source};
use super::*;
use crate::plugins::types::{Error, code};

const NOW: i64 = 1_800_000_000_000;

struct Disk {
    archive: Connection,
    root: tempfile::TempDir,
}

impl Disk {
    fn new() -> Self {
        let disk = Self {
            archive: Connection::open_in_memory().unwrap(),
            root: tempfile::tempdir().unwrap(),
        };
        std::fs::write(disk.root.path().join("cached"), "a photo").unwrap();
        disk
    }

    fn folder(&self) -> std::path::PathBuf {
        self.root.path().join("handed")
    }

    fn hand(&self, chat: &str, name: &str, room: u64) -> Result<std::path::PathBuf, Error> {
        let source = Source {
            path: &self.root.path().join("cached"),
            chat,
        };
        handed::hand(
            &self.archive,
            &self.folder(),
            PLUGIN,
            source,
            name,
            room,
            NOW,
        )
    }

    fn sweep(&self, now: i64) {
        handed::sweep(&self.archive, &self.folder(), now).unwrap();
    }

    fn held(&self) -> u64 {
        handed::held(&self.archive, PLUGIN).unwrap()
    }

    fn places(&self) -> usize {
        std::fs::read_dir(self.folder()).map_or(0, Iterator::count)
    }
}

#[test]
fn a_file_stays_seven_days_also_when_the_cache_is_emptied() {
    let disk = Disk::new();
    let path = disk.hand("ada", "1.jpg", 100).unwrap();
    assert_eq!(path.file_name().unwrap(), "1.jpg");
    assert_eq!(disk.held(), 7);
    std::fs::remove_file(disk.root.path().join("cached")).unwrap();
    disk.sweep(NOW + KEPT);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "a photo");
    disk.sweep(NOW + KEPT + 1);
    assert!(!path.exists());
    assert_eq!((disk.held(), disk.places()), (0, 0));
}

#[test]
fn a_file_goes_with_its_chat_or_its_plugin() {
    let disk = Disk::new();
    let ada = disk.hand("ada@lid", "1.jpg", 100).unwrap();
    let bea = disk.hand("bea", "1.jpg", 100).unwrap();
    let nobody = disk.hand("", "1.jpg", 100).unwrap();
    assert_ne!(ada, bea);
    handed::chat_moved(&disk.archive, "ada@lid", "ada").unwrap();
    handed::chat_gone(&disk.archive, "ada").unwrap();
    // A clear of no chat is not one of the files that have none.
    handed::chat_gone(&disk.archive, "").unwrap();
    disk.sweep(NOW);
    assert!(!ada.exists() && bea.exists() && nobody.exists());
    handed::forget_plugin(&disk.archive, "another.plugin").unwrap();
    disk.sweep(NOW);
    assert!(bea.exists());
    handed::forget_plugin(&disk.archive, PLUGIN).unwrap();
    disk.sweep(NOW);
    assert_eq!((disk.held(), disk.places()), (0, 0));
}

#[test]
fn a_name_stays_in_its_folder_and_a_full_plugin_gets_no_file() {
    let disk = Disk::new();
    for name in [
        "", "..", "../x", "a/b", "a\\b", "C:x", "x:y", ".x", "x.", "NUL.jpg", "com1", "a\nb",
    ] {
        let error = disk.hand("ada", name, 100).unwrap_err();
        assert_eq!(error.code, code::INVALID_PARAMS, "{name:?}");
    }
    assert!(disk.hand("ada", "Relatório (2).pdf", 100).is_ok());
    assert_eq!(disk.hand("ada", "1.jpg", 6).unwrap_err().code, code::FULL);
    std::fs::remove_file(disk.root.path().join("cached")).unwrap();
    assert_eq!(disk.hand("ada", "1.jpg", 100).unwrap_err().code, code::GONE);
    assert_eq!((disk.held(), disk.places()), (7, 1));
}

/// What each kill leaves: a row alone, a row with an empty folder, and a file
/// whose row went with its chat.
#[test]
fn a_kill_leaves_nothing_that_the_next_start_does_not_find() {
    let left = |disk: &Disk, change: &dyn Fn(&Path)| {
        let kept = disk.hand("bea", "2.jpg", 100).unwrap();
        let path = disk.hand("ada", "1.jpg", 100).unwrap();
        change(&path);
        disk.sweep(NOW);
        assert!(kept.exists());
        assert_eq!((disk.held(), disk.places()), (7, 1));
    };
    let disk = Disk::new();
    left(&disk, &|path| {
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap()
    });
    let disk = Disk::new();
    left(&disk, &|path| std::fs::remove_file(path).unwrap());
    let disk = Disk::new();
    left(&disk, &|_| handed::chat_gone(&disk.archive, "ada").unwrap());
}

#[cfg(windows)]
#[test]
fn a_file_another_program_has_open_goes_later() {
    use std::os::windows::fs::OpenOptionsExt;
    let disk = Disk::new();
    let path = disk.hand("ada", "1.jpg", 100).unwrap();
    // Open as many programs do, sharing no deletion.
    let open = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .unwrap();
    disk.sweep(NOW + KEPT + 1);
    assert_eq!(disk.held(), 7, "it still counts");
    drop(open);
    disk.sweep(NOW + KEPT + 1);
    assert_eq!((disk.held(), disk.places()), (0, 0));
}
