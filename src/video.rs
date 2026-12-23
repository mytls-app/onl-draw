use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc as std_mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate, RateControlMode, UsageType};
use openh264::formats::YUVSource;
use openh264::OpenH264API;
use tokio::sync::mpsc;
use xcap::Monitor;

/// Basic planar I420 frame implementing `openh264::formats::YUVSource`.
struct I420Frame {
    width: usize,
    height: usize,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

impl I420Frame {
    fn new(width: usize, height: usize) -> Self {
        let y_len = width * height;
        let uv_len = (width / 2) * (height / 2);
        Self {
            width,
            height,
            y: vec![16u8; y_len],
            u: vec![128u8; uv_len],
            v: vec![128u8; uv_len],
        }
    }

    /// Converts RGBA8 pixels to BT.601 limited-range I420 with optional downscaling.
    /// Uses 2x2 block averaging for chroma so thin colored drawing lines stay crisp.
    fn fill_from_rgba(&mut self, rgba: &[u8], src_w: usize, src_h: usize) {
        let dst_w = self.width;
        let dst_h = self.height;
        let half_w = dst_w / 2;
        let half_h = dst_h / 2;

        if dst_w == src_w && dst_h == src_h {
            // Fast 1:1 path (zero coordinate scaling math)
            for row in 0..src_h {
                let src_row = row * src_w * 4;
                let y_row = row * dst_w;
                for col in 0..src_w {
                    let i = src_row + col * 4;
                    let r = rgba[i] as i32;
                    let g = rgba[i + 1] as i32;
                    let b = rgba[i + 2] as i32;
                    let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
                    self.y[y_row + col] = y.clamp(0, 255) as u8;
                }
            }
            for row2 in 0..half_h {
                let r0 = (row2 * 2) * src_w * 4;
                let r1 = (row2 * 2 + 1) * src_w * 4;
                let uv_row = row2 * half_w;
                for col2 in 0..half_w {
                    let c0 = col2 * 2 * 4;
                    let c1 = (col2 * 2 + 1) * 4;
                    let p00 = r0 + c0;
                    let p01 = r0 + c1;
                    let p10 = r1 + c0;
                    let p11 = r1 + c1;
                    let r = (rgba[p00] as i32 + rgba[p01] as i32 + rgba[p10] as i32 + rgba[p11] as i32 + 2) >> 2;
                    let g = (rgba[p00 + 1] as i32 + rgba[p01 + 1] as i32 + rgba[p10 + 1] as i32 + rgba[p11 + 1] as i32 + 2) >> 2;
                    let b = (rgba[p00 + 2] as i32 + rgba[p01 + 2] as i32 + rgba[p10 + 2] as i32 + rgba[p11 + 2] as i32 + 2) >> 2;
                    let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
                    let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
                    self.u[uv_row + col2] = u.clamp(0, 255) as u8;
                    self.v[uv_row + col2] = v.clamp(0, 255) as u8;
                }
            }
        } else {
            // Downscale path (precomputed source X/Y lookup keeps integer math fast)
            let sample_x: Vec<usize> = (0..dst_w).map(|x| (x * src_w) / dst_w).collect();
            let sample_y: Vec<usize> = (0..dst_h).map(|y| (y * src_h) / dst_h).collect();

            for (dy, &sy) in sample_y.iter().enumerate() {
                let src_row = sy * src_w * 4;
                let y_row = dy * dst_w;
                for (dx, &sx) in sample_x.iter().enumerate() {
                    let i = src_row + sx * 4;
                    let r = rgba[i] as i32;
                    let g = rgba[i + 1] as i32;
                    let b = rgba[i + 2] as i32;
                    let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
                    self.y[y_row + dx] = y.clamp(0, 255) as u8;
                }
            }
            for row2 in 0..half_h {
                let sy0 = sample_y[row2 * 2];
                let sy1 = sample_y[row2 * 2 + 1];
                let r0 = sy0 * src_w * 4;
                let r1 = sy1 * src_w * 4;
                let uv_row = row2 * half_w;
                for col2 in 0..half_w {
                    let sx0 = sample_x[col2 * 2] * 4;
                    let sx1 = sample_x[col2 * 2 + 1] * 4;
                    let p00 = r0 + sx0;
                    let p01 = r0 + sx1;
                    let p10 = r1 + sx0;
                    let p11 = r1 + sx1;
                    let r = (rgba[p00] as i32 + rgba[p01] as i32 + rgba[p10] as i32 + rgba[p11] as i32 + 2) >> 2;
                    let g = (rgba[p00 + 1] as i32 + rgba[p01 + 1] as i32 + rgba[p10 + 1] as i32 + rgba[p11 + 1] as i32 + 2) >> 2;
                    let b = (rgba[p00 + 2] as i32 + rgba[p01 + 2] as i32 + rgba[p10 + 2] as i32 + rgba[p11 + 2] as i32 + 2) >> 2;
                    let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
                    let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
                    self.u[uv_row + col2] = u.clamp(0, 255) as u8;
                    self.v[uv_row + col2] = v.clamp(0, 255) as u8;
                }
            }
        }
    }
}

impl YUVSource for I420Frame {
    fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn strides(&self) -> (usize, usize, usize) {
        (self.width, self.width / 2, self.width / 2)
    }

