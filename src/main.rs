#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

use std::{ffi::OsStr, path::PathBuf};

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let skip_splash = args.iter().any(|arg| arg == OsStr::new("--no-splash"));
    let initial_folder = args
        .into_iter()
        .find(|arg| arg != OsStr::new("--no-splash") && arg != OsStr::new("--gui"))
        .map(PathBuf::from);

    if let Err(error) = rawsuite_starstacker::gui::run(skip_splash, initial_folder) {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("RawSuite - StarStacker")
            .set_description(format!("Could not start the desktop app:\n{error}"))
            .show();
    }
}
