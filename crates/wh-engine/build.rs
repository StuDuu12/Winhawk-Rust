use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_dlltool() -> PathBuf {
    let candidates = [
        "llvm-dlltool.exe",
        "llvm-dlltool",
        "dlltool.exe",
        "dlltool",
        r"C:\Program Files\Windhawk\Compiler\bin\llvm-dlltool.exe",
    ];
    for candidate in &candidates {
        if Command::new(candidate)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            return PathBuf::from(candidate);
        }
    }
    PathBuf::from("llvm-dlltool")
}

fn find_target_profile_dir(out_dir: &Path) -> Option<PathBuf> {
    // Typical layout: <target_dir>/<profile>/build/<pkg-hash>/out
    let mut cur = out_dir;
    while let Some(parent) = cur.parent() {
        if cur.file_name().and_then(|n| n.to_str()) == Some("build") {
            return Some(parent.to_path_buf());
        }
        cur = parent;
    }
    None
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let def_path = manifest_dir.join("windhawk.def");
    let lib_out = out_dir.join("windhawk.lib");

    println!("cargo:rerun-if-changed={}", def_path.display());

    // Ensure the cdylib exports match windhawk.def exactly.
    println!("cargo:rustc-cdylib-link-arg={}", def_path.display());

    // Generate COFF x86-64 import library `windhawk.lib` for compiling C++ Windhawk mods.
    let dlltool = find_dlltool();
    let status = Command::new(&dlltool)
        .arg("-m")
        .arg("i386:x86-64")
        .arg("-d")
        .arg(&def_path)
        .arg("-l")
        .arg(&lib_out)
        .status()
        .unwrap_or_else(|e| {
            panic!(
                "Failed to execute {} to generate windhawk.lib: {}",
                dlltool.display(),
                e
            )
        });

    if !status.success() {
        panic!(
            "{} failed with status {:?} while generating windhawk.lib",
            dlltool.display(),
            status
        );
    }

    // Copy windhawk.lib right next to windhawk.dll in target/<profile>/
    if let Some(profile_dir) = find_target_profile_dir(&out_dir) {
        let target_lib = profile_dir.join("windhawk.lib");
        if let Err(e) = fs::copy(&lib_out, &target_lib) {
            println!(
                "cargo:warning=Could not copy {} to {}: {}",
                lib_out.display(),
                target_lib.display(),
                e
            );
        }
    }
}
