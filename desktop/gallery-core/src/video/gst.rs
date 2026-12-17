//! In-memory GStreamer HEVC decode.
//!
//! The vault reader is not `Send`, and GStreamer pulls on a streaming thread.
//! Open decrypts a startup window into a growable RAM buffer, then `appsrc`
//! serves that buffer. When the prefix ends, another window is pulled so
//! prefetch / redial can keep a long clip moving. The buffer is zeroized when
//! the player drops. Nothing is written to disk and nothing is given a URI.

use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gst::prelude::*;
use gst_app::{AppSink, AppSrc, AppSrcCallbacks, AppStreamType};
use zeroize::Zeroize;

use super::{codec_missing, decode_error, OPEN_BYTES, REFILL_BYTES};
use crate::error::{Result, VaultError};
use crate::image_decode::RgbaImage;
use crate::video::VideoFrame;

const FIRST_FRAME_WAIT: Duration = Duration::from_secs(8);

struct Secret {
    bytes: Mutex<Vec<u8>>,
    len: AtomicU64,
}

impl Drop for Secret {
    fn drop(&mut self) {
        if let Ok(mut bytes) = self.bytes.lock() {
            bytes.zeroize();
        }
    }
}

impl Secret {
    fn from_vec(bytes: Vec<u8>) -> Self {
        let len = bytes.len() as u64;
        Self {
            bytes: Mutex::new(bytes),
            len: AtomicU64::new(len),
        }
    }

    fn len(&self) -> u64 {
        self.len.load(Ordering::Acquire)
    }
}

pub(super) struct Backend<R: Read + Seek> {
    pipeline: gst::Pipeline,
    appsink: AppSink,
    plaintext: Arc<Secret>,
    tail: Option<R>,
    catalog_size: u64,
    cancel: Arc<AtomicBool>,
    fourcc: [u8; 4],
    duration_ms: u64,
    width: u32,
    height: u32,
    last_pts_ms: u64,
    primed: Option<VideoFrame>,
}

impl<R: Read + Seek> Drop for Backend<R> {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl<R: Read + Seek> Backend<R> {
    pub(super) fn open(
        mut reader: R,
        size: u64,
        fourcc: [u8; 4],
        cancel: Arc<AtomicBool>,
    ) -> Result<Self> {
        let bytes = read_prefix(&mut reader, size, OPEN_BYTES, fourcc, &cancel)?;
        let got = bytes.len() as u64;
        let plaintext = Arc::new(Secret::from_vec(bytes));
        gst::init()
            .map_err(|err| codec_missing(fourcc, &format!("GStreamer failed to start ({err})")))?;

        let pipeline = build_pipeline(fourcc, Arc::clone(&plaintext))?;
        let sink_el = pipeline
            .by_name("sink")
            .ok_or_else(|| decode_error(fourcc, "GStreamer pipeline has no appsink"))?;
        let appsink = sink_el
            .downcast::<AppSink>()
            .map_err(|_| decode_error(fourcc, "GStreamer appsink element has the wrong type"))?;

        pipeline
            .set_state(gst::State::Playing)
            .map_err(|_| decode_error(fourcc, "GStreamer could not start playback"))?;

        let mut backend = Self {
            pipeline,
            appsink,
            plaintext,
            tail: if got >= size { None } else { Some(reader) },
            catalog_size: size,
            cancel,
            fourcc,
            duration_ms: 0,
            width: 0,
            height: 0,
            last_pts_ms: 0,
            primed: None,
        };
        match backend.pull(Some(Instant::now() + FIRST_FRAME_WAIT))? {
            Some(frame) => {
                backend.width = frame.image.width;
                backend.height = frame.image.height;
                backend.duration_ms = backend.query_duration();
                backend.last_pts_ms = frame.pts_ms;
                backend.primed = Some(frame);
                Ok(backend)
            }
            None => Err(codec_missing(
                fourcc,
                "no picture was decoded. The H.265 decoder plugin may be missing.",
            )),
        }
    }

