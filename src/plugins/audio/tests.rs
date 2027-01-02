use futures_util::StreamExt as _;

use super::super::types::Frames;
use super::*;

const CALL: u64 = 7;
const PLUGIN: &str = "ada.fixture";

fn listeners() -> Vec<String> {
    vec![PLUGIN.to_owned()]
}

/// Both ends of a call with a tap: what the devices and the engine hold.
struct Line {
    calls: Arc<Calls>,
    device_mic: async_channel::Sender<Vec<i16>>,
    engine_mic: async_channel::Receiver<Vec<i16>>,
    engine_speaker: async_channel::Sender<Vec<i16>>,
    device_speaker: async_channel::Receiver<Vec<i16>>,
}

fn line() -> Line {
    let calls = Arc::new(Calls::default());
    let (device_mic, microphone) = async_channel::bounded(4);
    let (speaker, device_speaker) = async_channel::bounded(8);
    let (engine_mic, engine_speaker) = calls.tap(CALL, listeners(), microphone, speaker);
    Line {
        calls,
        device_mic,
        engine_mic,
        engine_speaker,
        device_speaker,
    }
}

/// The next frames as a plugin reads them, or None at the end.
async fn read(sound: &mut Listening) -> Option<Vec<Frame>> {
    // Whole ones at a time, so nothing is left over.
    let mut frames = Frames::default();
    frames.push(&sound.next().await?);
    Some(frames.collect())
}

#[tokio::test]
async fn both_sides_pass_and_a_copy_is_heard() {
    let line = line();
    line.calls.follow(CALL, true, false);
    let mut sound = line.calls.listen(CALL, PLUGIN).unwrap();
    assert_eq!(line.calls.listeners(CALL), listeners());

    line.device_mic.send(vec![1; 320]).await.unwrap();
    assert_eq!(line.engine_mic.recv().await.unwrap(), vec![1; 320]);
    line.engine_speaker.send(vec![2; 320]).await.unwrap();
    assert_eq!(line.device_speaker.recv().await.unwrap(), vec![2; 320]);

    let mut frames = read(&mut sound).await.unwrap();
    while frames.len() < 2 {
        frames.extend(read(&mut sound).await.unwrap());
    }
    let heard: Vec<_> = frames
        .iter()
        .map(|frame| (frame.side, frame.number, frame.samples[0]))
        .collect();
    assert_eq!(heard, [(Side::Ours, 0, 1), (Side::Theirs, 0, 2)]);
    assert!(frames[0].ended_us <= frames[1].ended_us);
}

#[tokio::test]
async fn a_plugin_that_does_not_read_holds_nothing_up_and_loses_the_oldest() {
    let line = line();
    line.calls.follow(CALL, true, false);
    let mut sound = line.calls.listen(CALL, PLUGIN).unwrap();
    // A second more than is held.
    let second = Frame::RATE as usize;
    for number in 0..HELD.as_secs() as i16 + 1 {
        line.engine_speaker
            .send(vec![number; second])
            .await
            .unwrap();
        assert_eq!(line.device_speaker.recv().await.unwrap()[0], number);
    }
    let frames = read(&mut sound).await.unwrap();
    // The second one: the first was let go, and its number says so.
    assert_eq!((frames[0].number, frames[0].samples[0]), (1, 1));
}

#[tokio::test]
async fn an_engine_that_is_slow_loses_the_oldest_of_the_microphone_too() {
    let line = line();
    line.calls.follow(CALL, true, false);
    let mut sound = line.calls.listen(CALL, PLUGIN).unwrap();
    // More than the engine's queue holds. Each was tapped once it is heard.
    for number in 0..10 {
        line.device_mic.send(vec![number; 320]).await.unwrap();
        read(&mut sound).await.unwrap();
    }
    line.device_mic.close();
    let mut left = Vec::new();
    while let Ok(frame) = line.engine_mic.recv().await {
        left.push(frame[0]);
    }
    assert_eq!(left, [6, 7, 8, 9]);
}

