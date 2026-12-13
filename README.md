# RawSuite - StarStacker

![RawSuite - StarStacker icon](assets/icons/rawsuite-starstacker.png)

RawSuite - StarStacker combines RAW or raster image sequences into star trails with a per-channel **Lighten** blend. The application is implemented in Rust and includes a desktop GUI and a command-line interface.

RAW decoding and development run in-process with the Rust `rawler` library. Image processing, metadata handling, and MP4 encoding also run in-process; the app does not invoke ExifTool, RawTherapee, FFmpeg, or other external processing tools.

## Features

- Full-resolution RAW development and raster image stacking.
- Optional ground or star stabilization, motion smoothing, rotation correction, and ground shear.
- Automatic or manual brightness filtering to reject unwanted frames.
- JPEG output with compatible EXIF metadata copied from the source sequence.
- Optional progressive-trail or stabilized-frame MP4 output.
- Parallel frame processing in memory-budgeted batches.
- Configurable estimated memory limit for concurrent frame processing.
- Live previews, progress, and brightness/motion diagnostics in the desktop app.

## Build

Install the Rust toolchain, then build both the desktop app and CLI:

```bash
cargo build --release
```

The desktop executable is `target/release/rawsuite-starstacker` (or `rawsuite-starstacker.exe` on Windows). The separate `rawsuite-starstacker-cli` executable provides terminal output for command-line processing. On Windows, launching the desktop executable does not open a console; its icon is embedded in the executable and used by the window and taskbar.

For creating packaged `.zip` releases and publishing to GitHub Releases, see [docs/releasing.md](docs/releasing.md).

## Documentation

- **Quick Start User Guide:** [docs/quick-start.md](docs/quick-start.md)
- **User Guide:** [docs/user-guide.md](docs/user-guide.md)
- **Implementation Notes:** [docs/implementation.md](docs/implementation.md)
- **Packaging & GitHub Releases:** [docs/releasing.md](docs/releasing.md)

## Desktop app

Run the desktop app without arguments, or pass a folder to load it at startup. The startup splash can be skipped with `--no-splash`:

```bash
cargo run --release
cargo run --release -- "path/to/frames"
cargo run --release -- --no-splash
```

Choose a folder containing a sequence, set an optional frame limit in the always-visible sequence controls, select an output path, and adjust processing options in the controls. Stabilization and brightness filtering are disabled by default. You can also drag and drop an image folder onto the window. The preview, filmstrip, progress, and analysis panels update as work proceeds.

By default, the JPEG is saved beside the source folder as `<folder name>.jpg`; when a frame limit is set, the name includes it as `<folder name>.<limit>.jpg`. An enabled MP4 uses the same base name with `.mp4`. Custom paths accept `{source}` (full source path), `{parent}` (its parent), and `{folder}` or `{folder_name}` (its name). Angle-bracket aliases such as `<source>` and `<folder name>` are also supported.

The desktop app saves its window layout, expanded sections, last selected folder and image, output path, and processing settings in `profile.json` under `.rawsuite-starstacker` in the user's home directory.

The app starts on the Preview tab and shows progress while folders are scanned and previews are loaded. Brightness and Motion tabs appear only when their corresponding processing options are enabled; the app switches to an enabled analysis tab when that stage begins. Diagnostic logs are appended to `debug.log` in the same `.rawsuite-starstacker` settings directory.

### Screenshots

<p align="left">
  <img src="assets/screenshots/ss1.jpg" width="32%" alt="StarStacker screenshot 1" />
  <img src="assets/screenshots/ss2.jpg" width="32%" alt="StarStacker screenshot 2" />
  <img src="assets/screenshots/ss3.jpg" width="32%" alt="StarStacker screenshot 3" />
</p>

## Command line

Use the CLI executable to stack a folder of frames:

```bash
cargo run --release --bin rawsuite-starstacker-cli -- "path/to/frames"
```

Enable ground stabilization and save periodic intermediate stacks:

```bash
cargo run --release --bin rawsuite-starstacker-cli -- "path/to/frames" --ground-stabilize --save-steps --overwrite
```

Generate a progressive trail video:

```bash
cargo run --release --bin rawsuite-starstacker-cli -- "path/to/frames" --video --fps 30
```

Use `rawsuite-starstacker-cli --help` to see all flags. Common options:

| Option                     | Description                                                                                                                                                                          |                                                                                       |                                                                                              |
| :---------------------------| :-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------| ---------------------------------------------------------------------------------------| ----------------------------------------------------------------------------------------------|
| `-o`, `--output <path>`    | Output JPEG file or existing directory. If omitted, writes `<folder name>.jpg` beside the source folder. Supports `{source}`, `{parent}`, `{folder}`, and `{folder_name}` variables. |                                                                                       |                                                                                              |
| `--limit <count>`          | Process at most this many frames; `0` (the default) means all frames.                                                                                                                |                                                                                       |                                                                                              |
| `--overwrite`              | Replace the requested output if it already exists. Without this or `--skip`, a unique output name is chosen.                                                                         |                                                                                       |                                                                                              |
| `--skip`                   | Do not process when the requested output already exists.                                                                                                                             |                                                                                       |                                                                                              |
| `--threads <count>`        | Number of parallel image-processing threads. Defaults to available CPU parallelism.                                                                                                  |                                                                                       |                                                                                              |
| `--memory-limit <MiB>`     | Estimated memory budget for concurrent frame processing; defaults to `1024`.                                                                                                         |                                                                                       |                                                                                              |
| `--bright <factor>`        | Brightness multiplier applied to developed frames; default is `1.0`.                                                                                                                 |                                                                                       |                                                                                              |
| `--brightness-limit <auto\ | none\                                                                                                                                                                                | 0..1>`                                                                                | Filter frames by mean brightness. `none` is the default; `auto` enables automatic filtering. |
| `--ground-stabilize`       | Stabilize the landscape using motion estimated from the lower part of the image.                                                                                                     |                                                                                       |                                                                                              |
| `--ground-shear`           | Also correct small horizontal shear during ground stabilization.                                                                                                                     |                                                                                       |                                                                                              |
| `--star-stabilize`         | Track the brightest point and stabilize around its motion.                                                                                                                           |                                                                                       |                                                                                              |
| `--smooth <count>`         | Set the motion smoothing radius in frames.                                                                                                                                           |                                                                                       |                                                                                              |
| `--max-rotation <degrees>` | Maximum rotation correction; `0` disables rotation estimation. Default is `5`.                                                                                                       |                                                                                       |                                                                                              |
| `--motion-width <pixels>`  | Maximum width used for motion analysis; `0` keeps the source width. Default is `1500`.                                                                                               |                                                                                       |                                                                                              |
| `--save-steps`             | Save an intermediate JPEG every five successfully processed frames and at the end.                                                                                                   |                                                                                       |                                                                                              |
| `--save-jpg`               | Export decoded, corrected source frames as JPEGs into a sibling `_jpg` folder.                                                                                                       |                                                                                       |                                                                                              |
| `--video [trail\           | no-trail]`                                                                                                                                                                           | Export an MP4. `trail` shows the stack growing; `no-trail` exports individual frames. |                                                                                              |
| `--fps <count>`            | MP4 frame rate; default is `30`.                                                                                                                                                     |                                                                                       |                                                                                              |
| `--video-width <pixels>`   | Maximum MP4 width; default is `3840`. Use `0` for the largest size supported by the encoder; output is constrained to 3840x2160 landscape or 2160x3840 portrait.                     |                                                                                       |                                                                                              |

Supported raster formats include JPEG, PNG, and TIFF. RAW extensions are provided by the in-process Rawler decoder.

## Results

| Standard stacking | Ground stabilized |
| :---: | :---: |
| <img src="assets/screenshots/2025-09-27%20-%20Hali%20Country%20TL2_star_trail_resized.jpg" width="500"> | <img src="assets/screenshots/2025-09-27%20-%20Hali%20Country%20TL2_star_trail_ground_locked_sm300_resized.jpg" width="500"> |

The `data/` folder contains sample images and motion diagnostic data. Additional stacking and stabilization examples are in `assets/test-output/`; default outputs are written beside the source folder.

## Application identity

The desktop executable is named `rawsuite-starstacker`; the separate terminal executable is `rawsuite-starstacker-cli`. Both use the product name **RawSuite - StarStacker**. The app icon carries a small RawSuite prism badge in its lower-right corner; the desktop app also includes a branded startup splash and About dialog.

## Authors

- **Rakesh Malik**
- Co-authored by **Gemini 4 Hydrogen**, **Meta Muse Ember 1.1** & **GitHub Copilot Fusion**
