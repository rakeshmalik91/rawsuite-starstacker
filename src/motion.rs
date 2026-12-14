use std::collections::HashMap;

use image::{GrayImage, Luma, Rgb, RgbImage, imageops};
use imageproc::corners::corners_fast9;
use rustfft::{FftPlanner, num_complex::Complex32};

#[derive(Clone, Copy, Debug, Default)]
pub struct AffineCorrection {
    pub tx: f32,
    pub ty: f32,
    pub angle: f32,
    pub shear: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RelativeMotion {
    pub x: f32,
    pub y: f32,
    pub angle: f32,
    pub shear: f32,
}

#[derive(Clone, Copy, Debug, Default)]
struct Feature {
    x: f32,
    y: f32,
    descriptor: [u64; 4],
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MotionFeatures(Vec<Feature>);

pub fn phase_correlation(
    reference: &GrayImage,
    current: &GrayImage,
    use_hann_window: bool,
) -> Option<(f32, f32, f32)> {
    let (width, height) = reference.dimensions();
    if current.dimensions() != (width, height) || width < 4 || height < 4 {
        return None;
    }

    let width = width as usize;
    let height = height as usize;
    let dft_width = optimal_dft_size(width);
    let dft_height = optimal_dft_size(height);
    let len = dft_width * dft_height;
    let mut ref_fft = vec![Complex32::default(); len];
    let mut curr_fft = vec![Complex32::default(); len];
    for y in 0..height {
        let wy = if use_hann_window {
            hann(y as u32, height as u32)
        } else {
            1.0
        };
        for x in 0..width {
            let wx = if use_hann_window {
                hann(x as u32, width as u32)
            } else {
                1.0
            };
            let window = wx * wy;
            ref_fft[y * dft_width + x] = Complex32::new(
                reference.get_pixel(x as u32, y as u32).0[0] as f32 * window,
                0.0,
            );
            curr_fft[y * dft_width + x] = Complex32::new(
                current.get_pixel(x as u32, y as u32).0[0] as f32 * window,
                0.0,
            );
        }
    }

    fft_2d(&mut ref_fft, dft_width, dft_height, false);
    fft_2d(&mut curr_fft, dft_width, dft_height, false);

    for (reference, current) in ref_fft.iter_mut().zip(curr_fft) {
        let cross = *reference * current.conj();
        let magnitude = cross.norm();
        *reference = cross / (magnitude + f32::EPSILON);
    }
    fft_2d(&mut ref_fft, dft_width, dft_height, true);

    let mut max_index = 0;
    let mut max_value = f32::MIN;
    for (index, value) in ref_fft.iter().enumerate() {
        let real = value.re;
        if real > max_value {
            max_value = real;
            max_index = index;
        }
    }
    if !max_value.is_finite() || max_value <= 0.0 {
        return None;
    }

    let px = max_index % dft_width;
    let py = max_index / dft_width;
    let shifted_x = (px + dft_width / 2) % dft_width;
    let shifted_y = (py + dft_height / 2) % dft_height;
    let (sub_x, sub_y, response) =
        correlation_peak_centroid(&ref_fft, dft_width, dft_height, shifted_x, shifted_y);
    let dx = (dft_width / 2) as f32 - (shifted_x as f32 + sub_x);
    let dy = (dft_height / 2) as f32 - (shifted_y as f32 + sub_y);
    Some((dx, dy, response))
}

pub fn brightest_star(gray: &GrayImage) -> (f32, f32) {
    let (width, height) = gray.dimensions();
    if width == 0 || height == 0 {
        return (0.0, 0.0);
    }
    let integral = integral_image(gray);
    let radius = 7_u32;
    let mut best = (0, 0);
    let mut best_avg = -1.0_f32;
    for y in 0..height {
        let top = y.saturating_sub(radius);
        let bottom = (y + radius + 1).min(height);
        for x in 0..width {
            let left = x.saturating_sub(radius);
            let right = (x + radius + 1).min(width);
            let sum = rect_sum(&integral, width as usize + 1, left, top, right, bottom);
            let count = (right - left) * (bottom - top);
            let avg = sum as f32 / count.max(1) as f32;
            if avg > best_avg {
                best_avg = avg;
                best = (x, y);
            }
        }
    }
    (best.0 as f32, best.1 as f32)
}

pub fn track_star(
    reference: &GrayImage,
    current: &GrayImage,
    last_position: (f32, f32),
    window_size: u32,
) -> ((f32, f32), (f32, f32)) {
    if reference.dimensions() != current.dimensions() {
        return (last_position, (0.0, 0.0));
    }
    let (width, height) = reference.dimensions();
    let half = window_size / 2;
    let center_x = last_position
        .0
        .round()
        .clamp(0.0, width.saturating_sub(1) as f32) as u32;
    let center_y = last_position
        .1
        .round()
        .clamp(0.0, height.saturating_sub(1) as f32) as u32;
    let left = center_x.saturating_sub(half);
    let top = center_y.saturating_sub(half);
    let right = (center_x + half).min(width);
    let bottom = (center_y + half).min(height);
    if right.saturating_sub(left) < 4 || bottom.saturating_sub(top) < 4 {
        return (last_position, (0.0, 0.0));
    }
    let reference_patch =
        imageops::crop_imm(reference, left, top, right - left, bottom - top).to_image();
    let current_patch =
        imageops::crop_imm(current, left, top, right - left, bottom - top).to_image();
    let Some((dx, dy, response)) = phase_correlation(&reference_patch, &current_patch, true) else {
        return (last_position, (0.0, 0.0));
    };
    if response <= 0.1 {
        return (last_position, (0.0, 0.0));
    }
    ((last_position.0 + dx, last_position.1 + dy), (dx, dy))
}

pub fn estimate_ground_motion(
    reference: &GrayImage,
    current: &GrayImage,
    max_rotation_degrees: f32,
    enable_shear: bool,
) -> RelativeMotion {
    estimate_ground_motion_inner(reference, current, max_rotation_degrees, enable_shear, None)
}

pub(crate) fn detect_ground_features(image: &GrayImage) -> MotionFeatures {
    let (width, height) = image.dimensions();
    if width < 16 || height < 16 {
        return MotionFeatures::default();
    }
    let y_cut = (height as f32 * 0.6) as u32;
    let ground = imageops::crop_imm(image, 0, y_cut, width, height - y_cut).to_image();
    MotionFeatures(detect_features(&ground))
}

pub(crate) fn estimate_ground_motion_with_features(
    reference: &GrayImage,
    current: &GrayImage,
    max_rotation_degrees: f32,
    enable_shear: bool,
    reference_features: &MotionFeatures,
    current_features: &MotionFeatures,
) -> RelativeMotion {
    estimate_ground_motion_inner(
        reference,
        current,
        max_rotation_degrees,
        enable_shear,
        Some((reference_features, current_features)),
    )
}

fn estimate_ground_motion_inner(
    reference: &GrayImage,
    current: &GrayImage,
    max_rotation_degrees: f32,
    enable_shear: bool,
    features: Option<(&MotionFeatures, &MotionFeatures)>,
) -> RelativeMotion {
    let (width, height) = reference.dimensions();
    if current.dimensions() != (width, height) || width < 16 || height < 16 {
        return RelativeMotion::default();
    }
    let y_cut = (height as f32 * 0.6) as u32;
    let ref_ground = imageops::crop_imm(reference, 0, y_cut, width, height - y_cut).to_image();
    let curr_ground = imageops::crop_imm(current, 0, y_cut, width, height - y_cut).to_image();
    let (dx, dy, _) = phase_correlation(&ref_ground, &curr_ground, false).unwrap_or_default();

    let mut shear = 0.0;
    if enable_shear && width >= 200 {
        let half = width / 2;
        let ref_left = imageops::crop_imm(&ref_ground, 0, 0, half, height - y_cut).to_image();
        let curr_left = imageops::crop_imm(&curr_ground, 0, 0, half, height - y_cut).to_image();
        let ref_right =
            imageops::crop_imm(&ref_ground, half, 0, width - half, height - y_cut).to_image();
        let curr_right =
            imageops::crop_imm(&curr_ground, half, 0, width - half, height - y_cut).to_image();
        if let (Some((left_dx, _, _)), Some((right_dx, _, _))) = (
            phase_correlation(&ref_left, &curr_left, false),
            phase_correlation(&ref_right, &curr_right, false),
        ) {
            let candidate = (right_dx - left_dx) / width as f32;
            if candidate.abs() <= 0.05 {
                shear = candidate;
            }
        }
    }

    let angle = if max_rotation_degrees > 0.0 {
        estimate_rotation(&ref_ground, &curr_ground, max_rotation_degrees, features)
    } else {
        0.0
    };
    RelativeMotion {
        x: dx,
        y: dy,
        angle,
        shear,
    }
}

pub fn compose_affine(tx: f32, ty: f32, angle: f32, shear: f32, center: (f32, f32)) -> [f32; 6] {
    let cosine = angle.cos();
    let sine = angle.sin();
    let row_scale = 1.0 + shear;
    let a = cosine * row_scale;
    let b = sine * row_scale;
    let c = -sine;
    let d = cosine;
    let translate_x = center.0 - cosine * center.0 - sine * center.1 - shear * center.0;
    [
        a,
        b,
        translate_x + tx,
        c,
        d,
        center.1 - c * center.0 - d * center.1 + ty,
    ]
}

pub fn warp_rgb(image: &RgbImage, matrix: [f32; 6]) -> RgbImage {
    let (width, height) = image.dimensions();
    let mut output = RgbImage::new(width, height);
    let [a, b, tx, c, d, ty] = matrix;
    let determinant = a * d - b * c;
    if determinant.abs() < f32::EPSILON {
        return output;
    }
    let inv = 1.0 / determinant;
    for y in 0..height {
        for x in 0..width {
            let dest_x = x as f32 - tx;
            let dest_y = y as f32 - ty;
            let src_x = (d * dest_x - b * dest_y) * inv;
            let src_y = (-c * dest_x + a * dest_y) * inv;
            output.put_pixel(x, y, bilinear_rgb(image, src_x, src_y));
        }
    }
    output
}

pub fn warp_gray(image: &GrayImage, matrix: [f32; 6]) -> GrayImage {
    let (width, height) = image.dimensions();
    let mut output = GrayImage::new(width, height);
    let [a, b, tx, c, d, ty] = matrix;
    let determinant = a * d - b * c;
    if determinant.abs() < f32::EPSILON {
        return output;
    }
    let inv = 1.0 / determinant;
    for y in 0..height {
        for x in 0..width {
            let dest_x = x as f32 - tx;
            let dest_y = y as f32 - ty;
            let src_x = (d * dest_x - b * dest_y) * inv;
            let src_y = (-c * dest_x + a * dest_y) * inv;
            output.put_pixel(x, y, Luma([bilinear_gray(image, src_x, src_y)]));
        }
    }
    output
}

pub fn smooth_curve(curve: &[f32], radius: usize) -> Vec<f32> {
    if radius == 0 || curve.len() <= radius {
        return curve.to_vec();
    }
    let x_axis: Vec<f32> = (0..curve.len()).map(|index| index as f32).collect();
    let trend = polynomial_fit(&x_axis, curve);
    let detrended: Vec<f32> = curve
        .iter()
        .zip(&trend)
        .map(|(value, trend)| value - trend)
        .collect();
    let kernel = gaussian_kernel(radius);
    (0..curve.len())
        .map(|index| {
            let residual = kernel
                .iter()
                .enumerate()
                .map(|(offset, weight)| {
                    let source = (index as isize + offset as isize - radius as isize)
                        .clamp(0, curve.len() as isize - 1)
                        as usize;
                    detrended[source] * weight
                })
                .sum::<f32>();
            residual + trend[index]
        })
        .collect()
}

pub fn smooth_curve_time_aware(
    curve: &[f32],
    timestamps: &[i64],
    radius_frames: usize,
) -> Vec<f32> {
    if curve.len() != timestamps.len() || curve.len() <= 2 || radius_frames == 0 {
        return curve.to_vec();
    }
    let t0 = timestamps[0];
    let t_axis: Vec<f32> = timestamps
        .iter()
        .map(|time| time.saturating_sub(t0) as f32)
        .collect();
    let trend = polynomial_fit(&t_axis, curve);
    let detrended: Vec<f32> = curve
        .iter()
        .zip(&trend)
        .map(|(value, trend)| value - trend)
        .collect();
    let mut intervals: Vec<f32> = timestamps
        .windows(2)
        .map(|pair| (pair[1] - pair[0]) as f32)
        .collect();
    if intervals.is_empty() {
        return curve.to_vec();
    }
    let median_interval = median(&mut intervals);
    let clean: Vec<f32> = timestamps
        .windows(2)
        .map(|pair| (pair[1] - pair[0]) as f32)
        .filter(|interval| *interval < median_interval * 5.0)
        .collect();
    let avg_interval = if clean.is_empty() {
        median_interval
    } else {
        clean.iter().sum::<f32>() / clean.len() as f32
    };
    let sigma = (radius_frames as f32 * avg_interval / 2.0).max(f32::EPSILON);
    (0..curve.len())
        .map(|index| {
            let (mut weighted_sum, mut total_weight) = (0.0, 0.0);
            for other in 0..curve.len() {
                let delta = (timestamps[other] - timestamps[index]) as f32 / sigma;
                let weight = (-0.5 * delta * delta).exp();
                weighted_sum += detrended[other] * weight;
                total_weight += weight;
            }
            weighted_sum / total_weight.max(f32::EPSILON) + trend[index]
        })
        .collect()
}

pub fn median_filter_motion(motions: &[RelativeMotion]) -> Vec<RelativeMotion> {
    let mut filtered = motions.to_vec();
    if motions.len() <= 4 {
        return filtered;
    }
    for (index, item) in filtered.iter_mut().enumerate() {
        let start = index.saturating_sub(2);
        let end = (index + 3).min(motions.len());
        let mut angles: Vec<f32> = motions[start..end]
            .iter()
            .map(|motion| motion.angle)
            .collect();
        let mut shears: Vec<f32> = motions[start..end]
            .iter()
            .map(|motion| motion.shear)
            .collect();
        item.angle = median(&mut angles);
        item.shear = median(&mut shears);
    }
    filtered
}

fn estimate_rotation(
    reference: &GrayImage,
    current: &GrayImage,
    max_degrees: f32,
    features: Option<(&MotionFeatures, &MotionFeatures)>,
) -> f32 {
    let local_reference;
    let local_current;
    let (ref_features, curr_features) = if let Some((reference, current)) = features {
        (&reference.0, &current.0)
    } else {
        local_reference = detect_features(reference);
        local_current = detect_features(current);
        (&local_reference, &local_current)
    };
    if ref_features.len() < 10 || curr_features.len() < 10 {
        return 0.0;
    }
    let matches = match_features(ref_features, curr_features);
    if matches.len() < 6 {
        return 0.0;
    }
    let max_radians = max_degrees.to_radians();
    ransac_rotation(&matches, max_radians).unwrap_or(0.0)
}

fn detect_features(image: &GrayImage) -> Vec<Feature> {
    const DESCRIPTOR_BORDER: u32 = 31;
    let normalized = normalize_grayscale(image);
    let image = &normalized;
    let (width, height) = image.dimensions();
    if width < 40 || height < 40 {
        return Vec::new();
    }
    let mut corners = corners_fast9(image, 20);
    corners.retain(|corner| {
        corner.x >= DESCRIPTOR_BORDER
            && corner.y >= DESCRIPTOR_BORDER
            && corner.x + DESCRIPTOR_BORDER < width
            && corner.y + DESCRIPTOR_BORDER < height
    });
    corners.sort_by(|left, right| right.score.total_cmp(&left.score));

    const MIN_FEATURE_DISTANCE: u32 = 6;
    let mut selected_cells: HashMap<(u32, u32), Vec<(u32, u32)>> = HashMap::new();
    let mut features = Vec::with_capacity(1000);
    for corner in corners {
        let cell = (
            corner.x / MIN_FEATURE_DISTANCE,
            corner.y / MIN_FEATURE_DISTANCE,
        );
        let nearby = (cell.0.saturating_sub(1)..=cell.0.saturating_add(1)).any(|cell_x| {
            (cell.1.saturating_sub(1)..=cell.1.saturating_add(1)).any(|cell_y| {
                selected_cells
                    .get(&(cell_x, cell_y))
                    .map(|points| {
                        points.iter().any(|&(x, y)| {
                            let dx = x as i32 - corner.x as i32;
                            let dy = y as i32 - corner.y as i32;
                            dx * dx + dy * dy < (MIN_FEATURE_DISTANCE * MIN_FEATURE_DISTANCE) as i32
                        })
                    })
                    .unwrap_or(false)
            })
        });
        if nearby {
            continue;
        }
        let descriptor = brief_descriptor(image, corner.x, corner.y);
        selected_cells
            .entry(cell)
            .or_default()
            .push((corner.x, corner.y));
        features.push(Feature {
            x: corner.x as f32,
            y: corner.y as f32,
            descriptor,
        });
        if features.len() == 1000 {
            break;
        }
    }
    features
}

fn normalize_grayscale(image: &GrayImage) -> GrayImage {
    let Some((&minimum, &maximum)) = image.as_raw().iter().min().zip(image.as_raw().iter().max())
    else {
        return image.clone();
    };
    let range = (maximum - minimum) as u16;
    if range == 0 {
        return GrayImage::new(image.width(), image.height());
    }
    GrayImage::from_fn(image.width(), image.height(), |x, y| {
        let value = image.get_pixel(x, y).0[0].saturating_sub(minimum) as u16;
        Luma([((value * 255 + range / 2) / range) as u8])
    })
}

fn brief_descriptor(image: &GrayImage, x: u32, y: u32) -> [u64; 4] {
    let angle = intensity_centroid_angle(image, x, y, 15);
    let cosine = angle.cos();
    let sine = angle.sin();
    let mut descriptor = [0_u64; 4];
    let mut seed = 0x9e37_79b9_u32;
    for bit in 0..256 {
        let (ax, ay) = brief_point(&mut seed);
        let (bx, by) = brief_point(&mut seed);
        let rotated_ax = (x as f32 + ax as f32 * cosine - ay as f32 * sine).round() as u32;
        let rotated_ay = (y as f32 + ax as f32 * sine + ay as f32 * cosine).round() as u32;
        let rotated_bx = (x as f32 + bx as f32 * cosine - by as f32 * sine).round() as u32;
        let rotated_by = (y as f32 + bx as f32 * sine + by as f32 * cosine).round() as u32;
        if image.get_pixel(rotated_ax, rotated_ay).0[0]
            < image.get_pixel(rotated_bx, rotated_by).0[0]
        {
            descriptor[bit / 64] |= 1_u64 << (bit % 64);
        }
    }
    descriptor
}

fn brief_point(seed: &mut u32) -> (i32, i32) {
    let next = |seed: &mut u32| {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        (*seed % 31) as i32 - 15
    };
    (next(seed), next(seed))
}

fn intensity_centroid_angle(image: &GrayImage, x: u32, y: u32, radius: i32) -> f32 {
    let mut moment_x = 0.0;
    let mut moment_y = 0.0;
    for offset_y in -radius..=radius {
        for offset_x in -radius..=radius {
            if offset_x * offset_x + offset_y * offset_y > radius * radius {
                continue;
            }
            let value = image
                .get_pixel((x as i32 + offset_x) as u32, (y as i32 + offset_y) as u32)
                .0[0] as f32;
            moment_x += offset_x as f32 * value;
            moment_y += offset_y as f32 * value;
        }
    }
    moment_y.atan2(moment_x)
}

fn match_features(reference: &[Feature], current: &[Feature]) -> Vec<(Feature, Feature)> {
    if reference.is_empty() || current.is_empty() {
        return Vec::new();
    }
    let forward: Vec<(usize, u32)> = reference
        .iter()
        .map(|feature| {
            let (best, distance, _) = best_two(feature, current);
            (best, distance)
        })
        .collect();
    let reverse: Vec<usize> = current
        .iter()
        .map(|feature| best_two(feature, reference).0)
        .collect();
    let mut matches: Vec<(u32, (Feature, Feature))> = forward
        .iter()
        .enumerate()
        .filter_map(|(index, &(best, distance))| {
            (reverse.get(best).copied() == Some(index))
                .then_some((distance, (reference[index], current[best])))
        })
        .collect();
    matches.sort_by_key(|(distance, _)| *distance);
    matches.into_iter().map(|(_, pair)| pair).collect()
}

fn best_two(feature: &Feature, candidates: &[Feature]) -> (usize, u32, u32) {
    let (mut best_index, mut best, mut second) = (0, u32::MAX, u32::MAX);
    for (index, candidate) in candidates.iter().enumerate() {
        let distance = feature
            .descriptor
            .iter()
            .zip(candidate.descriptor)
            .map(|(left, right)| (left ^ right).count_ones())
            .sum();
        if distance < best {
            second = best;
            best = distance;
            best_index = index;
        } else if distance < second {
            second = distance;
        }
    }
    (best_index, best, second)
}

fn ransac_rotation(matches: &[(Feature, Feature)], max_angle: f32) -> Option<f32> {
    let mut best_inliers = Vec::new();
    let mut seed = 0x5eed_1234_u32;
    let mut iteration_limit = 2_000;
    for iteration in 0..2_000 {
        let first = iteration % matches.len();
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let mut second = seed as usize % matches.len();
        if first == second {
            second = (second + 1) % matches.len();
        }
        let Some(model) = similarity_from_pair(matches[first], matches[second]) else {
            continue;
        };
        let inliers: Vec<usize> = matches
            .iter()
            .enumerate()
            .filter_map(|(index, pair)| (reprojection_error(model, pair) <= 3.0).then_some(index))
            .collect();
        if inliers.len() > best_inliers.len() {
            let inlier_ratio = inliers.len() as f64 / matches.len() as f64;
            let miss_probability = 1.0 - inlier_ratio * inlier_ratio;
            let required_iterations = if miss_probability <= f64::EPSILON {
                iteration + 1
            } else {
                ((1.0_f64 - 0.99).ln() / miss_probability.ln())
                    .ceil()
                    .max((iteration + 1) as f64) as usize
            };
            iteration_limit = iteration_limit.min(required_iterations);
            best_inliers = inliers;
        }
        if iteration + 1 >= iteration_limit {
            break;
        }
    }
    if best_inliers.len() < 4 {
        return None;
    }
    let inlier_matches: Vec<(Feature, Feature)> = best_inliers
        .into_iter()
        .map(|index| matches[index])
        .collect();
    let model = fit_similarity(&inlier_matches)?;
    let angle = model[1].atan2(model[0]);
    (angle.abs() <= max_angle).then_some(angle)
}

fn similarity_from_pair(first: (Feature, Feature), second: (Feature, Feature)) -> Option<[f32; 4]> {
    let source_x = second.0.x - first.0.x;
    let source_y = second.0.y - first.0.y;
    let target_x = second.1.x - first.1.x;
    let target_y = second.1.y - first.1.y;
    let norm = source_x * source_x + source_y * source_y;
    if norm < 1e-4 {
        return None;
    }
    let a = (source_x * target_x + source_y * target_y) / norm;
    let b = (source_x * target_y - source_y * target_x) / norm;
    let tx = first.1.x - a * first.0.x + b * first.0.y;
    let ty = first.1.y - b * first.0.x - a * first.0.y;
    Some([a, b, tx, ty])
}

fn fit_similarity(matches: &[(Feature, Feature)]) -> Option<[f32; 4]> {
    if matches.len() < 2 {
        return None;
    }
    let count = matches.len() as f32;
    let mean = |select: fn((Feature, Feature)) -> f32| {
        matches.iter().copied().map(select).sum::<f32>() / count
    };
    let mx = mean(|pair| pair.0.x);
    let my = mean(|pair| pair.0.y);
    let mtx = mean(|pair| pair.1.x);
    let mty = mean(|pair| pair.1.y);
    let (mut numerator_a, mut numerator_b, mut denominator) = (0.0, 0.0, 0.0);
    for &(source, target) in matches {
        let sx = source.x - mx;
        let sy = source.y - my;
        let tx = target.x - mtx;
        let ty = target.y - mty;
        numerator_a += sx * tx + sy * ty;
        numerator_b += sx * ty - sy * tx;
        denominator += sx * sx + sy * sy;
    }
    if denominator < 1e-4 {
        return None;
    }
    let a = numerator_a / denominator;
    let b = numerator_b / denominator;
    Some([a, b, mtx - a * mx + b * my, mty - b * mx - a * my])
}

fn reprojection_error(model: [f32; 4], pair: &(Feature, Feature)) -> f32 {
    let [a, b, tx, ty] = model;
    let x = a * pair.0.x - b * pair.0.y + tx;
    let y = b * pair.0.x + a * pair.0.y + ty;
    ((x - pair.1.x).powi(2) + (y - pair.1.y).powi(2)).sqrt()
}

fn fft_2d(data: &mut [Complex32], width: usize, height: usize, inverse: bool) {
    let mut planner = FftPlanner::<f32>::new();
    let row_fft = if inverse {
        planner.plan_fft_inverse(width)
    } else {
        planner.plan_fft_forward(width)
    };
    for row in data.chunks_exact_mut(width) {
        row_fft.process(row);
    }

    let column_fft = if inverse {
        planner.plan_fft_inverse(height)
    } else {
        planner.plan_fft_forward(height)
    };
    let mut column = vec![Complex32::default(); height];
    for x in 0..width {
        for y in 0..height {
            column[y] = data[y * width + x];
        }
        column_fft.process(&mut column);
        for y in 0..height {
            data[y * width + x] = column[y];
        }
    }
    if inverse {
        let scale = (width * height) as f32;
        data.iter_mut().for_each(|value| *value /= scale);
    }
}

fn hann(position: u32, length: u32) -> f32 {
    if length <= 1 {
        1.0
    } else {
        0.5 - 0.5 * (2.0 * std::f32::consts::PI * position as f32 / (length - 1) as f32).cos()
    }
}

fn optimal_dft_size(size: usize) -> usize {
    let mut candidate = size;
    loop {
        let mut remainder = candidate;
        for factor in [2, 3, 5] {
            while remainder.is_multiple_of(factor) {
                remainder /= factor;
            }
        }
        if remainder == 1 {
            return candidate;
        }
        candidate += 1;
    }
}

fn correlation_peak_centroid(
    correlation: &[Complex32],
    width: usize,
    height: usize,
    peak_x: usize,
    peak_y: usize,
) -> (f32, f32, f32) {
    let min_x = peak_x.saturating_sub(2);
    let max_x = (peak_x + 2).min(width - 1);
    let min_y = peak_y.saturating_sub(2);
    let max_y = (peak_y + 2).min(height - 1);
    let (mut total_weight, mut weighted_x, mut weighted_y) = (0.0, 0.0, 0.0);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let source_x = (x + width.div_ceil(2)) % width;
            let source_y = (y + height.div_ceil(2)) % height;
            let weight = correlation[source_y * width + source_x].re;
            total_weight += weight;
            weighted_x += x as f32 * weight;
            weighted_y += y as f32 * weight;
        }
    }
    if total_weight.abs() < f32::EPSILON {
        (0.0, 0.0, 0.0)
    } else {
        (
            weighted_x / total_weight - peak_x as f32,
            weighted_y / total_weight - peak_y as f32,
            total_weight,
        )
    }
}

