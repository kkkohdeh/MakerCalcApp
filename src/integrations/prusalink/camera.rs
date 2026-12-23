use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use tokio::sync::watch;

use crate::i18n::t;
use crate::shared::thumbnail::{run_blocking_thumbnail_cpu, validate_camera_frame};
use crate::shared::workspace::{
    Camera, CameraIo, CameraRequest, CameraState, DetailState, ReadResult, ReadStatus, ResourceId,
    Support,
};
use crate::state::{PrinterState, sanitize_message};

use super::{ReadError, Session, online_epoch};

const REFRESH: Duration = Duration::from_secs(30);
const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
struct Cameras {
    camera_list: Vec<ReportedCamera>,
}

#[derive(Deserialize)]
struct ReportedCamera {
    camera_id: String,
    connected: bool,
    config: Option<CameraConfig>,
}

#[derive(Deserialize)]
struct CameraConfig {
    name: Option<String>,
    rotation: Option<serde_json::Value>,
}

fn send_cameras(
    detail: &watch::Sender<Arc<DetailState>>,
    support: Support,
    cameras: ReadResult<Vec<Camera>>,
) {
    detail.send_modify(|detail| {
        let detail = Arc::make_mut(detail);
        detail.revision = detail.revision.saturating_add(1);
        detail.capabilities.cameras = support;
        detail.cameras = cameras;
    });
}

async fn frame(session: &Session, id: &str) -> Result<Bytes, ReadStatus> {
    let mut url = session.base.clone();
    url.path_segments_mut()
        .map_err(|_| ReadStatus::Error)?
        .pop_if_empty()
        .extend(["api", "v1", "cameras", id, "snap"]);
    let request = session.request_url(Method::GET, url);
    let mut response = session.send(request).await.map_err(|_| ReadStatus::Error)?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::NO_CONTENT => return Err(ReadStatus::NotLoaded),
        StatusCode::NOT_FOUND => return Err(ReadStatus::Unsupported),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(ReadStatus::Denied),
        _ => return Err(ReadStatus::Error),
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_FRAME_BYTES as u64)
    {
        return Err(ReadStatus::Limited);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ReadStatus::Error)? {
        if chunk.len() > MAX_FRAME_BYTES - body.len() {
            return Err(ReadStatus::Limited);
        }
        body.extend_from_slice(&chunk);
    }
    let bytes = Bytes::from(body);
    let image = bytes.clone();
    run_blocking_thumbnail_cpu(move || validate_camera_frame(&image))
        .await
        .map_err(|_| ReadStatus::Error)??;
    Ok(bytes)
}

pub(super) async fn run(
    session: Session,
    mut io: CameraIo,
    detail: watch::Sender<Arc<DetailState>>,
    mut state: watch::Receiver<PrinterState>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut cameras = BTreeMap::<String, ResourceId>::new();
    let mut next_id = 0_u64;
    let mut epoch = None;
    let mut supported = true;
    let mut last_frame = None;
    let mut refresh = tokio::time::Instant::now();
    while !*shutdown.borrow() {
        let online = online_epoch(&state);
        if epoch != online {
            epoch = online;
            cameras.clear();
            supported = true;
            last_frame = None;
            refresh = tokio::time::Instant::now();
            io.state.send_replace(Arc::new(CameraState::empty()));
            send_cameras(&detail, Support::Unknown, ReadResult::default());
        }
        tokio::select! {
            _ = shutdown.changed() => break,
            changed = state.changed() => { if changed.is_err() { break; } }
            () = tokio::time::sleep_until(refresh), if epoch.is_some() && supported => {
                let result = tokio::select! {
                    _ = shutdown.changed() => break,
                    result = session.get::<Cameras>("/api/v1/cameras") => result,
                };
                if epoch != online_epoch(&state) { continue; }
                let mut verified = BTreeMap::new();
                let (capability, read) = match result {
                    Ok(Some(reported)) => {
                        let mut rows = Vec::new();
                        for camera in reported.camera_list.into_iter().filter(|camera| camera.connected).take(32) {
                            let uid = camera.camera_id;
                            if uid.is_empty() || uid.len() > 128 ||
                                !uid.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')) ||
                                verified.contains_key(&uid)
                            {
                                continue;
                            }
                            let id = cameras.get(&uid).copied().unwrap_or_else(|| {
                                next_id = next_id.saturating_add(1);
                                ResourceId(next_id)
                            });
                            verified.insert(uid, id);
                            let (name, rotation) = camera.config.map_or((None, None), |config| (config.name, config.rotation));
                            rows.push(Camera {
                                id,
                                display_name: name.map(|name| sanitize_message(&name, 128)).filter(|name| !name.is_empty())
                                    .unwrap_or_else(|| t!("printers.overview.camera").into_owned()),
                                enabled: Some(true),
                                rotation_degrees: rotation.and_then(|value| {
                                    value.as_u64().and_then(|n| u16::try_from(n).ok())
                                        .or_else(|| value.as_str()?.parse().ok())
                                }).filter(|value| matches!(value, 0 | 90 | 180 | 270)),
                                flip_horizontal: None, flip_vertical: None, target_fps: None,
                            });
                        }
                        let support = if rows.is_empty() { Support::Unknown } else { Support::Available };
                        (support, ReadResult { status: ReadStatus::Ready, value: Some(rows), error: None })
                    }
                    Err(ReadError::Unsupported) => {
                        supported = false;
                        (Support::Unavailable, ReadResult { status: ReadStatus::Unsupported, ..Default::default() })
                    }
                    Err(ReadError::Credentials) => (Support::Unknown, ReadResult { status: ReadStatus::Denied, ..Default::default() }),
                    _ => (Support::Unknown, ReadResult { status: ReadStatus::Error, ..Default::default() }),
                };
                cameras = verified;
                if last_frame.is_some_and(|id| !cameras.values().any(|value| *value == id)) {
                    last_frame = None;
                    io.state.send_replace(Arc::new(CameraState::empty()));
                }
                send_cameras(&detail, capability, read);
                refresh = tokio::time::Instant::now() + REFRESH;
            }
            request = io.requests.recv() => {
                let Some(CameraRequest::Load { id }) = request else { break };
                let Some((uid, _)) = cameras.iter().find(|(_, resource)| **resource == id) else {
                    continue;
                };
                if epoch.is_none() { continue; }
                // A refresh keeps the last capture of the same camera on screen.
                let previous = if last_frame == Some(id) {
                    CameraState { message: None, ..(**io.state.borrow()).clone() }
                } else {
                    CameraState::empty()
                };
                io.state.send_replace(Arc::new(CameraState { status: ReadStatus::Loading, ..previous.clone() }));
                let result = tokio::select! {
                    _ = shutdown.changed() => break,
                    result = frame(&session, uid) => result,
                };
                if epoch != online_epoch(&state) { continue; }
                let frame = match result {
                    Ok(bytes) => {
                        last_frame = Some(id);
                        CameraState { status: ReadStatus::Ready, received_at: Some(Instant::now()), frame: Some(bytes), message: None }
                    }
                    Err(status) => CameraState { status, ..previous },
                };
                io.state.send_replace(Arc::new(frame));
            }
        }
    }
    io.state.send_replace(Arc::new(CameraState::empty()));
}
