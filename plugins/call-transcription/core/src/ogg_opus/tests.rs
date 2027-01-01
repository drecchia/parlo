use opus_pure::{MAX_PACKET_SAMPLES, OggOpusReader, Trim};
use parlo_plugin_types::Side;

use super::*;

const FRAME: usize = 960;

fn tone(at: usize, level: f32) -> Vec<i16> {
    (at..at + FRAME)
        .map(|index| {
            let phase = index as f32 * 440.0 * std::f32::consts::TAU / RATE as f32;
            (phase.sin() * level) as i16
        })
        .collect()
}

/// A call where only we speak.
fn recorded(channels: Channels, seconds: usize) -> Vec<u8> {
    let mut recorder = Recorder::new(channels).unwrap();
    let mut file = Vec::new();
    let frames = (seconds * RATE as usize).div_ceil(FRAME);
    for index in 0..frames {
        for side in [Side::Ours, Side::Theirs] {
            let level = if side == Side::Ours { 8_000.0 } else { 0.0 };
            recorder
                .push(&Frame {
                    side,
                    after_pause: false,
                    number: index as u32,
                    ended_us: (index as u64 + 1) * 60_000,
                    samples: tone(index * FRAME, level),
                })
                .unwrap();
        }
        file.extend(recorder.take());
    }
    let (rest, length) = recorder.finish().unwrap();
    file.extend(rest);
    assert_eq!(length, (frames * FRAME) as u64 / u64::from(RATE));
    file
}

/// Decodes a file as a player does; a finished one, with its end trimmed.
fn decoded(file: &[u8]) -> (Vec<f32>, usize) {
    let mut reader = OggOpusReader::new_strict(file).unwrap();
    let channels = reader.head().channel_count as usize;
    let mut decoder = reader.head().decoder(RATE as i32).unwrap();
    let mut trim = Trim::new(reader.head(), RATE as i32, channels).unwrap();
    let mut block = vec![0.0; MAX_PACKET_SAMPLES * channels];
    let mut sound = Vec::new();
    for packet in reader.packets() {
        let packet = packet.unwrap();
        let read = decoder
            .decode(&packet.data, MAX_PACKET_SAMPLES, &mut block)
            .unwrap();
        sound.extend_from_slice(trim.keep(&packet, &block[..read * channels]));
    }
    (sound, channels)
}

fn loudness(sound: impl Iterator<Item = f32>) -> f32 {
    let (sum, count) = sound.fold((0.0, 0), |(sum, count), sample| {
        (sum + sample * sample, count + 1)
    });
    (sum / count as f32).sqrt()
}

fn seconds_of(file: &[u8]) -> u64 {
    let mut length = Length::default();
    // However the file comes.
    for piece in file.chunks(701) {
        length.push(piece);
    }
    length.seconds()
}

fn cut(file: &[u8], seconds: u64) -> Result<Vec<Vec<u8>>, Broken> {
    let mut cutter = Cutter::new(seconds);
    let mut parts = Vec::new();
    for piece in file.chunks(997) {
        cutter.push(piece);
        while let Some(part) = cutter.part()? {
            parts.push(part);
        }
    }
    parts.extend(cutter.finish()?);
    Ok(parts)
}

#[test]
fn a_recording_is_ogg_opus_with_the_sound_of_the_call() {
    for channels in [Channels::Mono, Channels::Stereo] {
        let file = recorded(channels, 3);
        assert!(file.starts_with(b"OggS"));
        let (sound, count) = decoded(&file);
        assert_eq!(sound.len(), 3 * RATE as usize * count);
        assert_eq!(seconds_of(&file), 3);
        let ours = loudness(sound.iter().step_by(count).copied());
        // A tone of 8,000 has 8,000 / 32,768 / sqrt(2).
        assert!((0.14..0.2).contains(&ours), "{channels:?}: {ours}");
        if channels == Channels::Stereo {
            let theirs = loudness(sound.iter().skip(1).step_by(2).copied());
            assert!(theirs < ours / 10.0, "{theirs} beside {ours}");
        }
    }
}

