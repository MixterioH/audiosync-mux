use crate::state::{AudioStreamInfo, MediaInfo, ProjectState};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// Applies platform-specific flags so Windows does not flash console windows
/// when spawning ffmpeg/ffprobe/ffplay in the background.
pub fn configure_command(cmd: &mut Command) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// Portable binary lookup:
/// 1. Environment variable (`FFMPEG_PATH` / `FFPROBE_PATH` / `FFPLAY_PATH`)
/// 2. Same folder as executable (`./ffmpeg(.exe)`, `./bin/ffmpeg(.exe)`)
/// 3. System `PATH`
pub fn find_binary(name: &str) -> Option<PathBuf> {
    let env_key = format!("{}_PATH", name.to_uppercase());
    if let Ok(val) = std::env::var(&env_key) {
        let p = PathBuf::from(val);
        if p.is_file() {
            return Some(p);
        }
    }

    let exe_name = if cfg!(windows) {
        format!("{}.exe", name)
    } else {
        name.to_string()
    };

    if let Ok(cur_exe) = std::env::current_exe() {
        if let Some(dir) = cur_exe.parent() {
            let candidates = [
                dir.join(&exe_name),
                dir.join("bin").join(&exe_name),
                dir.join("ffmpeg").join(&exe_name),
            ];
            for c in candidates {
                if c.is_file() {
                    return Some(c);
                }
            }
        }
    }

    // Search PATH
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(&exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

/// Lightweight pure-Rust ISO 9660 file entry for zero-mount, zero-extract ISO media reading.
#[derive(Debug, Clone)]
struct IsoFileEntry {
    path: String,
    extent_lba: u64,
    size: u64,
}

/// Scans an ISO 9660 image (sector size 2048) to locate embedded media files
/// (`.mkv`, `.mp4`, `.m2ts`, `.vob`, `.avi`, `.mov`, `.ts`, `.mpg`).
fn scan_iso9660_media(iso_path: &Path) -> Vec<IsoFileEntry> {
    let mut file = match File::open(iso_path) {
        Ok(f) => f,
        Err(_) => return Vec::new(),
    };

    // Primary Volume Descriptor is at sector 16 (byte offset 32768)
    let mut pvd = [0u8; 2048];
    if file.seek(SeekFrom::Start(16 * 2048)).is_err() || file.read_exact(&mut pvd).is_err() {
        return Vec::new();
    }

    // Verify ISO 9660 signature: type 1 + "CD001"
    if pvd[0] != 1 || &pvd[1..6] != b"CD001" {
        return Vec::new();
    }

    // Root directory record starts at byte 156 of PVD
    let root_rec = &pvd[156..190];
    let root_lba = u32::from_le_bytes([root_rec[2], root_rec[3], root_rec[4], root_rec[5]]) as u64;
    let root_size =
        u32::from_le_bytes([root_rec[10], root_rec[11], root_rec[12], root_rec[13]]) as u64;

    let mut results = Vec::new();
    let mut stack = vec![("".to_string(), root_lba, root_size, 0usize)];

    while let Some((prefix, dir_lba, dir_size, depth)) = stack.pop() {
        if depth > 6 || dir_size == 0 || dir_size > 16 * 1024 * 1024 {
            continue;
        }
        let mut buf = vec![0u8; dir_size as usize];
        if file.seek(SeekFrom::Start(dir_lba * 2048)).is_err() || file.read_exact(&mut buf).is_err()
        {
            continue;
        }

        let mut pos = 0usize;
        while pos < buf.len() {
            let rec_len = buf[pos] as usize;
            if rec_len == 0 {
                // Skip to next 2048-byte sector boundary
                let next_sector = ((pos / 2048) + 1) * 2048;
                if next_sector <= pos || next_sector >= buf.len() {
                    break;
                }
                pos = next_sector;
                continue;
            }
            if pos + rec_len > buf.len() || rec_len < 34 {
                break;
            }

            let rec = &buf[pos..pos + rec_len];
            let lba = u32::from_le_bytes([rec[2], rec[3], rec[4], rec[5]]) as u64;
            let size = u32::from_le_bytes([rec[10], rec[11], rec[12], rec[13]]) as u64;
            let flags = rec[25];
            let name_len = rec[32] as usize;

            if 33 + name_len <= rec_len {
                let raw_name = &rec[33..33 + name_len];
                // Skip "." (0x00) and ".." (0x01)
                if !(name_len == 1 && (raw_name[0] == 0 || raw_name[0] == 1)) {
                    let name_str = String::from_utf8_lossy(raw_name);
                    let clean_name = name_str.split(';').next().unwrap_or(&name_str).to_string();
                    let full_path = if prefix.is_empty() {
                        clean_name.clone()
                    } else {
                        format!("{}/{}", prefix, clean_name)
                    };

                    let is_dir = (flags & 0x02) != 0;
                    if is_dir {
                        stack.push((full_path, lba, size, depth + 1));
                    } else {
                        let lower = clean_name.to_lowercase();
                        let is_media = [
                            ".mkv", ".mp4", ".m2ts", ".mts", ".m2t", ".vob", ".avi", ".mov",
                            ".ts", ".mpg", ".mpeg", ".m4v", ".webm", ".flv", ".wmv", ".asf",
                            ".ogv", ".mxf", ".3gp", ".divx", ".rmvb", ".flac", ".ac3", ".eac3",
                            ".dts", ".thd", ".wav", ".aac", ".mp3", ".opus", ".ogg",
                        ]
                        .iter()
                        .any(|ext| lower.ends_with(ext));
                        if is_media && size > 1024 * 1024 {
                            results.push(IsoFileEntry {
                                path: full_path,
                                extent_lba: lba,
                                size,
                            });
                        }
                    }
                }
            }

            pos += rec_len;
        }
    }

    // Sort descending by size so the main movie feature comes first
    results.sort_by(|a, b| b.size.cmp(&a.size));
    results
}

fn format_subfile_uri(start: u64, end: u64, path: &str) -> String {
    // Normalize backslashes on Windows so FFmpeg's subfile protocol parses drive paths cleanly.
    let norm = path.replace('\\', "/");
    format!("subfile,,start,{},end,{},,:{}", start, end, norm)
}

/// Resolves an input path. For `.iso`/`.img` files, attempts:
/// 1. ISO 9660 embedded media detection using FFmpeg's built-in `subfile` protocol (zero extraction!)
/// 2. `bluray:<path>` if it's a Blu-ray ISO
/// 3. Direct path fallback (works for raw MPEG-PS / DVD ISOs in FFmpeg)
fn resolve_input_candidates(path: &str) -> Vec<(String, Option<String>)> {
    let lower = path.to_lowercase();
    if !lower.ends_with(".iso") && !lower.ends_with(".img") {
        return vec![(path.to_string(), None)];
    }

    let mut candidates = Vec::new();
    let p = Path::new(path);
    let entries = scan_iso9660_media(p);

    // Check if it's a DVD-Video ISO with sequential VTS_XX_1.VOB, VTS_XX_2.VOB...
    let vobs: Vec<&IsoFileEntry> = entries
        .iter()
        .filter(|e| {
            let up = e.path.to_uppercase();
            up.contains("VTS_") && up.ends_with(".VOB") && !up.ends_with("_0.VOB")
        })
        .collect();

    if !vobs.is_empty() {
        // Group by title set prefix (e.g. VIDEO_TS/VTS_01_) and pick the largest title set
        let largest_vob = vobs[0];
        let title_prefix = largest_vob
            .path
            .rsplit_once('_')
            .map(|(pref, _)| pref.to_uppercase())
            .unwrap_or_default();

        let mut title_parts: Vec<&IsoFileEntry> = vobs
            .into_iter()
            .filter(|e| e.path.to_uppercase().starts_with(&title_prefix))
            .collect();
        title_parts.sort_by(|a, b| a.path.cmp(&b.path));

        if title_parts.len() == 1 {
            let e = title_parts[0];
            let start = e.extent_lba * 2048;
            let end = start + e.size;
            let uri = format_subfile_uri(start, end, path);
            candidates.push((uri, Some(format!("ISO DVD stream: {}", e.path))));
        } else if title_parts.len() > 1 {
            // Check if VOB parts are contiguous on disk (very common in DVD ISOs)
            let first = title_parts[0];
            let mut total_size = first.size;
            let mut contiguous = true;
            for w in title_parts.windows(2) {
                let expected_next = w[0].extent_lba + (w[0].size + 2047) / 2048;
                if w[1].extent_lba == expected_next {
                    total_size += w[1].size;
                } else {
                    contiguous = false;
                    break;
                }
            }
            if contiguous {
                let start = first.extent_lba * 2048;
                let end = start + total_size;
                let uri = format_subfile_uri(start, end, path);
                candidates.push((
                    uri,
                    Some(format!(
                        "ISO DVD ({} contiguous VOBs: {}..)",
                        title_parts.len(),
                        first.path
                    )),
                ));
            } else {
                let e = largest_vob;
                let start = e.extent_lba * 2048;
                let end = start + e.size;
                let uri = format_subfile_uri(start, end, path);
                candidates.push((uri, Some(format!("ISO DVD largest VOB: {}", e.path))));
            }
        }
    } else if let Some(largest) = entries.first() {
        let start = largest.extent_lba * 2048;
        let end = start + largest.size;
        let uri = format_subfile_uri(start, end, path);
        candidates.push((
            uri,
            Some(format!(
                "ISO inner media: {} ({:.1} MB)",
                largest.path,
                largest.size as f64 / (1024.0 * 1024.0)
            )),
        ));
    }

    // Also try bluray protocol and direct path as fallbacks
    candidates.push((
        format!("bluray:{}", path),
        Some("ISO via bluray protocol".to_string()),
    ));
    candidates.push((
        path.to_string(),
        Some("ISO direct FFmpeg read".to_string()),
    ));

    candidates
}

/// Probes a media file (MP4, MKV, AVI, MOV, ISO, AC3, AAC, WAV, etc.) using `ffprobe`.
pub fn probe_media(ffprobe: &Path, path: &str) -> Result<MediaInfo, String> {
    if !Path::new(path).exists() {
        return Err(format!("File not found: {}", path));
    }

    let is_iso = path.to_lowercase().ends_with(".iso");
    let candidates = resolve_input_candidates(path);
    let mut last_err = String::from("Unknown failure while probing media.");

    for (ffmpeg_input, iso_note) in candidates {
        let mut cmd = Command::new(ffprobe);
        configure_command(&mut cmd);
        cmd.args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            &ffmpeg_input,
        ]);

        let output = match cmd.output() {
            Ok(o) => o,
            Err(e) => return Err(format!("Error running ffprobe: {}", e)),
        };

        if !output.status.success() {
            last_err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            continue;
        }

        let json: serde_json::Value = match serde_json::from_slice(&output.stdout) {
            Ok(v) => v,
            Err(e) => {
                last_err = format!("Invalid ffprobe JSON: {}", e);
                continue;
            }
        };

        let format = &json["format"];
        let format_name = format["format_name"]
            .as_str()
            .unwrap_or("unknown")
            .to_string();
        let mut duration_sec = format["duration"]
            .as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);

        let mut width = 0u32;
        let mut height = 0u32;
        let mut fps = 24.0f64;
        let mut video_codec: Option<String> = None;
        let mut audio_streams = Vec::new();
        let mut subtitle_count = 0usize;
        let mut audio_idx = 0usize;

        if let Some(streams) = json["streams"].as_array() {
            for s in streams {
                let codec_type = s["codec_type"].as_str().unwrap_or("");
                let s_dur = s["duration"]
                    .as_str()
                    .and_then(|d| d.parse::<f64>().ok())
                    .unwrap_or(0.0);
                if s_dur > duration_sec {
                    duration_sec = s_dur;
                }

                match codec_type {
                    "video" if video_codec.is_none() => {
                        // Skip attached cover art pictures (mjpeg/png with disposition.attached_pic == 1)
                        let attached = s["disposition"]["attached_pic"].as_i64().unwrap_or(0);
                        if attached == 1 {
                            continue;
                        }
                        video_codec = s["codec_name"].as_str().map(|v| v.to_string());
                        width = s["width"].as_u64().unwrap_or(0) as u32;
                        height = s["height"].as_u64().unwrap_or(0) as u32;
                        if let Some(rfr) = s["avg_frame_rate"]
                            .as_str()
                            .or_else(|| s["r_frame_rate"].as_str())
                        {
                            if let Some((num, den)) = rfr.split_once('/') {
                                if let (Ok(n), Ok(d)) = (num.parse::<f64>(), den.parse::<f64>()) {
                                    if d > 0.0 && n > 0.0 {
                                        let parsed = n / d;
                                        if parsed > 1.0 && parsed < 240.0 {
                                            fps = parsed;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    "audio" => {
                        let stream_index = s["index"].as_u64().unwrap_or(0) as usize;
                        let codec_name = s["codec_name"]
                            .as_str()
                            .unwrap_or("unknown")
                            .to_string();
                        let channels = s["channels"].as_u64().unwrap_or(2) as u32;
                        let sample_rate = s["sample_rate"]
                            .as_str()
                            .and_then(|v| v.parse::<u32>().ok())
                            .unwrap_or(48000);
                        let language = s["tags"]["language"].as_str().map(|v| v.to_string());
                        let title = s["tags"]["title"].as_str().map(|v| v.to_string());
                        let bit_rate = s["bit_rate"].as_str().and_then(|v| v.parse::<u64>().ok());

                        audio_streams.push(AudioStreamInfo {
                            audio_index: audio_idx,
                            stream_index,
                            codec_name,
                            channels,
                            sample_rate,
                            language,
                            title,
                            bit_rate,
                        });
                        audio_idx += 1;
                    }
                    "subtitle" => {
                        subtitle_count += 1;
                    }
                    _ => {}
                }
            }
        }

        if video_codec.is_none() && audio_streams.is_empty() {
            last_err = "No video or audio stream found.".to_string();
            continue;
        }

        return Ok(MediaInfo {
            path: path.to_string(),
            ffmpeg_input,
            duration_sec: duration_sec.max(0.1),
            width,
            height,
            fps,
            video_codec,
            format_name,
            audio_streams,
            subtitle_count,
            is_iso,
            iso_note,
        });
    }

    Err(format!(
        "Could not open '{}': {}",
        path, last_err
    ))
}

/// Decodes a single RGBA preview frame at `time_sec`.
/// - `accurate = false`: uses `-noaccurate_seek` (15-40ms keyframe seek, ideal for dragging).
/// - `accurate = true`: exact frame seek (used for Ctrl+Left / Ctrl+Right frame-by-frame stepping).
pub fn decode_single_frame(
    ffmpeg: &Path,
    ffmpeg_input: &str,
    time_sec: f64,
    target_width: usize,
    aspect_height: usize,
    accurate: bool,
) -> Result<Vec<u8>, String> {
    let w = (target_width / 2) * 2;
    let h = (aspect_height / 2) * 2;
    let scale_filter = format!("scale={}:{}:flags=fast_bilinear", w, h);

    let mut cmd = Command::new(ffmpeg);
    configure_command(&mut cmd);
    cmd.args(["-loglevel", "error"]);
    if !accurate {
        cmd.arg("-noaccurate_seek");
    }
    cmd.args([
        "-probesize",
        "300000",
        "-analyzeduration",
        "300000",
        "-flags2",
        "fast",
        "-skip_loop_filter",
        "all",
        "-threads",
        "2",
        "-ss",
        &format!("{:.4}", time_sec.max(0.0)),
        "-i",
        ffmpeg_input,
        "-an",
        "-sn",
        "-dn",
        "-frames:v",
        "1",
        "-vf",
        &scale_filter,
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "pipe:1",
    ])
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let output = cmd
        .output()
        .map_err(|e| format!("Error decoding frame: {}", e))?;

    let expected = w * h * 4;
    if output.stdout.len() >= expected {
        Ok(output.stdout[..expected].to_vec())
    } else {
        let err = String::from_utf8_lossy(&output.stderr);
        Err(format!("Incomplete frame ({} bytes): {}", output.stdout.len(), err))
    }
}

/// Computes preview dimensions preserving aspect ratio, fitting within max_w x max_h (even numbers).
pub fn preview_dimensions(src_w: u32, src_h: u32, max_w: usize, max_h: usize) -> (usize, usize) {
    if src_w == 0 || src_h == 0 {
        return (640, 360);
    }
    let scale_w = max_w as f64 / src_w as f64;
    let scale_h = max_h as f64 / src_h as f64;
    let scale = scale_w.min(scale_h).min(1.0);
    let mut w = ((src_w as f64 * scale).round() as usize).max(64);
    let mut h = ((src_h as f64 * scale).round() as usize).max(36);
    w = (w / 2) * 2;
    h = (h / 2) * 2;
    (w, h)
}

/// Progressively extracts waveform peaks (20 peaks/sec = 50ms per bin) from any audio stream.
/// Very fast and low-RAM even for 3+ hour movies (~1.7 MB RAM for 3 hours).
pub fn extract_waveform_background(
    ffmpeg: PathBuf,
    ffmpeg_input: String,
    audio_stream_index: usize,
    duration_sec: f64,
    track_num: u8,
    state: Arc<Mutex<ProjectState>>,
    cancel_flag: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        const SAMPLE_RATE: usize = 4000;
        const PEAKS_PER_SEC: usize = 20;
        const SAMPLES_PER_PEAK: usize = SAMPLE_RATE / PEAKS_PER_SEC; // 200 samples = 50ms

        {
            if let Ok(mut st) = state.lock() {
                let track = if track_num == 1 {
                    &mut st.track1
                } else {
                    &mut st.track2
                };
                track.waveform.peaks.clear();
                track.waveform.peaks_per_sec = PEAKS_PER_SEC as f32;
                track.waveform.loading = true;
                track.waveform.progress = 0.0;
                track.waveform.error = None;
            }
        }

        let map_arg = format!("0:a:{}", audio_stream_index);
        let mut cmd = Command::new(&ffmpeg);
        configure_command(&mut cmd);
        cmd.args([
            "-v",
            "error",
            "-vn",
            "-sn",
            "-dn",
            "-i",
            &ffmpeg_input,
            "-map",
            &map_arg,
            "-ac",
            "1",
            "-ar",
            &SAMPLE_RATE.to_string(),
            "-f",
            "s16le",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                if let Ok(mut st) = state.lock() {
                    let track = if track_num == 1 {
                        &mut st.track1
                    } else {
                        &mut st.track2
                    };
                    track.waveform.loading = false;
                    track.waveform.error = Some(format!("Error starting waveform ffmpeg: {}", e));
                }
                return;
            }
        };

        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            return;
        };

        let expected_peaks = (duration_sec * PEAKS_PER_SEC as f64).max(1.0);
        let mut read_buf = vec![0u8; SAMPLES_PER_PEAK * 2 * 64]; // 64 peaks per read (~3.2s audio)
        let mut leftover = Vec::<u8>::new();
        let mut batch_peaks = Vec::<(f32, f32)>::with_capacity(256);

        let mut total_peaks = 0usize;

        loop {
            if cancel_flag.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }

            let n = match stdout.read(&mut read_buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(_) => break,
            };

            leftover.extend_from_slice(&read_buf[..n]);
            let peak_bytes = SAMPLES_PER_PEAK * 2;

            while leftover.len() >= peak_bytes {
                let mut min_v = 0.0f32;
                let mut max_v = 0.0f32;
                for chunk in leftover[..peak_bytes].chunks_exact(2) {
                    let s = i16::from_le_bytes([chunk[0], chunk[1]]) as f32 / 32768.0;
                    if s < min_v {
                        min_v = s;
                    }
                    if s > max_v {
                        max_v = s;
                    }
                }
                batch_peaks.push((min_v, max_v));
                leftover.drain(..peak_bytes);
                total_peaks += 1;
            }

            if batch_peaks.len() >= 100 {
                if let Ok(mut st) = state.lock() {
                    let track = if track_num == 1 {
                        &mut st.track1
                    } else {
                        &mut st.track2
                    };
                    track.waveform.peaks.append(&mut batch_peaks);
                    track.waveform.progress = (total_peaks as f64 / expected_peaks).min(0.99) as f32;
                }
            }
        }

        // Flush remaining batch
        let _ = child.wait();
        if cancel_flag.load(Ordering::Relaxed) {
            return;
        }

        if let Ok(mut st) = state.lock() {
            let track = if track_num == 1 {
                &mut st.track1
            } else {
                &mut st.track2
            };
            if !batch_peaks.is_empty() {
                track.waveform.peaks.append(&mut batch_peaks);
            }
            track.waveform.loading = false;
            track.waveform.progress = 1.0;
        }
    });
}

/// Builds the exact lossless FFmpeg remux arguments (ZERO video re-encoding, ZERO audio re-encoding).
pub fn build_remux_args(state: &ProjectState, output_path: &str) -> Result<Vec<String>, String> {
    let v1 = state
        .video1
        .as_ref()
        .ok_or_else(|| "No Video 1 loaded.".to_string())?;

    let include_t1 = state.track1.is_exported();
    let include_t2 = state.track2.is_exported();

    if !include_t1 && !include_t2 {
        return Err(
            "At least one audio track (Track 1 or Track 2) must be active to export."
                .to_string(),
        );
    }

    let mut args = vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-progress".to_string(),
        "pipe:1".to_string(),
        "-nostats".to_string(),
    ];

    // Input 0: Primary Video (Video 1)
    args.push("-i".to_string());
    args.push(v1.ffmpeg_input.clone());

    // Input 1: Secondary Audio (Video 2 / Audio 2) if included
    let has_input1 = if include_t2 {
        if let Some(src2) = &state.track2.source {
            let offset = state.track2.offset_sec;
            if offset > 0.001 {
                // Positive offset: delay audio without re-encoding
                args.push("-itsoffset".to_string());
                args.push(format!("{:.6}", offset));
            } else if offset < -0.001 {
                // Negative offset: trim start of audio cleanly without re-encoding
                args.push("-ss".to_string());
                args.push(format!("{:.6}", -offset));
            }
            args.push("-i".to_string());
            args.push(src2.ffmpeg_input.clone());
            true
        } else {
            false
        }
    } else {
        false
    };

    // Map video from Input 0 (always lossless stream copy!)
    args.push("-map".to_string());
    args.push("0:v:0".to_string());

    // Map audio streams
    let mut out_audio_idx = 0usize;
    if include_t2 && has_input1 {
        // Put the new synced audio first as default when Track 1 is deleted, or second when keeping both
        if !include_t1 {
            args.push("-map".to_string());
            args.push(format!("1:a:{}", state.track2.stream_index));
            args.push(format!("-disposition:a:{}", out_audio_idx));
            args.push("default".to_string());
            out_audio_idx += 1;
        }
    }

    if include_t1 {
        args.push("-map".to_string());
        args.push(format!("0:a:{}", state.track1.stream_index));
        args.push(format!("-disposition:a:{}", out_audio_idx));
        args.push(if include_t2 { "0" } else { "default" }.to_string());
        out_audio_idx += 1;
    }

    if include_t2 && has_input1 && include_t1 {
        args.push("-map".to_string());
        args.push(format!("1:a:{}", state.track2.stream_index));
        args.push(format!("-disposition:a:{}", out_audio_idx));
        args.push("default".to_string());
    }

    // Optional subtitles copy (safe on MKV; avoid breaking MP4 with PGS/ASS)
    let is_mp4 = output_path.to_lowercase().ends_with(".mp4")
        || output_path.to_lowercase().ends_with(".m4v")
        || output_path.to_lowercase().ends_with(".mov");

    // Warn early if user tries to stream-copy MP4-incompatible codecs (recommend MKV which accepts all codecs lossless)
    if is_mp4 {
        let check_audio = |codec: &str| -> bool {
            let c = codec.to_lowercase();
            c.starts_with("pcm_")
                || c == "truehd"
                || c == "mlp"
                || c == "dts"
                || c == "vorbis"
                || c == "wmapro"
                || c == "wmav2"
        };
        if include_t1 {
            if let Some(s) = state
                .track1
                .source
                .as_ref()
                .and_then(|m| m.audio_streams.get(state.track1.stream_index))
            {
                if check_audio(&s.codec_name) {
                    return Err(format!(
                        "The original audio ({}) is not supported in .mp4 without re-encoding. Save the output as .mkv!",
                        s.codec_name
                    ));
                }
            }
        }
        if include_t2 {
            if let Some(s) = state
                .track2
                .source
                .as_ref()
                .and_then(|m| m.audio_streams.get(state.track2.stream_index))
            {
                if check_audio(&s.codec_name) {
                    return Err(format!(
                        "The new audio ({}) is not supported in .mp4 without re-encoding. Save the output as .mkv!",
                        s.codec_name
                    ));
                }
            }
        }
    }

    if state.export.copy_subtitles && v1.subtitle_count > 0 && !is_mp4 {
        args.push("-map".to_string());
        args.push("0:s?".to_string());
    }

    // ZERO RE-ENCODING: Copy all video, audio, and subtitle streams directly!
    args.push("-c".to_string());
    args.push("copy".to_string());

    // Prevent muxing queue overflow on large 4K Blu-ray / TrueHD / DTS remuxes
    args.push("-max_muxing_queue_size".to_string());
    args.push("4096".to_string());

    // Keep output length aligned to video if needed, avoid negative timestamps
    args.push("-avoid_negative_ts".to_string());
    args.push("make_zero".to_string());

    if is_mp4 {
        args.push("-movflags".to_string());
        args.push("+faststart".to_string());
    }

    args.push(output_path.to_string());
    Ok(args)
}

