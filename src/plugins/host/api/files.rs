//! Files: the folders the user granted, and blobs made of bytes that flow.

use std::io::SeekFrom;
use std::path::PathBuf;
use std::time::Duration;

use futures_util::StreamExt as _;
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _, AsyncWriteExt as _};

use super::super::super::authorize::{Place, Thing, out_of_scope};
use super::super::super::data::blobs::{About, BYTES_KEPT};
use super::super::super::exits::folders::{self, Fence, Granted, Root};
use super::super::super::manifest::{FILES_FOLDERS, SettingType};
use super::super::super::runtime::{Flow, Given};
use super::super::super::types::{
    CreateFile, Created, Error, ListFiles, NewBlob, OpenBlob, OpenFile, OpenOutside, OpenedFile,
    SaveFile, Saved, WriteFile, Written, code,
};
use super::super::blobs::{Blob, Made};
use super::super::files::Files;
use super::super::{Live, News, Shared, lock, read, unavailable};
use super::{Asked, answer, empty, parse};

/// The most one plugin's blobs that no record took can have together: files on
/// their way into a send or a record.
const BYTES_MADE: u64 = 1 << 30;
/// Read from a file at a time.
const PIECE: usize = 32 << 10;
/// What a plugin writes is on the disk this often.
const SETTLED: Duration = Duration::from_millis(900);

impl Shared {
    /// The folders the user granted the plugin, and what is out of reach.
    pub(in crate::plugins) fn folders_of(&self, live: &Live) -> (Vec<Root>, Fence) {
        let settings = live.manifest.settings.iter();
        let mut roots: Vec<Root> = Vec::new();
        for setting in settings.filter(|setting| setting.kind == SettingType::Folder) {
            for root in self.roots(live, setting) {
                if !roots.iter().any(|known| known.id == root.id) {
                    roots.push(root);
                }
            }
        }
        (roots, self.fence())
    }

    pub(in crate::plugins) fn roots(&self, live: &Live, setting: &super::Setting) -> Vec<Root> {
        if let Some(folder) = &*lock(&self.exits.folder) {
            return vec![Root::of_story(folder.clone(), !setting.multiple)];
        }
        let saved = self.with_saved(live, None, |saved| Granted::read(saved(&setting.key).app));
        // What the user agreed to, not what the manifest says by now.
        let env = setting.env.as_ref();
        let env = env.filter(|env| live.grant().consent.folders.contains(*env));
        folders::roots(setting, saved, env.and_then(|env| self.variable(env)))
    }

    pub(crate) fn fence(&self) -> Fence {
        Fence::new(&read(&self.exits.own))
    }
}

impl Files {
    /// Changes the folders the user granted, where they are saved.
    pub(crate) fn change_folders(
        &mut self,
        plugin: &str,
        setting: &super::Setting,
        change: impl FnOnce(Granted) -> Granted,
    ) {
        let Some((shared, live)) = self.editable(plugin, &setting.key) else {
            return;
        };
        let before = shared.with_saved(&live, None, |saved| Granted::read(saved(&setting.key).app));
        let now = change(before);
        let value = match now == Granted::default() {
            true => serde_json::Value::Null,
            false => serde_json::to_value(now).unwrap_or_default(),
        };
        self.set_setting(plugin, &setting.key, value);
        self.setting_changed(plugin, &setting.key, None);
    }
}

impl Asked {
    fn folders(&self) -> Result<(Vec<Root>, Fence), Error> {
        self.shared
            .allow(&self.live, Thing::Call(FILES_FOLDERS), Place::App)?;
        Ok(self.shared.folders_of(&self.live))
    }

