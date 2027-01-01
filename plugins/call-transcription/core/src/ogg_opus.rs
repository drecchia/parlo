//! The recording's file: Ogg Opus, written as the call goes on and read back
//! to be measured or cut into the parts a provider accepts.

use ogg::reading::{BasePacketReader, PageParser};
use ogg::{PacketWriteEndInfo, PacketWriter};
use opus_pure::{Application, MAX_PACKET_BYTES, OpusEncoder};
use parlo_plugin_types::Frame;

use crate::Channels;
use crate::sound::{RATE, Timeline};

/// Samples in one packet per channel: 20 ms.
const PACKET: usize = RATE as usize / 50;
const PACKETS_PER_SECOND: u64 = 50;
/// 400 ms, which is what a crash loses of what was encoded.
const PACKETS_PER_PAGE: u64 = 20;
/// A packet's length on Ogg's clock, which is 48 kHz whatever the input's.
const GRANULE_PER_PACKET: u64 = 960;
const GRANULE_PER_SAMPLE: u64 = 48_000 / RATE as u64;
const SERIAL: u32 = 0x5041_524c;

/// A file that could not be written or read as what it should be, in English.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken(pub &'static str);

/// Records a call: frames go in, the file's bytes come out.
pub struct Recorder {
    timeline: Timeline,
    ready: Vec<i16>,
    file: Writer,
}

impl Recorder {
    pub fn new(channels: Channels) -> Result<Self, Broken> {
        Ok(Self {
            timeline: Timeline::new(channels),
            ready: Vec::new(),
            file: Writer::new(channels)?,
        })
    }

    pub fn push(&mut self, frame: &Frame) -> Result<(), Broken> {
        self.timeline.push(frame, &mut self.ready);
        self.encode()
    }

    /// What the file gained since the last time: whole pages.
    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(self.file.pages.inner_mut())
    }

    /// The last bytes, and how many seconds the file has.
    pub fn finish(mut self) -> Result<(Vec<u8>, u64), Broken> {
        self.timeline.flush(&mut self.ready);
        self.encode()?;
        self.file.finish(self.ready)
    }

    fn encode(&mut self) -> Result<(), Broken> {
        let whole = self.file.push(&self.ready)?;
        self.ready.drain(..whole);
        Ok(())
    }
}

struct Writer {
    encoder: OpusEncoder,
    pages: PacketWriter<'static, Vec<u8>>,
    channels: usize,
    /// Room for one packet.
    packet: Vec<u8>,
    packets: u64,
    pre_skip: u64,
    /// Samples per channel encoded.
    samples: u64,
    /// The granule of the last page closed: the end's may not go below it.
    page_granule: u64,
}

impl Writer {
    fn new(channels: Channels) -> Result<Self, Broken> {
        let (count, bitrate) = match channels {
            Channels::Mono => (1, 24_000),
            Channels::Stereo => (2, 32_000),
        };
        let mut encoder = OpusEncoder::new(RATE.cast_signed(), count, Application::Voip)
            .map_err(|_| Broken("The encoder could not start"))?;
        encoder.bitrate_bps = bitrate;
        let pre_skip = encoder.lookahead() as u64 * GRANULE_PER_SAMPLE;
        let mut pages = PacketWriter::new(Vec::new());
        let head = opus_head(count as u8, pre_skip as u16);
        write(&mut pages, head, PacketWriteEndInfo::EndPage, 0)?;
        write(&mut pages, opus_tags(), PacketWriteEndInfo::EndPage, 0)?;
        Ok(Self {
            encoder,
            pages,
            channels: count,
            packet: vec![0; MAX_PACKET_BYTES],
            packets: 0,
            pre_skip,
            samples: 0,
            page_granule: 0,
        })
    }

    /// Encodes the whole packets of `interleaved`, and says how much of it
    /// they are.
    fn push(&mut self, interleaved: &[i16]) -> Result<usize, Broken> {
        let size = PACKET * self.channels;
        let packets = interleaved.chunks_exact(size);
        let whole = packets.len() * size;
        for packet in packets {
            self.samples += PACKET as u64;
            self.encode(packet, false)?;
        }
        Ok(whole)
    }

