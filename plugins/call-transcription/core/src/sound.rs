//! A call's two sides on one clock.
//!
//! Each side's frames are placed where their numbers and the clock say they
//! belong: what was lost, and a side that went quiet, become silence; a frame
//! that is only a little late is appended where its side ended. What both
//! sides cover, or what the clock has passed by more than [`LAG`], is handed
//! on to be encoded.

use std::collections::VecDeque;

use parlo_plugin_types::{Frame, Side};

use crate::Channels;

/// The call's audio clock: 16 kHz.
pub const RATE: u32 = Frame::RATE;
/// How far a side may run behind the clock before silence takes its place: a
/// side that is late by less is only jittery.
const SLACK: u64 = RATE as u64 * 3 / 10;
/// How long a late side is waited for before silence is written for it: a
/// frame more than [`SLACK`]. A crash loses this much and a page of the file,
/// together under a second.
const LAG: u64 = RATE as u64 * 4 / 10;
/// Two frames after a pause that are closer than this are of the same one.
const ONE_PAUSE_US: u64 = 1_000_000;
/// Longer without a sound of either side, the computer slept: that time is
/// left out, as a pause is.
const ASLEEP: u64 = RATE as u64 * 60;

fn samples_in(us: u64) -> u64 {
    us.saturating_mul(u64::from(RATE)) / 1_000_000
}

fn us_of(samples: u64) -> u64 {
    samples * 1_000_000 / u64::from(RATE)
}

#[derive(Default)]
pub struct Timeline {
    channels: Channels,
    /// When the sample [`Self::offset`] was, in microseconds: the start of the
    /// first frame, or of the first one after a pause.
    origin: Option<u64>,
    offset: u64,
    /// When the last pause was seen to end.
    resumed: Option<u64>,
    /// Where each side's audio ends, in samples since the start.
    cursor: [u64; 2],
    /// The number of each side's next frame, if none is lost.
    next: [Option<u32>; 2],
    /// Each side's samples from [`Self::written`] on.
    buffers: [VecDeque<i16>; 2],
    /// Samples already handed on.
    written: u64,
}

impl Timeline {
    pub fn new(channels: Channels) -> Self {
        Self {
            channels,
            ..Self::default()
        }
    }

    /// Takes a frame in, and adds to `out` what is ready, interleaved.
    pub fn push(&mut self, frame: &Frame, out: &mut Vec<i16>) {
        let side = match frame.side {
            Side::Ours => 0,
            Side::Theirs => 1,
        };
        let length = frame.samples.len() as u64;
        let lost = self.next[side].map_or(0, |next| match frame.number.wrapping_sub(next) {
            // It went back: a number is no use then.
            lost if lost > u32::MAX / 2 => 0,
            lost => lost,
        });
        self.next[side] = Some(frame.number.wrapping_add(1));

        if self.starts_over(frame, length) {
            self.flush(out);
            let end = self.end();
            self.cursor = [end; 2];
            self.offset = end;
            self.origin = None;
        }
        self.origin
            .get_or_insert(frame.ended_us.saturating_sub(us_of(length)));

        let cursor = self.cursor[side];
        let start = self.clock(frame.ended_us).saturating_sub(length);
        let after_the_lost = cursor + u64::from(lost) * length;
        let begin = if start.abs_diff(after_the_lost) <= SLACK {
            after_the_lost
        } else {
            start.max(cursor)
        };
        let buffer = &mut self.buffers[side];
        buffer.extend(std::iter::repeat_n(0, (begin - cursor) as usize));
        buffer.extend(&frame.samples);
        self.cursor[side] = begin + length;

        let behind = self.clock(frame.ended_us).saturating_sub(LAG);
        let ready = self.cursor.map(|cursor| cursor.max(behind));
        self.drain_to(ready[0].min(ready[1]), out);
    }

    /// Adds everything there is, the shorter side padded with silence.
    pub fn flush(&mut self, out: &mut Vec<i16>) {
        self.drain_to(self.end(), out);
    }

    fn end(&self) -> u64 {
        self.cursor[0].max(self.cursor[1])
    }

    /// The sample the clock is at.
    fn clock(&self, at: u64) -> u64 {
        let since = self.origin.map_or(0, |origin| at.saturating_sub(origin));
        self.offset + samples_in(since)
    }