#[test]
fn a_muted_microphone_is_silence_that_keeps_the_sides_together() {
    let calls = Calls::default();
    calls.expect(CALL, listeners());
    calls.follow(CALL, true, true);
    let call = calls.call(CALL).unwrap();
    call.offer(Side::Ours, &[5; 4], 1);
    call.offer(Side::Theirs, &[5; 4], 1);
    let queue = calls.queue(CALL, PLUGIN).unwrap();
    let frames = &lock(&queue.0).frames;
    assert_eq!(frames[0].samples, [0; 4]);
    assert_eq!(frames[1].samples, [5; 4]);
}

#[tokio::test]
async fn nothing_from_before_both_talk_is_kept() {
    let calls = Calls::default();
    calls.expect(CALL, listeners());
    calls.call(CALL).unwrap().offer(Side::Theirs, &[1; 4], 1);
    calls.follow(CALL, true, false);
    calls.call(CALL).unwrap().offer(Side::Theirs, &[2; 4], 2);
    let mut sound = calls.listen(CALL, PLUGIN).unwrap();
    let frames = read(&mut sound).await.unwrap();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].samples, [2; 4]);
}

#[tokio::test]
async fn while_it_is_paused_nothing_is_kept_and_the_next_frame_says_so() {
    let calls = Calls::default();
    calls.expect(CALL, listeners());
    calls.follow(CALL, true, false);
    let mut sound = calls.listen(CALL, PLUGIN).unwrap();
    let call = calls.call(CALL).unwrap();
    calls.pause(CALL, PLUGIN, true).unwrap();
    // The mark on the call goes too.
    assert!(calls.listeners(CALL).is_empty());
    call.offer(Side::Theirs, &[1; 4], 1);
    calls.pause(CALL, PLUGIN, false).unwrap();
    assert_eq!(calls.listeners(CALL), listeners());
    call.offer(Side::Theirs, &[2; 4], 2);
    call.offer(Side::Theirs, &[3; 4], 3);
    call.offer(Side::Ours, &[4; 4], 3);
    let frames = read(&mut sound).await.unwrap();
    let marks: Vec<_> = frames
        .iter()
        .map(|frame| (frame.samples[0], frame.after_pause))
        .collect();
    assert_eq!(marks, [(2, true), (3, false), (4, true)]);
}

#[tokio::test]
async fn the_end_is_told_once_the_last_was_read() {
    let calls = Arc::new(Calls::default());
    calls.expect(CALL, listeners());
    calls.follow(CALL, true, false);
    let mut sound = calls.listen(CALL, PLUGIN).unwrap();
    assert_eq!(calls.listen(CALL, PLUGIN).err(), Some(NoSound::Busy));
    calls.call(CALL).unwrap().offer(Side::Theirs, &[1; 4], 1);
    let told = Arc::new(AtomicBool::new(false));
    let (then, up) = (Arc::clone(&told), calls.is_open(PLUGIN));
    assert!(up);
    calls.end(CALL, move |_| {
        let told = Arc::clone(&then);
        Some(Box::new(move || told.store(true, Ordering::Relaxed)))
    });
    assert_eq!(read(&mut sound).await.unwrap().len(), 1);
    assert!(read(&mut sound).await.is_none());
    assert!(!told.load(Ordering::Relaxed));
    drop(sound);
    assert!(told.load(Ordering::Relaxed));
    assert_eq!(calls.listen(CALL, PLUGIN).err(), Some(NoSound::Gone));
}

/// A call of a second, while the instance that is to hear it still starts.
#[tokio::test(start_paused = true)]
async fn a_call_that_ended_first_still_waits_for_who_was_starting() {
    for comes in [true, false] {
        let calls = Arc::new(Calls::default());
        calls.expect(CALL, listeners());
        calls.follow(CALL, true, false);
        calls.call(CALL).unwrap().offer(Side::Theirs, &[1; 4], 1);
        let told = Arc::new(AtomicBool::new(false));
        let then = Arc::clone(&told);
        calls.end(CALL, move |_| {
            let told = Arc::clone(&then);
            Some(Box::new(move || told.store(true, Ordering::Relaxed)))
        });
        assert!(
            !told.load(Ordering::Relaxed),
            "the end comes after the sound"
        );
        if comes {
            let mut sound = calls.listen(CALL, PLUGIN).unwrap();
            assert!(calls.listeners(CALL).is_empty(), "nothing is recorded now");
            assert_eq!(read(&mut sound).await.unwrap().len(), 1);
            assert!(read(&mut sound).await.is_none());
            drop(sound);
            assert!(told.load(Ordering::Relaxed));
        }
        tokio::time::sleep(LATE + Duration::from_secs(1)).await;
        assert!(told.load(Ordering::Relaxed));
        assert_eq!(calls.listen(CALL, PLUGIN).err(), Some(NoSound::Gone));
        assert!(!calls.has(CALL, PLUGIN));
    }
}

