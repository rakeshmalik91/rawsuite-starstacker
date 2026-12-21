use std::{
    fs::File,
    io::{BufReader, Cursor},
    path::Path,
};

use anyhow::{Context, Result, anyhow};
use exif::{Field, In, Reader, Tag, Value};
use image::{
    DynamicImage, ImageReader, RgbImage,
    codecs::jpeg::JpegEncoder,
    imageops::{self, FilterType},
};
use rawler::{
    decoders::RawDecodeParams,
    imgop::develop::{Intermediate, RawDevelop},
    rawsource::RawSource,
};
use rayon::prelude::*;

/// Known camera RAW file extensions supported via `rawler`.
pub const RAW_EXTENSIONS: &[&str] = &[
    "arw", "cr2", "cr3", "crw", "dng", "gpr", "erf", "fff", "iiq", "kdc", "dcr", "k25", "mef",
    "mos", "mrw", "nef", "nrw", "orf", "ori", "pef", "raf", "raw", "rw2", "rwl", "sr2", "srf",
    "srw", "x3f", "3fr",
];

const RASTER_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "tif", "tiff"];

pub fn is_supported_image(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    let extension = extension.to_ascii_lowercase();
    RASTER_EXTENSIONS.contains(&extension.as_str()) || is_raw_extension_str(&extension)
}

pub fn is_raw_image(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    is_raw_extension_str(extension)
}

fn is_raw_extension_str(extension: &str) -> bool {
    RAW_EXTENSIONS
        .iter()
        .any(|supported| supported.eq_ignore_ascii_case(extension))
        || rawler::decoders::supported_extensions()
            .iter()
            .any(|supported| supported.eq_ignore_ascii_case(extension))
}

pub fn decode_rgb(path: &Path, brightness: f32) -> Result<RgbImage> {
    let (mut image, orientation) = if is_raw_image(path) {
        decode_raw_rgb(path)?
    } else {
        let decoded = ImageReader::open(path)
            .with_context(|| format!("Opening image {}", path.display()))?
            .with_guessed_format()
            .context("Detecting image format")?
            .decode()
            .with_context(|| format!("Decoding image {}", path.display()))?;
        (decoded.to_rgb8(), read_orientation(path))
    };

    image = apply_orientation(image, orientation);
    apply_brightness_boost(&mut image, brightness);
    Ok(image)
}

pub fn apply_brightness_boost(image: &mut RgbImage, brightness: f32) {
    if (brightness - 1.0).abs() > f32::EPSILON {
        image.as_mut().par_chunks_exact_mut(3).for_each(|pixel| {
            for channel in pixel {
                *channel = ((*channel as f32 * brightness).clamp(0.0, 255.0)) as u8;
            }
        });
    }
}

pub fn decode_thumbnail(path: &Path, max_edge: u32) -> Result<RgbImage> {
    let max_edge = max_edge.max(1);
    let (image, orientation) = if is_raw_image(path) {
        decode_raw_thumbnail(path)?
    } else {
        let decoded = ImageReader::open(path)
            .with_context(|| format!("Opening image {}", path.display()))?
            .with_guessed_format()
            .context("Detecting image format")?
            .decode()
            .with_context(|| format!("Decoding image {}", path.display()))?;
        (decoded, read_orientation(path))
    };
    let image = apply_orientation(image.to_rgb8(), orientation);
    Ok(resize_rgb(&image, max_edge))
}

pub fn mean_brightness(path: &Path) -> Result<f32> {
    let image = decode_thumbnail(path, 256)?;
    let values = image.as_raw();
    if values.is_empty() {
        return Err(anyhow!("Image has no pixels"));
    }
    let sum = values.iter().map(|value| *value as f64).sum::<f64>();
    Ok((sum / values.len() as f64 / 255.0) as f32)
}

pub fn write_jpeg(path: &Path, image: &RgbImage, quality: u8) -> Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Creating output directory {}", parent.display()))?;
    }
    let file = File::create(path).with_context(|| format!("Creating {}", path.display()))?;
    JpegEncoder::new_with_quality(file, quality.clamp(1, 100))
        .encode(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .with_context(|| format!("Encoding JPEG {}", path.display()))
}

