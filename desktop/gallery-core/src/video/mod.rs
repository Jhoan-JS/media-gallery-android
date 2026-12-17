//! Progressive MP4 decode fed from 128 KiB vault/IPC chunks (no plaintext temps).
//!
//! H.264 is demuxed with `mp4` and decoded with OpenH264. HEVC (`hvc1` / `hev1` / …)
//! goes to the OS decoder: Media Foundation on Windows, GStreamer on Linux.
//! The viewer uses the native audiovisual engine. Frame extraction keeps its
//! separate decoder so making a still never opens an audio device.

mod avcc;
mod hevc;
#[cfg(any(windows, target_os = "linux"))]
mod native;

#[cfg(any(windows, target_os = "linux"))]
pub use native::{open_playback, PlaybackPlayer};

use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use mp4::Mp4Reader;
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;

use crate::chunk_io::{ByteSource, ProgressiveIo, SliceByteSource};
use crate::error::{Result, VaultError};
use crate::image_decode::RgbaImage;

use self::avcc::Mp4BitstreamConverter;

/// One decoded video frame (RGBA8) with presentation timestamp.
#[derive(Debug, Clone)]
pub struct VideoFrame {
    pub image: RgbaImage,
    pub pts_ms: u64,
}

/// Progressive MP4/H.264 player over a seekable byte source.
struct H264Player<R: Read + Seek> {
    mp4: Mp4Reader<R>,
    track_id: u32,
    sample_count: u32,
    next_sample: u32,
    timescale: u32,
    duration_ms: u64,
    width: u32,
    height: u32,
    converter: Mp4BitstreamConverter,
    decoder: Decoder,
    annex_b: Vec<u8>,
    cancel: Arc<AtomicBool>,
}

