# AudioSync Mux AI API Guide

This guide teaches AI agents, scripts and automations to control every part of AudioSync Mux over HTTP. The same text is served by the running app at `GET http://127.0.0.1:7842/api/ai-instructions`.

## Starting the app for automation

With a window (the GUI and the API work together, and any API call updates the screen live):

```bash
./audiosync-mux --port 7842
```

Without a window (good for servers and quiet automation):

```bash
./audiosync-mux --headless --port 7842
```

## The idea

The app never re-encodes the video. It reads Video 1 (mp4, mkv, avi, mov, iso and more), reads the audio of a second video or audio file, shifts that audio in time, and writes a new file with `-c copy`. You can delete the original audio or keep both.

## Endpoints

The base URL is `http://127.0.0.1:7842`. Success looks like `{"ok": true, "data": ...}` and errors look like `{"ok": false, "error": "message"}`.

| Method | Endpoint | Body or query | What it does |
|---|---|---|---|
| GET | `/api/health` | none | Server status and the paths of ffmpeg, ffprobe and ffplay. |
| GET | `/api/ai-instructions` | none | This guide as Markdown. |
| GET | `/api/state` | none | Full project snapshot. |
| POST | `/api/video/load` | `{"path": "...", "audio_stream": 0}` | Loads Video 1 and starts the Track 1 waveform. |
| POST | `/api/audio/load` | `{"path": "...", "audio_stream": 0}` | Loads Video 2 or an audio file into Track 2. |
| POST | `/api/playback/play` | none | Starts or resumes the preview. |
| POST | `/api/playback/pause` | none | Pauses. |
| POST | `/api/playback/stop` | none | Stops and returns to 0.0s. |
| POST | `/api/playback/toggle` | none | Play or pause, like the Space key. |
| POST | `/api/timeline/seek` | `{"time_sec": 125.5}` | Moves the playhead to a second. |
| POST | `/api/timeline/jump` | `{"delta_sec": 5.0}` | Moves forward or back by an amount. |
| POST | `/api/timeline/step-frame` | `{"frames": 1}` | Steps exact frames, like Ctrl plus arrows. |
| POST | `/api/timeline/zoom` | `{"pixels_per_sec": 12.0, "scroll_sec": 100.0}` | Zoom and scroll of the timeline. |
| POST | `/api/timeline/follow` | `{"enabled": true}` | Turns Follow Playhead on or off. |
| POST | `/api/language` | `{"lang": "en"}` or `{"lang": "pt"}` | Changes the interface language. |
| POST | `/api/track/1` | `{"muted": true, "deleted": true, "volume": 1.0, "stream_index": 0}` | Original audio settings. `deleted` removes it from the export. |
| POST | `/api/track/2` | `{"offset_sec": 2.45, "muted": false, "deleted": false, "volume": 1.0, "stream_index": 0}` | New audio settings and its time offset. |
| POST | `/api/track/2/nudge` | `{"delta_sec": -0.05}` | Moves the new audio relative to the current offset. |
| GET | `/api/waveform/1` or `/2` | `?start_sec=0&end_sec=60&max_points=500` | Min and max peaks of a waveform. |
| POST | `/api/sync/auto-suggest` | `{"max_shift_sec": 120.0, "apply": true}` | Finds the offset automatically and can apply it. |
| POST | `/api/output/path` | `{"path": "/out/final.mkv"}` | Sets where the result is saved. |
| POST | `/api/export/start` | `{"output_path": "...", "copy_subtitles": true}` | Starts the lossless export. |
| POST | `/api/export/cancel` | none | Cancels the running export. |
| GET | `/api/export/status` | none | `idle`, `running`, `done`, `error` or `cancelled`, plus progress and speed. |

## Full example in Python

```python
import time
import requests

API = "http://127.0.0.1:7842"

requests.post(f"{API}/api/video/load", json={"path": "/movies/movie_4k.mkv"}).raise_for_status()
requests.post(f"{API}/api/audio/load", json={"path": "/movies/movie_dubbed.mp4"}).raise_for_status()

while True:
    st = requests.get(f"{API}/api/state").json()["data"]
    if not st["track1"]["waveform_loading"] and not st["track2"]["waveform_loading"]:
        break
    time.sleep(0.5)

sync = requests.post(f"{API}/api/sync/auto-suggest",
                     json={"max_shift_sec": 120.0, "apply": True}).json()
print("Suggested offset:", sync)

requests.post(f"{API}/api/track/1", json={"deleted": True, "muted": True})

requests.post(f"{API}/api/output/path", json={"path": "/movies/movie_4k_dubbed.mkv"})
requests.post(f"{API}/api/export/start", json={"copy_subtitles": True}).raise_for_status()

while True:
    exp = requests.get(f"{API}/api/export/status").json()["data"]
    print(exp["status"], f"{exp['progress'] * 100:.1f}%", exp["speed"])
    if exp["status"] in ("done", "error", "cancelled"):
        print(exp["message"])
        break
    time.sleep(0.5)
```

## Notes about formats

Save the output as `.mkv` whenever you can. Matroska accepts almost every video, audio and subtitle codec without re-encoding. An `.mp4` output is refused with a clear message if the chosen audio codec (for example TrueHD, DTS or PCM) does not fit in MP4.

For `.iso` files the app reads the ISO 9660 structure itself, finds the main movie (DVD VOB files, M2TS, MKV or MP4 inside) and hands FFmpeg an offset range. Nothing is mounted and no temporary file is written.
