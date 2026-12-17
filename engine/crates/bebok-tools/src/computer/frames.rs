//! Screen frames of the computer-use tool and their live stream.
//!
//! Mirrors `browser::frames`: one background task per active session
//! captures the selected monitor at most [`MAX_FPS`] times a second, drops a
//! capture whose raw RGBA bytes hash the same as the previous one, encodes
//! the rest as JPEG and hands them to the [`FrameSink`] installed by
//! `bebok-core` (which publishes them as SSE events).

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::Serialize;

use super::coords::Geometry;

/// Upper bound on the stream rate.
pub const MAX_FPS: u32 = 2;
/// Interval between two captures at [`MAX_FPS`].
pub const FRAME_INTERVAL: Duration = Duration::from_millis(1000 / MAX_FPS as u64);
/// The stream keeps running this long after the last `computer` call.
pub const ACTIVE_TTL: Duration = Duration::from_secs(60);
/// JPEG quality of frames.
pub const FRAME_JPEG_QUALITY: u8 = 70;

/// One captured frame of a session's screen.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Frame {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    pub directory: String,
    pub media_type: String,
    /// Base64 JPEG, no `data:` prefix.
    pub data: String,
    pub width: u32,
    pub height: u32,
    pub seq: u64,
}

/// Receives every streamed frame (installed once by `bebok-core`).
pub type FrameSink = Arc<dyn Fn(Frame) + Send + Sync>;

fn sink_slot() -> &'static Mutex<Option<FrameSink>> {
    static SLOT: OnceLock<Mutex<Option<FrameSink>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// Install the receiver of streamed computer frames.
pub fn set_frame_sink(sink: FrameSink) {
    *sink_slot().lock().unwrap() = Some(sink);
}

pub(crate) fn sink() -> Option<FrameSink> {
    sink_slot().lock().unwrap().clone()
}

/// A raw capture of one monitor.
#[derive(Debug, Clone)]
pub struct Captured {
    /// RGBA8, `image_width * image_height * 4` bytes.
    pub rgba: Vec<u8>,
    pub geometry: Geometry,
}

/// Where frames come from (the real screen, or a fake in tests).
pub trait FrameSource: Send + Sync {
    /// Geometry of monitor `display` without capturing it.
    fn geometry(&self, display: u32) -> Result<Geometry, String>;
    /// Capture monitor `display` (blocking).
    fn capture(&self, display: u32) -> Result<Captured, String>;
}

/// The real screen, through `xcap`. `display` indexes `Monitor::all()`.
pub struct XcapSource;

impl XcapSource {
    fn monitor(display: u32) -> Result<xcap::Monitor, String> {
        let all = xcap::Monitor::all().map_err(|e| format!("cannot list monitors: {e}"))?;
        let count = all.len();
        all.into_iter()
            .nth(display as usize)
            .ok_or_else(|| format!("display {display} does not exist ({count} monitor(s) found)"))
    }

    fn base_geometry(m: &xcap::Monitor) -> Result<Geometry, String> {
        let err = |e: xcap::XCapError| format!("cannot read monitor geometry: {e}");
        let width = m.width().map_err(err)?;
        let height = m.height().map_err(err)?;
        Ok(Geometry {
            x: m.x().map_err(err)?,
            y: m.y().map_err(err)?,
            width,
            height,
            image_width: width,
            image_height: height,
        })
    }
}

impl FrameSource for XcapSource {
    fn geometry(&self, display: u32) -> Result<Geometry, String> {
        let m = Self::monitor(display)?;
        let mut g = Self::base_geometry(&m)?;
        // Without a capture the image size is estimated from the scale factor
        // on platforms where xcap reports logical sizes (macOS).
        if cfg!(target_os = "macos")
            && let Ok(s) = m.scale_factor()
            && s > 0.0
        {
            g.image_width = (g.width as f32 * s).round() as u32;
            g.image_height = (g.height as f32 * s).round() as u32;
        }
        Ok(g)
    }

    fn capture(&self, display: u32) -> Result<Captured, String> {
        let m = Self::monitor(display)?;
        let mut geometry = Self::base_geometry(&m)?;
        let img = m
            .capture_image()
            .map_err(|e| format!("screen capture failed: {e}"))?;
        geometry.image_width = img.width();
        geometry.image_height = img.height();
        Ok(Captured {
            rgba: img.into_raw(),
            geometry,
        })
    }
}