#[tokio::test]
async fn one_that_may_not_listen_any_more_gets_nothing_that_waited() {
    let calls = Calls::default();
    calls.expect(CALL, listeners());
    calls.follow(CALL, true, false);
    let mut sound = calls.listen(CALL, PLUGIN).unwrap();
    calls.call(CALL).unwrap().offer(Side::Theirs, &[1; 4], 1);
    calls.shut_out(CALL, PLUGIN);
    calls.call(CALL).unwrap().offer(Side::Theirs, &[1; 4], 2);
    assert!(read(&mut sound).await.is_none());
    drop(sound);
    assert_eq!(calls.listen(CALL, PLUGIN).err(), Some(NoSound::Gone));
    assert_eq!(calls.listen(CALL, "ada.other").err(), Some(NoSound::Gone));
}

/// One the other side never took: its ends go without a word of the worker's.
#[tokio::test]
async fn a_call_that_never_came_up_leaves_nothing() {
    let line = line();
    let calls = Arc::clone(&line.calls);
    let waits = Arc::downgrade(&calls.call(CALL).unwrap());
    drop(line);
    while waits.strong_count() > 0 {
        tokio::task::yield_now().await;
    }
    assert!(!calls.has(CALL, PLUGIN));
}

/// What waits can be taken whenever the plugin likes, so the mark is there as
/// long as anything is kept for it, read or not.
#[tokio::test]
async fn the_mark_shows_whoever_gets_the_sound_also_while_they_do_not_read_it() {
    let calls = Calls::default();
    calls.expect(CALL, listeners());
    assert!(calls.listeners(CALL).is_empty(), "nobody talks yet");
    calls.follow(CALL, true, false);
    assert_eq!(calls.listeners(CALL), listeners());
    calls.call(CALL).unwrap().offer(Side::Theirs, &[1; 4], 1);
    let mut sound = calls.listen(CALL, PLUGIN).unwrap();
    assert_eq!(read(&mut sound).await.unwrap().len(), 1);
    drop(sound);
    assert_eq!(calls.listeners(CALL), listeners());
}

/// A plugin may pause and go on many times a second: whoever looks at the call
/// sees that it hears it all the same.
#[tokio::test(start_paused = true)]
async fn the_mark_stays_two_seconds_after_the_last_sound_that_was_kept() {
    let calls = Calls::default();
    calls.expect(CALL, listeners());
    calls.follow(CALL, true, false);
    calls.pause(CALL, PLUGIN, true).unwrap();
    let call = calls.call(CALL).unwrap();
    for at in 1..6 {
        calls.pause(CALL, PLUGIN, false).unwrap();
        call.offer(Side::Theirs, &[1; 4], at);
        calls.pause(CALL, PLUGIN, true).unwrap();
        for _ in 0..19 {
            assert_eq!(calls.listeners(CALL), listeners());
            tokio::time::advance(std::time::Duration::from_millis(100)).await;
            call.offer(Side::Theirs, &[1; 4], at);
        }
    }
    tokio::time::advance(std::time::Duration::from_millis(100)).await;
    assert!(calls.listeners(CALL).is_empty(), "nothing was kept since");

    // One whose sound the user took away has none of it.
    calls.pause(CALL, PLUGIN, false).unwrap();
    call.offer(Side::Theirs, &[1; 4], 9);
    calls.silence(PLUGIN);
    assert!(calls.listeners(CALL).is_empty());
}
