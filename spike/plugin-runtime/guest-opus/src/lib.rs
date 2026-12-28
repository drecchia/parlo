//! Records a call as stereo Ogg/Opus inside the guest, with an encoder in
//! Rust: no C toolchain for WASI is needed.

use opus_pure::ogg::{OggOpusWriter, OpusHead};
use opus_pure::{Application, MAX_PACKET_BYTES, OpusEncoder};
use serde_json::json;

wit_bindgen::generate!({
    path: ["../wit/plugin", "../wit/draft-calls"],
    inline: "
        package spike:guest-opus;
        world guest-opus {
            include parlo:plugin/plugin@0.1.0;
            import parlo:draft-calls/calls@0.0.1;
        }
    ",
    world: "spike:guest-opus/guest-opus",
    generate_all,
});

use parlo::draft_calls::calls;

const RATE: u32 = 16_000;
/// Samples per side in one packet: 20 ms.
const PACKET: usize = 320;

struct Plugin;
export!(Plugin);

impl Guest for Plugin {
    async fn dispatch(kind: String, _: String) -> Result<String, String> {
        match kind.as_str() {
            "record" => record().await.map_err(failed),
            other => Err(failed(format_args!("no kind {other}"))),
        }
    }
}

fn failed(message: impl std::fmt::Display) -> String {
    json!({ "code": "failed", "message": message.to_string(), "retryable": false }).to_string()
}

async fn record() -> opus_pure::Result<String> {
    let mut encoder = OpusEncoder::new(RATE as i32, 2, Application::Voip)?;
    encoder.bitrate_bps = 32_000;
    let mut file = OggOpusWriter::new(Vec::new(), OpusHead::for_encoder(&encoder, RATE))?;
    let mut packet = vec![0; MAX_PACKET_BYTES];
    let mut stereo = Vec::with_capacity(PACKET * 2);
    let (mut frames, mut packets) = (0u32, 0u32);
    let mut left: Option<Vec<i16>> = None;
    loop {
        let batch = calls::next_frames(8).await;
        if batch.is_empty() {
            break;
        }
        for frame in batch {
            frames += 1;
            // The host sends one side, then the other.
            let Some(mine) = left.take() else {
                left = Some(frame);
                continue;
            };
            for (mine, theirs) in mine
                .as_chunks::<PACKET>()
                .0
                .iter()
                .zip(frame.as_chunks::<PACKET>().0)
            {
                stereo.clear();
                stereo.extend(mine.iter().zip(theirs).flat_map(|(a, b)| [*a, *b]));
                let written = encoder.encode_s16(&stereo, PACKET, &mut packet)?;
                file.write_packet(&packet[..written])?;
                packets += 1;
            }
        }
    }
    let file = file.finish()?;
    Ok(json!({ "frames": frames, "packets": packets, "bytes": file.len() }).to_string())
}
