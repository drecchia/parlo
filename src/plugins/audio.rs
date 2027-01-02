//! The sound of a call, for plugins that listen.
//!
//! [`tap`] sits between the devices of a call and its engine, and hands every
//! frame on at once. A copy goes to a queue per plugin, which holds the last
//! half minute of the call: the oldest is let go when it is full, never the call's
//! own sound. The tap runs on the call's own tasks, not on the thread of an
//! audio device, and is there only for a call that is set up while a plugin
//! that may listen has the setting for it on.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak};
use std::task::{Context, Poll, Waker as TaskWaker};
use std::time::{Duration, Instant};

use futures_util::Stream;

use super::host::Shared;
use super::types::{Frame, Side};

/// How much of a call waits for a plugin that is starting.
const HELD: Duration = Duration::from_secs(30);
/// How long a call says that a plugin hears it after the last frame it got.
const MARKED: Duration = Duration::from_secs(2);
/// Samples of one side in that time.
const SAMPLES: usize = HELD.as_secs() as usize * Frame::RATE as usize;
/// Bytes handed over at a time, about a second of both sides.
const PIECE: usize = 64 << 10;

/// Where the clock starts that plugins read as `monotonic-clock`: earlier than
/// any call, so that what waited for an instance has a moment on it too.
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// How long the sound of a call that is over waits for an instance that was
/// still starting, or that died before it read any: past the first two restarts.
const LATE: Duration = Duration::from_secs(10);

/// Nanoseconds on that clock.
pub(super) fn clock_ns() -> u64 {
    START.elapsed().as_nanos().try_into().unwrap_or(u64::MAX)
}

/// The host whose plugins listen to this Parlo's calls.
static HOST: Mutex<Weak<Shared>> = Mutex::new(Weak::new());

/// Has [`tap`] ask this host from now on.
pub(super) fn serve(shared: &Arc<Shared>) {
    *lock(&HOST) = Arc::downgrade(shared);
    LazyLock::force(&START);
}

type Ends<T> = (async_channel::Receiver<T>, async_channel::Sender<T>);

/// Puts a tap between a call's devices and its engine, if a plugin is to listen
/// to calls in `chat`, and returns the ends to hand the engine. `generation` is
/// the call's. Runs on the call's tokio runtime.
pub fn tap(
    generation: u64,
    chat: &str,
    microphone: async_channel::Receiver<Vec<i16>>,
    speaker: async_channel::Sender<Vec<i16>>,
) -> Ends<Vec<i16>> {
    let host = lock(&HOST).upgrade();
    match host {
        Some(shared) => shared.tap_call(generation, chat, microphone, speaker),
        None => (microphone, speaker),
    }
}

impl Shared {
    /// The same as [`tap`], for the plugins of this host.
    pub(crate) fn tap_call(
        &self,
        generation: u64,
        chat: &str,
        microphone: async_channel::Receiver<Vec<i16>>,
        speaker: async_channel::Sender<Vec<i16>>,
    ) -> Ends<Vec<i16>> {
        let listeners = self.listeners_of(chat);
        if listeners.is_empty() {
            return (microphone, speaker);
        }
        let ends = self
            .audio
            .tap(generation, listeners.clone(), microphone, speaker);
        // One that stopped in between was told to be silent before this was
        // there.
        for plugin in listeners {
            if self.live(&plugin).is_none() {
                self.audio.shut_out(generation, &plugin);
            }
        }
        ends
    }

    /// The plugin has the sound of a call open, until what this gives is run.
    #[cfg(test)]
    pub(crate) fn hears_for_test(self: &Arc<Self>, plugin: &str) -> impl FnOnce() + use<> {
        self.audio.heard_for_demo(1, vec![plugin.to_owned()]);
        let listening = self.audio.listen(1, plugin).unwrap();
        let shared = Arc::clone(self);
        move || {
            drop(listening);
            shared.files().run(|files| files.call_let_go());
        }
    }

