use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    En,
    Pt,
}

impl Default for Language {
    fn default() -> Self {
        Self::En
    }
}

pub fn tr<'a>(lang: Language, en: &'a str, pt: &'a str) -> &'a str {
    match lang {
        Language::En => en,
        Language::Pt => pt,
    }
}

/// Metadata about a single audio stream inside a video/audio/ISO container.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioStreamInfo {
    /// 0-based index among audio streams (used with `-map N:a:<audio_index>`).
    pub audio_index: usize,
    /// Global stream index in the container.
    pub stream_index: usize,
    pub codec_name: String,
    pub channels: u32,
    pub sample_rate: u32,
    pub language: Option<String>,
    pub title: Option<String>,
    pub bit_rate: Option<u64>,
}

impl AudioStreamInfo {
    pub fn display_label(&self) -> String {
        let lang = self
            .language
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "und")
            .unwrap_or("und");
        let ch = match self.channels {
            1 => "Mono".to_string(),
            2 => "Stereo".to_string(),
            6 => "5.1".to_string(),
            8 => "7.1".to_string(),
            n => format!("{}ch", n),
        };
        if let Some(title) = self.title.as_deref().filter(|s| !s.is_empty()) {
            format!("#{} {} [{}] {} ({})", self.audio_index, self.codec_name, lang, ch, title)
        } else {
            format!("#{} {} [{}] {}", self.audio_index, self.codec_name, lang, ch)
        }
    }
}

/// Probed metadata for a loaded video, audio, or ISO file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaInfo {
    /// Original path selected by the user or API.
    pub path: String,
    /// Resolved FFmpeg input URI/path (e.g., original path, `concat:...`, `bluray:...`, or extracted stream).
    pub ffmpeg_input: String,
    pub duration_sec: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub video_codec: Option<String>,
    pub format_name: String,
    pub audio_streams: Vec<AudioStreamInfo>,
    pub subtitle_count: usize,
    pub is_iso: bool,
    pub iso_note: Option<String>,
}

/// Downsampled waveform peaks for fast rendering even on 3+ hour movies.
/// At 20 peaks/sec, a 3-hour movie is 216,000 (min, max) pairs (~1.7 MB RAM).
#[derive(Debug, Clone, Default)]
pub struct WaveformData {
    pub peaks_per_sec: f32,
    /// Normalized `(min, max)` amplitude pairs in `-1.0..=1.0`.
    pub peaks: Vec<(f32, f32)>,
    pub loading: bool,
    pub progress: f32,
    pub error: Option<String>,
}

impl WaveformData {
    pub fn new(peaks_per_sec: f32) -> Self {
        Self {
            peaks_per_sec,
            peaks: Vec::new(),
            loading: false,
            progress: 0.0,
            error: None,
        }
    }
}

/// State of an audio layer on the timeline.
#[derive(Debug, Clone)]
pub struct AudioTrackState {
    pub label: String,
    pub source: Option<MediaInfo>,
    /// Selected audio stream index (0-based among audio streams of `source`).
    pub stream_index: usize,
    /// Horizontal time offset on the timeline in seconds.
    /// Positive = audio starts later (delayed). Negative = audio starts earlier (trimmed).
    pub offset_sec: f64,
    /// Silences the track during live preview.
    pub muted: bool,
    /// Excludes the track from BOTH live preview and final lossless export.
    pub deleted: bool,
    /// Preview monitoring volume (0.0 to 2.0). Does not affect lossless stream-copy export.
    pub volume: f32,
    pub waveform: WaveformData,
}

impl AudioTrackState {
    pub fn new(label: &str) -> Self {
        Self {
            label: label.to_string(),
            source: None,
            stream_index: 0,
            offset_sec: 0.0,
            muted: false,
            deleted: false,
            volume: 1.0,
            waveform: WaveformData::new(20.0),
        }
    }

    pub fn is_audible(&self) -> bool {
        self.source.is_some() && !self.deleted && !self.muted && self.volume > 0.001
    }

    pub fn is_exported(&self) -> bool {
        self.source.is_some() && !self.deleted
    }

    /// Clones track metadata without copying the potentially large waveform peaks vector.
    pub fn clone_meta(&self) -> Self {
        Self {
            label: self.label.clone(),
            source: self.source.clone(),
            stream_index: self.stream_index,
            offset_sec: self.offset_sec,
            muted: self.muted,
            deleted: self.deleted,
            volume: self.volume,
            waveform: WaveformData {
                peaks_per_sec: self.waveform.peaks_per_sec,
                peaks: Vec::new(),
                loading: self.waveform.loading,
                progress: self.waveform.progress,
                error: self.waveform.error.clone(),
            },
        }
    }
}

/// Status of the lossless remux ("renderizar sem re-encodar") job.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExportStatus {
    Idle,
    Running,
    Done,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportState {
    pub status: ExportStatus,
    pub progress: f32,
    pub out_time_sec: f64,
    pub speed: String,
    pub output_path: String,
    pub copy_subtitles: bool,
    pub command_preview: String,
    pub message: String,
}

impl Default for ExportState {
    fn default() -> Self {
        Self {
            status: ExportStatus::Idle,
            progress: 0.0,
            out_time_sec: 0.0,
            speed: String::new(),
            output_path: String::new(),
            copy_subtitles: true,
            command_preview: String::new(),
            message: String::new(),
        }
    }
}

/// Decoded RGBA preview frame for the top video player.
#[derive(Clone)]
pub struct VideoFrame {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    pub timestamp_sec: f64,
    pub generation: u64,
}

