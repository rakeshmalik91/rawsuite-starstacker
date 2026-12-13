use std::{
    collections::BTreeMap,
    fs,
    fs::OpenOptions,
    io::{BufWriter, ErrorKind},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

fn default_window_size() -> [f32; 2] {
    [1440.0, 900.0]
}

fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserProfile {
    pub window_size: [f32; 2],
    pub window_pos: Option<[f32; 2]>,
    pub maximized: bool,
    pub last_folder: Option<PathBuf>,
    pub last_selected_file: Option<PathBuf>,
    pub output_path: String,
    pub output_touched: bool,
    pub limit: String,
    pub frame_limit_enabled: bool,
    pub overwrite: bool,
    pub skip: bool,
    pub save_steps: bool,
    pub save_jpg: bool,
    pub ground_stabilize: bool,
    pub ground_shear: bool,
    pub star_stabilize: bool,
    pub max_rotation: f32,
    pub motion_width: u32,
    pub smooth_radius: String,
    pub brightness_boost: f32,
    pub brightness_mode: usize,
    pub brightness_threshold: f32,
    pub threads: usize,
    pub memory_limit_mb: usize,
    pub disable_live_preview: bool,
    pub video_enabled: bool,
    pub video_mode: usize,
    pub video_fps: u32,
    pub video_width: usize,
    pub active_tab: usize,
    pub section_open_states: BTreeMap<String, bool>,
    /// Automatically check GitHub Releases for a newer version at startup (throttled to once a day).
    pub auto_check_updates: bool,
    /// Unix timestamp (seconds) of the last update check, for throttling automatic checks.
    pub last_update_check_unix: u64,
}

impl Default for UserProfile {
    fn default() -> Self {
        Self {
            window_size: default_window_size(),
            window_pos: None,
            maximized: false,
            last_folder: None,
            last_selected_file: None,
            output_path: String::new(),
            output_touched: false,
            limit: "0".into(),
            frame_limit_enabled: false,
            overwrite: false,
            skip: false,
            save_steps: false,
            save_jpg: false,
            ground_stabilize: false,
            ground_shear: false,
            star_stabilize: false,
            max_rotation: 5.0,
            motion_width: 1500,
            smooth_radius: "Auto".into(),
            brightness_boost: 1.0,
            brightness_mode: 1,
            brightness_threshold: 0.9,
            threads: default_threads(),
            memory_limit_mb: 1024,
            disable_live_preview: false,
            video_enabled: false,
            video_mode: 0,
            video_fps: 30,
            video_width: 3840,
            active_tab: 0,
            section_open_states: BTreeMap::new(),
            auto_check_updates: true,
            last_update_check_unix: 0,
        }
    }
}

impl UserProfile {
    pub fn section_is_open(&self, key: &str) -> bool {
        self.section_open_states.get(key).copied().unwrap_or(true)
    }
}

pub fn user_profile_path() -> PathBuf {
    user_settings_dir().join("profile.json")
}

pub fn user_settings_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(".rawsuite-starstacker")
}

pub fn open_user_debug_log() -> Result<BufWriter<fs::File>> {
    let path = user_settings_dir().join("debug.log");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Creating debug log directory {}", parent.display()))?;
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("Opening debug log {}", path.display()))?;
    Ok(BufWriter::new(file))
}

pub fn load_user_profile() -> (UserProfile, Option<String>) {
    load_profile_from(&user_profile_path())
}

pub fn save_user_profile(profile: &UserProfile) -> Result<()> {
    save_profile_to(&user_profile_path(), profile)
}

fn load_profile_from(path: &Path) -> (UserProfile, Option<String>) {
    match fs::read_to_string(path) {
        Ok(contents) => {
            let has_frame_limit_enabled = serde_json::from_str::<serde_json::Value>(&contents)
                .ok()
                .and_then(|value| {
                    value
                        .as_object()
                        .map(|object| object.contains_key("frame_limit_enabled"))
                })
                .unwrap_or(false);
            match serde_json::from_str::<UserProfile>(&contents) {
                Ok(mut profile) => {
                    if !has_frame_limit_enabled {
                        profile.frame_limit_enabled = profile
                            .limit
                            .trim()
                            .parse::<usize>()
                            .map(|limit| limit > 0)
                            .unwrap_or(false);
                    }
                    (profile, None)
                }
                Err(error) => (
                    UserProfile::default(),
                    Some(format!(
                        "Could not parse user profile {}: {error}",
                        path.display()
                    )),
                ),
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => (UserProfile::default(), None),
        Err(error) => (
            UserProfile::default(),
            Some(format!(
                "Could not read user profile {}: {error}",
                path.display()
            )),
        ),
    }
}

fn save_profile_to(path: &Path, profile: &UserProfile) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Creating profile directory {}", parent.display()))?;
    }
    let contents =
        serde_json::to_string_pretty(profile).context("Serializing StarStacker user profile")?;
    fs::write(path, contents).with_context(|| format!("Writing user profile {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_defaults_open_sections_and_disabled_processing_options() {
        let profile = UserProfile::default();

        assert!(profile.section_is_open("output"));
        assert!(profile.section_is_open("performance"));
        assert!(!profile.ground_stabilize);
        assert_eq!(profile.brightness_mode, 1);
    }

    #[test]
    fn profile_roundtrips_settings_folder_and_section_states() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("profile.json");
        let profile = UserProfile {
            last_folder: Some(PathBuf::from("photos")),
            limit: "10".into(),
            memory_limit_mb: 2048,
            section_open_states: BTreeMap::from([
                ("output".into(), false),
                ("performance".into(), true),
            ]),
            ..UserProfile::default()
        };

        save_profile_to(&path, &profile).unwrap();
        let (loaded, warning) = load_profile_from(&path);

        assert_eq!(warning, None);
        assert_eq!(loaded, profile);
        assert!(!loaded.section_is_open("output"));
        assert!(loaded.section_is_open("stabilization"));
    }

    #[test]
    fn missing_profile_uses_defaults_without_warning() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("missing.json");

        let (profile, warning) = load_profile_from(&path);

        assert_eq!(profile, UserProfile::default());
        assert_eq!(warning, None);
    }

    #[test]
    fn older_profiles_use_the_default_memory_limit() {
        let profile: UserProfile = serde_json::from_str("{}").unwrap();

        assert_eq!(profile.memory_limit_mb, 1024);
        assert!(!profile.frame_limit_enabled);
        assert!(!profile.disable_live_preview);
    }

    #[test]
    fn older_profiles_with_a_frame_limit_keep_it_enabled() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("profile.json");
        fs::write(&path, r#"{"limit":"10"}"#).unwrap();

        let (profile, warning) = load_profile_from(&path);

        assert_eq!(warning, None);
        assert!(profile.frame_limit_enabled);
        assert_eq!(profile.limit, "10");
    }

    #[test]
    fn corrupt_profile_falls_back_to_default_with_warning() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("corrupt.json");
        fs::write(&path, "{not valid json").unwrap();

        let (profile, warning) = load_profile_from(&path);

        assert_eq!(profile, UserProfile::default());
        assert!(warning.is_some());
    }
}
