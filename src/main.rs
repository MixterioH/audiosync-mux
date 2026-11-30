//! # AudioSync Mux
//!
//! Portable, zero-install, cross-platform (Linux and Windows) tool that swaps or adds an
//! audio track in a movie and syncs it on a timeline, without re-encoding the video.
//!
//! ## HOW AN AI AGENT CAN USE THIS APP
//!
//! The app starts an embedded HTTP REST API (default `http://127.0.0.1:7842`, configurable
//! with `--host`, `--port` or the `PORT` variable). Run it with a window (`./audiosync-mux`)
//! or without one (`./audiosync-mux --headless`). Every API call updates the GUI live.
//!
//! Typical flow:
//!
//! 1. `GET /api/health` to check that ffmpeg/ffprobe were found, `GET /api/state` for full state.
//! 2. `POST /api/video/load` with `{"path": "/path/movie1.mkv", "audio_stream": 0}` for the main movie
//!    (.mp4, .mkv, .avi, .mov, .iso and more).
//! 3. `POST /api/audio/load` with `{"path": "/path/movie2.mp4", "audio_stream": 0}` for the second
//!    video or audio file (Audio 2).
//! 4. Sync Audio 2 (positive offset delays it, negative trims its start):
//!    `POST /api/track/2` with `{"offset_sec": 1.25}`, `POST /api/track/2/nudge` with `{"delta_sec": -0.05}`,
//!    or `POST /api/sync/auto-suggest` with `{"max_shift_sec": 120.0, "apply": true}`.
//!    Waveform peaks: `GET /api/waveform/1` or `/2` (`?start_sec=0&end_sec=120&max_points=500`).
//! 5. Mute, delete or keep audios: `POST /api/track/1` with `{"deleted": true, "muted": true}` removes the
//!    original audio from the export; `{"deleted": false}` on both tracks keeps both (dual audio).
//!    `{"stream_index": 1}` picks another audio stream.
//! 6. Playback and timeline: `POST /api/playback/play|pause|stop|toggle`, `POST /api/timeline/seek`
//!    `{"time_sec": 300.5}`, `POST /api/timeline/jump` `{"delta_sec": 5.0}`, `POST /api/timeline/step-frame`
//!    `{"frames": 1}`, `POST /api/timeline/zoom` `{"pixels_per_sec": 10.0, "scroll_sec": 280.0}`,
//!    `POST /api/timeline/follow` `{"enabled": true}`.
//! 7. UI language: `POST /api/language` with `{"lang": "en"}` or `{"lang": "pt"}`.
//! 8. Export without re-encoding (`-c copy`): `POST /api/output/path` `{"path": "/path/out.mkv"}`, then
//!    `POST /api/export/start` `{"output_path": "/path/out.mkv", "copy_subtitles": true}`, poll
//!    `GET /api/export/status` until `status == "done"`, cancel with `POST /api/export/cancel`.
//! 9. Full guide at runtime: `GET /api/ai-instructions`.

mod api;
mod controller;
mod ffmpeg;
mod state;
mod ui;

use clap::Parser;
use controller::AppController;
use std::net::SocketAddr;

#[derive(Parser, Debug)]
#[command(
    name = "audiosync-mux",
    version,
    about = "Portable lossless audio-swap & waveform timeline editor (Linux & Windows) with full REST API"
)]
struct Cli {
    /// Host address for the embedded REST API server
    #[arg(long, default_value = "127.0.0.1")]
    host: String,

    /// Port for the embedded REST API server
    #[arg(long, env = "PORT", default_value_t = 7842)]
    port: u16,

    /// Run without GUI (API-only headless mode, ideal for AI agents and scripts)
    #[arg(long, default_value_t = false)]
    headless: bool,

    /// Optional initial primary video file (Video 1: .mp4, .mkv, .iso, etc.)
    #[arg(long)]
    video: Option<String>,

    /// Optional initial secondary video/audio file (Audio 2)
    #[arg(long)]
    audio: Option<String>,

    /// Optional initial output save path
    #[arg(long)]
    output: Option<String>,
}

fn main() -> eframe::Result<()> {
    let cli = Cli::parse();
    let api_url = format!("http://{}:{}", cli.host, cli.port);
    let ctrl = AppController::new(api_url.clone());

    // Preload CLI files if provided
    if let Some(out) = cli.output {
        ctrl.set_output_path(out);
    }
    if let Some(v1) = cli.video {
        let c = ctrl.clone();
        std::thread::spawn(move || {
            if let Err(e) = c.load_video1(&v1, None) {
                eprintln!("[audiosync-mux] Error loading --video: {}", e);
            }
        });
    }
    if let Some(a2) = cli.audio {
        let c = ctrl.clone();
        std::thread::spawn(move || {
            if let Err(e) = c.load_audio2(&a2, None) {
                eprintln!("[audiosync-mux] Error loading --audio: {}", e);
            }
        });
    }

    // Shared Tokio runtime for both the REST API and async OS file dialogs (rfd xdg-portal)
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("Failed to create Tokio runtime");
    let tokio_handle = rt.handle().clone();

    let bind_addr: SocketAddr = format!("{}:{}", cli.host, cli.port)
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], cli.port)));

    let api_ctrl = ctrl.clone();
    rt.spawn(async move {
        let app = api::build_router(api_ctrl);
        match tokio::net::TcpListener::bind(bind_addr).await {
            Ok(listener) => {
                println!(
                    "[audiosync-mux] REST API listening on http://{} (AI guide: http://{}/api/ai-instructions)",
                    bind_addr, bind_addr
                );
                if let Err(e) = axum::serve(listener, app).await {
                    eprintln!("[audiosync-mux] API server error: {}", e);
                }
            }
            Err(e) => {
                eprintln!(
                    "[audiosync-mux] Could not start API on {}: {}",
                    bind_addr, e
                );
            }
        }
    });

    if cli.headless {
        println!("[audiosync-mux] Headless mode active. Press Ctrl+C to quit.");
        rt.block_on(async {
            let _ = tokio::signal::ctrl_c().await;
        });
        return Ok(());
    }

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("AudioSync Mux")
            .with_inner_size([1120.0, 650.0])
            .with_min_inner_size([800.0, 500.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    let gui_ctrl = ctrl.clone();
    let res = eframe::run_native(
        "AudioSync Mux",
        native_options,
        Box::new(move |cc| Ok(Box::new(ui::AudioSyncApp::new(cc, gui_ctrl, tokio_handle)))),
    );
    drop(rt);
    res
}