    fn encode(&mut self, samples: &[i16], last: bool) -> Result<(), Broken> {
        let written = self
            .encoder
            .encode_s16(samples, PACKET, &mut self.packet)
            .map_err(|_| Broken("The recording could not be encoded"))?;
        let packet = self.packet[..written].to_vec();
        self.packets += 1;
        let (end, granule) = if last {
            let end = self.pre_skip + self.samples * GRANULE_PER_SAMPLE;
            (PacketWriteEndInfo::EndStream, end.max(self.page_granule))
        } else {
            (page_end(self.packets), self.packets * GRANULE_PER_PACKET)
        };
        if !matches!(end, PacketWriteEndInfo::NormalPacket) {
            self.page_granule = granule;
        }
        write(&mut self.pages, packet, end, granule)
    }

    /// Closes the stream after `rest`, less than a packet: the last packet
    /// carries the encoder's lookahead, and the last granule trims what is
    /// padding.
    fn finish(mut self, mut rest: Vec<i16>) -> Result<(Vec<u8>, u64), Broken> {
        let size = PACKET * self.channels;
        if !rest.is_empty() {
            self.samples += (rest.len() / self.channels) as u64;
            rest.resize(size, 0);
            self.encode(&rest, false)?;
        }
        rest.clear();
        rest.resize(size, 0);
        self.encode(&rest, true)?;
        Ok((self.pages.into_inner(), self.samples / u64::from(RATE)))
    }
}

fn page_end(packets: u64) -> PacketWriteEndInfo {
    if packets.is_multiple_of(PACKETS_PER_PAGE) {
        PacketWriteEndInfo::EndPage
    } else {
        PacketWriteEndInfo::NormalPacket
    }
}

fn write(
    pages: &mut PacketWriter<'static, Vec<u8>>,
    packet: Vec<u8>,
    end: PacketWriteEndInfo,
    granule: u64,
) -> Result<(), Broken> {
    pages
        .write_packet(packet, SERIAL, end, granule)
        .map_err(|_| Broken("The recording could not be written"))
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
    let vendor = b"Parlo";
    let mut tags = Vec::with_capacity(16 + vendor.len());
    tags.extend_from_slice(b"OpusTags");
    tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags.extend_from_slice(vendor);
    tags.extend_from_slice(&0_u32.to_le_bytes());
    tags
}

/// Finds the packets of a file that comes in pieces. One that was cut short
/// ends with its last whole page, and so does one that is damaged from some
/// point on.
struct Packets {
    bytes: Vec<u8>,
    pages: BasePacketReader,
    ended: bool,
}

impl Default for Packets {
    fn default() -> Self {
        Self {
            bytes: Vec::new(),
            pages: BasePacketReader::new(),
            ended: false,
        }
    }
}

impl Packets {
    fn push(&mut self, bytes: &[u8]) {
        if !self.ended {
            self.bytes.extend_from_slice(bytes);
        }
    }

    fn next(&mut self) -> Option<Vec<u8>> {
        loop {
            if let Some(packet) = self.pages.read_packet() {
                return Some(packet.data);
            }
            self.page()?;
        }
    }

    /// Takes the next page in, if all of it is here.
    fn page(&mut self) -> Option<()> {
        const HEADER: usize = 27;
        let header: [u8; HEADER] = self.bytes.get(..HEADER)?.try_into().ok()?;
        let parsed = header
            .starts_with(b"OggS")
            .then(|| PageParser::new(header).ok())
            .flatten();
        let Some((mut page, segments)) = parsed else {
            return self.end();
        };
        let body = HEADER + segments;
        let size = page.parse_segments(self.bytes.get(HEADER..body)?.to_vec());
        let content = self.bytes.get(body..body + size)?.to_vec();
        self.bytes.drain(..body + size);
        let read = page
            .parse_packet_data(content)
            .and_then(|page| self.pages.push_page(page));
        match read {
            Ok(()) => Some(()),
            Err(_) => self.end(),
        }
    }

    fn end(&mut self) -> Option<()> {
        self.ended = true;
        self.bytes = Vec::new();
        None
    }
}

