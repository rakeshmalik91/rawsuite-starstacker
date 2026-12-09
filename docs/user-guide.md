# User Guide — RawSuite - StarStacker

**RawSuite - StarStacker** combines RAW and raster image sequences into star-trail photographs and MP4 videos using per-channel **Lighten** blending. All RAW decoding (`rawler`), image processing, EXIF metadata handling, and MP4 encoding run in-process with no external dependencies.

For implementation and release details, see:
- [Implementation Notes](implementation.md)
- [Packaging & GitHub Releases](releasing.md)

---

## 1. Input Sequences & Output Paths

- **Supported Formats:** Camera RAW formats (via `rawler`) as well as JPEG, PNG, and TIFF sequences.
- **Loading Sequences:** Choose a folder in the desktop app, drag and drop a folder onto the window, or pass the folder path on startup. Pass `--no-splash` to skip the startup splash screen.
- **Frame Limit:** Process all frames (`0`, default) or cap the sequence to the first `N` frames.
- **Output Naming & Templates:**
  - Default JPEG output: `<folder name>.jpg` (or `<folder name>.<limit>.jpg` when a frame limit is active) next to the source folder.
  - Optional MP4 uses the same base name with `.mp4`.
  - Custom output paths support `{source}`, `{parent}`, `{folder}`, and `{folder_name}` (and angle-bracket aliases `<source>`, `<folder name>`, etc.).

---

## 2. Stacking, Stabilization & Filtering Options

- **Brightness Multiplier (`--bright`):** Scales developed frame brightness (default `1.0`).
- **Brightness Filtering (`--brightness-limit`):** `none` (default), `auto`, or a manual `0..1` mean-brightness threshold to automatically reject frames ruined by stray light or passing clouds. When enabled, the **Brightness** tab displays frame-by-frame brightness diagnostics.
- **Ground Stabilization (`--ground-stabilize`, `--ground-shear`):** Estimates motion from the lower portion of the frame to keep foreground landscapes aligned, with optional horizontal shear correction.
- **Star Stabilization (`--star-stabilize`):** Tracks the brightest point across the sequence and aligns around its motion.
- **Motion Tuning:** Configure smoothing radius (`--smooth`), maximum rotation degrees (`--max-rotation`, default `5°`, `0` to disable), and motion analysis width (`--motion-width`, default `1500 px`, `0` for full width). When stabilization is enabled, the **Motion** tab shows alignment diagnostics.

---

## 3. Intermediate Outputs & Video Export

- **Intermediate Steps (`--save-steps`):** Saves a progressive stack JPEG after every 5 processed frames and at completion.
- **Source Frame JPEGs (`--save-jpg`):** Exports developed, aligned individual frames into a sibling `_jpg` folder.
- **MP4 Video (`--video [trail|no-trail]`):**
  - `trail`: Progressive star-trail video showing trails growing frame by frame.
  - `no-trail`: Exports individual (stabilized) frames as an MP4.
  - Configure frame rate (`--fps`, default `30`) and maximum width (`--video-width`, default `3840`, constrained to `3840×2160` landscape or `2160×3840` portrait).

---

## 4. Performance, Memory & Persistence

- **Parallelism & Memory Budget:** Configure worker thread count (`--threads`) and concurrent frame processing memory budget (`--memory-limit`, default `1024 MiB`).
- **Settings & Logs:** The desktop app persists window layout, expanded sections, last folder/image, output path, and processing settings to `~/.rawsuite-starstacker/profile.json`, and writes diagnostic logs to `~/.rawsuite-starstacker/debug.log`.

---

## 5. Command-Line Interface (`rawsuite-starstacker-cli`)

Run `rawsuite-starstacker-cli --help` for all flags, or use common workflows:

```powershell
# Basic stack
rawsuite-starstacker-cli.exe "path\to\frames"

# Ground stabilization + overwrite + intermediate steps
rawsuite-starstacker-cli.exe "path\to\frames" --ground-stabilize --save-steps --overwrite

# Progressive trail MP4 at 30 fps
rawsuite-starstacker-cli.exe "path\to\frames" --video trail --fps 30
```