/// Cheap fingerprint of a capture (size + RGBA bytes).
pub fn fingerprint(c: &Captured) -> u64 {
    let mut h = DefaultHasher::new();
    c.geometry.image_width.hash(&mut h);
    c.geometry.image_height.hash(&mut h);
    c.rgba.hash(&mut h);
    h.finish()
}

/// JPEG-encode an RGBA capture.
pub fn encode_jpeg(c: &Captured) -> Result<Vec<u8>, String> {
    let (w, h) = (c.geometry.image_width, c.geometry.image_height);
    let img = image::RgbaImage::from_raw(w, h, c.rgba.clone())
        .ok_or_else(|| "capture buffer does not match its size".to_string())?;
    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    let mut buf = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(Cursor::new(&mut buf), FRAME_JPEG_QUALITY)
        .encode(rgb.as_raw(), w, h, image::ExtendedColorType::Rgb8)
        .map_err(|e| format!("jpeg encoding failed: {e}"))?;
    Ok(buf)
}

/// Per-session stream state.
#[derive(Default)]
pub struct StreamState {
    pub directory: String,
    pub seq: u64,
    pub last_hash: Option<u64>,
    pub latest: Option<Frame>,
    pub latest_at: Option<Instant>,
    pub geometry: Option<Geometry>,
    pub last_active: Option<Instant>,
    pub streamer: Option<tokio::task::JoinHandle<()>>,
}

impl StreamState {
    /// Feed one capture. Returns `Ok(Some(frame))` when it differs from the
    /// previous one (a new frame, `seq` bumped), `Ok(None)` when it is a
    /// duplicate (dropped; `latest` stays valid).
    pub fn admit(&mut self, session_id: &str, cap: &Captured) -> Result<Option<Frame>, String> {
        self.geometry = Some(cap.geometry);
        let hash = fingerprint(cap);
        if self.last_hash == Some(hash) && self.latest.is_some() {
            self.latest_at = Some(Instant::now());
            return Ok(None);
        }
        let jpeg = encode_jpeg(cap)?;
        self.seq += 1;
        self.last_hash = Some(hash);
        let frame = Frame {
            session_id: session_id.to_string(),
            directory: self.directory.clone(),
            media_type: "image/jpeg".to_string(),
            data: base64::engine::general_purpose::STANDARD.encode(&jpeg),
            width: cap.geometry.image_width,
            height: cap.geometry.image_height,
            seq: self.seq,
        };
        self.latest = Some(frame.clone());
        self.latest_at = Some(Instant::now());
        Ok(Some(frame))
    }
}

/// Process-wide stream states, keyed by session id.
pub(crate) fn streams() -> &'static Mutex<HashMap<String, StreamState>> {
    static S: OnceLock<Mutex<HashMap<String, StreamState>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Capture once (blocking thread) and feed the session state; emits a new
/// frame to the sink. Returns the current latest frame and the geometry.
pub(crate) async fn capture_into(
    source: Arc<dyn FrameSource>,
    display: u32,
    session_id: &str,
) -> Result<(Frame, Geometry), String> {
    let cap = tokio::task::spawn_blocking(move || source.capture(display))
        .await
        .map_err(|e| format!("capture task failed: {e}"))??;
    let (fresh, latest) = {
        let mut map = streams().lock().unwrap();
        let st = map.entry(session_id.to_string()).or_default();
        let fresh = st.admit(session_id, &cap)?;
        (fresh, st.latest.clone())
    };
    if let (Some(frame), Some(sink)) = (fresh, sink()) {
        sink(frame);
    }
    let latest = latest.ok_or_else(|| "no frame captured".to_string())?;
    Ok((latest, cap.geometry))
}