/// Measures a recording, also one a crash cut short.
#[derive(Default)]
pub struct Length {
    packets: Packets,
    count: u64,
}

impl Length {
    pub fn push(&mut self, bytes: &[u8]) {
        self.packets.push(bytes);
        while self.packets.next().is_some() {
            self.count += 1;
        }
    }

    pub fn seconds(&self) -> u64 {
        // The first two are the file's headers.
        self.count.saturating_sub(2) / PACKETS_PER_SECOND
    }
}

/// Cuts a recording into files of so many seconds each, for a provider that
/// limits a request's size. One part is in memory at a time. What is left at
/// the end goes with the part before it when it is less than a second:
/// providers refuse sound that short.
pub struct Cutter {
    packets: Packets,
    head: Option<Vec<u8>>,
    tags: bool,
    /// Packets a part has at most.
    most: u64,
    part: Option<Part>,
    /// What comes after a part that is full, until it can be one of its own.
    after: Vec<Vec<u8>>,
}

struct Part {
    pages: PacketWriter<'static, Vec<u8>>,
    count: u64,
    /// The last one is written differently, so one is kept back.
    last: Vec<u8>,
}

impl Cutter {
    pub fn new(seconds: u64) -> Self {
        Self {
            packets: Packets::default(),
            head: None,
            tags: false,
            most: seconds * PACKETS_PER_SECOND,
            part: None,
            after: Vec::new(),
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.packets.push(bytes);
    }

    /// The next part that is whole. Called again until there is none, before
    /// the next [`Cutter::push`].
    pub fn part(&mut self) -> Result<Option<Vec<u8>>, Broken> {
        while let Some(packet) = self.packets.next() {
            let Some(head) = &self.head else {
                if !packet.starts_with(b"OpusHead") {
                    return Err(Broken("The recording is not Opus"));
                }
                self.head = Some(packet);
                continue;
            };
            if !self.tags {
                self.tags = true;
                continue;
            }
            let Some(part) = &mut self.part else {
                self.part = Some(Part::new(head.clone(), packet)?);
                continue;
            };
            if part.count < self.most {
                part.push(packet)?;
                continue;
            }
            self.after.push(packet);
            if (self.after.len() as u64) < PACKETS_PER_SECOND {
                continue;
            }
            let mut after = self.after.drain(..);
            let mut next = Part::new(head.clone(), after.next().unwrap_or_default())?;
            after.try_for_each(|packet| next.push(packet))?;
            return std::mem::replace(part, next).finish().map(Some);
        }
        Ok(None)
    }

    /// What is left once the whole file was pushed.
    pub fn finish(self) -> Result<Option<Vec<u8>>, Broken> {
        if self.head.is_none() {
            return Err(Broken("The recording is empty"));
        }
        let Some(mut part) = self.part else {
            return Ok(None);
        };
        let mut after = self.after.into_iter();
        after.try_for_each(|packet| part.push(packet))?;
        part.finish().map(Some)
    }
}

impl Part {
    fn new(head: Vec<u8>, first: Vec<u8>) -> Result<Self, Broken> {
        let mut pages = PacketWriter::new(Vec::new());
        write(&mut pages, head, PacketWriteEndInfo::EndPage, 0)?;
        write(&mut pages, opus_tags(), PacketWriteEndInfo::EndPage, 0)?;
        Ok(Self {
            pages,
            count: 1,
            last: first,
        })
    }

    fn push(&mut self, packet: Vec<u8>) -> Result<(), Broken> {
        let before = std::mem::replace(&mut self.last, packet);
        self.write(before, page_end(self.count))?;
        self.count += 1;
        Ok(())
    }

    fn write(&mut self, packet: Vec<u8>, end: PacketWriteEndInfo) -> Result<(), Broken> {
        let granule = self.count * GRANULE_PER_PACKET;
        write(&mut self.pages, packet, end, granule)
    }

    fn finish(mut self) -> Result<Vec<u8>, Broken> {
        let last = std::mem::take(&mut self.last);
        self.write(last, PacketWriteEndInfo::EndStream)?;
        Ok(self.pages.into_inner())
    }
}

#[cfg(test)]
mod tests;
