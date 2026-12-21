use std::{
    env, fs,
    io::ErrorKind,
    path::PathBuf,
    process::{Command, Output},
};

fn find_windows_kit_rc() -> PathBuf {
    let sdk_arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        _ => "x64",
    };
    for root_var in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Some(root) = env::var_os(root_var) else {
            continue;
        };
        let bin_dir = PathBuf::from(root)
            .join("Windows Kits")
            .join("10")
            .join("bin");
        let Ok(entries) = fs::read_dir(&bin_dir) else {
            continue;
        };
        let mut candidates: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path().join(sdk_arch).join("rc.exe"))
            .filter(|path| path.is_file())
            .collect();
        candidates.sort();
        if let Some(latest) = candidates.pop() {
            return latest;
        }
    }
    PathBuf::from("rc.exe")
}

fn main() {
    println!("cargo:rerun-if-env-changed=RAWSUITE_VERSION");

    let mut build_version: Option<String> = None;
    if let Ok(ver) = env::var("RAWSUITE_VERSION") {
        let trimmed = ver.trim().trim_start_matches('v');
        if !trimmed.is_empty() {
            build_version = Some(trimmed.to_string());
        }
    }
    if build_version.is_none()
        && let Ok(out) = Command::new("git")
            .args(["describe", "--tags", "--always", "--abbrev=0"])
            .output()
        && out.status.success()
    {
        let tag = String::from_utf8_lossy(&out.stdout)
            .trim()
            .trim_start_matches('v')
            .to_string();
        if !tag.is_empty() {
            build_version = Some(tag);
        }
    }
    if let Some(ver) = build_version {
        println!("cargo:rustc-env=RAWSUITE_BUILD_VERSION={ver}");
    }

    let resource_script = "assets/icons/rawsuite-starstacker.rc";
    println!("cargo:rerun-if-changed={resource_script}");
    println!("cargo:rerun-if-changed=assets/icons/rawsuite-starstacker.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref().ok() != Some("windows") {
        return;
    }

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let resource_file = out_dir.join(if target_env == "gnu" {
        "rawsuite-starstacker.o"
    } else {
        "rawsuite-starstacker.res"
    });

    let result: Result<Output, std::io::Error> = match target_env.as_str() {
        "gnu" => Command::new("windres")
            .current_dir(&manifest_dir)
            .args(["-i", resource_script, "-o"])
            .arg(&resource_file)
            .args(["-O", "coff"])
            .output(),
        "msvc" => {
            let direct = Command::new("rc.exe")
                .current_dir(&manifest_dir)
                .arg("/nologo")
                .arg("/fo")
                .arg(&resource_file)
                .arg(resource_script)
                .output();
            match direct {
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    Command::new(find_windows_kit_rc())
                        .current_dir(&manifest_dir)
                        .arg("/nologo")
                        .arg("/fo")
                        .arg(&resource_file)
                        .arg(resource_script)
                        .output()
                }
                other => other,
            }
        }
        other => panic!("Unsupported Windows target environment for icon resources: {other}"),
    };

    match result {
        Ok(output) if output.status.success() => {
            println!("cargo:rustc-link-arg={}", resource_file.display());
        }
        Ok(output) => panic!(
            "Could not compile the RawSuite - StarStacker icon resource: {}",
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            println!(
                "cargo:warning=Windows resource compiler not found; building without embedded icon resource ({error})"
            );
        }
        Err(error) => panic!("Could not run the Windows resource compiler: {error}"),
    }
}