/// Mark the session active and make sure its streamer runs (only when a
/// sink is installed and a tokio runtime is available).
pub(crate) fn touch(
    source: &Arc<dyn FrameSource>,
    display: u32,
    session_id: &str,
    directory: &str,
) {
    let mut map = streams().lock().unwrap();
    let st = map.entry(session_id.to_string()).or_default();
    st.directory = directory.to_string();
    st.last_active = Some(Instant::now());
    if sink().is_none() || st.streamer.as_ref().is_some_and(|h| !h.is_finished()) {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let source = source.clone();
    let sid = session_id.to_string();
    st.streamer = Some(handle.spawn(async move {
        loop {
            let alive = {
                let map = streams().lock().unwrap();
                map.get(&sid)
                    .and_then(|s| s.last_active)
                    .is_some_and(|t| t.elapsed() < ACTIVE_TTL)
            };
            if !alive {
                break;
            }
            // A failing capture (locked screen, monitor unplugged) just skips
            // this tick; the next call to the tool reports the error.
            let _ = capture_into(source.clone(), display, &sid).await;
            tokio::time::sleep(FRAME_INTERVAL).await;
        }
    }));
}

/// The latest frame if it is younger than `max_age`.
pub(crate) fn recent_frame(session_id: &str, max_age: Duration) -> Option<(Frame, Geometry)> {
    let map = streams().lock().unwrap();
    let st = map.get(session_id)?;
    let fresh = st.latest_at.is_some_and(|t| t.elapsed() <= max_age);
    match (fresh, &st.latest, st.geometry) {
        (true, Some(f), Some(g)) => Some((f.clone(), g)),
        _ => None,
    }
}

/// The latest captured frame of a session (no freshness requirement; `None` when the
/// session has never captured one).
pub fn latest_frame(session_id: &str) -> Option<Frame> {
    streams().lock().unwrap().get(session_id)?.latest.clone()
}

/// Geometry of the last capture of the session, if any.
pub(crate) fn last_geometry(session_id: &str) -> Option<Geometry> {
    streams().lock().unwrap().get(session_id)?.geometry
}

/// Stop streaming and forget the session (session deleted / tool disabled).
pub fn forget_session(session_id: &str) {
    if let Some(st) = streams().lock().unwrap().remove(session_id)
        && let Some(h) = st.streamer
    {
        h.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn solid(w: u32, h: u32, px: [u8; 4]) -> Captured {
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..w * h {
            rgba.extend_from_slice(&px);
        }
        Captured {
            rgba,
            geometry: Geometry {
                x: 0,
                y: 0,
                width: w,
                height: h,
                image_width: w,
                image_height: h,
            },
        }
    }

    #[test]
    fn identical_frames_are_dropped_changed_ones_emitted() {
        let mut st = StreamState {
            directory: "/p".into(),
            ..Default::default()
        };
        let a = solid(16, 8, [10, 20, 30, 255]);
        let f1 = st.admit("s1", &a).unwrap().expect("first frame emitted");
        assert_eq!(f1.seq, 1);
        assert_eq!((f1.width, f1.height), (16, 8));
        assert_eq!(f1.media_type, "image/jpeg");
        assert_eq!(f1.directory, "/p");
        let jpeg = base64::engine::general_purpose::STANDARD
            .decode(&f1.data)
            .unwrap();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8], "JPEG SOI marker");

        assert!(st.admit("s1", &a.clone()).unwrap().is_none(), "duplicate");
        assert_eq!(st.seq, 1);
        assert_eq!(st.latest.as_ref().unwrap().seq, 1);

        let b = solid(16, 8, [200, 20, 30, 255]);
        let f2 = st.admit("s1", &b).unwrap().expect("changed frame emitted");
        assert_eq!(f2.seq, 2);
        assert_ne!(fingerprint(&a), fingerprint(&b));
    }

    #[test]
    fn bad_buffer_is_an_error() {
        let mut c = solid(4, 4, [0, 0, 0, 255]);
        c.rgba.truncate(3);
        assert!(encode_jpeg(&c).is_err());
    }

    #[test]
    fn frame_serializes_like_browser_frames() {
        let f = Frame {
            session_id: "s".into(),
            directory: "d".into(),
            media_type: "image/jpeg".into(),
            data: "AA==".into(),
            width: 1,
            height: 2,
            seq: 3,
        };
        let v = serde_json::to_value(&f).unwrap();
        assert_eq!(v["sessionID"], "s");
        assert_eq!(v["media_type"], "image/jpeg");
        assert_eq!(v["seq"], 3);
    }
}
