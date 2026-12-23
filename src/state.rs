use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::Arc;

use serde::Serialize;
use tokio::sync::{mpsc, Mutex};
use webrtc::api::API;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;

use crate::input::InputEvent;

#[derive(Debug, Clone, Serialize)]
pub struct MonitorInfo {
    pub monitor_name: String,
    pub screen_width: u32,
    pub screen_height: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub stream_width: u32,
    pub stream_height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
}

#[derive(Clone)]
pub struct AppState {
    pub webrtc_api: Arc<API>,
    pub video_track: Arc<TrackLocalStaticSample>,
    pub input_tx: mpsc::Sender<InputEvent>,
    pub active_peers: Arc<AtomicUsize>,
    pub next_peer_id: Arc<AtomicU64>,
    pub peers: Arc<Mutex<HashMap<u64, Arc<RTCPeerConnection>>>>,
    pub force_keyframe: Arc<AtomicBool>,
    pub monitor_info: MonitorInfo,
}
