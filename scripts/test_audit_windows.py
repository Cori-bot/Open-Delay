import unittest
import io
from unittest.mock import patch
from subprocess import CompletedProcess

import audit_windows


REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"


def package(package_id, name, version, source=REGISTRY):
    return {"id": package_id, "name": name, "version": version, "source": source}


def node(package_id, *deps):
    return {"id": package_id, "deps": list(deps)}


def dep(package_id, kind):
    return {"pkg": package_id, "dep_kinds": [{"kind": kind, "target": None}]}


def metadata():
    root = "open-delay-desktop 0.1.0 (path+file:///desktop)"
    normal = "shared 1.0.0 (registry+https://github.com/rust-lang/crates.io-index)"
    alternate = "shared 2.0.0 (registry+https://github.com/rust-lang/crates.io-index)"
    build = "build-macro 3.0.0 (registry+https://github.com/rust-lang/crates.io-index)"
    dev = "test-only 4.0.0 (registry+https://github.com/rust-lang/crates.io-index)"
    linux = "linux-only 5.0.0 (registry+https://github.com/rust-lang/crates.io-index)"
    return {
        "packages": [
            package(root, "open-delay-desktop", "0.1.0", None),
            package(normal, "shared", "1.0.0"),
            package(alternate, "shared", "2.0.0"),
            package(build, "build-macro", "3.0.0"),
            package(dev, "test-only", "4.0.0"),
            package(linux, "linux-only", "5.0.0"),
        ],
        "resolve": {
            "root": root,
            "nodes": [
                node(root, dep(normal, "normal"), dep(build, "build"), dep(dev, "dev")),
                node(normal), node(alternate), node(build), node(dev), node(linux),
            ],
        },
    }


def report(vulnerabilities=None, warnings=None):
    vulnerabilities = vulnerabilities or []
    return {
        "vulnerabilities": {
            "found": bool(vulnerabilities), "count": len(vulnerabilities), "list": vulnerabilities
        },
        "warnings": warnings or {"unmaintained": [], "unsound": [], "yanked": []},
    }


def finding(name, version, source=REGISTRY, category="unmaintained"):
    return {
        "kind": category,
        "package": {"name": name, "version": version, "source": source},
        "advisory": {"id": "RUSTSEC-test", "title": "test advisory"},
    }


class AuditWindowsTests(unittest.TestCase):
    def test_feature_selection_and_ambiguous_source(self):
        candidates = {("open-delay-desktop", "0.1.0", None), ("tauri", "2.0.0", REGISTRY),
                      ("tauri-build", "2.1.0", REGISTRY), ("optional", "1.0.0", REGISTRY)}
        tree = "open-delay-desktop v0.1.0 (C:/desktop)\ntauri v2.0.0\ntauri-build v2.1.0 (*)"
        selected = audit_windows.selected_packages(candidates, tree)
        self.assertEqual(len(selected), 3)
        self.assertNotIn(("optional", "1.0.0", REGISTRY), selected)
        with self.assertRaises(audit_windows.AuditError):
            audit_windows.selected_packages(candidates, "")
        candidates.add(("tauri", "2.0.0", "git+https://example.invalid/tauri"))
        with self.assertRaises(audit_windows.AuditError):
            audit_windows.selected_packages(candidates, tree)

    def test_build_warning_fails_the_command(self):
        data = metadata()
        for pkg in data["packages"]:
            pkg["name"] = {"shared": "tauri", "build-macro": "tauri-build"}.get(pkg["name"], pkg["name"])
        tree = "open-delay-desktop v0.1.0\ntauri v1.0.0\ntauri-build v3.0.0"
        warning = report(warnings={"unmaintained": [finding("tauri-build", "3.0.0")]})
        with patch.object(audit_windows, "audit_report", return_value=(warning, 0, "")), \
             patch.object(audit_windows, "_json_command", return_value=data), \
             patch.object(audit_windows, "_run", return_value=CompletedProcess([], 0, tree, "")), \
             patch("sys.stdout", new_callable=io.StringIO), patch("sys.stderr", new_callable=io.StringIO) as errors:
            self.assertEqual(audit_windows.run(), 1)
            self.assertIn("RUSTSEC-test", errors.getvalue())

    def test_graph_includes_normal_and_build_but_excludes_dev(self):
        packages = audit_windows.windows_release_packages(metadata())
        self.assertIn(("shared", "1.0.0", REGISTRY), packages)
        self.assertIn(("build-macro", "3.0.0", REGISTRY), packages)
        self.assertNotIn(("shared", "2.0.0", REGISTRY), packages)
        self.assertNotIn(("test-only", "4.0.0", REGISTRY), packages)
        self.assertNotIn(("linux-only", "5.0.0", REGISTRY), packages)

    def test_exact_version_and_source_determine_membership(self):
        packages = audit_windows.windows_release_packages(metadata())
        self.assertIn(("shared", "1.0.0", REGISTRY), packages)
        self.assertNotIn(("shared", "1.0.0", "git+https://example.invalid/shared"), packages)
        self.assertNotIn(("shared", "2.0.0", REGISTRY), packages)

    def test_findings_keeps_vulnerabilities_and_every_warning_category(self):
        found = audit_windows.findings(report(
            vulnerabilities=[finding("shared", "1.0.0", category="vulnerability")],
            warnings={"unmaintained": [finding("build-macro", "3.0.0")], "yanked": [finding("x", "1.0.0")]},
        ))
        self.assertEqual([category for category, _ in found], ["vulnerability", "unmaintained", "yanked"])

    def test_windows_warning_blocks_but_other_version_does_not(self):
        windows = audit_windows.windows_release_packages(metadata())
        found = [("unmaintained", finding("shared", "1.0.0")), ("unmaintained", finding("shared", "2.0.0"))]
        self.assertEqual(len(audit_windows.windows_blockers(found, windows)), 1)

    def test_global_vulnerability_list_must_be_consistent(self):
        broken = report(vulnerabilities=[finding("x", "1.0.0")])
        broken["vulnerabilities"]["count"] = 0
        with self.assertRaises(audit_windows.AuditError):
            audit_windows.findings(broken)

    def test_incomplete_report_fails_closed(self):
        with self.assertRaises(audit_windows.AuditError):
            audit_windows.findings({"warnings": {}})

    def test_incomplete_graph_fails_closed(self):
        broken = metadata()
        broken["resolve"]["nodes"] = [n for n in broken["resolve"]["nodes"] if n["id"] != "build-macro 3.0.0 (registry+https://github.com/rust-lang/crates.io-index)"]
        with self.assertRaises(audit_windows.AuditError):
            audit_windows.windows_release_packages(broken)

    def test_missing_dependency_node_fails_closed(self):
        broken = metadata()
        broken["resolve"]["nodes"][0]["deps"].append(dep("missing", "normal"))
        with self.assertRaises(audit_windows.AuditError):
            audit_windows.windows_release_packages(broken)


if __name__ == "__main__":
    unittest.main()
