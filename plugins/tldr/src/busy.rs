//! One message is worked on once at a time. Who comes for it meanwhile leaves a
//! note, and whoever works on it reads the note at the end.

use std::cell::RefCell;
use std::collections::HashMap;

use parlo_plugin::types::MessageRef;

/// What came while a message was worked on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Notes {
    /// The user used the menu.
    pub asked: bool,
    /// It was edited, or is due another look.
    pub again: bool,
}

thread_local! {
    static BUSY: RefCell<HashMap<MessageRef, Notes>> = RefCell::default();
}

/// The message is worked on until this is dropped.
#[derive(Debug)]
pub struct Busy(MessageRef);

impl Busy {
    /// None when somebody works on it already, who now has the note.
    pub fn enter(message: &MessageRef, asked: bool) -> Option<Self> {
        BUSY.with_borrow_mut(|busy| match busy.get_mut(message) {
            Some(notes) => {
                notes.asked |= asked;
                notes.again |= !asked;
                None
            }
            None => {
                busy.insert(message.clone(), Notes::default());
                Some(Self(message.clone()))
            }
        })
    }

    pub fn is(message: &MessageRef) -> bool {
        BUSY.with_borrow(|busy| busy.contains_key(message))
    }

    /// The notes left since the last time.
    pub fn take(&self) -> Notes {
        BUSY.with_borrow_mut(|busy| busy.get_mut(&self.0).map(std::mem::take))
            .unwrap_or_default()
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.with_borrow_mut(|busy| busy.remove(&self.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str) -> MessageRef {
        MessageRef {
            account: "1".into(),
            chat: "ana".into(),
            id: id.into(),
        }
    }

    #[test]
    fn who_is_turned_away_does_not_open_the_door_for_the_next() {
        let working = Busy::enter(&message("a"), false).unwrap();
        for _ in 0..3 {
            assert!(Busy::enter(&message("a"), true).is_none());
            assert!(Busy::is(&message("a")));
        }
        assert!(Busy::enter(&message("b"), true).is_some());
        drop(working);
        assert!(!Busy::is(&message("a")));
        assert!(Busy::enter(&message("a"), true).is_some());
    }

    #[test]
    fn a_note_is_read_once() {
        let working = Busy::enter(&message("a"), true).unwrap();
        assert_eq!(working.take(), Notes::default());
        assert!(Busy::enter(&message("a"), true).is_none());
        let (asked, again) = (true, false);
        assert_eq!(working.take(), Notes { asked, again });
        assert!(Busy::enter(&message("a"), false).is_none());
        let (asked, again) = (false, true);
        assert_eq!(working.take(), Notes { asked, again });
        assert_eq!(working.take(), Notes::default());
    }
}
