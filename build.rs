use std::{
    env,
    path::PathBuf,
    process::{Command, Output},
};

fn main() {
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
        "msvc" => Command::new("rc.exe")
            .current_dir(&manifest_dir)
            .arg("/nologo")
            .arg("/fo")
            .arg(&resource_file)
            .arg(resource_script)
            .output(),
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
        Err(error) => panic!("Could not run the Windows resource compiler: {error}"),
    }
}
