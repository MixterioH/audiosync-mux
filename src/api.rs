//! # AudioSync Mux — Complete REST API (AI & Automation Controllable)
//!
//! This module exposes an embedded HTTP REST API (default `http://127.0.0.1:7842`)
//! that allows any external tool, script, or AI agent to control 100% of the application:
//!
//! - Load Video 1 (`.mp4`, `.mkv`, `.iso`, etc.) and Video 2 / Audio 2
//! - Control live preview playback (`play`, `pause`, `stop`, `toggle`)
//! - Seek/scrub the timeline (`seek`) and control timeline zoom/scroll (`zoom`)
//! - Move/sync Track 2 horizontally (`offset_sec`, `nudge`), mute/unmute, delete/restore, select audio streams
//! - Inspect waveform amplitude peaks (`GET /api/waveform/1`, `GET /api/waveform/2`)
//! - Request automatic cross-correlation sync estimation (`POST /api/sync/auto-suggest`)
//! - Set output save path (`POST /api/output/path`)
//! - Trigger lossless remuxing WITHOUT video re-encoding (`POST /api/export/start`) and poll progress
//! - Retrieve full AI usage instructions live at `GET /api/ai-instructions`

use crate::controller::AppController;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tower_http::cors::CorsLayer;

/// Embedded AI-agent instruction manual served directly at `GET /api/ai-instructions`.
pub const AI_INSTRUCTIONS_TEXT: &str = r#"# AudioSync Mux - AI Agent API Guide

AudioSync Mux swaps or adds an audio track from one movie/video/ISO into another long movie (2-3h+) WITHOUT rendering or re-encoding the video (`-c copy`, lossless), with timeline sync.

## Recommended flow for an AI

1. Check health and state
   - `GET /api/health` confirms `ffmpeg` and `ffprobe` were found.
   - `GET /api/state` returns everything: loaded media, tracks, playhead, offset, waveform progress, export state, language.

2. Load the main video (Video 1) and the second video/audio (Audio 2)
   - `POST /api/video/load` with `{"path": "/path/movie1.mkv", "audio_stream": 0}`
   - `POST /api/audio/load` with `{"path": "/path/movie2.mp4", "audio_stream": 0}`
   - Supports .mp4, .mkv, .avi, .mov, .iso (DVD/Blu-ray/data, read natively without mounting), .ac3, .aac, .wav, .flac and more.

3. Sync Audio 2 on the timeline
   - Manual: `POST /api/track/2` with `{"offset_sec": 1.25}` (positive delays audio 2, negative trims its start).
   - Fine nudge: `POST /api/track/2/nudge` with `{"delta_sec": -0.05}`.
   - Automatic (matches bass, explosions and effects, works across languages): `POST /api/sync/auto-suggest` with `{"max_shift_sec": 120.0, "apply": true}`.
   - Inspect waveform peaks: `GET /api/waveform/1?start_sec=0&end_sec=120&max_points=500`.

4. Control the original audio (Track 1) and the new audio (Track 2)
   - Remove the original audio from the final file: `POST /api/track/1` with `{"deleted": true, "muted": true}`.
   - Keep both audios (dual audio): make sure `{"deleted": false}` on both tracks.
   - Mute only in preview: `{"muted": true}`.

5. Control preview and timeline (reflected live in the GUI)
   - Move playhead: `POST /api/timeline/seek` with `{"time_sec": 600.0}`.
   - Relative jump: `POST /api/timeline/jump` with `{"delta_sec": 5.0}`.
   - Frame step: `POST /api/timeline/step-frame` with `{"frames": 1}` or `-1`.
   - Play, pause, stop, toggle: `POST /api/playback/play|pause|stop|toggle`.
   - Zoom: `POST /api/timeline/zoom` with `{"pixels_per_sec": 10.0, "scroll_sec": 580.0}`.
   - Follow playhead: `POST /api/timeline/follow` with `{"enabled": true}`.
   - UI language: `POST /api/language` with `{"lang": "en"}` or `{"lang": "pt"}`.