fn bilinear_rgb(image: &RgbImage, x: f32, y: f32) -> Rgb<u8> {
    if x < 0.0 || y < 0.0 || x >= image.width() as f32 - 1.0 || y >= image.height() as f32 - 1.0 {
        return Rgb([0, 0, 0]);
    }
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = x0 + 1;
    let y1 = y0 + 1;
    let wx = x - x0 as f32;
    let wy = y - y0 as f32;
    let pixels = [
        image.get_pixel(x0, y0).0,
        image.get_pixel(x1, y0).0,
        image.get_pixel(x0, y1).0,
        image.get_pixel(x1, y1).0,
    ];
    let mut output = [0_u8; 3];
    for channel in 0..3 {
        let top = pixels[0][channel] as f32 * (1.0 - wx) + pixels[1][channel] as f32 * wx;
        let bottom = pixels[2][channel] as f32 * (1.0 - wx) + pixels[3][channel] as f32 * wx;
        output[channel] = (top * (1.0 - wy) + bottom * wy).round() as u8;
    }
    Rgb(output)
}

fn bilinear_gray(image: &GrayImage, x: f32, y: f32) -> u8 {
    if x < 0.0 || y < 0.0 || x >= image.width() as f32 - 1.0 || y >= image.height() as f32 - 1.0 {
        return 0;
    }
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = x0 + 1;
    let y1 = y0 + 1;
    let wx = x - x0 as f32;
    let wy = y - y0 as f32;
    let p00 = image.get_pixel(x0, y0).0[0] as f32;
    let p10 = image.get_pixel(x1, y0).0[0] as f32;
    let p01 = image.get_pixel(x0, y1).0[0] as f32;
    let p11 = image.get_pixel(x1, y1).0[0] as f32;
    let top = p00 * (1.0 - wx) + p10 * wx;
    let bottom = p01 * (1.0 - wx) + p11 * wx;
    (top * (1.0 - wy) + bottom * wy).round() as u8
}