    /// The samples of a call that wait for a plugin. None when it has no sound
    /// of it.
    #[cfg(test)]
    pub(crate) fn sound_waits(&self, generation: u64, plugin: &str) -> Option<usize> {
        let queue = self.audio.queue(generation, plugin)?;
        let waiting = lock(&queue.0).waiting;
        Some(waiting.iter().sum())
    }

    /// The sound of a call, as the plugin would open it.
    #[cfg(test)]
    pub(crate) fn hears_call(&self, generation: u64, plugin: &str) -> Option<Listening> {
        self.audio.listen(generation, plugin).ok()
    }

    /// Whether any call is kept in mind for plugins.
    #[cfg(test)]
    pub(crate) fn knows_of_a_call(&self) -> bool {
        !lock(&self.audio.0).is_empty() || self.has_call_up()
    }
}

/// The calls that are up and have a tap, by their generation.
#[derive(Default)]
pub struct Calls(Mutex<HashMap<u64, Arc<Tapped>>>);

/// One call.
struct Tapped {
    /// By plugin. Fixed when the call is set up.
    queues: BTreeMap<String, Arc<Queue>>,
    /// The user muted the microphone.
    muted: AtomicBool,
    /// Both ends talk: nothing from before is kept.
    active: AtomicBool,
}

impl Tapped {
    /// `ended_us` is when the last sample was heard.
    fn offer(&self, side: Side, samples: &[i16], ended_us: u64) {
        if !self.active.load(Ordering::Relaxed) {
            return;
        }
        // As silence, so that the sides stay lined up.
        let silent = side == Side::Ours && self.muted.load(Ordering::Relaxed);
        for queue in self.queues.values() {
            queue.push(side, samples, silent, ended_us);
        }
    }

    /// Whether no plugin hears it any more.
    fn is_shut(&self) -> bool {
        self.queues.values().all(|queue| lock(&queue.0).shut)
    }
}

/// What waits for one plugin.
struct Queue(Mutex<Sound>);

struct Sound {
    frames: VecDeque<Frame>,
    /// The buffers of frames that are gone, to take the next ones.
    spare: Vec<Vec<i16>>,
    /// Samples that wait, per side.
    waiting: [usize; 2],
    next: [u32; 2],
    after_pause: [bool; 2],
    paused: bool,
    /// The call is over, or the plugin may not listen any more.
    over: bool,
    /// The plugin stopped, or may not listen any more. That holds for the rest
    /// of the call: what was said meanwhile is not its to hear.
    shut: bool,
    open: bool,
    /// It was open once: whoever reads it closed it, or died.
    opened: bool,
    reader: Option<TaskWaker>,
    /// When the last frame was kept.
    kept_at: Option<tokio::time::Instant>,
    /// What is told once the last of it was read.
    then: Option<Box<dyn FnOnce() + Send>>,
}

impl Queue {
    fn new() -> Self {
        Self(Mutex::new(Sound {
            frames: VecDeque::new(),
            spare: Vec::new(),
            waiting: [0; 2],
            next: [0; 2],
            after_pause: [false; 2],
            paused: false,
            over: false,
            shut: false,
            open: false,
            opened: false,
            reader: None,
            kept_at: None,
            then: None,
        }))
    }

    /// Never waits for the plugin, only for whoever takes frames out, which is
    /// quick.
    fn push(&self, side: Side, samples: &[i16], silent: bool, ended_us: u64) {
        let mut sound = lock(&self.0);
        if sound.paused || sound.over {
            return;
        }
        let at = side as usize;
        while sound.waiting[at] + samples.len() > SAMPLES {
            let Some(lost) = sound.frames.pop_front() else {
                break;
            };
            sound.let_go(lost);
        }
        let mut copy = sound.spare.pop().unwrap_or_default();
        copy.clear();
        match silent {
            true => copy.resize(samples.len(), 0),
            false => copy.extend_from_slice(samples),
        }
        let number = sound.next[at];
        sound.next[at] = number.wrapping_add(1);
        sound.waiting[at] += copy.len();
        let after_pause = std::mem::take(&mut sound.after_pause[at]);
        sound.kept_at = Some(tokio::time::Instant::now());
        sound.frames.push_back(Frame {
            side,
            after_pause,
            number,
            ended_us,
            samples: copy,
        });
        if let Some(reader) = sound.reader.take() {
            drop(sound);
            reader.wake();
        }
    }