impl<R: Read + Seek> H264Player<R> {
    /// Open an MP4 demuxer on `reader` (size must match the media object).
    pub fn open(mut reader: R, size: u64, cancel: Arc<AtomicBool>) -> Result<Self> {
        if cancel.load(Ordering::Acquire) {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        // The `mp4` crate only keeps avc1/hev1 in stsd and reports any other
        // sample entry as "unsupported media type" (hvc1 is the common HEVC box).
        let sample_entry = sniff_video_sample_entry(&mut reader, size).ok().flatten();
        if let Some(fourcc) = sample_entry {
            if is_hevc(fourcc) {
                return Err(hevc::decode_error(
                    fourcc,
                    "the OS HEVC decoder is missing or rejected this clip. Install it and reopen this clip.",
                ));
            }
        }
        reader
            .seek(SeekFrom::Start(0))
            .map_err(|e| VaultError::Catalog(format!("mp4 header: {e}")))?;
        let mp4 = Mp4Reader::read_header(reader, size)
            .map_err(|e| VaultError::Catalog(format!("mp4 header: {e}")))?;
        Self::from_mp4(mp4, sample_entry, cancel)
    }

    fn from_mp4(
        mp4: Mp4Reader<R>,
        sample_entry: Option<[u8; 4]>,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self> {
        let (track_id, sample_count, timescale, duration_ms, width, height) = {
            let (id, track) = mp4
                .tracks()
                .iter()
                .find(|(_, t)| matches!(t.track_type(), Ok(mp4::TrackType::Video)))
                .map(|(id, t)| (*id, t))
                .ok_or_else(|| VaultError::Catalog("no video track".into()))?;
            let media_type = track.media_type().map_err(|e| {
                let named = sample_entry
                    .map(|fcc| format!("{} ({e})", fourcc_label(&fcc)))
                    .unwrap_or_else(|| e.to_string());
                VaultError::Catalog(format!("media type: {named}"))
            })?;
            if media_type == mp4::MediaType::H265 {
                return Err(hevc::decode_error(
                    sample_entry.unwrap_or(*b"hev1"),
                    "the OS HEVC decoder is missing or rejected this clip. Install it and reopen this clip.",
                ));
            }
            if media_type != mp4::MediaType::H264 {
                return Err(VaultError::Catalog(format!(
                    "unsupported video codec {media_type:?} (need H.264/AVC1)"
                )));
            }
            let timescale = track.timescale();
            let duration_ms = track.duration().as_millis() as u64;
            (
                id,
                track.sample_count(),
                timescale,
                duration_ms,
                track.width() as u32,
                track.height() as u32,
            )
        };

        let track = mp4
            .tracks()
            .get(&track_id)
            .ok_or_else(|| VaultError::Catalog("missing video track".into()))?;
        let converter = Mp4BitstreamConverter::for_mp4_track(track)
            .map_err(|e| VaultError::Catalog(e.into()))?;
        let decoder = Decoder::new().map_err(|e| VaultError::Catalog(format!("openh264: {e}")))?;

        Ok(Self {
            mp4,
            track_id,
            sample_count,
            next_sample: 1,
            timescale,
            duration_ms,
            width,
            height,
            converter,
            decoder,
            annex_b: Vec::new(),
            cancel,
        })
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn sample_count(&self) -> u32 {
        self.sample_count
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// Decode the next picture, or `Ok(None)` at end-of-stream / cancel.
    pub fn next_frame(&mut self) -> Result<Option<VideoFrame>> {
        while self.next_sample <= self.sample_count {
            if self.is_cancelled() {
                return Err(VaultError::Catalog("viewer closed".into()));
            }
            let sample_id = self.next_sample;
            self.next_sample += 1;
            let Some(sample) = self
                .mp4
                .read_sample(self.track_id, sample_id)
                .map_err(|e| VaultError::Catalog(format!("mp4 sample: {e}")))?
            else {
                continue;
            };
            let pts_ms = self.sample_pts_ms(sample.start_time);
            self.converter
                .convert_packet(&sample.bytes, &mut self.annex_b);
            if self.annex_b.is_empty() {
                continue;
            }
            match self.decoder.decode(&self.annex_b) {
                Ok(Some(yuv)) => {
                    let (w, h) = yuv.dimensions();
                    let mut pixels = vec![0u8; w * h * 4];
                    yuv.write_rgba8(&mut pixels);
                    return Ok(Some(VideoFrame {
                        image: RgbaImage {
                            width: w as u32,
                            height: h as u32,
                            pixels,
                        },
                        pts_ms,
                    }));
                }
                Ok(None) => continue,
                Err(_) => continue, // tolerate sparse decoder warm-up errors
            }
        }
        Ok(None)
    }

    /// Seek to approximately `target_ms` (nearest sync sample at or before).
    pub fn seek_ms(&mut self, target_ms: u64) -> Result<Option<VideoFrame>> {
        if self.is_cancelled() {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        let target_tick = if self.timescale == 0 {
            0u64
        } else {
            target_ms.saturating_mul(u64::from(self.timescale)) / 1000
        };

        let track = self
            .mp4
            .tracks()
            .get(&self.track_id)
            .ok_or_else(|| VaultError::Catalog("missing video track".into()))?;
        let start_sample = sync_sample_at(track, target_tick);

        self.decoder =
            Decoder::new().map_err(|e| VaultError::Catalog(format!("openh264 reset: {e}")))?;
        self.next_sample = start_sample;
        self.converter = {
            let track = self
                .mp4
                .tracks()
                .get(&self.track_id)
                .ok_or_else(|| VaultError::Catalog("missing video track".into()))?;
            Mp4BitstreamConverter::for_mp4_track(track)
                .map_err(|e| VaultError::Catalog(e.into()))?
        };

        // Decode forward until we reach/pass the target PTS (or first frame after key).
        let mut last = None;
        while let Some(frame) = self.next_frame()? {
            if frame.pts_ms >= target_ms {
                return Ok(Some(frame));
            }
            last = Some(frame);
        }
        Ok(last)
    }

    fn sample_pts_ms(&self, start_time: u64) -> u64 {
        if self.timescale == 0 {
            0
        } else {
            start_time.saturating_mul(1000) / u64::from(self.timescale)
        }
    }
}

/// Index by decode time, using the same time axis as mp4's sample reader.
fn sync_sample_at(track: &mp4::Mp4Track, tick: u64) -> u32 {
    let sample_count = track.sample_count().max(1);
    if !track.trafs.is_empty() {
        if track.default_sample_duration == 0 {
            return 1;
        }
        let sample = (tick / u64::from(track.default_sample_duration))
            .saturating_add(1)
            .min(u64::from(sample_count)) as u32;
        // Match the fragment start convention of mp4 0.14's sample reader.
        let samples_per_fragment = (sample_count / track.trafs.len() as u32).max(1);
        return (sample / samples_per_fragment * samples_per_fragment).max(1);
    }

    let tables = &track.trak.mdia.minf.stbl;
    let mut sample = 1u32;
    let mut elapsed = 0u64;
    for entry in &tables.stts.entries {
        let step = u64::from(entry.sample_delta);
        let end = elapsed.saturating_add(u64::from(entry.sample_count) * step);
        if tick < end {
            sample = sample.saturating_add(((tick - elapsed) / step) as u32);
            break;
        }
        elapsed = end;
        sample = sample.saturating_add(entry.sample_count);
    }
    sample = sample.min(sample_count);

    tables.stss.as_ref().map_or(sample, |keys| {
        let index = keys.entries.partition_point(|&key| key <= sample);
        index.checked_sub(1).map_or(1, |i| keys.entries[i].max(1))
    })
}

fn is_hevc(fourcc: [u8; 4]) -> bool {
    matches!(
        &fourcc,
        b"hvc1" | b"hev1" | b"hvc2" | b"dvh1" | b"dvhe" | b"dvh2"
    )
}

fn fourcc_label(fourcc: &[u8; 4]) -> String {
    if fourcc.iter().all(|b| b.is_ascii_graphic()) {
        String::from_utf8_lossy(fourcc).into_owned()
    } else {
        format!(
            "{:02x}{:02x}{:02x}{:02x}",
            fourcc[0], fourcc[1], fourcc[2], fourcc[3]
        )
    }
}

enum Engine<R: Read + Seek> {
    H264(H264Player<R>),
    Hevc(hevc::Player<R>),
}

/// Progressive MP4 player. H.264 uses OpenH264. HEVC uses the OS decoder.
pub struct VideoPlayer<R: Read + Seek> {
    inner: Engine<R>,
}

impl<R: Read + Seek> VideoPlayer<R> {
    /// Open an MP4 demuxer on `reader` (size must match the media object).
    pub fn open(mut reader: R, size: u64, cancel: Arc<AtomicBool>) -> Result<Self> {
        if cancel.load(Ordering::Acquire) {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        let sample_entry = sniff_video_sample_entry(&mut reader, size).ok().flatten();
        if let Some(fourcc) = sample_entry {
            if is_hevc(fourcc) {
                reader
                    .seek(SeekFrom::Start(0))
                    .map_err(|e| VaultError::Catalog(format!("mp4 header: {e}")))?;
                let player = hevc::Player::open(reader, size, fourcc, cancel)?;
                return Ok(Self {
                    inner: Engine::Hevc(player),
                });
            }
        }
        reader
            .seek(SeekFrom::Start(0))
            .map_err(|e| VaultError::Catalog(format!("mp4 header: {e}")))?;
        let player = H264Player::open(reader, size, cancel)?;
        Ok(Self {
            inner: Engine::H264(player),
        })
    }

    pub fn duration_ms(&self) -> u64 {
        match &self.inner {
            Engine::H264(player) => player.duration_ms(),
            Engine::Hevc(player) => player.duration_ms(),
        }
    }

    pub fn width(&self) -> u32 {
        match &self.inner {
            Engine::H264(player) => player.width(),
            Engine::Hevc(player) => player.width(),
        }
    }

    pub fn height(&self) -> u32 {
        match &self.inner {
            Engine::H264(player) => player.height(),
            Engine::Hevc(player) => player.height(),
        }
    }

    pub fn sample_count(&self) -> u32 {
        match &self.inner {
            Engine::H264(player) => player.sample_count(),
            Engine::Hevc(player) => player.sample_count(),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        match &self.inner {
            Engine::H264(player) => player.is_cancelled(),
            Engine::Hevc(player) => player.is_cancelled(),
        }
    }

    /// Decode the next picture, or `Ok(None)` at end-of-stream / cancel.
    pub fn next_frame(&mut self) -> Result<Option<VideoFrame>> {
        match &mut self.inner {
            Engine::H264(player) => player.next_frame(),
            Engine::Hevc(player) => player.next_frame(),
        }
    }

    /// Seek to approximately `target_ms` (nearest sync sample at or before).
    pub fn seek_ms(&mut self, target_ms: u64) -> Result<Option<VideoFrame>> {
        match &mut self.inner {
            Engine::H264(player) => player.seek_ms(target_ms),
            Engine::Hevc(player) => player.seek_ms(target_ms),
        }
    }
}

/// First video-track sample-entry fourcc (`avc1`, `hvc1`, …).
///
/// `mp4` 0.14 drops unknown `stsd` children, so `hvc1` never reaches [`mp4::MediaType`].
fn sniff_video_sample_entry<R: Read + Seek>(
    reader: &mut R,
    file_size: u64,
) -> std::io::Result<Option<[u8; 4]>> {
    let mut pos = 0u64;
    while pos + 8 <= file_size {
        let (typ, total, header) = read_box_at(reader, pos, file_size)?;
        if total < header {
            break;
        }
        let end = pos.saturating_add(total);
        if typ == *b"moov" {
            return video_entry_in(reader, pos + header, end.min(file_size));
        }
        if end <= pos {
            break;
        }
        pos = end;
    }
    Ok(None)
}

fn video_entry_in<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
) -> std::io::Result<Option<[u8; 4]>> {
    let mut pos = start;
    while pos + 8 <= end {
        let (typ, total, header) = read_box_at(reader, pos, end)?;
        if total < header {
            break;
        }
        let box_end = pos.saturating_add(total).min(end);
        if box_end <= pos {
            break;
        }
        if typ == *b"trak" {
            if let Some(fourcc) = entry_if_video(reader, pos + header, box_end)? {
                return Ok(Some(fourcc));
            }
        }
        pos = box_end;
    }
    Ok(None)
}

fn entry_if_video<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
) -> std::io::Result<Option<[u8; 4]>> {
    let mut handler = None;
    let mut entry = None;
    scan_track(reader, start, end, &mut handler, &mut entry)?;
    if handler == Some(*b"vide") {
        Ok(entry)
    } else {
        Ok(None)
    }
}

fn scan_track<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    handler: &mut Option<[u8; 4]>,
    entry: &mut Option<[u8; 4]>,
) -> std::io::Result<()> {
    const CONTAINERS: &[[u8; 4]] = &[*b"mdia", *b"minf", *b"stbl", *b"edts", *b"udta", *b"meta"];
    let mut pos = start;
    while pos + 8 <= end {
        let (typ, total, header) = read_box_at(reader, pos, end)?;
        if total < header {
            break;
        }
        let box_end = pos.saturating_add(total).min(end);
        if box_end <= pos {
            break;
        }
        let payload = pos + header;
        if typ == *b"hdlr" && payload + 12 <= box_end {
            reader.seek(SeekFrom::Start(payload + 8))?;
            let mut kind = [0u8; 4];
            reader.read_exact(&mut kind)?;
            *handler = Some(kind);
        } else if typ == *b"stsd" && payload + 16 <= box_end {
            reader.seek(SeekFrom::Start(payload + 12))?;
            let mut fourcc = [0u8; 4];
            reader.read_exact(&mut fourcc)?;
            *entry = Some(fourcc);
        } else if CONTAINERS.iter().any(|name| *name == typ) {
            scan_track(reader, payload, box_end, handler, entry)?;
        }
        pos = box_end;
    }
    Ok(())
}

fn read_box_at<R: Read + Seek>(
    reader: &mut R,
    pos: u64,
    limit: u64,
) -> std::io::Result<([u8; 4], u64, u64)> {
    reader.seek(SeekFrom::Start(pos))?;
    let mut hdr = [0u8; 8];
    reader.read_exact(&mut hdr)?;
    let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let typ = [hdr[4], hdr[5], hdr[6], hdr[7]];
    if size32 == 1 {
        let mut ext = [0u8; 8];
        reader.read_exact(&mut ext)?;
        let largesize = u64::from_be_bytes(ext);
        if largesize < 16 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "bad mp4 largesize",
            ));
        }
        Ok((typ, largesize, 16))
    } else if size32 == 0 {
        Ok((typ, limit.saturating_sub(pos), 8))
    } else if size32 < 8 {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "bad mp4 box size",
        ))
    } else {
        Ok((typ, u64::from(size32), 8))
    }
}