pub fn copy_exif_from_source(source: &Path, output: &Path) -> Result<bool> {
    let Some(exif_bytes) = extract_clean_exif(source)? else {
        return Ok(false);
    };
    let data = std::fs::read(output).with_context(|| format!("Reading {}", output.display()))?;
    if data.len() < 2 || data[0..2] != [0xff, 0xd8] {
        return Ok(false);
    }
    let segment_len = exif_bytes.len() + 8;
    if segment_len > u16::MAX as usize {
        return Ok(false);
    }
    let mut output_data = Vec::with_capacity(data.len() + segment_len + 2);
    output_data.extend_from_slice(&data[..2]);
    output_data.extend_from_slice(&[0xff, 0xe1]);
    output_data.extend_from_slice(&(segment_len as u16).to_be_bytes());
    output_data.extend_from_slice(b"Exif\0\0");
    output_data.extend_from_slice(&exif_bytes);
    output_data.extend_from_slice(&data[2..]);
    std::fs::write(output, output_data)
        .with_context(|| format!("Embedding metadata into {}", output.display()))?;
    Ok(true)
}

pub fn read_timestamp(path: &Path) -> Option<i64> {
    let file = File::open(path).ok()?;
    let exif = Reader::new()
        .read_from_container(&mut BufReader::new(file))
        .ok()?;
    let field = exif.get_field(Tag::DateTimeOriginal, In::PRIMARY)?;
    let value = field.display_value().to_string();
    let value = value.trim_matches('"').trim();
    chrono::NaiveDateTime::parse_from_str(value, "%Y:%m:%d %H:%M:%S")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S"))
        .ok()
        .map(|date| date.and_utc().timestamp())
}

fn decode_raw_rgb(path: &Path) -> Result<(RgbImage, u16)> {
    let source =
        RawSource::new(path).map_err(|error| anyhow!("Opening RAW {}: {error}", path.display()))?;
    let decoder = rawler::get_decoder(&source)
        .map_err(|error| anyhow!("Selecting RAW decoder for {}: {error}", path.display()))?;
    let params = RawDecodeParams::default();
    let fallback_orientation = decoder
        .raw_metadata(&source, &params)
        .ok()
        .and_then(|metadata| metadata.exif.orientation)
        .unwrap_or(1);

    let raw_result = decoder
        .raw_image(&source, &params, false)
        .map_err(|error| anyhow!("Decoding RAW {}: {error}", path.display()))
        .and_then(|raw| {
            let orientation = raw.orientation.to_u16();
            let developed = RawDevelop::default()
                .develop_intermediate(&raw)
                .map_err(|error| anyhow!("Developing RAW {}: {error}", path.display()))?;
            intermediate_to_rgb(developed)
                .map(|image| (image, orientation))
                .with_context(|| format!("Converting developed RAW pixels from {}", path.display()))
        });

    if let Ok(result) = raw_result {
        return Ok(result);
    }

    if let Some(image) = decoder
        .full_image(&source, &params)
        .ok()
        .flatten()
        .or_else(|| decoder.preview_image(&source, &params).ok().flatten())
        .or_else(|| decoder.thumbnail_image(&source, &params).ok().flatten())
    {
        return Ok((image.to_rgb8(), fallback_orientation));
    }

    raw_result
}

fn decode_raw_thumbnail(path: &Path) -> Result<(DynamicImage, u16)> {
    let source =
        RawSource::new(path).map_err(|error| anyhow!("Opening RAW {}: {error}", path.display()))?;
    let decoder = rawler::get_decoder(&source)
        .map_err(|error| anyhow!("Selecting RAW decoder for {}: {error}", path.display()))?;
    let params = RawDecodeParams::default();
    let orientation = decoder
        .raw_metadata(&source, &params)
        .ok()
        .and_then(|metadata| metadata.exif.orientation)
        .unwrap_or(1);
    if let Some(image) = decoder
        .thumbnail_image(&source, &params)
        .ok()
        .flatten()
        .or_else(|| decoder.preview_image(&source, &params).ok().flatten())
        .or_else(|| decoder.full_image(&source, &params).ok().flatten())
    {
        return Ok((image, orientation));
    }
    let (rgb, dev_orientation) = decode_raw_rgb(path)?;
    Ok((DynamicImage::ImageRgb8(rgb), dev_orientation))
}