    /// No more comes. `then` is told once what waits was read, or at once when
    /// nobody reads. Answers whether it was not opened yet and waits for that,
    /// until [`Self::give_up`].
    fn end(&self, then: Option<Box<dyn FnOnce() + Send>>) -> bool {
        let mut sound = lock(&self.0);
        sound.over = true;
        let waits = then.is_some() && !sound.opened && !sound.paused && !sound.frames.is_empty();
        let now = if sound.open || waits {
            sound.then = then;
            None
        } else {
            sound.frames.clear();
            then
        };
        let reader = sound.reader.take();
        drop(sound);
        if let Some(reader) = reader {
            reader.wake();
        }
        if let Some(then) = now {
            then();
        }
        waits
    }

    /// Nothing that waits is given out, and no more comes: not in this call.
    fn shut(&self) {
        let mut sound = lock(&self.0);
        (sound.over, sound.shut) = (true, true);
        sound.frames.clear();
        sound.spare.clear();
        sound.waiting = [0; 2];
        let (reader, then) = (sound.reader.take(), sound.then.take());
        drop(sound);
        if let Some(reader) = reader {
            reader.wake();
        }
        if let Some(then) = then {
            then();
        }
    }

    /// Whether the plugin gets what is said now, be it that it reads it at once
    /// or that it waits for it, or got something just before it paused: one that
    /// pauses many times a second hears the call all the same.
    fn hears(&self) -> bool {
        let sound = lock(&self.0);
        let lately = |at: tokio::time::Instant| at.elapsed() < MARKED;
        !sound.over && (!sound.paused || sound.kept_at.is_some_and(lately))
    }

    /// Nobody came for what waited after the end.
    fn give_up(&self) {
        let mut sound = lock(&self.0);
        if sound.open {
            return;
        }
        sound.frames.clear();
        let then = sound.then.take();
        drop(sound);
        if let Some(then) = then {
            then();
        }
    }
}

impl Sound {
    fn let_go(&mut self, frame: Frame) {
        self.waiting[frame.side as usize] -= frame.samples.len();
        self.spare.push(frame.samples);
    }
}

/// The frames of a call as a plugin reads them. One at a time.
pub struct Listening(Arc<Queue>);

impl Stream for Listening {
    type Item = Vec<u8>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Vec<u8>>> {
        let mut sound = lock(&self.0.0);
        let mut bytes = Vec::new();
        while bytes.len() < PIECE
            && let Some(frame) = sound.frames.pop_front()
        {
            frame.write(&mut bytes);
            sound.let_go(frame);
        }
        if !bytes.is_empty() {
            return Poll::Ready(Some(bytes));
        }
        if sound.over {
            return Poll::Ready(None);
        }
        sound.reader = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        let mut sound = lock(&self.0.0);
        sound.open = false;
        sound.reader = None;
        let then = sound.then.take();
        drop(sound);
        if let Some(then) = then {
            then();
        }
    }
}

/// Why there is no sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoSound {
    /// The call is over, or was set up without the tap for this plugin.
    Gone,
    /// It has a stream of this call open.
    Busy,
}

