//! The tap on a call's audio and the thread that records it.
//!
//! [`tap`] sits between the call's devices and the engine: the microphone's
//! frames (after the echo canceller) on their way to the engine, and the
//! engine's frames on their way to the speaker. It hands each one on at once
//! and, while a [`Recording`] is attached, offers a copy to the recorder's
//! queue with `try_send`: a full queue drops the copy, never the call's audio,
//! and nothing in the tap waits or touches the disk. The recorder's own thread
//! lines the two sides up on one clock, mixes or interleaves them, and encodes
//! Opus into an Ogg file as it goes, a page a second, so a crash loses at most
//! the last second.
//!
//! The tap exists only for calls set up while recording was on
//! ([`set_armed`]): with the feature off a call's channels are untouched.

use std::collections::{HashMap, VecDeque};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use super::Channels;

/// The call's audio clock: 16 kHz.
pub const RATE: u32 = crate::call_audio::RATE;
/// Samples in one Opus packet per channel: 20 ms.
const OPUS_FRAME: usize = (RATE as usize) / 50;
/// An Opus packet's length on Ogg's 48 kHz granule clock.
const GRANULE_PER_PACKET: u64 = 960;
/// Packets in one Ogg page: one second.
const PACKETS_PER_PAGE: u64 = 50;
/// How many frames the recorder may fall behind before copies are dropped.
const QUEUE: usize = 512;
/// How far a side may run behind the clock before silence takes its place:
/// a side that is late by less is only jittery and is appended where it is.
const SLACK: Duration = Duration::from_millis(300);
/// How long the writer waits for a late side before writing silence for it.
const LAG: Duration = Duration::from_secs(1);
const SERIAL: u32 = 0x5041_524c;

/// Whether calls set up from now on get a tap.
static ARMED: AtomicBool = AtomicBool::new(false);

fn taps() -> &'static Mutex<HashMap<u64, Arc<Tap>>> {
    static TAPS: OnceLock<Mutex<HashMap<u64, Arc<Tap>>>> = OnceLock::new();
    TAPS.get_or_init(Default::default)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Turns the tap on or off for the calls set up from now on. A call already
/// up keeps what it had.
pub fn set_armed(armed: bool) {
    ARMED.store(armed, Ordering::Relaxed);
}

/// Which side of the call a frame is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Our microphone.
    Me = 0,
    /// What the call plays: the other person, or everyone else in a group.
    Them = 1,
}

struct Frame {
    side: Side,
    samples: Vec<i16>,
    at: Instant,
}

/// One call's tap.
#[derive(Default)]
struct Tap {
    sink: Mutex<Option<mpsc::SyncSender<Frame>>>,
    muted: AtomicBool,
    paused: AtomicBool,
    /// The forwarding tasks still running.
    live: AtomicUsize,
    /// Whether a recording holds the tap, which keeps it registered after the
    /// call's channels closed until the recording is stopped.
    recording: AtomicBool,
}

impl Tap {
    fn offer(&self, side: Side, frame: &[i16]) {
        if self.paused.load(Ordering::Relaxed) {
            return;
        }
        let sink = lock(&self.sink);
        let Some(sink) = sink.as_ref() else {
            return;
        };
        // What the user muted is not recorded: our side becomes silence, so
        // the two sides stay lined up.
        let samples = if side == Side::Me && self.muted.load(Ordering::Relaxed) {
            vec![0; frame.len()]
        } else {
            frame.to_vec()
        };
        let _ = sink.try_send(Frame {
            side,
            samples,
            at: Instant::now(),
        });
    }

    /// A forwarding task ended; the last one lets an unused tap go.
    fn forwarder_done(&self, generation: u64) {
        if self.live.fetch_sub(1, Ordering::AcqRel) == 1 && !self.recording.load(Ordering::Acquire)
        {
            lock(taps()).remove(&generation);
        }
    }
}

/// Puts a tap between a call's devices and its engine, when recording is
/// armed, and returns the channels to hand the engine instead. Must run on the
/// call's tokio runtime. `generation` is the call's ([`crate::calls`]).
pub fn tap(
    generation: u64,
    microphone: async_channel::Receiver<Vec<i16>>,
    speaker: async_channel::Sender<Vec<i16>>,
) -> (
    async_channel::Receiver<Vec<i16>>,
    async_channel::Sender<Vec<i16>>,
) {
    tap_if(
        ARMED.load(Ordering::Relaxed),
        generation,
        microphone,
        speaker,
    )
}

