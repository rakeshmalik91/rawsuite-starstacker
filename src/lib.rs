pub mod cli;
pub mod gui;
pub mod image_io;
pub mod motion;
pub mod profile;
pub mod stacker;
pub mod updater;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug)]
pub struct StackOptions {
    pub input_dir: PathBuf,
    pub output_path: PathBuf,
    pub limit: usize,
    pub live_preview: bool,
    pub overwrite: bool,
    pub skip: bool,
    pub save_jpg: bool,
    pub save_steps: bool,
    pub brightness_limit: BrightnessLimit,
    pub brightness_boost: f32,
    pub threads: usize,
    pub memory_limit_mb: usize,
    pub star_stabilize: bool,
    pub ground_stabilize: bool,
    pub ground_shear: bool,
    pub smooth_radius: Option<usize>,
    pub max_rotation_degrees: f32,
    pub motion_width: u32,
    pub video_mode: Option<VideoMode>,
    pub video_fps: u32,
    pub video_width: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BrightnessLimit {
    Disabled,
    Auto,
    Threshold(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoMode {
    Trail,
    NoTrail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Brightness,
    Motion,
    Stacking,
    Complete,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BrightnessAnalytics {
    pub files: Vec<String>,
    pub values: Vec<f32>,
    pub threshold: f32,
    pub ignored: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MotionAnalytics {
    pub raw_x: Vec<f32>,
    pub raw_y: Vec<f32>,
    pub smooth_x: Vec<f32>,
    pub smooth_y: Vec<f32>,
    pub raw_rotation: Vec<f32>,
    pub smooth_rotation: Vec<f32>,
    pub raw_shear: Vec<f32>,
    pub smooth_shear: Vec<f32>,
    pub use_rotation: bool,
}

#[derive(Clone, Debug)]
pub struct ProgressEvent {
    pub stage: Stage,
    pub current: usize,
    pub total: usize,
    pub message: String,
    pub brightness: Option<BrightnessAnalytics>,
    pub motion: Option<MotionAnalytics>,
}

#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum StackEvent {
    Progress(ProgressEvent),
    Preview(image::RgbImage),
    Finished(StackResult),
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug, Default)]
pub struct StackResult {
    pub output_path: PathBuf,
    pub video_path: Option<PathBuf>,
    pub width: u32,
    pub height: u32,
    pub processed_frames: usize,
    pub skipped: bool,
    pub warnings: Vec<String>,
}

impl Default for StackOptions {
    fn default() -> Self {
        Self {
            input_dir: PathBuf::new(),
            output_path: PathBuf::new(),
            limit: 0,
            live_preview: true,
            overwrite: false,
            skip: false,
            save_jpg: false,
            save_steps: false,
            brightness_limit: BrightnessLimit::Disabled,
            brightness_boost: 1.0,
            threads: std::thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(4),
            memory_limit_mb: 1024,
            star_stabilize: false,
            ground_stabilize: false,
            ground_shear: false,
            smooth_radius: None,
            max_rotation_degrees: 5.0,
            motion_width: 1500,
            video_mode: None,
            video_fps: 30,
            video_width: 3840,
        }
    }
}

pub fn default_output_path(input_dir: &Path) -> PathBuf {
    default_output_path_with_limit(input_dir, 0)
}

pub fn default_output_path_with_limit(input_dir: &Path, limit: usize) -> PathBuf {
    let folder_name = input_dir
        .file_name()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| std::ffi::OsStr::new("stacked"))
        .to_string_lossy();
    let output_name = if limit > 0 {
        format!("{folder_name}.{limit}.jpg")
    } else {
        format!("{folder_name}.jpg")
    };
    input_dir
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(output_name)
}

/// Expands output path variables for the input directory and its parent.
///
/// Supported tokens are `{source}`, `{parent}`, `{folder}`, and `{folder_name}`.
/// Angle-bracket forms `<source>`, `<parent>`, `<folder>`, and `<folder name>` are aliases.
pub fn resolve_output_path_variables(input_dir: &Path, template: &Path) -> PathBuf {
    let source = input_dir.to_string_lossy();
    let parent = input_dir
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_string_lossy();
    let folder = input_dir
        .file_name()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| std::ffi::OsStr::new("stacked"))
        .to_string_lossy();
    let mut expanded = template.to_string_lossy().into_owned();

    for (token, value) in [
        ("{source}", source.as_ref()),
        ("<source>", source.as_ref()),
        ("{parent}", parent.as_ref()),
        ("<parent>", parent.as_ref()),
        ("{folder}", folder.as_ref()),
        ("{folder_name}", folder.as_ref()),
        ("<folder>", folder.as_ref()),
        ("<folder name>", folder.as_ref()),
    ] {
        expanded = expanded.replace(token, value);
    }

    PathBuf::from(expanded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_defaults_disable_brightness_filter_and_stabilization() {
        let options = StackOptions::default();

        assert_eq!(options.brightness_limit, BrightnessLimit::Disabled);
        assert!(!options.ground_stabilize);
        assert!(!options.star_stabilize);
    }

    #[test]
    fn default_output_is_a_sibling_named_after_the_source_folder() {
        let parent = tempfile::tempdir().unwrap();
        let input_dir = parent.path().join("Star Trail");
        std::fs::create_dir(&input_dir).unwrap();

        assert_eq!(
            default_output_path(&input_dir),
            parent.path().join("Star Trail.jpg")
        );
    }

    #[test]
    fn limited_default_output_preserves_multi_dot_folder_name() {
        let parent = tempfile::tempdir().unwrap();
        let input_dir = parent.path().join("ABC.XYZ.PQR");

        assert_eq!(
            default_output_path_with_limit(&input_dir, 10),
            parent.path().join("ABC.XYZ.PQR.10.jpg")
        );
        assert_eq!(
            default_output_path_with_limit(&input_dir, 0),
            parent.path().join("ABC.XYZ.PQR.jpg")
        );
    }

    #[test]
    fn output_path_variables_expand_source_and_folder_aliases() {
        let parent = tempfile::tempdir().unwrap();
        let input_dir = parent.path().join("Star Trail");
        let template = Path::new("{source}/../{folder}.jpg");

        assert_eq!(
            resolve_output_path_variables(&input_dir, template),
            input_dir.join("..").join("Star Trail.jpg")
        );
        assert_eq!(
            resolve_output_path_variables(&input_dir, Path::new("<source>/../<folder name>.mp4")),
            input_dir.join("..").join("Star Trail.mp4")
        );
        assert_eq!(
            resolve_output_path_variables(&input_dir, Path::new("{parent}/{folder_name}.jpg")),
            parent.path().join("Star Trail.jpg")
        );
    }
}