fn integral_image(gray: &GrayImage) -> Vec<u64> {
    let (width, height) = gray.dimensions();
    let stride = width as usize + 1;
    let mut integral = vec![0_u64; stride * (height as usize + 1)];
    for y in 0..height as usize {
        let mut row_sum = 0_u64;
        for x in 0..width as usize {
            row_sum += gray.get_pixel(x as u32, y as u32).0[0] as u64;
            integral[(y + 1) * stride + x + 1] = integral[y * stride + x + 1] + row_sum;
        }
    }
    integral
}

fn rect_sum(integral: &[u64], stride: usize, left: u32, top: u32, right: u32, bottom: u32) -> u64 {
    let left = left as usize;
    let top = top as usize;
    let right = right as usize;
    let bottom = bottom as usize;
    integral[bottom * stride + right] + integral[top * stride + left]
        - integral[top * stride + right]
        - integral[bottom * stride + left]
}

fn gaussian_kernel(radius: usize) -> Vec<f32> {
    let len = radius * 2 + 1;
    let mut kernel: Vec<f32> = (0..len)
        .map(|index| {
            let normalized = index as f32 / radius.max(1) as f32 * 6.0 - 3.0;
            (-0.5 * normalized * normalized).exp()
        })
        .collect();
    let sum = kernel.iter().sum::<f32>();
    kernel.iter_mut().for_each(|weight| *weight /= sum);
    kernel
}

