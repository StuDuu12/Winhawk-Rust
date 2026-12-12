fn main() {
    // Re-run only if build script changes.
    println!("cargo:rerun-if-changed=build.rs");
}
