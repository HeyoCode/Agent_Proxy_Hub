fn main() {
    let attributes = tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&["desktop_bridge_command"]),
    );
    tauri_build::try_build(attributes).expect("failed to run tauri-build");
}
