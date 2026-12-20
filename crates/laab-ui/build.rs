//! Embeds the Windows application icon and PE version metadata into `laab.exe`.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../desktop/src-tauri/icons/icon.ico");

    #[cfg(target_os = "windows")]
    embed_windows_resources();
}

#[cfg(target_os = "windows")]
fn embed_windows_resources() {
    use std::path::Path;

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let icon_path = Path::new("../../desktop/src-tauri/icons/icon.ico");
    assert!(
        icon_path.exists(),
        "missing Windows application icon at {}",
        icon_path.display()
    );

    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_string());
    let mut res = winresource::WindowsResource::new();
    res.set_icon(icon_path.to_str().expect("icon path must be valid UTF-8"));
    res.set("ProductName", "LAAB");
    res.set("FileDescription", "LAAB — Native Windows LINE Client");
    res.set("CompanyName", "Softnetics");
    res.set("LegalCopyright", "Copyright (C) Softnetics — GPL-3.0-or-later");
    res.set("InternalName", "laab");
    res.set("OriginalFilename", "laab.exe");
    res.set("ProductVersion", &version);
    res.set("FileVersion", &version);
    res.set_language(0x0409); // English (United States)

    if let Err(err) = res.compile() {
        panic!("failed to compile Windows resources: {err}");
    }
}