/// Open a player over an in-RAM MP4 slice (tests / tiny fixtures).
pub fn open_slice(
    bytes: &'static [u8],
    cancel: Arc<AtomicBool>,
) -> Result<VideoPlayer<ProgressiveIo<SliceByteSource<'static>>>> {
    let size = bytes.len() as u64;
    let io = ProgressiveIo::new(SliceByteSource::with_cancel(bytes, Arc::clone(&cancel)));
    VideoPlayer::open(io, size, cancel)
}

/// Open a player over any [`ByteSource`] (vault-backed progressive reads).
pub fn open_source<S: ByteSource>(
    source: S,
    cancel: Arc<AtomicBool>,
) -> Result<VideoPlayer<ProgressiveIo<S>>> {
    let size = source.len();
    let io = ProgressiveIo::new(source);
    VideoPlayer::open(io, size, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    static DEMO: &[u8] = include_bytes!("../testdata_tiny.mp4");
    static DEMO_STREAM: &[u8] = include_bytes!("../testdata_demo.mp4");

    #[test]
    fn hvc1_names_hevc_instead_of_unsupported_media_type() {
        // Same fixture as a working H.264 clip, with the sample-entry fourcc
        // rewritten to hvc1 (Apple HEVC). The mp4 crate drops that box and
        // reports "unsupported media type". OpenH264 cannot decode HEVC.
        let mut bytes = DEMO.to_vec();
        // ftyp also lists the brand "avc1". The sample entry is the avc1 box after stsd.
        let stsd = bytes.windows(4).position(|w| w == b"stsd").expect("stsd");
        let rel = bytes[stsd..]
            .windows(4)
            .position(|w| w == b"avc1")
            .expect("sample entry");
        let pos = stsd + rel;
        bytes[pos..pos + 4].copy_from_slice(b"hvc1");
        let cancel = Arc::new(AtomicBool::new(false));
        let err = match VideoPlayer::open(std::io::Cursor::new(bytes), DEMO.len() as u64, cancel) {
            Ok(_) => panic!("hvc1 must not open as H.264"),
            Err(err) => err,
        };
        let msg = err.to_string();
        assert!(msg.contains("HEVC"), "{msg}");
        assert!(msg.contains("hvc1"), "{msg}");
        assert!(!msg.contains("unsupported media type"), "{msg}");
        #[cfg(windows)]
        assert!(msg.contains("Media Foundation"), "{msg}");
        #[cfg(target_os = "linux")]
        assert!(msg.contains("GStreamer"), "{msg}");
    }

    #[test]
    fn decodes_first_frame_from_fixture() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut player = open_slice(DEMO, cancel).unwrap();
        let frame = player.next_frame().unwrap().expect("frame");
        assert_eq!((frame.image.width, frame.image.height), (160, 120));
        assert_eq!(frame.image.pixels.len(), 160 * 120 * 4);
        assert!(player.duration_ms() >= 1000);
    }

    #[test]
    fn seek_returns_frame_near_target() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut player = open_slice(DEMO_STREAM, Arc::clone(&cancel)).unwrap();
        let mid = player.duration_ms() / 2;
        let frame = player.seek_ms(mid).unwrap().expect("seek frame");
        assert!(frame.image.width >= 160);
        // Allow a little slack around the target.
        assert!(frame.pts_ms + 1500 >= mid || mid.saturating_sub(frame.pts_ms) < 1500);
    }

    #[test]
    fn seek_reads_samples_near_the_target_keyframe() {
        // Synthetic 4-second 64x64 fixture. GOPs start at 0, 1, 2 and 3 seconds.
        static CLIP: &[u8] = include_bytes!("seek_test.mp4");
        struct SeekTrace {
            reject_before: Arc<std::sync::atomic::AtomicU64>,
            early_reads: Arc<std::sync::atomic::AtomicU64>,
        }

        impl ByteSource for SeekTrace {
            fn len(&self) -> u64 {
                CLIP.len() as u64
            }

            fn read_at(&mut self, position: u64, out: &mut [u8]) -> Result<usize> {
                if position < self.reject_before.load(Ordering::Relaxed) {
                    self.early_reads.fetch_add(1, Ordering::Relaxed);
                    return Err(VaultError::Catalog("seek reread an earlier GOP".into()));
                }
                let start = (position as usize).min(CLIP.len());
                let count = out.len().min(CLIP.len() - start);
                out[..count].copy_from_slice(&CLIP[start..start + count]);
                Ok(count)
            }
        }

        let reject_before = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let early_reads = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut player = open_source(
            SeekTrace {
                reject_before: Arc::clone(&reject_before),
                early_reads: Arc::clone(&early_reads),
            },
            cancel,
        )
        .unwrap();
        // GOP 3 starts after byte 8000. Earlier payloads must never be requested
        // while locating the indexed keyframe.
        reject_before.store(8000, Ordering::Relaxed);
        let frame = player.seek_ms(3250).unwrap().expect("seek frame");
        assert_eq!(frame.pts_ms, 3250);
        assert_eq!(early_reads.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn cancel_stops_decode() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut player = open_slice(DEMO, Arc::clone(&cancel)).unwrap();
        cancel.store(true, Ordering::Release);
        assert!(player.next_frame().is_err());
    }

    #[test]
    fn hevc_open_budget_matches_android_lookahead() {
        assert_eq!(hevc::OPEN_CHUNKS, 32);
        assert_eq!(hevc::OPEN_BYTES, 32 * u64::from(crate::CHUNK_BYTES));
        assert_eq!(hevc::REFILL_BYTES, hevc::OPEN_BYTES);
    }

    #[test]
    fn progressive_reads_do_not_require_full_file_up_front() {
        use std::collections::HashSet;
        use std::sync::Mutex;

        // Unique 128 KiB chunk indices touched while opening + decoding frame 0.
        struct CountSource {
            bytes: &'static [u8],
            chunks: Arc<Mutex<HashSet<u32>>>,
        }
        impl ByteSource for CountSource {
            fn len(&self) -> u64 {
                self.bytes.len() as u64
            }
            fn read_at(&mut self, position: u64, out: &mut [u8]) -> Result<usize> {
                if position >= self.bytes.len() as u64 {
                    return Ok(0);
                }
                let start = position as usize;
                let n = out.len().min(self.bytes.len() - start);
                out[..n].copy_from_slice(&self.bytes[start..start + n]);
                let first = (start as u64 / u64::from(crate::CHUNK_BYTES)) as u32;
                let last = ((start + n - 1) as u64 / u64::from(crate::CHUNK_BYTES)) as u32;
                let mut set = self.chunks.lock().unwrap();
                for i in first..=last {
                    set.insert(i);
                }
                Ok(n)
            }
        }

        let chunks = Arc::new(Mutex::new(HashSet::new()));
        let source = CountSource {
            bytes: DEMO_STREAM,
            chunks: Arc::clone(&chunks),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let mut player = open_source(source, cancel).unwrap();
        let _ = player.next_frame().unwrap().expect("frame");
        let touched = chunks.lock().unwrap().len();
        let total = ((DEMO_STREAM.len() as u64 + u64::from(crate::CHUNK_BYTES) - 1)
            / u64::from(crate::CHUNK_BYTES)) as usize;
        assert!(total >= 2, "fixture should span >1 chunk");
        // First frame must not require every chunk (moov is faststart).
        assert!(
            touched < total,
            "touched {touched}/{total} chunks — expected progressive open"
        );
    }
}
