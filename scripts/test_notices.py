"""SBOM/notice generation (AGY I23): release version and UTF-8 inputs."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock

import notices


class NoticesTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        (self.root / "Cargo.toml").write_text('[workspace.package]\nversion = "0.9.1"\n', encoding="utf-8")
        # U+0441 encodes as D1 81 in UTF-8; 0x81 is undefined in Windows-1252.
        (self.root / "Cargo.lock").write_text(
            '# Généré — сборка\nversion = 4\n\n[[package]]\nname = "dep"\nversion = "1.0.0"\n'
            'source = "registry+https://github.com/rust-lang/crates.io-index"\nchecksum = "abc"\n', encoding="utf-8")
        crate = self.root / "registry/dep-1.0.0"
        crate.mkdir(parents=True)
        (crate / "Cargo.toml").write_text("", encoding="utf-8")
        (crate / "LICENSE").write_text("MIT", encoding="utf-8")
        ui = self.root / "ui"
        (ui / "node_modules/left").mkdir(parents=True)
        (ui / "package-lock.json").write_text(json.dumps({"packages": {
            "": {"name": "ui", "description": "сборка"}, "node_modules/left": {"version": "2.0.0"}}}, ensure_ascii=False), encoding="utf-8")
        (ui / "node_modules/left/package.json").write_text(
            json.dumps({"name": "left", "version": "2.0.0", "license": "ISC", "description": "сборка"}, ensure_ascii=False), encoding="utf-8")
        self.metadata = {
            "workspace_members": ["app"],
            "packages": [{"id": "app", "name": "app", "version": "0.9.1", "source": None, "manifest_path": str(self.root / "Cargo.toml")},
                         {"id": "dep", "name": "dep", "version": "1.0.0", "source": "registry", "license": "MIT",
                          "manifest_path": str(crate / "Cargo.toml")}],
            "resolve": {"nodes": [{"id": "app", "deps": [{"pkg": "dep", "dep_kinds": [{"kind": None}]}]}, {"id": "dep", "deps": []}]},
        }

    def test_bom_carries_the_release_version_and_reads_utf8_lockfiles(self):
        # The default encoding follows the Windows ANSI code page (cp1252 on most
        # machines, UTF-8 on this one): every read must name UTF-8 explicitly.
        read_text = Path.read_text

        def explicit_utf8(path, *args, **kwargs):
            self.assertEqual(kwargs.get("encoding"), "utf-8", path)
            return read_text(path, *args, **kwargs)

        with mock.patch.object(Path, "read_text", explicit_utf8):
            summary = notices.generate(self.root, self.metadata)
        bom = json.loads((self.root / "dist/compliance/bom.json").read_text(encoding="utf-8"))
        self.assertEqual(bom["metadata"]["component"]["version"], "0.9.1")
        self.assertEqual({c["name"] for c in bom["components"]}, {"dep", "left"})
        self.assertEqual(summary["missing_license_expressions"], [])


if __name__ == "__main__":
    unittest.main()
