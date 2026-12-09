# Quick Start User Guide — RawSuite - StarStacker

Create star-trail images and progressive trail videos from RAW or raster sequences in **RawSuite - StarStacker**.

---

## 1. Launch & Load a Sequence

- **Launch** `rawsuite-starstacker.exe` (or run `cargo run --release`), or pass a folder on startup (`rawsuite-starstacker.exe "path\to\frames"`).
- Click to choose a folder of RAW, JPEG, PNG, or TIFF frames — or **drag and drop** a folder directly onto the window.
- Optionally set a **frame limit** in the sequence controls (`0` = process all frames).

---

## 2. Configure Output & Options

- **Output Path:** Defaults to `<folder name>.jpg` beside the source folder (or `<folder name>.<limit>.jpg` when a frame limit is set). Supports `{source}`, `{parent}`, `{folder}`, `{folder_name}` (or `<...>` aliases).
- **Brightness & Filtering:**
  - Adjust **Brightness factor** (default `1.0`).
  - Enable **Brightness limit** (`auto` or manual `0..1`) to reject overly bright frames (e.g., car headlights or clouds).
- **Stabilization (Optional):**
  - **Ground Stabilize** (with optional **Ground Shear**): Aligns landscape motion across frames.
  - **Star Stabilize:** Tracks the brightest point and stabilizes around its motion.
- **MP4 Trail Video (Optional):**
  - Enable **Video** (`trail` for growing star trails, or `no-trail` for individual stabilized frames) and set **FPS** (default `30`).

---

## 3. Run & Inspect

- Start processing and monitor the **Preview**, **Filmstrip**, **Brightness** (when enabled), and **Motion** (when enabled) tabs as frames are stacked in parallel with per-channel **Lighten** blending.
- Check the exported JPEG (with source EXIF metadata) and optional MP4 beside your source folder.

---

## 4. Quick CLI Usage

```powershell
# Basic star-trail stack
rawsuite-starstacker-cli.exe "path\to\frames"

# Ground-stabilized stack with progressive trail MP4
rawsuite-starstacker-cli.exe "path\to\frames" --ground-stabilize --video trail --fps 30
```