/// What D6 of `docs/PLUGINS.md` promises, also while one side gives nothing.
#[test]
fn a_crash_loses_at_most_a_second() {
    for sides in [
        &[Side::Ours, Side::Theirs][..],
        &[Side::Ours],
        &[Side::Theirs],
    ] {
        let mut recorder = Recorder::new(Channels::Mono).unwrap();
        let mut written = Packets::default();
        let mut packets = 0;
        for index in 0..200 {
            for side in sides {
                let frame = Frame {
                    side: *side,
                    after_pause: false,
                    number: index,
                    ended_us: u64::from(index + 1) * 60_000,
                    samples: tone(index as usize * FRAME, 900.0),
                };
                recorder.push(&frame).unwrap();
            }
            written.push(&recorder.take());
            while written.next().is_some() {
                packets += 1;
            }
            let heard = (index + 1) * 60;
            let lost = heard - (packets - 2) * 20;
            assert!(lost < 1_000, "{lost} ms of {heard} with {sides:?}");
        }
    }
}

#[test]
fn a_long_recording_is_cut_into_parts_and_a_short_one_is_not() {
    let file = recorded(Channels::Mono, 6);
    let whole = cut(&file, 10).unwrap();
    assert_eq!(whole.len(), 1);
    assert_eq!(seconds_of(&whole[0]), 6);
    let parts = cut(&file, 2).unwrap();
    // The end of the file, 20 ms, is no part of its own.
    let seconds: Vec<_> = parts.iter().map(|part| seconds_of(part)).collect();
    assert_eq!(seconds, [2, 2, 2]);
    for part in parts {
        let (sound, _) = decoded(&part);
        assert!(loudness(sound.into_iter()) > 0.1);
    }
    let parts = cut(&recorded(Channels::Mono, 9), 4).unwrap();
    let seconds: Vec<_> = parts.iter().map(|part| seconds_of(part)).collect();
    assert_eq!(seconds, [4, 4, 1]);
}

#[test]
fn a_recording_cut_short_still_reads() {
    let file = recorded(Channels::Stereo, 6);
    for end in (200..file.len()).step_by(977) {
        let left = &file[..end];
        let seconds = seconds_of(left);
        let parts = cut(left, 1).unwrap();
        // What is less than a second is no part of its own, unless it is all.
        match seconds {
            0 => assert!(parts.len() <= 1, "cut at {end}"),
            _ => assert_eq!(parts.len() as u64, seconds, "cut at {end}"),
        }
    }
    // All but the last second is there.
    assert!(seconds_of(&file[..file.len() - 1]) >= 5);
}

#[test]
fn what_is_no_recording_is_refused() {
    assert_eq!(cut(b"", 1), Err(Broken("The recording is empty")));
    assert_eq!(cut(&[7; 4_000], 1), Err(Broken("The recording is empty")));
    let mut other = PacketWriter::new(Vec::new());
    let end = PacketWriteEndInfo::EndPage;
    write(&mut other, b"\x01vorbis".to_vec(), end, 0).unwrap();
    let other = other.into_inner();
    assert_eq!(cut(&other, 1), Err(Broken("The recording is not Opus")));
    assert_eq!(seconds_of(&other), 0);
}

#[test]
fn damage_ends_a_recording_where_it_is() {
    let mut file = recorded(Channels::Mono, 6);
    let middle = file.len() / 2;
    file[middle..middle + 40].fill(0xaa);
    let seconds = seconds_of(&file);
    assert!((1..6).contains(&seconds), "{seconds}");
    assert!(!cut(&file, 10).unwrap().is_empty());
}

#[test]
fn a_call_without_sound_has_no_seconds() {
    let recorder = Recorder::new(Channels::Mono).unwrap();
    let (file, seconds) = recorder.finish().unwrap();
    assert_eq!(seconds, 0);
    assert_eq!(seconds_of(&file), 0);
}
