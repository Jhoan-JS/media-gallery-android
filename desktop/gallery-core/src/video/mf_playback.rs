use super::{startup, MfSession, StreamInput, VaultStream};
use crate::error::{Result, VaultError};
use crate::image_decode::RgbaImage;
use crate::video::VideoFrame;

use std::io::{Read, Seek};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::{implement, Interface, BSTR};
use windows::Win32::Foundation::{RECT, S_FALSE};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmap, IWICImagingFactory,
    WICBitmapCacheOnLoad,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, IStream, CLSCTX_INPROC_SERVER};

pub(in crate::video) struct Native {
    engine: IMFMediaEngine,
    factory: IWICImagingFactory,
    frame: Option<(u32, u32, IWICBitmap)>,
    read_error: Arc<Mutex<Option<String>>>,
    cancel: Arc<AtomicBool>,
    pending_seek: Option<(u64, bool)>,
    render_size: (u32, u32),
    _session: MfSession,
}

#[implement(IMFMediaEngineNotify)]
struct Notify;

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, _event: u32, _param1: usize, _param2: u32) -> windows::core::Result<()> {
        Ok(())
    }
}

impl Native {
    pub(in crate::video) fn open(
        reader: impl Read + Seek + Send + 'static,
        length: u64,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self> {
        if cancel.load(Ordering::Acquire) {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        let session = startup(*b"mp4 ")?;
        let read_error = Arc::new(Mutex::new(None));
        let stream: IStream = VaultStream {
            input: StreamInput::Source {
                reader: Mutex::new(Box::new(reader)),
                length,
            },
            cancel: Arc::clone(&cancel),
            last_error: Arc::clone(&read_error),
        }
        .into();
        let mut attributes = None;
        let (engine, factory) = unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(mf_error)?;
            let engine_factory: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(mf_error)?;
            MFCreateAttributes(&mut attributes, 2).map_err(mf_error)?;
            let attributes = attributes.ok_or_else(|| {
                VaultError::Catalog("Media Foundation did not create player attributes".into())
            })?;
            let notify: IMFMediaEngineNotify = Notify.into();
            attributes
                .SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)
                .map_err(mf_error)?;
            attributes
                .SetUINT32(
                    &MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
                    DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
                )
                .map_err(mf_error)?;
            let engine = engine_factory
                .CreateInstance(0, &attributes)
                .map_err(mf_error)?;
            (engine, factory)
        };

        // Only the byte stream can provide data; this name is a format hint.
        let native = Self {
            engine,
            factory,
            frame: None,
            read_error,
            cancel,
            pending_seek: None,
            render_size: (0, 0),
            _session: session,
        };
        unsafe {
            let bytes = MFCreateMFByteStreamOnStream(&stream).map_err(mf_error)?;
            if let Ok(attributes) = bytes.cast::<IMFAttributes>() {
                attributes
                    .SetString(&MF_BYTESTREAM_CONTENT_TYPE, windows::core::w!("video/mp4"))
                    .map_err(mf_error)?;
            }
            native
                .engine
                .SetPreload(MF_MEDIA_ENGINE_PRELOAD_AUTOMATIC)
                .map_err(mf_error)?;
            native
                .engine
                .cast::<IMFMediaEngineEx>()
                .map_err(mf_error)?
                .SetSourceFromByteStream(&bytes, &BSTR::from("gallery.mp4"))
                .map_err(mf_error)?;
        }
        Ok(native)
    }

    pub(in crate::video) fn set_playing(&mut self, playing: bool) -> Result<()> {
        unsafe {
            if playing {
                self.engine.Play()
            } else {
                self.engine.Pause()
            }
        }
        .map_err(mf_error)
    }

    pub(in crate::video) fn set_volume(&mut self, volume: f32) -> Result<()> {
        unsafe { self.engine.SetVolume(f64::from(volume.clamp(0.0, 1.0))) }.map_err(mf_error)
    }

    pub(in crate::video) fn seek_ms(&mut self, position: u64, nearest: bool) -> Result<()> {
        self.pending_seek = Some((position, nearest));
        self.apply_seek()
    }

    fn apply_seek(&mut self) -> Result<()> {
        if let Some((position, nearest)) = self.pending_seek {
            if unsafe { self.engine.GetReadyState() }
                >= MF_MEDIA_ENGINE_READY_HAVE_METADATA.0 as u16
            {
                let position = position as f64 / 1000.0;
                unsafe {
                    if nearest {
                        self.engine
                            .cast::<IMFMediaEngineEx>()
                            .map_err(mf_error)?
                            .SetCurrentTimeEx(position, MF_MEDIA_ENGINE_SEEK_MODE_APPROXIMATE)
                    } else {
                        self.engine.SetCurrentTime(position)
                    }
                }
                .map_err(mf_error)?;
                self.pending_seek = None;
            }
        }
        Ok(())
    }

    pub(in crate::video) fn set_render_size(&mut self, width: u32, height: u32) {
        self.render_size = (width, height);
    }

