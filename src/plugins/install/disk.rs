//! The few ways the store changes the disk, in one place so that a test can
//! stop Parlo after any of them.

use std::io;
use std::path::Path;
use std::time::Duration;

/// How long to wait for another program before each new try, in milliseconds.
const WAITS: [u64; 6] = [10, 20, 40, 80, 160, 320];

/// Does it again for a little while when another program is in the way. On
/// Windows a virus scanner, an indexer or a backup opens files for a moment,
/// most of all new ones, and nobody else can then replace or read them. Without
/// this a plugin would be off for the whole run. Never on the interface thread.
pub fn patiently<T>(mut act: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for wait in WAITS {
        match act() {
            Err(error) if is_in_the_way(&error) => {}
            done => return done,
        }
        #[cfg(test)]
        if let Some(meanwhile) = MEANWHILE.take() {
            meanwhile();
        }
        std::thread::sleep(Duration::from_millis(wait));
    }
    act()
}

/// Access denied, which replacing an open file answers, a sharing violation and
/// a lock violation. Elsewhere an open file is in nobody's way.
fn is_in_the_way(error: &io::Error) -> bool {
    cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

#[cfg(test)]
thread_local! {
    /// What happens once while this thread waits.
    pub static MEANWHILE: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

#[derive(Debug, Default)]
pub struct Disk {
    /// How many more changes reach the disk before Parlo "crashes".
    #[cfg(test)]
    pub left: std::cell::Cell<Option<usize>>,
}

impl Disk {
    /// Replaces a file whole, on the disk when it returns, for the user's eyes
    /// only.
    pub fn write(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
        #[cfg(test)]
        if let Err(crash) = self.spend() {
            // What a real crash can leave: part of the file, under another name.
            if let Some(folder) = path.parent().filter(|folder| folder.is_dir()) {
                std::fs::write(folder.join(".half.tmp"), &contents[..contents.len() / 2])?;
            }
            return Err(crash);
        }
        patiently(|| fastframe_file::write_private(path, contents))
    }

    pub fn remove_file(&self, path: &Path) -> io::Result<()> {
        #[cfg(test)]
        self.spend()?;
        std::fs::remove_file(path)
    }

    pub fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        #[cfg(test)]
        self.spend()?;
        std::fs::rename(from, to)
    }

    #[cfg(test)]
    fn spend(&self) -> io::Result<()> {
        match self.left.get() {
            Some(0) => Err(io::Error::other("crashed here")),
            Some(left) => {
                self.left.set(Some(left - 1));
                Ok(())
            }
            None => Ok(()),
        }
    }
}
