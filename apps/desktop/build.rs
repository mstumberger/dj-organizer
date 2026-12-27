fn main() {
    // One command of our own, so the page gets nothing else of Tauri.
    let manifest = tauri_build::AppManifest::new().commands(&["api"]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("tauri build");
}