6. Choose the output path and export (lossless remux, no re-encoding)
   - `POST /api/output/path` with `{"path": "/path/final.mkv"}` (.mkv is recommended: it accepts any codec without re-encoding).
   - `POST /api/export/start` with `{"output_path": "/path/final.mkv", "copy_subtitles": true}`.
   - Poll `GET /api/export/status` until `status == "done"` (or `"error"`).
   - Cancel with `POST /api/export/cancel`.

## Full endpoint list

- `GET  /api/health`
- `GET  /api/ai-instructions`
- `GET  /api/state`
- `POST /api/video/load`          `{"path": str, "audio_stream"?: int}`
- `POST /api/audio/load`          `{"path": str, "audio_stream"?: int}`
- `POST /api/playback/play`
- `POST /api/playback/pause`
- `POST /api/playback/stop`
- `POST /api/playback/toggle`
- `POST /api/timeline/seek`       `{"time_sec": float}`
- `POST /api/timeline/jump`       `{"delta_sec": float}`
- `POST /api/timeline/step-frame` `{"frames": int}`
- `POST /api/timeline/zoom`       `{"pixels_per_sec"?: float, "scroll_sec"?: float}`
- `POST /api/timeline/follow`     `{"enabled": bool}`
- `POST /api/language`            `{"lang": "en" | "pt"}`
- `POST /api/track/1`             `{"muted"?: bool, "deleted"?: bool, "volume"?: float, "stream_index"?: int}`
- `POST /api/track/2`             `{"offset_sec"?: float, "muted"?: bool, "deleted"?: bool, "volume"?: float, "stream_index"?: int}`
- `POST /api/track/2/nudge`       `{"delta_sec": float}`
- `GET  /api/waveform/{track}`    `track = 1 | 2`, query `?start_sec=&end_sec=&max_points=`
- `POST /api/sync/auto-suggest`   `{"max_shift_sec"?: float, "apply"?: bool}`
- `POST /api/output/path`         `{"path": str}`
- `POST /api/export/start`        `{"output_path"?: str, "copy_subtitles"?: bool}`
- `POST /api/export/cancel`
- `GET  /api/export/status`
"#;

#[derive(Serialize)]
struct ApiOk<T: Serialize> {
    ok: bool,
    data: T,
}

#[derive(Serialize)]
struct ApiErr {
    ok: bool,
    error: String,
}

fn ok_json<T: Serialize>(data: T) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::OK,
        Json(serde_json::to_value(ApiOk { ok: true, data }).unwrap()),
    )
}

fn err_json(code: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<serde_json::Value>) {
    (
        code,
        Json(
            serde_json::to_value(ApiErr {
                ok: false,
                error: msg.into(),
            })
            .unwrap(),
        ),
    )
}

#[derive(Deserialize)]
struct LoadMediaReq {
    path: String,
    audio_stream: Option<usize>,
}

#[derive(Deserialize)]
struct SeekReq {
    time_sec: f64,
}

#[derive(Deserialize)]
struct JumpReq {
    delta_sec: f64,
}

#[derive(Deserialize)]
struct StepFrameReq {
    frames: i32,
}

#[derive(Deserialize)]
struct FollowReq {
    enabled: bool,
}

#[derive(Deserialize)]
struct LanguageReq {
    lang: crate::state::Language,
}

#[derive(Deserialize)]
struct ZoomReq {
    pixels_per_sec: Option<f64>,
    scroll_sec: Option<f64>,
}

#[derive(Deserialize)]
struct Track1Req {
    muted: Option<bool>,
    deleted: Option<bool>,
    volume: Option<f32>,
    stream_index: Option<usize>,
}

#[derive(Deserialize)]
struct Track2Req {
    offset_sec: Option<f64>,
    muted: Option<bool>,
    deleted: Option<bool>,
    volume: Option<f32>,
    stream_index: Option<usize>,
}