fn tap_if(
    armed: bool,
    generation: u64,
    microphone: async_channel::Receiver<Vec<i16>>,
    speaker: async_channel::Sender<Vec<i16>>,
) -> (
    async_channel::Receiver<Vec<i16>>,
    async_channel::Sender<Vec<i16>>,
) {
    if !armed {
        return (microphone, speaker);
    }
    let tap = Arc::new(Tap::default());
    tap.live.store(2, Ordering::Release);
    lock(taps()).insert(generation, Arc::clone(&tap));

    // The microphone's queue keeps its newest frames, as `call_audio`'s does:
    // a frame the engine is not reading yet is let go, never waited on.
    let (to_engine, engine_microphone) = async_channel::bounded::<Vec<i16>>(4);
    let drain = engine_microphone.clone();
    let mic_tap = Arc::clone(&tap);
    tokio::spawn(async move {
        while let Ok(frame) = microphone.recv().await {
            mic_tap.offer(Side::Me, &frame);
            // Only our own `drain` left: the engine let its end go.
            if to_engine.receiver_count() <= 1 {
                break;
            }
            if let Err(async_channel::TrySendError::Full(frame)) = to_engine.try_send(frame) {
                let _ = drain.try_recv();
                let _ = to_engine.try_send(frame);
            }
        }
        mic_tap.forwarder_done(generation);
    });

    // The engine drops a frame when the speaker's queue is full; so does the
    // tap, so the queue's depth stays what `call_audio` chose.
    let (engine_speaker, from_engine) = async_channel::bounded::<Vec<i16>>(1);
    let speaker_tap = Arc::clone(&tap);
    tokio::spawn(async move {
        while let Ok(frame) = from_engine.recv().await {
            speaker_tap.offer(Side::Them, &frame);
            if let Err(async_channel::TrySendError::Closed(_)) = speaker.try_send(frame) {
                break;
            }
        }
        speaker_tap.forwarder_done(generation);
    });
    (engine_microphone, engine_speaker)
}

/// What a finished recording left.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub path: PathBuf,
    /// Seconds of audio written.
    pub seconds: u64,
}

/// A call being recorded into a file.
pub struct Recording {
    generation: u64,
    tap: Arc<Tap>,
    thread: Option<std::thread::JoinHandle<Result<Summary, String>>>,
}

impl Recording {
    /// Starts recording the call with this generation into `path`, if the
    /// call has a tap. `muted` is the call's state at the start.
    pub fn start(
        generation: u64,
        path: &Path,
        channels: Channels,
        muted: bool,
    ) -> Option<Result<Self, String>> {
        let tap = lock(taps()).get(&generation).cloned()?;
        Some(Self::attach(generation, tap, path, channels, muted))
    }