/// Complete application project state shared between GUI, Playback Engine, and REST API.
pub struct ProjectState {
    pub video1: Option<MediaInfo>,
    pub track1: AudioTrackState,
    pub track2: AudioTrackState,

    pub is_playing: bool,
    pub playhead_sec: f64,

    /// Timeline viewport: pixels per second (zoom), left edge time in seconds (scroll), and follow-playhead mode.
    pub pixels_per_sec: f64,
    pub scroll_sec: f64,
    pub follow_playhead: bool,

    pub export: ExportState,
    pub status_message: String,
    pub api_url: String,
    pub language: Language,

    pub ffmpeg_path: Option<PathBuf>,
    pub ffprobe_path: Option<PathBuf>,
    pub ffplay_path: Option<PathBuf>,
}

impl ProjectState {
    pub fn new(api_url: String) -> Self {
        Self {
            video1: None,
            track1: AudioTrackState::new("Original Audio (Video 1)"),
            track2: AudioTrackState::new("New Audio (Video 2)"),
            is_playing: false,
            playhead_sec: 0.0,
            pixels_per_sec: 2.0,
            scroll_sec: 0.0,
            follow_playhead: false,
            export: ExportState::default(),
            status_message: "Ready. Load Video 1 and Video 2 / Audio.".to_string(),
            api_url,
            language: Language::En,
            ffmpeg_path: None,
            ffprobe_path: None,
            ffplay_path: None,
        }
    }

    pub fn total_duration(&self) -> f64 {
        let d1 = self.video1.as_ref().map(|v| v.duration_sec).unwrap_or(0.0);
        let d2 = self
            .track2
            .source
            .as_ref()
            .map(|a| (a.duration_sec + self.track2.offset_sec).max(0.0))
            .unwrap_or(0.0);
        d1.max(d2).max(1.0)
    }

    pub fn default_output_path_for(video_path: &str) -> String {
        let p = PathBuf::from(video_path);
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("output");
        let parent = p.parent().unwrap_or_else(|| std::path::Path::new("."));
        // MKV supports lossless stream copy for virtually all video + audio codecs.
        parent
            .join(format!("{}_synced.mkv", stem))
            .to_string_lossy()
            .to_string()
    }
}

/// JSON-serializable snapshot returned by `GET /api/state`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateSnapshot {
    pub api_url: String,
    pub language: Language,
    pub ffmpeg_available: bool,
    pub ffprobe_available: bool,
    pub video1: Option<MediaInfo>,
    pub track1: TrackSnapshot,
    pub track2: TrackSnapshot,
    pub is_playing: bool,
    pub playhead_sec: f64,
    pub total_duration_sec: f64,
    pub pixels_per_sec: f64,
    pub scroll_sec: f64,
    pub follow_playhead: bool,
    pub export: ExportState,
    pub status_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackSnapshot {
    pub label: String,
    pub loaded: bool,
    pub source_path: Option<String>,
    pub duration_sec: f64,
    pub stream_index: usize,
    pub audio_streams: Vec<AudioStreamInfo>,
    pub offset_sec: f64,
    pub muted: bool,
    pub deleted: bool,
    pub volume: f32,
    pub included_in_export: bool,
    pub waveform_peaks_count: usize,
    pub waveform_peaks_per_sec: f32,
    pub waveform_loading: bool,
    pub waveform_progress: f32,
}

impl From<&AudioTrackState> for TrackSnapshot {
    fn from(t: &AudioTrackState) -> Self {
        Self {
            label: t.label.clone(),
            loaded: t.source.is_some(),
            source_path: t.source.as_ref().map(|s| s.path.clone()),
            duration_sec: t.source.as_ref().map(|s| s.duration_sec).unwrap_or(0.0),
            stream_index: t.stream_index,
            audio_streams: t
                .source
                .as_ref()
                .map(|s| s.audio_streams.clone())
                .unwrap_or_default(),
            offset_sec: t.offset_sec,
            muted: t.muted,
            deleted: t.deleted,
            volume: t.volume,
            included_in_export: t.is_exported(),
            waveform_peaks_count: t.waveform.peaks.len(),
            waveform_peaks_per_sec: t.waveform.peaks_per_sec,
            waveform_loading: t.waveform.loading,
            waveform_progress: t.waveform.progress,
        }
    }
}

impl ProjectState {
    pub fn snapshot(&self) -> StateSnapshot {
        StateSnapshot {
            api_url: self.api_url.clone(),
            language: self.language,
            ffmpeg_available: self.ffmpeg_path.is_some(),
            ffprobe_available: self.ffprobe_path.is_some(),
            video1: self.video1.clone(),
            track1: TrackSnapshot::from(&self.track1),
            track2: TrackSnapshot::from(&self.track2),
            is_playing: self.is_playing,
            playhead_sec: self.playhead_sec,
            total_duration_sec: self.total_duration(),
            pixels_per_sec: self.pixels_per_sec,
            scroll_sec: self.scroll_sec,
            follow_playhead: self.follow_playhead,
            export: self.export.clone(),
            status_message: self.status_message.clone(),
        }
    }
}

/// Formats seconds as `HH:MM:SS.mmm` or `HH:MM:SS`.
pub fn format_timecode(sec: f64, with_ms: bool) -> String {
    let neg = sec < 0.0;
    let abs = sec.abs();
    let total_ms = (abs * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    let sign = if neg { "-" } else { "" };
    if with_ms {
        format!("{}{:02}:{:02}:{:02}.{:03}", sign, h, m, s, ms)
    } else {
        format!("{}{:02}:{:02}:{:02}", sign, h, m, s)
    }
}