#[derive(Deserialize)]
struct NudgeReq {
    delta_sec: f64,
}

#[derive(Deserialize)]
struct OutputPathReq {
    path: String,
}

#[derive(Deserialize)]
struct ExportStartReq {
    output_path: Option<String>,
    copy_subtitles: Option<bool>,
}

#[derive(Deserialize)]
struct AutoSyncReq {
    max_shift_sec: Option<f64>,
    apply: Option<bool>,
}

#[derive(Deserialize)]
struct WaveformQuery {
    start_sec: Option<f64>,
    end_sec: Option<f64>,
    max_points: Option<usize>,
}

pub fn build_router(controller: Arc<AppController>) -> Router {
    Router::new()
        .route("/api/health", get(handle_health))
        .route("/api/ai-instructions", get(handle_ai_instructions))
        .route("/api/state", get(handle_state))
        .route("/api/video/load", post(handle_load_video1))
        .route("/api/audio/load", post(handle_load_audio2))
        .route("/api/playback/play", post(handle_play))
        .route("/api/playback/pause", post(handle_pause))
        .route("/api/playback/stop", post(handle_stop))
        .route("/api/playback/toggle", post(handle_toggle))
        .route("/api/timeline/seek", post(handle_seek))
        .route("/api/timeline/jump", post(handle_jump))
        .route("/api/timeline/step-frame", post(handle_step_frame))
        .route("/api/timeline/zoom", post(handle_zoom))
        .route("/api/timeline/follow", post(handle_follow))
        .route("/api/language", post(handle_language))
        .route("/api/track/1", post(handle_track1))
        .route("/api/track/2", post(handle_track2))
        .route("/api/track/2/nudge", post(handle_nudge_track2))
        .route("/api/waveform/{track}", get(handle_waveform))
        .route("/api/sync/auto-suggest", post(handle_auto_sync))
        .route("/api/output/path", post(handle_output_path))
        .route("/api/export/start", post(handle_export_start))
        .route("/api/export/cancel", post(handle_export_cancel))
        .route("/api/export/status", get(handle_export_status))
        .layer(CorsLayer::permissive())
        .with_state(controller)
}

async fn handle_health(State(ctrl): State<Arc<AppController>>) -> impl IntoResponse {
    let st = ctrl.state.lock().unwrap();
    ok_json(serde_json::json!({
        "app": "audiosync-mux",
        "version": env!("CARGO_PKG_VERSION"),
        "ffmpeg": st.ffmpeg_path.as_ref().map(|p| p.to_string_lossy().to_string()),
        "ffprobe": st.ffprobe_path.as_ref().map(|p| p.to_string_lossy().to_string()),
        "ffplay": st.ffplay_path.as_ref().map(|p| p.to_string_lossy().to_string()),
        "ai_instructions_url": format!("{}/api/ai-instructions", st.api_url),
    }))
}

async fn handle_ai_instructions() -> impl IntoResponse {
    (
        StatusCode::OK,
        [("content-type", "text/markdown; charset=utf-8")],
        AI_INSTRUCTIONS_TEXT,
    )
}

async fn handle_state(State(ctrl): State<Arc<AppController>>) -> impl IntoResponse {
    let snap = ctrl.state.lock().unwrap().snapshot();
    ok_json(snap)
}

async fn handle_load_video1(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<LoadMediaReq>,
) -> impl IntoResponse {
    let c = ctrl.clone();
    let res = tokio::task::spawn_blocking(move || c.load_video1(&req.path, req.audio_stream))
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    match res {
        Ok(()) => ok_json(ctrl.state.lock().unwrap().snapshot()),
        Err(e) => err_json(StatusCode::BAD_REQUEST, e),
    }
}

