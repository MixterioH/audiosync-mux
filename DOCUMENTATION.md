# AudioSync Mux Technical Documentation

This document explains how AudioSync Mux works inside, how the export avoids re-encoding, how the automatic sync for dubbed audio works, and lists every REST API endpoint.

## Project layout

The app is written in Rust (edition 2024) and split into a few modules.

`src/main.rs` parses the command line with `clap`, creates one shared `tokio` runtime, starts the `axum` HTTP server and opens the native `eframe`/`egui` window, or just waits when run with `--headless`. The header comment of this file is the built-in manual for AI agents.

`src/state.rs` holds the shared state (`ProjectState`, `AudioTrackState`, `MediaInfo`, `WaveformData`, `ExportState`, `StateSnapshot`) behind an `Arc<Mutex<...>>`, and the `Language` enum used by the interface (English by default).

`src/ffmpeg.rs` finds the ffmpeg binaries, reads ISO 9660 images in pure Rust, probes streams with `ffprobe`, decodes preview frames, extracts waveforms and builds the lossless remux command.

`src/controller.rs` runs playback (video decoder plus a real-time PCM mixer for two audio tracks), the audio/video start barrier, the single-slot scrubbing worker, the automatic sync and the export job.

`src/api.rs` is the HTTP API. It exposes every function the interface has.

`src/ui.rs` is the interface: drag and drop, native async file pickers (`rfd`), the preview with hover controls, the resizable timeline with two waveform layers, Follow Playhead and the EN/PT language button.

## Where ffmpeg is looked up

The app looks for `ffmpeg`, `ffprobe` and `ffplay` in this order: the environment variables `FFMPEG_PATH`, `FFPROBE_PATH` and `FFPLAY_PATH`, the folder of the executable, its `bin` and `ffmpeg` subfolders, and finally the system `PATH`. The release packages ship the binaries in `bin`, so nothing has to be installed.

## Export without re-encoding

`build_remux_args()` never re-encodes. It builds a command with `-c copy` where input 0 is Video 1 (its video stream, and optionally its audio and subtitles) and input 1 is the second file. The time shift of the new audio is applied with `-itsoffset` when positive (the audio starts later) and with `-ss` when negative (the start of the audio is cut). The command also uses `-max_muxing_queue_size 4096` and `-avoid_negative_ts make_zero`, which keeps long 4K and Blu-ray remuxes stable.

## Reading ISO files

`scan_iso9660_media()` reads the Primary Volume Descriptor at sector 16, walks the directory tree and finds DVD title sets (`VTS_XX_N.VOB`) or media files such as MKV, MP4 and M2TS. It then builds an FFmpeg `subfile` URI with the byte range of the movie, so the image is never mounted and nothing is extracted. If no file is found it falls back to the `bluray:` protocol and then to a direct read.

## Preview and scrubbing

While the playhead is dragged, every mouse move writes the wanted time into one shared slot guarded by a `Condvar`. A single worker thread takes the latest value, so old positions are dropped and at most one `ffmpeg` process (`-noaccurate_seek`, `-threads 2`) runs at a time. Ctrl plus the arrow keys use an exact seek to land on the requested frame.

When play is pressed, the audio and video decoders start in parallel. A `Condvar` barrier holds the audio output until the first video frame arrives, so both start together. The mixer decodes each track to 48 kHz stereo 16-bit PCM, applies offset, volume and mute, and paces its writes to keep about 45 ms in the system pipe, so mute reacts almost at once. The preview resolution follows the size and pixel density of the preview area, between 640x360 and 1280x720.

## Automatic sync for dubbed audio

The two audios are different (different languages) but share explosions, music and effects, so the algorithm ignores speech.

The first stage filters both tracks to the 35 to 200 Hz band and builds a feature made of log energy and positive energy change (onsets). It then runs a normalized cross-correlation over up to three windows of the movie at 20 values per second, searching up to 120 seconds each way. The second stage takes the busiest 60 seconds and refines the result at 200 values per second, which gives about 5 ms of precision.

## REST API reference

The base URL is `http://127.0.0.1:7842`. Change it with `--host`, `--port` or the `PORT` variable.

| Method | Endpoint | Body or query | Description |
|---|---|---|---|
| GET | `/api/health` | none | Server status and the ffmpeg, ffprobe and ffplay paths. |
| GET | `/api/ai-instructions` | none | Built-in guide for AI agents. |
| GET | `/api/state` | none | Full snapshot: media, tracks, playhead, zoom, follow, language, export. |
| POST | `/api/video/load` | `{"path": "...", "audio_stream": 0}` | Loads Video 1 and its waveform. |
| POST | `/api/audio/load` | `{"path": "...", "audio_stream": 0}` | Loads Video 2 or an audio file and its waveform. |
| POST | `/api/playback/play` | none | Starts or resumes the preview. |
| POST | `/api/playback/pause` | none | Pauses. |
| POST | `/api/playback/stop` | none | Stops and goes back to 0.0s. |
| POST | `/api/playback/toggle` | none | Play or pause. |
| POST | `/api/timeline/seek` | `{"time_sec": 120.5}` | Moves the playhead to an exact second. |
| POST | `/api/timeline/jump` | `{"delta_sec": 5.0}` | Moves relative to the current position. |
| POST | `/api/timeline/step-frame` | `{"frames": 1}` | Steps exact frames, negative values go back. |
| POST | `/api/timeline/zoom` | `{"pixels_per_sec": 12.0, "scroll_sec": 100.0}` | Zoom and scroll of the timeline. |
| POST | `/api/timeline/follow` | `{"enabled": true}` | Follow Playhead on or off. |
| POST | `/api/language` | `{"lang": "en"}` or `{"lang": "pt"}` | Interface language. |
| POST | `/api/track/1` | `{"muted": true, "deleted": true, "volume": 1.0, "stream_index": 0}` | Original audio: mute, delete from export, volume, stream. |
| POST | `/api/track/2` | `{"offset_sec": 1.25, "muted": false, "deleted": false, "volume": 1.0, "stream_index": 0}` | New audio and its offset in seconds. |
| POST | `/api/track/2/nudge` | `{"delta_sec": -0.05}` | Fine move relative to the current offset. |
| GET | `/api/waveform/{track}` | `?start_sec=0&end_sec=60&max_points=500` | Min and max peaks (`track` is 1 or 2). |
| POST | `/api/sync/auto-suggest` | `{"max_shift_sec": 120.0, "apply": true}` | Estimates and optionally applies the automatic alignment. |
| POST | `/api/output/path` | `{"path": "/out/final.mkv"}` | Sets the output file. |
| POST | `/api/export/start` | `{"output_path": "...", "copy_subtitles": true}` | Starts the lossless export. |
| POST | `/api/export/cancel` | none | Cancels the export. |
| GET | `/api/export/status` | none | `status`, `progress` (0.0 to 1.0), `out_time_sec`, `speed` and `command_preview`. |

## Building from source

Install Rust, then run `cargo build --release`. To build a self-contained folder with FFmpeg included, run `scripts/package_portable_linux.sh` on Linux or `scripts/package_portable_windows.ps1` on Windows. Pushing a tag that starts with `v` runs the GitHub Actions workflow in `.github/workflows/release.yml`, which builds both packages and attaches them to a release.
