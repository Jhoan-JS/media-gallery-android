use super::{frame_from_sample, make_element};
use crate::error::{Result, VaultError};
use crate::video::VideoFrame;

use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gst::prelude::*;
use gst_app::{AppSink, AppSrc, AppSrcCallbacks, AppStreamType};

pub(in crate::video) struct Native {
    pipeline: gst::Pipeline,
    sink: AppSink,
    audio: Arc<Mutex<AudioOutput>>,
    read_error: Arc<Mutex<Option<String>>>,
    waiting_for_bytes: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    pending_seek: Option<(u64, bool)>,
    seeking: bool,
    ended: bool,
    has_picture: bool,
    playing: bool,
    last_pts: Option<u64>,
    byte_wait_at: Option<Instant>,
    paused_for_buffering: bool,
}

struct AudioOutput {
    sink: Option<gst::Element>,
    volume: f64,
}

impl Native {
    pub(in crate::video) fn open<R: Read + Seek + Send + 'static>(
        reader: R,
        length: u64,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self> {
        if cancel.load(Ordering::Acquire) {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        gst::init().map_err(gst_error)?;
        let pipeline = gst::Pipeline::with_name("gallery-playback");
        let source = make_element("appsrc", "source", *b"mp4 ")?;
        let demux = make_element("qtdemux", "demux", *b"mp4 ")?;
        let video = stream_bin(
            "queue name=input ! decodebin ! videoconvert ! appsink name=picture sync=true max-buffers=2 drop=true wait-on-eos=false",
        )?;
        let sink = video
            .by_name("picture")
            .and_then(|element| element.downcast::<AppSink>().ok())
            .ok_or_else(|| VaultError::Catalog("GStreamer did not create a picture sink".into()))?;
        sink.set_caps(Some(
            &gst::Caps::builder("video/x-raw")
                .field("format", "RGBA")
                .build(),
        ));
        pipeline.add_many([&source, &demux]).map_err(gst_error)?;
        pipeline.add(&video).map_err(gst_error)?;
        source.link(&demux).map_err(gst_error)?;

        let appsrc = source
            .downcast::<AppSrc>()
            .map_err(|_| VaultError::Catalog("GStreamer did not create appsrc".into()))?;
        appsrc.set_caps(Some(
            &gst::Caps::builder("video/quicktime")
                .field("variant", "iso")
                .build(),
        ));
        appsrc.set_format(gst::Format::Bytes);
        appsrc.set_stream_type(AppStreamType::RandomAccess);
        appsrc.set_size(i64::try_from(length).map_err(gst_error)?);
        // qtdemux performs seeks in pull mode itself. appsrc restarts its byte
        // segment at zero on a flushing seek; feeding that reset back to the
        // demuxer would replace the time segment just selected by the seek.
        let source_pad = appsrc
            .static_pad("src")
            .ok_or_else(|| VaultError::Catalog("GStreamer did not create a source pad".into()))?;
        let have_segment = AtomicBool::new(false);
        source_pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
            if matches!(
                info.event().map(|event| event.view()),
                Some(gst::EventView::Segment(_))
            ) && have_segment.swap(true, Ordering::Relaxed)
            {
                gst::PadProbeReturn::Drop
            } else {
                gst::PadProbeReturn::Ok
            }
        });
        let read_error = Arc::new(Mutex::new(None));
        let waiting_for_bytes = Arc::new(AtomicBool::new(false));
        set_source_callbacks(
            &appsrc,
            reader,
            length,
            Arc::clone(&cancel),
            Arc::clone(&read_error),
            Arc::clone(&waiting_for_bytes),
        );

        let audio = Arc::new(Mutex::new(AudioOutput {
            sink: None,
            volume: 1.0,
        }));
        let video_input = video.static_pad("sink").ok_or_else(|| {
            VaultError::Catalog("GStreamer did not create the video input".into())
        })?;
        let audio_target = Arc::clone(&audio);
        let pipeline_weak = pipeline.downgrade();
        let pad_error = Arc::clone(&read_error);
        demux.connect_pad_added(move |_, pad| {
            let name = pad.name();
            if name.starts_with("video") && !video_input.is_linked() {
                if let Err(error) = pad.link(&video_input) {
                    record_error(&pad_error, error);
                }
            }
            if name.starts_with("audio") {
                if let Some(pipeline) = pipeline_weak.upgrade() {
                    if let Err(error) = add_audio(&pipeline, pad, &audio_target) {
                        record_error(&pad_error, error);
                    }
                }
            }
        });