async fn handle_load_audio2(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<LoadMediaReq>,
) -> impl IntoResponse {
    let c = ctrl.clone();
    let res = tokio::task::spawn_blocking(move || c.load_audio2(&req.path, req.audio_stream))
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    match res {
        Ok(()) => ok_json(ctrl.state.lock().unwrap().snapshot()),
        Err(e) => err_json(StatusCode::BAD_REQUEST, e),
    }
}

async fn handle_play(State(ctrl): State<Arc<AppController>>) -> impl IntoResponse {
    match ctrl.play() {
        Ok(()) => ok_json(serde_json::json!({"is_playing": true})),
        Err(e) => err_json(StatusCode::BAD_REQUEST, e),
    }
}

async fn handle_pause(State(ctrl): State<Arc<AppController>>) -> impl IntoResponse {
    ctrl.pause();
    ok_json(serde_json::json!({"is_playing": false}))
}

async fn handle_stop(State(ctrl): State<Arc<AppController>>) -> impl IntoResponse {
    ctrl.stop();
    ok_json(serde_json::json!({"is_playing": false, "playhead_sec": 0.0}))
}

async fn handle_toggle(State(ctrl): State<Arc<AppController>>) -> impl IntoResponse {
    match ctrl.toggle_play() {
        Ok(playing) => ok_json(serde_json::json!({"is_playing": playing})),
        Err(e) => err_json(StatusCode::BAD_REQUEST, e),
    }
}

async fn handle_seek(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<SeekReq>,
) -> impl IntoResponse {
    ctrl.seek(req.time_sec);
    let pos = ctrl.state.lock().unwrap().playhead_sec;
    ok_json(serde_json::json!({"playhead_sec": pos}))
}

async fn handle_jump(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<JumpReq>,
) -> impl IntoResponse {
    let pos = ctrl.jump_relative(req.delta_sec);
    ok_json(serde_json::json!({"playhead_sec": pos}))
}

async fn handle_step_frame(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<StepFrameReq>,
) -> impl IntoResponse {
    ctrl.step_frame(req.frames);
    let pos = ctrl.state.lock().unwrap().playhead_sec;
    ok_json(serde_json::json!({"playhead_sec": pos, "frames": req.frames}))
}

async fn handle_zoom(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<ZoomReq>,
) -> impl IntoResponse {
    ctrl.set_timeline_view(req.pixels_per_sec, req.scroll_sec);
    let st = ctrl.state.lock().unwrap();
    ok_json(serde_json::json!({
        "pixels_per_sec": st.pixels_per_sec,
        "scroll_sec": st.scroll_sec
    }))
}

async fn handle_follow(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<FollowReq>,
) -> impl IntoResponse {
    ctrl.set_follow_playhead(req.enabled);
    ok_json(serde_json::json!({"follow_playhead": req.enabled}))
}

async fn handle_language(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<LanguageReq>,
) -> impl IntoResponse {
    ctrl.set_language(req.lang);
    ok_json(serde_json::json!({"language": req.lang}))
}

async fn handle_track1(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<Track1Req>,
) -> impl IntoResponse {
    ctrl.update_track1(req.muted, req.deleted, req.volume, req.stream_index);
    let snap = ctrl.state.lock().unwrap().snapshot();
    ok_json(snap.track1)
}

async fn handle_track2(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<Track2Req>,
) -> impl IntoResponse {
    ctrl.update_track2(
        req.offset_sec,
        req.muted,
        req.deleted,
        req.volume,
        req.stream_index,
    );
    let snap = ctrl.state.lock().unwrap().snapshot();
    ok_json(snap.track2)
}

async fn handle_nudge_track2(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<NudgeReq>,
) -> impl IntoResponse {
    let new_offset = ctrl.nudge_track2(req.delta_sec);
    ok_json(serde_json::json!({"offset_sec": new_offset}))
}