    pub(in crate::video) fn poll_frame(&mut self) -> Result<Option<VideoFrame>> {
        if self.cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        if let Some(error) = self
            .read_error
            .lock()
            .ok()
            .and_then(|mut error| error.take())
        {
            return Err(VaultError::Catalog(error));
        }
        self.apply_seek()?;
        unsafe {
            if let Ok(error) = self.engine.GetError() {
                let code = error.GetErrorCode();
                if code != MF_MEDIA_ENGINE_ERR_NOERROR.0 as u16 {
                    let extended = error.GetExtendedErrorCode().err().map_or(0, |e| e.code().0);
                    return Err(VaultError::Catalog(format!(
                        "Media Foundation playback error {code} (0x{:08X})",
                        extended
                    )));
                }
            }

            let mut time = 0;
            let tick = (Interface::vtable(&self.engine).OnVideoStreamTick)(
                Interface::as_raw(&self.engine),
                &mut time,
            );
            if tick == S_FALSE {
                return Ok(None);
            }
            // While loading there may not be a video sink yet.
            if self.is_buffering() && tick.is_err() {
                return Ok(None);
            }
            tick.ok().map_err(mf_error)?;

            let mut width = 0;
            let mut height = 0;
            self.engine
                .GetNativeVideoSize(Some(&mut width), Some(&mut height))
                .map_err(mf_error)?;
            if width == 0 || height == 0 {
                return Ok(None);
            }
            (width, height) = fitted_frame_size(width, height, self.render_size);
            let Some(byte_len) = width
                .checked_mul(height)
                .and_then(|pixels| pixels.checked_mul(4))
                .filter(|&bytes| bytes <= 128 * 1024 * 1024)
            else {
                return Err(VaultError::Catalog(
                    "decoded frame exceeds the pixel budget".into(),
                ));
            };
            let bitmap = match self.frame.as_ref() {
                Some((w, h, bitmap)) if (*w, *h) == (width, height) => bitmap,
                _ => {
                    let bitmap = self
                        .factory
                        .CreateBitmap(
                            width,
                            height,
                            &GUID_WICPixelFormat32bppBGRA,
                            WICBitmapCacheOnLoad,
                        )
                        .map_err(mf_error)?;
                    &self.frame.insert((width, height, bitmap)).2
                }
            };
            let destination = RECT {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            };
            self.engine
                .TransferVideoFrame(bitmap, None, &destination, None)
                .map_err(mf_error)?;
            let mut pixels = vec![0u8; byte_len as usize];
            bitmap
                .CopyPixels(ptr::null(), width * 4, &mut pixels)
                .map_err(mf_error)?;
            for pixel in pixels.chunks_exact_mut(4) {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
            Ok(Some(VideoFrame {
                image: RgbaImage {
                    width,
                    height,
                    pixels,
                },
                pts_ms: time.max(0) as u64 / 10_000,
            }))
        }
    }

    pub(in crate::video) fn position_ms(&self) -> u64 {
        milliseconds(unsafe { self.engine.GetCurrentTime() })
    }

    pub(in crate::video) fn duration_ms(&self) -> u64 {
        milliseconds(unsafe { self.engine.GetDuration() })
    }

    pub(in crate::video) fn is_seeking(&self) -> bool {
        self.pending_seek.is_some() || unsafe { self.engine.IsSeeking().as_bool() }
    }

    pub(in crate::video) fn is_buffering(&self) -> bool {
        (unsafe { self.engine.GetReadyState() }) < MF_MEDIA_ENGINE_READY_HAVE_FUTURE_DATA.0 as u16
    }

    #[cfg(test)]
    pub(in crate::video) fn has_audio(&self) -> bool {
        unsafe { self.engine.HasAudio().as_bool() }
    }

    pub(in crate::video) fn is_ended(&self) -> bool {
        unsafe { self.engine.IsEnded().as_bool() }
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        unsafe {
            let _ = self.engine.Shutdown();
        }
    }
}

fn fitted_frame_size(width: u32, height: u32, bounds: (u32, u32)) -> (u32, u32) {
    let (max_width, max_height) = bounds;
    if max_width == 0 || max_height == 0 {
        return (width, height);
    }
    let scale = 1.0_f64
        .min(f64::from(max_width) / f64::from(width))
        .min(f64::from(max_height) / f64::from(height));
    (
        (f64::from(width) * scale).round().max(1.0) as u32,
        (f64::from(height) * scale).round().max(1.0) as u32,
    )
}

#[cfg(test)]
#[test]
fn fits_video_to_viewer_without_upscaling() {
    assert_eq!(fitted_frame_size(1080, 1920, (1000, 800)), (450, 800));
    assert_eq!(fitted_frame_size(320, 240, (1000, 800)), (320, 240));
}

fn milliseconds(seconds: f64) -> u64 {
    if seconds.is_finite() {
        (seconds * 1000.0) as u64
    } else {
        0
    }
}

fn mf_error(error: windows::core::Error) -> VaultError {
    VaultError::Catalog(format!("Media Foundation playback: {error}"))
}
