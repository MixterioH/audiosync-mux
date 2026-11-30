use crate::ffmpeg;
use crate::state::{ExportStatus, ProjectState, VideoFrame};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Central controller shared between the GUI (`eframe`), the REST API (`axum`),
/// and background media threads.
pub struct AppController {
    pub state: Arc<Mutex<ProjectState>>,
    pub latest_frame: Arc<Mutex<Option<VideoFrame>>>,

    playback_gen: Arc<AtomicU64>,
    seek_gen: Arc<AtomicU64>,

    /// Single-slot queue for preview seeking so dragging the timeline NEVER spawns multiple FFmpeg processes!
    seek_slot: Arc<(Mutex<Option<(f64, bool, u64)>>, Condvar)>,
    /// Adaptive preview resolution (width, height) updated from the UI viewport / monitor size.
    preview_target_size: Arc<Mutex<(usize, usize)>>,

    wf1_cancel: Mutex<Arc<AtomicBool>>,
    wf2_cancel: Mutex<Arc<AtomicBool>>,
    export_cancel: Mutex<Arc<AtomicBool>>,

    /// Optional egui repaint hook so API/background updates immediately redraw the window.
    repaint_cb: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

impl AppController {
    pub fn new(api_url: String) -> Arc<Self> {
        let mut st = ProjectState::new(api_url);
        st.ffmpeg_path = ffmpeg::find_binary("ffmpeg");
        st.ffprobe_path = ffmpeg::find_binary("ffprobe");
        st.ffplay_path = ffmpeg::find_binary("ffplay");

        if st.ffmpeg_path.is_none() || st.ffprobe_path.is_none() {
            st.status_message = "WARNING: ffmpeg/ffprobe not found! Put ffmpeg and ffprobe next to the app (or in ./bin) or in your PATH.".to_string();
        }

        let ctrl = Arc::new(Self {
            state: Arc::new(Mutex::new(st)),
            latest_frame: Arc::new(Mutex::new(None)),
            playback_gen: Arc::new(AtomicU64::new(0)),
            seek_gen: Arc::new(AtomicU64::new(0)),
            seek_slot: Arc::new((Mutex::new(None), Condvar::new())),
            preview_target_size: Arc::new(Mutex::new((960, 540))),
            wf1_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            wf2_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            export_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            repaint_cb: Mutex::new(None),
        });

        // Start ONE dedicated preview-seeker worker thread (at most 1 ffmpeg seek process EVER!)
        let worker_ctrl = ctrl.clone();
        std::thread::spawn(move || {
            loop {
                let req = {
                    let (lock, cvar) = &*worker_ctrl.seek_slot;
                    let mut guard = match lock.lock() {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                    while guard.is_none() {
                        guard = match cvar.wait(guard) {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                    }
                    guard.take()
                };

                let Some((time_sec, accurate, req_gen)) = req else {
                    continue;
                };

                // Skip if already superseded by a newer drag event
                if worker_ctrl.seek_gen.load(Ordering::SeqCst) != req_gen {
                    continue;
                }

                let (ff, v1) = {
                    let st = worker_ctrl.state.lock().unwrap();
                    match (st.ffmpeg_path.clone(), st.video1.clone()) {
                        (Some(ff), Some(v1)) => (ff, v1),
                        _ => continue,
                    }
                };

                let (max_w, max_h) = worker_ctrl.get_preview_bounds();
                let (prev_w, prev_h) =
                    ffmpeg::preview_dimensions(v1.width, v1.height, max_w, max_h);

                if let Ok(rgba) = ffmpeg::decode_single_frame(
                    &ff,
                    &v1.ffmpeg_input,
                    time_sec,
                    prev_w,
                    prev_h,
                    accurate,
                ) {
                    if let Ok(mut lf) = worker_ctrl.latest_frame.lock() {
                        *lf = Some(VideoFrame {
                            width: prev_w,
                            height: prev_h,
                            rgba,
                            timestamp_sec: time_sec,
                            generation: req_gen,
                        });
                    }
                    worker_ctrl.request_repaint();
                }
            }
        });

        ctrl
    }

    /// Updates adaptive preview resolution based on the user's monitor / preview viewport size.
    pub fn set_preview_bounds(&self, width: f32, height: f32) {
        let w = (width.round() as usize).clamp(640, 1280);
        let h = (height.round() as usize).clamp(360, 720);
        if let Ok(mut sz) = self.preview_target_size.lock() {
            *sz = (w, h);
        }
    }

    pub fn get_preview_bounds(&self) -> (usize, usize) {
        self.preview_target_size
            .lock()
            .map(|g| *g)
            .unwrap_or((960, 540))
    }

    pub fn set_repaint_callback<F: Fn() + Send + Sync + 'static>(&self, f: F) {
        if let Ok(mut cb) = self.repaint_cb.lock() {
            *cb = Some(Box::new(f));
        }
    }

    pub fn request_repaint(&self) {
        if let Ok(cb) = self.repaint_cb.lock() {
            if let Some(f) = cb.as_ref() {
                f();
            }
        }
    }

    fn get_ffmpeg_ffprobe(&self) -> Result<(PathBuf, PathBuf), String> {
        let st = self.state.lock().map_err(|_| "Lock error".to_string())?;
        let ff = st
            .ffmpeg_path
            .clone()
            .ok_or_else(|| "ffmpeg not found. Put ffmpeg(.exe) next to the executable or in your PATH.".to_string())?;
        let fp = st
            .ffprobe_path
            .clone()
            .ok_or_else(|| "ffprobe not found. Put ffprobe(.exe) next to the executable or in your PATH.".to_string())?;
        Ok((ff, fp))
    }

    /// Loads the primary video (Video 1) and starts extracting Track 1's waveform.
    pub fn load_video1(self: &Arc<Self>, path: &str, audio_stream: Option<usize>) -> Result<(), String> {
        self.pause();
        let (ff, fp) = self.get_ffmpeg_ffprobe()?;
        let info = ffmpeg::probe_media(&fp, path)?;

        if info.video_codec.is_none() {
            return Err("Video 1 must contain a video stream.".to_string());
        }

        let stream_idx = audio_stream
            .unwrap_or(0)
            .min(info.audio_streams.len().saturating_sub(1));

        let duration = info.duration_sec;
        let has_audio = !info.audio_streams.is_empty();
        let ffmpeg_input = info.ffmpeg_input.clone();

        {
            let mut st = self.state.lock().unwrap();
            st.video1 = Some(info.clone());
            st.track1.source = if has_audio { Some(info.clone()) } else { None };
            st.track1.stream_index = stream_idx;
            st.track1.offset_sec = 0.0;
            st.track1.deleted = !has_audio;
            st.track1.muted = false;
            st.playhead_sec = 0.0;
            st.scroll_sec = 0.0;

            // Fit timeline nicely to initial ~900px width
            st.pixels_per_sec = (900.0 / duration.max(10.0)).clamp(0.05, 50.0);

            if st.export.output_path.is_empty() {
                st.export.output_path = ProjectState::default_output_path_for(path);
            }
            st.status_message = format!(
                "Video 1 loaded: {} ({}x{}, {:.1}s, codec {})",
                Path::new(path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(path),
                info.width,
                info.height,
                duration,
                info.video_codec.as_deref().unwrap_or("?")
            );
        }

        if has_audio {
            self.start_waveform_extraction(1, ff, ffmpeg_input, stream_idx, duration);
        }

        self.request_preview_frame(0.0);
        self.request_repaint();
        Ok(())
    }

    /// Loads the secondary audio source (Video 2, ISO, or standalone audio file) into Track 2.
    pub fn load_audio2(self: &Arc<Self>, path: &str, audio_stream: Option<usize>) -> Result<(), String> {
        let was_playing = self.state.lock().map(|s| s.is_playing).unwrap_or(false);
        if was_playing {
            self.pause();
        }
        let (ff, fp) = self.get_ffmpeg_ffprobe()?;
        let info = ffmpeg::probe_media(&fp, path)?;

        if info.audio_streams.is_empty() {
            return Err("The file selected for Audio 2 has no audio streams.".to_string());
        }

        let stream_idx = audio_stream
            .unwrap_or(0)
            .min(info.audio_streams.len().saturating_sub(1));
        let duration = info.duration_sec;
        let ffmpeg_input = info.ffmpeg_input.clone();

        {
            let mut st = self.state.lock().unwrap();
            st.track2.source = Some(info.clone());
            st.track2.stream_index = stream_idx;
            st.track2.offset_sec = 0.0;
            st.track2.deleted = false;
            st.track2.muted = false;
            st.status_message = format!(
                "Audio 2 loaded: {} ({:.1}s, {} audio stream(s))",
                Path::new(path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(path),
                duration,
                info.audio_streams.len()
            );
        }

        self.start_waveform_extraction(2, ff, ffmpeg_input, stream_idx, duration);
        self.request_repaint();
        Ok(())
    }

    fn start_waveform_extraction(
        &self,
        track_num: u8,
        ffmpeg_path: PathBuf,
        ffmpeg_input: String,
        stream_idx: usize,
        duration: f64,
    ) {
        let new_cancel = Arc::new(AtomicBool::new(false));
        {
            let lock = if track_num == 1 {
                &self.wf1_cancel
            } else {
                &self.wf2_cancel
            };
            if let Ok(mut guard) = lock.lock() {
                guard.store(true, Ordering::Relaxed);
                *guard = new_cancel.clone();
            }
        }
        ffmpeg::extract_waveform_background(
            ffmpeg_path,
            ffmpeg_input,
            stream_idx,
            duration,
            track_num,
            self.state.clone(),
            new_cancel,
        );
    }

    /// Starts or resumes synchronized video + dual-audio playback from current playhead.
    pub fn play(self: &Arc<Self>) -> Result<(), String> {
        let (ffmpeg_path, ffplay_path, v1_info, start_sec, t1_input, t1_idx, t2_input, t2_idx, t2_offset) = {
            let mut st = self.state.lock().unwrap();
            let Some(v1) = st.video1.clone() else {
                return Err("Load Video 1 before pressing play.".to_string());
            };
            let Some(ff) = st.ffmpeg_path.clone() else {
                return Err("ffmpeg not found.".to_string());
            };
            let start = st.playhead_sec.clamp(0.0, v1.duration_sec.max(0.0));
            st.is_playing = true;
            st.playhead_sec = start;
            let t1_in = st.track1.source.as_ref().map(|s| s.ffmpeg_input.clone());
            let t2_in = st.track2.source.as_ref().map(|s| s.ffmpeg_input.clone());
            (
                ff,
                st.ffplay_path.clone(),
                v1,
                start,
                t1_in,
                st.track1.stream_index,
                t2_in,
                st.track2.stream_index,
                st.track2.offset_sec,
            )
        };

        let play_gen = self.playback_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let gen_arc = self.playback_gen.clone();
        let state_arc = self.state.clone();
        let frame_arc = self.latest_frame.clone();
        let ctrl_video = self.clone();

        // Adaptive preview resolution scaled to the user's monitor / preview viewport (640x360..1280x720)
        let (max_w, max_h) = self.get_preview_bounds();
        let (prev_w, prev_h) = ffmpeg::preview_dimensions(v1_info.width, v1_info.height, max_w, max_h);
        let preview_fps: f64 = 24.0;

        // A/V start barrier: audio waits until video frame 0 is decoded so A/V start locked together
        let av_barrier = Arc::new((Mutex::new(false), Condvar::new()));
        let av_barrier_video = av_barrier.clone();
        let av_barrier_audio = av_barrier.clone();

        // 1. Live Video Decoder Thread
        let ff_video = ffmpeg_path.clone();
        let v1_input = v1_info.ffmpeg_input.clone();
        let v1_dur = v1_info.duration_sec;

        std::thread::spawn(move || {
            let vf = format!("scale={}:{}:flags=fast_bilinear,fps={}", prev_w, prev_h, preview_fps);
            let mut cmd = Command::new(&ff_video);
            ffmpeg::configure_command(&mut cmd);
            cmd.args([
                "-loglevel",
                "error",
                "-fflags",
                "+fastseek+nobuffer",
                "-flags",
                "low_delay",
                "-flags2",
                "fast",
                "-skip_loop_filter",
                "nokey",
                "-probesize",
                "200000",
                "-analyzeduration",
                "200000",
                "-threads",
                "4",
                "-ss",
                &format!("{:.3}", start_sec),
                "-i",
                &v1_input,
                "-an",
                "-sn",
                "-dn",
                "-vf",
                &vf,
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "pipe:1",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

            let signal_audio = |barrier: &Arc<(Mutex<bool>, Condvar)>| {
                let (lock, cvar) = &**barrier;
                if let Ok(mut ready) = lock.lock() {
                    if !*ready {
                        *ready = true;
                        cvar.notify_all();
                    }
                }
            };

            let Ok(mut child) = cmd.spawn() else {
                signal_audio(&av_barrier_video);
                return;
            };
            let Some(mut stdout) = child.stdout.take() else {
                let _ = child.kill();
                signal_audio(&av_barrier_video);
                return;
            };

            let frame_bytes = prev_w * prev_h * 4;
            let mut buf = vec![0u8; frame_bytes];
            let mut frame_idx: u64 = 0;
            let mut start_instant: Option<Instant> = None;

            loop {
                if gen_arc.load(Ordering::SeqCst) != play_gen {
                    let _ = child.kill();
                    let _ = child.wait();
                    signal_audio(&av_barrier_video);
                    return;
                }

                if stdout.read_exact(&mut buf).is_err() {
                    signal_audio(&av_barrier_video);
                    break;
                }

                // Start the master clock & release audio at the EXACT moment frame 0 arrives!
                let t0 = match start_instant {
                    Some(t) => t,
                    None => {
                        let now = Instant::now();
                        start_instant = Some(now);
                        signal_audio(&av_barrier_video);
                        now
                    }
                };

                let target_elapsed = frame_idx as f64 / preview_fps;
                let now_elapsed = t0.elapsed().as_secs_f64();
                if target_elapsed > now_elapsed {
                    let wait_ms = ((target_elapsed - now_elapsed) * 1000.0) as u64;
                    if wait_ms > 2 {
                        std::thread::sleep(Duration::from_millis(wait_ms.min(60)));
                    }
                }

                if gen_arc.load(Ordering::SeqCst) != play_gen {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }

                let cur_time = (start_sec + target_elapsed).min(v1_dur);
                if let Ok(mut lf) = frame_arc.lock() {
                    *lf = Some(VideoFrame {
                        width: prev_w,
                        height: prev_h,
                        rgba: buf.clone(),
                        timestamp_sec: cur_time,
                        generation: play_gen,
                    });
                }
                if let Ok(mut st) = state_arc.lock() {
                    if st.is_playing {
                        st.playhead_sec = cur_time;
                    }
                }
                ctrl_video.request_repaint();
                frame_idx += 1;
            }

            let _ = child.kill();
            let _ = child.wait();

            if gen_arc.load(Ordering::SeqCst) == play_gen {
                if let Ok(mut st) = state_arc.lock() {
                    st.is_playing = false;
                }
                ctrl_video.request_repaint();
            }
        });

        // 2. Real-Time Dual-Audio Mixer Thread (Track 1 + Track 2 with exact offset & live mute/vol)
        let gen_audio = self.playback_gen.clone();
        let state_audio = self.state.clone();

        std::thread::spawn(move || {
            run_dual_audio_mixer(
                &ffmpeg_path,
                ffplay_path.as_deref(),
                t1_input.as_deref(),
                t1_idx,
                t2_input.as_deref(),
                t2_idx,
                t2_offset,
                start_sec,
                play_gen,
                gen_audio,
                state_audio,
                av_barrier_audio,
            );
        });

        self.request_repaint();
        Ok(())
    }

    pub fn pause(&self) {
        self.playback_gen.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut st) = self.state.lock() {
            st.is_playing = false;
        }
        self.request_repaint();
    }

    pub fn stop(self: &Arc<Self>) {
        self.pause();
        if let Ok(mut st) = self.state.lock() {
            st.playhead_sec = 0.0;
        }
        self.request_preview_frame(0.0);
        self.request_repaint();
    }

    pub fn toggle_play(self: &Arc<Self>) -> Result<bool, String> {
        let is_playing = self.state.lock().map(|s| s.is_playing).unwrap_or(false);
        if is_playing {
            self.pause();
            Ok(false)
        } else {
            self.play()?;
            Ok(true)
        }
    }

    /// Moves the timeline playhead. If playing, seamlessly restarts playback from `time_sec`.
    /// If paused, fetches a fast keyframe preview at `time_sec`.
    pub fn seek(self: &Arc<Self>, time_sec: f64) {
        let (was_playing, clamped) = {
            let mut st = self.state.lock().unwrap();
            let max_d = st.total_duration();
            let c = time_sec.clamp(0.0, max_d);
            st.playhead_sec = c;
            (st.is_playing, c)
        };

        if was_playing {
            let _ = self.play();
        } else {
            self.request_preview_frame(clamped);
        }
        self.request_repaint();
    }

    /// Instant playhead scrub used while dragging the red playhead: moves playhead and shows
    /// a lightweight keyframe preview without restarting audio/video playback streams.
    pub fn seek_preview_only(self: &Arc<Self>, time_sec: f64) {
        let clamped = {
            let mut st = self.state.lock().unwrap();
            let max_d = st.total_duration();
            let c = time_sec.clamp(0.0, max_d);
            st.playhead_sec = c;
            c
        };
        self.request_preview_frame_mode(clamped, false);
        self.request_repaint();
    }

    /// Steps exactly `delta_frames` forward or backward (Ctrl+Right / Ctrl+Left).
    /// Pauses playback if running and decodes the exact frame.
    pub fn step_frame(self: &Arc<Self>, delta_frames: i32) {
        self.pause();
        let target = {
            let mut st = self.state.lock().unwrap();
            let fps = st
                .video1
                .as_ref()
                .map(|v| v.fps)
                .filter(|&f| f > 1.0 && f < 240.0)
                .unwrap_or(24.0);
            let max_d = st.total_duration();
            let next = (st.playhead_sec + delta_frames as f64 / fps).clamp(0.0, max_d);
            st.playhead_sec = next;
            next
        };
        self.request_preview_frame_mode(target, true);
        self.request_repaint();
    }

    /// Asynchronously decodes a lightweight 480x270 preview frame at `time_sec`, dropping stale seek requests.
    pub fn request_preview_frame(self: &Arc<Self>, time_sec: f64) {
        self.request_preview_frame_mode(time_sec, false);
    }

    pub fn request_preview_frame_mode(self: &Arc<Self>, time_sec: f64, accurate: bool) {
        let my_gen = self.seek_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let (lock, cvar) = &*self.seek_slot;
        if let Ok(mut guard) = lock.lock() {
            *guard = Some((time_sec, accurate, my_gen));
            cvar.notify_one();
        }
    }

    pub fn set_timeline_view(&self, pixels_per_sec: Option<f64>, scroll_sec: Option<f64>) {
        if let Ok(mut st) = self.state.lock() {
            if let Some(pps) = pixels_per_sec {
                st.pixels_per_sec = pps.clamp(0.02, 500.0);
            }
            if let Some(sc) = scroll_sec {
                st.scroll_sec = sc.max(0.0);
            }
        }
        self.request_repaint();
    }

    pub fn set_follow_playhead(&self, enabled: bool) {
        if let Ok(mut st) = self.state.lock() {
            st.follow_playhead = enabled;
        }
        self.request_repaint();
    }

    pub fn set_language(&self, lang: crate::state::Language) {
        if let Ok(mut st) = self.state.lock() {
            st.language = lang;
            st.track1.label = crate::state::tr(lang, "Original Audio (Video 1)", "Áudio Original (Vídeo 1)").to_string();
            st.track2.label = crate::state::tr(lang, "New Audio (Video 2)", "Novo Áudio (Vídeo 2)").to_string();
        }
        self.request_repaint();
    }

    pub fn jump_relative(self: &Arc<Self>, delta_sec: f64) -> f64 {
        let target = {
            let st = self.state.lock().unwrap();
            (st.playhead_sec + delta_sec).clamp(0.0, st.total_duration())
        };
        self.seek(target);
        target
    }

    pub fn update_track1(
        self: &Arc<Self>,
        muted: Option<bool>,
        deleted: Option<bool>,
        volume: Option<f32>,
        stream_index: Option<usize>,
    ) {
        let mut reextract: Option<(PathBuf, String, usize, f64)> = None;
        {
            let mut st = self.state.lock().unwrap();
            if let Some(m) = muted {
                st.track1.muted = m;
            }
            if let Some(d) = deleted {
                st.track1.deleted = d;
            }
            if let Some(v) = volume {
                st.track1.volume = v.clamp(0.0, 2.0);
            }
            if let Some(idx) = stream_index {
                let info_opt = st
                    .track1
                    .source
                    .as_ref()
                    .map(|src| (src.audio_streams.len(), src.ffmpeg_input.clone(), src.duration_sec));
                if let Some((num_streams, inp, dur)) = info_opt {
                    let clamped = idx.min(num_streams.saturating_sub(1));
                    if clamped != st.track1.stream_index {
                        st.track1.stream_index = clamped;
                        if let Some(ff) = st.ffmpeg_path.clone() {
                            reextract = Some((ff, inp, clamped, dur));
                        }
                    }
                }
            }
        }

        if let Some((ff, inp, idx, dur)) = reextract {
            self.start_waveform_extraction(1, ff, inp, idx, dur);
            if self.state.lock().map(|s| s.is_playing).unwrap_or(false) {
                let _ = self.play();
            }
        }
        self.request_repaint();
    }

    pub fn update_track2(
        self: &Arc<Self>,
        offset_sec: Option<f64>,
        muted: Option<bool>,
        deleted: Option<bool>,
        volume: Option<f32>,
        stream_index: Option<usize>,
    ) {
        let mut need_restart_playback = false;
        let mut reextract: Option<(PathBuf, String, usize, f64)> = None;

        {
            let mut st = self.state.lock().unwrap();
            if let Some(off) = offset_sec {
                if (off - st.track2.offset_sec).abs() > 1e-6 {
                    st.track2.offset_sec = off;
                    need_restart_playback = st.is_playing;
                }
            }
            if let Some(m) = muted {
                st.track2.muted = m;
            }
            if let Some(d) = deleted {
                st.track2.deleted = d;
            }
            if let Some(v) = volume {
                st.track2.volume = v.clamp(0.0, 2.0);
            }
            if let Some(idx) = stream_index {
                let info_opt = st
                    .track2
                    .source
                    .as_ref()
                    .map(|src| (src.audio_streams.len(), src.ffmpeg_input.clone(), src.duration_sec));
                if let Some((num_streams, inp, dur)) = info_opt {
                    let clamped = idx.min(num_streams.saturating_sub(1));
                    if clamped != st.track2.stream_index {
                        st.track2.stream_index = clamped;
                        need_restart_playback = st.is_playing;
                        if let Some(ff) = st.ffmpeg_path.clone() {
                            reextract = Some((ff, inp, clamped, dur));
                        }
                    }
                }
            }
        }

        if let Some((ff, inp, idx, dur)) = reextract {
            self.start_waveform_extraction(2, ff, inp, idx, dur);
        }
        if need_restart_playback {
            let _ = self.play();
        }
        self.request_repaint();
    }

    pub fn nudge_track2(self: &Arc<Self>, delta_sec: f64) -> f64 {
        let new_offset = {
            let st = self.state.lock().unwrap();
            st.track2.offset_sec + delta_sec
        };
        self.update_track2(Some(new_offset), None, None, None, None);
        new_offset
    }

    pub fn set_output_path(&self, path: String) {
        if let Ok(mut st) = self.state.lock() {
            st.export.output_path = path;
        }
        self.request_repaint();
    }

    /// Starts lossless remuxing (`-c copy`, ZERO video rendering).
    pub fn start_export(
        self: &Arc<Self>,
        override_output_path: Option<String>,
        copy_subtitles: Option<bool>,
    ) -> Result<String, String> {
        let (ffmpeg_path, args, total_dur, out_path) = {
            let mut st = self.state.lock().unwrap();
            if st.export.status == ExportStatus::Running {
                return Err("An export is already running.".to_string());
            }
            if let Some(p) = override_output_path {
                if !p.trim().is_empty() {
                    st.export.output_path = p;
                }
            }
            if let Some(cs) = copy_subtitles {
                st.export.copy_subtitles = cs;
            }
            if st.export.output_path.trim().is_empty() {
                if let Some(v1) = &st.video1 {
                    st.export.output_path = ProjectState::default_output_path_for(&v1.path);
                } else {
                    return Err("Set the output path before exporting.".to_string());
                }
            }
            let ff = st
                .ffmpeg_path
                .clone()
                .ok_or_else(|| "ffmpeg not found.".to_string())?;
            let out = st.export.output_path.clone();
            let args = ffmpeg::build_remux_args(&st, &out)?;
            let cmd_preview = format!("ffmpeg {}", args.join(" "));
            let dur = st.video1.as_ref().map(|v| v.duration_sec).unwrap_or(1.0);

            st.export.status = ExportStatus::Running;
            st.export.progress = 0.0;
            st.export.out_time_sec = 0.0;
            st.export.speed = "...".to_string();
            st.export.command_preview = cmd_preview.clone();
            st.export.message = "Remuxing without re-encoding (direct stream copy)...".to_string();
            st.status_message = st.export.message.clone();

            (ff, args, dur, out)
        };

        let child = match ffmpeg::spawn_remux_process(&ffmpeg_path, &args) {
            Ok(c) => c,
            Err(e) => {
                if let Ok(mut st) = self.state.lock() {
                    st.export.status = ExportStatus::Error;
                    st.export.message = e.clone();
                    st.status_message = e.clone();
                }
                self.request_repaint();
                return Err(e);
            }
        };

        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut guard) = self.export_cancel.lock() {
            *guard = cancel.clone();
        }

        let state_arc = self.state.clone();
        let ctrl = self.clone();
        std::thread::spawn(move || {
            ffmpeg::monitor_remux_progress(child, total_dur, state_arc, cancel);
            ctrl.request_repaint();
        });

        self.request_repaint();
        Ok(out_path)
    }

    pub fn cancel_export(&self) {
        if let Ok(guard) = self.export_cancel.lock() {
            guard.store(true, Ordering::Relaxed);
        }
        self.request_repaint();
    }

    /// Cross-language dubbing Auto-Sync (2-stage Music & Effects algorithm):
    ///
    /// - **Stage 1 (Coarse, ±max_shift_sec at 50ms)**: Combines log-compressed energy +
    ///   positive onset flux across multiple windows of the movie (skipping studio intros on
    ///   long films) so dialogue in different languages doesn't confuse the alignment, while
    ///   shared explosions, music hits, SFX, and silence gaps lock together.
    /// - **Stage 2 (Fine, ±1.5s at 5ms precision)**: Extracts a 60s bass/SFX-isolated
    ///   band (`highpass=35Hz, lowpass=220Hz` — stripping out human vocal formants!) from
    ///   the most active scene and refines the offset to 5ms accuracy.
    pub fn suggest_auto_sync(&self, max_shift_sec: f64) -> Result<(f64, f64), String> {
        let (env1, env2, pps, ff_path, t1_in, t1_idx, t2_in, t2_idx, dur1) = {
            let mut st = self.state.lock().unwrap();
            if st.track1.waveform.peaks.len() < 40 || st.track2.waveform.peaks.len() < 40 {
                return Err(
                    "Wait for both waveforms to finish loading before using Auto-Sync."
                        .to_string(),
                );
            }
            st.status_message =
                "Auto-Sync: analyzing sound effects, explosions and bass...".to_string();
            let pps = st.track1.waveform.peaks_per_sec.max(1.0) as f64;
            let e1: Vec<f64> = st
                .track1
                .waveform
                .peaks
                .iter()
                .map(|(mn, mx)| (mx - mn) as f64)
                .collect();
            let e2: Vec<f64> = st
                .track2
                .waveform
                .peaks
                .iter()
                .map(|(mn, mx)| (mx - mn) as f64)
                .collect();
            let ff = st.ffmpeg_path.clone();
            let i1 = st.track1.source.as_ref().map(|s| s.ffmpeg_input.clone());
            let i2 = st.track2.source.as_ref().map(|s| s.ffmpeg_input.clone());
            let d1 = st.track1.source.as_ref().map(|s| s.duration_sec).unwrap_or(0.0);
            (
                e1,
                e2,
                pps,
                ff,
                i1,
                st.track1.stream_index,
                i2,
                st.track2.stream_index,
                d1,
            )
        };
        self.request_repaint();

        // Stage 1: Coarse search (±max_shift_sec at 20Hz / 50ms) using BASS/SFX-isolated M&E band (35..220Hz)
        // so loud dialogue in different languages NEVER confuses the coarse alignment!
        let mut coarse_offset_sec = 0.0f64;
        let mut best_score = f64::NEG_INFINITY;

        let mut used_me_stage1 = false;
        if let (Some(ff), Some(in1), Some(in2)) = (ff_path.as_ref(), t1_in.as_deref(), t2_in.as_deref()) {
            let max_shift = max_shift_sec.abs().min(dur1 * 0.45).max(1.0);
            let coarse_pps = 20.0f64; // 50ms bins

            // Pick up to 3 windows of 180s spread across the movie (skipping 45s studio intro on films > 10min)
            let win_dur = dur1.min(180.0).max(4.0);
            let win_starts: Vec<f64> = if dur1 <= 220.0 {
                vec![0.0]
            } else {
                let intro_skip = if dur1 > 600.0 { 45.0 } else { 0.0 };
                let usable = (dur1 - intro_skip - win_dur).max(1.0);
                vec![
                    intro_skip + usable * 0.05,
                    intro_skip + usable * 0.40,
                    intro_skip + usable * 0.75,
                ]
            };

            let max_lag = (max_shift * coarse_pps).round() as isize;
            let lag_count = (2 * max_lag + 1) as usize;
            let mut combined_scores = vec![0.0f64; lag_count];
            let mut valid_windows = 0usize;

            for &ws in &win_starts {
                let t2_start = (ws - max_shift).max(0.0);
                let pre_pad = ws - t2_start;
                let t2_dur = win_dur + pre_pad + max_shift;

                if let (Ok(b1), Ok(b2)) = (
                    extract_me_bass_envelope(ff, in1, t1_idx, ws, win_dur, 20),
                    extract_me_bass_envelope(ff, in2, t2_idx, t2_start, t2_dur, 20),
                ) {
                    if b1.len() >= 40 && b2.len() >= 40 {
                        let fb1 = build_sfx_feature(&b1);
                        let fb2 = build_sfx_feature(&b2);
                        let zero_shift = (pre_pad * coarse_pps).round() as isize;

                        let mut win_best = 0.0f64;
                        let mut local = vec![0.0f64; lag_count];
                        for (idx, lag) in (-max_lag..=max_lag).enumerate() {
                            // Positive lag => Track 2 shifted right => earlier index in fb2
                            let base_j = zero_shift - lag;
                            let sc = corr_slice_shifted(&fb1, &fb2, base_j);
                            local[idx] = sc;
                            if sc > win_best {
                                win_best = sc;
                            }
                        }
                        if win_best > 0.05 {
                            for (c, s) in combined_scores.iter_mut().zip(local.iter()) {
                                *c += *s;
                            }
                            valid_windows += 1;
                        }
                    }
                }
            }

            if valid_windows > 0 {
                used_me_stage1 = true;
                let mut best_lag = 0isize;
                let denom_w = valid_windows as f64;
                for (idx, &sum_s) in combined_scores.iter().enumerate() {
                    let avg_s = sum_s / denom_w;
                    if avg_s > best_score {
                        best_score = avg_s;
                        best_lag = idx as isize - max_lag;
                    }
                }
                coarse_offset_sec = best_lag as f64 / coarse_pps;
            }
        }

        // Fallback Stage 1 on cached full-band waveforms if M&E extraction produced silence
        if !used_me_stage1 {
            let f1 = build_sfx_feature(&env1);
            let f2 = build_sfx_feature(&env2);
            let common_len = f1.len().min(f2.len());
            let max_lag = ((max_shift_sec.abs() * pps).round() as isize)
                .min((common_len as isize / 2).max(1));
            let mut best_lag = 0isize;
            for lag in -max_lag..=max_lag {
                let sc = corr_window(&f1[..common_len], &f2, 0, lag);
                if sc > best_score {
                    best_score = sc;
                    best_lag = lag;
                }
            }
            coarse_offset_sec = best_lag as f64 / pps;
        }

        // Stage 2: High-precision 5ms M&E Bass/SFX refinement (35Hz..220Hz, ±1.5s at 200Hz!)
        if let (Some(ff), Some(in1), Some(in2)) = (ff_path, t1_in, t2_in) {
            let seg_dur = dur1.min(60.0).max(4.0);
            let seg_start = find_most_active_segment(&env1, pps, seg_dur, coarse_offset_sec);

            let t2_ideal_start = seg_start - coarse_offset_sec;
            let margin = 1.8f64;
            let t2_extract_start = (t2_ideal_start - margin).max(0.0);
            let actual_pre_margin = t2_ideal_start - t2_extract_start;
            let t2_extract_dur = seg_dur + actual_pre_margin.max(0.0) + margin;

            if let (Ok(bass1), Ok(bass2)) = (
                extract_me_bass_envelope(&ff, &in1, t1_idx, seg_start, seg_dur, 200),
                extract_me_bass_envelope(&ff, &in2, t2_idx, t2_extract_start, t2_extract_dur, 200),
            ) {
                if bass1.len() >= 100 && bass2.len() >= 100 {
                    let fb1 = build_sfx_feature(&bass1);
                    let fb2 = build_sfx_feature(&bass2);
                    let fine_pps = 200.0f64; // 5ms per bin
                    let expected_shift_bins = (actual_pre_margin * fine_pps).round() as isize;
                    let search_radius = (1.5 * fine_pps).round() as isize; // ±1.5s

                    let mut fine_best_delta = 0isize;
                    let mut fine_best_score = f64::NEG_INFINITY;

                    for delta in -search_radius..=search_radius {
                        let base_j = expected_shift_bins - delta;
                        let score = corr_slice_shifted(&fb1, &fb2, base_j);
                        if score > fine_best_score {
                            fine_best_score = score;
                            fine_best_delta = delta;
                        }
                    }

                    if fine_best_score > 0.12 {
                        let refined_offset = coarse_offset_sec + (fine_best_delta as f64 / fine_pps);
                        return Ok((refined_offset, fine_best_score.clamp(-1.0, 1.0)));
                    }
                }
            }
        }

        Ok((coarse_offset_sec, best_score.clamp(-1.0, 1.0)))
    }
}

/// Converts a raw amplitude envelope into a zero-mean hybrid feature combining
/// log-compressed energy and positive onset flux (transients: explosions, hits, cuts).
fn build_sfx_feature(env: &[f64]) -> Vec<f64> {
    if env.is_empty() {
        return Vec::new();
    }
    let mut feat = Vec::with_capacity(env.len());
    let mut prev_log = (1.0 + 8.0 * env[0].max(0.0)).ln();
    for &v in env {
        let log_e = (1.0 + 8.0 * v.max(0.0)).ln();
        let onset = (log_e - prev_log).max(0.0);
        prev_log = log_e;
        feat.push(0.45 * log_e + 0.55 * onset * 2.5);
    }
    let mean = feat.iter().sum::<f64>() / feat.len() as f64;
    for x in &mut feat {
        *x -= mean;
    }
    feat
}

/// Normalized cross-correlation of `seg1` (starting at `ws` in Track 1) against `f2`
/// with Track 2 shifted by `lag` bins (`f1[i]` aligns with `f2[i - lag]`).
fn corr_window(seg1: &[f64], f2: &[f64], ws: isize, lag: isize) -> f64 {
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    let mut count = 0usize;
    let len2 = f2.len() as isize;

    for (k, &va) in seg1.iter().enumerate() {
        let j = ws + k as isize - lag;
        if j >= 0 && j < len2 {
            let vb = f2[j as usize];
            dot += va * vb;
            na += va * va;
            nb += vb * vb;
            count += 1;
        }
    }
    if count < 40 {
        return -1.0;
    }
    let denom = (na * nb).sqrt();
    if denom > 1e-9 {
        dot / denom
    } else {
        0.0
    }
}

fn corr_slice_shifted(a: &[f64], b: &[f64], b_start: isize) -> f64 {
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    let mut count = 0usize;
    let len_b = b.len() as isize;

    for (i, &va) in a.iter().enumerate() {
        let j = b_start + i as isize;
        if j >= 0 && j < len_b {
            let vb = b[j as usize];
            dot += va * vb;
            na += va * va;
            nb += vb * vb;
            count += 1;
        }
    }
    if count < 30 {
        return -1.0;
    }
    let denom = (na * nb).sqrt();
    if denom > 1e-9 {
        dot / denom
    } else {
        0.0
    }
}

/// Finds a `seg_dur`-second window in Track 1 with high dynamic activity (explosions/music/SFX)
/// where both Track 1 and Track 2 overlap cleanly.
fn find_most_active_segment(env1: &[f64], pps: f64, seg_dur: f64, coarse_offset: f64) -> f64 {
    let total_sec = env1.len() as f64 / pps;
    if total_sec <= seg_dur + 5.0 {
        return coarse_offset.max(0.0).min((total_sec - seg_dur).max(0.0));
    }

    let min_start = coarse_offset.max(0.0).max(if total_sec > 300.0 { 45.0 } else { 0.0 });
    let max_start = (total_sec - seg_dur - 2.0).max(min_start);
    let step = ((max_start - min_start) / 8.0).max(10.0);

    let mut best_start = min_start;
    let mut best_energy = -1.0f64;
    let win_bins = (seg_dur * pps) as usize;

    let mut t = min_start;
    while t <= max_start {
        let i0 = (t * pps) as usize;
        let i1 = (i0 + win_bins).min(env1.len());
        if i1 > i0 + 20 {
            let mut sum_flux = 0.0f64;
            for w in env1[i0..i1].windows(2) {
                sum_flux += (w[1] - w[0]).abs();
            }
            if sum_flux > best_energy {
                best_energy = sum_flux;
                best_start = t;
            }
        }
        t += step;
    }
    best_start
}

/// Extracts a `bins_per_sec` RMS envelope of the bass/SFX band (`35Hz..200Hz`, 4th-order steep lowpass)
/// using FFmpeg — strongly rejecting speech/dialogue so dubbed tracks align on explosions & music!
fn extract_me_bass_envelope(
    ffmpeg_path: &Path,
    input: &str,
    stream_idx: usize,
    start_sec: f64,
    dur_sec: f64,
    bins_per_sec: usize,
) -> Result<Vec<f64>, String> {
    const SR: usize = 2000;
    let bps = bins_per_sec.clamp(10, 500);
    let samples_per_bin = (SR / bps).max(1);

    let mut cmd = Command::new(ffmpeg_path);
    ffmpeg::configure_command(&mut cmd);
    cmd.args([
        "-loglevel",
        "error",
        "-vn",
        "-sn",
        "-dn",
        "-ss",
        &format!("{:.3}", start_sec.max(0.0)),
        "-t",
        &format!("{:.3}", dur_sec.max(1.0)),
        "-i",
        input,
        "-map",
        &format!("0:a:{}", stream_idx),
        "-af",
        "highpass=f=35,lowpass=f=200,lowpass=f=200",
        "-ac",
        "1",
        "-ar",
        &SR.to_string(),
        "-f",
        "s16le",
        "pipe:1",
    ])
    .stdout(Stdio::piped())
    .stderr(Stdio::null());

    let output = cmd
        .output()
        .map_err(|e| format!("Failed to extract M&E band: {}", e))?;

    let mut env = Vec::with_capacity(output.stdout.len() / (samples_per_bin * 2) + 1);
    for chunk in output.stdout.chunks_exact(samples_per_bin * 2) {
        let mut sum_sq = 0.0f64;
        for b in chunk.chunks_exact(2) {
            let s = i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0;
            sum_sq += s * s;
        }
        env.push((sum_sq / samples_per_bin as f64).sqrt());
    }
    Ok(env)
}

/// Spawns a portable raw PCM audio output sink (s16le, 48000Hz, stereo).
/// Linux: prefers `pw-play`, then `paplay`, then `ffplay`, then `aplay`.
/// Windows: uses `ffplay` (bundled with portable FFmpeg).
fn spawn_audio_sink(ffplay: Option<&Path>) -> Option<Child> {
    #[cfg(not(windows))]
    {
        if let Some(pa) = ffmpeg::find_binary("paplay") {
            let mut cmd = Command::new(pa);
            cmd.args([
                "--raw",
                "--rate=48000",
                "--channels=2",
                "--format=s16le",
                "--latency-msec=30",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
            if let Ok(c) = cmd.spawn() {
                return Some(c);
            }
        }
        if let Some(pw) = ffmpeg::find_binary("pw-play") {
            let mut cmd = Command::new(pw);
            cmd.args([
                "--raw",
                "--rate",
                "48000",
                "--channels",
                "2",
                "--format",
                "s16",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
            if let Ok(c) = cmd.spawn() {
                return Some(c);
            }
        }
    }

    if let Some(ffp) = ffplay {
        let mut cmd = Command::new(ffp);
        ffmpeg::configure_command(&mut cmd);
        cmd.args([
            "-f",
            "s16le",
            "-ar",
            "48000",
            "-ac",
            "2",
            "-nodisp",
            "-probesize",
            "32",
            "-analyzeduration",
            "0",
            "-fflags",
            "nobuffer",
            "-flags",
            "low_delay",
            "-loglevel",
            "quiet",
            "-i",
            "pipe:0",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        if let Ok(c) = cmd.spawn() {
            return Some(c);
        }
    }

    #[cfg(not(windows))]
    {
        if let Some(ap) = ffmpeg::find_binary("aplay") {
            let mut cmd = Command::new(ap);
            cmd.args(["-q", "-f", "S16_LE", "-r", "48000", "-c", "2"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Ok(c) = cmd.spawn() {
                return Some(c);
            }
        }
    }

    None
}

fn spawn_audio_decoder(
    ffmpeg_path: &Path,
    input: &str,
    stream_idx: usize,
    seek_sec: f64,
) -> Option<Child> {
    let mut cmd = Command::new(ffmpeg_path);
    ffmpeg::configure_command(&mut cmd);
    cmd.args([
        "-loglevel",
        "error",
        "-probesize",
        "200000",
        "-analyzeduration",
        "200000",
        "-vn",
        "-sn",
        "-dn",
        "-ss",
        &format!("{:.4}", seek_sec.max(0.0)),
        "-i",
        input,
        "-map",
        &format!("0:a:{}", stream_idx),
        "-f",
        "s16le",
        "-ac",
        "2",
        "-ar",
        "48000",
        "pipe:1",
    ])
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    cmd.spawn().ok()
}

#[allow(clippy::too_many_arguments)]
fn run_dual_audio_mixer(
    ffmpeg_path: &Path,
    ffplay_path: Option<&Path>,
    t1_input: Option<&str>,
    t1_idx: usize,
    t2_input: Option<&str>,
    t2_idx: usize,
    t2_offset: f64,
    start_sec: f64,
    play_gen: u64,
    gen_arc: Arc<AtomicU64>,
    state_arc: Arc<Mutex<ProjectState>>,
    av_barrier: Arc<(Mutex<bool>, Condvar)>,
) {
    // Spawn audio decoders immediately so they seek in parallel with video frame 0
    let mut dec1 = t1_input.and_then(|inp| spawn_audio_decoder(ffmpeg_path, inp, t1_idx, start_sec));
    let mut dec1_out = dec1.as_mut().and_then(|c| c.stdout.take());

    let t2_rel = start_sec - t2_offset;
    let mut t2_silence_samples: usize = if t2_rel < 0.0 {
        ((-t2_rel) * 48000.0).round() as usize * 2
    } else {
        0
    };
    let mut dec2 = t2_input.and_then(|inp| {
        spawn_audio_decoder(ffmpeg_path, inp, t2_idx, t2_rel.max(0.0))
    });
    let mut dec2_out = dec2.as_mut().and_then(|c| c.stdout.take());

    // Wait for video frame 0 to be ready (max 1500ms safety timeout) so A/V start in sync!
    {
        let (lock, cvar) = &*av_barrier;
        if let Ok(guard) = lock.lock() {
            if !*guard {
                let _ = cvar.wait_timeout(guard, Duration::from_millis(1500));
            }
        }
    }

    if gen_arc.load(Ordering::SeqCst) != play_gen {
        if let Some(mut c) = dec1 {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(mut c) = dec2 {
            let _ = c.kill();
            let _ = c.wait();
        }
        return;
    }

    let Some(mut sink) = spawn_audio_sink(ffplay_path) else {
        if let Some(mut c) = dec1 {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(mut c) = dec2 {
            let _ = c.kill();
            let _ = c.wait();
        }
        return;
    };
    let Some(mut sink_in) = sink.stdin.take() else {
        let _ = sink.kill();
        return;
    };

    const CHUNK_FRAMES: usize = 1024; // ~21.33ms
    const CHUNK_SAMPLES: usize = CHUNK_FRAMES * 2;
    const CHUNK_BYTES: usize = CHUNK_SAMPLES * 2;

    let mut buf1 = vec![0u8; CHUNK_BYTES];
    let mut buf2 = vec![0u8; CHUNK_BYTES];
    let mut out_buf = vec![0u8; CHUNK_BYTES];
    let mix_start = Instant::now();
    let mut chunks_written: u64 = 0;

    loop {
        if gen_arc.load(Ordering::SeqCst) != play_gen {
            break;
        }

        // Real-time pacing: keep at most ~45ms buffered in the OS pipe so Mute/Volume reacts in <50ms!
        let written_sec = chunks_written as f64 * (CHUNK_FRAMES as f64 / 48000.0);
        let elapsed_sec = mix_start.elapsed().as_secs_f64();
        if written_sec > elapsed_sec + 0.045 {
            let sleep_ms = ((written_sec - elapsed_sec - 0.030) * 1000.0) as u64;
            if sleep_ms > 1 {
                std::thread::sleep(Duration::from_millis(sleep_ms.min(25)));
            }
            if gen_arc.load(Ordering::SeqCst) != play_gen {
                break;
            }
        }
        chunks_written += 1;

        let (g1, g2) = if let Ok(st) = state_arc.lock() {
            let v1 = if st.track1.is_audible() { st.track1.volume } else { 0.0 };
            let v2 = if st.track2.is_audible() { st.track2.volume } else { 0.0 };
            (v1, v2)
        } else {
            (0.0, 0.0)
        };

        let mut got_any = false;

        // Read Track 1 chunk
        let has1 = if let Some(r1) = dec1_out.as_mut() {
            if read_full_or_zero(r1, &mut buf1) {
                got_any = true;
                true
            } else {
                dec1_out = None;
                false
            }
        } else {
            false
        };

        // Read Track 2 chunk (respecting positive offset leading silence)
        let has2 = if t2_silence_samples >= CHUNK_SAMPLES {
            t2_silence_samples -= CHUNK_SAMPLES;
            buf2.fill(0);
            got_any = true;
            true
        } else if t2_silence_samples > 0 {
            let sil_bytes = t2_silence_samples * 2;
            buf2[..sil_bytes].fill(0);
            t2_silence_samples = 0;
            if let Some(r2) = dec2_out.as_mut() {
                let _ = read_full_or_zero(r2, &mut buf2[sil_bytes..]);
            }
            got_any = true;
            true
        } else if let Some(r2) = dec2_out.as_mut() {
            if read_full_or_zero(r2, &mut buf2) {
                got_any = true;
                true
            } else {
                dec2_out = None;
                false
            }
        } else {
            false
        };

        if !got_any {
            break;
        }

        // Mix Track 1 + Track 2 in real time
        for i in 0..CHUNK_SAMPLES {
            let b_idx = i * 2;
            let s1 = if has1 {
                i16::from_le_bytes([buf1[b_idx], buf1[b_idx + 1]]) as f32 / 32768.0
            } else {
                0.0
            };
            let s2 = if has2 {
                i16::from_le_bytes([buf2[b_idx], buf2[b_idx + 1]]) as f32 / 32768.0
            } else {
                0.0
            };
            let mixed = (s1 * g1 + s2 * g2).clamp(-1.0, 1.0);
            let out_i16 = (mixed * 32767.0) as i16;
            let bytes = out_i16.to_le_bytes();
            out_buf[b_idx] = bytes[0];
            out_buf[b_idx + 1] = bytes[1];
        }

        if sink_in.write_all(&out_buf).is_err() {
            break;
        }
    }

    drop(sink_in);
    let _ = sink.kill();
    let _ = sink.wait();
    if let Some(mut c) = dec1 {
        let _ = c.kill();
        let _ = c.wait();
    }
    if let Some(mut c) = dec2 {
        let _ = c.kill();
        let _ = c.wait();
    }
}

fn read_full_or_zero<R: Read>(reader: &mut R, buf: &mut [u8]) -> bool {
    let mut offset = 0;
    while offset < buf.len() {
        match reader.read(&mut buf[offset..]) {
            Ok(0) => {
                if offset == 0 {
                    return false;
                }
                buf[offset..].fill(0);
                return true;
            }
            Ok(n) => offset += n,
            Err(_) => {
                if offset == 0 {
                    return false;
                }
                buf[offset..].fill(0);
                return true;
            }
        }
    }
    true
}