    fn y(&self) -> &[u8] {
        &self.y
    }

    fn u(&self) -> &[u8] {
        &self.u
    }

    fn v(&self) -> &[u8] {
        &self.v
    }
}

pub struct CaptureConfig {
    pub monitor_index: Option<usize>,
    pub max_width: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub keyframe_interval_secs: u32,
}

pub struct DetectedMonitor {
    pub monitor_name: String,
    pub screen_width: u32,
    pub screen_height: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub stream_width: u32,
    pub stream_height: u32,
}

fn compute_stream_size(src_w: u32, src_h: u32, max_width: u32) -> (u32, u32) {
    let (mut w, mut h) = if max_width > 0 && src_w > max_width {
        let scale = max_width as f64 / src_w as f64;
        (max_width, (src_h as f64 * scale).round() as u32)
    } else {
        (src_w, src_h)
    };
    // H.264 YUV420 requires even dimensions.
    w = (w & !1).max(16);
    h = (h & !1).max(16);
    (w, h)
}

fn pick_monitor(monitor_index: Option<usize>) -> Result<Monitor> {
    let monitors = Monitor::all().context("Failed to enumerate displays via xcap")?;
    if monitors.is_empty() {
        return Err(anyhow!("No displays found"));
    }

    for (idx, m) in monitors.iter().enumerate() {
        tracing::info!(
            "Display [{idx}]: '{}' ({}x{} at {},{}) primary={}",
            m.name(),
            m.width(),
            m.height(),
            m.x(),
            m.y(),
            m.is_primary()
        );
    }

    if let Some(idx) = monitor_index {
        monitors
            .into_iter()
            .nth(idx)
            .ok_or_else(|| anyhow!("MONITOR_INDEX={idx} is out of range"))
    } else {
        let primary = monitors
            .iter()
            .position(|m| m.is_primary())
            .unwrap_or(0);
        Ok(monitors.into_iter().nth(primary).unwrap())
    }
}

fn build_encoder(fps: u32, bitrate_kbps: u32) -> Result<Encoder> {
    let api = OpenH264API::from_source();
    let config = EncoderConfig::new()
        .usage_type(UsageType::ScreenContentRealTime)
        .rate_control_mode(RateControlMode::Bitrate)
        .bitrate(BitRate::from_bps(bitrate_kbps.saturating_mul(1000)))
        .max_frame_rate(FrameRate::from_hz(fps.max(1) as f32));
    Encoder::with_api_config(api, config).context("Failed to initialize OpenH264 encoder")
}

/// Spawns the dedicated screen capture + H.264 encoding OS thread.
/// Returns the detected monitor geometry and the thread JoinHandle.
pub fn spawn_capture_thread(
    cfg: CaptureConfig,
    frame_tx: mpsc::Sender<Vec<u8>>,
    active_peers: Arc<AtomicUsize>,
    force_keyframe: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
) -> Result<(DetectedMonitor, thread::JoinHandle<()>)> {
    let (init_tx, init_rx) = std_mpsc::sync_channel::<Result<DetectedMonitor>>(1);

    let handle = thread::Builder::new()
        .name("screen-capture-h264".to_owned())
        .spawn(move || {
            let monitor = match pick_monitor(cfg.monitor_index) {
                Ok(m) => m,
                Err(e) => {
                    let _ = init_tx.send(Err(e));
                    return;
                }
            };

            let src_w = monitor.width();
            let src_h = monitor.height();
            let (stream_w, stream_h) = compute_stream_size(src_w, src_h, cfg.max_width);

            let detected = DetectedMonitor {
                monitor_name: monitor.name().to_owned(),
                screen_width: src_w,
                screen_height: src_h,
                origin_x: monitor.x(),
                origin_y: monitor.y(),
                stream_width: stream_w,
                stream_height: stream_h,
            };

            let mut encoder = match build_encoder(cfg.fps, cfg.bitrate_kbps) {
                Ok(enc) => enc,
                Err(e) => {
                    let _ = init_tx.send(Err(e));
                    return;
                }
            };

            let _ = init_tx.send(Ok(detected));

            let fps = cfg.fps.max(1);
            let frame_interval = Duration::from_secs_f64(1.0 / fps as f64);
            let keyframe_every = (fps.saturating_mul(cfg.keyframe_interval_secs.max(1))) as u64;

            let mut yuv = I420Frame::new(stream_w as usize, stream_h as usize);
            let mut frame_count: u64 = 0;
            let mut next_frame_at = Instant::now();
            let mut was_idle = true;

            tracing::info!(
                "Capture thread ready: {}x{} -> {}x{} @ {}fps ({} kbps)",
                src_w,
                src_h,
                stream_w,
                stream_h,
                fps,
                cfg.bitrate_kbps
            );

            while !shutdown.load(Ordering::Relaxed) {
                if active_peers.load(Ordering::Relaxed) == 0 {
                    was_idle = true;
                    thread::sleep(Duration::from_millis(50));
                    continue;
                }

                if was_idle {
                    was_idle = false;
                    force_keyframe.store(true, Ordering::Release);
                    next_frame_at = Instant::now();
                }

                let img = match monitor.capture_image() {
                    Ok(i) => i,
                    Err(err) => {
                        tracing::warn!("Screen capture failed: {err}");
                        thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                };

                let cap_w = img.width() as usize;
                let cap_h = img.height() as usize;
                let (new_sw, new_sh) = compute_stream_size(cap_w as u32, cap_h as u32, cfg.max_width);
                if new_sw as usize != yuv.width || new_sh as usize != yuv.height {
                    tracing::info!(
                        "Display resolution changed: {}x{} -> reconfiguring stream to {}x{}",
                        cap_w,
                        cap_h,
                        new_sw,
                        new_sh
                    );
                    yuv = I420Frame::new(new_sw as usize, new_sh as usize);
                    if let Ok(enc) = build_encoder(fps, cfg.bitrate_kbps) {
                        encoder = enc;
                    }
                    force_keyframe.store(true, Ordering::Release);
                }

                let raw_rgba = img.into_raw();
                if raw_rgba.len() < cap_w * cap_h * 4 {
                    continue;
                }
                yuv.fill_from_rgba(&raw_rgba, cap_w, cap_h);

                if force_keyframe.swap(false, Ordering::AcqRel)
                    || frame_count % keyframe_every == 0
                {
                    encoder.force_intra_frame();
                }

                match encoder.encode(&yuv) {
                    Ok(bitstream) => {
                        let nal_bytes = bitstream.to_vec();
                        if !nal_bytes.is_empty() {
                            if let Err(err) = frame_tx.try_send(nal_bytes) {
                                // Backpressure or shutdown: request an IDR on next frame so
                                // the browser decoder recovers cleanly without smearing.
                                match err {
                                    mpsc::error::TrySendError::Full(_) => {
                                        force_keyframe.store(true, Ordering::Release);
                                    }
                                    mpsc::error::TrySendError::Closed(_) => break,
                                }
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!("OpenH264 encode failed: {err}");
                        force_keyframe.store(true, Ordering::Release);
                    }
                }

                frame_count = frame_count.wrapping_add(1);
                next_frame_at += frame_interval;
                let now = Instant::now();
                if next_frame_at > now {
                    thread::sleep(next_frame_at - now);
                } else {
                    next_frame_at = now;
                }
            }

            tracing::info!("Capture thread exited cleanly.");
        })
        .context("Failed to spawn capture thread")?;

    let detected = init_rx
        .recv()
        .context("Capture thread exited before reporting display info")??;

    Ok((detected, handle))
}
