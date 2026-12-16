//! Progressive H.264/MP4 decode fed from 128 KiB vault/IPC chunks (no plaintext temps).
//!
//! Demux via `mp4` over [`crate::chunk_io::ProgressiveIo`]; decode via OpenH264.
//! Audio is ignored in v1 — picture frames drive the viewer.

mod avcc;

use std::io::{Read, Seek};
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
pub struct VideoPlayer<R: Read + Seek> {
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

impl<R: Read + Seek> VideoPlayer<R> {
    /// Open an MP4 demuxer on `reader` (size must match the media object).
    pub fn open(reader: R, size: u64, cancel: Arc<AtomicBool>) -> Result<Self> {
        if cancel.load(Ordering::Acquire) {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        let mp4 = Mp4Reader::read_header(reader, size)
            .map_err(|e| VaultError::Catalog(format!("mp4 header: {e}")))?;
        Self::from_mp4(mp4, cancel)
    }

    fn from_mp4(mp4: Mp4Reader<R>, cancel: Arc<AtomicBool>) -> Result<Self> {
        let (track_id, sample_count, timescale, duration_ms, width, height) = {
            let (id, track) = mp4
                .tracks()
                .iter()
                .find(|(_, t)| matches!(t.track_type(), Ok(mp4::TrackType::Video)))
                .map(|(id, t)| (*id, t))
                .ok_or_else(|| VaultError::Catalog("no video track".into()))?;
            let media_type = track
                .media_type()
                .map_err(|e| VaultError::Catalog(format!("media type: {e}")))?;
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
        let decoder =
            Decoder::new().map_err(|e| VaultError::Catalog(format!("openh264: {e}")))?;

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

        let mut start_sample = 1u32;
        for i in 1..=self.sample_count {
            let Ok(Some(sample)) = self.mp4.read_sample(self.track_id, i) else {
                continue;
            };
            if sample.start_time > target_tick {
                break;
            }
            if sample.is_sync {
                start_sample = i;
            }
        }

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
            last = Some(frame.clone());
            if frame.pts_ms >= target_ms {
                return Ok(Some(frame));
            }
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

/// Open a player over an in-RAM MP4 slice (tests / tiny fixtures).
pub fn open_slice(bytes: &'static [u8], cancel: Arc<AtomicBool>) -> Result<VideoPlayer<ProgressiveIo<SliceByteSource<'static>>>> {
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
    fn cancel_stops_decode() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut player = open_slice(DEMO, Arc::clone(&cancel)).unwrap();
        cancel.store(true, Ordering::Release);
        assert!(player.next_frame().is_err());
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
