mod input;
mod signaling;
mod state;
mod video;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use axum::routing::{get, post};
use axum::Router;
use axum_server::tls_rustls::RustlsConfig;
use bytes::Bytes;
use tokio::sync::{mpsc, Mutex};
use tower_http::services::ServeDir;
use tracing_subscriber::EnvFilter;
use webrtc::media::Sample;

use crate::input::spawn_input_thread;
use crate::signaling::{create_video_track, create_webrtc_api, get_info, handle_offer};
use crate::state::{AppState, MonitorInfo};
use crate::video::{spawn_capture_thread, CaptureConfig};

fn env_var_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

fn env_parse_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn detect_lan_ip() -> Option<IpAddr> {
    // Standard offline UDP route probe: sends no packets on the wire.
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    Some(socket.local_addr().ok()?.ip())
}

#[tokio::main]
async fn main() -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("pc_pen_tablet=info,tower_http=warn,webrtc=warn")),
        )
        .init();

    let bind_addr: SocketAddr = env_var_or("BIND_ADDR", "0.0.0.0:8443")
        .parse()
        .context("Invalid BIND_ADDR (expected e.g. 0.0.0.0:8443)")?;
    let cert_path = PathBuf::from(env_var_or("CERT_PATH", "certs/cert.pem"));
    let key_path = PathBuf::from(env_var_or("KEY_PATH", "certs/key.pem"));
    let web_dir = PathBuf::from(env_var_or("WEB_DIR", "web"));
    let monitor_index: Option<usize> = std::env::var("MONITOR_INDEX")
        .ok()
        .and_then(|v| v.parse().ok());
    let max_width: u32 = env_parse_or("MAX_WIDTH", 1920);
    let fps: u32 = env_parse_or("FPS", 30).max(1);
    let bitrate_kbps: u32 = env_parse_or("BITRATE_KBPS", 6000).max(500);
    let keyframe_interval_secs: u32 = env_parse_or("KEYFRAME_INTERVAL_SECS", 2).max(1);

    if !cert_path.exists() || !key_path.exists() {
        bail!(
            "TLS certificate not found ({:?}, {:?}).\n\
             Run scripts/setup-certs.ps1 (Windows) or scripts/setup-certs.sh (macOS/Linux) with mkcert first,\n\
             or set CERT_PATH and KEY_PATH environment variables.",
            cert_path,
            key_path
        );
    }

    if !web_dir.exists() {
        bail!(
            "Web assets directory {:?} not found. Run from the project root or set WEB_DIR.",
            web_dir
        );
    }

    let webrtc_api = create_webrtc_api()?;
    let video_track = create_video_track();
    let active_peers = Arc::new(AtomicUsize::new(0));
    let next_peer_id = Arc::new(AtomicU64::new(1));
    let peers = Arc::new(Mutex::new(HashMap::new()));
    let force_keyframe = Arc::new(AtomicBool::new(true));
    let shutdown = Arc::new(AtomicBool::new(false));

    // Bounded channel for encoded H.264 access units (low depth prevents latency buildup).
    let (frame_tx, mut frame_rx) = mpsc::channel::<Vec<u8>>(4);
    let frame_duration = Duration::from_secs_f64(1.0 / fps as f64);

    let (detected, capture_handle) = spawn_capture_thread(
        CaptureConfig {
            monitor_index,
            max_width,
            fps,
            bitrate_kbps,
            keyframe_interval_secs,
        },
        frame_tx,
        Arc::clone(&active_peers),
        Arc::clone(&force_keyframe),
        Arc::clone(&shutdown),
    )?;

    // Forward encoded frames onto the shared WebRTC video track.
    let track_writer = Arc::clone(&video_track);
    let writer_task = tokio::spawn(async move {
        while let Some(nal_bytes) = frame_rx.recv().await {
            let sample = Sample {
                data: Bytes::from(nal_bytes),
                duration: frame_duration,
                ..Default::default()
            };
            if let Err(err) = track_writer.write_sample(&sample).await {
                tracing::debug!("write_sample error: {err}");
            }
        }
    });

    // Dedicated OS thread for mouse emulation (Enigo).
    let (input_tx, input_rx) = mpsc::channel(256);
    let _input_handle = spawn_input_thread(
        input_rx,
        detected.origin_x,
        detected.origin_y,
        detected.screen_width,
        detected.screen_height,
    );

    let monitor_info = MonitorInfo {
        monitor_name: detected.monitor_name,
        screen_width: detected.screen_width,
        screen_height: detected.screen_height,
        origin_x: detected.origin_x,
        origin_y: detected.origin_y,
        stream_width: detected.stream_width,
        stream_height: detected.stream_height,
        fps,
        bitrate_kbps,
    };

    let state = AppState {
        webrtc_api,
        video_track,
        input_tx,
        active_peers,
        next_peer_id,
        peers,
        force_keyframe,
        monitor_info: monitor_info.clone(),
    };

    let app = Router::new()
        .route("/api/health", get(|| async { "ok" }))
        .route("/api/info", get(get_info))
        .route("/api/offer", post(handle_offer))
        .fallback_service(ServeDir::new(&web_dir))
        .with_state(state);

    let tls_config = RustlsConfig::from_pem_file(&cert_path, &key_path)
        .await
        .context("Failed to load TLS certificate/key PEM files")?;

    let server_handle = axum_server::Handle::new();
    let shutdown_handle = server_handle.clone();
    let shutdown_flag = Arc::clone(&shutdown);
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            tracing::info!("Ctrl+C received — shutting down...");
            shutdown_flag.store(true, Ordering::Relaxed);
            shutdown_handle.shutdown();
        }
    });

    let port = bind_addr.port();
    tracing::info!("====================================================");
    tracing::info!(" PC Pen Tablet server (Steps 1-3) is running!");
    tracing::info!("  Local URL   : https://localhost:{port}");
    if let Some(ip) = detect_lan_ip() {
        tracing::info!("  Android URL : https://{ip}:{port}");
    }
    tracing::info!(
        "  Stream      : {}x{} -> {}x{} @ {}fps ({} kbps)",
        monitor_info.screen_width,
        monitor_info.screen_height,
        monitor_info.stream_width,
        monitor_info.stream_height,
        monitor_info.fps,
        monitor_info.bitrate_kbps
    );
    tracing::info!("====================================================");

    axum_server::bind_rustls(bind_addr, tls_config)
        .handle(server_handle)
        .serve(app.into_make_service())
        .await
        .context("HTTPS server error")?;

    shutdown.store(true, Ordering::Relaxed);
    writer_task.abort();
    let _ = capture_handle.join();
    Ok(())
}
