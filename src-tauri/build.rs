fn main() {
    println!("cargo::rerun-if-changed=src/tests/mod.rs");
    println!("cargo::rerun-if-changed=icons/icon.png");
    println!("cargo::rerun-if-changed=icons/icon.icns");
    println!("cargo::rerun-if-changed=icons/icon.ico");
    println!("cargo::rerun-if-changed=icons/128x128@2x.png");
    println!("cargo::rerun-if-changed=icons/128x128.png");
    println!("cargo::rerun-if-changed=icons/32x32.png");
    println!("cargo::rustc-check-cfg=cfg(has_local_tests)");
    if std::path::Path::new("src/tests/mod.rs").exists() {
        println!("cargo::rustc-cfg=has_local_tests");
    }
    tauri_build::build()
}
