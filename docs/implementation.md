# RawSuite - StarStacker: Technical Implementation

RawSuite - StarStacker is a native Rust desktop and command-line application. Its processing pipeline keeps the original workflow: discover frames, optionally filter and analyze motion, develop and align images, combine them with a Lighten blend, and write image and optional video output.

RAW decoding and development use the in-process `rawler` crate. Raster decoding and resizing use the `image` crate, parallel work uses Rayon, motion correlation uses Rust FFTs, metadata is handled with `kamadak-exif`, and H.264 video is encoded with OpenH264 and muxed with the Rust `mp4` crate. The application does not shell out to external RAW, metadata, or video-processing tools.

## Pipeline

```mermaid
graph TD
    A[Input folder] --> B[Discover and sort supported images]
    B --> C[Optional brightness filtering]
    C --> D[Optional motion estimation and smoothing]
    D --> E[Full-resolution decode and correction]
    E --> F[Per-channel Lighten blend]
    F --> G[JPEG and optional MP4 output]
    G --> H[Compatible EXIF metadata]
```

### Output paths

The default JPEG is written beside the source directory as `<folder name>.jpg`, or `<folder name>.<limit>.jpg` when a nonzero frame limit is set; an enabled MP4 uses the same stem with `.mp4`. The folder name is preserved in full, including embedded dots. Custom paths expand `{source}` to the full input directory, `{parent}` to its parent, and `{folder}` or `{folder_name}` to its name. The equivalent angle-bracket tokens `<source>`, `<parent>`, `<folder>`, and `<folder name>` are also accepted in the GUI and CLI.

The desktop profile at `~/.rawsuite-starstacker/profile.json` stores window geometry, section expansion, the last selected folder and image, output path, and processing settings.

The desktop app starts on Preview. Folder discovery runs asynchronously and reports scan progress while image previews and thumbnails load. Brightness and Motion tabs are shown only when their corresponding processing options are enabled, and the app switches to an enabled analysis tab when that stage starts. Motion estimates update the Motion graph during analysis. When stacking starts, the app switches to Output and displays the progressive stack preview. The current stage's ETA is displayed beside the progress bar. The app appends diagnostic messages to `debug.log` in the user settings directory.

The GUI's frame limit is opt-in; when unchecked, every discovered frame is processed. Performance settings can disable progressive stack previews. Reset settings restores processing defaults while preserving the input/output paths, selected image, and window layout. Ctrl+Z (or Undo) reverts the latest settings change; up to 100 changes are shown in session-only Settings history.

### Input and brightness filtering

The stacker reads supported image files directly within the selected folder and sorts their paths before processing. Raster inputs include JPEG, PNG, and TIFF; RAW extensions are supplied by Rawler.

The GUI's Brightness boost control updates the selected-image preview immediately and uses the same multiplier when stacking. Brightness filtering is disabled by default. When enabled, each frame's mean brightness is measured from a small thumbnail or preview. `auto` computes a threshold from non-zero measurements:

```text
threshold = mean + 0.5 * standard_deviation
```

Frames above the threshold are excluded. A numeric threshold can be supplied from `0` to `1`; `none` disables filtering. Failed brightness reads are reported as warnings and the corresponding full-resolution decode is attempted in the normal processing phase.

### Motion analysis

Motion analysis runs only when ground or star stabilization is selected; both are disabled by default. Frames are reduced to the configured analysis width before grayscale conversion.

- **Ground stabilization** estimates translation with phase correlation on the lower 40 percent of adjacent frames.
- **Rotation** is estimated from contrast-normalized FAST keypoints and BRIEF-style descriptors, with mutual Hamming matches and RANSAC filtering. The candidate correction is validated against sampled frames; the stacker falls back to translation-only correction if rotation does not improve alignment.
- **Ground shear** optionally estimates a small horizontal shear from the translation difference between the left and right halves of the ground region.
- **Star stabilization** finds the brightest point in the first frame and tracks it across the sequence with local phase correlation.

