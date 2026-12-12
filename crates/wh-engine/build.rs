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

    let is_msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");

    // Ensure the cdylib exports match windhawk.def exactly.
    if is_msvc {
        println!("cargo:rustc-cdylib-link-arg=/DEF:{}", def_path.display());
    } else {
        println!("cargo:rustc-cdylib-link-arg={}", def_path.display());
    }

    // Generate COFF x86-64 import library `windhawk.lib` for compiling C++ Windhawk mods.
    let lib_generated = if is_msvc {
        Command::new("lib.exe")
            .arg("/NOLOGO")
            .arg(format!("/DEF:{}", def_path.display()))
            .arg("/MACHINE:X64")
            .arg(format!("/OUT:{}", lib_out.display()))
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    } else {
        let dlltool = find_dlltool();
        Command::new(&dlltool)
            .arg("-m")
            .arg("i386:x86-64")
            .arg("-d")
            .arg(&def_path)
            .arg("-l")
            .arg(&lib_out)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };

    if lib_generated {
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
    } else if !is_msvc {
        println!("cargo:warning=Could not generate windhawk.lib via dlltool");
    }
}
