use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::{APIBuilder, API};
use webrtc::data_channel::data_channel_message::DataChannelMessage;
use webrtc::data_channel::RTCDataChannel;
use webrtc::ice::network_type::NetworkType;
use webrtc::interceptor::registry::Registry;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use webrtc::rtp_transceiver::rtp_codec::RTCRtpCodecCapability;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;
use webrtc::track::track_local::TrackLocal;

use crate::input::InputEvent;
use crate::state::AppState;

#[derive(Debug, Deserialize, Serialize)]
pub struct SdpPayload {
    #[serde(rename = "type")]
    pub sdp_type: String,
    pub sdp: String,
}

#[derive(Debug, Serialize)]
struct ErrorPayload {
    error: String,
}

pub fn create_webrtc_api() -> Result<Arc<API>> {
    let mut media_engine = MediaEngine::default();
    media_engine
        .register_default_codecs()
        .context("Failed to register default WebRTC codecs")?;

    let mut registry = Registry::new();
    registry = register_default_interceptors(registry, &mut media_engine)
        .context("Failed to register WebRTC interceptors")?;

    // Restrict gathering to UDP/IPv4 for fast, predictable LAN candidate discovery.
    let mut setting_engine = SettingEngine::default();
    setting_engine.set_network_types(vec![NetworkType::Udp4]);

    let api = APIBuilder::new()
        .with_media_engine(media_engine)
        .with_interceptor_registry(registry)
        .with_setting_engine(setting_engine)
        .build();

    Ok(Arc::new(api))
}

pub fn create_video_track() -> Arc<TrackLocalStaticSample> {
    Arc::new(TrackLocalStaticSample::new(
        RTCRtpCodecCapability {
            mime_type: MIME_TYPE_H264.to_owned(),
            ..Default::default()
        },
        "video".to_owned(),
        "pc-pen-tablet".to_owned(),
    ))
}

pub async fn get_info(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.monitor_info.clone())
}

pub async fn handle_offer(State(state): State<AppState>, Json(offer_dto): Json<SdpPayload>) -> Response {
    match negotiate_offer(&state, offer_dto).await {
        Ok(answer) => (StatusCode::OK, Json(answer)).into_response(),
        Err(err) => {
            tracing::error!("WebRTC negotiation failed: {err:#}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorPayload {
                    error: format!("{err:#}"),
                }),
            )
                .into_response()
        }
    }
}

async fn negotiate_offer(state: &AppState, offer_dto: SdpPayload) -> Result<SdpPayload> {
    if offer_dto.sdp_type != "offer" {
        return Err(anyhow!("Expected SDP type 'offer', got '{}'", offer_dto.sdp_type));
    }

    let peer_connection = Arc::new(
        state
            .webrtc_api
            .new_peer_connection(RTCConfiguration::default())
            .await
            .context("Failed to create RTCPeerConnection")?,
    );

    let peer_id = state.next_peer_id.fetch_add(1, Ordering::Relaxed);
    state
        .peers
        .lock()
        .await
        .insert(peer_id, Arc::clone(&peer_connection));

    match setup_and_negotiate(state, peer_id, Arc::clone(&peer_connection), offer_dto).await {
        Ok(answer) => Ok(answer),
        Err(err) => {
            if let Some(pc) = state.peers.lock().await.remove(&peer_id) {
                let _ = pc.close().await;
            }
            Err(err)
        }
    }
}

