use std::{path::PathBuf, sync::atomic::AtomicBool};

use anyhow::{Context, Result, anyhow};
use clap::{Parser, ValueEnum};

use crate::{
    BrightnessLimit, StackEvent, StackOptions, VideoMode, default_output_path_with_limit,
    resolve_output_path_variables, stacker::run_stack,
};

#[derive(Debug, Parser)]
#[command(
    name = "rawsuite-starstacker-cli",
    about = "RawSuite - StarStacker: stack RAW or raster image sequences into star trails"
)]
struct Cli {
    #[arg(value_name = "INPUT_DIRECTORY")]
    input_dir: Option<PathBuf>,
    #[arg(long, help = "Launch the desktop interface")]
    gui: bool,
    #[arg(long, help = "Skip the startup splash screen")]
    no_splash: bool,
    #[arg(
        short,
        long,
        value_name = "FILE_OR_DIRECTORY",
        help = "Output path; variables: {source}, {parent}, {folder}, {folder_name}"
    )]
    output: Option<PathBuf>,
    #[arg(
        long,
        default_value_t = 0,
        help = "Process at most this many frames; 0 means all"
    )]
    limit: usize,
    #[arg(long)]
    save_jpg: bool,
    #[arg(long)]
    ground_stabilize: bool,
    #[arg(long)]
    ground_shear: bool,
    #[arg(long)]
    star_stabilize: bool,
    #[arg(long)]
    save_steps: bool,
    #[arg(long, default_value_t = 1.0)]
    bright: f32,
    #[arg(long, default_value_t = default_threads())]
    threads: usize,
    #[arg(long, default_value_t = 1024, value_name = "MIB")]
    memory_limit: usize,
    #[arg(long)]
    overwrite: bool,
    #[arg(long)]
    skip: bool,
    #[arg(long)]
    smooth: Option<usize>,
    #[arg(long, default_value = "none", value_name = "auto|none|0..1")]
    brightness_limit: String,
    #[arg(long, default_value_t = 5.0)]
    max_rotation: f32,
    #[arg(long, default_value_t = 1500)]
    motion_width: u32,
    #[arg(long, value_enum, num_args = 0..=1, default_missing_value = "trail")]
    video: Option<VideoArg>,
    #[arg(long, default_value_t = 30)]
    fps: u32,
    #[arg(long, default_value_t = 3840)]
    video_width: u32,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
#[value(rename_all = "kebab-case")]
enum VideoArg {
    Trail,
    NoTrail,
}

pub fn run() -> Result<()> {
    let cli = Cli::parse();
    if cli.gui || cli.input_dir.is_none() {
        crate::gui::run(cli.no_splash, cli.input_dir)
            .map_err(|error| anyhow!("Could not start desktop UI: {error}"))?;
        return Ok(());
    }

    let input_dir = cli.input_dir.context("Missing input directory")?;
    let brightness_limit = parse_brightness_limit(&cli.brightness_limit)?;
    let default_path = default_output_path_with_limit(&input_dir, cli.limit);
    let output_template = cli.output.unwrap_or_else(|| default_path.clone());
    let mut output_path = resolve_output_path_variables(&input_dir, &output_template);
    if output_path.is_dir() {
        output_path = output_path.join(default_path.file_name().unwrap_or_default());
    }
    if output_path.extension().is_none() {
        output_path.set_extension("jpg");
    }

    let options = StackOptions {
        input_dir,
        output_path,
        limit: cli.limit,
        live_preview: true,
        overwrite: cli.overwrite,
        skip: cli.skip,
        save_jpg: cli.save_jpg,
        save_steps: cli.save_steps,
        brightness_limit,
        brightness_boost: cli.bright,
        threads: cli.threads.max(1),
        memory_limit_mb: cli.memory_limit.max(1),
        star_stabilize: cli.star_stabilize,
        ground_stabilize: cli.ground_stabilize,
        ground_shear: cli.ground_shear,
        smooth_radius: cli.smooth,
        max_rotation_degrees: cli.max_rotation,
        motion_width: cli.motion_width,
        video_mode: cli.video.map(|mode| match mode {
            VideoArg::Trail => VideoMode::Trail,
            VideoArg::NoTrail => VideoMode::NoTrail,
        }),
        video_fps: cli.fps.max(1),
        video_width: cli.video_width,
    };
    let cancellation = AtomicBool::new(false);
    let result = run_stack(&options, &cancellation, &|event| {
        if let StackEvent::Progress(progress) = event {
            println!(
                "[{:?}] {}/{} {}",
                progress.stage, progress.current, progress.total, progress.message
            );
        }
    })?
    .ok_or_else(|| anyhow!("Processing was cancelled"))?;
    if result.skipped {
        println!("Skipped existing output: {}", result.output_path.display());
    } else {
        println!(
            "Saved {}x{} image to {}",
            result.width,
            result.height,
            result.output_path.display()
        );
        if let Some(video) = &result.video_path {
            println!("Saved video to {}", video.display());
        }
    }
    for warning in result.warnings {
        eprintln!("Warning: {warning}");
    }
    Ok(())
}

fn parse_brightness_limit(value: &str) -> Result<BrightnessLimit> {
    let normalized = value.trim().to_ascii_lowercase();
    if normalized == "auto" {
        return Ok(BrightnessLimit::Auto);
    }
    if normalized == "none" || normalized == "1.0" {
        return Ok(BrightnessLimit::Disabled);
    }
    let threshold = normalized
        .parse::<f32>()
        .with_context(|| format!("Invalid brightness threshold: {value}"))?;
    if !threshold.is_finite() || !(0.0..=1.0).contains(&threshold) {
        return Err(anyhow!("Brightness threshold must be between 0 and 1"));
    }
    Ok(BrightnessLimit::Threshold(threshold))
}

fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_brightness_filter_modes() {
        assert_eq!(
            parse_brightness_limit("auto").unwrap(),
            BrightnessLimit::Auto
        );
        assert_eq!(
            parse_brightness_limit("none").unwrap(),
            BrightnessLimit::Disabled
        );
        assert_eq!(
            parse_brightness_limit("0.85").unwrap(),
            BrightnessLimit::Threshold(0.85)
        );
        assert_eq!(
            parse_brightness_limit("AUTO").unwrap(),
            BrightnessLimit::Auto
        );
        assert_eq!(
            parse_brightness_limit("0.0").unwrap(),
            BrightnessLimit::Threshold(0.0)
        );
        assert_eq!(
            parse_brightness_limit("1.0").unwrap(),
            BrightnessLimit::Disabled
        );
        assert!(parse_brightness_limit("-0.1").is_err());
        assert!(parse_brightness_limit("1.2").is_err());
        assert!(parse_brightness_limit("invalid").is_err());
    }

    #[test]
    fn cli_defaults_disable_brightness_filter_and_stabilization() {
        let cli = Cli::try_parse_from(["rawsuite-starstacker-cli", "frames"]).unwrap();

        assert_eq!(cli.brightness_limit, "none");
        assert!(!cli.ground_stabilize);
        assert!(!cli.star_stabilize);
        assert_eq!(cli.memory_limit, 1024);
    }

    #[test]
    fn cli_accepts_a_custom_memory_limit() {
        let cli = Cli::try_parse_from([
            "rawsuite-starstacker-cli",
            "frames",
            "--memory-limit",
            "512",
        ])
        .unwrap();

        assert_eq!(cli.memory_limit, 512);
    }
}