    /// Does `work` in one of the folders, on a thread that may wait for the
    /// disk.
    async fn in_folder<T: Send + 'static>(
        &self,
        root: &str,
        work: impl FnOnce(&Root, &Fence) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let (roots, fence) = self.folders()?;
        let root = roots.into_iter().find(|known| known.id == root);
        let root = root.ok_or_else(out_of_scope)?;
        on_disk(move || work(&root, &fence)).await
    }

    pub(super) async fn list_files(&self, request: &str) -> Result<String, Error> {
        let ListFiles {
            root,
            path,
            after,
            limit,
        } = parse(request)?;
        let listed = self.in_folder(&root, move |root, fence| {
            folders::list(root, path.as_deref(), after.as_deref(), limit, fence)
        });
        answer(&listed.await?)
    }

    pub(super) async fn open_file(&self, request: &str) -> Result<String, Error> {
        let OpenFile { root, path } = parse(request)?;
        let (roots, fence) = self.folders()?;
        let (place, size) = on_disk(move || {
            let place = match root {
                Some(root) => {
                    let root = roots.iter().find(|known| known.id == root);
                    folders::place(root.ok_or_else(out_of_scope)?, &path, &fence)?
                }
                None => folders::whole(&roots, &path, &fence)?,
            };
            let (_, size) = folders::open(&place)?;
            Ok((place, size))
        })
        .await?;
        let mime = mime_guess2::from_path(&place.real).first_or_octet_stream();
        let name = place.real.file_name().unwrap_or_default().to_string_lossy();
        let about = About {
            mime: Some(mime.to_string()),
            name: Some(name.clone().into_owned()),
        };
        let blob = Blob::Users {
            path: place.real.clone(),
            about,
        };
        answer(&OpenedFile {
            blob: self.live.blobs.give(self.instance, blob),
            size,
            mime: mime.to_string(),
            name: name.into_owned(),
        })
    }

    /// Writes as the bytes come. What is there when the instance ends stays, for
    /// that is how a recording outlives it.
    pub(super) async fn create_file(
        &self,
        request: &str,
        mut bytes: Flow,
    ) -> Result<String, Error> {
        let CreateFile { root, path } = parse(request)?;
        let file = self
            .in_folder(&root, move |root, fence| {
                folders::create(root, &path, fence)
            })
            .await?;
        let mut file = tokio::fs::File::from_std(file);
        let mut size = 0;
        let mut settle = tokio::time::interval(SETTLED);
        settle.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut unsettled = false;
        loop {
            tokio::select! {
                piece = bytes.next() => {
                    let Some(piece) = piece else { break };
                    size += piece.len() as u64;
                    // Flushed, or the bytes only wait in memory of ours.
                    file.write_all(&piece).await.map_err(unwritten)?;
                    file.flush().await.map_err(unwritten)?;
                    unsettled = true;
                }
                _ = settle.tick(), if unsettled => {
                    file.sync_data().await.map_err(unwritten)?;
                    unsettled = false;
                }
            }
        }
        file.sync_all().await.map_err(unwritten)?;
        answer(&Written { size })
    }

    pub(super) async fn write_file(&self, request: &str) -> Result<String, Error> {
        let WriteFile { root, path, text } = parse(request)?;
        self.in_folder(&root, move |root, fence| {
            folders::write(root, &path, &text, fence)
        })
        .await?;
        empty()
    }

    pub(super) async fn save_file(&self, request: &str) -> Result<String, Error> {
        let SaveFile {
            root,
            path,
            name,
            cause,
        } = parse(request)?;
        self.shared.answers_a_click(&self.live.id, &cause)?;
        let from = self
            .in_folder(&root, move |root, fence| {
                let place = folders::place(root, &path, fence)?;
                folders::open(&place)?;
                Ok(place.real)
            })
            .await?;
        // A name, and never a folder.
        let name = name.replace(['/', '\\'], "_");
        let (reply, saved) = tokio::sync::oneshot::channel();
        self.shared.tell(News::SaveAs { from, name, reply });
        let saved = saved
            .await
            .map_err(|_| unavailable("nobody could be asked"))?;
        answer(&Saved { saved: saved? })
    }

    pub(super) async fn open_outside(&self, request: &str) -> Result<String, Error> {
        let OpenOutside { root, path, cause } = parse(request)?;
        self.shared.answers_a_click(&self.live.id, &cause)?;
        let (path, harmless) = self
            .in_folder(&root, move |root, fence| {
                let place = folders::place(root, &path, fence)?;
                folders::open(&place)?;
                Ok((place.real.clone(), folders::is_harmless(&place)))
            })
            .await?;
        self.shared.tell(News::OpenOutside {
            path: without_prefix(path),
            harmless,
        });
        empty()
    }

    /// Keeps the bytes in a file of Parlo's, which goes with the last who names
    /// it.
    pub(super) async fn create_blob(
        &self,
        request: &str,
        mut bytes: Flow,
    ) -> Result<String, Error> {
        let NewBlob { name, mime } = parse(request)?;
        self.shared.allow(&self.live, Thing::Own, Place::App)?;
        let made = Made::new(&self.shared.made_folder(), self.live.blobs.made_bytes())
            .map_err(unwritten)?;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(made.path())
            .map_err(unwritten)?;
        let mut file = tokio::fs::File::from_std(file);
        while let Some(piece) = bytes.next().await {
            if made.grow(piece.len() as u64) > BYTES_MADE {
                return Err(Error::new(code::FULL, "the files are too large"));
            }
            file.write_all(&piece).await.map_err(unwritten)?;
        }
        file.flush().await.map_err(unwritten)?;
        let size = made.size();
        let blob = Blob::Made {
            made: std::sync::Arc::new(made),
            about: About { mime, name },
        };
        answer(&Created {
            blob: self.live.blobs.give(self.instance, blob),
            size,
        })
    }

    pub(super) async fn open_blob(&self, request: &str) -> Result<Given, Error> {
        let OpenBlob { blob, from, length } = parse(request)?;
        let blob = self.blob(&blob)?;
        let path = self.path_of_blob(&blob).await?;
        let gone = || Error::new(code::GONE, "the file is no longer here");
        let file = match &blob {
            // Somebody else may write in that folder too.
            Blob::Users { .. } => {
                on_disk(move || folders::open_real(&path))
                    .await
                    .map_err(|why| match why.code.as_str() {
                        code::NOT_FOUND => gone(),
                        _ => why,
                    })?
            }
            _ => {
                tokio::fs::File::open(&path)
                    .await
                    .map_err(|_| gone())?
                    .into_std()
                    .await
            }
        };
        let mut file = tokio::fs::File::from_std(file);
        if let Some(from) = from {
            file.seek(SeekFrom::Start(from)).await.map_err(unwritten)?;
        }
        let file = file.take(length.unwrap_or(u64::MAX));
        // It holds the blob, so that the file stays as long as it is read.
        let bytes = futures_util::stream::unfold((file, blob), |(mut file, blob)| async move {
            let mut piece = vec![0; PIECE];
            let read = file.read(&mut piece).await.ok().filter(|read| *read > 0)?;
            piece.truncate(read);
            Some((piece, (file, blob)))
        });
        Ok(Given {
            bytes: Box::pin(bytes),
            keeps_awake: false,
        })
    }

    /// Where the file of a blob is now. One in the user's folders is there only
    /// while the user grants them.
    pub(super) async fn path_of_blob(&self, blob: &Blob) -> Result<PathBuf, Error> {
        Ok(match blob {
            Blob::Message(message) => self.local(message.clone(), false).await?.1,
            Blob::Kept(kept) => kept.path(),
            Blob::File { path, .. } => path.clone(),
            Blob::Made { made, .. } => made.path().to_owned(),
            Blob::Users { path, .. } => {
                let (roots, fence) = self.folders()?;
                let path = path.clone();
                on_disk(move || folders::still(&roots, &path, &fence)).await?
            }
        })
    }
}

async fn on_disk<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| Error::new(code::FAILED, "the file could not be reached"))?
}

/// The system's own words can name the path.
fn unwritten(error: std::io::Error) -> Error {
    match error.kind() {
        std::io::ErrorKind::StorageFull => Error::new(code::FULL, "the disk is full"),
        kind => Error::new(
            code::FAILED,
            format!("the file could not be written: {kind:?}"),
        ),
    }
}

/// As other programs take it: `\\?\` is for Windows alone.
fn without_prefix(path: PathBuf) -> PathBuf {
    let plain = path.to_str().and_then(|path| path.strip_prefix(r"\\?\"));
    match plain.filter(|plain| !plain.starts_with("UNC\\")) {
        Some(plain) => PathBuf::from(plain),
        None => path,
    }
}

/// No more than records can keep.
const _: () = assert!(BYTES_MADE as i64 >= BYTES_KEPT);
