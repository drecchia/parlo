//! The sound of a call.

use futures_util::StreamExt as _;

use super::super::super::audio::NoSound;
use super::super::super::runtime::Given;
use super::super::super::types::{CallAudio, Error, PauseCall, code};
use super::super::gate::calls::Call;
use super::{Asked, empty, parse};

impl Asked {
    /// The call, if this plugin may listen to it now.
    fn heard(&self, account: &str, call: &str) -> Result<Call, Error> {
        // First whether it may listen at all, then whether there is a call: one
        // it may not see answers as none.
        let place = super::super::super::authorize::Place::App;
        let known = self
            .live
            .grant()
            .consent
            .capabilities
            .contains(super::CALLS_AUDIO);
        if !known {
            let thing = super::Thing::Call(super::CALLS_AUDIO);
            self.shared.allow(&self.live, thing, place)?;
        }
        let call = self.shared.call_up(account, call)?;
        self.shared
            .may_listen(&self.live, account, &call)
            .map_err(|_| no_sound(NoSound::Gone))?;
        Ok(call)
    }

    pub(super) fn listen(&self, request: &str) -> Result<Given, Error> {
        let CallAudio { account, call } = parse(request)?;
        let call = self.heard(&account, &call)?;
        let sound = self
            .shared
            .audio
            .listen(call.generation, &self.live.id)
            .map_err(no_sound)?;
        self.shared.waker.wake();
        let over = Over(std::sync::Arc::downgrade(&self.shared));
        // Dropped after the sound, whose end it tells of.
        let sound = sound.chain(futures_util::stream::poll_fn(move |_| {
            let _ = &over;
            std::task::Poll::Ready(None)
        }));
        Ok(Given {
            bytes: Box::pin(sound),
            keeps_awake: true,
        })
    }

    pub(super) fn pause_call(&self, request: &str) -> Result<String, Error> {
        let PauseCall {
            account,
            call,
            paused,
        } = parse(request)?;
        let call = self.heard(&account, &call)?;
        self.shared
            .audio
            .pause(call.generation, &self.live.id, paused)
            .map_err(no_sound)?;
        self.shared.waker.wake();
        empty()
    }
}

/// Tells who waits for a plugin to stop listening.
struct Over(std::sync::Weak<super::super::Shared>);

impl Drop for Over {
    fn drop(&mut self) {
        if let Some(shared) = self.0.upgrade() {
            shared.files().run(|files| files.call_let_go());
            shared.waker.wake();
        }
    }
}

fn no_sound(why: NoSound) -> Error {
    match why {
        NoSound::Gone => Error::new(code::GONE, "there is no sound of such a call"),
        NoSound::Busy => Error::new(code::BUSY, "the plugin listens to this call already"),
    }
}
