use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let assets_dir = manifest_dir.join("..").join("..").join("assets");
    let ico_path = assets_dir.join("icon.ico");

    println!("cargo:rerun-if-changed={}", ico_path.display());

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    if !ico_path.exists() {
        println!(
            "cargo:warning=assets/icon.ico not found at {}; building without embedded icon resource",
            ico_path.display()
        );
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    // Generate an icon-only RC file so windhawk-rust-daemon.exe NEVER embeds
    // assets/app.manifest (requireAdministrator) — keeping SCM LocalSystem and
    // standard-user --tray launching seamless.
    let rc_path = out_dir.join("daemon_icon.rc");
    std::fs::write(&rc_path, "1 ICON \"icon.ico\"\r\n")
        .expect("Failed to write daemon_icon.rc into OUT_DIR");

    let res_obj = out_dir.join("daemon_icon.o");

    let run_windres = |tool: &str| {
        Command::new(tool)
            .args([
                "-I",
                assets_dir.to_str().unwrap(),
                "-O",
                "coff",
                "-i",
                rc_path.to_str().unwrap(),
                "-o",
                res_obj.to_str().unwrap(),
            ])
            .status()
    };

    let status = run_windres("llvm-windres").or_else(|_| run_windres("windres"));

    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg-bins={}", res_obj.display());
        }
        Ok(s) => {
            println!("cargo:warning=windres exited with status: {s}");
        }
        Err(e) => {
            println!("cargo:warning=failed to run windres: {e}");
        }
    }
}