    fn starts_over(&mut self, frame: &Frame, length: u64) -> bool {
        let after_pause = frame.after_pause
            && self
                .resumed
                .is_none_or(|at| frame.ended_us.saturating_sub(at) >= ONE_PAUSE_US);
        if after_pause {
            self.resumed = Some(frame.ended_us);
        }
        after_pause || self.clock(frame.ended_us) > self.end() + length + ASLEEP
    }

    fn drain_to(&mut self, ready: u64, out: &mut Vec<i16>) {
        if ready <= self.written {
            return;
        }
        let count = (ready - self.written) as usize;
        for (cursor, buffer) in self.cursor.iter_mut().zip(&mut self.buffers) {
            if buffer.len() < count {
                buffer.resize(count, 0);
                *cursor = ready;
            }
        }
        let [ours, theirs] = &mut self.buffers;
        let pairs = ours.drain(..count).zip(theirs.drain(..count));
        match self.channels {
            Channels::Mono => out.extend(pairs.map(|(a, b)| a.saturating_add(b))),
            Channels::Stereo => out.extend(pairs.flat_map(|(a, b)| [a, b])),
        }
        self.written = ready;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: usize = 960; // 60 ms
    const STEP: u64 = 60_000;
    /// Clocks do not start at zero.
    const START: u64 = 5_000_000;

    fn frame(side: Side, number: u32, ended_us: u64, level: i16) -> Frame {
        Frame {
            side,
            after_pause: false,
            number,
            ended_us,
            samples: vec![level; FRAME],
        }
    }

    fn after_pause(frame: Frame) -> Frame {
        Frame {
            after_pause: true,
            ..frame
        }
    }

    fn mixed(channels: Channels, frames: &[Frame]) -> Vec<i16> {
        let mut timeline = Timeline::new(channels);
        let mut out = Vec::new();
        for frame in frames {
            timeline.push(frame, &mut out);
        }
        timeline.flush(&mut out);
        out
    }

    #[test]
    fn the_two_sides_are_lined_up_on_one_clock() {
        let frames: Vec<_> = (1..=30)
            .flat_map(|index| {
                let at = START + STEP * u64::from(index);
                // The other side's frames come a little late.
                [
                    frame(Side::Ours, index, at, 100),
                    frame(Side::Theirs, index, at + 9_000, -100),
                ]
            })
            .collect();
        let out = mixed(Channels::Stereo, &frames);
        assert_eq!(out.len(), 2 * 30 * FRAME);
        assert!(out.as_chunks().0.iter().all(|pair| *pair == [100, -100]));
    }

    #[test]
    fn a_side_that_went_quiet_is_filled_with_silence() {
        let out = mixed(
            Channels::Mono,
            &[
                frame(Side::Theirs, 1, START, 7),
                // The other side says nothing for two seconds.
                frame(Side::Theirs, 2, START + 2_000_000, 9),
            ],
        );
        assert_eq!(out.len(), FRAME + 2 * RATE as usize);
        assert_eq!((out[0], *out.last().unwrap()), (7, 9));
        assert!(
            out[FRAME..2 * RATE as usize]
                .iter()
                .all(|sample| *sample == 0)
        );
    }

    #[test]
    fn a_side_that_starts_late_starts_where_it_did() {
        let late = START + 10 * STEP;
        let mut frames: Vec<_> = (1..=20)
            .map(|index| frame(Side::Ours, index, START + STEP * u64::from(index), 1))
            .collect();
        frames.insert(10, frame(Side::Theirs, 1, late, 5));
        let out = mixed(Channels::Stereo, &frames);
        let theirs: Vec<_> = out
            .as_chunks()
            .0
            .iter()
            .map(|[_, theirs]| *theirs)
            .collect();
        assert_eq!(theirs.len(), 20 * FRAME);
        let heard = theirs.iter().position(|sample| *sample == 5).unwrap();
        assert_eq!(heard, 9 * FRAME);
    }

    #[test]
    fn a_short_loss_keeps_the_sides_together() {
        // Two frames are less than what counts as jitter: the numbers tell.
        let mut frames = Vec::new();
        for index in 1..=10 {
            let at = START + STEP * u64::from(index);
            frames.push(frame(Side::Ours, index, at, i16::try_from(index).unwrap()));
            if ![4, 5].contains(&index) {
                let level = i16::try_from(index).unwrap();
                frames.push(frame(Side::Theirs, index, at, level));
            }
        }
        let out = mixed(Channels::Stereo, &frames);
        assert_eq!(out.len(), 2 * 10 * FRAME);
        for (index, pair) in out.as_chunks().0.iter().enumerate() {
            let [ours, theirs] = *pair;
            let lost = [4, 5].contains(&ours);
            assert_eq!(theirs, if lost { 0 } else { ours }, "at {index}");
        }
    }

    #[test]
    fn mono_mixes_and_clips_both_sides() {
        let loud = |side| Frame {
            samples: vec![30_000, 5],
            ..frame(side, 1, START, 0)
        };
        let out = mixed(Channels::Mono, &[loud(Side::Ours), loud(Side::Theirs)]);
        assert_eq!(out, [i16::MAX, 10]);
    }

    #[test]
    fn a_late_side_does_not_hold_the_other_forever() {
        let mut timeline = Timeline::new(Channels::Mono);
        let mut out = Vec::new();
        for index in 1..=6 {
            let at = START + STEP * u64::from(index);
            timeline.push(&frame(Side::Ours, index, at, 1), &mut out);
        }
        assert!(out.is_empty(), "the other side may still come");
        for index in 7..=50 {
            let at = START + STEP * u64::from(index);
            timeline.push(&frame(Side::Ours, index, at, 1), &mut out);
        }
        assert_eq!(out.len(), 50 * FRAME - LAG as usize);
    }

    #[test]
    fn a_pause_leaves_no_gap_behind() {
        let later = START + 600_000_000;
        let out = mixed(
            Channels::Stereo,
            &[
                frame(Side::Ours, 1, START, 1),
                frame(Side::Theirs, 1, START, 1),
                after_pause(frame(Side::Theirs, 2, later, 2)),
                after_pause(frame(Side::Ours, 2, later + 5_000, 2)),
                frame(Side::Theirs, 3, later + STEP, 3),
                frame(Side::Ours, 3, later + STEP, 3),
            ],
        );
        let ours: Vec<_> = out.as_chunks().0.iter().map(|[ours, _]| *ours).collect();
        let theirs: Vec<_> = out
            .as_chunks()
            .0
            .iter()
            .map(|[_, theirs]| *theirs)
            .collect();
        assert_eq!(ours, theirs);
        assert_eq!(ours, [[1; FRAME], [2; FRAME], [3; FRAME]].concat());
    }

    #[test]
    fn a_second_pause_counts_too() {
        let hour = 3_600_000_000;
        let out = mixed(
            Channels::Mono,
            &[
                after_pause(frame(Side::Ours, 1, START, 1)),
                after_pause(frame(Side::Ours, 2, START + 20_000_000, 2)),
                after_pause(frame(Side::Ours, 3, START + hour, 3)),
            ],
        );
        assert_eq!(out.len(), 3 * FRAME);
    }

    #[test]
    fn a_computer_that_slept_leaves_no_hours_of_silence() {
        let mut out = Vec::new();
        let mut timeline = Timeline::new(Channels::Mono);
        timeline.push(&frame(Side::Ours, 1, START, 1), &mut out);
        let woke = START + 8 * 3_600_000_000;
        timeline.push(&frame(Side::Ours, 2, woke, 2), &mut out);
        timeline.push(&frame(Side::Theirs, 1, woke, 2), &mut out);
        timeline.flush(&mut out);
        assert_eq!(out.len(), 2 * FRAME);
    }

    #[test]
    fn numbers_that_make_no_sense_are_ignored() {
        let out = mixed(
            Channels::Mono,
            &[
                frame(Side::Ours, 9, START, 1),
                frame(Side::Ours, 2, START + STEP, 1),
                frame(Side::Ours, u32::MAX, START + 2 * STEP, 1),
                frame(Side::Ours, 0, START + 3 * STEP, 1),
                frame(Side::Ours, 900_000, START + 4 * STEP, 1),
            ],
        );
        assert_eq!(out.len(), 5 * FRAME);
    }
}