fn polynomial_fit(x: &[f32], y: &[f32]) -> Vec<f32> {
    if x.len() != y.len() || x.len() < 3 {
        return y.to_vec();
    }
    let mut sums = [0.0_f64; 5];
    let mut rhs = [0.0_f64; 3];
    for (&x, &y) in x.iter().zip(y) {
        let x = x as f64;
        let y = y as f64;
        let powers = [1.0, x, x * x, x * x * x, x * x * x * x];
        for index in 0..5 {
            sums[index] += powers[index];
        }
        for index in 0..3 {
            rhs[index] += y * powers[index];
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
        for cell in matrix[column].iter_mut().skip(column) {
            *cell /= divisor;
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

fn median(values: &mut [f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f32::total_cmp);
    let middle = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (values[middle - 1] + values[middle]) * 0.5
    } else {
        values[middle]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(width: u32, height: u32) -> GrayImage {
        GrayImage::from_fn(width, height, |x, y| {
            let value = (x.wrapping_mul(37) ^ y.wrapping_mul(71) ^ (x * y * 13)) as u8;
            Luma([value])
        })
    }

    fn cyclic_shift(image: &GrayImage, dx: i32, dy: i32) -> GrayImage {
        let (width, height) = image.dimensions();
        GrayImage::from_fn(width, height, |x, y| {
            let source_x = (x as i32 - dx).rem_euclid(width as i32) as u32;
            let source_y = (y as i32 - dy).rem_euclid(height as i32) as u32;
            *image.get_pixel(source_x, source_y)
        })
    }

    fn fractional_shift(image: &GrayImage, dx: f32, dy: f32) -> GrayImage {
        let (width, height) = image.dimensions();
        GrayImage::from_fn(width, height, |x, y| {
            let source_x = (x as f32 - dx).rem_euclid(width as f32);
            let source_y = (y as f32 - dy).rem_euclid(height as f32);
            let x0 = source_x.floor() as u32;
            let y0 = source_y.floor() as u32;
            let x1 = (x0 + 1) % width;
            let y1 = (y0 + 1) % height;
            let fx = source_x - x0 as f32;
            let fy = source_y - y0 as f32;
            let top = image.get_pixel(x0, y0).0[0] as f32 * (1.0 - fx)
                + image.get_pixel(x1, y0).0[0] as f32 * fx;
            let bottom = image.get_pixel(x0, y1).0[0] as f32 * (1.0 - fx)
                + image.get_pixel(x1, y1).0[0] as f32 * fx;
            Luma([(top * (1.0 - fy) + bottom * fy).round() as u8])
        })
    }

    #[test]
    fn phase_correlation_finds_integer_translation() {
        let reference = pattern(64, 64);
        let current = cyclic_shift(&reference, 5, -3);
        let (dx, dy, response) = phase_correlation(&reference, &current, false).unwrap();
        assert!((dx - 5.0).abs() < 0.1, "dx={dx}");
        assert!((dy + 3.0).abs() < 0.1, "dy={dy}");
        assert!(response > 0.1);
    }

    #[test]
    fn phase_correlation_handles_odd_sized_inputs_and_dft_padding() {
        let base = pattern(61, 59);
        let reference = GrayImage::from_fn(61, 59, |x, y| {
            if (8..53).contains(&x) && (7..50).contains(&y) {
                *base.get_pixel(x, y)
            } else {
                Luma([0])
            }
        });
        let current = GrayImage::from_fn(61, 59, |x, y| {
            let source_x = x as i32 - 3;
            let source_y = y as i32 + 2;
            if source_x >= 0 && source_y >= 0 && source_x < 61 && source_y < 59 {
                *reference.get_pixel(source_x as u32, source_y as u32)
            } else {
                Luma([0])
            }
        });
        let (dx, dy, _) = phase_correlation(&reference, &current, false).unwrap();
        assert!((dx - 3.0).abs() < 0.2, "dx={dx}");
        assert!((dy + 2.0).abs() < 0.2, "dy={dy}");
    }

    #[test]
    fn phase_correlation_estimates_subpixel_translation() {
        let reference = pattern(96, 80);
        let current = fractional_shift(&reference, 2.35, -1.6);
        let (dx, dy, _) = phase_correlation(&reference, &current, false).unwrap();
        assert!((dx - 2.246_867).abs() < 0.02, "dx={dx}");
        assert!((dy + 1.767_623).abs() < 0.02, "dy={dy}");
    }

    #[test]
    fn cached_rotation_features_preserve_ground_motion_estimates() {
        let reference = pattern(180, 120);
        let current = cyclic_shift(&reference, 3, -2);
        let reference_features = detect_ground_features(&reference);
        let current_features = detect_ground_features(&current);

        let expected = estimate_ground_motion(&reference, &current, 5.0, false);
        let actual = estimate_ground_motion_with_features(
            &reference,
            &current,
            5.0,
            false,
            &reference_features,
            &current_features,
        );

        assert!((actual.x - expected.x).abs() < f32::EPSILON);
        assert!((actual.y - expected.y).abs() < f32::EPSILON);
        assert!((actual.angle - expected.angle).abs() < f32::EPSILON);
        assert!((actual.shear - expected.shear).abs() < f32::EPSILON);
    }

    #[test]
    fn translation_warp_moves_content_in_expected_direction() {
        let mut image = RgbImage::new(8, 8);
        image.put_pixel(2, 3, Rgb([255, 0, 0]));
        let shifted = warp_rgb(&image, [1.0, 0.0, 2.0, 0.0, 1.0, -1.0]);
        assert_eq!(shifted.get_pixel(4, 2).0, [255, 0, 0]);
    }

    #[test]
    fn smoothing_preserves_constant_motion() {
        let smoothed = smooth_curve(&[4.0; 20], 4);
        assert!(smoothed.iter().all(|value| (*value - 4.0).abs() < 1e-4));
    }

    #[test]
    fn time_aware_smoothing_is_independent_of_epoch_timestamp_offset() {
        let curve = [0.0, 3.0, -2.0, 8.0, 4.0, 10.0, 5.0];
        let relative = [0, 30, 60, 90, 150, 180, 240];
        let epoch: Vec<i64> = relative.iter().map(|time| time + 1_700_000_000).collect();
        let expected = smooth_curve_time_aware(&curve, &relative, 4);
        let actual = smooth_curve_time_aware(&curve, &epoch, 4);
        for (actual, expected) in actual.iter().zip(expected) {
            assert!((actual - expected).abs() < 1e-4, "{actual} != {expected}");
        }
    }

    #[test]
    fn median_matches_numpy_for_even_sized_windows() {
        assert_eq!(median(&mut [4.0, 1.0, 3.0, 2.0]), 2.5);
    }

    #[test]
    fn ransac_rotation_recovers_a_similarity_transform() {
        let angle = 0.05_f32;
        let cosine = angle.cos();
        let sine = angle.sin();
        let matches: Vec<_> = (0..8)
            .map(|index| {
                let source = Feature {
                    x: (index % 4) as f32 * 25.0,
                    y: (index / 4) as f32 * 30.0,
                    ..Feature::default()
                };
                let current = Feature {
                    x: cosine * source.x - sine * source.y + 4.0,
                    y: sine * source.x + cosine * source.y - 3.0,
                    ..Feature::default()
                };
                (source, current)
            })
            .collect();
        let estimated = ransac_rotation(&matches, 1.0).unwrap();
        assert!((estimated - angle).abs() < 1e-4);
    }

    #[test]
    fn affine_keeps_requested_center_fixed_without_translation() {
        let matrix = compose_affine(0.0, 0.0, 0.3, 0.0, (25.0, 18.0));
        let x = matrix[0] * 25.0 + matrix[1] * 18.0 + matrix[2];
        let y = matrix[3] * 25.0 + matrix[4] * 18.0 + matrix[5];
        assert!((x - 25.0).abs() < 1e-4);
        assert!((y - 18.0).abs() < 1e-4);
    }
}
