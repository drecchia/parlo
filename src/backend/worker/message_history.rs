//! Parlo (fork): the worker's side of the history of deleted and edited
//! messages ([`crate::message_history`]).
//!
//! The archive's triggers keep the versions; the worker turns them on and
//! off from Settings, keeps a deleted message's downloaded file while its
//! version needs it, expires versions past the retention (when the setting
//! arrives, which is at every start, and then once a day), and hands the
//! window the versions of the messages it shows.

use super::*;

impl Worker {
    /// Applies the setting from Settings: on keeps versions from now on,
    /// off deletes every one kept so far with the files only they held, and
    /// a retention, new or not, applies at once to what is kept. The window
    /// sends it at every start.
    pub(super) fn set_message_history(&mut self, setting: crate::message_history::Setting) {
        let was = self.archive.message_history_enabled();
        match self.archive.set_message_history(setting) {
            Ok(files) => self.drop_cached_media(&files),
            Err(error) => {
                log::warn!("could not change the message history setting: {error}");
                return;
            }
        }
        if was && !setting.enabled {
            log::info!("message history turned off; kept versions deleted");
            self.emit(Event::MessageHistoryCleared);
        }
        if setting.enabled {
            self.expire_message_history(crate::util::now());
        }
    }

    /// Deletes the versions past the retention, once a day.
    pub(super) fn pump_message_history(&mut self) {
        let now = crate::util::now();
        if self.archive.message_history_enabled() && self.archive.message_history_expiry_due(now) {
            self.expire_message_history(now);
        }
    }

    fn expire_message_history(&mut self, now: i64) {
        match self.archive.expire_message_history(now) {
            Ok((affected, files)) => {
                self.drop_cached_media(&files);
                if !affected.is_empty() {
                    log::info!("expired the kept versions of {} messages", affected.len());
                }
                let mut by_chat: HashMap<String, Vec<String>> = HashMap::new();
                for (chat, id) in affected {
                    by_chat.entry(chat).or_default().push(id);
                }
                for (chat, ids) in by_chat {
                    self.emit_message_history(&chat, &ids, true);
                }
            }
            Err(error) => log::warn!("could not expire kept message versions: {error}"),
        }
    }

    /// Takes out of `files` the downloaded file of a message whose deletion
    /// was just kept as a version, so it stays in the cache for it.
    pub(super) fn hold_deleted_media(&self, chat: &str, id: &str, files: &mut Vec<PathBuf>) {
        let Ok(Some(version)) = self.archive.deleted_version(chat, id) else {
            return;
        };
        let Some(path) = version.content.media().and_then(|media| media.path.clone()) else {
            return;
        };
        if let Some(index) = files.iter().position(|file| *file == path) {
            match self.archive.hold_history_file(&path) {
                Ok(()) => {
                    files.remove(index);
                }
                // Unremembered, it would never leave the cache: let it go now.
                Err(error) => log::warn!("could not keep a deleted message's file: {error}"),
            }
        }
    }

    /// The versions of the messages an event hands the window, as the event
    /// that follows it.
    pub(super) fn message_history_for(&self, event: &Event) -> Option<Event> {
        let (chat, ids) = match event {
            Event::Messages { chat, messages, .. } => (
                chat,
                messages.iter().map(|message| message.id.clone()).collect(),
            ),
            Event::MessageUpdated(message) => (&message.chat, vec![message.id.clone()]),
            _ => return None,
        };
        if ids.is_empty() || !self.archive.message_history_enabled() {
            return None;
        }
        self.message_history_event(chat, &ids, false)
    }

    fn emit_message_history(&self, chat: &str, ids: &[String], with_empty: bool) {
        if let Some(event) = self.message_history_event(chat, ids, with_empty) {
            self.emit(event);
        }
    }