        let player = Self {
            pipeline,
            sink,
            audio,
            read_error,
            waiting_for_bytes,
            cancel,
            pending_seek: None,
            seeking: false,
            ended: false,
            has_picture: false,
            playing: false,
            last_pts: None,
            byte_wait_at: None,
            paused_for_buffering: false,
        };
        player
            .pipeline
            .set_state(gst::State::Paused)
            .map_err(gst_error)?;
        Ok(player)
    }

    pub(in crate::video) fn set_volume(&mut self, volume: f32) -> Result<()> {
        let mut audio = self
            .audio
            .lock()
            .map_err(|_| VaultError::Catalog("audio control lock was poisoned".into()))?;
        audio.volume = f64::from(volume.clamp(0.0, 1.0));
        if let Some(sink) = &audio.sink {
            sink.set_property("volume", audio.volume);
        }
        Ok(())
    }

    pub(in crate::video) fn set_playing(&mut self, playing: bool) -> Result<()> {
        self.playing = playing;
        if !playing || !self.paused_for_buffering {
            self.set_state()?;
        }
        Ok(())
    }

    fn set_state(&self) -> Result<()> {
        let state = if self.playing && !self.paused_for_buffering {
            gst::State::Playing
        } else {
            gst::State::Paused
        };
        self.pipeline.set_state(state).map_err(gst_error)?;
        Ok(())
    }

    pub(in crate::video) fn seek_ms(&mut self, position: u64, nearest: bool) -> Result<()> {
        self.pending_seek = Some((position, nearest));
        self.ended = false;
        self.apply_seek()
    }

    fn apply_seek(&mut self) -> Result<()> {
        if let Some((position, nearest)) = self.pending_seek {
            if self.pipeline.current_state() >= gst::State::Paused {
                let mode = if nearest {
                    gst::SeekFlags::KEY_UNIT | gst::SeekFlags::SNAP_NEAREST
                } else {
                    gst::SeekFlags::ACCURATE
                };
                self.pipeline
                    .seek_simple(
                        gst::SeekFlags::FLUSH | mode,
                        gst::ClockTime::from_mseconds(position),
                    )
                    .map_err(gst_error)?;
                self.pending_seek = None;
                self.seeking = true;
                self.last_pts = None;
            }
        }
        Ok(())
    }

    fn take_read_error(&self) -> Option<VaultError> {
        self.read_error
            .lock()
            .ok()
            .and_then(|mut error| error.take())
            .map(VaultError::Catalog)
    }

    pub(in crate::video) fn poll_frame(&mut self) -> Result<Option<VideoFrame>> {
        if self.cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        if let Some(error) = self.take_read_error() {
            return Err(error);
        }

        if let Some(bus) = self.pipeline.bus() {
            while let Some(message) = bus.pop() {
                match message.view() {
                    gst::MessageView::Error(error) => {
                        return Err(self
                            .take_read_error()
                            .unwrap_or_else(|| gst_error(error.error())));
                    }
                    gst::MessageView::Eos(_) => self.ended = true,
                    _ => {}
                }
            }
        }
        self.apply_seek()?;
        if self.pending_seek.is_some() {
            return Ok(None);
        }

        let waiting = self.waiting_for_bytes.load(Ordering::Acquire);
        if waiting && self.playing {
            let started = self.byte_wait_at.get_or_insert_with(Instant::now);
            if !self.paused_for_buffering && started.elapsed() >= Duration::from_millis(250) {
                self.paused_for_buffering = true;
                self.set_state()?;
            }
        } else {
            self.byte_wait_at = None;
            if self.paused_for_buffering {
                self.paused_for_buffering = false;
                self.set_state()?;
            }
        }

        // Pull preroll first while paused. Pulling a regular sample may
        // clear the sole preroll frame even when the sample queue is empty.
        let sample = if self.is_seeking() || !self.playing || self.last_pts.is_none() {
            self.sink
                .try_pull_preroll(gst::ClockTime::ZERO)
                .or_else(|| self.sink.try_pull_sample(gst::ClockTime::ZERO))
        } else {
            self.sink.try_pull_sample(gst::ClockTime::ZERO)
        };
        let Some(sample) = sample else {
            if self.has_picture && !self.is_seeking() && self.sink.is_eos() {
                self.ended = true;
            }
            return Ok(None);
        };
        let frame = frame_from_sample(&sample, *b"mp4 ")?;
        // A flushing seek clears the old appsink samples. Receiving a new
        // frame also acknowledges a paused seek, which only has one preroll.
        self.seeking = false;
        if self.last_pts == Some(frame.pts_ms) {
            return Ok(None);
        }
        self.last_pts = Some(frame.pts_ms);
        self.has_picture = true;
        Ok(Some(frame))
    }

    pub(in crate::video) fn position_ms(&self) -> u64 {
        self.pipeline
            .query_position::<gst::ClockTime>()
            .map_or(0, |t| t.mseconds())
    }

    pub(in crate::video) fn duration_ms(&self) -> u64 {
        self.pipeline
            .query_duration::<gst::ClockTime>()
            .map_or(0, |t| t.mseconds())
    }

    pub(in crate::video) fn is_seeking(&self) -> bool {
        self.pending_seek.is_some() || self.seeking
    }

    pub(in crate::video) fn is_buffering(&self) -> bool {
        !self.has_picture || self.paused_for_buffering
    }

    #[cfg(test)]
    pub(in crate::video) fn has_audio(&self) -> bool {
        self.audio.lock().is_ok_and(|audio| audio.sink.is_some())
    }

    pub(in crate::video) fn is_ended(&self) -> bool {
        self.ended
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn stream_bin(description: &str) -> Result<gst::Bin> {
    let bin = gst::parse::bin_from_description(description, false).map_err(gst_error)?;
    let queue_sink = bin
        .by_name("input")
        .and_then(|queue| queue.static_pad("sink"))
        .ok_or_else(|| VaultError::Catalog("GStreamer did not create the stream queue".into()))?;
    // The parser can ghost the downstream converter's input before decodebin
    // creates its output pad. Expose the queue's compressed input explicitly.
    let input = gst::GhostPad::builder_with_target(&queue_sink)
        .map_err(gst_error)?
        .name("sink")
        .build();
    bin.add_pad(&input).map_err(gst_error)?;
    Ok(bin)
}

fn add_audio(pipeline: &gst::Pipeline, pad: &gst::Pad, target: &Mutex<AudioOutput>) -> Result<()> {
    let mut audio = target
        .lock()
        .map_err(|_| VaultError::Catalog("audio control lock was poisoned".into()))?;
    if audio.sink.is_some() {
        return Ok(());
    }
    let branch = stream_bin(
        "queue name=input ! decodebin ! audioconvert ! audioresample ! volume name=gain ! autoaudiosink",
    )?;
    let gain = branch
        .by_name("gain")
        .ok_or_else(|| VaultError::Catalog("GStreamer did not create volume control".into()))?;
    gain.set_property("volume", audio.volume);
    let input = branch
        .static_pad("sink")
        .ok_or_else(|| VaultError::Catalog("GStreamer did not create an audio input".into()))?;
    pipeline.add(&branch).map_err(gst_error)?;
    pad.link(&input).map_err(gst_error)?;
    branch.sync_state_with_parent().map_err(gst_error)?;
    audio.sink = Some(gain);
    Ok(())
}

fn set_source_callbacks(
    source: &AppSrc,
    reader: impl Read + Seek + Send + 'static,
    length: u64,
    cancel: Arc<AtomicBool>,
    read_error: Arc<Mutex<Option<String>>>,
    waiting_for_bytes: Arc<AtomicBool>,
) {
    let input = Arc::new(Mutex::new((reader, 0u64)));
    let seek_input = Arc::clone(&input);
    let seek_error = Arc::clone(&read_error);
    source.set_callbacks(
        AppSrcCallbacks::builder()
            .seek_data(move |_, offset| {
                if offset > length {
                    return false;
                }
                let Ok(mut state) = seek_input.lock() else {
                    return false;
                };
                match state.0.seek(SeekFrom::Start(offset)) {
                    Ok(_) => {
                        state.1 = offset;
                        true
                    }
                    Err(error) => {
                        record_error(&seek_error, error);
                        false
                    }
                }
            })
            .need_data(move |source, requested| {
                let Ok(mut state) = input.lock() else {
                    record_error(&read_error, "media reader lock was poisoned");
                    let _ = source.end_of_stream();
                    return;
                };
                if cancel.load(Ordering::Acquire) || state.1 >= length {
                    let _ = source.end_of_stream();
                    return;
                }
                // Random-access appsrc requires the exact requested size, except at EOF.
                let count = u64::from(requested).min(length - state.1);
                if count == 0 || count > 16 * 1024 * 1024 {
                    record_error(&read_error, "GStreamer requested an invalid MP4 read size");
                    let _ = source.end_of_stream();
                    return;
                }
                let mut bytes = vec![0u8; count as usize];
                waiting_for_bytes.store(true, Ordering::Release);
                let read = state.0.read_exact(&mut bytes);
                waiting_for_bytes.store(false, Ordering::Release);
                if let Err(error) = read {
                    record_error(&read_error, error);
                    let _ = source.end_of_stream();
                    return;
                }
                state.1 += count;
                drop(state);
                let _ = source.push_buffer(gst::Buffer::from_mut_slice(bytes));
            })
            .build(),
    );
}

fn record_error(error: &Mutex<Option<String>>, message: impl std::fmt::Display) {
    if let Ok(mut slot) = error.lock() {
        if slot.is_none() {
            *slot = Some(message.to_string());
        }
    }
}

fn gst_error(error: impl std::fmt::Display) -> VaultError {
    VaultError::Catalog(format!("GStreamer playback: {error}"))
}