async fn setup_and_negotiate(
    state: &AppState,
    peer_id: u64,
    peer_connection: Arc<RTCPeerConnection>,
    offer_dto: SdpPayload,
) -> Result<SdpPayload> {
    // Attach shared H.264 screen track.
    let rtp_sender = peer_connection
        .add_track(Arc::clone(&state.video_track) as Arc<dyn TrackLocal + Send + Sync>)
        .await
        .context("Failed to add video track")?;

    // Drain incoming RTCP packets and trigger an instant IDR keyframe on PLI requests.
    let force_kf_rtcp = Arc::clone(&state.force_keyframe);
    tokio::spawn(async move {
        let mut rtcp_buf = vec![0u8; 1500];
        while let Ok((packets, _)) = rtp_sender.read(&mut rtcp_buf).await {
            for pkt in packets {
                if pkt
                    .as_any()
                    .downcast_ref::<PictureLossIndication>()
                    .is_some()
                {
                    tracing::debug!("Received RTCP PLI -> forcing keyframe");
                    force_kf_rtcp.store(true, Ordering::Release);
                }
            }
        }
    });

    // Listen for DataChannel opened by the Android browser client.
    let input_tx_dc = state.input_tx.clone();
    peer_connection.on_data_channel(Box::new(move |dc: Arc<RTCDataChannel>| {
        let label = dc.label().to_owned();
        let tx = input_tx_dc.clone();
        Box::pin(async move {
            tracing::info!("DataChannel opened: '{label}'");
            dc.on_message(Box::new(move |msg: DataChannelMessage| {
                let tx = tx.clone();
                Box::pin(async move {
                    match serde_json::from_slice::<InputEvent>(&msg.data) {
                        Ok(event) => {
                            let _ = tx.try_send(event);
                        }
                        Err(err) => {
                            tracing::debug!("Ignoring malformed DataChannel message: {err}");
                        }
                    }
                })
            }));
        })
    }));

    // Track active connections & prevent stuck mouse buttons on disconnect.
    let counted = Arc::new(AtomicBool::new(false));
    let active_peers = Arc::clone(&state.active_peers);
    let force_kf_state = Arc::clone(&state.force_keyframe);
    let input_tx_state = state.input_tx.clone();
    let peers_map = Arc::clone(&state.peers);

    peer_connection.on_peer_connection_state_change(Box::new(move |s: RTCPeerConnectionState| {
        let counted = Arc::clone(&counted);
        let active_peers = Arc::clone(&active_peers);
        let force_kf = Arc::clone(&force_kf_state);
        let input_tx = input_tx_state.clone();
        let peers_map = Arc::clone(&peers_map);

        Box::pin(async move {
            tracing::info!("Peer [{peer_id}] connection state: {s}");
            match s {
                RTCPeerConnectionState::Connected => {
                    if !counted.swap(true, Ordering::SeqCst) {
                        active_peers.fetch_add(1, Ordering::Relaxed);
                    }
                    force_kf.store(true, Ordering::Release);
                }
                RTCPeerConnectionState::Disconnected => {
                    if counted.swap(false, Ordering::SeqCst) {
                        active_peers.fetch_sub(1, Ordering::Relaxed);
                    }
                    let _ = input_tx.try_send(InputEvent::Cancel);
                }
                RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed => {
                    if counted.swap(false, Ordering::SeqCst) {
                        active_peers.fetch_sub(1, Ordering::Relaxed);
                    }
                    let _ = input_tx.try_send(InputEvent::Cancel);
                    tokio::spawn(async move {
                        if let Some(pc) = peers_map.lock().await.remove(&peer_id) {
                            if s == RTCPeerConnectionState::Failed {
                                let _ = pc.close().await;
                            }
                        }
                    });
                }
                _ => {}
            }
        })
    }));

    let offer = RTCSessionDescription::offer(offer_dto.sdp)
        .context("Invalid SDP offer")?;
    peer_connection
        .set_remote_description(offer)
        .await
        .context("Failed to set remote description")?;

    let answer = peer_connection
        .create_answer(None)
        .await
        .context("Failed to create SDP answer")?;

    // Wait until ICE gathering finishes so the response contains complete LAN candidates.
    let mut gather_complete = peer_connection.gathering_complete_promise().await;
    peer_connection
        .set_local_description(answer)
        .await
        .context("Failed to set local description")?;

    let _ = tokio::time::timeout(Duration::from_secs(5), gather_complete.recv()).await;

    let local_desc = peer_connection
        .local_description()
        .await
        .ok_or_else(|| anyhow!("Local description missing after ICE gathering"))?;

    Ok(SdpPayload {
        sdp_type: "answer".to_owned(),
        sdp: local_desc.sdp,
    })
}