    fn attach(
        generation: u64,
        tap: Arc<Tap>,
        path: &Path,
        channels: Channels,
        muted: bool,
    ) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("Could not create the recordings folder: {error}"))?;
        }
        let file = std::fs::File::create(path)
            .map_err(|error| format!("Could not create the recording: {error}"))?;
        let encoder = OggOpus::new(BufWriter::new(file), channels)?;
        let (sender, frames) = mpsc::sync_channel(QUEUE);
        tap.muted.store(muted, Ordering::Relaxed);
        tap.paused.store(false, Ordering::Relaxed);
        tap.recording.store(true, Ordering::Release);
        *lock(&tap.sink) = Some(sender);
        let writer_tap = Arc::clone(&tap);
        let path = path.to_path_buf();
        let thread = std::thread::Builder::new()
            .name("call-recorder".into())
            .spawn(move || write(frames, &writer_tap, encoder, channels, path))
            .map_err(|error| format!("Could not start the recorder: {error}"))?;
        Ok(Self {
            generation,
            tap,
            thread: Some(thread),
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn set_paused(&self, paused: bool) {
        self.tap.paused.store(paused, Ordering::Relaxed);
    }

    pub fn paused(&self) -> bool {
        self.tap.paused.load(Ordering::Relaxed)
    }

    pub fn set_muted(&self, muted: bool) {
        self.tap.muted.store(muted, Ordering::Relaxed);
    }

    /// Ends the recording and waits for the file to be closed.
    pub fn stop(mut self) -> Result<Summary, String> {
        self.detach();
        match self.thread.take().map(std::thread::JoinHandle::join) {
            Some(Ok(result)) => result,
            Some(Err(_)) => Err("The recorder stopped unexpectedly".to_owned()),
            None => Err("The recording was already stopped".to_owned()),
        }
    }

    fn detach(&self) {
        // Dropping the only sender ends the writer's loop.
        *lock(&self.tap.sink) = None;
        self.tap.recording.store(false, Ordering::Release);
        if self.tap.live.load(Ordering::Acquire) == 0 {
            lock(taps()).remove(&self.generation);
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.detach();
        }
    }
}

/// The recorder's loop: lines the frames up, encodes them, and closes the
/// file once the tap lets go.
fn write<W: Write>(
    frames: mpsc::Receiver<Frame>,
    tap: &Tap,
    mut encoder: OggOpus<W>,
    channels: Channels,
    path: PathBuf,
) -> Result<Summary, String> {
    let mut timeline = Timeline::default();
    let mut paused = false;
    loop {
        let now_paused = tap.paused.load(Ordering::Relaxed);
        if now_paused != paused {
            paused = now_paused;
            if paused {
                encoder.push(&timeline.flush(channels))?;
            } else {
                timeline.resume();
            }
        }
        match frames.recv_timeout(Duration::from_millis(100)) {
            Ok(frame) if !paused => timeline.push(frame.side, &frame.samples, frame.at),
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if !paused {
            encoder.push(&timeline.take(Instant::now(), channels))?;
        }
    }
    encoder.push(&timeline.flush(channels))?;
    let samples = encoder.finish()?;
    Ok(Summary {
        path,
        seconds: samples / u64::from(RATE),
    })
}

/// The two sides on one clock.
///
/// Each side's frames are placed where their arrival says they belong: one
/// that comes after a gap (a side that went quiet, or a pause in the engine's
/// output) is preceded by silence, one that is only a little late is appended
/// where its side ended. What both sides cover, or what the clock has passed
/// by more than [`LAG`], is handed to the encoder.
#[derive(Default)]
struct Timeline {
    /// When the timeline's sample [`Self::offset`] was: the first frame's
    /// start, or a resume.
    origin: Option<Instant>,
    offset: u64,
    /// Where each side's audio ends, in samples since the start.
    cursor: [u64; 2],
    /// Each side's samples from [`Self::written`] on.
    buffers: [VecDeque<i16>; 2],
    /// Samples already handed to the encoder.
    written: u64,
}

fn samples_in(duration: Duration) -> u64 {
    (duration.as_secs_f64() * f64::from(RATE)) as u64
}

impl Timeline {
    /// The sample the clock is at.
    fn clock(&self, at: Instant) -> u64 {
        match self.origin {
            Some(origin) => self.offset + samples_in(at.saturating_duration_since(origin)),
            None => self.offset,
        }
    }

    fn push(&mut self, side: Side, samples: &[i16], at: Instant) {
        let length = samples.len() as u64;
        if self.origin.is_none() {
            let span = Duration::from_secs_f64(length as f64 / f64::from(RATE));
            self.origin = Some(at.checked_sub(span).unwrap_or(at));
        }
        let index = side as usize;
        let start = self.clock(at).saturating_sub(length);
        let begin = if start > self.cursor[index] + samples_in(SLACK) {
            start
        } else {
            self.cursor[index]
        };
        let buffer = &mut self.buffers[index];
        buffer.extend(std::iter::repeat_n(
            0,
            (begin - self.cursor[index]) as usize,
        ));
        buffer.extend(samples.iter().copied());
        self.cursor[index] = begin + length;
    }

    /// Hands on what both sides cover, or what the clock has long passed.
    fn take(&mut self, now: Instant, channels: Channels) -> Vec<i16> {
        let behind = self.clock(now).saturating_sub(samples_in(LAG));
        let ready = self
            .cursor
            .iter()
            .map(|cursor| (*cursor).max(behind))
            .min()
            .unwrap_or(0);
        self.drain_to(ready, channels)
    }

    /// Hands on everything there is, the shorter side padded with silence.
    fn flush(&mut self, channels: Channels) -> Vec<i16> {
        let end = self.cursor.iter().copied().max().unwrap_or(0);
        self.drain_to(end, channels)
    }

    /// After a pause, the clock goes on from where the audio stopped.
    fn resume(&mut self) {
        let end = self.cursor.iter().copied().max().unwrap_or(0);
        self.cursor = [end; 2];
        self.offset = end;
        self.origin = Some(Instant::now());
    }

    fn drain_to(&mut self, ready: u64, channels: Channels) -> Vec<i16> {
        if ready <= self.written {
            return Vec::new();
        }
        let count = (ready - self.written) as usize;
        for (index, buffer) in self.buffers.iter_mut().enumerate() {
            if buffer.len() < count {
                buffer.resize(count, 0);
                self.cursor[index] = self.cursor[index].max(ready);
            }
        }
        let [me, them] = &mut self.buffers;
        let out = match channels {
            Channels::Mono => me
                .drain(..count)
                .zip(them.drain(..count))
                .map(|(me, them)| (i32::from(me) + i32::from(them)).clamp(-32768, 32767) as i16)
                .collect(),
            Channels::Stereo => me
                .drain(..count)
                .zip(them.drain(..count))
                .flat_map(|(me, them)| [me, them])
                .collect(),
        };
        self.written = ready;
        out
    }
}

/// An Ogg Opus stream written as it is encoded.
struct OggOpus<W: Write> {
    encoder: opus::Encoder,
    writer: ogg::PacketWriter<'static, W>,
    channels: usize,
    pending: Vec<i16>,
    packets: u64,
    pre_skip: u64,
    /// Samples per channel taken in.
    samples: u64,
    /// The granule of the last page closed: the end's may not go below it.
    page_granule: u64,
}

impl<W: Write> OggOpus<W> {
    fn new(output: W, channels: Channels) -> Result<Self, String> {
        let layout = match channels {
            Channels::Mono => opus::Channels::Mono,
            Channels::Stereo => opus::Channels::Stereo,
        };
        let failed = |error: opus::Error| format!("Could not start the encoder: {error}");
        let mut encoder =
            opus::Encoder::new(RATE, layout, opus::Application::Voip).map_err(failed)?;
        let bitrate = match channels {
            Channels::Mono => 24_000,
            Channels::Stereo => 32_000,
        };
        encoder
            .set_bitrate(opus::Bitrate::Bits(bitrate))
            .map_err(failed)?;
        // Ogg counts on a 48 kHz clock whatever the input's rate.
        let pre_skip = u64::try_from(encoder.get_lookahead().map_err(failed)?.max(0)).unwrap_or(0)
            * u64::from(48_000 / RATE);
        let mut writer = ogg::PacketWriter::new(output);
        let io = |error: std::io::Error| format!("Could not write the recording: {error}");
        writer
            .write_packet(
                opus_head(channels.count(), pre_skip as u16),
                SERIAL,
                ogg::PacketWriteEndInfo::EndPage,
                0,
            )
            .map_err(io)?;
        writer
            .write_packet(opus_tags(), SERIAL, ogg::PacketWriteEndInfo::EndPage, 0)
            .map_err(io)?;
        Ok(Self {
            encoder,
            writer,
            channels: usize::from(channels.count()),
            pending: Vec::new(),
            packets: 0,
            pre_skip,
            samples: 0,
            page_granule: 0,
        })
    }

    fn push(&mut self, interleaved: &[i16]) -> Result<(), String> {
        self.samples += (interleaved.len() / self.channels) as u64;
        self.pending.extend_from_slice(interleaved);
        let frame = OPUS_FRAME * self.channels;
        while self.pending.len() >= frame {
            let chunk: Vec<i16> = self.pending.drain(..frame).collect();
            self.packet(&chunk, false)?;
        }
        Ok(())
    }

    fn packet(&mut self, chunk: &[i16], last: bool) -> Result<(), String> {
        let mut out = vec![0_u8; 4000];
        let written = self
            .encoder
            .encode(chunk, &mut out)
            .map_err(|error| format!("Could not encode the recording: {error}"))?;
        out.truncate(written);
        self.packets += 1;
        let granule = if last {
            (self.pre_skip + self.samples * u64::from(48_000 / RATE)).max(self.page_granule)
        } else {
            self.packets * GRANULE_PER_PACKET
        };
        let end = if last {
            ogg::PacketWriteEndInfo::EndStream
        } else if self.packets.is_multiple_of(PACKETS_PER_PAGE) {
            ogg::PacketWriteEndInfo::EndPage
        } else {
            ogg::PacketWriteEndInfo::NormalPacket
        };
        let io = |error: std::io::Error| format!("Could not write the recording: {error}");
        self.writer
            .write_packet(out, SERIAL, end, granule)
            .map_err(io)?;
        if !matches!(end, ogg::PacketWriteEndInfo::NormalPacket) {
            self.page_granule = granule;
            // A page a second reaches the disk, so a crash keeps the rest.
            self.writer.inner_mut().flush().map_err(io)?;
        }
        Ok(())
    }

    /// Closes the stream: the last packet carries the rest and the lookahead,
    /// and the last granule trims the padding. Returns the samples written.
    fn finish(mut self) -> Result<u64, String> {
        let frame = OPUS_FRAME * self.channels;
        let mut rest = std::mem::take(&mut self.pending);
        if !rest.is_empty() {
            rest.resize(frame, 0);
            self.packet(&rest, false)?;
        }
        // The encoder's lookahead still holds audio: a frame of silence
        // flushes it, and the last granule trims what is padding.
        self.packet(&vec![0; frame], true)?;
        Ok(self.samples)
    }
}

fn opus_head(channels: u8, pre_skip: u16) -> Vec<u8> {
    let mut head = Vec::with_capacity(19);
    head.extend_from_slice(b"OpusHead");
    head.push(1);
    head.push(channels);
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&RATE.to_le_bytes());
    head.extend_from_slice(&0_i16.to_le_bytes());
    head.push(0);
    head
}

fn opus_tags() -> Vec<u8> {
    let vendor = crate::brand::NAME.as_bytes();
    let mut tags = Vec::with_capacity(16 + vendor.len());
    tags.extend_from_slice(b"OpusTags");
    tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags.extend_from_slice(vendor);
    tags.extend_from_slice(&0_u32.to_le_bytes());
    tags
}

/// How long a recording lasts, by its packets (each is 20 ms). Reads a file
/// cut short by a crash too.
pub fn duration(path: &Path) -> Result<u64, String> {
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut reader = ogg::PacketReader::new(std::io::BufReader::new(file));
    let mut packets = 0_u64;
    while let Ok(Some(_)) = reader.read_packet() {
        packets += 1;
    }
    Ok(packets.saturating_sub(2) / 50)
}

/// Cuts a recording into files of at most `seconds` each, beside it, for a
/// provider that limits a request's size. A recording that fits is returned
/// as it is, with nothing written. The parts are named `<stem>.part-NN.ogg`;
/// the caller removes them once they are sent.
pub fn split(path: &Path, seconds: u32) -> Result<Vec<PathBuf>, String> {
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut reader = ogg::PacketReader::new(std::io::BufReader::new(file));
    let read = |reader: &mut ogg::PacketReader<_>| match reader.read_packet() {
        Ok(packet) => Ok(packet.map(|packet| packet.data)),
        // A file cut short by a crash ends where its last whole page did.
        Err(ogg::OggReadError::ReadError(error))
            if error.kind() != std::io::ErrorKind::UnexpectedEof =>
        {
            Err(error.to_string())
        }
        Err(_) => Ok(None),
    };
    let Some(head) = read(&mut reader)? else {
        return Err("The recording is empty".to_owned());
    };
    if !head.starts_with(b"OpusHead") {
        return Err("The recording is not Opus".to_owned());
    }
    let _tags = read(&mut reader)?;
    let per_part = u64::from(seconds) * 50;
    let mut parts: Vec<Vec<Vec<u8>>> = vec![Vec::new()];
    while let Some(packet) = read(&mut reader)? {
        if parts
            .last()
            .is_some_and(|part| part.len() as u64 >= per_part)
        {
            parts.push(Vec::new());
        }
        if let Some(part) = parts.last_mut() {
            part.push(packet);
        }
    }
    if parts.len() == 1 {
        return Ok(vec![path.to_path_buf()]);
    }
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "call".to_owned());
    let mut written = Vec::new();
    for (index, packets) in parts.into_iter().enumerate() {
        let target = path.with_file_name(format!("{stem}.part-{:02}.ogg", index + 1));
        let result = write_part(&target, &head, &packets);
        if let Err(error) = result {
            for part in &written {
                let _ = std::fs::remove_file(part);
            }
            return Err(error);
        }
        written.push(target);
    }
    Ok(written)
}

