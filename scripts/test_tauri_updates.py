import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

try:
    import tauri_updates
except ModuleNotFoundError:
    from scripts import tauri_updates


class TauriUpdateTests(unittest.TestCase):
    def test_stable_version_key_rejects_prereleases(self):
        self.assertEqual(tauri_updates._stable_version_key("2.10.1"), (2, 10, 1))
        self.assertIsNone(tauri_updates._stable_version_key("3.0.0-rc.1"))

    def test_extracts_only_declared_tauri_crates_from_lock(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "desktop").mkdir()
            (root / "desktop" / "Cargo.toml").write_text('''
[dependencies]
tauri = "2"
tauri-plugin-dialog = "2"
serde = "1"
[build-dependencies]
tauri-build = "2"
''', encoding="utf-8")
            (root / "Cargo.lock").write_text('''
[[package]]
name = "tauri"
version = "2.12.5"
source = "registry+https://github.com/rust-lang/crates.io-index"
[[package]]
name = "tauri-plugin-dialog"
version = "2.8.4"
source = "registry+https://github.com/rust-lang/crates.io-index"
[[package]]
name = "tauri-build"
version = "2.7.4"
source = "registry+https://github.com/rust-lang/crates.io-index"
[[package]]
name = "tauri-plugin-fs"
version = "2.7.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
''', encoding="utf-8")
            with patch.object(tauri_updates, "ROOT", root):
                self.assertEqual(
                    tauri_updates._locked_tauri_crates(),
                    {"tauri": ["2.12.5"], "tauri-build": ["2.7.4"], "tauri-plugin-dialog": ["2.8.4"]},
                )

    def test_cli_pin_is_read_from_release_workflow(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            workflow = root / ".github" / "workflows"
            workflow.mkdir(parents=True)
            (workflow / "release.yml").write_text("env:\n  TAURI_CLI_VERSION: '2.12.3'\n", encoding="utf-8")
            with patch.object(tauri_updates, "ROOT", root):
                self.assertEqual(tauri_updates._cli_pin(), "2.12.3")

    def test_selects_highest_non_yanked_stable_crate_version(self):
        payload = json.dumps({"versions": [
            {"num": "2.9.9", "yanked": False},
            {"num": "2.10.0", "yanked": False},
            {"num": "3.0.0-rc.1", "yanked": False},
            {"num": "2.11.0", "yanked": True},
        ]}).encode()

        class Response:
            def __enter__(self):
                return self

            def __exit__(self, *_args):
                return None

            def read(self, _size):
                return payload

        with patch.object(tauri_updates.urllib.request, "urlopen", return_value=Response()) as urlopen:
            self.assertEqual(tauri_updates._crate_latest_stable("tauri"), "2.10.0")
            self.assertEqual(urlopen.call_args.kwargs["timeout"], tauri_updates.REQUEST_TIMEOUT_SECONDS)

    def test_unavailable_registry_is_reported_without_failure(self):
        with patch.object(tauri_updates, "_crate_latest_stable", side_effect=OSError("offline")):
            self.assertIn("vérification indisponible", tauri_updates._compare("tauri", ["2.12.5"]))


if __name__ == "__main__":
    unittest.main()
