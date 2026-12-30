//! The few ways the store changes the disk, in one place so that a test can
//! stop Parlo after any of them.

use std::io;
use std::path::Path;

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
        fastframe_file::write_private(path, contents)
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