fn write_part(target: &Path, head: &[u8], packets: &[Vec<u8>]) -> Result<(), String> {
    let io = |error: std::io::Error| format!("Could not write a part of the recording: {error}");
    let file = std::fs::File::create(target).map_err(io)?;
    let mut writer = ogg::PacketWriter::new(BufWriter::new(file));
    writer
        .write_packet(head.to_vec(), SERIAL, ogg::PacketWriteEndInfo::EndPage, 0)
        .map_err(io)?;
    writer
        .write_packet(opus_tags(), SERIAL, ogg::PacketWriteEndInfo::EndPage, 0)
        .map_err(io)?;
    for (index, packet) in packets.iter().enumerate() {
        let number = index as u64 + 1;
        let end = if number == packets.len() as u64 {
            ogg::PacketWriteEndInfo::EndStream
        } else if number.is_multiple_of(PACKETS_PER_PAGE) {
            ogg::PacketWriteEndInfo::EndPage
        } else {
            ogg::PacketWriteEndInfo::NormalPacket
        };
        writer
            .write_packet(packet.clone(), SERIAL, end, number * GRANULE_PER_PACKET)
            .map_err(io)?;
    }
    writer.into_inner().flush().map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(samples: usize, level: i16) -> Vec<i16> {
        (0..samples)
            .map(|index| {
                let phase = index as f32 * 440.0 * std::f32::consts::TAU / RATE as f32;
                (phase.sin() * f32::from(level)) as i16
            })
            .collect()
    }

    #[test]
    fn the_two_sides_are_lined_up_on_one_clock() {
        let start = Instant::now();
        let mut timeline = Timeline::default();
        let frame = 960; // 60 ms
        let step = Duration::from_millis(60);
        for index in 1..=10_u32 {
            let at = start + step * index;
            timeline.push(Side::Me, &vec![100; frame], at);
            timeline.push(Side::Them, &vec![-100; frame], at);
        }
        let out = timeline.flush(Channels::Stereo);
        assert_eq!(out.len(), 2 * 10 * frame);
        assert!(out.chunks(2).all(|pair| pair == [100, -100]));
    }

    #[test]
    fn a_side_that_went_quiet_is_filled_with_silence() {
        let start = Instant::now();
        let mut timeline = Timeline::default();
        timeline.push(Side::Them, &vec![7; 960], start);
        // The other side says nothing for two seconds, then speaks again.
        timeline.push(Side::Them, &vec![9; 960], start + Duration::from_secs(2));
        let out = timeline.flush(Channels::Mono);
        let seconds = out.len() as f64 / f64::from(RATE);
        assert!((1.9..=2.2).contains(&seconds), "{seconds} s");
        assert_eq!(out[0], 7);
        assert_eq!(*out.last().unwrap(), 9);
        assert!(out[960..out.len() - 960].iter().all(|sample| *sample == 0));
    }

    #[test]
    fn mono_mixes_and_clips_both_sides() {
        let start = Instant::now();
        let mut timeline = Timeline::default();
        timeline.push(Side::Me, &[30_000, 5], start);
        timeline.push(Side::Them, &[30_000, -5], start);
        assert_eq!(timeline.flush(Channels::Mono), vec![32_767, 0]);
    }

    #[test]
    fn a_late_side_does_not_hold_the_other_forever() {
        let start = Instant::now();
        let mut timeline = Timeline::default();
        timeline.push(Side::Me, &vec![1; 1600], start + Duration::from_millis(100));
        // Nothing has come from the speaker at all.
        assert!(
            timeline
                .take(start + Duration::from_millis(200), Channels::Mono)
                .is_empty()
        );
        let later = timeline.take(start + Duration::from_secs(3), Channels::Mono);
        assert!(later.len() >= 1600);
    }

    #[test]
    fn a_pause_leaves_no_gap_behind() {
        let start = Instant::now();
        let mut timeline = Timeline::default();
        timeline.push(Side::Me, &vec![1; 960], start);
        timeline.push(Side::Them, &vec![1; 960], start);
        let before = timeline.flush(Channels::Mono).len();
        timeline.resume();
        let resumed = Instant::now();
        timeline.push(Side::Me, &vec![2; 960], resumed + Duration::from_millis(60));
        timeline.push(
            Side::Them,
            &vec![2; 960],
            resumed + Duration::from_millis(60),
        );
        let after = timeline.flush(Channels::Mono);
        assert_eq!(before, 960);
        assert_eq!(after.len(), 960, "nothing for the time paused");
    }

    fn record(dir: &Path, channels: Channels, seconds: usize) -> PathBuf {
        let path = dir.join("call.ogg");
        let file = std::fs::File::create(&path).unwrap();
        let mut encoder = OggOpus::new(BufWriter::new(file), channels).unwrap();
        let audio = tone(seconds * RATE as usize, 8_000);
        let interleaved: Vec<i16> = match channels {
            Channels::Mono => audio,
            Channels::Stereo => audio.iter().flat_map(|sample| [*sample, 0]).collect(),
        };
        for chunk in interleaved.chunks(1234) {
            encoder.push(chunk).unwrap();
        }
        assert_eq!(encoder.finish().unwrap(), (seconds * RATE as usize) as u64);
        path
    }

    #[test]
    fn a_recording_is_ogg_opus_that_the_voice_decoder_reads() {
        for channels in [Channels::Mono, Channels::Stereo] {
            let dir = tempfile::tempdir().unwrap();
            let path = record(dir.path(), channels, 2);
            let bytes = std::fs::read(&path).unwrap();
            assert!(bytes.starts_with(b"OggS"));
            let decoded = crate::voice::decode(&bytes).expect("decodes");
            let seconds = decoded.len() as f64 / f64::from(crate::voice::RATE);
            assert!((1.9..=2.1).contains(&seconds), "{channels:?}: {seconds} s");
            assert_eq!(duration(&path).unwrap(), 2);
        }
    }

    #[test]
    fn a_long_recording_is_cut_into_parts_and_a_short_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = record(dir.path(), Channels::Mono, 5);
        assert_eq!(split(&path, 10).unwrap(), vec![path.clone()]);
        let parts = split(&path, 2).unwrap();
        assert_eq!(parts.len(), 3);
        for part in &parts {
            assert!(
                part.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .contains(".part-")
            );
            let decoded = crate::voice::decode(&std::fs::read(part).unwrap()).expect("decodes");
            assert!(!decoded.is_empty());
        }
        assert_eq!(duration(&parts[0]).unwrap(), 2);
        assert_eq!(duration(&parts[2]).unwrap(), 1);
    }

    #[test]
    fn a_recording_cut_short_still_reads() {
        let dir = tempfile::tempdir().unwrap();
        let path = record(dir.path(), Channels::Mono, 3);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() * 2 / 3]).unwrap();
        assert!(duration(&path).unwrap() >= 1);
        assert!(!split(&path, 1).unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_tap_passes_the_call_through_and_records_a_copy() {
        let generation = 9_000_001;
        let (mic_in, mic_out) = async_channel::bounded::<Vec<i16>>(4);
        let (speaker_in, speaker_out) = async_channel::bounded::<Vec<i16>>(5);
        let (engine_mic, engine_speaker) = tap_if(true, generation, mic_out, speaker_in);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rec.ogg");
        let recording = Recording::start(generation, &path, Channels::Stereo, false)
            .expect("tapped")
            .unwrap();
        for _ in 0..20 {
            mic_in.send(tone(960, 4_000)).await.unwrap();
            assert_eq!(engine_mic.recv().await.unwrap().len(), 960);
            engine_speaker.send(tone(960, 2_000)).await.unwrap();
            assert_eq!(speaker_out.recv().await.unwrap().len(), 960);
        }
        recording.set_muted(true);
        mic_in.send(tone(960, 4_000)).await.unwrap();
        let _ = engine_mic.recv().await;
        drop(mic_in);
        drop(engine_speaker);
        let summary = tokio::task::spawn_blocking(move || recording.stop())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(summary.path, path);
        assert!(summary.seconds >= 1);
        let decoded = crate::voice::decode(&std::fs::read(&path).unwrap()).unwrap();
        assert!(decoded.iter().any(|sample| sample.abs() > 0.01));
        // Both ends gone and the recording stopped: the tap is let go.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!lock(taps()).contains_key(&generation));
    }

    #[tokio::test]
    async fn without_arming_the_calls_channels_are_untouched() {
        let (_mic_in, mic_out) = async_channel::bounded::<Vec<i16>>(4);
        let (speaker_in, _speaker_out) = async_channel::bounded::<Vec<i16>>(5);
        let (engine_mic, engine_speaker) =
            tap_if(false, 9_000_002, mic_out.clone(), speaker_in.clone());
        assert!(engine_mic.same_channel(&mic_out));
        assert!(engine_speaker.same_channel(&speaker_in));
        assert!(Recording::start(9_000_002, Path::new("x.ogg"), Channels::Mono, false).is_none());
    }
}