/// Spawns the lossless remux child process and monitors its progress.
pub fn spawn_remux_process(ffmpeg: &Path, args: &[String]) -> Result<Child, String> {
    let mut cmd = Command::new(ffmpeg);
    configure_command(&mut cmd);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd.spawn()
        .map_err(|e| format!("Failed to start FFmpeg for export: {}", e))
}

/// Helper to read FFmpeg `-progress pipe:1` output line by line and update `ExportState`.
pub fn monitor_remux_progress(
    mut child: Child,
    total_duration_sec: f64,
    state: Arc<Mutex<ProjectState>>,
    cancel_flag: Arc<AtomicBool>,
) {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let stderr_handle = std::thread::spawn(move || {
        let mut err_text = String::new();
        if let Some(mut se) = stderr {
            let _ = se.read_to_string(&mut err_text);
        }
        err_text
    });

    if let Some(so) = stdout {
        let reader = BufReader::new(so);
        for line in reader.lines().map_while(Result::ok) {
            if cancel_flag.load(Ordering::Relaxed) {
                let _ = child.kill();
                break;
            }
            if let Some(val) = line.strip_prefix("out_time_us=") {
                if let Ok(us) = val.trim().parse::<i64>() {
                    if us >= 0 {
                        let sec = us as f64 / 1_000_000.0;
                        let prog = (sec / total_duration_sec.max(0.1)).clamp(0.0, 0.999) as f32;
                        if let Ok(mut st) = state.lock() {
                            st.export.out_time_sec = sec;
                            st.export.progress = prog;
                        }
                    }
                }
            } else if let Some(val) = line.strip_prefix("speed=") {
                if let Ok(mut st) = state.lock() {
                    st.export.speed = val.trim().to_string();
                }
            }
        }
    }

    let status = child.wait();
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if let Ok(mut st) = state.lock() {
        if cancel_flag.load(Ordering::Relaxed) {
            st.export.status = crate::state::ExportStatus::Cancelled;
            st.export.message = "Export cancelled by the user.".to_string();
            st.status_message = st.export.message.clone();
        } else {
            match status {
                Ok(s) if s.success() => {
                    st.export.status = crate::state::ExportStatus::Done;
                    st.export.progress = 1.0;
                    st.export.message = format!(
                        "Done without re-encoding! Saved to: {}",
                        st.export.output_path
                    );
                    st.status_message = st.export.message.clone();
                }
                Ok(s) => {
                    st.export.status = crate::state::ExportStatus::Error;
                    st.export.message = format!(
                        "FFmpeg error (code {:?}): {}",
                        s.code(),
                        stderr_text.trim()
                    );
                    st.status_message = st.export.message.clone();
                }
                Err(e) => {
                    st.export.status = crate::state::ExportStatus::Error;
                    st.export.message = format!("Error waiting for FFmpeg: {}", e);
                    st.status_message = st.export.message.clone();
                }
            }
        }
    }
}
