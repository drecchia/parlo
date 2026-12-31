//! The local bubbles: notes in records, and what the user does with them.

use parlo_plugin_types::{
    ChatRef, CompareAndSet, CopyText, Error, How, ItemRef, Keep, Label, Op, Owner, RecordRef,
    SetTree, Tone, Tree, UiKey, code, draft,
};

use super::{Core, chat_of, put};
use crate::host::HostCall;
use crate::texts;
use crate::tool_mentions::{Note, NoteKind};
use crate::ui::{self, Action};

/// Of a chat, with the note's id after it.
const NOTE: &str = "note/";
/// Of a chat, with a note's id after it: its bubble is not drawn as the note
/// says yet.
const DRAW: &str = "draw/";

pub(super) fn note_at(chat: &ChatRef, id: &str) -> RecordRef {
    RecordRef::new(Owner::Chat(chat.clone()), format!("{NOTE}{id}"))
}

/// In the same batch as a note, so that its bubble comes also when this
/// instance ends right after.
pub(super) fn to_draw(chat: &ChatRef, id: &str) -> Op {
    put(Owner::Chat(chat.clone()), format!("{DRAW}{id}"), &true)
}

/// Writes a note and has it drawn.
pub(super) fn put_note(chat: &ChatRef, id: &str, note: &Note) -> [Op; 2] {
    let of = Owner::Chat(chat.clone());
    [put(of, format!("{NOTE}{id}"), note), to_draw(chat, id)]
}

impl Core {
    pub(super) fn note(&self, tool: &str, kind: NoteKind) -> Note {
        Note {
            at: (self.now)(),
            tool: tool.to_owned(),
            kind,
        }
    }

    /// Draws a note's bubble as the note is now, or takes it away with it.
    pub(super) async fn draw(&self, chat: &ChatRef, id: &str) {
        let drawn = async {
            let _turn = self.drawing.turn().await;
            let at = note_at(chat, id);
            let note: Option<Note> = self.get(&at).await?;
            let drawn = async {
                self.set_bubble(chat, id, note.as_ref(), false).await?;
                if note.is_none() {
                    return Ok(());
                }
                // The user cleared the chat meanwhile.
                if self.get::<Note>(&at).await?.is_none() {
                    return self.set_bubble(chat, id, None, false).await;
                }
                if self.asks.borrow().contains(id) {
                    self.set_bubble(chat, id, note.as_ref(), true).await?;
                }
                Ok(())
            };
            match drawn.await {
                // A chat that is gone needs no bubble.
                Err(error) if !matches!(error.code.as_str(), code::GONE | code::OUT_OF_SCOPE) => {
                    return Err(error);
                }
                _ => {}
            }
            let mark = RecordRef::new(Owner::Chat(chat.clone()), format!("{DRAW}{id}"));
            self.batch(vec![Op::Delete(mark)]).await
        };
        let _ = self.logged("a bubble", drawn).await;
    }

    async fn set_bubble(
        &self,
        chat: &ChatRef,
        id: &str,
        note: Option<&Note>,
        approving: bool,
    ) -> Result<(), Error> {
        let set = |cut| {
            self.call::<()>(HostCall::UiSet(SetTree {
                anchor: draft::TIMELINE_BAND.to_owned(),
                key: UiKey::Item(ItemRef {
                    account: chat.account.clone(),
                    chat: chat.chat.clone(),
                    item: id.to_owned(),
                }),
                tree: note
                    .and_then(|note| ui::bubble(note, approving, cut))
                    .map(Tree::Band),
                keep: if approving {
                    Keep::Session
                } else {
                    Keep::Stored
                },
                at: Some(note.map_or(0, |note| note.at)),
            }))
        };
        match set(false).await {
            Err(error) if error.code == code::TOO_LARGE => set(true).await,
            drawn => drawn,
        }
    }

    /// The bubbles an earlier instance did not get to.
    pub(super) async fn draw_left(&self, account: Option<&str>) -> Result<(), Error> {
        for record in self.list(account, DRAW).await? {
            self.draw_record(&record.at, DRAW).await;
        }
        Ok(())
    }

    pub(super) async fn redraw_bubbles(&self) -> Result<(), Error> {
        for record in self.list(None, NOTE).await? {
            self.draw_record(&record.at, NOTE).await;
        }
        Ok(())
    }

    async fn draw_record(&self, at: &RecordRef, prefix: &str) {
        if let (Some(chat), Some(id)) = (chat_of(at), at.key.strip_prefix(prefix)) {
            self.draw(&chat, id).await;
        }
    }

    /// A button of a bubble.
    pub(super) async fn pressed(
        &self,
        item: ItemRef,
        action: Action,
        cause: String,
    ) -> Result<(), Error> {
        let id = item.item;
        let chat = ChatRef {
            account: item.account,
            chat: item.chat,
        };
        // Any button answers the question.
        self.asks.borrow_mut().remove(&id);
        if action == Action::Delete {
            return self.delete_note(&chat, &id).await;
        }
        let Some(note) = self.get::<Note>(&note_at(&chat, &id)).await? else {
            // Deleted meanwhile: the bubble goes too.
            self.draw(&chat, &id).await;
            return Ok(());
        };
        let NoteKind::Answer { text, .. } = &note.kind else {
            return Ok(());
        };
        let set = |how: Option<How>| {
            self.call::<()>(HostCall::ComposerCompareAndSet(CompareAndSet {
                chat: chat.clone(),
                text: text.clone(),
                // Without `how`, only over nothing.
                expect: vec![String::new()],
                how,
                cause: Some(cause.clone()),
            }))
        };
        let how = match action {
            Action::Copy => {
                let text = text.clone();
                self.call::<()>(HostCall::UiCopy(CopyText { text, cause }))
                    .await?;
                let copied: Label = texts::COPIED.into();
                self.toast(copied, Tone::Neutral, None).await;
                return Ok(());
            }
            Action::Approve => {
                return match set(None).await {
                    Err(error) if error.code == code::BUSY => {
                        self.asks.borrow_mut().insert(id.clone());
                        self.draw(&chat, &id).await;
                        Ok(())
                    }
                    set => set,
                };
            }
            Action::Replace => How::Replace,
            Action::Append => How::Append,
            Action::CancelApprove | Action::Delete => {
                // The stored bubble takes the place of the question.
                self.draw(&chat, &id).await;
                return Ok(());
            }
        };
        set(Some(how)).await?;
        self.draw(&chat, &id).await;
        Ok(())
    }

    /// Deletes a note. A question goes with its answer, if that is still to
    /// come.
    async fn delete_note(&self, chat: &ChatRef, id: &str) -> Result<(), Error> {
        let of = Owner::Chat(chat.clone());
        self.batch(vec![
            Op::Delete(note_at(chat, id)),
            Op::Delete(RecordRef::new(of, super::jobs::key(id))),
            to_draw(chat, id),
        ])
        .await?;
        self.draw(chat, id).await;
        Ok(())
    }
}
