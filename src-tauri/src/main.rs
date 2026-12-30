#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod all_users_copy;
mod audiosync;
mod conform;
mod engine_link;
mod menu;
mod process_job;
mod remote_status;
mod service;
mod store;
mod pgs;
mod subsync;
#[cfg(test)]
mod ui_e2e;
mod verify;
mod watch;
mod window_size;

use crc32fast::Hasher;
use fs2::available_space;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager, State};
use walkdir::WalkDir;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;
const MAX_PARALLEL_JOBS: usize = 16;

static MEDIAINFO_AVAILABLE: OnceLock<bool> = OnceLock::new();
static MKVMERGE_AVAILABLE: OnceLock<bool> = OnceLock::new();
static FILE_INFO_CACHE: OnceLock<Mutex<HashMap<String, serde_json::Value>>> = OnceLock::new();
/// Monotonic counter making temporary output filenames unique even when two
/// parallel jobs read the same clock value.
static TEMP_OUTPUT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Serialize, Deserialize, Clone)]
struct Preset {
    #[serde(rename = "Preset_Name")]
    preset_name: String,
    #[serde(rename = "Default_Video_Directory")]
    default_video_directory: String,
    #[serde(rename = "Default_Video_Extensions")]
    default_video_extensions: Vec<String>,
    #[serde(rename = "Default_Subtitle_Directory")]
    default_subtitle_directory: String,
    #[serde(rename = "Default_Subtitle_Extensions")]
    default_subtitle_extensions: Vec<String>,
    #[serde(rename = "Default_Subtitle_Language")]
    default_subtitle_language: String,
    #[serde(rename = "Default_Audio_Directory")]
    default_audio_directory: String,
    #[serde(rename = "Default_Audio_Extensions")]
    default_audio_extensions: Vec<String>,
    #[serde(rename = "Default_Audio_Language")]
    default_audio_language: String,
    #[serde(rename = "Default_Chapter_Directory")]
    default_chapter_directory: String,
    #[serde(rename = "Default_Chapter_Extensions")]
    default_chapter_extensions: Vec<String>,
    #[serde(rename = "Default_Attachment_Directory")]
    default_attachment_directory: String,
    #[serde(rename = "Default_Destination_Directory")]
    default_destination_directory: String,
    #[serde(rename = "Default_Favorite_Subtitle_Languages")]
    default_favorite_subtitle_languages: Vec<String>,
    #[serde(rename = "Default_Favorite_Audio_Languages")]
    default_favorite_audio_languages: Vec<String>,
}