impl Calls {
    /// The same as [`tap`] for these plugins.
    pub(super) fn tap(
        self: &Arc<Self>,
        generation: u64,
        plugins: Vec<String>,
        microphone: async_channel::Receiver<Vec<i16>>,
        speaker: async_channel::Sender<Vec<i16>>,
    ) -> Ends<Vec<i16>> {
        let call = self.expect(generation, plugins);
        let ends = Arc::new(AtomicUsize::new(2));
        let done = move |ends: Arc<AtomicUsize>, calls: Weak<Self>| {
            // The worker ends one that came up, once it is filed.
            if ends.fetch_sub(1, Ordering::AcqRel) == 1
                && let Some(calls) = calls.upgrade()
                && let Some(call) = calls.call(generation)
                && (!call.active.load(Ordering::Relaxed) || call.is_shut())
            {
                calls.end(generation, |_| None);
            }
        };

        // The microphone's queue keeps its newest frames, as `call_audio`'s
        // does: one the engine is not reading yet is let go, never waited on.
        let (to_engine, engine_microphone) = async_channel::bounded::<Vec<i16>>(4);
        let drain = engine_microphone.clone();
        let (tapped, end, calls) = (Arc::clone(&call), Arc::clone(&ends), Arc::downgrade(self));
        tokio::spawn(async move {
            while let Ok(frame) = microphone.recv().await {
                tapped.offer(Side::Ours, &frame, clock_ns() / 1000);
                // Only `drain` is left: the engine let its end go.
                if to_engine.receiver_count() <= 1 {
                    break;
                }
                if let Err(async_channel::TrySendError::Full(frame)) = to_engine.try_send(frame) {
                    let _ = drain.try_recv();
                    let _ = to_engine.try_send(frame);
                }
            }
            done(end, calls);
        });

        // The engine drops a frame when the speaker's queue is full, and so does
        // the tap: the queue stays as deep as `call_audio` chose.
        let (engine_speaker, from_engine) = async_channel::bounded::<Vec<i16>>(1);
        let calls = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Ok(frame) = from_engine.recv().await {
                call.offer(Side::Theirs, &frame, clock_ns() / 1000);
                if let Err(async_channel::TrySendError::Closed(_)) = speaker.try_send(frame) {
                    break;
                }
            }
            done(ends, calls);
        });
        (engine_microphone, engine_speaker)
    }

    fn expect(&self, generation: u64, plugins: Vec<String>) -> Arc<Tapped> {
        let queues = plugins
            .into_iter()
            .map(|plugin| (plugin, Arc::new(Queue::new())));
        let call = Arc::new(Tapped {
            queues: queues.collect(),
            muted: AtomicBool::new(false),
            active: AtomicBool::new(false),
        });
        lock(&self.0).insert(generation, Arc::clone(&call));
        call
    }

    /// A call that has no devices, for a story.
    pub(super) fn expect_for_story(&self, generation: u64, plugins: Vec<String>) {
        self.expect(generation, plugins);
    }

    /// A call these plugins listen to.
    #[cfg(any(test, feature = "demo"))]
    pub(super) fn heard_for_demo(&self, generation: u64, plugins: Vec<String>) {
        let call = self.expect(generation, plugins);
        call.active.store(true, Ordering::Relaxed);
    }

    /// Sound that no device gave, from this moment of the clock on.
    pub(super) fn offer_for_story(
        &self,
        generation: u64,
        side: Side,
        seconds: u32,
        from_us: u64,
        after_pause: bool,
    ) {
        /// Samples of a frame, and microseconds.
        const FRAME: (usize, u64) = (800, 50_000);
        let Some(call) = self.call(generation) else {
            return;
        };
        if after_pause {
            for queue in call.queues.values() {
                lock(&queue.0).after_pause = [true; 2];
            }
        }
        // A tone, so that it is not taken for silence.
        let samples: [i16; FRAME.0] =
            std::array::from_fn(|at| if at / 20 % 2 == 0 { 3_000 } else { -3_000 });
        for number in 1..=u64::from(seconds) * 1_000_000 / FRAME.1 {
            call.offer(side, &samples, from_us + number * FRAME.1);
        }
    }

    fn call(&self, generation: u64) -> Option<Arc<Tapped>> {
        lock(&self.0).get(&generation).cloned()
    }

    fn queue(&self, generation: u64, plugin: &str) -> Option<Arc<Queue>> {
        let queue = self.call(generation)?.queues.get(plugin).cloned()?;
        let is_shut = lock(&queue.0).shut;
        (!is_shut).then_some(queue)
    }

    /// Both ends of the call talk now, or the user muted or unmuted it.
    pub(super) fn follow(&self, generation: u64, active: bool, muted: bool) {
        if let Some(call) = self.call(generation) {
            call.muted.store(muted, Ordering::Relaxed);
            call.active.fetch_or(active, Ordering::Relaxed);
        }
    }

    /// Whether the call was set up for this plugin to hear, and it still may.
    pub(super) fn has(&self, generation: u64, plugin: &str) -> bool {
        self.queue(generation, plugin).is_some()
    }

    /// The call is over: each plugin's stream ends once it was read, also one
    /// that a starting instance opens only now. `then` says what happens
    /// afterwards, by plugin. Answers whether one may still be opened.
    pub(super) fn end(
        self: &Arc<Self>,
        generation: u64,
        then: impl Fn(&str) -> Option<Box<dyn FnOnce() + Send>>,
    ) -> bool {
        let Some(call) = self.call(generation) else {
            return false;
        };
        let mut waits = false;
        for (plugin, queue) in &call.queues {
            // Whoever was shut out is told of the end by who ends the call.
            if !lock(&queue.0).shut {
                waits |= queue.end(then(plugin));
            }
        }
        if !waits {
            lock(&self.0).remove(&generation);
            return false;
        }
        let calls = Arc::downgrade(self);
        let give_up = move || {
            let calls = calls.upgrade();
            let call = calls.and_then(|calls| lock(&calls.0).remove(&generation));
            for queue in call.iter().flat_map(|call| call.queues.values()) {
                queue.give_up();
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn(async move {
                tokio::time::sleep(LATE).await;
                give_up();
            })),
            // A story has none.
            Err(_) => drop(std::thread::spawn(move || {
                std::thread::sleep(LATE);
                give_up();
            })),
        }
        waits
    }

    /// The plugin may not listen to this call any more.
    pub(super) fn shut_out(&self, generation: u64, plugin: &str) {
        if let Some(queue) = self.queue(generation, plugin) {
            queue.shut();
        }
    }

    /// The plugin stopped, or another version took its place: it hears no more of
    /// any call that is up, nor what waited for it. The calls go on.
    pub(super) fn silence(&self, plugin: &str) {
        let calls: Vec<_> = lock(&self.0).values().cloned().collect();
        for queue in calls.iter().filter_map(|call| call.queues.get(plugin)) {
            queue.shut();
        }
    }

    pub(super) fn listen(&self, generation: u64, plugin: &str) -> Result<Listening, NoSound> {
        let queue = self.queue(generation, plugin).ok_or(NoSound::Gone)?;
        {
            let mut sound = lock(&queue.0);
            if sound.over && sound.frames.is_empty() {
                return Err(NoSound::Gone);
            }
            if sound.open {
                return Err(NoSound::Busy);
            }
            (sound.open, sound.opened) = (true, true);
        }
        Ok(Listening(queue))
    }

    pub(super) fn pause(&self, generation: u64, plugin: &str, paused: bool) -> Result<(), NoSound> {
        let queue = self.queue(generation, plugin).ok_or(NoSound::Gone)?;
        let mut sound = lock(&queue.0);
        if sound.paused && !paused {
            sound.after_pause = [true; 2];
        }
        sound.paused = paused;
        Ok(())
    }

    /// The plugins that hear what is said in the call now. One that does not
    /// read it is among them: it can still open what waits for it.
    pub(super) fn listeners(&self, generation: u64) -> Vec<String> {
        let call = self.call(generation);
        let call = call.filter(|call| call.active.load(Ordering::Relaxed));
        let queues = call.iter().flat_map(|call| &call.queues);
        queues
            .filter(|(_, queue)| queue.hears())
            .map(|(plugin, _)| plugin.clone())
            .collect()
    }

    /// Whether a plugin has the sound of a call open.
    pub(super) fn is_open(&self, plugin: &str) -> bool {
        let calls = lock(&self.0);
        let mut queues = calls.values().filter_map(|call| call.queues.get(plugin));
        queues.any(|queue| lock(&queue.0).open)
    }
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
