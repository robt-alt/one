fn main() {
    println!("cargo::rerun-if-changed=src/tests/mod.rs");
    println!("cargo::rustc-check-cfg=cfg(has_local_tests)");
    if std::path::Path::new("src/tests/mod.rs").exists() {
        println!("cargo::rustc-cfg=has_local_tests");
    }
    tauri_build::build()
}
