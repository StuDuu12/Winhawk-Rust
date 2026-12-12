use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/icon_64.rgba");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let res_obj = out_dir.join("app_icon.o");
    let rc_path = PathBuf::from("assets").join("app.rc");

    let status = Command::new("llvm-windres")
        .args([
            "-I",
            "assets",
            "-O",
            "coff",
            "-i",
            rc_path.to_str().unwrap(),
            "-o",
            res_obj.to_str().unwrap(),
        ])
        .status()
        .or_else(|_| {
            Command::new("windres")
                .args([
                    "-I",
                    "assets",
                    "-O",
                    "coff",
                    "-i",
                    rc_path.to_str().unwrap(),
                    "-o",
                    res_obj.to_str().unwrap(),
                ])
                .status()
        });

    match status {
        Ok(s) if s.success() => {
            if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
                println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
            }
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