async fn handle_waveform(
    State(ctrl): State<Arc<AppController>>,
    AxumPath(track): AxumPath<u8>,
    Query(q): Query<WaveformQuery>,
) -> impl IntoResponse {
    if track != 1 && track != 2 {
        return err_json(StatusCode::BAD_REQUEST, "track must be 1 or 2");
    }
    let st = ctrl.state.lock().unwrap();
    let wf = if track == 1 {
        &st.track1.waveform
    } else {
        &st.track2.waveform
    };

    let pps = wf.peaks_per_sec.max(1.0) as f64;
    let total = wf.peaks.len();
    let start_idx = ((q.start_sec.unwrap_or(0.0).max(0.0) * pps).floor() as usize).min(total);
    let end_idx = q
        .end_sec
        .map(|e| ((e.max(0.0) * pps).ceil() as usize).min(total))
        .unwrap_or(total);

    let max_pts = q.max_points.unwrap_or(1000).clamp(10, 10_000);
    let slice = if end_idx > start_idx {
        &wf.peaks[start_idx..end_idx]
    } else {
        &[]
    };

    let mut out = Vec::new();
    if slice.len() <= max_pts {
        out.extend_from_slice(slice);
    } else {
        let step = slice.len() as f64 / max_pts as f64;
        for i in 0..max_pts {
            let a = (i as f64 * step) as usize;
            let b = (((i + 1) as f64 * step) as usize).min(slice.len()).max(a + 1);
            let mut mn = 0.0f32;
            let mut mx = 0.0f32;
            for &(p_mn, p_mx) in &slice[a..b] {
                if p_mn < mn {
                    mn = p_mn;
                }
                if p_mx > mx {
                    mx = p_mx;
                }
            }
            out.push((mn, mx));
        }
    }

    ok_json(serde_json::json!({
        "track": track,
        "loading": wf.loading,
        "progress": wf.progress,
        "peaks_per_sec": wf.peaks_per_sec,
        "total_peaks": total,
        "returned_peaks": out.len(),
        "peaks": out,
    }))
}

async fn handle_auto_sync(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<AutoSyncReq>,
) -> impl IntoResponse {
    let max_shift = req.max_shift_sec.unwrap_or(60.0).clamp(1.0, 600.0);
    let apply = req.apply.unwrap_or(false);
    let c = ctrl.clone();
    let res = tokio::task::spawn_blocking(move || c.suggest_auto_sync(max_shift))
        .await
        .unwrap_or_else(|e| Err(e.to_string()));

    match res {
        Ok((suggested_offset_sec, confidence)) => {
            if apply {
                ctrl.update_track2(Some(suggested_offset_sec), None, None, None, None);
            }
            ok_json(serde_json::json!({
                "suggested_offset_sec": suggested_offset_sec,
                "confidence": confidence,
                "applied": apply
            }))
        }
        Err(e) => err_json(StatusCode::BAD_REQUEST, e),
    }
}

async fn handle_output_path(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<OutputPathReq>,
) -> impl IntoResponse {
    ctrl.set_output_path(req.path.clone());
    ok_json(serde_json::json!({"output_path": req.path}))
}

async fn handle_export_start(
    State(ctrl): State<Arc<AppController>>,
    Json(req): Json<ExportStartReq>,
) -> impl IntoResponse {
    match ctrl.start_export(req.output_path, req.copy_subtitles) {
        Ok(out_path) => {
            let exp = ctrl.state.lock().unwrap().export.clone();
            ok_json(serde_json::json!({
                "started": true,
                "output_path": out_path,
                "export": exp
            }))
        }
        Err(e) => err_json(StatusCode::BAD_REQUEST, e),
    }
}

async fn handle_export_cancel(State(ctrl): State<Arc<AppController>>) -> impl IntoResponse {
    ctrl.cancel_export();
    ok_json(serde_json::json!({"cancelled": true}))
}

async fn handle_export_status(State(ctrl): State<Arc<AppController>>) -> impl IntoResponse {
    let exp = ctrl.state.lock().unwrap().export.clone();
    ok_json(exp)
}