impl Default for Preset {
    fn default() -> Self {
        Self {
            preset_name: "Preset #1".to_string(),
            default_video_directory: String::new(),
            default_video_extensions: vec!["MKV".to_string()],
            default_subtitle_directory: String::new(),
            default_subtitle_extensions: vec!["ASS".to_string()],
            default_subtitle_language: "English".to_string(),
            default_audio_directory: String::new(),
            default_audio_extensions: vec!["AAC".to_string()],
            default_audio_language: "English".to_string(),
            default_chapter_directory: String::new(),
            default_chapter_extensions: vec!["XML".to_string()],
            default_attachment_directory: String::new(),
            default_destination_directory: String::new(),
            default_favorite_subtitle_languages: vec!["English".to_string(), "Arabic".to_string()],
            default_favorite_audio_languages: vec!["English".to_string(), "Arabic".to_string()],
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct MeasurementSettings {
    window_seconds: f64,
    window_count: u32,
    max_offset_ms: f64,
    // The fields below are the frontend's to read; they are kept here only so
    // saving the options writes them back. Each defaults to absent, so a
    // setting.json from before them loads, and an absent one means the
    // frontend's default (off; render; the dub's own codec; beside the dub).
    /// Read every film from start to end (Preferences › Measurement). Older
    /// versions' `fullTimeline` is not read: saved on, it kept measuring slow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    whole_timeline: Option<bool>,
    /// Warn of a step between the windows, a different cut. Absent: on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cut_check: Option<bool>,
    /// Conforming a dub to another cut: "render" or "lossless".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conform_mode: Option<String>,
    /// "same" or "flac".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conform_codec: Option<String>,
    /// Where conformed dubs go; absent: a folder beside each dub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conform_output_dir: Option<String>,
}

impl Default for MeasurementSettings {
    fn default() -> Self {
        Self {
            window_seconds: 45.0,
            window_count: 6,
            // AudioSyncMaster's own (ENGINE_DEFAULTS in src/shared/types/audiosync.ts);
            // a pair further out than this is searched again wider.
            max_offset_ms: 60000.0,
            whole_timeline: None,
            cut_check: None,
            conform_mode: None,
            conform_codec: None,
            conform_output_dir: None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct OptionsData {
    #[serde(rename = "Presets")]
    presets: Vec<Preset>,
    #[serde(rename = "Measurement", default)]
    measurement: MeasurementSettings,
    #[serde(rename = "FavoritePresetId")]
    favorite_preset_id: usize,
    #[serde(rename = "Dark_Mode")]
    dark_mode: bool,
    #[serde(rename = "Attachment_Expert_Mode_Info_Message_Show")]
    attachment_expert_mode_info_message_show: bool,
    #[serde(rename = "Choose_Preset_On_Startup")]
    choose_preset_on_startup: bool,
}

impl Default for OptionsData {
    fn default() -> Self {
        Self {
            presets: vec![Preset::default()],
            measurement: MeasurementSettings::default(),
            favorite_preset_id: 0,
            dark_mode: false,
            attachment_expert_mode_info_message_show: true,
            choose_preset_on_startup: false,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct TrackInfo {
    id: String,
    #[serde(rename = "type")]
    track_type: String,
    codec: Option<String>,
    language: Option<String>,
    name: Option<String>,
    #[serde(rename = "isDefault")]
    is_default: Option<bool>,
    #[serde(rename = "isForced")]
    is_forced: Option<bool>,
    bitrate: Option<u64>, // Bitrate in bits per second
    /// Audio channel count: 6 is 5.1. Tells apart tracks that share a language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    channels: Option<u64>,
    action: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct VideoFileInfo {
    id: String,
    name: String,
    path: String,
    size: u64,
    duration: Option<String>,
    /// The same length as `duration`, unrounded -- `duration` is rounded to
    /// whole seconds, too coarse to derive a frame-rate ratio from.
    #[serde(rename = "durationSeconds")]
    duration_seconds: Option<f64>,
    fps: Option<f64>,
    status: String,
    tracks: Vec<TrackInfo>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct ExternalFileInfo {
    id: String,
    name: String,
    path: String,
    #[serde(rename = "type")]
    file_type: String,
    #[serde(rename = "source")]
    source: Option<String>,
    language: Option<String>,
    #[serde(rename = "trackName")]
    track_name: Option<String>,
    delay: Option<f64>,
    #[serde(rename = "isDefault")]
    is_default: Option<bool>,
    #[serde(rename = "isForced")]
    is_forced: Option<bool>,
    #[serde(rename = "muxAfter")]
    mux_after: Option<String>,
    #[serde(rename = "matchedVideoId")]
    matched_video_id: Option<String>,
    size: Option<u64>,
    bitrate: Option<u64>,
    duration: Option<String>,
    /// See `VideoFileInfo::duration_seconds` -- the unrounded length, kept so
    /// an audio file's length can be divided by its video's.
    #[serde(rename = "durationSeconds")]
    duration_seconds: Option<f64>,
    #[serde(rename = "trackId")]
    track_id: Option<u64>,
    #[serde(default)]
    tracks: Vec<TrackInfo>,
    #[serde(rename = "includedTrackIds", default)]
    included_track_ids: Option<Vec<u64>>,
    #[serde(rename = "includeSubtitles", default)]
    include_subtitles: Option<bool>,
    #[serde(rename = "includedSubtitleTrackIds", default)]
    included_subtitle_track_ids: Option<Vec<u64>>,
    #[serde(rename = "includedSubtitlesDefault", default)]
    included_subtitles_default: Option<bool>,
    #[serde(rename = "includedSubtitlesForced", default)]
    included_subtitles_forced: Option<bool>,
    #[serde(rename = "includedSubtitlesFirst", default)]
    included_subtitles_first: Option<bool>,
    #[serde(rename = "trackOverrides", default)]
    track_overrides: HashMap<String, TrackOverride>,
    #[serde(default)]
    stretch: Option<StretchSetting>,
    #[serde(skip)]
    apply_language: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
struct TrackOverride {
    language: Option<String>,
    delay: Option<f64>,
    #[serde(rename = "trackName")]
    track_name: Option<String>,
    #[serde(default)]
    stretch: Option<StretchSetting>,
}

/// An opt-in linear stretch for a frame-rate-converted track, emitted as
/// mkvmerge's extended `--sync <tid>:<offset>,<num>/<den>` form.
#[derive(Debug, Serialize, Deserialize, Clone, Copy)]
struct StretchSetting {
    num: f64,
    den: f64,
}

impl StretchSetting {
    /// A ratio is only usable if both halves are finite and positive; a zero
    /// denominator would make mkvmerge reject the whole command.
    fn is_usable(&self) -> bool {
        self.num.is_finite() && self.den.is_finite() && self.num > 0.0 && self.den > 0.0
    }
}

/// The whole milliseconds mkvmerge's `--sync` takes, from the seconds the
/// delay field holds. Rounded, not cast: `1.001` isn't exactly representable in
/// binary, so `as i64` would truncate it to 1000 instead of 1001.
fn delay_to_sync_ms(delay_seconds: f64) -> i64 {
    (delay_seconds * 1000.0).round() as i64
}

/// Render the `--sync` value for a track: a plain offset, or an offset with a
/// linear stretch when one is set.
///
/// mkvmerge stretches a track's timestamps first and adds the offset after
/// (t' = t * num/den + offset; checked against its output packet timestamps).
/// The delay field holds the offset on the audio's own clock, which is what a
/// plain delay needs, so with a stretch it is scaled by the same ratio:
/// unscaled, a 2.6 s delay on a 25 -> 23.976 conversion lands 107 ms off, and
/// a 92 s one 3.8 s off.
fn format_sync_value(track_id: u64, delay_seconds: f64, stretch: Option<StretchSetting>) -> String {
    match stretch {
        Some(ratio) if ratio.is_usable() => {
            let offset_ms = delay_to_sync_ms(delay_seconds * ratio.num / ratio.den);
            format!(
                "{}:{},{}/{}",
                track_id,
                offset_ms,
                format_ratio_part(ratio.num),
                format_ratio_part(ratio.den)
            )
        }
        _ => format!("{}:{}", track_id, delay_to_sync_ms(delay_seconds)),
    }
}

/// Ratios are whole numbers in every case this app generates, so they are
/// printed without a trailing ".0" that would read as a float.
fn format_ratio_part(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        format!("{}", value)
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct ScanRequest {
    folder: String,
    extensions: Vec<String>,
    recursive: bool,
    #[serde(default)]
    include_patterns: Vec<String>,
    #[serde(default)]
    exclude_patterns: Vec<String>,
    #[serde(default)]
    ignore_patterns: Vec<String>,
    #[serde(rename = "type")]
    file_type: String,
    include_tracks: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct InspectRequest {
    paths: Vec<String>,
    #[serde(rename = "type")]
    file_type: String,
    include_tracks: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct InspectStreamRequest {
    scan_id: String,
    paths: Vec<String>,
    #[serde(rename = "type")]
    file_type: String,
    include_tracks: bool,
    batch_size: Option<usize>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct InspectStreamChunkEvent {
    scan_id: String,
    processed: usize,
    total: usize,
    items: Vec<serde_json::Value>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct InspectStreamDoneEvent {
    scan_id: String,
    total: usize,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct InspectStreamErrorEvent {
    scan_id: String,
    message: String,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct MuxSettings {
    destination_dir: String,
    output_naming_pattern: Option<String>,
    overwrite_source: bool,
    add_crc: bool,
    remove_old_crc: bool,
    keep_log_file: bool,
    abort_on_errors: bool,
    max_parallel_jobs: Option<usize>,
    only_keep_audios_enabled: bool,
    only_keep_subtitles_enabled: bool,
    only_keep_audio_languages: Vec<String>,
    only_keep_subtitle_languages: Vec<String>,
    discard_old_chapters: bool,
    discard_old_attachments: bool,
    allow_duplicate_attachments: bool,
    attachments_expert_mode: bool,
    remove_global_tags: bool,
    make_audio_default_language: Option<String>,
    make_subtitle_default_language: Option<String>,
    use_mkvpropedit: bool,
    /// Check every output before it replaces the source or counts as done
    /// (src/verify.rs). Off unless asked for.
    #[serde(default)]
    verify_output: bool,
    /// Also measure each added audio track against the source's audio in the output.
    #[serde(default = "default_on")]
    verify_sync: bool,
    /// How far an added audio track may sit from the source's audio and still pass.
    #[serde(default = "default_sync_tolerance_ms")]
    verify_sync_tolerance_ms: f64,
}

pub(crate) fn default_on() -> bool {
    true
}

fn default_sync_tolerance_ms() -> f64 {
    40.0
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct MuxJobRequest {
    id: String,
    video: VideoFileInfo,
    audios: Vec<ExternalFileInfo>,
    subtitles: Vec<ExternalFileInfo>,
    chapters: Vec<ExternalFileInfo>,
    attachments: Vec<ExternalFileInfo>,
    /// The output's file name without ".mkv", already resolved by the
    /// frontend (a recipe's {show} {season} {episode}, which only it can read
    /// from the file names). Absent or blank: the naming pattern decides.
    #[serde(default, rename = "outputName", skip_serializing_if = "Option::is_none")]
    output_name: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct MuxStartRequest {
    settings: MuxSettings,
    jobs: Vec<MuxJobRequest>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct MuxPreviewPlan {
    video: String,
    output: String,
    audios: Vec<ExternalFileInfo>,
    subtitles: Vec<ExternalFileInfo>,
    chapters: Vec<ExternalFileInfo>,
    attachments: Vec<ExternalFileInfo>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct MuxPreviewResult {
    job_id: String,
    command: String,
    warnings: Vec<String>,
    plan: MuxPreviewPlan,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct MuxProgressEvent {
    job_id: String,
    status: String,
    progress: u8,
    message: Option<String>,
    size_after: Option<u64>,
    error_message: Option<String>,
}

/// A progress event with verification on it: `stage` while the output is
/// being checked, the report with the job's final status.
#[derive(Debug, Serialize, Clone)]
struct VerifyProgressEvent<'a> {
    #[serde(flatten)]
    event: MuxProgressEvent,
    #[serde(skip_serializing_if = "Option::is_none")]
    stage: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    verification: Option<&'a verify::VerificationReport>,
}

#[derive(Debug, Clone, Serialize)]
struct AppPaths {
    app_data_dir: PathBuf,
    options_path: PathBuf,
    log_path: PathBuf,
}

#[derive(Debug)]
struct MuxState {
    running: bool,
    pause: bool,
    stop: bool,
    queue: Vec<MuxJobRequest>,
    settings: Option<MuxSettings>,
    children: HashMap<String, Arc<Mutex<Child>>>,
    /// Jobs the remote lock stopped mid-mux; workers take these first once it lifts.
    requeue: Vec<MuxJobRequest>,
}

#[derive(Clone)]
struct AppState {
    paths: AppPaths,
    mux_state: Arc<Mutex<MuxState>>,
    cancelled_scans: Arc<Mutex<HashSet<String>>>,
    /// The remote lock (src/service.rs). Commands that start work refuse while
    /// it is on, and the mux workers hold.
    service: Arc<remote_status::Service>,
}

/// Lock a mutex, recovering the guard if a previous holder panicked. The
/// muxing state is plain data, so a stale guard after a panic elsewhere is safe to reuse.
fn lock_or_recover<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

impl AppState {
    fn mux(&self) -> std::sync::MutexGuard<'_, MuxState> {
        lock_or_recover(&self.mux_state)
    }

    fn scans(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        lock_or_recover(&self.cancelled_scans)
    }

    /// Read the stop flag without holding the lock afterwards.
    fn stop_requested(&self) -> bool {
        self.mux().stop
    }
}

impl Default for MuxState {
    fn default() -> Self {
        Self {
            running: false,
            pause: false,
            stop: false,
            queue: Vec::new(),
            settings: None,
            children: HashMap::new(),
            requeue: Vec::new(),
        }
    }
}

fn ensure_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| format!("Failed to create directory: {e}"))
}

fn read_options(path: &Path) -> Result<OptionsData, String> {
    if path.exists() {
        let content =
            fs::read_to_string(path).map_err(|e| format!("Failed to read options: {e}"))?;
        serde_json::from_str(&content).map_err(|e| format!("Failed to parse options JSON: {e}"))
    } else {
        Ok(OptionsData::default())
    }
}

fn write_options(path: &Path, options: &OptionsData) -> Result<(), String> {
    let content = serde_json::to_string_pretty(options)
        .map_err(|e| format!("Failed to encode options: {e}"))?;
    fs::write(path, content).map_err(|e| format!("Failed to write options: {e}"))
}

fn normalize_extension_list(extensions: &[String]) -> HashSet<String> {
    extensions
        .iter()
        .map(|ext| ext.trim_start_matches('.').to_ascii_lowercase())
        .filter(|ext| !ext.is_empty())
        .collect()
}

fn should_include_file(path: &Path, allowed_extensions: &HashSet<String>) -> bool {
    if allowed_extensions.is_empty() || allowed_extensions.contains("all") {
        return true;
    }
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| allowed_extensions.contains(&ext.to_ascii_lowercase()))
        .unwrap_or(false)
}

fn normalize_patterns(patterns: &[String]) -> Vec<String> {
    patterns
        .iter()
        .flat_map(|value| value.split([',', ';', '\n']))
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .collect()
}

fn wildcard_match(pattern: &str, value: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return value.contains(pattern);
    }

    let mut cursor = 0usize;
    let anchored_start = !pattern.starts_with('*');
    let anchored_end = !pattern.ends_with('*');

    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        let Some(found) = value[cursor..].find(part) else {
            return false;
        };
        if index == 0 && anchored_start && found != 0 {
            return false;
        }
        cursor += found + part.len();
    }

    if anchored_end {
        if let Some(last) = parts.iter().rev().find(|part| !part.is_empty()) {
            return value.ends_with(last);
        }
    }
    true
}

fn matches_any_pattern(path: &Path, root: &Path, patterns: &[String]) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let relative = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    patterns
        .iter()
        .any(|pattern| wildcard_match(pattern, &name) || wildcard_match(pattern, &relative))
}

pub(crate) fn hidden_command(program: &str) -> Command {
    #[cfg(target_os = "windows")]
    {
        let mut command = Command::new(program);
        command.creation_flags(CREATE_NO_WINDOW);
        return command;
    }

    #[cfg(not(target_os = "windows"))]
    {
        Command::new(program)
    }
}

pub(crate) fn tool_available(tool: &str, version_arg: &str) -> bool {
    hidden_command(tool)
        .arg(version_arg)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn mediainfo_available() -> bool {
    *MEDIAINFO_AVAILABLE.get_or_init(|| tool_available("mediainfo", "--Version"))
}

fn mkvmerge_available() -> bool {
    *MKVMERGE_AVAILABLE.get_or_init(|| tool_available("mkvmerge", "-V"))
}

/// First line of a tool's version output, for display in Settings.
fn tool_version(tool: &str, version_arg: &str) -> Option<String> {
    let output = hidden_command(tool).arg(version_arg).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next()?.trim();
    (!line.is_empty()).then(|| line.to_string())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyStatus {
    /// Stable key the UI matches on, e.g. "mkvtoolnix".
    pub id: String,
    pub name: String,
    /// Why the app needs it, shown under the name.
    pub purpose: String,
    pub available: bool,
    /// Version string when detected, else None.
    pub version: Option<String>,
    /// True when the app ships it, so the user has nothing to install.
    pub bundled: bool,
    /// Where the tool was found, when that is worth showing.
    pub path: Option<String>,
    /// Whether the app still works without it.
    pub required: bool,
    /// Official download page, opened by the Install button.
    pub download_url: String,
}

/// Where a downloaded tool is unpacked, so it survives app updates.
fn tools_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path_resolver()
        .app_local_data_dir()
        .ok_or_else(|| "Could not resolve the app data directory.".to_string())?
        .join("tools");
    fs::create_dir_all(&dir).map_err(|err| format!("Could not create {dir:?}: {err}"))?;
    Ok(dir)
}

/// Prepend our tools directory to this process's PATH, so a just-installed or
/// already-installed tool is usable without restarting.
fn register_tools_on_path(app: &AppHandle) {
    let Ok(dir) = tools_dir(app) else { return };
    let mut entries: Vec<PathBuf> = vec![dir.clone()];
    // Each tool unpacks into its own subdirectory.
    if let Ok(children) = fs::read_dir(&dir) {
        for child in children.flatten() {
            if child.path().is_dir() {
                entries.push(child.path());
            }
        }
    }
    if let Some(existing) = std::env::var_os("PATH") {
        entries.extend(std::env::split_paths(&existing));
    }
    if let Ok(joined) = std::env::join_paths(entries) {
        std::env::set_var("PATH", joined);
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Download a dependency and make it runnable. Windows-only in practice, since
/// other platforms have these tools a package manager away.
#[tauri::command]
fn install_dependency(app: AppHandle, state: State<AppState>, id: String) -> Result<String, String> {
    state.service.ensure_unlocked()?;
    #[derive(Clone, Copy)]
    enum Kind {
        Zip,
        Installer,
    }

    // Each URL is pinned to a release and its SHA-256, so what runs is exactly
    // the file checked when the pin was made. Update both together when bumping versions.
    let (url, sha256, kind, probe) = match id.as_str() {
        "mediainfo" => (
            "https://mediaarea.net/download/binary/mediainfo/26.05/MediaInfo_CLI_26.05_Windows_x64.zip",
            "f7f80620ce6d14f4995f0de6f98e3ef18ad29496db01899571152ee3311229f9",
            Kind::Zip,
            "mediainfo",
        ),
        "mkvtoolnix" => (
            "https://mkvtoolnix.download/windows/releases/101.0/mkvtoolnix-64-bit-101.0-setup.exe",
            "2a170a71da6d1aecaf513c88ca7da38f8c9877790674c4df667a7c28d52dd418",
            Kind::Installer,
            "mkvmerge",
        ),
        other => return Err(format!("No installer is configured for '{other}'.")),
    };

    let response = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|err| format!("Could not start the download: {err}"))?
        .get(url)
        .send()
        .map_err(|err| format!("Download failed: {err}"))?;
    if !response.status().is_success() {
        return Err(format!("Download failed with status {}.", response.status()));
    }
    let bytes = response
        .bytes()
        .map_err(|err| format!("Download failed: {err}"))?;

    let actual = sha256_hex(&bytes);
    if actual != sha256 {
        return Err(format!(
            "The downloaded {id} did not match the expected checksum, so it was not \
             installed. Expected {sha256}, got {actual}. Install it manually from \
             the official site or try again later."
        ));
    }

    match kind {
        Kind::Zip => {
            let target = tools_dir(&app)?.join(&id);
            // Replace rather than merge, so a failed previous attempt cannot
            // leave a half-populated directory behind.
            let _ = fs::remove_dir_all(&target);
            fs::create_dir_all(&target)
                .map_err(|err| format!("Could not create {target:?}: {err}"))?;

            let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
                .map_err(|err| format!("The download was not a readable archive: {err}"))?;
            archive
                .extract(&target)
                .map_err(|err| format!("Could not unpack the archive: {err}"))?;

            register_tools_on_path(&app);
            // The cached probe result predates this install.
            if !tool_available(probe, "--Version") && !tool_available(probe, "-V") {
                return Err(
                    "The files were unpacked but the tool still does not run. \
                     Try installing it manually."
                        .to_string(),
                );
            }
            Ok(format!("{id} installed."))
        }
        Kind::Installer => {
            let dir = tempfile::tempdir()
                .map_err(|err| format!("Could not create a temporary directory: {err}"))?;
            let path = dir.path().join("setup.exe");
            fs::write(&path, &bytes)
                .map_err(|err| format!("Could not write the installer: {err}"))?;

            // /S is the silent switch for both NSIS and Inno installers, which
            // covers every tool listed above.
            let status = hidden_command(&path.to_string_lossy())
                .arg("/S")
                .status()
                .map_err(|err| format!("Could not run the installer: {err}"))?;
            if !status.success() {
                return Err(
                    "The installer did not finish. It may need administrator rights."
                        .to_string(),
                );
            }
            Ok(format!(
                "{id} installed. Restart the app if it is not detected."
            ))
        }
    }
}

/// Live status of everything the app shells out to, rendered directly in
/// Settings so a user sees what's missing instead of guessing from an error.
#[tauri::command]
fn dependency_status(app: AppHandle) -> Vec<DependencyStatus> {
    let ffmpeg_bundled = audiosync::ffmpeg_is_bundled(&app);
    let engine = audiosync::audiosync_engine_status(app.clone(), app.state());

    vec![
        DependencyStatus {
            id: "mkvtoolnix".into(),
            name: "MKVToolNix".into(),
            purpose: "Performs the actual muxing (mkvmerge, mkvpropedit).".into(),
            // Probed live rather than cached: mkvmerge_available() is a OnceLock,
            // which would keep reporting missing after an install from Settings.
            available: tool_available("mkvmerge", "-V"),
            version: tool_version("mkvmerge", "-V"),
            bundled: false,
            path: None,
            required: true,
            download_url: "https://mkvtoolnix.download/downloads.html".into(),
        },
        DependencyStatus {
            id: "mediainfo".into(),
            name: "MediaInfo CLI".into(),
            purpose: "Reads track details from your files.".into(),
            available: tool_available("mediainfo", "--Version"),
            version: tool_version("mediainfo", "--Version"),
            bundled: false,
            path: None,
            required: true,
            download_url: "https://mediaarea.net/en/MediaInfo/Download/Windows".into(),
        },
        DependencyStatus {
            id: "ffmpeg".into(),
            name: "FFmpeg".into(),
            purpose: "Decodes audio for delay measurement.".into(),
            available: audiosync::ffmpeg_available_for(&app),
            version: tool_version(&audiosync::ffmpeg_tool(&app, "ffmpeg"), "-version"),
            bundled: ffmpeg_bundled,
            path: audiosync::ffmpeg_pair(&app).map(|pair| pair.ffmpeg.to_string_lossy().to_string()),
            required: false,
            download_url: "https://www.gyan.dev/ffmpeg/builds/".into(),
        },
        DependencyStatus {
            id: "audiosync".into(),
            name: "Audio analysis engine".into(),
            purpose: "Measures how far a dub drifts from the video.".into(),
            available: engine.engine_available,
            // The AudioSyncMaster release this engine was built from. Both
            // apps must show the same one to be expected to agree.
            version: engine.engine_version.clone(),
            bundled: engine.engine_available,
            path: None,
            required: false,
            download_url: "https://github.com/AdkHex/AudioSyncMaster".into(),
        },
    ]
}

fn file_info_cache() -> &'static Mutex<HashMap<String, serde_json::Value>> {
    FILE_INFO_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Raw `mkvmerge -J` output, keyed by path, size and mtime. Separate from
/// FILE_INFO_CACHE, which stores the app's own parsed shape, not the raw probe.
fn mkvmerge_info_cache() -> &'static Mutex<HashMap<String, serde_json::Value>> {
    static MKVMERGE_INFO_CACHE: OnceLock<Mutex<HashMap<String, serde_json::Value>>> =
        OnceLock::new();
    MKVMERGE_INFO_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn build_file_cache_key(
    path: &Path,
    metadata: &fs::Metadata,
    file_type: &str,
    include_tracks: bool,
) -> String {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|timestamp| timestamp.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    format!(
        "{}|{}|{}|{}|{}",
        path.to_string_lossy(),
        metadata.len(),
        modified,
        file_type,
        include_tracks
    )
}

fn get_cached_file_info(cache_key: &str) -> Option<serde_json::Value> {
    file_info_cache()
        .lock()
        .ok()
        .and_then(|cache| cache.get(cache_key).cloned())
}

fn put_cached_file_info(cache_key: String, value: &serde_json::Value) {
    if let Ok(mut cache) = file_info_cache().lock() {
        cache.insert(cache_key, value.clone());
    }
}

/// Probe a file with `mkvmerge -J`, caching by path, size and mtime since a
/// batch typically attaches the same external file to every job.
fn get_mkvmerge_info(path: &Path) -> Option<serde_json::Value> {
    if !mkvmerge_available() {
        return None;
    }

    let cache_key = fs::metadata(path).ok().map(|metadata| {
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("{}|{}|{modified}", path.to_string_lossy(), metadata.len())
    });

    if let Some(key) = &cache_key {
        if let Ok(cache) = mkvmerge_info_cache().lock() {
            if let Some(cached) = cache.get(key) {
                return Some(cached.clone());
            }
        }
    }

    let output = hidden_command("mkvmerge")
        .arg("-J")
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;

    if let Some(key) = cache_key {
        if let Ok(mut cache) = mkvmerge_info_cache().lock() {
            cache.insert(key, value.clone());
        }
    }
    Some(value)
}

/// Format a length in seconds as the `HH:MM:SS` string the UI displays.
fn format_duration(seconds: f64) -> String {
    let total_seconds = seconds.round() as u64;
    format!(
        "{:02}:{:02}:{:02}",
        total_seconds / 3600,
        (total_seconds % 3600) / 60,
        total_seconds % 60
    )
}

fn parse_mkvmerge_duration_seconds(mkvmerge: &serde_json::Value) -> Option<f64> {
    let duration = mkvmerge
        .get("container")?
        .get("properties")?
        .get("duration")?;
    // mkvmerge ALWAYS returns duration in nanoseconds as a u64 integer
    // Convert to seconds for display
    let nanoseconds = if let Some(value) = duration.as_u64() {
        value as f64
    } else if let Some(value) = duration.as_i64() {
        value as f64
    } else if let Some(value) = duration.as_f64() {
        // If it's a float, check if it's already in seconds or nanoseconds
        // mkvmerge typically uses u64, but handle float case
        if value > 1_000_000_000.0 {
            value // Already in nanoseconds
        } else {
            value * 1_000_000_000.0 // Convert seconds to nanoseconds
        }
    } else if let Some(value) = duration.as_str() {
        // Parse string - mkvmerge always uses nanoseconds
        value.parse::<f64>().ok()?
    } else {
        return None;
    };

    // Convert nanoseconds to seconds
    let seconds = nanoseconds / 1_000_000_000.0;

    // Ensure seconds is reasonable (not negative, not more than 24 hours for most videos)
    if seconds < 0.0 || !seconds.is_finite() || seconds > 86400.0 * 365.0 {
        return None;
    }

    Some(seconds)
}

fn parse_mkvmerge_tracks(mkvmerge: &serde_json::Value) -> Vec<TrackInfo> {
    let mut tracks = Vec::new();
    let Some(track_items) = mkvmerge.get("tracks").and_then(|t| t.as_array()) else {
        return tracks;
    };
    for track in track_items {
        let track_type = track
            .get("type")
            .and_then(|t| t.as_str())
            .unwrap_or("unknown");
        let mapped_type = match track_type {
            "video" => "video",
            "audio" => "audio",
            "subtitles" => "subtitle",
            _ => "unknown",
        };
        if mapped_type == "unknown" {
            continue;
        }
        let track_id = track
            .get("id")
            .map(|value| value.to_string())
            .unwrap_or_else(|| "0".to_string());
        let codec = track
            .get("codec")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let properties = track.get("properties");
        let language = properties
            .and_then(|p| p.get("language"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let name = properties
            .and_then(|p| p.get("track_name"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let is_default = properties
            .and_then(|p| p.get("default_track"))
            .and_then(|v| v.as_bool());
        let is_forced = properties
            .and_then(|p| p.get("forced_track"))
            .and_then(|v| v.as_bool());

        // Extract bitrate (in bits per second) - mkvmerge may use different field names
        // Try multiple possible field names: bit_rate, tag_bps, or calculate from properties
        let bitrate = properties.and_then(|p| {
            // First try bit_rate (most common)
            if let Some(v) = p.get("bit_rate") {
                if let Some(value) = v.as_u64() {
                    return Some(value);
                } else if let Some(value) = v.as_f64() {
                    return Some(value as u64);
                } else if let Some(value) = v.as_str() {
                    if let Ok(parsed) = value.parse::<u64>() {
                        return Some(parsed);
                    }
                }
            }
            // Try tag_bps (sometimes used for audio tracks)
            if let Some(v) = p.get("tag_bps") {
                if let Some(value) = v.as_u64() {
                    return Some(value);
                } else if let Some(value) = v.as_f64() {
                    return Some(value as u64);
                } else if let Some(value) = v.as_str() {
                    if let Ok(parsed) = value.parse::<u64>() {
                        return Some(parsed);
                    }
                }
            }
            // For audio tracks, try calculating from audio properties if available
            if mapped_type == "audio" {
                let bits_per_sample = p
                    .get("audio_bits_per_sample")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(16);
                let sample_rate = p
                    .get("audio_sampling_frequency")
                    .and_then(|v| v.as_u64())
                    .or_else(|| {
                        p.get("audio_sampling_frequency")
                            .and_then(|v| v.as_f64())
                            .map(|f| f as u64)
                    });
                let channels = p.get("audio_channels").and_then(|v| v.as_u64());

                if let (Some(sr), Some(ch)) = (sample_rate, channels) {
                    // Calculate raw PCM bitrate (not compressed, but gives an estimate)
                    return Some(bits_per_sample * sr * ch);
                }
            }
            None
        });
        let channels = properties.and_then(|p| p.get("audio_channels")).and_then(|v| v.as_u64());

        tracks.push(TrackInfo {
            id: track_id,
            track_type: mapped_type.to_string(),
            codec,
            language,
            name,
            is_default,
            is_forced,
            bitrate,
            channels,
            action: Some("keep".to_string()),
        });
    }
    tracks
}

fn get_mediainfo(path: &Path) -> Option<serde_json::Value> {
    if !mediainfo_available() {
        return None;
    }
    let output = hidden_command("mediainfo")
        .arg("--Output=JSON")
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

fn parse_duration_seconds(mediainfo: &serde_json::Value) -> Option<f64> {
    let tracks = mediainfo.get("media")?.get("track")?.as_array()?;
    for track in tracks {
        if track.get("@type")?.as_str()? == "General" {
            if let Some(duration) = track.get("Duration") {
                // mediainfo JSON output returns duration in seconds as a string (e.g., "7749.320")
                let duration_str = duration.as_str()?;

                // First try parsing as seconds (most common for mediainfo JSON)
                if let Ok(seconds) = duration_str.trim().parse::<f64>() {
                    return Some(seconds);
                }

                // Try parsing as HH:MM:SS.mmm format
                if duration_str.contains(':') {
                    let parts: Vec<&str> = duration_str.split(':').collect();
                    if parts.len() >= 3 {
                        if let (Ok(h), Ok(m), Ok(s)) = (
                            parts[0].parse::<f64>(),
                            parts[1].parse::<f64>(),
                            parts[2].parse::<f64>(),
                        ) {
                            return Some(h * 3600.0 + m * 60.0 + s);
                        }
                    }
                }
            }
        }
    }
    None
}

fn parse_video_fps(mediainfo: &serde_json::Value) -> Option<f64> {
    let tracks = mediainfo.get("media")?.get("track")?.as_array()?;
    for track in tracks {
        if track.get("@type")?.as_str()? == "Video" {
            let value = track
                .get("FrameRate")
                .or_else(|| track.get("FrameRate_Original"))
                .or_else(|| track.get("FrameRate_Nominal"));
            if let Some(v) = value.and_then(|v| v.as_str()) {
                let cleaned: String = v
                    .chars()
                    .filter(|c| c.is_ascii_digit() || *c == '.')
                    .collect();
                if let Ok(parsed) = cleaned.parse::<f64>() {
                    return Some(parsed);
                }
            } else if let Some(v) = value.and_then(|v| v.as_f64()) {
                return Some(v);
            } else if let Some(v) = value.and_then(|v| v.as_u64()) {
                return Some(v as f64);
            }
        }
    }
    None
}

fn parse_bitrate_value(value: &serde_json::Value) -> Option<u64> {
    if let Some(v) = value.as_u64() {
        return Some(v);
    }
    if let Some(v) = value.as_f64() {
        return Some(v as u64);
    }
    if let Some(v) = value.as_str() {
        // Strip non-digits (e.g., "3 455 kb/s" -> "3455")
        let digits: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            if let Ok(parsed) = digits.parse::<u64>() {
                // If mediainfo already returns bits per second, keep as-is.
                // If it returns kbps, it will be a small number; normalize to bps.
                if parsed < 10_000 {
                    return Some(parsed * 1000);
                }
                return Some(parsed);
            }
        }
    }
    None
}

fn parse_tracks(mediainfo: &serde_json::Value) -> Vec<TrackInfo> {
    let mut tracks = Vec::new();
    let Some(track_items) = mediainfo
        .get("media")
        .and_then(|m| m.get("track"))
        .and_then(|t| t.as_array())
    else {
        return tracks;
    };

    for (index, track) in track_items.iter().enumerate() {
        let track_type = track
            .get("@type")
            .and_then(|t| t.as_str())
            .unwrap_or("Unknown");
        let mapped_type = match track_type {
            "Video" => "video",
            "Audio" => "audio",
            "Text" => "subtitle",
            "Menu" => "chapter",
            _ => "unknown",
        };
        if mapped_type == "unknown" {
            continue;
        }
        let codec = track
            .get("Format")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let language = track
            .get("Language")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let name = track
            .get("Title")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let is_default = track
            .get("Default")
            .and_then(|v| v.as_str())
            .map(|v| v.eq_ignore_ascii_case("Yes"));
        let is_forced = track
            .get("Forced")
            .and_then(|v| v.as_str())
            .map(|v| v.eq_ignore_ascii_case("Yes"));

        // Extract bitrate from mediainfo (in bits per second)
        // mediainfo can provide bitrate as "BitRate" or "BitRate_Mode" + "BitRate"
        let bitrate = track
            .get("BitRate")
            .and_then(parse_bitrate_value)
            .or_else(|| track.get("BitRate_Maximum").and_then(parse_bitrate_value));
        // MediaInfo gives "6", or "8 / 6" for a core and its extension: the first is the full count.
        let channels = track
            .get("Channels")
            .and_then(|v| v.as_str())
            .and_then(|v| v.split('/').next())
            .and_then(|v| v.trim().parse::<u64>().ok());

        tracks.push(TrackInfo {
            id: (index + 1).to_string(),
            track_type: mapped_type.to_string(),
            codec,
            language,
            name,
            is_default,
            is_forced,
            bitrate,
            channels,
            action: Some("keep".to_string()),
        });
    }

    tracks
}

fn parse_external_track_id(mediainfo: &serde_json::Value, track_type: &str) -> Option<u64> {
    let tracks = mediainfo.get("media")?.get("track")?.as_array()?;
    for track in tracks {
        if track.get("@type")?.as_str()? != track_type {
            continue;
        }
        if let Some(id_val) = track.get("ID") {
            if let Some(v) = id_val.as_u64() {
                if v > 0 {
                    return Some(v);
                }
            }
            if let Some(v) = id_val.as_f64() {
                let parsed = v as u64;
                if parsed > 0 {
                    return Some(parsed);
                }
            }
            if let Some(v) = id_val.as_str() {
                let digits: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
                if let Ok(parsed) = digits.parse::<u64>() {
                    if parsed > 0 {
                        return Some(parsed);
                    }
                }
            }
        }
    }
    None
}

fn parse_external_track_id_mkvmerge(mkvmerge: &serde_json::Value, track_type: &str) -> Option<u64> {
    let tracks = mkvmerge.get("tracks")?.as_array()?;
    for track in tracks {
        let mkv_type = track.get("type")?.as_str()?;
        let mapped = match mkv_type {
            "audio" => "Audio",
            "subtitles" => "Text",
            "video" => "Video",
            _ => "Unknown",
        };
        if mapped != track_type {
            continue;
        }
        if let Some(id_val) = track.get("id") {
            if let Some(v) = id_val.as_u64() {
                return Some(v);
            }
            if let Some(v) = id_val.as_i64() {
                return Some(v as u64);
            }
            if let Some(v) = id_val.as_str() {
                let digits: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
                if let Ok(parsed) = digits.parse::<u64>() {
                    return Some(parsed);
                }
            }
        }
    }
    None
}

fn parse_external_track_ids_mkvmerge(mkvmerge: &serde_json::Value, track_type: &str) -> Vec<u64> {
    let mut ids = Vec::new();
    let Some(tracks) = mkvmerge.get("tracks").and_then(|v| v.as_array()) else {
        return ids;
    };
    for track in tracks {
        let mkv_type = match track.get("type").and_then(|v| v.as_str()) {
            Some(value) => value,
            None => continue,
        };
        let mapped = match mkv_type {
            "audio" => "Audio",
            "subtitles" => "Text",
            "video" => "Video",
            _ => "Unknown",
        };
        if mapped != track_type {
            continue;
        }
        let id = track.get("id").and_then(|id_val| {
            if let Some(v) = id_val.as_u64() {
                return Some(v);
            }
            if let Some(v) = id_val.as_i64() {
                return Some(v as u64);
            }
            if let Some(v) = id_val.as_str() {
                let digits: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
                if let Ok(parsed) = digits.parse::<u64>() {
                    return Some(parsed);
                }
            }
            None
        });
        if let Some(id) = id {
            ids.push(id);
        }
    }
    ids
}

fn generate_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::from_secs(0))
        .as_millis();
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{}-{}", prefix, timestamp, counter)
}

fn scan_files(request: &ScanRequest) -> Result<Vec<PathBuf>, String> {
    let mut results = Vec::new();
    let allowed_extensions = normalize_extension_list(&request.extensions);
    let root = Path::new(&request.folder);
    let include_patterns = normalize_patterns(&request.include_patterns);
    let exclude_patterns = normalize_patterns(&request.exclude_patterns);
    let ignore_patterns = normalize_patterns(&request.ignore_patterns);
    if !root.exists() {
        return Err(format!("Source folder does not exist: {}", request.folder));
    }
    if !root.is_dir() {
        return Err(format!("Source path is not a folder: {}", request.folder));
    }
    let walker = WalkDir::new(&request.folder)
        .follow_links(true)
        .max_depth(if request.recursive { usize::MAX } else { 1 });

    for entry in walker.into_iter().filter_map(|e| e.ok()) {
        let path = entry.path();
        if !ignore_patterns.is_empty() && matches_any_pattern(path, root, &ignore_patterns) {
            continue;
        }
        if path.is_file()
            && should_include_file(path, &allowed_extensions)
            && (include_patterns.is_empty() || matches_any_pattern(path, root, &include_patterns))
            && !matches_any_pattern(path, root, &exclude_patterns)
        {
            results.push(path.to_path_buf());
        }
    }

    Ok(results)
}

fn scan_cancelled(state: &AppState, scan_id: &str) -> bool {
    state.scans().contains(scan_id)
}

fn clear_scan_cancel(state: &AppState, scan_id: &str) {
    state.scans().remove(scan_id);
}

fn build_file_info(
    path: &Path,
    file_type: &str,
    include_tracks: bool,
) -> Result<serde_json::Value, String> {
    let metadata =
        fs::metadata(path).map_err(|e| format!("Failed to read metadata for {:?}: {e}", path))?;
    let cache_key = build_file_cache_key(path, &metadata, file_type, include_tracks);
    if let Some(cached) = get_cached_file_info(&cache_key) {
        return Ok(cached);
    }
    let size = metadata.len();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string());
    let full_path = path.to_string_lossy().to_string();
    let id = generate_id(file_type);

    let value = if file_type == "video" && !include_tracks {
        let video = VideoFileInfo {
            id,
            name,
            path: full_path,
            size,
            duration: None,
            duration_seconds: None,
            fps: None,
            status: "pending".to_string(),
            tracks: Vec::new(),
        };
        serde_json::to_value(video).map_err(|e| format!("Serialize error: {e}"))?
    } else if file_type == "video" {
        let (mkvmerge_info, mediainfo) = rayon::join(
            || get_mkvmerge_info(path),
            || get_mediainfo(path),
        );
        let duration_seconds = mkvmerge_info
            .as_ref()
            .and_then(parse_mkvmerge_duration_seconds)
            .or_else(|| mediainfo.as_ref().and_then(parse_duration_seconds));
        let duration = duration_seconds.map(format_duration);
        let fps = mediainfo.as_ref().and_then(parse_video_fps);
        let mut tracks = if include_tracks {
            if let Some(info) = mkvmerge_info.as_ref() {
                parse_mkvmerge_tracks(info)
            } else {
                mediainfo.as_ref().map(parse_tracks).unwrap_or_default()
            }
        } else {
            Vec::new()
        };

        // If we have mediainfo, supplement missing bitrate data for audio tracks
        if let Some(mi) = mediainfo.as_ref() {
            let mi_tracks = parse_tracks(mi);
            let mi_audio_tracks: Vec<_> = mi_tracks
                .iter()
                .filter(|t| t.track_type == "audio")
                .collect();

            // Build a list of audio track IDs first to avoid borrow conflicts
            let audio_track_ids: Vec<String> = tracks
                .iter()
                .filter(|t| t.track_type == "audio")
                .map(|t| t.id.clone())
                .collect();

            // Prefer mediainfo bitrate for audio tracks (more accurate for VBR)
            for track in tracks.iter_mut() {
                if track.track_type == "audio" {
                    if let Some(idx) = audio_track_ids.iter().position(|id| id == &track.id) {
                        if let Some(mi_track) = mi_audio_tracks.get(idx) {
                            if mi_track.bitrate.is_some() {
                                track.bitrate = mi_track.bitrate;
                            }
                        }
                    }
                }
            }
        }

        let video = VideoFileInfo {
            id,
            name,
            path: full_path,
            size,
            duration,
            duration_seconds,
            fps,
            status: "pending".to_string(),
            tracks,
        };
        serde_json::to_value(video).map_err(|e| format!("Serialize error: {e}"))?
    } else {
        let normalized_file_type = match file_type {
            "chapter" | "attachment" | "audio" | "subtitle" => file_type.to_string(),
            _ => {
                eprintln!(
                    "Warning: Unexpected file_type '{}' for file {:?}, using as-is",
                    file_type, path
                );
                file_type.to_string()
            }
        };

        let (mkvmerge_info, mediainfo) = if normalized_file_type == "audio" || normalized_file_type == "subtitle" {
            rayon::join(
                || get_mkvmerge_info(path),
                || get_mediainfo(path),
            )
        } else {
            (None, None)
        };
        let (bitrate, duration_seconds, track_id) = if let Some(mi) = mediainfo.as_ref() {
            let tracks = parse_tracks(mi);
            let audio_track = tracks.iter().find(|t| t.track_type == "audio");
            let bitrate = audio_track.and_then(|t| t.bitrate);
            // mediainfo reports no General duration for some raw elementary
            // streams (a bare .aac among them); fall back to mkvmerge, which does probe them.
            let duration_seconds = parse_duration_seconds(mi).or_else(|| {
                mkvmerge_info
                    .as_ref()
                    .and_then(parse_mkvmerge_duration_seconds)
            });
            let track_id = if normalized_file_type == "audio" {
                mkvmerge_info
                    .as_ref()
                    .and_then(|mkv| parse_external_track_id_mkvmerge(mkv, "Audio"))
                    .or_else(|| parse_external_track_id(mi, "Audio"))
            } else {
                mkvmerge_info
                    .as_ref()
                    .and_then(|mkv| parse_external_track_id_mkvmerge(mkv, "Text"))
                    .or_else(|| parse_external_track_id(mi, "Text"))
            };
            let track_id = track_id.filter(|id| *id > 0);
            (bitrate, duration_seconds, track_id)
        } else {
            let track_id = if normalized_file_type == "audio" {
                mkvmerge_info
                    .as_ref()
                    .and_then(|mkv| parse_external_track_id_mkvmerge(mkv, "Audio"))
            } else {
                mkvmerge_info
                    .as_ref()
                    .and_then(|mkv| parse_external_track_id_mkvmerge(mkv, "Text"))
            };
            let track_id = track_id.filter(|id| *id > 0);
            let duration_seconds = mkvmerge_info
                .as_ref()
                .and_then(parse_mkvmerge_duration_seconds);
            (None, duration_seconds, track_id)
        };
        let duration = duration_seconds.map(format_duration);

        let mut tracks = if include_tracks {
            if let Some(info) = mkvmerge_info.as_ref() {
                parse_mkvmerge_tracks(info)
            } else if let Some(mi) = mediainfo.as_ref() {
                parse_tracks(mi)
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        if normalized_file_type == "audio" {
            tracks.retain(|t| t.track_type == "audio" || t.track_type == "subtitle");
        } else if normalized_file_type == "subtitle" {
            tracks.retain(|t| t.track_type == "subtitle");
        }

        let external = ExternalFileInfo {
            id,
            name,
            path: full_path,
            file_type: normalized_file_type,
            source: None,
            language: None,
            track_name: None,
            delay: None,
            is_default: None,
            is_forced: None,
            mux_after: None,
            matched_video_id: None,
            size: Some(size),
            bitrate,
            duration,
            duration_seconds,
            track_id,
            tracks,
            included_track_ids: None,
            include_subtitles: None,
            included_subtitle_track_ids: None,
            included_subtitles_default: None,
            included_subtitles_forced: None,
            included_subtitles_first: None,
            track_overrides: HashMap::new(),
            stretch: None,
            apply_language: true,
        };
        serde_json::to_value(external)
            .map_err(|e| format!("Serialize error for {:?}: {e}", path))?
    };

    put_cached_file_info(cache_key, &value);
    Ok(value)
}

#[tauri::command]
fn get_app_paths(state: State<AppState>) -> Result<AppPaths, String> {
    Ok(state.paths.clone())
}

#[tauri::command]
fn load_options(state: State<AppState>) -> Result<OptionsData, String> {
    let options = read_options(&state.paths.options_path)?;
    write_options(&state.paths.options_path, &options)?;
    Ok(options)
}

#[tauri::command]
fn save_options(state: State<AppState>, options: OptionsData) -> Result<(), String> {
    write_options(&state.paths.options_path, &options)
}

#[tauri::command]
fn scan_media(state: State<AppState>, request: ScanRequest) -> Result<Vec<serde_json::Value>, String> {
    state.service.ensure_unlocked()?;
    let files = scan_files(&request)?;
    let results = files
        .par_iter()
        .filter_map(|path| {
            match build_file_info(path, &request.file_type, request.include_tracks) {
                Ok(file_info) => Some(file_info),
                Err(error) => {
                    eprintln!("Failed to process file {:?}: {}", path, error);
                    None
                }
            }
        })
        .collect();
    Ok(results)
}

#[tauri::command]
fn inspect_paths(state: State<AppState>, request: InspectRequest) -> Result<Vec<serde_json::Value>, String> {
    state.service.ensure_unlocked()?;
    let paths: Vec<PathBuf> = request.paths.into_iter().map(PathBuf::from).collect();
    let results = paths
        .par_iter()
        .filter(|path| path.is_file())
        .filter_map(|path| {
            match build_file_info(path, &request.file_type, request.include_tracks) {
                Ok(file_info) => Some(file_info),
                Err(error) => {
                    eprintln!("Failed to inspect file {:?}: {}", path, error);
                    None
                }
            }
        })
        .collect();
    Ok(results)
}

#[tauri::command]
fn inspect_paths_stream(
    state: State<AppState>,
    window: tauri::Window,
    request: InspectStreamRequest,
) -> Result<(), String> {
    state.service.ensure_unlocked()?;
    let scan_id = request.scan_id.clone();
    clear_scan_cancel(&state, &scan_id);
    let file_type = request.file_type.clone();
    let include_tracks = request.include_tracks;
    let total = request.paths.len();
    if total == 0 {
        let payload = InspectStreamChunkEvent {
            scan_id: scan_id.clone(),
            processed: 0,
            total: 0,
            items: Vec::new(),
        };
        let _ = window.emit("inspect-paths-stream-chunk", payload);
        let _ = window.emit(
            "inspect-paths-stream-done",
            InspectStreamDoneEvent { scan_id, total: 0 },
        );
        return Ok(());
    }

    let batch_size = request.batch_size.unwrap_or(8).max(1);
    let all_paths: Vec<PathBuf> = request.paths.into_iter().map(PathBuf::from).collect();
    let mut processed = 0usize;

    for chunk in all_paths.chunks(batch_size) {
        if scan_cancelled(&state, &scan_id) {
            clear_scan_cancel(&state, &scan_id);
            let _ = window.emit(
                "inspect-paths-stream-done",
                InspectStreamDoneEvent {
                    scan_id: scan_id.clone(),
                    total: processed,
                },
            );
            return Ok(());
        }

        let items: Vec<serde_json::Value> = chunk
            .par_iter()
            .filter(|path| path.is_file())
            .filter_map(
                |path| match build_file_info(path, &file_type, include_tracks) {
                    Ok(file_info) => Some(file_info),
                    Err(error) => {
                        eprintln!("Failed to inspect file {:?}: {}", path, error);
                        None
                    }
                },
            )
            .collect();

        processed = (processed + chunk.len()).min(total);
        let payload = InspectStreamChunkEvent {
            scan_id: scan_id.clone(),
            processed,
            total,
            items,
        };
        if let Err(error) = window.emit("inspect-paths-stream-chunk", payload) {
            let message = format!("Failed to emit scan chunk: {error}");
            let _ = window.emit(
                "inspect-paths-stream-error",
                InspectStreamErrorEvent {
                    scan_id: scan_id.clone(),
                    message: message.clone(),
                },
            );
            return Err(message);
        }
    }

    let _ = window.emit(
        "inspect-paths-stream-done",
        InspectStreamDoneEvent { scan_id, total },
    );

    Ok(())
}

#[tauri::command]
fn cancel_scan(state: State<AppState>, scan_id: String) -> Result<(), String> {
    state.scans().insert(scan_id);
    Ok(())
}

/// Serializes all log writes; without it, concurrent worker threads interleave
/// lines mid-write and the log becomes unparseable.
static LOG_WRITE_LOCK: Mutex<()> = Mutex::new(());

fn write_log_line(paths: &AppPaths, line: &str) -> Result<(), String> {
    let _guard = lock_or_recover(&LOG_WRITE_LOCK);
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&paths.log_path)
        .map_err(|e| format!("Failed to open log file: {e}"))?;
    // Single write_all so the line and its newline reach the file together.
    file.write_all(format!("{line}\n").as_bytes())
        .map_err(|e| format!("Failed to write log: {e}"))
}

fn clear_log(paths: &AppPaths) -> Result<(), String> {
    let _guard = lock_or_recover(&LOG_WRITE_LOCK);
    File::create(&paths.log_path).map_err(|e| format!("Failed to create log file: {e}"))?;
    Ok(())
}

fn get_output_paths(job: &MuxJobRequest, settings: &MuxSettings) -> (PathBuf, PathBuf, bool) {
    let video_path = PathBuf::from(&job.video.path);
    let source_dir = video_path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let output_dir = if settings.destination_dir.trim().is_empty() {
        source_dir.clone()
    } else {
        PathBuf::from(&settings.destination_dir)
    };
    let file_stem = video_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let output_stem = match job.output_name.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => sanitize_file_stem(name),
        None => render_output_template(settings.output_naming_pattern.as_deref(), &job.video, file_stem),
    };
    let overwrite_mode = settings.destination_dir.trim().is_empty() || settings.overwrite_source;

    if overwrite_mode {
        // Nanosecond clock plus a per-process counter: nanoseconds alone can
        // still repeat on coarse clocks, so the counter guarantees uniqueness.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::from_secs(0))
            .as_nanos();
        let sequence = TEMP_OUTPUT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp_name = format!("{}#{}-{}.mkv", output_stem, nanos, sequence);
        let output_path = output_dir.join(temp_name);
        let final_path = output_dir.join(format!("{}.mkv", output_stem));
        (output_path, final_path, true)
    } else {
        let output_path = output_dir.join(format!("{}.mkv", output_stem));
        (output_path.clone(), output_path, false)
    }
}

fn sanitize_file_stem(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|ch| match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            ch if ch.is_control() => '_',
            ch => ch,
        })
        .collect();
    let trimmed = sanitized.trim().trim_matches('.').to_string();
    if trimmed.is_empty() {
        "output".to_string()
    } else {
        trimmed
    }
}

fn render_output_template(pattern: Option<&str>, video: &VideoFileInfo, original_stem: &str) -> String {
    let raw_pattern = pattern
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("{original_filename}");
    let extension = Path::new(&video.name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("mkv");
    let rendered = raw_pattern
        .replace("{original_filename}", original_stem)
        .replace("{filename}", original_stem)
        .replace("{name}", original_stem)
        .replace("{extension}", extension)
        .replace("{id}", &video.id);
    sanitize_file_stem(&rendered)
}

fn compute_crc(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("Failed to open file for CRC: {e}"))?;
    let mut hasher = Hasher::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| format!("Failed to read file: {e}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:08X}", hasher.finalize()))
}

fn file_name_with_crc(path: &Path, crc: &str) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output.mkv");
    // strip_suffix, not trim_end_matches: the latter strips *every* trailing
    // ".mkv", turning "Show.mkv.mkv" into "Show".
    let file_stem = file_name.strip_suffix(".mkv").unwrap_or(file_name);
    path.with_file_name(format!("{} [{}].mkv", file_stem, crc))
}

fn file_name_without_crc(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output.mkv");
    // Only the extension: replacing every ".mkv" in the name would also eat the
    // text of a title that happens to contain it.
    let cleaned = file_name.strip_suffix(".mkv").unwrap_or(file_name).to_string();
    let sanitized = if let Some(index) = cleaned.rfind('[') {
        cleaned[..index].trim().to_string()
    } else {
        cleaned
    };
    path.with_file_name(format!("{}.mkv", sanitized))
}

fn check_free_space(path: &Path, required_bytes: u64) -> Result<(), String> {
    let available = available_space(path).map_err(|e| format!("Failed to read free space: {e}"))?;
    if available < required_bytes {
        return Err(format!(
            "Not enough free space. Required: {} bytes",
            required_bytes
        ));
    }
    Ok(())
}

fn destination_dir_for_job(job: &MuxJobRequest, settings: &MuxSettings) -> PathBuf {
    if settings.destination_dir.trim().is_empty() {
        PathBuf::from(&job.video.path)
            .parent()
            .unwrap_or(Path::new("."))
            .to_path_buf()
    } else {
        PathBuf::from(&settings.destination_dir)
    }
}

fn ensure_output_dir(path: &Path) -> Result<(), String> {
    if path.exists() {
        if path.is_dir() {
            return Ok(());
        }
        return Err(format!(
            "Output destination exists but is not a folder: {}",
            path.to_string_lossy()
        ));
    }
    fs::create_dir_all(path).map_err(|e| {
        format!(
            "Failed to create output destination {}: {e}",
            path.to_string_lossy()
        )
    })
}

fn emit_job_error(
    app: &AppHandle,
    state: &AppState,
    settings: &MuxSettings,
    job_id: &str,
    message: &str,
    error: String,
) {
    emit_progress(
        app,
        MuxProgressEvent {
            job_id: job_id.to_string(),
            status: "error".to_string(),
            progress: 0,
            message: Some(message.to_string()),
            size_after: None,
            error_message: Some(error),
        },
    );
    if settings.abort_on_errors {
        abort_mux_queue(state);
    }
}

fn abort_mux_queue(state: &AppState) {
    // Drain child handles under the state lock, then release it before killing
    // anything -- matches the lock order wait_for_child_or_stop uses.
    let handles: Vec<Arc<Mutex<Child>>> = {
        let mut mux_state = state.mux();
        mux_state.stop = true;
        mux_state.pause = false;
        mux_state.queue.clear();
        mux_state.requeue.clear();
        mux_state.children.drain().map(|(_, handle)| handle).collect()
    };

    for handle in handles {
        let mut child = lock_or_recover(&handle);
        let _ = child.kill();
    }
}

fn unique_backup_path(source: &Path) -> PathBuf {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::from_secs(0))
        .as_nanos();
    let file_name = source
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("source.mkv");
    source.with_file_name(format!("{file_name}.mkvbatchmux-backup-{timestamp}"))
}

/// Replace the source file with the muxed output. `Ok(Some(warning))` means the
/// replace succeeded but the backup copy could not be deleted -- untidy, not a failure.
fn safe_replace_source(
    source: &Path,
    output: &Path,
    final_path: &Path,
) -> Result<Option<String>, String> {
    if !output.exists() {
        return Err(format!(
            "Muxed output was not created: {}",
            output.to_string_lossy()
        ));
    }
    if source == output {
        return Err("Refusing to replace source with the same temporary output path.".to_string());
    }

    let backup_path = unique_backup_path(source);
    fs::rename(source, &backup_path).map_err(|e| {
        format!(
            "Failed to move source to backup before overwrite: {} -> {} ({e})",
            source.to_string_lossy(),
            backup_path.to_string_lossy()
        )
    })?;

    if let Err(rename_error) = fs::rename(output, final_path) {
        let restore_result = fs::rename(&backup_path, source);
        return Err(match restore_result {
            Ok(()) => format!(
                "Failed to move muxed output into place; original source was restored. {} -> {} ({rename_error})",
                output.to_string_lossy(),
                final_path.to_string_lossy()
            ),
            Err(restore_error) => format!(
                "Failed to move muxed output into place and failed to restore backup. Output: {}, backup: {}, restore error: {restore_error}, rename error: {rename_error}",
                output.to_string_lossy(),
                backup_path.to_string_lossy()
            ),
        });
    }

    Ok(fs::remove_file(&backup_path).err().map(|e| {
        format!(
            "Muxed file replaced the source, but the backup could not be removed: {} ({e})",
            backup_path.to_string_lossy()
        )
    }))
}

fn rename_final_output(current: &Path, target: &Path) -> Result<PathBuf, String> {
    if current == target {
        return Ok(current.to_path_buf());
    }
    if target.exists() {
        fs::remove_file(target).map_err(|e| {
            format!(
                "Failed to remove existing target before rename: {} ({e})",
                target.to_string_lossy()
            )
        })?;
    }
    fs::rename(current, target).map_err(|e| {
        format!(
            "Failed to rename output {} -> {}: {e}",
            current.to_string_lossy(),
            target.to_string_lossy()
        )
    })?;
    Ok(target.to_path_buf())
}

fn collect_track_ids_by_language(
    tracks: &[TrackInfo],
    track_type: &str,
    languages: &[String],
) -> Vec<usize> {
    let mut ids = Vec::new();
    for (index, track) in tracks.iter().enumerate() {
        if track.track_type != track_type {
            continue;
        }
        if let Some(language) = &track.language {
            if languages
                .iter()
                .any(|lang| lang.eq_ignore_ascii_case(language))
            {
                if let Ok(parsed) = track.id.parse::<usize>() {
                    ids.push(parsed);
                } else {
                    ids.push(index);
                }
            }
        }
    }
    ids
}

fn parse_track_id(track: &TrackInfo, index: usize) -> usize {
    track.id.parse::<usize>().unwrap_or(index)
}

fn is_track_removed(track: &TrackInfo) -> bool {
    matches!(track.action.as_deref(), Some("remove"))
}

fn collect_track_ids_by_action(tracks: &[TrackInfo], track_type: &str) -> (Vec<usize>, bool) {
    let mut ids = Vec::new();
    let mut has_removed = false;
    for (index, track) in tracks.iter().enumerate() {
        if track.track_type != track_type {
            continue;
        }
        if is_track_removed(track) {
            has_removed = true;
            continue;
        }
        ids.push(parse_track_id(track, index));
    }
    (ids, has_removed)
}

/// The one track per type that may carry the default flag. The UI can tick
/// several via "set all", so only the first survives and the rest are written not-default.
fn first_default_track_per_type(tracks: &[TrackInfo]) -> HashMap<String, usize> {
    let mut winners: HashMap<String, usize> = HashMap::new();
    for (index, track) in tracks.iter().enumerate() {
        if is_track_removed(track) || track.is_default != Some(true) {
            continue;
        }
        winners
            .entry(track.track_type.clone())
            .or_insert_with(|| parse_track_id(track, index));
    }
    winners
}

/// The default flag a kept source track is written with, if it has one. An
/// added file of the same type marked default takes the flag: the source's
/// tracks of that type are then never default. Otherwise only the first
/// flagged track of the type keeps it (first_default_track_per_type).
fn source_track_default(
    track: &TrackInfo,
    track_id: usize,
    winners: &HashMap<String, usize>,
    external_default: bool,
) -> Option<bool> {
    let is_default = track.is_default?;
    if external_default {
        return Some(false);
    }
    Some(is_default && winners.get(&track.track_type) == Some(&track_id))
}

fn intersect_ids(left: Vec<usize>, right: Vec<usize>) -> Vec<usize> {
    left.into_iter().filter(|id| right.contains(id)).collect()
}

/// The ids "Keep audio/subtitles in" leaves of the source's tracks of one
/// type, or None when that option is off for the type.
fn only_keep_ids(job: &MuxJobRequest, settings: &MuxSettings, track_type: &str) -> Option<Vec<usize>> {
    let (enabled, languages) = match track_type {
        "audio" => (settings.only_keep_audios_enabled, &settings.only_keep_audio_languages),
        "subtitle" => (settings.only_keep_subtitles_enabled, &settings.only_keep_subtitle_languages),
        _ => return None,
    };
    (enabled && !languages.is_empty())
        .then(|| collect_track_ids_by_language(&job.video.tracks, track_type, languages))
}

/// The source's tracks of one type that go into the output: None when that
/// is all of them, so mkvmerge needs no option; otherwise exactly these,
/// possibly none. The command and its verification both read it from here.
fn source_track_selection(
    tracks: &[TrackInfo],
    track_type: &str,
    only_keep_ids: Option<Vec<usize>>,
) -> Option<Vec<usize>> {
    let (action_ids, has_removed) = collect_track_ids_by_action(tracks, track_type);
    let type_ids: Vec<usize> = tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| track.track_type == track_type)
        .map(|(index, track)| parse_track_id(track, index))
        .collect();

    if type_ids.is_empty() {
        return None;
    }

    let mut selected = if has_removed {
        action_ids
    } else {
        type_ids.clone()
    };

    if let Some(ref keep) = only_keep_ids {
        selected = intersect_ids(selected, keep.clone());
    }

    if selected.len() == type_ids.len() && !has_removed && only_keep_ids.is_none() {
        return None;
    }
    Some(selected)
}

fn apply_track_selection(
    args: &mut Vec<String>,
    tracks: &[TrackInfo],
    track_type: &str,
    only_keep_ids: Option<Vec<usize>>,
) {
    let Some(selected) = source_track_selection(tracks, track_type, only_keep_ids) else {
        return;
    };

    if selected.is_empty() {
        match track_type {
            "audio" => args.push("--no-audio".to_string()),
            "subtitle" => args.push("--no-subtitles".to_string()),
            "video" => args.push("--no-video".to_string()),
            _ => {}
        }
        return;
    }

    let flag = match track_type {
        "audio" => "--audio-tracks",
        "subtitle" => "--subtitle-tracks",
        "video" => "--video-tracks",
        _ => return,
    };
    args.push(flag.to_string());
    args.push(
        selected
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(","),
    );
}

fn build_mkvpropedit_args(job: &MuxJobRequest) -> Vec<String> {
    let mut args = Vec::new();

    // Apply track modifications: name, language, default, forced flags
    // For Fast Mux, we apply edits for all tracks that have any properties set
    for (index, track) in job.video.tracks.iter().enumerate() {
        if is_track_removed(track) {
            continue;
        }

        // mkvpropedit uses 1-based track IDs, so add 1 to the parsed track ID
        let track_id = parse_track_id(track, index) + 1;

        // Track name - apply if set (even if empty, to clear it)
        if let Some(name) = &track.name {
            args.push("--edit".to_string());
            args.push(format!("track:{}", track_id));
            args.push("--set".to_string());
            args.push(format!("name={}", name.trim()));
        }

        // Language - apply if set
        if let Some(language) = &track.language {
            args.push("--edit".to_string());
            args.push(format!("track:{}", track_id));
            args.push("--set".to_string());
            args.push(format!("language={}", language));
        }

        // Default flag - apply if explicitly set (Some(true) or Some(false))
        if let Some(is_default) = track.is_default {
            args.push("--edit".to_string());
            args.push(format!("track:{}", track_id));
            args.push("--set".to_string());
            args.push(format!(
                "flag-default={}",
                if is_default { "1" } else { "0" }
            ));
        }

        // Forced flag. mkvpropedit calls it flag-forced for every type: the
        // "flag-forced-display" this used to write for subtitles is not a
        // property it knows, and it refused the whole edit over it.
        if matches!(track.track_type.as_str(), "subtitle" | "audio" | "video") {
            if let Some(is_forced) = track.is_forced {
                args.push("--edit".to_string());
                args.push(format!("track:{}", track_id));
                args.push("--set".to_string());
                args.push(format!("flag-forced={}", if is_forced { "1" } else { "0" }));
            }
        }
    }

    args
}

fn quote_arg(arg: &str) -> String {
    if arg.contains(' ') || arg.contains('"') || arg.contains('\'') {
        format!("\"{}\"", arg.replace('"', "\\\""))
    } else {
        arg.to_string()
    }
}

fn join_mkvmerge_command(args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push("mkvmerge".to_string());
    for arg in args {
        parts.push(quote_arg(arg));
    }
    parts.join(" ")
}

fn fast_mux_allowed_for_job(job: &MuxJobRequest, settings: &MuxSettings) -> bool {
    settings.destination_dir.trim().is_empty()
        && settings.overwrite_source
        && job.audios.is_empty()
        && job.subtitles.is_empty()
        && job.chapters.is_empty()
        && job.attachments.is_empty()
        && (!settings.only_keep_audios_enabled || settings.only_keep_audio_languages.is_empty())
        && (!settings.only_keep_subtitles_enabled || settings.only_keep_subtitle_languages.is_empty())
}

fn validate_external_files(job: &MuxJobRequest, warnings: &mut Vec<String>) {
    if !Path::new(&job.video.path).exists() {
        warnings.push(format!("Video file missing: {}", job.video.path));
    }
    for audio in &job.audios {
        if !Path::new(&audio.path).exists() {
            warnings.push(format!("Audio file missing: {}", audio.path));
        }
    }
    for subtitle in &job.subtitles {
        if !Path::new(&subtitle.path).exists() {
            warnings.push(format!("Subtitle file missing: {}", subtitle.path));
        }
    }
    for chapter in &job.chapters {
        if !Path::new(&chapter.path).exists() {
            warnings.push(format!("Chapter file missing: {}", chapter.path));
        }
    }
    for attachment in &job.attachments {
        if !Path::new(&attachment.path).exists() {
            warnings.push(format!("Attachment file missing: {}", attachment.path));
        }
    }
}

fn validate_attachment_plan(job: &MuxJobRequest, settings: &MuxSettings, warnings: &mut Vec<String>) {
    if job.attachments.is_empty() {
        return;
    }

    let mut names = HashSet::new();
    for attachment in &job.attachments {
        let normalized = attachment.name.to_ascii_lowercase();
        if !settings.allow_duplicate_attachments && !names.insert(normalized) {
            warnings.push(format!(
                "Duplicate attachment name will be skipped because duplicates are disabled: {}",
                attachment.name
            ));
        }
    }

    if settings.attachments_expert_mode && !settings.discard_old_attachments {
        warnings.push(
            "Attachment expert mode is enabled while existing attachments are kept; verify duplicate names before muxing."
                .to_string(),
        );
    }
}

fn validate_job_preflight(
    job: &MuxJobRequest,
    settings: &MuxSettings,
    output_path: &Path,
    final_path: &Path,
    duplicate_output: bool,
) -> Vec<String> {
    let mut warnings = Vec::new();
    validate_external_files(job, &mut warnings);

    let output_dir = destination_dir_for_job(job, settings);
    if settings.destination_dir.trim().is_empty() && !settings.overwrite_source {
        warnings.push("Destination folder is empty and overwrite source is disabled.".to_string());
    }
    if output_dir.exists() && !output_dir.is_dir() {
        warnings.push(format!(
            "Output destination exists but is not a folder: {}",
            output_dir.to_string_lossy()
        ));
    }
    if !output_dir.exists() {
        warnings.push(format!(
            "Output destination will be created: {}",
            output_dir.to_string_lossy()
        ));
    } else if let Err(err) = check_free_space(&output_dir, job.video.size) {
        warnings.push(err);
    }

    if duplicate_output {
        warnings.push(format!(
            "Multiple queued jobs target the same output path: {}",
            final_path.to_string_lossy()
        ));
    }
    if !settings.overwrite_source && final_path.exists() {
        warnings.push(format!(
            "Output file already exists and may be overwritten or fail: {}",
            final_path.to_string_lossy()
        ));
    }
    if output_path == Path::new(&job.video.path) || final_path == Path::new(&job.video.path) {
        if !settings.overwrite_source {
            warnings.push("Output path matches the source file without overwrite source enabled.".to_string());
        }
    }

    if settings.use_mkvpropedit && !fast_mux_allowed_for_job(job, settings) {
        warnings.push(
            "Fast mux was requested, but this job requires full mkvmerge because it is not an in-place metadata-only edit."
                .to_string(),
        );
    }
    if settings.use_mkvpropedit && fast_mux_allowed_for_job(job, settings) && !tool_available("mkvpropedit", "-V") {
        warnings.push("mkvpropedit is not available; fast mux cannot run.".to_string());
    }
    let will_use_mkvmerge = !settings.use_mkvpropedit || !fast_mux_allowed_for_job(job, settings);
    if !mkvmerge_available() && will_use_mkvmerge {
        warnings.push("mkvmerge is not available; full mux jobs cannot run.".to_string());
    }

    validate_attachment_plan(job, settings, &mut warnings);
    warnings
}

fn log_job_plan(state: &AppState, job: &MuxJobRequest, output_path: &Path) {
    let audio_list = if job.audios.is_empty() {
        "[]".to_string()
    } else {
        let items: Vec<String> = job
            .audios
            .iter()
            .map(|audio| {
                format!(
                    "{{path={}, lang={:?}, default={:?}, name={:?}}}",
                    quote_arg(&audio.path),
                    audio.language,
                    audio.is_default,
                    audio.track_name
                )
            })
            .collect();
        format!("[{}]", items.join(", "))
    };
    let subtitle_list = if job.subtitles.is_empty() {
        "[]".to_string()
    } else {
        let items: Vec<String> = job
            .subtitles
            .iter()
            .map(|subtitle| {
                format!(
                    "{{path={}, lang={:?}, default={:?}, forced={:?}, name={:?}}}",
                    quote_arg(&subtitle.path),
                    subtitle.language,
                    subtitle.is_default,
                    subtitle.is_forced,
                    subtitle.track_name
                )
            })
            .collect();
        format!("[{}]", items.join(", "))
    };
    let chapter_list = if job.chapters.is_empty() {
        "[]".to_string()
    } else {
        let items: Vec<String> = job
            .chapters
            .iter()
            .map(|chapter| quote_arg(&chapter.path))
            .collect();
        format!("[{}]", items.join(", "))
    };

    let _ = write_log_line(
        &state.paths,
        &format!(
            "JOB PLAN: video={} output={} audios={} subtitles={} chapters={}",
            quote_arg(&job.video.path),
            quote_arg(&output_path.to_string_lossy()),
            audio_list,
            subtitle_list,
            chapter_list
        ),
    );
}

/// One track an added file brings: the file, set up for that track, and the
/// track's id inside the file.
type AddedTrack = (ExternalFileInfo, u64);

/// Every track a job adds, in the order mkvmerge reads them: each audio
/// track, then each subtitle track (from subtitle files, then those carried
/// inside audio files). Input file numbers follow this order: the source is
/// 0, the first added track's file 1. The command and its verification
/// (src/verify.rs) both read a job through this, so they cannot disagree
/// about what was added.
struct AddedTracks {
    audios: Vec<AddedTrack>,
    subtitles: Vec<AddedTrack>,
}

impl AddedTracks {
    /// An added audio track is the default, so the source's audio is not.
    fn audio_default(&self) -> bool {
        self.audios.iter().any(|(audio, _)| audio.is_default.unwrap_or(false))
    }

    fn subtitle_default(&self) -> bool {
        self.subtitles.iter().any(|(subtitle, _)| subtitle.is_default.unwrap_or(false))
    }
}

fn resolve_added_tracks(job: &MuxJobRequest) -> AddedTracks {
    let mut resolved_external_audios: Vec<AddedTrack> = Vec::new();
    for audio in &job.audios {
        let mut resolved_ids: Vec<u64> = Vec::new();
        if let Some(ids) = &audio.included_track_ids {
            if ids.is_empty() {
                continue;
            }
            resolved_ids = ids.clone();
        } else if let Some(mkvmerge) = get_mkvmerge_info(Path::new(&audio.path)) {
            let ids = parse_external_track_ids_mkvmerge(&mkvmerge, "Audio");
            if ids.len() > 1 {
                resolved_ids = ids;
            } else if let Some(id) = audio.track_id {
                resolved_ids.push(id);
            } else {
                resolved_ids = ids;
            }
        } else if let Some(id) = audio.track_id {
            resolved_ids.push(id);
        }

        if resolved_ids.is_empty() {
            resolved_ids.push(0);
        }

        let set_default_on_first = audio.is_default.unwrap_or(false);
        for (index, track_id) in resolved_ids.iter().enumerate() {
            let mut cloned = audio.clone();
            cloned.track_id = Some(*track_id);
            if set_default_on_first {
                cloned.is_default = Some(index == 0);
            }
            cloned.apply_language = index == 0;
            resolved_external_audios.push((cloned, *track_id));
        }
    }

    let mut resolved_external_subtitles: Vec<AddedTrack> = Vec::new();
    let mut resolved_external_subtitles_from_audio: Vec<AddedTrack> = Vec::new();
    for subtitle in &job.subtitles {
        let mut resolved_ids: Vec<u64> = Vec::new();
        if let Some(ids) = &subtitle.included_track_ids {
            if ids.is_empty() {
                continue;
            }
            resolved_ids = ids.clone();
        } else if let Some(mkvmerge) = get_mkvmerge_info(Path::new(&subtitle.path)) {
            let ids = parse_external_track_ids_mkvmerge(&mkvmerge, "Text");
            if ids.len() > 1 {
                resolved_ids = ids;
            } else if let Some(id) = subtitle.track_id {
                resolved_ids.push(id);
            } else {
                resolved_ids = ids;
            }
        } else if let Some(id) = subtitle.track_id {
            resolved_ids.push(id);
        }

        if resolved_ids.is_empty() {
            resolved_ids.push(0);
        }

        let set_default_on_first = subtitle.is_default.unwrap_or(false);
        for (index, track_id) in resolved_ids.iter().enumerate() {
            let mut cloned = subtitle.clone();
            cloned.track_id = Some(*track_id);
            if set_default_on_first {
                cloned.is_default = Some(index == 0);
            }
            cloned.apply_language = index == 0;
            resolved_external_subtitles.push((cloned, *track_id));
        }
    }

    for audio in &job.audios {
        if audio.include_subtitles != Some(true) {
            continue;
        }
        let mut resolved_ids: Vec<u64> = Vec::new();
        if let Some(ids) = &audio.included_subtitle_track_ids {
            if ids.is_empty() {
                continue;
            }
            resolved_ids = ids.clone();
        } else if let Some(mkvmerge) = get_mkvmerge_info(Path::new(&audio.path)) {
            resolved_ids = parse_external_track_ids_mkvmerge(&mkvmerge, "Text");
        }
        if resolved_ids.is_empty() {
            continue;
        }
        let set_default_on_first = audio.included_subtitles_default.unwrap_or(false);
        let set_forced = audio.included_subtitles_forced.unwrap_or(false);
        let place_first = audio.included_subtitles_first.unwrap_or(false);
        for (index, track_id) in resolved_ids.iter().enumerate() {
            let mut cloned = audio.clone();
            cloned.track_id = Some(*track_id);
            cloned.apply_language = false;
            cloned.is_default = if set_default_on_first {
                Some(index == 0)
            } else {
                None
            };
            cloned.is_forced = if set_forced { Some(true) } else { None };
            if place_first {
                cloned.mux_after = Some("subtitle-first".to_string());
            }
            resolved_external_subtitles_from_audio.push((cloned, *track_id));
        }
    }

    resolved_external_subtitles.extend(resolved_external_subtitles_from_audio);
    AddedTracks {
        audios: resolved_external_audios,
        subtitles: resolved_external_subtitles,
    }
}

/// What an added track is written with: its own override first, then the
/// file's settings. A file's language goes on its first track only, unless a
/// track has its own (`apply_language`).
struct AddedTrackSettings {
    language: Option<String>,
    name: Option<String>,
    delay: Option<f64>,
    stretch: Option<StretchSetting>,
}

fn added_track_settings(file: &ExternalFileInfo, track_id: u64) -> AddedTrackSettings {
    let override_entry = file.track_overrides.get(&track_id.to_string());
    AddedTrackSettings {
        language: override_entry
            .and_then(|entry| entry.language.clone())
            .or_else(|| file.apply_language.then(|| file.language.clone()).flatten()),
        name: override_entry
            .and_then(|entry| entry.track_name.clone())
            .or_else(|| file.track_name.clone()),
        delay: override_entry.and_then(|entry| entry.delay).or(file.delay),
        stretch: override_entry.and_then(|entry| entry.stretch).or(file.stretch),
    }
}

/// The default flags put on the source's tracks before each track's own, in
/// the order they are written; a later one for the same track wins. When an
/// added track of a type is the default, none of the source's tracks of that
/// type is; otherwise "Default audio/subtitle: <language>" marks the source's
/// tracks in that language.
fn source_default_flags(job: &MuxJobRequest, settings: &MuxSettings, added: &AddedTracks) -> Vec<(usize, bool)> {
    let mut flags = Vec::new();
    let external_default = [("audio", added.audio_default()), ("subtitle", added.subtitle_default())];
    for (track_type, is_default) in external_default {
        if !is_default {
            continue;
        }
        for (index, track) in job.video.tracks.iter().enumerate() {
            if track.track_type == track_type {
                flags.push((parse_track_id(track, index), false));
            }
        }
    }
    // "Default audio: <language>" picks among the source's tracks, so it
    // gives way when an added audio file is the default already.
    let by_language = [
        ("audio", settings.make_audio_default_language.as_ref(), added.audio_default()),
        ("subtitle", settings.make_subtitle_default_language.as_ref(), added.subtitle_default()),
    ];
    for (track_type, language, external) in by_language {
        let Some(language) = language.filter(|_| !external) else {
            continue;
        };
        for id in collect_track_ids_by_language(&job.video.tracks, track_type, &[language.clone()]) {
            flags.push((id, true));
        }
    }
    flags
}

/// The `--track-order` of a job that adds tracks, as (input file, track id):
/// the source's video, the added audio (bulk before per-video), the source's
/// audio, added subtitles placed first, the source's subtitles, then the
/// other added subtitles (bulk before per-video). None when nothing is added,
/// so the source's own order stands.
fn track_order(job: &MuxJobRequest, added: &AddedTracks) -> Option<Vec<(usize, u64)>> {
    if added.audios.is_empty() && added.subtitles.is_empty() {
        return None;
    }
    let source = |track_type: &str| -> Vec<(usize, u64)> {
        job.video
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| track.track_type == track_type && !is_track_removed(track))
            .map(|(index, track)| (0, parse_track_id(track, index) as u64))
            .collect()
    };

    let mut order = source("video");
    let mut file_index = 1usize;
    let mut bulk_audio_entries = Vec::new();
    let mut per_video_audio_entries = Vec::new();
    for (audio, track_id) in &added.audios {
        let entry = (file_index, *track_id);
        if audio.source.as_deref() == Some("per-file") {
            per_video_audio_entries.push(entry);
        } else {
            bulk_audio_entries.push(entry);
        }
        file_index += 1;
    }
    order.extend(bulk_audio_entries);
    order.extend(per_video_audio_entries);
    order.extend(source("audio"));

    let mut first_subtitle_entries = Vec::new();
    let mut bulk_subtitle_entries = Vec::new();
    let mut per_video_subtitle_entries = Vec::new();
    for (subtitle, track_id) in &added.subtitles {
        let entry = (file_index, *track_id);
        if subtitle.mux_after.as_deref() == Some("subtitle-first") {
            first_subtitle_entries.push(entry);
        } else if subtitle.source.as_deref() == Some("per-file") {
            per_video_subtitle_entries.push(entry);
        } else {
            bulk_subtitle_entries.push(entry);
        }
        file_index += 1;
    }
    order.extend(first_subtitle_entries);
    order.extend(source("subtitle"));
    order.extend(bulk_subtitle_entries);
    order.extend(per_video_subtitle_entries);
    Some(order)
}

/// The attachments a job adds: every file, or only the first of each name
/// (compared without case) when duplicates are not allowed.
fn attachments_to_add<'a>(job: &'a MuxJobRequest, settings: &MuxSettings) -> Vec<&'a ExternalFileInfo> {
    let mut attached_names = HashSet::new();
    job.attachments
        .iter()
        .filter(|attachment| {
            settings.allow_duplicate_attachments || attached_names.insert(attachment.name.to_ascii_lowercase())
        })
        .collect()
}

fn build_mkvmerge_command(
    job: &MuxJobRequest,
    settings: &MuxSettings,
    output_path: &Path,
    _state: &AppState,
) -> Vec<String> {
    let mut args = vec![
        "--gui-mode".to_string(),
        "--output".to_string(),
        output_path.to_string_lossy().to_string(),
    ];

    let added = resolve_added_tracks(job);

    if settings.discard_old_chapters {
        args.push("--no-chapters".to_string());
    }
    if settings.discard_old_attachments {
        args.push("--no-attachments".to_string());
    }
    if settings.remove_global_tags {
        args.push("--no-global-tags".to_string());
    }

    let external_audio_default = added.audio_default();
    let external_subtitle_default = added.subtitle_default();
    for (id, is_default) in source_default_flags(job, settings, &added) {
        args.push("--default-track-flag".to_string());
        args.push(format!("{id}:{}", if is_default { "yes" } else { "no" }));
    }

    apply_track_selection(&mut args, &job.video.tracks, "video", None);
    apply_track_selection(&mut args, &job.video.tracks, "audio", only_keep_ids(job, settings, "audio"));
    apply_track_selection(&mut args, &job.video.tracks, "subtitle", only_keep_ids(job, settings, "subtitle"));

    // Apply individual track modifications (name, language, default, forced) BEFORE adding source file
    // Format: --default-track-flag TID:value (no 0: prefix when flag comes before the file)
    let default_winners = first_default_track_per_type(&job.video.tracks);
    for (index, track) in job.video.tracks.iter().enumerate() {
        if is_track_removed(track) {
            continue;
        }
        let track_id = parse_track_id(track, index);

        // Track name (skip if empty)
        if let Some(name) = &track.name {
            if !name.trim().is_empty() {
                args.push("--track-name".to_string());
                args.push(format!("{}:{}", track_id, name));
            }
        }

        // Language
        if let Some(language) = &track.language {
            args.push("--language".to_string());
            args.push(format!("{}:{}", track_id, language));
        }

        // Default flag, from the file or set in Edit/Modify tracks. Written
        // after the bulk flags above, so it must not undo them: when an added
        // file of this type is the default, the source's tracks are not.
        let external_default = match track.track_type.as_str() {
            "audio" => external_audio_default,
            "subtitle" => external_subtitle_default,
            _ => false,
        };
        if let Some(wins) = source_track_default(track, track_id, &default_winners, external_default) {
            args.push("--default-track-flag".to_string());
            args.push(format!("{}:{}", track_id, if wins { "yes" } else { "no" }));
        }

        // Forced flag for subtitles (use forced-display-flag)
        if track.track_type == "subtitle" {
            if let Some(is_forced) = track.is_forced {
                args.push("--forced-display-flag".to_string());
                args.push(format!(
                    "{}:{}",
                    track_id,
                    if is_forced { "yes" } else { "no" }
                ));
            }
        }
    }

    if let Some(order) = track_order(job, &added) {
        if !order.is_empty() {
            args.push("--track-order".to_string());
            args.push(
                order
                    .iter()
                    .map(|(file, track)| format!("{file}:{track}"))
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
    }

    args.push(job.video.path.clone());

    for (audio, track_id) in &added.audios {
        args.push("--no-video".to_string());
        args.push("--no-subtitles".to_string());
        args.push("--no-chapters".to_string());
        args.push("--no-attachments".to_string());
        args.push("--no-global-tags".to_string());
        args.push("--audio-tracks".to_string());
        args.push(track_id.to_string());
        let track = added_track_settings(audio, *track_id);
        if let Some(language) = track.language {
            args.push("--language".to_string());
            args.push(format!("{}:{}", track_id, language));
        }
        if let Some(name) = track.name {
            if !name.trim().is_empty() {
                args.push("--track-name".to_string());
                args.push(format!("{}:{}", track_id, name));
            }
        }
        // A stretch on its own still needs a --sync to carry it, so the
        // argument is emitted whenever either half is present.
        if track.delay.is_some() || track.stretch.filter(StretchSetting::is_usable).is_some() {
            args.push("--sync".to_string());
            args.push(format_sync_value(
                *track_id,
                track.delay.unwrap_or(0.0),
                track.stretch,
            ));
        }
        if let Some(is_default) = audio.is_default {
            args.push("--default-track-flag".to_string());
            args.push(format!(
                "{}:{}",
                track_id,
                if is_default { "yes" } else { "no" }
            ));
        }
        if let Some(_is_forced) = audio.is_forced {
            // mkvmerge versions in the wild often do not support forced flag for audio tracks.
        }
        args.push(audio.path.clone());
    }

    for (subtitle, track_id) in &added.subtitles {
        args.push("--no-video".to_string());
        args.push("--no-audio".to_string());
        args.push("--no-chapters".to_string());
        args.push("--no-attachments".to_string());
        args.push("--no-global-tags".to_string());
        args.push("--subtitle-tracks".to_string());
        args.push(track_id.to_string());
        let track = added_track_settings(subtitle, *track_id);
        if let Some(language) = track.language {
            args.push("--language".to_string());
            args.push(format!("{}:{}", track_id, language));
        }
        if let Some(name) = track.name {
            if !name.trim().is_empty() {
                args.push("--track-name".to_string());
                args.push(format!("{}:{}", track_id, name));
            }
        }
        if let Some(delay) = track.delay {
            args.push("--sync".to_string());
            args.push(format_sync_value(*track_id, delay, None));
        }
        if let Some(is_default) = subtitle.is_default {
            args.push("--default-track-flag".to_string());
            args.push(format!(
                "{}:{}",
                track_id,
                if is_default { "yes" } else { "no" }
            ));
        }
        if let Some(is_forced) = subtitle.is_forced {
            args.push("--forced-display-flag".to_string());
            args.push(format!(
                "{}:{}",
                track_id,
                if is_forced { "yes" } else { "no" }
            ));
        }
        args.push(subtitle.path.clone());
    }

    for chapter in &job.chapters {
        args.push("--chapters".to_string());
        args.push(chapter.path.clone());
        // Apply chapter delay if set (mkvmerge uses --sync after --chapters)
        // Note: Chapter delay shifts all chapter timestamps by the specified amount
        if let Some(delay) = chapter.delay {
            if delay != 0.0 {
                args.push("--sync".to_string());
                // For chapter files, use 0:milliseconds format (0 refers to the last added file)
                args.push(format!("0:{}", delay_to_sync_ms(delay)));
            }
        }
    }

    for attachment in attachments_to_add(job, settings) {
        args.push("--attach-file".to_string());
        args.push(attachment.path.clone());
    }

    args
}

fn spawn_log_reader<R: Read + Send + 'static>(
    reader: R,
    app: AppHandle,
    state: AppState,
    job_id: String,
) {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut line = String::new();
        while let Ok(bytes) = reader.read_line(&mut line) {
            if bytes == 0 {
                break;
            }
            let trimmed = line.trim_end().to_string();

            // `--gui-mode` emits a progress line per percent; skip logging the
            // raw line so a batch doesn't spam the shared log file. The progress event itself still fires.
            if let Some(progress) = parse_progress(&trimmed) {
                // A line read after the remote lock ended this mkvmerge must not
                // overwrite the job's "Paused" with a stale percentage.
                if state.service.is_locked() {
                    line.clear();
                    continue;
                }
                emit_progress(
                    &app,
                    MuxProgressEvent {
                        job_id: job_id.clone(),
                        status: "processing".to_string(),
                        progress,
                        message: None,
                        size_after: None,
                        error_message: None,
                    },
                );
                line.clear();
                continue;
            }

            let _ = write_log_line(&state.paths, &trimmed);
            let _ = app.emit_all(
                "mux-log",
                serde_json::json!({ "job_id": job_id, "line": trimmed }),
            );
            line.clear();
        }
    });
}

fn run_command_with_logs(
    app: &AppHandle,
    state: &AppState,
    job: &MuxJobRequest,
    command: &mut Command,
) -> Result<Arc<Mutex<Child>>, String> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to start process: {e}"))?;
    process_job::adopt(&child);

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let handle = Arc::new(Mutex::new(child));
    {
        let mut mux_state = state.mux();
        mux_state.children.insert(job.id.clone(), handle.clone());
    }

    if let Some(out) = stdout {
        spawn_log_reader(out, app.clone(), state.clone(), job.id.clone());
    }
    if let Some(err) = stderr {
        spawn_log_reader(err, app.clone(), state.clone(), job.id.clone());
    }

    Ok(handle)
}

fn emit_progress(app: &AppHandle, event: MuxProgressEvent) {
    let _ = app.emit_all("mux-progress", event);
}

/// How a muxing process ended.
enum ChildEnd {
    /// On its own, with this exit code (None: no code, e.g. a signal).
    Exited(Option<i32>),
    /// Ended by us: the user stopped the queue, or the remote lock paused it.
    /// Its output is partial whatever the exit code says -- on Windows a killed
    /// process exits with 1, which mkvmerge otherwise uses for "warnings".
    Ended,
}

/// Wait for a child process, ending it if a stop was requested or, with
/// `end_on_lock`, the remote lock came on. Never holds the mux_state lock and
/// the child lock at once -- `abort_mux_queue` follows the same rule.
fn wait_for_child_or_stop(handle: Arc<Mutex<Child>>, state: &AppState, end_on_lock: bool) -> ChildEnd {
    loop {
        // Read the flag and drop the guard immediately -- never hold it across
        // a child-handle lock.
        let should_stop = state.stop_requested() || (end_on_lock && state.service.is_locked());
        if should_stop {
            let mut child = lock_or_recover(&handle);
            let _ = child.kill();
            // Reap the killed process so it does not linger as a zombie.
            let _ = child.wait();
            return ChildEnd::Ended;
        }

        {
            let mut child = lock_or_recover(&handle);
            let exited = match child.try_wait() {
                Ok(Some(status)) => Some(status.code()),
                Ok(None) => None,
                Err(_) => Some(None),
            };
            if let Some(code) = exited {
                // `abort_mux_queue` sets the flag before it kills, so a process
                // it killed between the check above and here is caught too.
                return if state.stop_requested() { ChildEnd::Ended } else { ChildEnd::Exited(code) };
            }
        }

        thread::sleep(Duration::from_millis(200));
    }
}

/// A job whose mkvmerge we ended. Its output is partial: a temp file over the
/// sources is deleted, and so is a destination file this run created (one it
/// overwrote was gone the moment mkvmerge started, and is replaced when the job
/// runs again). A job the user stopped is reported stopped; one the remote lock
/// paused goes back in the queue and starts again from the beginning.
fn end_interrupted_job(
    app: &AppHandle,
    state: &AppState,
    job: MuxJobRequest,
    overwrite_mode: bool,
    output_path: &Path,
    created_output: bool,
) {
    if overwrite_mode {
        discard_failed_temp_output(true, output_path, state);
    } else if created_output && fs::remove_file(output_path).is_ok() {
        let _ = write_log_line(
            &state.paths,
            &format!("Removed partial output {}", output_path.display()),
        );
    }
    hold_job(app, state, job);
}

/// Put a job back for when the remote lock lifts, unless the user stopped the
/// queue. Decided under the same lock `abort_mux_queue` clears the requeue
/// list with: a job put back after that would otherwise run in the next batch.
fn hold_job(app: &AppHandle, state: &AppState, job: MuxJobRequest) {
    let job_id = job.id.clone();
    let stopped = {
        let mut mux_state = state.mux();
        if !mux_state.stop {
            mux_state.requeue.push(job);
        }
        mux_state.stop
    };
    let (line, status, message) = if stopped {
        (format!("Job {job_id} stopped"), "stopped", "Stopped")
    } else {
        (
            format!(
                "Job {job_id} paused: {}. It starts again when MKVBatchMux is back.",
                remote_status::PAUSED_ERROR
            ),
            "queued",
            "Paused: work is in progress",
        )
    };
    let _ = write_log_line(&state.paths, &line);
    emit_progress(
        app,
        MuxProgressEvent {
            job_id,
            status: status.to_string(),
            progress: 0,
            message: Some(message.to_string()),
            size_after: None,
            error_message: None,
        },
    );
}

fn parse_progress(line: &str) -> Option<u8> {
    let percent_pos = line.find('%')?;
    let start = line[..percent_pos]
        .rfind(|c: char| !c.is_ascii_digit())
        .map(|index| index + 1)
        .unwrap_or(0);
    line[start..percent_pos].trim().parse::<u8>().ok()
}

/// Remove the temp file a failed overwrite job left behind in the source
/// folder -- otherwise the next scan offers it up as a source video.
fn discard_failed_temp_output(overwrite_mode: bool, output_path: &Path, state: &AppState) {
    if !overwrite_mode || !output_path.exists() {
        return;
    }
    match fs::remove_file(output_path) {
        Ok(()) => {
            let _ = write_log_line(
                &state.paths,
                &format!("Removed temp output {}", output_path.display()),
            );
        }
        Err(err) => {
            let _ = write_log_line(
                &state.paths,
                &format!(
                    "Could not remove temp output {}: {err}",
                    output_path.display()
                ),
            );
        }
    }
}

fn emit_verified_progress(
    app: &AppHandle,
    event: MuxProgressEvent,
    stage: Option<&str>,
    verification: Option<&verify::VerificationReport>,
) {
    let _ = app.emit_all("mux-progress", VerifyProgressEvent { event, stage, verification });
}

/// Check a job's output (src/verify.rs), showing the job as verifying while
/// it runs, and write every check to the log.
fn verify_job(
    app: &AppHandle,
    state: &AppState,
    settings: &MuxSettings,
    job: &MuxJobRequest,
    output_path: &Path,
    final_path: &Path,
    in_place: bool,
) -> verify::Verdict {
    emit_verified_progress(
        app,
        MuxProgressEvent {
            job_id: job.id.clone(),
            status: "processing".to_string(),
            progress: 100,
            message: Some("Verifying the output".to_string()),
            size_after: None,
            error_message: None,
        },
        Some("verifying"),
        None,
    );
    let _ = write_log_line(&state.paths, &format!("Verifying {}", output_path.display()));
    // A stop, or the remote lock, cancels the sync measurement like it ends mkvmerge.
    let interrupted = || state.stop_requested() || state.service.is_locked();
    let engine = verify::AppEngine { app, interrupted: &interrupted };
    let verdict = verify::verify_job_output(&verify::VerifyRequest {
        job,
        settings,
        output: output_path,
        final_path,
        in_place,
        engine: Some(&engine),
        window: verify::SyncWindow::from_options(&state.paths.options_path),
    });
    let report = match &verdict {
        verify::Verdict::Passed(report) | verify::Verdict::Failed { report, .. } => report,
        verify::Verdict::Interrupted => {
            let _ = write_log_line(&state.paths, &format!("Verification of job {} stopped", job.id));
            return verdict;
        }
    };
    for check in &report.checks {
        let status = match check.status {
            verify::CheckStatus::Pass => "pass",
            verify::CheckStatus::Warn => "warning",
            verify::CheckStatus::Fail => "FAILED",
            verify::CheckStatus::Skip => "skipped",
        };
        let _ = write_log_line(&state.paths, &format!("  {}: {status}. {}", check.label, check.detail));
    }
    let name = final_path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if report.ok {
        let line = match report.warnings().next() {
            Some(first) => format!("Warning: {name} verified with warnings. {}: {}", first.label, first.detail),
            None => format!("Verified {name}: every check passed"),
        };
        let _ = write_log_line(&state.paths, &line);
        let _ = app.emit_all("mux-log", serde_json::json!({ "job_id": job.id, "line": line }));
    }
    verdict
}

/// A job whose output failed verification: an error, with the report, and
/// the queue stopped if it stops at the first error. `kept` is where the
/// output went (None for an in-place edit, which stays the source).
fn emit_verification_failure(
    app: &AppHandle,
    state: &AppState,
    settings: &MuxSettings,
    job: &MuxJobRequest,
    report: &verify::VerificationReport,
    kept: Option<Result<PathBuf, String>>,
) {
    let reason = report.first_failure().map(|check| check.detail.clone()).unwrap_or_default();
    let _ = write_log_line(&state.paths, &format!("Job {} failed verification: {reason}", job.id));
    let kept_line = match kept {
        Some(Ok(path)) => Some(format!(
            "Kept the unverified output as {}; the source was not touched",
            path.display()
        )),
        Some(Err(err)) => Some(format!("The unverified output could not be set aside: {err}")),
        None => None,
    };
    if let Some(line) = kept_line {
        let _ = write_log_line(&state.paths, &line);
        let _ = app.emit_all("mux-log", serde_json::json!({ "job_id": job.id, "line": line }));
    }
    emit_verified_progress(
        app,
        MuxProgressEvent {
            job_id: job.id.clone(),
            status: "error".to_string(),
            progress: 0,
            message: Some("Verification failed".to_string()),
            size_after: None,
            error_message: Some(format!("Verification failed: {reason}")),
        },
        None,
        Some(report),
    );
    if settings.abort_on_errors {
        abort_mux_queue(state);
    }
}

/// A failed output that could not be set aside as `<stem>.unverified.mkv`.
/// When it is the temporary `<stem>#…` file beside the source it is deleted,
/// not left among the episodes under a name nobody chose, and the error says
/// which of the two happened.
fn discard_unkept_output(
    overwrite_mode: bool,
    output_path: &Path,
    kept: Option<Result<PathBuf, String>>,
    state: &AppState,
) -> Option<Result<PathBuf, String>> {
    match kept {
        Some(Err(err)) if overwrite_mode => {
            discard_failed_temp_output(true, output_path, state);
            let outcome = if output_path.exists() {
                format!("the temporary output {} could not be deleted either", output_path.display())
            } else {
                "the temporary output was deleted instead".to_string()
            };
            Some(Err(format!("{err}; {outcome}")))
        }
        other => other,
    }
}

fn process_job(app: &AppHandle, state: &AppState, settings: &MuxSettings, job: MuxJobRequest) {
    if state.mux().stop {
        return;
    }
    // Taken from the queue just as the remote lock came on.
    if state.service.is_locked() {
        hold_job(app, state, job);
        return;
    }

    emit_progress(
        app,
        MuxProgressEvent {
            job_id: job.id.clone(),
            status: "processing".to_string(),
            progress: 0,
            message: Some("Starting muxing".to_string()),
            size_after: None,
            error_message: None,
        },
    );
    let _ = write_log_line(
        &state.paths,
        &format!("Starting job {} for {}", job.id, job.video.path),
    );

    let output_dir = destination_dir_for_job(&job, settings);
    if let Err(err) = ensure_output_dir(&output_dir) {
        emit_job_error(app, state, settings, &job.id, "Output destination unavailable", err);
        return;
    }
    if let Err(err) = check_free_space(&output_dir, job.video.size) {
        emit_job_error(app, state, settings, &job.id, "Low disk space", err);
        return;
    }

    if settings.destination_dir.trim().is_empty() && !settings.overwrite_source {
        emit_job_error(
            app,
            state,
            settings,
            &job.id,
            "Destination folder required",
            "Set a destination folder or enable overwrite source.".to_string(),
        );
        return;
    }

    let (output_path, final_path, overwrite_mode) = get_output_paths(&job, settings);
    let _ = write_log_line(
        &state.paths,
        &format!("Output path: {}", output_path.to_string_lossy()),
    );
    // mkvpropedit is in-place metadata editing only.
    // Allow it only when the user is explicitly overwriting source files.
    let can_use_mkvpropedit = settings.use_mkvpropedit && fast_mux_allowed_for_job(&job, settings);
    if settings.use_mkvpropedit && !can_use_mkvpropedit {
        let _ = write_log_line(
            &state.paths,
            "Fast muxing requested but this job requires full mkvmerge (fast mux works only for in-place metadata edits).",
        );
    }

    if can_use_mkvpropedit {
        if !tool_available("mkvpropedit", "-V") {
            emit_progress(
                app,
                MuxProgressEvent {
                    job_id: job.id.clone(),
                    status: "error".to_string(),
                    progress: 0,
                    message: Some("mkvpropedit not found".to_string()),
                    size_after: None,
                    error_message: Some("Install mkvpropedit or disable fast muxing.".to_string()),
                },
            );
            return;
        }

        let edit_args = build_mkvpropedit_args(&job);
        if !edit_args.is_empty() {
            let full_command = format!("mkvpropedit {} {}", job.video.path, edit_args.join(" "));
            let _ = write_log_line(&state.paths, &full_command);
            let _ = app.emit_all(
                "mux-log",
                serde_json::json!({ "job_id": job.id, "line": full_command }),
            );

            let mut cmd = hidden_command("mkvpropedit");
            cmd.arg(&job.video.path);
            for arg in edit_args {
                cmd.arg(arg);
            }

            let child = match cmd.spawn() {
                Ok(c) => {
                    process_job::adopt(&c);
                    c
                }
                Err(e) => {
                    emit_progress(
                        app,
                        MuxProgressEvent {
                            job_id: job.id.clone(),
                            status: "error".to_string(),
                            progress: 0,
                            message: Some("Failed to start mkvpropedit".to_string()),
                            size_after: None,
                            error_message: Some(format!("Failed to start mkvpropedit: {e}")),
                        },
                    );
                    return;
                }
            };

            let handle = Arc::new(Mutex::new(child));
            {
                let mut mux_state = state.mux();
                mux_state.children.insert(job.id.clone(), handle.clone());
            }

            // Not ended by the remote lock: mkvpropedit edits the source in
            // place, and it takes a moment, so it is left to finish.
            let status = wait_for_child_or_stop(handle.clone(), state, false);
            {
                let mut mux_state = state.mux();
                mux_state.children.remove(&job.id);
            }
            let status = match status {
                ChildEnd::Exited(code) => code,
                ChildEnd::Ended => {
                    let _ = write_log_line(&state.paths, &format!("Job {} stopped", job.id));
                    emit_progress(
                        app,
                        MuxProgressEvent {
                            job_id: job.id.clone(),
                            status: "stopped".to_string(),
                            progress: 0,
                            message: Some("Stopped".to_string()),
                            size_after: None,
                            error_message: None,
                        },
                    );
                    return;
                }
            };

            match status {
                Some(code) if code == 0 => {
                    // The edit is already in the source: a failed check is
                    // reported, but there is nothing left to keep aside.
                    let source = PathBuf::from(&job.video.path);
                    let verification = match settings
                        .verify_output
                        .then(|| verify_job(app, state, settings, &job, &source, &source, true))
                    {
                        Some(verify::Verdict::Failed { report, .. }) => {
                            emit_verification_failure(app, state, settings, &job, &report, None);
                            return;
                        }
                        Some(verify::Verdict::Passed(report)) => Some(report),
                        Some(verify::Verdict::Interrupted) | None => None,
                    };
                    let final_size = fs::metadata(&job.video.path).ok().map(|m| m.len());
                    emit_verified_progress(
                        app,
                        MuxProgressEvent {
                            job_id: job.id.clone(),
                            status: "completed".to_string(),
                            progress: 100,
                            message: Some("Fast mux completed".to_string()),
                            size_after: final_size,
                            error_message: None,
                        },
                        None,
                        verification.as_ref(),
                    );
                }
                Some(code) => {
                    let error_output = format!("mkvpropedit exited with code: {code}");
                    emit_progress(
                        app,
                        MuxProgressEvent {
                            job_id: job.id.clone(),
                            status: "error".to_string(),
                            progress: 0,
                            message: Some("mkvpropedit failed".to_string()),
                            size_after: None,
                            error_message: Some(error_output),
                        },
                    );
                }
                None => {
                    emit_progress(
                        app,
                        MuxProgressEvent {
                            job_id: job.id.clone(),
                            status: "error".to_string(),
                            progress: 0,
                            message: Some("mkvpropedit error".to_string()),
                            size_after: None,
                            error_message: Some("Failed to wait for mkvpropedit".to_string()),
                        },
                    );
                }
            }
            return;
        } else {
            let _ = write_log_line(
                &state.paths,
                "Fast mux requested but no track modifications detected. Falling back to mkvmerge.",
            );
        }
    }

    if !tool_available("mkvmerge", "-V") {
        emit_job_error(
            app,
            state,
            settings,
            &job.id,
            "mkvmerge not found",
            "Install mkvmerge (MKVToolNix) and try again.".to_string(),
        );
        return;
    }

    let mut command = hidden_command("mkvmerge");
    let command_args = build_mkvmerge_command(&job, settings, &output_path, state);
    log_job_plan(state, &job, &output_path);
    let command_line = command_args
        .iter()
        .map(|arg| quote_arg(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let _ = write_log_line(&state.paths, &format!("mkvmerge {}", command_line));
    for arg in command_args {
        command.arg(arg);
    }

    // Whether a file of that name was already there: only one this run creates
    // is deleted if the run is cut off.
    let created_output = !output_path.exists();
    let handle = match run_command_with_logs(app, state, &job, &mut command) {
        Ok(child) => child,
        Err(err) => {
            discard_failed_temp_output(overwrite_mode, &output_path, state);
            emit_job_error(app, state, settings, &job.id, "Failed to start process", err);
            return;
        }
    };

    let end = wait_for_child_or_stop(handle.clone(), state, true);
    {
        let mut mux_state = state.mux();
        mux_state.children.remove(&job.id);
    }
    let exit_code = match end {
        ChildEnd::Exited(code) => code.unwrap_or(-1),
        ChildEnd::Ended => {
            end_interrupted_job(app, state, job, overwrite_mode, &output_path, created_output);
            return;
        }
    };

    if exit_code != 0 {
        // mkvmerge exits 1 for warnings but still writes a valid file. Only
        // `output_path` proves this run produced it; `final_path` can be left over from an earlier run.
        let produced_output = fs::metadata(&output_path)
            .map(|meta| meta.is_file() && meta.len() > 0)
            .unwrap_or(false);
        let treat_as_success = exit_code == 1 && produced_output;
        if treat_as_success {
            let _ = write_log_line(
                &state.paths,
                &format!("Job {} completed with warnings (exit code 1)", job.id),
            );
        } else {
            let _ = write_log_line(
                &state.paths,
                &format!("Job {} failed with exit code {}", job.id, exit_code),
            );
            discard_failed_temp_output(overwrite_mode, &output_path, state);
            emit_job_error(
                app,
                state,
                settings,
                &job.id,
                "Muxing failed",
                format!("Process exited with code {exit_code}"),
            );
            return;
        }
    }

    // Checked before anything replaces the source or takes the final name: a
    // failed output is kept aside as <stem>.unverified.mkv, the source untouched.
    let verification = if settings.verify_output {
        match verify_job(app, state, settings, &job, &output_path, &final_path, false) {
            verify::Verdict::Passed(report) => Some(report),
            verify::Verdict::Failed { report, kept } => {
                let kept = discard_unkept_output(overwrite_mode, &output_path, kept, state);
                emit_verification_failure(app, state, settings, &job, &report, kept);
                return;
            }
            verify::Verdict::Interrupted => {
                end_interrupted_job(app, state, job, overwrite_mode, &output_path, created_output);
                return;
            }
        }
    } else {
        None
    };

    if overwrite_mode && output_path.exists() {
        match safe_replace_source(Path::new(&job.video.path), &output_path, &final_path) {
            Ok(Some(warning)) => {
                let _ = write_log_line(&state.paths, &format!("Job {}: {warning}", job.id));
            }
            Ok(None) => {}
            Err(err) => {
                emit_job_error(app, state, settings, &job.id, "Overwrite failed", err);
                return;
            }
        }
    }

    let mut final_output = final_path.clone();
    if settings.add_crc && final_path.exists() {
        match compute_crc(&final_path) {
            Ok(crc) => {
                let with_crc = file_name_with_crc(&final_path, &crc);
                match rename_final_output(&final_path, &with_crc) {
                    Ok(path) => final_output = path,
                    Err(err) => {
                        emit_job_error(app, state, settings, &job.id, "CRC rename failed", err);
                        return;
                    }
                }
            }
            Err(err) => {
                emit_job_error(app, state, settings, &job.id, "CRC calculation failed", err);
                return;
            }
        }
    } else if settings.remove_old_crc && final_path.exists() {
        let without_crc = file_name_without_crc(&final_path);
        match rename_final_output(&final_path, &without_crc) {
            Ok(path) => final_output = path,
            Err(err) => {
                emit_job_error(app, state, settings, &job.id, "CRC cleanup failed", err);
                return;
            }
        }
    }

    let size_after = fs::metadata(&final_output).map(|m| m.len()).ok();

    emit_verified_progress(
        app,
        MuxProgressEvent {
            job_id: job.id.clone(),
            status: "completed".to_string(),
            progress: 100,
            message: Some("Muxing completed".to_string()),
            size_after,
            error_message: None,
        },
        None,
        verification.as_ref(),
    );
    let _ = write_log_line(
        &state.paths,
        &format!("Job {} completed successfully", job.id),
    );

    // `output_dir` already resolves to the destination or source folder, so
    // gating on a non-empty destination_dir here would drop the log for overwrite-source runs.
    if settings.keep_log_file {
        let _ = fs::copy(
            &state.paths.log_path,
            output_dir.join("muxing_log_file.txt"),
        );
    }
}

fn run_mux_queue(app: AppHandle, state: AppState) {
    let settings = {
        let mux_state = state.mux();
        mux_state.settings.clone()
    };
    let Some(settings) = settings else {
        return;
    };

    let jobs = {
        let mux_state = state.mux();
        mux_state.queue.clone()
    };

    let max_parallel = settings
        .max_parallel_jobs
        .unwrap_or(1)
        .max(1)
        .min(MAX_PARALLEL_JOBS)
        .min(jobs.len().max(1));
    let (tx, rx) = mpsc::channel::<MuxJobRequest>();
    for job in jobs {
        let _ = tx.send(job);
    }
    drop(tx);

    let receiver = Arc::new(Mutex::new(rx));
    let mut workers = Vec::new();

    for _ in 0..max_parallel {
        let app_handle = app.clone();
        let state_clone = state.clone();
        let settings_clone = settings.clone();
        let rx_clone = receiver.clone();
        workers.push(thread::spawn(move || loop {
            {
                let mux_state = state_clone.mux();
                if mux_state.stop {
                    break;
                }
                // Paused by the user, or held by the remote lock until it lifts.
                if mux_state.pause || state_clone.service.is_locked() {
                    drop(mux_state);
                    thread::sleep(Duration::from_millis(200));
                    continue;
                }
            }

            // A job the remote lock stopped mid-mux goes first. The worker that
            // put it back is still running, so nothing is left behind when the
            // channel is already empty.
            let held = {
                let mut mux_state = state_clone.mux();
                (!mux_state.requeue.is_empty()).then(|| mux_state.requeue.remove(0))
            };
            let job = match held {
                Some(job) => Ok(job),
                None => {
                    let rx_lock = lock_or_recover(&rx_clone);
                    rx_lock.recv_timeout(Duration::from_millis(200))
                }
            };

            match job {
                Ok(job) => process_job(&app_handle, &state_clone, &settings_clone, job),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }));
    }

    for worker in workers {
        let _ = worker.join();
    }

    let mut mux_state = state.mux();
    mux_state.running = false;
    mux_state.children.clear();
}

#[tauri::command]
fn start_muxing(
    app: AppHandle,
    state: State<AppState>,
    request: MuxStartRequest,
) -> Result<(), String> {
    state.service.ensure_unlocked()?;
    let mut mux_state = state.mux();
    if mux_state.running {
        return Err("Muxing is already running.".to_string());
    }

    clear_log(&state.paths)?;
    write_log_line(&state.paths, "Starting muxing run")?;

    mux_state.queue = request.jobs;
    mux_state.requeue.clear();
    mux_state.settings = Some(request.settings);
    mux_state.stop = false;
    mux_state.pause = false;
    mux_state.running = true;

    let app_handle = app.clone();
    let state_clone = state.inner().clone();
    thread::spawn(move || run_mux_queue(app_handle, state_clone));

    Ok(())
}

#[tauri::command]
fn preview_mux(
    state: State<AppState>,
    request: MuxStartRequest,
) -> Result<Vec<MuxPreviewResult>, String> {
    state.service.ensure_unlocked()?;
    let settings = request.settings;
    let jobs = request.jobs;
    let mut results = Vec::new();
    let mut output_counts: HashMap<String, usize> = HashMap::new();

    for job in &jobs {
        let (_output_path, final_path, _overwrite) = get_output_paths(job, &settings);
        let key = final_path.to_string_lossy().to_ascii_lowercase();
        *output_counts.entry(key).or_insert(0) += 1;
    }

    for job in jobs {
        let (output_path, final_path, _overwrite) = get_output_paths(&job, &settings);
        let command_args = build_mkvmerge_command(&job, &settings, &output_path, &state);
        let command_line = join_mkvmerge_command(&command_args);
        let duplicate_output = output_counts
            .get(&final_path.to_string_lossy().to_ascii_lowercase())
            .copied()
            .unwrap_or(0)
            > 1;
        let warnings = validate_job_preflight(
            &job,
            &settings,
            &output_path,
            &final_path,
            duplicate_output,
        );

        let plan = MuxPreviewPlan {
            video: job.video.path.clone(),
            output: output_path.to_string_lossy().to_string(),
            audios: job.audios.clone(),
            subtitles: job.subtitles.clone(),
            chapters: job.chapters.clone(),
            attachments: job.attachments.clone(),
        };

        results.push(MuxPreviewResult {
            job_id: job.id,
            command: command_line,
            warnings,
            plan,
        });
    }

    Ok(results)
}

/// Pause the QUEUE, not running processes: jobs already handed to mkvmerge run
/// to completion, since suspending them portably needs OS-specific signalling.
#[tauri::command]
fn pause_muxing(state: State<AppState>) -> Result<(), String> {
    let mut mux_state = state.mux();
    mux_state.pause = true;
    let in_flight = mux_state.children.len();
    drop(mux_state);
    let _ = write_log_line(
        &state.paths,
        &format!(
            "Pause requested: no further jobs will start; {in_flight} job(s) already running will finish first."
        ),
    );
    Ok(())
}

#[tauri::command]
fn resume_muxing(state: State<AppState>) -> Result<(), String> {
    state.service.ensure_unlocked()?;
    let mut mux_state = state.mux();
    mux_state.pause = false;
    Ok(())
}

#[tauri::command]
fn stop_muxing(state: State<AppState>) -> Result<(), String> {
    abort_mux_queue(&state);
    Ok(())
}

#[tauri::command]
fn open_log_file(app: AppHandle, state: State<AppState>) -> Result<(), String> {
    state.service.ensure_unlocked()?;
    if !state.paths.log_path.exists() {
        File::create(&state.paths.log_path)
            .map_err(|e| format!("Failed to create log file: {e}"))?;
    }
    let path_string = state.paths.log_path.to_string_lossy().to_string();
    if tauri::api::shell::open(&app.shell_scope(), path_string.clone(), None).is_ok() {
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        let status = Command::new("open")
            .arg(&path_string)
            .status()
            .map_err(|e| format!("Failed to open log file: {e}"))?;
        if status.success() {
            return Ok(());
        }
    }

    #[cfg(target_os = "windows")]
    {
        let status = Command::new("cmd")
            .args(["/C", "start", "", &path_string])
            .status()
            .map_err(|e| format!("Failed to open log file: {e}"))?;
        if status.success() {
            return Ok(());
        }
    }

    #[cfg(target_os = "linux")]
    {
        let status = Command::new("xdg-open")
            .arg(&path_string)
            .status()
            .map_err(|e| format!("Failed to open log file: {e}"))?;
        if status.success() {
            return Ok(());
        }
    }

    Err("Failed to open log file".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_hex_matches_the_standard_test_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    fn track(id: &str, track_type: &str, is_default: Option<bool>) -> TrackInfo {
        TrackInfo {
            id: id.to_string(),
            track_type: track_type.to_string(),
            codec: None,
            language: None,
            name: None,
            is_default,
            is_forced: None,
            bitrate: None,
            channels: None,
            action: None,
        }
    }

    #[test]
    fn crc_suffix_keeps_a_name_that_ends_in_a_repeated_extension() {
        let path = Path::new("/videos/Show.mkv.mkv");
        assert_eq!(
            file_name_with_crc(path, "ABCD1234"),
            PathBuf::from("/videos/Show.mkv [ABCD1234].mkv")
        );
    }

    #[test]
    fn crc_cleanup_only_strips_the_extension() {
        // ".mkv" inside the title must survive; only the real extension goes.
        let path = Path::new("/videos/Show.mkv.Rip [ABCD1234].mkv");
        assert_eq!(
            file_name_without_crc(path),
            PathBuf::from("/videos/Show.mkv.Rip.mkv")
        );
    }

    #[test]
    fn crc_cleanup_leaves_a_name_without_a_crc_alone() {
        let path = Path::new("/videos/Episode 01.mkv");
        assert_eq!(
            file_name_without_crc(path),
            PathBuf::from("/videos/Episode 01.mkv")
        );
    }

    #[test]
    fn only_the_first_flagged_track_of_each_type_stays_default() {
        let tracks = vec![
            track("0", "video", Some(true)),
            track("1", "audio", Some(true)),
            track("2", "audio", Some(true)),
            track("3", "subtitle", Some(true)),
            track("4", "subtitle", Some(true)),
        ];

        let winners = first_default_track_per_type(&tracks);

        assert_eq!(winners.get("video"), Some(&0));
        assert_eq!(winners.get("audio"), Some(&1));
        assert_eq!(winners.get("subtitle"), Some(&3));
    }

    #[test]
    fn an_added_default_file_takes_the_flag_from_the_source_tracks_of_its_type() {
        let tracks = vec![track("1", "audio", Some(true)), track("2", "subtitle", Some(true))];
        let winners = first_default_track_per_type(&tracks);

        // An added default audio: the source's audio is written not default,
        // even though the file itself marks it default.
        assert_eq!(source_track_default(&tracks[0], 1, &winners, true), Some(false));
        // Nothing added of that type: the source keeps its own flag.
        assert_eq!(source_track_default(&tracks[1], 2, &winners, false), Some(true));
    }

    #[test]
    fn a_track_with_no_flag_of_its_own_is_left_alone() {
        let untouched = track("1", "audio", None);
        let winners = first_default_track_per_type(std::slice::from_ref(&untouched));
        assert_eq!(source_track_default(&untouched, 1, &winners, true), None);
    }

    #[test]
    fn a_removed_track_never_wins_the_default_flag() {
        let mut removed = track("1", "audio", Some(true));
        removed.action = Some("remove".to_string());
        let tracks = vec![removed, track("2", "audio", Some(true))];

        let winners = first_default_track_per_type(&tracks);

        assert_eq!(winners.get("audio"), Some(&2));
    }

    #[test]
    fn tracks_that_are_not_flagged_default_do_not_win() {
        let tracks = vec![
            track("1", "audio", Some(false)),
            track("2", "audio", None),
            track("3", "audio", Some(true)),
        ];

        let winners = first_default_track_per_type(&tracks);

        assert_eq!(winners.get("audio"), Some(&3));
    }

    fn unique_test_dir(name: &str) -> PathBuf {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::from_secs(0))
            .as_nanos();
        std::env::temp_dir().join(format!("mkvbatchmux-{name}-{suffix}"))
    }

    #[test]
    fn safe_replace_source_restores_source_when_output_missing() {
        let dir = unique_test_dir("missing-output");
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.mkv");
        let output = dir.join("source.tmp.mkv");
        fs::write(&source, b"original").unwrap();

        let result = safe_replace_source(&source, &output, &source);

        assert!(result.is_err());
        assert_eq!(fs::read(&source).unwrap(), b"original");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_replace_source_swaps_output_and_removes_backup() {
        let dir = unique_test_dir("replace");
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.mkv");
        let output = dir.join("source.tmp.mkv");
        fs::write(&source, b"original").unwrap();
        fs::write(&output, b"muxed").unwrap();

        // No warning: the backup was cleaned up too.
        assert_eq!(safe_replace_source(&source, &output, &source).unwrap(), None);

        assert_eq!(fs::read(&source).unwrap(), b"muxed");
        assert!(!output.exists());
        let backups: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .contains("mkvbatchmux-backup")
            })
            .collect();
        assert!(backups.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}

fn main() {
    let builder = tauri::Builder::default();
    // macOS keeps its menus in the system bar; Windows draws them in the
    // window's own title bar (src/ui/frame.tsx).
    #[cfg(target_os = "macos")]
    let builder = builder.menu(menu::app_menu()).on_menu_event(|event| {
        let _ = event.window().emit("app-menu", event.menu_item_id());
    });
    builder
        .setup(|app| {
            let app_data_dir = tauri::api::path::app_data_dir(&app.config())
                .ok_or("Failed to resolve app data directory")?;
            ensure_dir(&app_data_dir)?;
            let paths = AppPaths {
                app_data_dir: app_data_dir.clone(),
                options_path: app_data_dir.join("setting.json"),
                log_path: app_data_dir.join("muxing_log_file.txt"),
            };
            // The remote lock is decided from the saved status before anything
            // can start; the first fetch happens in the background.
            let service = service::create(&app.handle(), &app_data_dir);
            let state = AppState {
                paths,
                mux_state: Arc::new(Mutex::new(MuxState::default())),
                cancelled_scans: Arc::new(Mutex::new(HashSet::new())),
                service: service.clone(),
            };
            app.manage(state);
            app.manage(audiosync::EngineHandle::default());
            app.manage(service.clone());
            service::start(&app.handle(), service);
            // A tool installed from Settings lives in the app's data directory,
            // not on the system PATH. Register it before the first availability probe caches "missing".
            register_tools_on_path(&app.handle());

            // Open at the size it was left at, or 90% of the screen the first
            // time, centred; maximized if it was closed maximized.
            if let Some(window) = app.get_window("main") {
                let saved = window_size::load(&app_data_dir.join("window.json"));
                if let Ok(Some(monitor)) = window.current_monitor() {
                    let screen = monitor.size().to_logical::<f64>(monitor.scale_factor());
                    let (width, height) = window_size::initial_size(saved, (screen.width, screen.height));
                    let _ = window.set_size(tauri::LogicalSize::new(width, height));
                    let _ = window.center();
                }
                if saved.map(|s| s.maximized).unwrap_or(false) {
                    let _ = window.maximize();
                }
            }
            Ok(())
        })
        .on_window_event(|event| {
            // Remember the size on close. A maximized window keeps the size it
            // had before, so un-maximizing next time goes back to it.
            if let tauri::WindowEvent::CloseRequested { .. } = event.event() {
                let window = event.window();
                let Some(dir) = tauri::api::path::app_data_dir(&window.config()) else { return };
                let path = dir.join("window.json");
                let maximized = window.is_maximized().unwrap_or(false);
                let previous = window_size::load(&path);
                let size = match (maximized, previous) {
                    (true, Some(previous)) => Some((previous.width, previous.height)),
                    (true, None) => None,
                    (false, _) => window
                        .inner_size()
                        .ok()
                        .zip(window.scale_factor().ok())
                        .map(|(size, scale)| {
                            let logical = size.to_logical::<f64>(scale);
                            (logical.width, logical.height)
                        }),
                };
                if let Some((width, height)) = size {
                    window_size::save(&path, window_size::Saved { width, height, maximized });
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_app_paths,
            load_options,
            save_options,
            scan_media,
            inspect_paths,
            inspect_paths_stream,
            cancel_scan,
            start_muxing,
            preview_mux,
            pause_muxing,
            resume_muxing,
            stop_muxing,
            open_log_file,
            dependency_status,
            install_dependency,
            audiosync::audiosync_engine_status,
            audiosync::list_reference_tracks,
            audiosync::measure_delays_start,
            audiosync::measure_delays_cancel,
            audiosync::scan_timeline_start,
            conform::conform_dubs_start,
            subsync::subsync_start,
            service::service_lock,
            service::check_service_status,
            service::unlock_access,
            all_users_copy::all_users_copy_notice,
            all_users_copy::dismiss_all_users_copy_notice,
            store::store_read,
            store::store_write,
            store::store_delete,
            store::store_location,
            store::session_save,
            store::session_open,
            store::paths_exist,
            watch::watch_start,
            watch::watch_stop,
            watch::watch_set_paused,
            watch::watch_list,
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app_handle, event| {
            // Leave no engine process behind when the app closes.
            if let tauri::RunEvent::Exit = event {
                app_handle.state::<audiosync::EngineHandle>().shutdown();
            }
        });
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn external_file_info_tolerates_missing_optional_keys() {
        // Payloads written by older frontend versions omit the newer keys.
        let json = r#"{"id":"1","name":"a.mka","path":"/a.mka","type":"audio"}"#;
        let parsed: Result<ExternalFileInfo, _> = serde_json::from_str(json);
        assert!(parsed.is_ok(), "failed to parse: {:?}", parsed.err());
    }

    fn video(path: &str) -> VideoFileInfo {
        serde_json::from_value(serde_json::json!({
            "id": "v1",
            "name": "Episode.mkv",
            "path": path,
            "size": 1024_u64,
            "status": "pending",
            "tracks": [],
        }))
        .expect("valid video fixture")
    }

    fn job(path: &str) -> MuxJobRequest {
        serde_json::from_value(serde_json::json!({
            "id": "job-1",
            "video": serde_json::to_value(video(path)).unwrap(),
            "audios": [],
            "subtitles": [],
            "chapters": [],
            "attachments": [],
        }))
        .expect("valid job fixture")
    }

    fn overwrite_settings() -> MuxSettings {
        serde_json::from_value(serde_json::json!({
            "destinationDir": "",
            "outputNamingPattern": null,
            "overwriteSource": true,
            "addCrc": false,
            "removeOldCrc": false,
            "keepLogFile": false,
            "abortOnErrors": false,
            "maxParallelJobs": null,
            "onlyKeepAudiosEnabled": false,
            "onlyKeepSubtitlesEnabled": false,
            "onlyKeepAudioLanguages": [],
            "onlyKeepSubtitleLanguages": [],
            "discardOldChapters": false,
            "discardOldAttachments": false,
            "allowDuplicateAttachments": false,
            "attachmentsExpertMode": false,
            "removeGlobalTags": false,
            "makeAudioDefaultLanguage": null,
            "makeSubtitleDefaultLanguage": null,
            "useMkvpropedit": false,
        }))
        .expect("valid settings fixture")
    }

    /// Three Chinese tracks differ in channels if in nothing else, so the
    /// count comes through from mkvmerge and from MediaInfo alike.
    #[test]
    fn audio_tracks_carry_their_channel_count() {
        let mkvmerge = serde_json::json!({ "tracks": [
            { "id": 0, "type": "video", "codec": "HEVC", "properties": {} },
            { "id": 1, "type": "audio", "codec": "E-AC-3", "properties": { "language": "chi", "track_name": "Zh-cn [Dolby Digital Plus 5.1]", "audio_channels": 6 } },
            { "id": 2, "type": "audio", "codec": "AAC", "properties": { "language": "chi", "audio_channels": 2 } },
        ] });
        let channels: Vec<Option<u64>> = parse_mkvmerge_tracks(&mkvmerge).iter().map(|track| track.channels).collect();
        assert_eq!(channels, [None, Some(6), Some(2)]);

        let mediainfo = serde_json::json!({ "media": { "track": [
            { "@type": "General" },
            { "@type": "Audio", "Format": "DTS", "Channels": "8 / 6" },
            { "@type": "Audio", "Format": "AC-3", "Channels": "2" },
        ] } });
        let channels: Vec<Option<u64>> = parse_tracks(&mediainfo).iter().map(|track| track.channels).collect();
        assert_eq!(channels, [Some(8), Some(2)]);
    }

    /// Hindi, Tamil and Telugu in one file, each measured on its own: every
    /// track goes in with its own --sync, and one without its own delay takes
    /// the file's.
    #[test]
    fn each_dub_of_a_multi_dub_file_is_muxed_with_its_own_delay() {
        let mut job = job("/v/Iron Giant.mkv");
        job.audios.push(
            serde_json::from_value(serde_json::json!({
                "id": "a1",
                "name": "Iron Giant.3Audio.mkv",
                "path": "/a/Iron Giant.3Audio.mkv",
                "type": "audio",
                "delay": 0.05,
                "includedTrackIds": [1, 2, 3, 4],
                "trackOverrides": {
                    "1": { "delay": 1.312 },
                    "2": { "delay": 1.152 },
                    "3": { "delay": -0.992 },
                },
            }))
            .expect("valid audio fixture"),
        );
        let state = AppState {
            paths: AppPaths { app_data_dir: PathBuf::new(), options_path: PathBuf::new(), log_path: PathBuf::new() },
            mux_state: Arc::new(Mutex::new(MuxState::default())),
            cancelled_scans: Arc::new(Mutex::new(HashSet::new())),
            service: Arc::new(remote_status::Service::disabled()),
        };
        let args = build_mkvmerge_command(&job, &overwrite_settings(), Path::new("/out/Iron Giant.mkv"), &state);
        let syncs: Vec<&str> = args.windows(2).filter(|pair| pair[0] == "--sync").map(|pair| pair[1].as_str()).collect();
        assert_eq!(syncs, ["1:1312", "2:1152", "3:-992", "4:50"]);
    }

    /// Two jobs sharing an output stem must never pick the same temp path.
    #[test]
    fn temp_output_paths_are_unique_for_identical_stems() {
        let settings = overwrite_settings();
        let mut seen = HashSet::new();

        for _ in 0..256 {
            let (output_path, _final_path, overwrite) =
                get_output_paths(&job("/media/show/Episode.mkv"), &settings);
            assert!(overwrite, "expected overwrite mode for empty destination");
            assert!(
                seen.insert(output_path.clone()),
                "duplicate temp output path generated: {}",
                output_path.to_string_lossy()
            );
        }
    }

    /// The plain-offset form every mux has always produced must not change.
    #[test]
    fn sync_value_is_a_plain_offset_when_no_stretch_is_set() {
        assert_eq!(format_sync_value(1, -0.088, None), "1:-88");
        assert_eq!(format_sync_value(0, 1.890, None), "0:1890");
        assert_eq!(format_sync_value(2, 0.0, None), "2:0");
    }

    /// The extended form carries the ratio only when one is actually set -- an
    /// accidental stretch would drift the whole file.
    #[test]
    fn sync_value_includes_the_ratio_only_when_a_stretch_is_set() {
        // PAL-timed audio on a film-rate video is short, so it's slowed by
        // 25025/24000 -- not the reciprocal, an easy mistake to copy from here.
        let stretch = StretchSetting {
            num: 25025.0,
            den: 24000.0,
        };
        // The offset is scaled with the timestamps: -88 ms on the audio's own
        // clock is -91.76 ms once it runs 25025/24000 as long.
        assert_eq!(
            format_sync_value(1, -0.088, Some(stretch)),
            "1:-92,25025/24000"
        );
        // A zero offset still carries the ratio.
        assert_eq!(format_sync_value(1, 0.0, Some(stretch)), "1:0,25025/24000");
    }

    /// The stretch is applied before the offset, so the offset has to be the
    /// one on the stretched clock. Measured on real mkvmerge output: a packet
    /// at 29.995 s with --sync 0:10000,25025/24000 lands at 41.276 s, which is
    /// 29.995 * 25025/24000 + 10.000 and not (29.995 + 10.000) * 25025/24000.
    #[test]
    fn a_stretched_delay_is_scaled_to_the_stretched_clock() {
        let pal = StretchSetting { num: 1001.0, den: 960.0 };
        // A PAL dub measured 2.493 s out on its own clock needs 2.600 s once stretched.
        assert_eq!(format_sync_value(2, -2.4935, Some(pal)), "2:-2600,1001/960");
        assert_eq!(format_sync_value(2, 88.235, Some(pal)), "2:92003,1001/960");
    }

    /// A malformed ratio must degrade to the plain offset rather than emitting
    /// something mkvmerge rejects, which would fail the whole job.
    #[test]
    fn unusable_stretch_ratios_fall_back_to_a_plain_offset() {
        let zero_denominator = StretchSetting {
            num: 25.0,
            den: 0.0,
        };
        assert_eq!(format_sync_value(1, -0.088, Some(zero_denominator)), "1:-88");

        let negative = StretchSetting {
            num: -25.0,
            den: 24.0,
        };
        assert_eq!(format_sync_value(1, -0.088, Some(negative)), "1:-88");
    }

    /// The value the frontend computes must survive the conversion main.rs
    /// performs; the Rust half of the round-trip in delayConversion.test.ts.
    #[test]
    fn sync_offset_matches_the_frontend_rounding() {
        // engineMsToDelaySeconds(87.7) == -0.088
        assert_eq!(format_sync_value(1, -0.088, None), "1:-88");
        // engineMsToDelaySeconds(-33.5) == 0.034
        assert_eq!(format_sync_value(1, 0.034, None), "1:34");
        // engineMsToDelaySeconds(1890.4) == -1.890
        assert_eq!(format_sync_value(1, -1.890, None), "1:-1890");
    }

    /// Whole-millisecond delays whose binary representation falls just short
    /// of the integer; `as i64` would truncate them one millisecond short.
    #[test]
    fn sync_offset_is_rounded_not_truncated() {
        assert_eq!(format_sync_value(1, 1.001, None), "1:1001");
        assert_eq!(format_sync_value(1, -1.001, None), "1:-1001");
        assert_eq!(format_sync_value(1, 2.002, None), "1:2002");
        assert_eq!(format_sync_value(1, -1.023, None), "1:-1023");
        assert_eq!(format_sync_value(1, -4.178, None), "1:-4178");
        // Every whole millisecond within ±10 s must survive the round trip
        // the delay field performs: seconds with three decimals -> ms.
        for ms in -10_000..=10_000i64 {
            let seconds: f64 = format!("{:.3}", ms as f64 / 1000.0).parse().unwrap();
            assert_eq!(delay_to_sync_ms(seconds), ms, "{seconds} s");
        }
    }

    /// Saved sessions written before the stretch field existed must still load.
    #[test]
    fn track_override_tolerates_a_missing_stretch() {
        let parsed: TrackOverride =
            serde_json::from_str(r#"{"language":"eng","delay":-0.088}"#).expect("should parse");
        assert!(parsed.stretch.is_none());
        assert_eq!(parsed.delay, Some(-0.088));
    }

    /// A recipe's per-episode name wins over the pattern, cleaned the same
    /// way; a blank one, or none (older frontends), leaves the pattern in charge.
    #[test]
    fn a_job_output_name_overrides_the_pattern() {
        let mut settings = overwrite_settings();
        settings.destination_dir = "/out".into();
        settings.overwrite_source = false;
        settings.output_naming_pattern = Some("{original_filename} [muxed]".into());

        let mut named = job("/media/show/Episode.mkv");
        named.output_name = Some("  Show - S01E02: Pilot?  ".into());
        let (output_path, final_path, overwrite) = get_output_paths(&named, &settings);
        assert!(!overwrite);
        assert_eq!(output_path, final_path);
        assert_eq!(final_path, Path::new("/out").join("Show - S01E02_ Pilot_.mkv"));

        named.output_name = Some("   ".into());
        assert_eq!(get_output_paths(&named, &settings).1.file_name().unwrap(), "Episode [muxed].mkv");
        let plain = job("/media/show/Episode.mkv");
        assert!(plain.output_name.is_none(), "absent in the JSON is None");
        assert_eq!(get_output_paths(&plain, &settings).1.file_name().unwrap(), "Episode [muxed].mkv");

        let parsed: MuxJobRequest = serde_json::from_value(serde_json::json!({
            "id": "job-2",
            "video": serde_json::to_value(video("/media/show/Episode.mkv")).unwrap(),
            "audios": [], "subtitles": [], "chapters": [], "attachments": [],
            "outputName": "Show - S01E03",
        }))
        .expect("outputName parses");
        assert_eq!(parsed.output_name.as_deref(), Some("Show - S01E03"));
        // In overwrite mode the name still decides the final file beside the source.
        let (temp, final_path, _) = get_output_paths(&parsed, &overwrite_settings());
        assert_eq!(final_path.file_name().unwrap(), "Show - S01E03.mkv");
        assert_ne!(temp, final_path);
    }

    /// The temp file must differ from the final path, otherwise
    /// safe_replace_source refuses to run.
    #[test]
    fn temp_output_path_differs_from_final_path() {
        let settings = overwrite_settings();
        let (output_path, final_path, _) = get_output_paths(&job("/media/show/Episode.mkv"), &settings);
        assert_ne!(output_path, final_path);
        assert_eq!(final_path.file_name().unwrap(), "Episode.mkv");
    }
    /// A failed output that can't be renamed to `.unverified.mkv` (here a
    /// folder already has that name) must not stay beside the source under
    /// its temporary `#` name.
    #[test]
    fn a_failed_temp_output_that_cannot_be_set_aside_is_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let output = dir.join("Episode#1732361234567890123-0.mkv");
        let final_path = dir.join("Episode.mkv");
        fs::write(&output, b"failed mux").unwrap();
        fs::create_dir_all(dir.join("Episode.unverified.mkv").join("blocker")).unwrap();
        let state = AppState {
            paths: AppPaths { app_data_dir: dir.clone(), options_path: dir.join("setting.json"), log_path: dir.join("log.txt") },
            mux_state: Arc::new(Mutex::new(MuxState::default())),
            cancelled_scans: Arc::new(Mutex::new(HashSet::new())),
            service: Arc::new(remote_status::Service::disabled()),
        };
        let kept = Some(verify::keep_unverified(&output, &final_path));
        assert!(matches!(kept, Some(Err(_))), "the rename must fail for this test: {kept:?}");

        let settled = discard_unkept_output(true, &output, kept, &state);
        let Some(Err(message)) = settled else { panic!("still an error: {settled:?}") };
        assert!(message.ends_with("the temporary output was deleted instead"), "{message}");
        assert!(!output.exists(), "the # temp file is gone");

        // Writing to a destination folder there is no temp file: nothing is deleted.
        let elsewhere = dir.join("Other.mkv");
        fs::write(&elsewhere, b"output").unwrap();
        let settled = discard_unkept_output(false, &elsewhere, Some(Err("no".into())), &state);
        assert!(matches!(settled, Some(Err(ref message)) if message == "no"));
        assert!(elsewhere.exists());
    }
}