fn intermediate_to_rgb(intermediate: Intermediate) -> Result<RgbImage> {
    let (width, height, rgb): (u32, u32, Vec<u8>) = match intermediate {
        Intermediate::ThreeColor(pixels) => {
            let dim = pixels.dim();
            let rgb = pixels
                .data
                .iter()
                .flat_map(|pixel| pixel.iter().map(|value| to_u8(*value)))
                .collect();
            (dim.w as u32, dim.h as u32, rgb)
        }
        Intermediate::FourColor(pixels) => {
            let dim = pixels.dim();
            let rgb = pixels
                .data
                .iter()
                .flat_map(|pixel| pixel[..3].iter().map(|value| to_u8(*value)))
                .collect();
            (dim.w as u32, dim.h as u32, rgb)
        }
        Intermediate::Monochrome(pixels) => {
            let dim = pixels.dim();
            let rgb = pixels
                .data
                .iter()
                .flat_map(|value| {
                    let channel = to_u8(*value);
                    [channel, channel, channel]
                })
                .collect();
            (dim.w as u32, dim.h as u32, rgb)
        }
    };
    RgbImage::from_raw(width, height, rgb).ok_or_else(|| anyhow!("Invalid developed RGB buffer"))
}

fn to_u8(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn apply_orientation(image: RgbImage, orientation: u16) -> RgbImage {
    match orientation {
        2 => imageops::flip_horizontal(&image),
        3 => imageops::rotate180(&image),
        4 => imageops::flip_vertical(&image),
        5 => imageops::rotate90(&imageops::flip_horizontal(&image)),
        6 => imageops::rotate90(&image),
        7 => imageops::rotate270(&imageops::flip_horizontal(&image)),
        8 => imageops::rotate270(&image),
        _ => image,
    }
}

fn read_orientation(path: &Path) -> u16 {
    let Ok(file) = File::open(path) else {
        return 1;
    };
    let Ok(exif) = Reader::new().read_from_container(&mut BufReader::new(file)) else {
        return 1;
    };
    exif.get_field(Tag::Orientation, In::PRIMARY)
        .and_then(|field| field.value.get_uint(0))
        .unwrap_or(1) as u16
}

fn extract_clean_exif(source: &Path) -> Result<Option<Vec<u8>>> {
    let file = File::open(source)
        .with_context(|| format!("Reading metadata from {}", source.display()))?;
    let exif = match Reader::new().read_from_container(&mut BufReader::new(file)) {
        Ok(exif) => exif,
        Err(_) => return Ok(None),
    };
    let mut writer = exif::experimental::Writer::new();
    let orientation = Field {
        tag: Tag::Orientation,
        ifd_num: In::PRIMARY,
        value: Value::Short(vec![1]),
    };
    writer.push_field(&orientation);
    for field in exif.fields().filter(|field| should_copy_exif_field(field)) {
        writer.push_field(field);
    }
    let mut out = Cursor::new(Vec::new());
    writer
        .write(&mut out, false)
        .context("Serializing EXIF metadata")?;
    let bytes = out.into_inner();
    Ok((bytes.len() <= 65_500).then_some(bytes))
}

fn should_copy_exif_field(field: &Field) -> bool {
    if field.ifd_num != In::PRIMARY {
        return false;
    }
    if matches!(
        field.tag,
        Tag::ImageWidth
            | Tag::ImageLength
            | Tag::BitsPerSample
            | Tag::Compression
            | Tag::PhotometricInterpretation
            | Tag::StripOffsets
            | Tag::SamplesPerPixel
            | Tag::RowsPerStrip
            | Tag::StripByteCounts
            | Tag::PlanarConfiguration
            | Tag::TileOffsets
            | Tag::TileByteCounts
            | Tag::JPEGInterchangeFormat
            | Tag::JPEGInterchangeFormatLength
            | Tag::MakerNote
            | Tag::Orientation
            | Tag::XResolution
            | Tag::YResolution
            | Tag::ResolutionUnit
    ) || matches!(field.tag.1, 0x0142 | 0x0143 | 0x014a)
    {
        return false;
    }
    !matches!(&field.value, Value::Undefined(bytes, _) if bytes.len() > 256)
}

pub fn resize_rgb(image: &RgbImage, max_edge: u32) -> RgbImage {
    if image.width().max(image.height()) <= max_edge {
        return image.clone();
    }
    let scale = max_edge as f32 / image.width().max(image.height()) as f32;
    let width = (image.width() as f32 * scale).round().max(1.0) as u32;
    let height = (image.height() as f32 * scale).round().max(1.0) as u32;
    imageops::resize(image, width, height, FilterType::Triangle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orientation_rotation_swaps_dimensions() {
        let image = RgbImage::from_pixel(2, 3, image::Rgb([20, 40, 60]));
        let rotated = apply_orientation(image, 6);
        assert_eq!(rotated.dimensions(), (3, 2));
    }

    #[test]
    fn supported_extension_check_is_case_insensitive() {
        assert!(is_supported_image(Path::new("frame.ARW")));
        assert!(is_supported_image(Path::new("frame.JpEg")));
        assert!(is_raw_image(Path::new("frame.fff")));
        assert!(is_raw_image(Path::new("frame.CR3")));
        assert!(is_raw_image(Path::new("frame.3fr")));
        assert!(is_raw_image(Path::new("frame.gpr")));
        assert!(!is_supported_image(Path::new("notes.txt")));
    }

    #[test]
    fn decodes_all_raw_formats_in_test_corpus() {
        let dir = std::env::var_os("RAWSUITE_TEST_IMAGES_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../rawsuite-pick/resources/test-images")
            });
        if !dir.is_dir() {
            if std::env::var_os("RAWSUITE_TEST_IMAGES_REQUIRED").is_some() {
                panic!("Missing required test images dir: {}", dir.display());
            }
            return;
        }
        let mut raw_files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && is_raw_image(p))
            .collect();
        raw_files.sort();
        assert!(
            !raw_files.is_empty(),
            "No RAW files found in {}",
            dir.display()
        );
        for path in &raw_files {
            assert!(
                is_supported_image(path),
                "RAW file not marked supported: {}",
                path.display()
            );
            let thumb = decode_thumbnail(path, 256)
                .unwrap_or_else(|e| panic!("decode_thumbnail failed for {}: {e}", path.display()));
            assert!(thumb.width() > 0 && thumb.height() > 0);
            let full = decode_rgb(path, 1.0)
                .unwrap_or_else(|e| panic!("decode_rgb failed for {}: {e}", path.display()));
            assert!(full.width() > 0 && full.height() > 0);
        }
    }

    #[test]
    fn thumbnail_preserves_aspect_ratio() {
        let image = RgbImage::from_pixel(800, 400, image::Rgb([1, 2, 3]));
        assert_eq!(resize_rgb(&image, 200).dimensions(), (200, 100));
    }

    #[test]
    fn brightness_boost_scales_and_clamps_channels() {
        let mut image = RgbImage::from_pixel(1, 1, image::Rgb([40, 100, 200]));

        apply_brightness_boost(&mut image, 1.5);

        assert_eq!(image.get_pixel(0, 0).0, [60, 150, 255]);
    }

    #[test]
    fn decoded_thumbnail_preserves_aspect_ratio() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("wide.png");
        RgbImage::from_pixel(800, 400, image::Rgb([1, 2, 3]))
            .save(&path)
            .unwrap();

        assert_eq!(
            decode_thumbnail(&path, 256).unwrap().dimensions(),
            (256, 128)
        );
    }
}