Relative motion is cleaned and accumulated before smoothing. Translation and shear curves use detrending and Gaussian smoothing; translation can use EXIF capture times when available. Rotation uses a time-based polynomial guide. The GUI's Stabilization section lets the user choose automatic smoothing or a custom frame radius; zero disables smoothing. Timestamp offsets are subtracted as integers before conversion to floating point so epoch-sized EXIF values retain their per-frame intervals. The difference between the measured and smoothed paths becomes each frame's affine correction. Motion diagnostics are reported in the GUI and written to `jitter_data.json` in the user settings directory.

### Decode, transform, and stack

RAW files (`ARW`, `CR2`, `CR3`, `CRW`, `DNG`, `GPR`, `ERF`, `FFF`, `IIQ`, `KDC`, `DCR`, `K25`, `MEF`, `MOS`, `MRW`, `NEF`, `NRW`, `ORF`, `ORI`, `PEF`, `RAF`, `RAW`, `RW2`, `RWL`, `SR2`, `SRF`, `SRW`, `X3F`, `3FR`, and any additional extensions reported by `rawler`) are decoded and developed in-process at full resolution, falling back to the embedded full/preview/thumbnail image if linear development fails (and thumbnails fall back to full RAW decode if no embedded preview exists). Raster files are decoded directly. EXIF orientation is applied before processing, then the optional brightness factor and motion correction are applied. Transform matrices are centered on each decoded frame.

The stack is updated per channel:

```text
stack[y, x, channel] = max(stack[y, x, channel], frame[y, x, channel])
```

Image decoding is parallelized in batches. The batch size is derived from image dimensions and the configurable estimated working-set budget (1 GiB by default), capped by the configured thread count. This bounds concurrent frame buffers; decoder-internal allocations are additional.

With `--save-steps`, the current stack is written every five successfully processed frames and once at completion. `--save-jpg` writes corrected decoded source frames into a sibling folder whose name ends in `_jpg`.

### Output and metadata

The final image is a full-resolution JPEG. Compatible primary-IFD EXIF fields are copied from the last frame in the filtered sequence. The output orientation is set to normal because orientation has already been applied to the pixels. Unsupported or absent metadata is reported as a warning.

Optional MP4 output uses OpenH264 for H.264 encoding and the Rust `mp4` crate for muxing:

- `trail` records the progressive Lighten blend.
- `no-trail` records individual frames, using motion-corrected frames when stabilization is enabled.
- MP4 segments are finalized every 100 frames and atomically stream-copied into the requested output as playable checkpoints. If encoding fails, the last completed batch remains available as a playable partial video.

Video dimensions preserve aspect ratio, are adjusted to even pixel dimensions, and fit OpenH264's 3840x2160 landscape or 2160x3840 portrait limits. No FFmpeg executable is used.

## Concurrency and memory

Rayon is used for thumbnail brightness analysis, per-pixel operations, and parallel full-resolution frame decoding. Frames are decoded in bounded batches and merged in sequence order so the final Lighten blend is deterministic. Motion analysis remains sequential because each estimate depends on the preceding frame or tracked star position.

The memory estimate controls the number of concurrently decoded frames, not the total process memory. The active stack, motion samples, previews, RAW decoder buffers, and video encoder also use memory.
Set the desktop app's memory limit in Performance, or use `--memory-limit <MiB>` with the CLI.

## Desktop app, identity, and icons

The crate and desktop executable are named `rawsuite-starstacker`; `rawsuite-starstacker-cli` is the separate terminal executable for command-line processing. On Windows, the desktop executable uses the GUI subsystem so launching it does not open a console. The desktop app displays a branded startup splash (skippable with `--no-splash`) and an About dialog. Both binaries use the product name **RawSuite - StarStacker** in their UI or help and Windows executable metadata. The vector source and generated PNG/ICO assets are in `assets/icons/`; the icon carries a small RawSuite prism badge in its lower-right corner, the PNG is embedded for the desktop window, splash, About dialog, and taskbar, and the ICO is embedded in the Windows executable during the build.

## Tests

The Rust test suite covers image orientation and thumbnail dimensions, motion correlation and smoothing, brightness thresholding, output naming, Lighten blending, and a synthetic end-to-end raster stacking run.
