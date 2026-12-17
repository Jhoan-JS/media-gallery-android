use std::sync::{atomic::AtomicBool, Arc};

use crate::chunk_io::{ByteSource, ProgressiveIo};
use crate::error::Result;

use super::VideoFrame;

#[cfg(target_os = "linux")]
use super::hevc::gst::Native as Platform;
#[cfg(windows)]
use super::hevc::mf::Native as Platform;

pub struct PlaybackPlayer {
    inner: Platform,
}

/// A single native playback session over a random-access source in RAM.
/// The source must be owned because the OS can read on its own thread.
pub fn open_playback<S: ByteSource + Send + 'static>(
    source: S,
    cancel: Arc<AtomicBool>,
) -> Result<PlaybackPlayer> {
    let length = source.len();
    let reader = ProgressiveIo::new(source);
    Ok(PlaybackPlayer {
        inner: Platform::open(reader, length, cancel)?,
    })
}

impl PlaybackPlayer {
    pub fn set_playing(&mut self, playing: bool) -> Result<()> {
        self.inner.set_playing(playing)
    }

    pub fn seek_ms(&mut self, position: u64) -> Result<()> {
        self.inner.seek_ms(position, false)
    }

    /// Interactive seek to the nearest sync sample, like Android's scrub control.
    pub fn seek_near_ms(&mut self, position: u64) -> Result<()> {
        self.inner.seek_ms(position, true)
    }

    pub fn set_render_size(&mut self, width: u32, height: u32) {
        #[cfg(windows)]
        self.inner.set_render_size(width, height);
        #[cfg(not(windows))]
        let _ = (width, height);
    }

    pub fn poll_frame(&mut self) -> Result<Option<VideoFrame>> {
        self.inner.poll_frame()
    }

    pub fn position_ms(&self) -> u64 {
        self.inner.position_ms()
    }

    pub fn duration_ms(&self) -> u64 {
        self.inner.duration_ms()
    }

    pub fn is_buffering(&self) -> bool {
        self.inner.is_buffering()
    }

    pub fn is_seeking(&self) -> bool {
        self.inner.is_seeking()
    }

    pub fn set_volume(&mut self, volume: f32) -> Result<()> {
        self.inner.set_volume(volume)
    }

    pub fn is_ended(&self) -> bool {
        self.inner.is_ended()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::{atomic::Ordering, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    struct ReadTrace {
        bytes: Vec<u8>,
        blocks: Arc<Mutex<BTreeSet<u64>>>,
    }

    impl ByteSource for ReadTrace {
        fn len(&self) -> u64 {
            self.bytes.len() as u64
        }

        fn read_at(&mut self, offset: u64, out: &mut [u8]) -> Result<usize> {
            let start = usize::try_from(offset)
                .unwrap_or(usize::MAX)
                .min(self.bytes.len());
            let count = out.len().min(self.bytes.len() - start);
            out[..count].copy_from_slice(&self.bytes[start..start + count]);
            if count != 0 {
                let chunk = u64::from(crate::CHUNK_BYTES);
                self.blocks
                    .lock()
                    .unwrap()
                    .extend(offset / chunk..=(offset + count as u64 - 1) / chunk);
            }
            Ok(count)
        }
    }

    #[test]
    #[ignore = "requires native audiovisual playback components"]
    fn native_video_and_audio_timeline() {
        let bytes = std::env::var_os("GALLERY_SYNTHETIC_MP4")
            .map(std::fs::read)
            .transpose()
            .unwrap()
            .unwrap_or_else(|| include_bytes!("../testdata_demo.mp4").to_vec());
        let size = bytes.len() as u64;
        let cancel = Arc::new(AtomicBool::new(false));
        let blocks = Arc::new(Mutex::new(BTreeSet::new()));
        let source = ReadTrace {
            bytes,
            blocks: Arc::clone(&blocks),
        };
        let mut player = open_playback(source, Arc::clone(&cancel)).unwrap();
        player.set_volume(0.0).unwrap();
        player.set_playing(true).unwrap();

        let until = Instant::now() + Duration::from_secs(10);
        let mut first_frame = None;
        while Instant::now() < until {
            if let Some(frame) = player.poll_frame().unwrap() {
                first_frame.get_or_insert_with(|| {
                    let touched = blocks.lock().unwrap().len() as u64;
                    let total = size.div_ceil(u64::from(crate::CHUNK_BYTES));
                    if total > 32 {
                        assert!(touched < total, "first picture read all {total} blocks");
                    }
                    eprintln!(
                        "first frame {} ms, touched {touched}/{total} blocks",
                        frame.pts_ms
                    );
                    frame.pts_ms
                });
                if player.position_ms() >= 300 {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(first_frame.is_some(), "native engine returned no picture");
        assert!(
            player.position_ms() >= 300,
            "playback clock did not advance"
        );
        assert!(player.inner.has_audio());

        let duration = player.duration_ms();
        assert!(duration > 1000);
        assert_seek(&mut player, duration / 2);
        player.set_playing(false).unwrap();
        assert_seek(&mut player, duration / 4);
        cancel.store(true, Ordering::Release);
        assert!(player.poll_frame().unwrap().is_none());
    }

    fn assert_seek(player: &mut PlaybackPlayer, target: u64) {
        player.seek_ms(target).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if let Some(frame) = player.poll_frame().unwrap() {
                if !player.is_seeking() && frame.pts_ms.abs_diff(target) < 500 {
                    return;
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("no picture near seek target {target} ms");
    }
}
