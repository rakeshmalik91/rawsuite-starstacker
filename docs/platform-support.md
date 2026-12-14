# Platform Support Matrix — RawSuite - StarStacker

Windows is the primary, fully tested platform. Linux and macOS CI compilation and unit-test verification are enabled via [ci.yml](../.github/workflows/ci.yml).

## Feature Status by OS

| Area | Windows | Linux (`x86_64`) | macOS (`arm64`) | Notes |
| --- | --- | --- | --- | --- |
| RAW / raster decode (`rawler`, `image`) | Supported & tested | Supported (CI-tested) | Supported (CI-tested) | Pure Rust / cross-platform |
| Star-trail Lighten stacking & motion stabilization (`motion.rs`, `stacker.rs`) | Supported & tested | Supported (CI-tested) | Supported (CI-tested) | Pure Rust + `rayon` + `rustfft` |
| MP4 / H.264 timelapse export (`mp4`, `openh264`) | Supported & tested | Supported (CI-tested) | Supported (CI-tested) | Software OpenH264 encoding (no external FFmpeg needed) |
| CLI (`rawsuite-starstacker-cli`) | Supported & tested | Supported (CI smoke-checked) | Supported (CI smoke-checked) | Headless stacking & video export |
| GUI viewport (`eframe` + `wgpu`: DX12 / Vulkan / Metal) | Supported & tested | Supported (untested on hardware GPU) | Supported (untested on hardware GPU) | CI runs headless without physical GPU |
| Open image / folder / video (`open::that`) | Supported & tested | Supported (`xdg-open`, untested interactively) | Supported (`open`, untested interactively) | Uses `open` crate |
| Native folder/file dialogs (`rfd`) | Supported & tested | Supported (GTK / XDG portal, untested interactively) | Supported (AppKit, untested interactively) | — |
| Profile persistence (`profile.rs`) | Supported & tested | Supported (`dirs` / `$HOME`, CI-tested) | Supported (`dirs` / `$HOME`, CI-tested) | JSON user profile |
| File associations & Explorer context menu (`installer/`) | Supported (MSI `HKCU` registry) | **Unimplemented** | **Unimplemented** | Handled by WiX MSI installer on Windows |
| In-app Updater (`updater.rs`) | Supported (`.msi` / `-win64.zip`) | Asset matching CI-tested (`.AppImage` / `-linux*.tar.gz`); live launch **untested** | Asset matching CI-tested (`.dmg` / `-macos*.tar.gz`); live launch **untested** | Linux/macOS release bundles not yet published |
| Packaging & Installers | `.msi` + `-win64.zip` | **Unimplemented** | **Unimplemented** | Tarball/AppImage/DMG planned |

## Untested on Linux / macOS
- Interactive GUI rendering on X11, Wayland, and macOS Retina/Metal.
- Interactive `rfd` folder/file picker dialogs and `open::that` file/folder launches.
- End-to-end auto-update download and package launch on Linux/macOS.
