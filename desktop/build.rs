// Every application command must be listed here; `capabilities/default.json` then
// grants only the ones the bundled window actually invokes.
const COMMANDS: &[&str] = &[
    "service_info",
    "desktop_status",
    "retry_service",
    "apply_desktop_preferences",
    "update_status",
    "check_update",
    "install_update",
    "open_streamdeck_plugin_download",
    "test_alert_sound",
];

fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("failed to run tauri-build");
}
