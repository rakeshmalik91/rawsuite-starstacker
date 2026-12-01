use std::{
    collections::HashMap,
    fs::File,
    io::{BufReader, BufWriter},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use anyhow::{Context, Result, anyhow};
use bytes::Bytes;
use chrono::Local;
use image::{
    GrayImage, Luma, RgbImage,
    imageops::{self, FilterType},
};
use mp4::{AvcConfig, Mp4Config, Mp4Reader, Mp4Sample, Mp4Writer, TrackConfig};
use openh264::{
    OpenH264API,
    encoder::{Encoder, EncoderConfig, FrameRate, FrameType},
    formats::{RgbSliceU8, YUVBuffer},
    nal_units,
};
use rayon::{ThreadPoolBuilder, prelude::*};
use serde::Serialize;

use crate::{
    BrightnessAnalytics, BrightnessLimit, MotionAnalytics, ProgressEvent, StackEvent, StackOptions,
    StackResult, Stage, VideoMode,
    image_io::{
        copy_exif_from_source, decode_rgb, is_supported_image, mean_brightness, resize_rgb,
        write_jpeg,
    },
    motion::{
        AffineCorrection, RelativeMotion, brightest_star, compose_affine, detect_ground_features,
        estimate_ground_motion, estimate_ground_motion_with_features, median_filter_motion,
        smooth_curve, smooth_curve_time_aware, track_star, warp_gray, warp_rgb,
    },
};

const AUTO_BRIGHTNESS_FACTOR: f32 = 0.5;
const DEFAULT_SMOOTH_MIN: usize = 20;
const DEFAULT_SMOOTH_FACTOR: f32 = 1.0;
const MIN_TIMESTAMP_DIFF_SECONDS: i64 = 1;
const BYTES_PER_MIB: usize = 1024 * 1024;
const ESTIMATED_BYTES_PER_PIXEL: usize = 16;
const PREVIEW_MAX_EDGE: u32 = 960;
const PREVIEW_EVERY_N_FRAMES: usize = 10;
const VIDEO_SEGMENT_FRAMES: usize = 100;

#[derive(Serialize)]
struct MotionDataFile {
    files: Vec<String>,
    raw_x: Vec<f32>,
    raw_y: Vec<f32>,
    smooth_x: Vec<f32>,
    smooth_y: Vec<f32>,
    raw_rotation: Vec<f32>,
    smooth_rotation: Vec<f32>,
    raw_shear: Vec<f32>,
    smooth_shear: Vec<f32>,
    use_rotation: bool,
}

pub fn run_stack(
    options: &StackOptions,
    cancel: &AtomicBool,
    callback: &(dyn Fn(StackEvent) + Sync),
) -> Result<Option<StackResult>> {
    if !options.input_dir.is_dir() {
        return Err(anyhow!(
            "Input directory does not exist: {}",
            options.input_dir.display()
        ));
    }

    let mut files = discover_files(&options.input_dir)?;
    if options.limit > 0 {
        files.truncate(options.limit);
    }
    if files.is_empty() {
        return Err(anyhow!(
            "No supported images found in {}",
            options.input_dir.display()
        ));
    }

    let threads = options.threads.max(1);
    let pool = ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|index| format!("star-stack-{index}"))
        .build()
        .context("Creating image-processing thread pool")?;
    let mut warnings = Vec::new();

    let (mut output_path, unique_output) =
        resolve_output_path(&options.output_path, options.overwrite, options.skip)?;
    if unique_output {
        emit_progress(
            callback,
            Stage::Stacking,
            0,
            files.len(),
            format!("Output exists; saving to {}", output_path.display()),
        );
    }

    if output_path.extension().is_none() {
        output_path.set_extension("jpg");
    }
    if let Some(parent) = output_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Creating output directory {}", parent.display()))?;
    }

    if output_path.exists() && options.skip {
        return Ok(Some(StackResult {
            output_path,
            skipped: true,
            ..StackResult::default()
        }));
    }

    let mut files = files;
    let mut brightness_analytics = None;
    if options.brightness_limit != BrightnessLimit::Disabled {
        emit_progress(
            callback,
            Stage::Brightness,
            0,
            files.len(),
            "Measuring frame brightness".into(),
        );
        let completed = AtomicUsize::new(0);
        let mut brightness_values = pool.install(|| {
            files
                .par_iter()
                .map(|path| {
                    if cancel.load(Ordering::Relaxed) {
                        return (path.clone(), None);
                    }
                    let value = mean_brightness(path);
                    let index = completed.fetch_add(1, Ordering::Relaxed) + 1;
                    emit_progress(
                        callback,
                        Stage::Brightness,
                        index,
                        files.len(),
                        format!("Analysing brightness: {index}/{}", files.len()),
                    );
                    (path.clone(), Some(value))
                })
                .collect::<Vec<_>>()
        });
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }

        let mut numeric_values = Vec::with_capacity(brightness_values.len());
        for (path, result) in &mut brightness_values {
            let value = match result.take() {
                Some(Ok(value)) => value,
                Some(Err(error)) => {
                    warnings.push(format!(
                        "Could not read brightness for {}: {error:#}",
                        path.display()
                    ));
                    0.0
                }
                None => 0.0,
            };
            numeric_values.push(value);
        }
        let threshold = match options.brightness_limit {
            BrightnessLimit::Disabled => 1.0,
            BrightnessLimit::Threshold(threshold) => threshold.clamp(0.0, 1.0),
            BrightnessLimit::Auto => auto_brightness_threshold(&numeric_values),
        };
        let ignored: Vec<PathBuf> = brightness_values
            .iter()
            .zip(&numeric_values)
            .filter_map(|((path, _), value)| (*value > threshold).then_some(path.clone()))
            .collect();
        let analytics = BrightnessAnalytics {
            files: files
                .iter()
                .map(|path| {
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect(),
            values: numeric_values,
            threshold,
            ignored: ignored
                .iter()
                .map(|path| {
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect(),
        };
        files.retain(|path| !ignored.contains(path));
        brightness_analytics = Some(analytics.clone());
        callback(StackEvent::Progress(ProgressEvent {
            stage: Stage::Brightness,
            current: files.len(),
            total: files.len() + ignored.len(),
            message: format!(
                "Brightness analysis complete; kept {} and discarded {} frames",
                files.len(),
                ignored.len()
            ),
            brightness: Some(analytics),
            motion: None,
        }));
        if files.is_empty() {
            return Err(anyhow!("No frames remain after brightness filtering"));
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }

    let corrections = if options.ground_stabilize || options.star_stabilize {
        match capture_motion(&files, options, cancel, callback)? {
            Some((corrections, _analytics)) => corrections,
            None => return Ok(None),
        }
    } else {
        vec![AffineCorrection::default(); files.len()]
    };

    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }

    let export_dir = if options.save_jpg {
        let mut directory = options.input_dir.clone();
        let name = options
            .input_dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        directory.set_file_name(format!("{name}_jpg"));
        std::fs::create_dir_all(&directory)
            .with_context(|| format!("Creating JPEG export folder {}", directory.display()))?;
        Some(directory)
    } else {
        None
    };

    let video_path = options.video_mode.map(|_| video_output_path(&output_path));
    let mut video = None;
    let mut stacked: Option<RgbImage> = None;
    let mut first_size = None;
    let mut processed_frames = 0;
    let mut next_index = 0;
    let total = files.len();

    while next_index < total && stacked.is_none() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        match process_frame(
            next_index,
            &files[next_index],
            &corrections,
            options,
            export_dir.as_deref(),
        ) {
            Ok(frame) => {
                first_size = Some(frame.dimensions());
                stacked = Some(frame);
            }
            Err(error) => warnings.push(format!(
                "Skipped {}: {error:#}",
                files[next_index].display()
            )),
        }
        processed_frames += usize::from(stacked.is_some());
        next_index += 1;
        if stacked.is_some() {
            let current_stack = stacked.as_ref().unwrap();
            if let Some(path) = video_path.as_deref() {
                match VideoRecorder::new(
                    path,
                    current_stack,
                    options.video_fps,
                    options.video_width,
                ) {
                    Ok(sink) => video = Some(sink),
                    Err(error) => warnings.push(format!("Video export unavailable: {error:#}")),
                }
            }
            if options.live_preview {
                emit_preview(callback, current_stack);
            }
        }
        emit_progress(
            callback,
            Stage::Stacking,
            next_index,
            total,
            format!("Decoding initial frame {next_index}/{total}"),
        );
    }

    let Some(mut stacked_image) = stacked else {
        return Err(anyhow!("Could not decode any source frames"));
    };
    let dimensions = first_size.unwrap_or(stacked_image.dimensions());
    let batch_size = frame_batch_size(dimensions, threads, options.memory_limit_mb);
    if batch_size < threads {
        emit_progress(
            callback,
            Stage::Stacking,
            next_index,
            total,
            format!(
                "Estimated {} MiB memory budget limits frame concurrency to {batch_size} (configured worker threads: {threads})",
                options.memory_limit_mb.max(1)
            ),
        );
    }

    while next_index < total {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let batch_end = (next_index + batch_size).min(total);
        let indices: Vec<usize> = (next_index..batch_end).collect();
        let frames: Vec<(usize, Result<RgbImage, String>)> = pool.install(|| {
            indices
                .par_iter()
                .map(|&index| {
                    if cancel.load(Ordering::Relaxed) {
                        return (index, Err("Cancelled".to_string()));
                    }
                    (
                        index,
                        process_frame(
                            index,
                            &files[index],
                            &corrections,
                            options,
                            export_dir.as_deref(),
                        )
                        .map_err(|error| format!("{error:#}")),
                    )
                })
                .collect()
        });

        for (index, result) in frames {
            if cancel.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let frame = match result {
                Ok(frame) => frame,
                Err(error) if error == "Cancelled" => return Ok(None),
                Err(error) => {
                    warnings.push(format!("Skipped {}: {error}", files[index].display()));
                    next_index = index + 1;
                    continue;
                }
            };
            if frame.dimensions() != stacked_image.dimensions() {
                warnings.push(format!(
                    "Skipped {}: dimensions {:?} do not match output {:?}",
                    files[index].display(),
                    frame.dimensions(),
                    stacked_image.dimensions()
                ));
                next_index = index + 1;
                continue;
            }

            merge_lighten(&mut stacked_image, &frame);
            processed_frames += 1;
            if let Some(recorder) = video.as_mut() {
                let video_frame = match options.video_mode {
                    Some(VideoMode::Trail) => &stacked_image,
                    Some(VideoMode::NoTrail) => &frame,
                    None => unreachable!(),
                };
                let video_error = recorder.write_frame(video_frame).err();
                if let Some(error) = video_error {
                    if let Some(recorder) = video.take() {
                        match recorder.finish() {
                            Ok(()) => warnings.push(format!(
                                "Video export stopped after {processed_frames} frames: {error:#}. A partial video was saved to {}",
                                video_path.as_deref().unwrap().display()
                            )),
                            Err(finalize_error) => warnings.push(format!(
                                "Video export stopped after {processed_frames} frames: {error:#}. Could not finalize partial video: {finalize_error:#}"
                            )),
                        }
                    }
                }
            }

            if options.save_steps && (processed_frames % 5 == 0 || index + 1 == total) {
                write_jpeg(&output_path, &stacked_image, 90)?;
            }
            if options.live_preview && should_emit_preview(processed_frames) {
                emit_preview(callback, &stacked_image);
            }
            emit_progress(
                callback,
                Stage::Stacking,
                index + 1,
                total,
                format!("Stacked frame {}/{}", index + 1, total),
            );
            next_index = index + 1;
        }
    }

    if let Some(recorder) = video.take() {
        if let Err(error) = recorder.finish() {
            warnings.push(format!("Could not finalize video output: {error:#}"));
        }
    }

    write_jpeg(&output_path, &stacked_image, 95)?;
    let source_for_metadata = files.last().map(PathBuf::as_path).unwrap_or(&files[0]);
    match copy_exif_from_source(source_for_metadata, &output_path) {
        Ok(true) => {}
        Ok(false) => warnings.push(format!(
            "No compatible EXIF metadata found in {}",
            source_for_metadata.display()
        )),
        Err(error) => warnings.push(format!("Could not copy EXIF metadata: {error:#}")),
    }
    if options.live_preview {
        emit_preview(callback, &stacked_image);
    }
    let result = StackResult {
        output_path,
        video_path: video_path.filter(|path| path.exists()),
        width: stacked_image.width(),
        height: stacked_image.height(),
        processed_frames,
        skipped: false,
        warnings,
    };
    callback(StackEvent::Progress(ProgressEvent {
        stage: Stage::Complete,
        current: total,
        total,
        message: format!(
            "Saved {} ({} x {})",
            result.output_path.display(),
            result.width,
            result.height
        ),
        brightness: brightness_analytics,
        motion: None,
    }));
    Ok(Some(result))
}

fn discover_files(input_dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = std::fs::read_dir(input_dir)
        .with_context(|| format!("Reading input directory {}", input_dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_file() && is_supported_image(path))
        .collect::<Vec<_>>();
    files.sort();
    Ok(files)
}

fn resolve_output_path(path: &Path, overwrite: bool, skip: bool) -> Result<(PathBuf, bool)> {
    if path.as_os_str().is_empty() {
        return Err(anyhow!("An output path is required"));
    }
    if path.is_dir() {
        return Err(anyhow!(
            "Output path must be a file, not a directory: {}",
            path.display()
        ));
    }
    if !path.exists() || overwrite || skip {
        return Ok((path.to_path_buf(), false));
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("jpg");
    let timestamp = Local::now().format("%Y%m%d_%H%M%S");
    let base = parent.join(format!("{stem}_{timestamp}"));
    let mut candidate = base.with_extension(extension);
    let mut counter = 1;
    while candidate.exists() {
        candidate = parent.join(format!("{stem}_{timestamp}_{counter}.{extension}"));
        counter += 1;
    }
    Ok((candidate, true))
}

fn auto_brightness_threshold(values: &[f32]) -> f32 {
    let clean: Vec<f32> = values
        .iter()
        .copied()
        .filter(|value| *value > 0.0)
        .collect();
    if clean.is_empty() {
        return 1.0;
    }
    let mean = clean.iter().sum::<f32>() / clean.len() as f32;
    let variance = clean
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f32>()
        / clean.len() as f32;
    (mean + AUTO_BRIGHTNESS_FACTOR * variance.sqrt()).clamp(0.0, 1.0)
}

fn live_motion_analytics(
    relative: &[RelativeMotion],
    scale: f32,
    star_stabilize: bool,
    rotation_enabled: bool,
) -> MotionAnalytics {
    let (x_values, y_values, rotation_values, shear_values) = if star_stabilize {
        (
            relative.iter().map(|motion| motion.x / scale).collect(),
            relative.iter().map(|motion| motion.y / scale).collect(),
            Vec::new(),
            Vec::new(),
        )
    } else {
        let cleaned = median_filter_motion(relative);
        let (mut x, mut y, mut rotation, mut shear) = (0.0, 0.0, 0.0, 0.0);
        let mut x_values = Vec::with_capacity(cleaned.len());
        let mut y_values = Vec::with_capacity(cleaned.len());
        let mut rotation_values = Vec::with_capacity(cleaned.len());
        let mut shear_values = Vec::with_capacity(cleaned.len());
        for motion in cleaned {
            x += motion.x;
            y += motion.y;
            rotation += motion.angle;
            shear += motion.shear;
            x_values.push(x / scale);
            y_values.push(y / scale);
            rotation_values.push(rotation.to_degrees());
            shear_values.push(shear);
        }
        (x_values, y_values, rotation_values, shear_values)
    };

    MotionAnalytics {
        raw_x: x_values,
        raw_y: y_values,
        raw_rotation: rotation_values,
        raw_shear: shear_values,
        use_rotation: rotation_enabled,
        ..MotionAnalytics::default()
    }
}

fn capture_motion(
    files: &[PathBuf],
    options: &StackOptions,
    cancel: &AtomicBool,
    callback: &(dyn Fn(StackEvent) + Sync),
) -> Result<Option<(Vec<AffineCorrection>, MotionAnalytics)>> {
    let total = files.len();
    let timestamps = extract_timestamps(files);
    let sample_step = (total / 10).max(1);
    let mut samples: HashMap<usize, GrayImage> = HashMap::new();
    let mut relative = Vec::with_capacity(total);
    let mut first_gray = None;
    let mut previous_gray = None;
    let mut previous_motion_features = None;
    let mut star_position = (0.0, 0.0);
    let mut scale = 1.0_f32;
    let progress_step = (total / 100).max(1);

    for (index, path) in files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        emit_progress(
            callback,
            Stage::Motion,
            index,
            total,
            format!(
                "Loading motion reference {}/{}: {}",
                index + 1,
                total,
                path.file_name().unwrap_or_default().to_string_lossy()
            ),
        );
        let motion_brightness = if crate::image_io::is_raw_image(path) {
            8.0
        } else {
            3.0
        };
        let image = decode_rgb(path, motion_brightness)
            .with_context(|| format!("Reading motion reference {}", path.display()))?;
        emit_progress(
            callback,
            Stage::Motion,
            index,
            total,
            format!("Estimating jitter {}/{}", index + 1, total),
        );
        let target_width = if options.motion_width == 0 {
            image.width()
        } else {
            image.width().min(options.motion_width).max(1)
        };
        scale = target_width as f32 / image.width() as f32;
        let target_height = ((image.height() as f32 * scale) as u32).max(1);
        let reduced = imageops::resize(&image, target_width, target_height, FilterType::Triangle);
        let gray = to_grayscale(&reduced);
        let current_motion_features =
            if !options.star_stabilize && options.max_rotation_degrees > 0.0 {
                Some(detect_ground_features(&gray))
            } else {
                None
            };

        if index == 0 {
            star_position = brightest_star(&gray);
            first_gray = Some(gray.clone());
            previous_gray = Some(gray.clone());
            previous_motion_features = current_motion_features;
            relative.push(RelativeMotion::default());
        } else if options.star_stabilize {
            let (new_position, _) =
                track_star(first_gray.as_ref().unwrap(), &gray, star_position, 100);
            star_position = new_position;
            relative.push(RelativeMotion {
                x: star_position.0,
                y: star_position.1,
                ..RelativeMotion::default()
            });
            previous_gray = Some(gray.clone());
        } else {
            let previous = previous_gray.as_ref().unwrap();
            let motion = match (
                previous_motion_features.as_ref(),
                current_motion_features.as_ref(),
            ) {
                (Some(previous_features), Some(current_features)) => {
                    estimate_ground_motion_with_features(
                        previous,
                        &gray,
                        options.max_rotation_degrees,
                        options.ground_shear,
                        previous_features,
                        current_features,
                    )
                }
                _ => estimate_ground_motion(
                    previous,
                    &gray,
                    options.max_rotation_degrees,
                    options.ground_shear,
                ),
            };
            relative.push(motion);
            previous_gray = Some(gray.clone());
            previous_motion_features = current_motion_features;
        }
        if index == 0 || index % sample_step == 0 || index + 1 == total {
            samples.insert(index, gray);
        }
        let progress_message = format!("Analysing jitter: {}/{}", index + 1, total);
        if index % progress_step == 0 || index + 1 == total {
            emit_motion_progress(
                callback,
                index + 1,
                total,
                progress_message,
                live_motion_analytics(
                    &relative,
                    scale,
                    options.star_stabilize,
                    options.max_rotation_degrees > 0.0,
                ),
            );
        } else {
            emit_progress(callback, Stage::Motion, index + 1, total, progress_message);
        }
    }

    if options.star_stabilize {
        let x_values: Vec<f32> = relative.iter().map(|motion| motion.x).collect();
        let y_values: Vec<f32> = relative.iter().map(|motion| motion.y).collect();
        let radius = options.smooth_radius.unwrap_or_else(|| {
            DEFAULT_SMOOTH_MIN.max((total as f32 * DEFAULT_SMOOTH_FACTOR) as usize)
        });
        let x_guide = smooth_curve(&x_values, radius);
        let y_guide = smooth_curve(&y_values, radius);
        let corrections = relative
            .iter()
            .enumerate()
            .map(|(index, _)| AffineCorrection {
                tx: (x_guide[index] - x_values[index]) / scale,
                ty: (y_guide[index] - y_values[index]) / scale,
                ..AffineCorrection::default()
            })
            .collect();
        let analytics = MotionAnalytics {
            raw_x: x_values.iter().map(|value| value / scale).collect(),
            raw_y: y_values.iter().map(|value| value / scale).collect(),
            smooth_x: x_guide.iter().map(|value| value / scale).collect(),
            smooth_y: y_guide.iter().map(|value| value / scale).collect(),
            ..MotionAnalytics::default()
        };
        return Ok(Some((corrections, analytics)));
    }

    let cleaned = median_filter_motion(&relative);
    let max_rotation = if options.max_rotation_degrees > 0.0 {
        options.max_rotation_degrees.to_radians()
    } else {
        1.0_f32.to_radians()
    };
    let mut motion_path = Vec::with_capacity(total);
    let (mut cumulative_x, mut cumulative_y, mut cumulative_angle, mut cumulative_shear) =
        (0.0, 0.0, 0.0, 0.0);
    for motion in cleaned {
        cumulative_x += motion.x;
        cumulative_y += motion.y;
        cumulative_angle += motion.angle.clamp(-max_rotation, max_rotation);
        cumulative_shear += motion.shear;
        motion_path.push(RelativeMotion {
            x: cumulative_x,
            y: cumulative_y,
            angle: cumulative_angle,
            shear: cumulative_shear,
        });
    }
    let x_values: Vec<f32> = motion_path.iter().map(|motion| motion.x).collect();
    let y_values: Vec<f32> = motion_path.iter().map(|motion| motion.y).collect();
    let angle_values: Vec<f32> = motion_path.iter().map(|motion| motion.angle).collect();
    let shear_values: Vec<f32> = motion_path.iter().map(|motion| motion.shear).collect();
    let radius = options
        .smooth_radius
        .unwrap_or_else(|| DEFAULT_SMOOTH_MIN.max((total as f32 * DEFAULT_SMOOTH_FACTOR) as usize));
    let x_guide = smooth_values(&x_values, timestamps.as_deref(), radius);
    let y_guide = smooth_values(&y_values, timestamps.as_deref(), radius);
    let angle_guide = polynomial_time_guide(&angle_values, timestamps.as_deref());
    let shear_guide = smooth_curve(&shear_values, radius);

    let mut translated = Vec::with_capacity(total);
    let mut rotated = Vec::with_capacity(total);
    for index in 0..total {
        let tx = (x_guide[index] - x_values[index]) / scale;
        let ty = (y_guide[index] - y_values[index]) / scale;
        let angle = angle_guide[index] - angle_values[index];
        let shear = if options.ground_shear {
            shear_guide[index] - shear_values[index]
        } else {
            0.0
        };
        translated.push(AffineCorrection {
            tx,
            ty,
            ..AffineCorrection::default()
        });
        rotated.push(AffineCorrection {
            tx,
            ty,
            angle,
            shear,
        });
    }

    let use_rotation = validate_rotation(
        &samples,
        first_gray.as_ref().unwrap(),
        &x_values,
        &y_values,
        &x_guide,
        &y_guide,
        &angle_values,
        &angle_guide,
        &shear_values,
        &shear_guide,
        options.ground_shear,
        sample_step,
    );
    let corrections = if use_rotation { rotated } else { translated };
    let analytics = MotionAnalytics {
        raw_x: x_values.iter().map(|value| value / scale).collect(),
        raw_y: y_values.iter().map(|value| value / scale).collect(),
        smooth_x: x_guide.iter().map(|value| value / scale).collect(),
        smooth_y: y_guide.iter().map(|value| value / scale).collect(),
        raw_rotation: angle_values
            .iter()
            .map(|value| value.to_degrees())
            .collect(),
        smooth_rotation: angle_guide.iter().map(|value| value.to_degrees()).collect(),
        raw_shear: shear_values.clone(),
        smooth_shear: shear_guide.clone(),
        use_rotation,
    };
    let diagnostics_dir = crate::profile::user_settings_dir();
    let diagnostics_path = diagnostics_dir.join("jitter_data.json");
    let motion_file = MotionDataFile {
        files: files
            .iter()
            .map(|path| {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect(),
        raw_x: analytics.raw_x.clone(),
        raw_y: analytics.raw_y.clone(),
        smooth_x: analytics.smooth_x.clone(),
        smooth_y: analytics.smooth_y.clone(),
        raw_rotation: analytics.raw_rotation.clone(),
        smooth_rotation: analytics.smooth_rotation.clone(),
        raw_shear: analytics.raw_shear.clone(),
        smooth_shear: analytics.smooth_shear.clone(),
        use_rotation,
    };
    match serde_json::to_vec_pretty(&motion_file) {
        Ok(bytes) => {
            if let Err(error) = std::fs::create_dir_all(&diagnostics_dir)
                .and_then(|()| std::fs::write(&diagnostics_path, bytes))
            {
                eprintln!(
                    "Could not write motion diagnostics to {}: {error}",
                    diagnostics_path.display()
                );
            }
        }
        Err(error) => eprintln!("Could not serialize motion diagnostics: {error}"),
    }
    callback(StackEvent::Progress(ProgressEvent {
        stage: Stage::Motion,
        current: total,
        total,
        message: if use_rotation {
            "Motion capture complete; rotation improves alignment".into()
        } else {
            "Motion capture complete; using translation-only stabilization".into()
        },
        brightness: None,
        motion: Some(analytics.clone()),
    }));
    Ok(Some((corrections, analytics)))
}

fn validate_rotation(
    samples: &HashMap<usize, GrayImage>,
    reference: &GrayImage,
    x_values: &[f32],
    y_values: &[f32],
    x_guide: &[f32],
    y_guide: &[f32],
    angle_values: &[f32],
    angle_guide: &[f32],
    shear_values: &[f32],
    shear_guide: &[f32],
    use_shear: bool,
    sample_step: usize,
) -> bool {
    let (width, height) = reference.dimensions();
    let y_cut = (height as f32 * 0.6) as u32;
    let reference_ground =
        imageops::crop_imm(reference, 0, y_cut, width, height - y_cut).to_image();
    let edge_width = (width / 4).max(1);
    let mut translate_edge = 0.0;
    let mut rotate_edge = 0.0;
    let mut translate_center = 0.0;
    let mut rotate_center = 0.0;
    let mut count = 0;

    for (&index, frame) in samples {
        if index == 0 || index >= x_values.len() || index % sample_step != 0 {
            continue;
        }
        let (small_width, small_height) = frame.dimensions();
        let translation_x = x_guide[index] - x_values[index];
        let translation_y = y_guide[index] - y_values[index];
        let translation = compose_affine(
            translation_x,
            translation_y,
            0.0,
            0.0,
            (small_width as f32 / 2.0, small_height as f32 / 2.0),
        );
        let angle = angle_guide[index] - angle_values[index];
        let shear = if use_shear {
            shear_guide[index] - shear_values[index]
        } else {
            0.0
        };
        let rotated = compose_affine(
            translation_x,
            translation_y,
            angle,
            shear,
            (small_width as f32 / 2.0, small_height as f32 / 2.0),
        );
        let translation_ground = imageops::crop_imm(
            &warp_gray(frame, translation),
            0,
            y_cut,
            width,
            height - y_cut,
        )
        .to_image();
        let rotated_ground =
            imageops::crop_imm(&warp_gray(frame, rotated), 0, y_cut, width, height - y_cut)
                .to_image();
        let (t_edge, t_center) =
            alignment_error(&reference_ground, &translation_ground, edge_width);
        let (r_edge, r_center) = alignment_error(&reference_ground, &rotated_ground, edge_width);
        translate_edge += t_edge;
        translate_center += t_center;
        rotate_edge += r_edge;
        rotate_center += r_center;
        count += 1;
    }
    if count == 0 {
        return false;
    }
    translate_edge /= count as f32;
    translate_center /= count as f32;
    rotate_edge /= count as f32;
    rotate_center /= count as f32;
    rotate_edge < translate_edge && rotate_center <= translate_center * 1.01
}

fn alignment_error(reference: &GrayImage, current: &GrayImage, edge_width: u32) -> (f32, f32) {
    let (width, height) = reference.dimensions();
    if current.dimensions() != (width, height) || width < edge_width * 2 + 1 {
        return (f32::MAX, f32::MAX);
    }
    let mut edge_sum = 0.0;
    let mut center_sum = 0.0;
    let mut edge_count = 0;
    let mut center_count = 0;
    for y in 0..height {
        for x in 0..width {
            let difference =
                reference.get_pixel(x, y).0[0] as f32 - current.get_pixel(x, y).0[0] as f32;
            let squared = difference * difference;
            if x < edge_width || x >= width - edge_width {
                edge_sum += squared;
                edge_count += 1;
            } else {
                center_sum += squared;
                center_count += 1;
            }
        }
    }
    (
        edge_sum / edge_count.max(1) as f32,
        center_sum / center_count.max(1) as f32,
    )
}

fn extract_timestamps(files: &[PathBuf]) -> Option<Vec<i64>> {
    let values: Vec<Option<i64>> = files
        .iter()
        .map(|path| crate::image_io::read_timestamp(path))
        .collect();
    if values.iter().all(Option::is_none) {
        return None;
    }
    let mut timestamps = Vec::with_capacity(values.len());
    for value in values {
        let timestamp = value.unwrap_or_else(|| {
            timestamps
                .last()
                .copied()
                .map(|last| last + 30)
                .unwrap_or(0)
        });
        timestamps.push(timestamp);
    }
    if timestamps
        .windows(2)
        .any(|pair| pair[1] - pair[0] < MIN_TIMESTAMP_DIFF_SECONDS)
    {
        return None;
    }
    Some(timestamps)
}

fn smooth_values(values: &[f32], timestamps: Option<&[i64]>, radius: usize) -> Vec<f32> {
    match timestamps {
        Some(timestamps) => smooth_curve_time_aware(values, timestamps, radius),
        None => smooth_curve(values, radius),
    }
}

fn polynomial_time_guide(values: &[f32], timestamps: Option<&[i64]>) -> Vec<f32> {
    if values.len() < 3 {
        return values.to_vec();
    }
    let x: Vec<f32> = if let Some(timestamps) = timestamps {
        let start = timestamps[0];
        let range = timestamps
            .last()
            .copied()
            .unwrap_or(start)
            .saturating_sub(start)
            .max(1) as f64;
        timestamps
            .iter()
            .map(|value| (value.saturating_sub(start) as f64 / range) as f32)
            .collect()
    } else {
        let last = (values.len() - 1).max(1) as f32;
        (0..values.len()).map(|index| index as f32 / last).collect()
    };
    quadratic_fit(&x, values)
}

fn quadratic_fit(x: &[f32], y: &[f32]) -> Vec<f32> {
    if x.len() != y.len() || x.len() < 3 {
        return y.to_vec();
    }
    let mut sums = [0.0_f64; 5];
    let mut rhs = [0.0_f64; 3];
    for (&x, &y) in x.iter().zip(y) {
        let x = x as f64;
        let powers = [1.0, x, x * x, x * x * x, x * x * x * x];
        for index in 0..5 {
            sums[index] += powers[index];
        }
        for index in 0..3 {
            rhs[index] += y as f64 * powers[index];
        }
    }
    let mut matrix = [
        [sums[0], sums[1], sums[2], rhs[0]],
        [sums[1], sums[2], sums[3], rhs[1]],
        [sums[2], sums[3], sums[4], rhs[2]],
    ];
    for column in 0..3 {
        let pivot = (column..3)
            .max_by(|&left, &right| {
                matrix[left][column]
                    .abs()
                    .total_cmp(&matrix[right][column].abs())
            })
            .unwrap_or(column);
        if matrix[pivot][column].abs() < 1e-12 {
            return y.to_vec();
        }
        matrix.swap(column, pivot);
        let divisor = matrix[column][column];
        for value in column..4 {
            matrix[column][value] /= divisor;
        }
        for row in 0..3 {
            if row == column {
                continue;
            }
            let factor = matrix[row][column];
            for value in column..4 {
                matrix[row][value] -= factor * matrix[column][value];
            }
        }
    }
    let coefficients = [
        matrix[0][3] as f32,
        matrix[1][3] as f32,
        matrix[2][3] as f32,
    ];
    x.iter()
        .map(|value| coefficients[0] + coefficients[1] * value + coefficients[2] * value * value)
        .collect()
}

fn frame_batch_size(dimensions: (u32, u32), threads: usize, memory_limit_mb: usize) -> usize {
    let bytes_per_frame = (dimensions.0 as usize)
        .saturating_mul(dimensions.1 as usize)
        .saturating_mul(ESTIMATED_BYTES_PER_PIXEL);
    (memory_limit_mb.max(1).saturating_mul(BYTES_PER_MIB) / bytes_per_frame.max(1))
        .max(1)
        .min(threads.max(1))
}

fn should_emit_preview(processed_frames: usize) -> bool {
    processed_frames > 0 && processed_frames % PREVIEW_EVERY_N_FRAMES == 0
}

fn process_frame(
    index: usize,
    path: &Path,
    corrections: &[AffineCorrection],
    options: &StackOptions,
    export_dir: Option<&Path>,
) -> Result<RgbImage> {
    let mut image = decode_rgb(path, options.brightness_boost)
        .with_context(|| format!("Processing {}", path.display()))?;
    if let Some(correction) = corrections.get(index) {
        if correction.tx.abs() > f32::EPSILON
            || correction.ty.abs() > f32::EPSILON
            || correction.angle.abs() > f32::EPSILON
            || correction.shear.abs() > f32::EPSILON
        {
            let matrix = compose_affine(
                correction.tx,
                correction.ty,
                correction.angle,
                correction.shear,
                (image.width() as f32 / 2.0, image.height() as f32 / 2.0),
            );
            image = warp_rgb(&image, matrix);
        }
    }
    if let Some(export_dir) = export_dir {
        let name = path.file_stem().unwrap_or_default();
        let output = export_dir.join(name).with_extension("jpg");
        write_jpeg(&output, &image, 95)?;
    }
    Ok(image)
}

fn to_grayscale(image: &RgbImage) -> GrayImage {
    GrayImage::from_fn(image.width(), image.height(), |x, y| {
        let [red, green, blue] = image.get_pixel(x, y).0;
        let value = (red as u32 * 4_899 + green as u32 * 9_617 + blue as u32 * 1_868 + 8_192) >> 14;
        Luma([value as u8])
    })
}

fn merge_lighten(stacked: &mut RgbImage, frame: &RgbImage) {
    stacked
        .as_mut()
        .par_chunks_exact_mut(3)
        .zip(frame.as_raw().par_chunks_exact(3))
        .for_each(|(current, incoming)| {
            current[0] = current[0].max(incoming[0]);
            current[1] = current[1].max(incoming[1]);
            current[2] = current[2].max(incoming[2]);
        });
}

fn emit_progress(
    callback: &(dyn Fn(StackEvent) + Sync),
    stage: Stage,
    current: usize,
    total: usize,
    message: String,
) {
    callback(StackEvent::Progress(ProgressEvent {
        stage,
        current,
        total,
        message,
        brightness: None,
        motion: None,
    }));
}

fn emit_motion_progress(
    callback: &(dyn Fn(StackEvent) + Sync),
    current: usize,
    total: usize,
    message: String,
    motion: MotionAnalytics,
) {
    callback(StackEvent::Progress(ProgressEvent {
        stage: Stage::Motion,
        current,
        total,
        message,
        brightness: None,
        motion: Some(motion),
    }));
}

fn emit_preview(callback: &(dyn Fn(StackEvent) + Sync), image: &RgbImage) {
    callback(StackEvent::Preview(resize_rgb(image, PREVIEW_MAX_EDGE)));
}

fn video_output_path(output: &Path) -> PathBuf {
    output.with_extension("mp4")
}

struct VideoSink {
    encoder: Encoder,
    writer: Mp4Writer<BufWriter<File>>,
    path: PathBuf,
    width: u32,
    height: u32,
    fps: u32,
    frame_index: u64,
    sequence_parameter_set: Vec<u8>,
    picture_parameter_set: Vec<u8>,
}

impl VideoSink {
    fn new(path: &Path, first_frame: &RgbImage, fps: u32, max_width: u32) -> Result<Self> {
        let (width, height) =
            video_dimensions(first_frame.width(), first_frame.height(), max_width);
        let mut sink = Self {
            encoder: Encoder::with_api_config(
                OpenH264API::from_source(),
                EncoderConfig::new()
                    .max_frame_rate(FrameRate::from_hz(fps.max(1) as f32))
                    .bitrate(openh264::encoder::BitRate::from_bps(
                        (width as u64 * height as u64 * fps.max(1) as u64 / 8).min(u32::MAX as u64)
                            as u32,
                    )),
            )
            .context("Creating H.264 encoder")?,
            writer: Mp4Writer::write_start(
                BufWriter::new(
                    File::create(path)
                        .with_context(|| format!("Creating video output {}", path.display()))?,
                ),
                &Mp4Config {
                    major_brand: "isom".parse()?,
                    minor_version: 512,
                    compatible_brands: vec![
                        "isom".parse()?,
                        "iso2".parse()?,
                        "avc1".parse()?,
                        "mp41".parse()?,
                    ],
                    timescale: 1000,
                },
            )?,
            path: path.to_path_buf(),
            width,
            height,
            fps: fps.max(1),
            frame_index: 0,
            sequence_parameter_set: Vec::new(),
            picture_parameter_set: Vec::new(),
        };
        sink.encode_frame(first_frame, true)?;
        Ok(sink)
    }

    fn write_frame(&mut self, frame: &RgbImage) -> Result<()> {
        self.encode_frame(frame, false)
    }

    fn encode_frame(&mut self, frame: &RgbImage, initialize: bool) -> Result<()> {
        let resized = imageops::resize(frame, self.width, self.height, FilterType::Triangle);
        let rgb = RgbSliceU8::new(
            resized.as_raw(),
            (self.width as usize, self.height as usize),
        );
        let yuv = YUVBuffer::from_rgb8_source(rgb);
        let bitstream = self.encoder.encode(&yuv).context("Encoding video frame")?;
        let sync = bitstream.frame_type() == FrameType::IDR;
        let encoded = bitstream.to_vec();
        let nals: Vec<Vec<u8>> = nal_units(&encoded)
            .map(strip_start_code)
            .filter(|nal| !nal.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if nals.is_empty() {
            return Err(anyhow!("H.264 encoder returned an empty frame"));
        }
        if initialize {
            let sequence_parameter_set = nals
                .iter()
                .find(|nal| nal.first().map(|byte| byte & 0x1f) == Some(7))
                .cloned()
                .ok_or_else(|| anyhow!("H.264 stream has no sequence parameter set"))?;
            let picture_parameter_set = nals
                .iter()
                .find(|nal| nal.first().map(|byte| byte & 0x1f) == Some(8))
                .cloned()
                .ok_or_else(|| anyhow!("H.264 stream has no picture parameter set"))?;
            self.sequence_parameter_set = sequence_parameter_set.clone();
            self.picture_parameter_set = picture_parameter_set.clone();
            self.writer.add_track(&TrackConfig::from(AvcConfig {
                width: self.width as u16,
                height: self.height as u16,
                seq_param_set: sequence_parameter_set,
                pic_param_set: picture_parameter_set,
            }))?;
        }
        let mut sample_bytes = Vec::new();
        for nal in nals {
            if matches!(nal.first().map(|byte| byte & 0x1f), Some(7 | 8)) {
                continue;
            }
            sample_bytes.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            sample_bytes.extend_from_slice(&nal);
        }
        if sample_bytes.is_empty() {
            return Err(anyhow!("H.264 encoder produced no video NAL units"));
        }
        let duration = (1000 / self.fps).max(1);
        self.writer.write_sample(
            1,
            &Mp4Sample {
                start_time: self.frame_index * duration as u64,
                duration,
                rendering_offset: 0,
                is_sync: sync,
                bytes: Bytes::from(sample_bytes),
            },
        )?;
        self.frame_index += 1;
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        self.writer.write_end()?;
        Ok(())
    }
}

struct VideoRecorder {
    output_path: PathBuf,
    temp_dir: tempfile::TempDir,
    fps: u32,
    max_width: u32,
    width: u32,
    height: u32,
    sequence_parameter_set: Vec<u8>,
    picture_parameter_set: Vec<u8>,
    segments: Vec<PathBuf>,
    current: Option<VideoSink>,
    frames_in_current_segment: usize,
}

impl VideoRecorder {
    fn new(output_path: &Path, first_frame: &RgbImage, fps: u32, max_width: u32) -> Result<Self> {
        let parent = output_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let temp_dir = tempfile::Builder::new()
            .prefix("rawsuite-starstacker-video-")
            .tempdir_in(parent)
            .with_context(|| {
                format!("Creating temporary video segments in {}", parent.display())
            })?;
        let segment_path = temp_dir.path().join("segment-00000.mp4");
        let first = VideoSink::new(&segment_path, first_frame, fps, max_width)?;
        let recorder = Self {
            output_path: output_path.to_path_buf(),
            temp_dir,
            fps: fps.max(1),
            max_width,
            width: first.width,
            height: first.height,
            sequence_parameter_set: first.sequence_parameter_set.clone(),
            picture_parameter_set: first.picture_parameter_set.clone(),
            segments: Vec::new(),
            current: Some(first),
            frames_in_current_segment: 1,
        };
        Ok(recorder)
    }

    fn write_frame(&mut self, frame: &RgbImage) -> Result<()> {
        if self.current.is_none() {
            let segment_path = self
                .temp_dir
                .path()
                .join(format!("segment-{:05}.mp4", self.segments.len()));
            self.current = Some(VideoSink::new(
                &segment_path,
                frame,
                self.fps,
                self.max_width,
            )?);
            self.frames_in_current_segment = 1;
        } else {
            self.current
                .as_mut()
                .context("Video encoder is unavailable")?
                .write_frame(frame)?;
            self.frames_in_current_segment += 1;
            if self.frames_in_current_segment >= VIDEO_SEGMENT_FRAMES {
                self.finish_current_segment()?;
            }
        }
        Ok(())
    }

    fn finish_current_segment(&mut self) -> Result<()> {
        if let Some(sink) = self.current.take() {
            let path = sink.path.clone();
            sink.finish()
                .with_context(|| format!("Finalizing video segment {}", path.display()))?;
            self.segments.push(path);
            merge_video_segments(
                &self.segments,
                &self.output_path,
                self.width,
                self.height,
                &self.sequence_parameter_set,
                &self.picture_parameter_set,
            )
            .context("Saving video checkpoint")?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        self.finish_current_segment()
    }
}

fn merge_video_segments(
    segments: &[PathBuf],
    output_path: &Path,
    width: u32,
    height: u32,
    sequence_parameter_set: &[u8],
    picture_parameter_set: &[u8],
) -> Result<()> {
    let parent = output_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temp_output = tempfile::NamedTempFile::new_in(parent)
        .with_context(|| format!("Creating video checkpoint in {}", parent.display()))?;
    let mut writer = Mp4Writer::write_start(
        BufWriter::new(temp_output.reopen()?),
        &Mp4Config {
            major_brand: "isom".parse()?,
            minor_version: 512,
            compatible_brands: vec![
                "isom".parse()?,
                "iso2".parse()?,
                "avc1".parse()?,
                "mp41".parse()?,
            ],
            timescale: 1000,
        },
    )?;
    writer.add_track(&TrackConfig::from(AvcConfig {
        width: width as u16,
        height: height as u16,
        seq_param_set: sequence_parameter_set.to_vec(),
        pic_param_set: picture_parameter_set.to_vec(),
    }))?;

    let mut start_time = 0_u64;
    for path in segments {
        let file = File::open(path)
            .with_context(|| format!("Opening video segment {}", path.display()))?;
        let file_size = file.metadata()?.len();
        let mut reader = Mp4Reader::read_header(BufReader::new(file), file_size)
            .with_context(|| format!("Reading video segment {}", path.display()))?;
        let track_id = reader
            .tracks()
            .keys()
            .next()
            .copied()
            .context("Video segment has no track")?;
        let sample_count = reader.sample_count(track_id)?;
        for sample_index in 1..=sample_count {
            let mut sample = reader
                .read_sample(track_id, sample_index)?
                .with_context(|| format!("Missing sample {sample_index} in {}", path.display()))?;
            sample.start_time = start_time;
            start_time = start_time.saturating_add(sample.duration as u64);
            writer.write_sample(1, &sample)?;
        }
    }
    writer.write_end()?;
    let writer = writer.into_writer();
    drop(
        writer
            .into_inner()
            .context("Flushing video checkpoint to disk")?,
    );
    temp_output.persist(output_path).map_err(|error| {
        anyhow!(
            "Replacing video checkpoint {}: {}",
            output_path.display(),
            error.error
        )
    })?;
    Ok(())
}

fn video_dimensions(source_width: u32, source_height: u32, max_width: u32) -> (u32, u32) {
    let source_width = source_width.max(1);
    let source_height = source_height.max(1);
    let (encoder_max_width, encoder_max_height) = if source_width >= source_height {
        (3840, 2160)
    } else {
        (2160, 3840)
    };
    let max_width = if max_width > 0 {
        max_width.min(encoder_max_width).max(2)
    } else {
        encoder_max_width
    };
    let scale = (max_width as f64 / source_width as f64)
        .min(encoder_max_height as f64 / source_height as f64)
        .min(1.0);
    let even_dimension = |source: u32, maximum: u32| {
        let dimension = ((source as f64 * scale).round() as u32).max(2).min(maximum);
        dimension - dimension % 2
    };
    (
        even_dimension(source_width, max_width),
        even_dimension(source_height, encoder_max_height),
    )
}

fn strip_start_code(nal: &[u8]) -> &[u8] {
    if nal.starts_with(&[0, 0, 0, 1]) {
        &nal[4..]
    } else if nal.starts_with(&[0, 0, 1]) {
        &nal[3..]
    } else {
        nal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_ground_motion_reports_cumulative_samples() {
        let analytics = live_motion_analytics(
            &[
                RelativeMotion::default(),
                RelativeMotion {
                    x: 1.5,
                    y: -1.0,
                    angle: 0.1,
                    shear: 0.01,
                },
                RelativeMotion {
                    x: 2.0,
                    y: 0.5,
                    angle: 0.2,
                    shear: -0.02,
                },
            ],
            0.5,
            false,
            true,
        );

        assert_eq!(analytics.raw_x, vec![0.0, 3.0, 7.0]);
        assert_eq!(analytics.raw_y, vec![0.0, -2.0, -1.0]);
        assert!((analytics.raw_rotation[2] - 0.3_f32.to_degrees()).abs() < 1e-5);
        assert!(analytics.smooth_x.is_empty());
        assert!(analytics.use_rotation);
    }

    #[test]
    fn lighten_blend_keeps_per_channel_maximum() {
        let mut stack = RgbImage::from_pixel(2, 1, image::Rgb([8, 70, 200]));
        let frame = RgbImage::from_pixel(2, 1, image::Rgb([80, 40, 255]));
        merge_lighten(&mut stack, &frame);
        assert_eq!(stack.get_pixel(0, 0).0, [80, 70, 255]);
    }

    #[test]
    fn auto_threshold_ignores_failed_zero_measurements() {
        let threshold = auto_brightness_threshold(&[0.0, 0.4, 0.6]);
        assert!(threshold > 0.5 && threshold < 0.6);
    }

    #[test]
    fn rotation_guide_is_independent_of_epoch_timestamp_offset() {
        let angles = [0.0, 0.03, -0.02, 0.08, 0.04, 0.1, 0.05];
        let relative = [0, 30, 60, 90, 150, 180, 240];
        let epoch: Vec<i64> = relative.iter().map(|time| time + 1_700_000_000).collect();
        let expected = polynomial_time_guide(&angles, Some(&relative));
        let actual = polynomial_time_guide(&angles, Some(&epoch));
        for (actual, expected) in actual.iter().zip(expected) {
            assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
        }
    }

    #[test]
    fn video_output_uses_the_jpeg_stem_with_mp4_extension() {
        let output = Path::new("output/stack.jpg");
        assert_eq!(video_output_path(output), PathBuf::from("output/stack.mp4"));
    }

    #[test]
    fn video_dimensions_fit_openh264_landscape_and_portrait_limits() {
        assert_eq!(video_dimensions(5000, 3000, 0), (3600, 2160));
        assert_eq!(video_dimensions(3000, 5000, 0), (2160, 3600));
        assert_eq!(video_dimensions(8000, 3000, 1920), (1920, 720));
    }

    #[test]
    fn video_recorder_checkpoints_and_merges_segments() {
        let directory = tempfile::tempdir().unwrap();
        let output_path = directory.path().join("stack.mp4");
        let frame = |value: u8| {
            RgbImage::from_pixel(320, 240, image::Rgb([value, value.wrapping_add(50), 140]))
        };
        let first = frame(0);
        let mut recorder = VideoRecorder::new(&output_path, &first, 30, 3840).unwrap();
        for index in 1..=VIDEO_SEGMENT_FRAMES {
            recorder.write_frame(&frame((index % 200) as u8)).unwrap();
        }
        let file = File::open(&output_path).unwrap();
        let file_size = file.metadata().unwrap().len();
        let checkpoint = Mp4Reader::read_header(BufReader::new(file), file_size).unwrap();
        let checkpoint_track = *checkpoint.tracks().keys().next().unwrap();
        assert_eq!(
            checkpoint.sample_count(checkpoint_track).unwrap(),
            VIDEO_SEGMENT_FRAMES as u32
        );
        drop(checkpoint);

        recorder.finish().unwrap();

        let file = File::open(&output_path).unwrap();
        let file_size = file.metadata().unwrap().len();
        let mut reader = Mp4Reader::read_header(BufReader::new(file), file_size).unwrap();
        let track_id = *reader.tracks().keys().next().unwrap();
        assert_eq!(
            reader.sample_count(track_id).unwrap(),
            (VIDEO_SEGMENT_FRAMES + 1) as u32
        );
        assert!(
            reader
                .read_sample(track_id, VIDEO_SEGMENT_FRAMES as u32 + 1)
                .unwrap()
                .unwrap()
                .is_sync
        );
    }

    #[test]
    fn frame_batches_respect_the_memory_estimate_and_worker_limit() {
        assert_eq!(frame_batch_size((6000, 4000), 16, 1024), 2);
        assert_eq!(frame_batch_size((6000, 4000), 16, 256), 1);
        assert_eq!(frame_batch_size((1000, 1000), 4, 1024), 4);
    }

    #[test]
    fn stack_previews_are_throttled_to_every_ten_frames() {
        assert!(!should_emit_preview(9));
        assert!(should_emit_preview(10));
        assert!(should_emit_preview(20));
    }

    #[test]
    fn run_stack_writes_full_resolution_lighten_blend() {
        let directory = tempfile::tempdir().unwrap();
        let input_dir = directory.path().join("frames");
        std::fs::create_dir(&input_dir).unwrap();
        RgbImage::from_pixel(32, 24, image::Rgb([20, 200, 30]))
            .save(input_dir.join("frame-1.png"))
            .unwrap();
        RgbImage::from_pixel(32, 24, image::Rgb([210, 40, 220]))
            .save(input_dir.join("frame-2.png"))
            .unwrap();

        let output_path = directory.path().join("stack.jpg");
        let options = StackOptions {
            input_dir,
            output_path: output_path.clone(),
            brightness_limit: BrightnessLimit::Disabled,
            ground_stabilize: false,
            star_stabilize: false,
            threads: 2,
            overwrite: true,
            ..StackOptions::default()
        };
        let result = run_stack(&options, &AtomicBool::new(false), &|_| {})
            .unwrap()
            .unwrap();

        assert_eq!(result.processed_frames, 2);
        assert_eq!((result.width, result.height), (32, 24));
        let output = image::open(output_path).unwrap().to_rgb8();
        let pixel = output.get_pixel(16, 12).0;
        for (actual, expected) in pixel.into_iter().zip([210, 200, 220]) {
            assert!((actual as i16 - expected).abs() <= 20);
        }
    }

    #[test]
    fn run_stack_respects_frame_limit() {
        let directory = tempfile::tempdir().unwrap();
        let input_dir = directory.path().join("frames");
        std::fs::create_dir(&input_dir).unwrap();
        for index in 0..3 {
            RgbImage::from_pixel(8, 8, image::Rgb([index * 40, 0, 0]))
                .save(input_dir.join(format!("frame-{index}.png")))
                .unwrap();
        }

        let options = StackOptions {
            input_dir,
            output_path: directory.path().join("limited.jpg"),
            limit: 2,
            overwrite: true,
            brightness_limit: BrightnessLimit::Disabled,
            ..StackOptions::default()
        };
        let result = run_stack(&options, &AtomicBool::new(false), &|_| {})
            .unwrap()
            .unwrap();

        assert_eq!(result.processed_frames, 2);
    }
}