    /// The versions of `ids`, naming the ones without any when `with_empty`.
    fn message_history_event(&self, chat: &str, ids: &[String], with_empty: bool) -> Option<Event> {
        let mut found = match self.archive.message_revisions(chat, ids) {
            Ok(found) => found,
            Err(error) => {
                log::warn!("could not read kept message versions: {error}");
                return None;
            }
        };
        let entries: Vec<_> = ids
            .iter()
            .filter_map(|id| match found.remove(id) {
                Some(revisions) => Some((id.clone(), revisions)),
                None => with_empty.then(|| (id.clone(), Vec::new())),
            })
            .collect();
        (!entries.is_empty()).then(|| Event::MessageHistory {
            chat: chat.to_owned(),
            entries,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message_history::{RevisionKind, Setting};

    const CHAT: &str = "5511988887777@s.whatsapp.net";

    fn worker_with_cache() -> (Worker, std::sync::mpsc::Receiver<Event>, PathBuf) {
        let (worker, events, _, _) = super::super::receipt_tests::worker();
        let cache = worker.dirs.media_cache_dir();
        std::fs::create_dir_all(&cache).unwrap();
        (worker, events, cache)
    }

    fn on() -> Setting {
        Setting {
            enabled: true,
            retention_days: Some(30),
        }
    }

    fn incoming(id: &str, content: Content) -> Message {
        let mut message = crate::archive::tests::message(CHAT, id, 100, false);
        message.content = content;
        message
    }

    fn media(mime: &str, size: u64, path: Option<&std::path::Path>) -> crate::model::Media {
        crate::model::Media {
            mime: mime.into(),
            size,
            width: None,
            height: None,
            album: None,
            path: path.map(std::path::Path::to_path_buf),
            state: Default::default(),
        }
    }

    fn voice(path: &std::path::Path) -> Content {
        Content::Audio {
            media: media("audio/ogg", 4, Some(path)),
            seconds: Some(1),
            voice_note: true,
            waveform: Vec::new(),
        }
    }

    #[test]
    fn off_a_revoke_drops_the_cached_file_as_before() {
        let (mut worker, _events, cache) = worker_with_cache();
        worker.set_message_history(Setting {
            enabled: false,
            ..on()
        });
        let file = cache.join("voice-off.ogg");
        std::fs::write(&file, b"ogg!").unwrap();
        worker
            .archive
            .insert_message(&incoming("v", voice(&file)), None)
            .unwrap();
        assert!(worker.revoke_here(CHAT, "v"));
        assert!(!file.exists());
        assert!(worker.archive.deleted_version(CHAT, "v").unwrap().is_none());
    }

    #[test]
    fn on_a_revoke_keeps_the_original_and_its_downloaded_file() {
        let (mut worker, _events, cache) = worker_with_cache();
        worker.set_message_history(on());
        let file = cache.join("voice-on.ogg");
        std::fs::write(&file, b"ogg!").unwrap();
        worker
            .archive
            .insert_message(&incoming("v", voice(&file)), None)
            .unwrap();
        assert!(worker.revoke_here(CHAT, "v"));
        assert!(file.exists(), "the deleted voice message's file stays");
        let kept = worker.archive.deleted_version(CHAT, "v").unwrap().unwrap();
        assert_eq!(kept.kind, RevisionKind::Deleted);
        // Turning it off lets the file go with the version.
        worker.set_message_history(Setting {
            enabled: false,
            ..on()
        });
        assert!(!file.exists());
        assert!(worker.archive.deleted_version(CHAT, "v").unwrap().is_none());
    }

    #[test]
    fn media_that_was_never_downloaded_is_kept_without_a_file() {
        let (mut worker, _events, _cache) = worker_with_cache();
        worker.set_message_history(on());
        let document = Content::Document {
            media: media("application/pdf", 2048, None),
            file_name: "report.pdf".into(),
            caption: None,
            pages: Some(2),
        };
        worker
            .archive
            .insert_message(&incoming("d", document.clone()), None)
            .unwrap();
        assert!(worker.revoke_here(CHAT, "d"));
        let kept = worker.archive.deleted_version(CHAT, "d").unwrap().unwrap();
        assert_eq!(kept.content, document);
        assert!(kept.content.media().unwrap().path.is_none());
    }

    #[test]
    fn the_window_gets_the_versions_of_the_messages_it_is_shown() {
        let (mut worker, events, _cache) = worker_with_cache();
        worker.set_message_history(on());
        worker
            .archive
            .insert_message(&incoming("e", Content::text("before")), None)
            .unwrap();
        worker
            .archive
            .set_edited_content(CHAT, "e", &Content::text("after"), &[])
            .unwrap();
        while events.try_recv().is_ok() {}
        worker.emit_message(CHAT, "e");
        let history = events
            .try_iter()
            .find_map(|event| match event {
                Event::MessageHistory { chat, entries } => Some((chat, entries)),
                _ => None,
            })
            .expect("the versions follow the message");
        assert_eq!(history.0, CHAT);
        assert_eq!(history.1.len(), 1);
        assert_eq!(history.1[0].1[0].content, Content::text("before"));
    }

    #[test]
    fn expired_versions_go_and_the_window_is_told() {
        let (mut worker, events, _cache) = worker_with_cache();
        worker.set_message_history(on());
        worker
            .archive
            .insert_message(&incoming("old", Content::text("one")), None)
            .unwrap();
        worker
            .archive
            .set_edited_content(CHAT, "old", &Content::text("two"), &[])
            .unwrap();
        worker
            .archive
            .backdate_revisions_for_test(8 * 86_400)
            .unwrap();
        while events.try_recv().is_ok() {}
        // A shorter retention applies at once to what is kept.
        worker.set_message_history(Setting {
            enabled: true,
            retention_days: Some(7),
        });
        assert!(
            worker
                .archive
                .message_revisions(CHAT, &["old".to_owned()])
                .unwrap()
                .is_empty()
        );
        assert!(events.try_iter().any(|event| matches!(
            event,
            Event::MessageHistory { entries, .. } if entries == vec![("old".to_owned(), Vec::new())]
        )));
    }

    #[test]
    fn never_delete_keeps_old_versions() {
        let (mut worker, _events, _cache) = worker_with_cache();
        worker.set_message_history(on());
        worker
            .archive
            .insert_message(&incoming("keep", Content::text("one")), None)
            .unwrap();
        worker
            .archive
            .set_edited_content(CHAT, "keep", &Content::text("two"), &[])
            .unwrap();
        worker
            .archive
            .backdate_revisions_for_test(400 * 86_400)
            .unwrap();
        worker.set_message_history(Setting {
            enabled: true,
            retention_days: None,
        });
        worker.pump_message_history();
        assert_eq!(
            worker
                .archive
                .message_revisions(CHAT, &["keep".to_owned()])
                .unwrap()
                .len(),
            1
        );
    }
}