    pub(super) fn duration_ms(&self) -> u64 {
        self.duration_ms
    }
    pub(super) fn width(&self) -> u32 {
        self.width
    }
    pub(super) fn height(&self) -> u32 {
        self.height
    }
    pub(super) fn sample_count(&self) -> u32 {
        0
    }
    pub(super) fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    pub(super) fn next_frame(&mut self) -> Result<Option<VideoFrame>> {
        if let Some(frame) = self.primed.take() {
            return Ok(Some(frame));
        }
        match self.pull(None)? {
            Some(frame) => {
                self.last_pts_ms = frame.pts_ms;
                Ok(Some(frame))
            }
            None => {
                if self.extend_and_reopen()? {
                    match self.pull(None)? {
                        Some(frame) => {
                            self.last_pts_ms = frame.pts_ms;
                            Ok(Some(frame))
                        }
                        None => Ok(None),
                    }
                } else {
                    Ok(None)
                }
            }
        }
    }

    pub(super) fn seek_ms(&mut self, target_ms: u64) -> Result<Option<VideoFrame>> {
        if self.is_cancelled() {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        self.primed = None;
        while self.plaintext.len() < self.catalog_size {
            if self.duration_ms > 0 && self.plaintext.len() > 0 {
                let approx =
                    target_ms.saturating_mul(self.catalog_size) / self.duration_ms.max(1);
                if self.plaintext.len() >= approx.saturating_add(OPEN_BYTES / 4) {
                    break;
                }
            }
            if !self.extend_prefix(REFILL_BYTES)? {
                break;
            }
        }
        if self.plaintext.len() < self.catalog_size && self.tail.is_some() {
            self.rebuild_pipeline(0)?;
        }
        self.pipeline
            .seek_simple(
                gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
                gst::ClockTime::from_mseconds(target_ms),
            )
            .map_err(|_| {
                decode_error(
                    self.fourcc,
                    "GStreamer could not seek inside the in-memory clip",
                )
            })?;
        let mut last = None;
        loop {
            match self.pull(None)? {
                Some(frame) => {
                    let done = frame.pts_ms >= target_ms;
                    self.last_pts_ms = frame.pts_ms;
                    last = Some(frame);
                    if done {
                        return Ok(last);
                    }
                }
                None => {
                    if self.extend_and_reopen()? {
                        continue;
                    }
                    return Ok(last);
                }
            }
        }
    }

    fn extend_and_reopen(&mut self) -> Result<bool> {
        if self.is_cancelled() {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        if !self.extend_prefix(REFILL_BYTES)? {
            return Ok(false);
        }
        self.rebuild_pipeline(self.last_pts_ms)?;
        Ok(true)
    }

    fn extend_prefix(&mut self, budget: u64) -> Result<bool> {
        if self.tail.is_none() {
            return Ok(false);
        }
        let before = self.plaintext.len();
        if before >= self.catalog_size {
            self.tail = None;
            return Ok(false);
        }
        let catalog_size = self.catalog_size;
        let fourcc = self.fourcc;
        let cancel = Arc::clone(&self.cancel);
        let plaintext = Arc::clone(&self.plaintext);
        let reader = self.tail.as_mut().expect("tail checked");
        let added = append_prefix(reader, &plaintext, catalog_size, budget, fourcc, &cancel)?;
        if self.plaintext.len() >= self.catalog_size {
            self.tail = None;
        }
        Ok(added > 0)
    }

    fn rebuild_pipeline(&mut self, from_ms: u64) -> Result<()> {
        let _ = self.pipeline.set_state(gst::State::Null);
        let pipeline = build_pipeline(self.fourcc, Arc::clone(&self.plaintext))?;
        let sink_el = pipeline
            .by_name("sink")
            .ok_or_else(|| decode_error(self.fourcc, "GStreamer pipeline has no appsink"))?;
        let appsink = sink_el
            .downcast::<AppSink>()
            .map_err(|_| decode_error(self.fourcc, "GStreamer appsink element has the wrong type"))?;
        pipeline
            .set_state(gst::State::Playing)
            .map_err(|_| decode_error(self.fourcc, "GStreamer could not start playback"))?;
        self.pipeline = pipeline;
        self.appsink = appsink;
        if from_ms > 0 {
            let _ = self.pipeline.seek_simple(
                gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
                gst::ClockTime::from_mseconds(from_ms),
            );
        }
        Ok(())
    }

    fn query_duration(&self) -> u64 {
        self.pipeline
            .query_duration::<gst::ClockTime>()
            .map(|time| time.mseconds())
            .unwrap_or(0)
    }

    fn pull(&mut self, deadline: Option<Instant>) -> Result<Option<VideoFrame>> {
        loop {
            if self.is_cancelled() {
                return Err(VaultError::Catalog("viewer closed".into()));
            }
            if let Some(limit) = deadline {
                if Instant::now() >= limit {
                    return Err(codec_missing(
                        self.fourcc,
                        "timed out waiting for a decoded picture",
                    ));
                }
            }
            if let Some(err) = bus_failure(&self.pipeline) {
                return Err(err_from_bus(self.fourcc, err));
            }
            match self
                .appsink
                .try_pull_sample(gst::ClockTime::from_mseconds(50))
            {
                Some(sample) => {
                    let frame = frame_from_sample(&sample, self.fourcc)?;
                    self.duration_ms = self.query_duration().max(self.duration_ms);
                    return Ok(Some(frame));
                }
                None => {
                    if self
                        .appsink
                        .is_eos()
                    {
                        return Ok(None);
                    }
                    continue;
                }
            }
        }
    }
}

fn read_prefix<R: Read + Seek>(
    reader: &mut R,
    catalog_size: u64,
    budget: u64,
    fourcc: [u8; 4],
    cancel: &AtomicBool,
) -> Result<Vec<u8>> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|err| decode_error(fourcc, &format!("could not rewind the clip ({err})")))?;
    let limit = catalog_size.min(budget);
    let cap = usize::try_from(limit)
        .map_err(|_| decode_error(fourcc, "the clip is too large to decrypt into memory"))?;
    let mut buf = Vec::new();
    buf.try_reserve(cap).map_err(|_| {
        decode_error(
            fourcc,
            "not enough memory to decrypt this clip. It stays encrypted on disk.",
        )
    })?;
    pull_into(reader, &mut buf, limit, fourcc, cancel)?;
    if buf.len() < 12 {
        let got = buf.len();
        buf.zeroize();
        return Err(decode_error(
            fourcc,
            &format!("decrypted {got} of {catalog_size} bytes"),
        ));
    }
    Ok(buf)
}

fn append_prefix<R: Read + Seek>(
    reader: &mut R,
    secret: &Secret,
    catalog_size: u64,
    budget: u64,
    fourcc: [u8; 4],
    cancel: &AtomicBool,
) -> Result<u64> {
    let mut bytes = secret
        .bytes
        .lock()
        .map_err(|_| decode_error(fourcc, "decrypted clip lock was poisoned"))?;
    let before = bytes.len() as u64;
    if before >= catalog_size {
        return Ok(0);
    }
    let limit = before.saturating_add(budget).min(catalog_size);
    pull_into(reader, &mut bytes, limit, fourcc, cancel)?;
    let after = bytes.len() as u64;
    secret.len.store(after, Ordering::Release);
    Ok(after.saturating_sub(before))
}

fn pull_into<R: Read>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    limit: u64,
    fourcc: [u8; 4],
    cancel: &AtomicBool,
) -> Result<()> {
    let mut tmp = [0u8; 128 * 1024];
    while (buf.len() as u64) < limit {
        if cancel.load(Ordering::Acquire) {
            buf.zeroize();
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        let room = (limit as usize).saturating_sub(buf.len());
        if room == 0 {
            break;
        }
        let chunk = room.min(tmp.len());
        let n = match reader.read(&mut tmp[..chunk]) {
            Ok(n) => n,
            Err(err) => {
                if cancel.load(Ordering::Acquire) || err.to_string().contains("viewer closed") {
                    buf.zeroize();
                    return Err(VaultError::Catalog("viewer closed".into()));
                }
                if buf.len() >= 12
                    && (buf.get(4..8) == Some(b"ftyp".as_slice())
                        || buf[..buf.len().min(64)].windows(4).any(|w| w == b"ftyp"))
                {
                    break;
                }
                let got = buf.len();
                buf.zeroize();
                return Err(decode_error(
                    fourcc,
                    &format!("decrypt read failed ({err}); decrypted {got} bytes"),
                ));
            }
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    Ok(())
}

fn make_element(factory: &str, instance: &str, fourcc: [u8; 4]) -> Result<gst::Element> {
    gst::ElementFactory::make(factory)
        .name(instance)
        .build()
        .map_err(|_| codec_missing(fourcc, &format!("GStreamer has no `{factory}` element")))
}

fn build_pipeline(fourcc: [u8; 4], plaintext: Arc<Secret>) -> Result<gst::Pipeline> {
    let pipeline = gst::Pipeline::with_name("gallery-hevc");
    let appsrc_el = make_element("appsrc", "src", fourcc)?;
    let demux = make_element("qtdemux", "demux", fourcc)?;
    let decode = make_element("decodebin", "decode", fourcc)?;
    let convert = make_element("videoconvert", "convert", fourcc)?;
    let sink_el = make_element("appsink", "sink", fourcc)?;
    sink_el.set_property("sync", false);
    sink_el.set_property("max-buffers", 1u32);
    sink_el.set_property("drop", false);

    pipeline
        .add_many([&appsrc_el, &demux, &decode, &convert, &sink_el])
        .map_err(|_| decode_error(fourcc, "GStreamer could not build the decode pipeline"))?;
    gst::Element::link_many([&appsrc_el, &demux])
        .map_err(|_| decode_error(fourcc, "GStreamer could not link the in-memory source"))?;
    gst::Element::link_many([&convert, &sink_el])
        .map_err(|_| decode_error(fourcc, "GStreamer could not link the picture output"))?;

    let appsrc = appsrc_el
        .downcast::<AppSrc>()
        .map_err(|_| decode_error(fourcc, "GStreamer appsrc element has the wrong type"))?;
    let rgba = gst::Caps::builder("video/x-raw")
        .field("format", "RGBA")
        .build();
    appsrc.set_caps(Some(
        &gst::Caps::builder("video/quicktime")
            .field("variant", "iso")
            .build(),
    ));
    appsrc.set_format(gst::Format::Bytes);
    appsrc.set_stream_type(AppStreamType::RandomAccess);
    appsrc.set_size(plaintext.len() as i64);
    let sink = sink_el
        .downcast::<AppSink>()
        .map_err(|_| decode_error(fourcc, "GStreamer appsink element has the wrong type"))?;
    sink.set_caps(Some(&rgba));

    let decode_sink = decode
        .static_pad("sink")
        .ok_or_else(|| decode_error(fourcc, "GStreamer decodebin has no sink pad"))?;
    demux.connect_pad_added(move |_, pad| {
        let name = pad.name();
        if !name.as_str().starts_with("video") || decode_sink.is_linked() {
            return;
        }
        let _ = pad.link(&decode_sink);
    });

    let convert_sink = convert
        .static_pad("sink")
        .ok_or_else(|| decode_error(fourcc, "GStreamer videoconvert has no sink pad"))?;
    let pipeline_weak = pipeline.downgrade();
    decode.connect_pad_added(move |_, pad| {
        let video = pad.current_caps().and_then(|caps| {
            caps.structure(0)
                .map(|structure| structure.name().starts_with("video/"))
        });
        if video == Some(true) && !convert_sink.is_linked() {
            let _ = pad.link(&convert_sink);
            return;
        }
        if video == Some(false) {
            let Some(pipeline) = pipeline_weak.upgrade() else {
                return;
            };
            let Ok(fake) = gst::ElementFactory::make("fakesink").build() else {
                return;
            };
            if pipeline.add(&fake).is_err() {
                return;
            }
            let _ = fake.sync_state_with_parent();
            if let Some(sinkpad) = fake.static_pad("sink") {
                let _ = pad.link(&sinkpad);
            }
        }
    });

    let cursor = Arc::new(AtomicU64::new(0));
    let seek_at = Arc::clone(&cursor);
    let read_at = Arc::clone(&cursor);
    let secret = Arc::clone(&plaintext);
    appsrc.set_callbacks(
        AppSrcCallbacks::builder()
            .seek_data(move |_src, offset| {
                seek_at.store(offset, Ordering::SeqCst);
                true
            })
            .need_data(move |src, want| {
                let Ok(data) = secret.bytes.lock() else {
                    let _ = src.end_of_stream();
                    return;
                };
                let off = read_at.load(Ordering::SeqCst) as usize;
                let len = secret.len.load(Ordering::Acquire) as usize;
                let available = len.min(data.len());
                if off >= available {
                    let _ = src.end_of_stream();
                    return;
                }
                let hint = if want == 0 { 64 * 1024 } else { want as usize };
                let n = hint.clamp(4096, 256 * 1024).min(available - off);
                let chunk = data[off..off + n].to_vec();
                read_at.store((off + n) as u64, Ordering::SeqCst);
                let _ = src.push_buffer(gst::Buffer::from_mut_slice(chunk));
            })
            .build(),
    );

    // Keep the pipeline's appsink name for the caller. `sink` is the same element.
    let _ = sink;
    Ok(pipeline)
}

fn bus_failure(pipeline: &gst::Pipeline) -> Option<gst::Message> {
    let bus = pipeline.bus()?;
    while let Some(message) = bus.pop() {
        if matches!(message.view(), gst::MessageView::Error(_)) {
            return Some(message);
        }
    }
    None
}

fn err_from_bus(fourcc: [u8; 4], message: gst::Message) -> VaultError {
    let gst::MessageView::Error(err) = message.view() else {
        return decode_error(fourcc, "GStreamer reported a pipeline error");
    };
    let debug = err.debug().map(|text| text.to_string()).unwrap_or_default();
    let text = format!("{} {debug}", err.error());
    let lower = text.to_ascii_lowercase();
    if lower.contains("decoder")
        || lower.contains("h265")
        || lower.contains("hevc")
        || lower.contains("no suitable")
        || lower.contains("missing")
    {
        codec_missing(fourcc, &text)
    } else {
        decode_error(fourcc, &text)
    }
}

fn frame_from_sample(sample: &gst::Sample, fourcc: [u8; 4]) -> Result<VideoFrame> {
    let buffer = sample
        .buffer()
        .ok_or_else(|| decode_error(fourcc, "GStreamer sample has no picture"))?;
    let caps = sample
        .caps()
        .ok_or_else(|| decode_error(fourcc, "GStreamer sample has no picture size"))?;
    let structure = caps
        .structure(0)
        .ok_or_else(|| decode_error(fourcc, "GStreamer sample caps are empty"))?;
    let width = structure
        .get::<i32>("width")
        .map_err(|_| decode_error(fourcc, "GStreamer sample has no width"))? as u32;
    let height = structure
        .get::<i32>("height")
        .map_err(|_| decode_error(fourcc, "GStreamer sample has no height"))?
        as u32;
    let map = buffer
        .map_readable()
        .map_err(|_| decode_error(fourcc, "GStreamer picture could not be mapped"))?;
    let row = width as usize * 4;
    let rows = height as usize;
    if width == 0 || height == 0 || map.len() < row * rows {
        return Err(decode_error(
            fourcc,
            "GStreamer picture is smaller than its size",
        ));
    }
    let stride = if map.len() >= row * rows && map.len() % rows == 0 {
        map.len() / rows
    } else {
        row
    };
    let mut pixels = vec![0u8; row * rows];
    for y in 0..rows {
        let src = y * stride;
        let dst = y * row;
        pixels[dst..dst + row].copy_from_slice(&map[src..src + row]);
        for pix in pixels[dst..dst + row].chunks_exact_mut(4) {
            pix[3] = 255;
        }
    }
    let pts_ms = buffer.pts().map(|time| time.mseconds()).unwrap_or(0);
    Ok(VideoFrame {
        image: RgbaImage {
            width,
            height,
            pixels,
        },
        pts_ms,
    })
}

#[path = "gst_playback.rs"]
mod playback;
pub(in crate::video) use playback::Native;
