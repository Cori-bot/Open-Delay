"""Report stable Tauri crate and CLI updates without installing anything."""

from __future__ import annotations

import json
import re
import sys
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REQUEST_TIMEOUT_SECONDS = 5
MAX_RESPONSE_BYTES = 1_000_000
USER_AGENT = "Open-Delay-Tauri-Update-Check/1.0"


def _stable_version_key(version: str) -> tuple[int, ...] | None:
    """Return a sortable stable semver core, ignoring build metadata."""
    core = version.split("+", 1)[0]
    if "-" in core:
        return None
    if not re.fullmatch(r"\d+(?:\.\d+){0,2}", core):
        return None
    parts = tuple(int(part) for part in core.split("."))
    return parts + (0,) * (3 - len(parts))


def _crate_latest_stable(crate: str) -> str:
    request = urllib.request.Request(
        f"https://crates.io/api/v1/crates/{crate}",
        headers={"User-Agent": USER_AGENT, "Accept": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=REQUEST_TIMEOUT_SECONDS) as response:
        payload = response.read(MAX_RESPONSE_BYTES + 1)
    if len(payload) > MAX_RESPONSE_BYTES:
        raise ValueError("réponse crates.io trop volumineuse")
    data = json.loads(payload)
    versions = data.get("versions", [])
    stable = [
        item["num"]
        for item in versions
        if not item.get("yanked", False)
        and _stable_version_key(item.get("num", "")) is not None
    ]
    if not stable:
        raise ValueError("aucune version stable disponible")
    return max(stable, key=lambda version: _stable_version_key(version) or ())


def _locked_tauri_crates() -> dict[str, list[str]]:
    manifest = tomllib.loads((ROOT / "desktop" / "Cargo.toml").read_text(encoding="utf-8"))
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))
    declared: set[str] = set()
    for section in ("dependencies", "build-dependencies"):
        for name in manifest.get(section, {}):
            if name == "tauri" or name == "tauri-build" or name.startswith("tauri-plugin-"):
                declared.add(name)

    locked: dict[str, list[str]] = {}
    for package in lock.get("package", []):
        name = package.get("name", "")
        if name in declared and package.get("source", "").startswith("registry+"):
            locked.setdefault(name, []).append(package["version"])
    return {name: sorted(set(versions), key=lambda v: _stable_version_key(v) or ()) for name, versions in sorted(locked.items())}


def _cli_pin() -> str:
    workflow = (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
    match = re.search(r"(?m)^\s*TAURI_CLI_VERSION:\s*['\"]?([0-9]+(?:\.[0-9]+){1,2})['\"]?\s*$", workflow)
    if not match:
        raise ValueError("TAURI_CLI_VERSION introuvable dans release.yml")
    return match.group(1)


def _compare(crate: str, locked_versions: list[str]) -> str:
    try:
        latest = _crate_latest_stable(crate)
    except (OSError, ValueError, TypeError, AttributeError, json.JSONDecodeError, urllib.error.URLError) as exc:
        return f"{crate}: vérification indisponible ({exc})"

    latest_key = _stable_version_key(latest)
    current = ", ".join(locked_versions)
    if any((_stable_version_key(version) or ()) < (latest_key or ()) for version in locked_versions):
        return f"{crate}: verrouillée {current}; stable disponible {latest} (mise à jour disponible)"
    return f"{crate}: verrouillée {current}; stable disponible {latest} (à jour)"


def main() -> int:
    print("Vérification des mises à jour Tauri (aucune installation)")
    try:
        locked = _locked_tauri_crates()
        cli_version = _cli_pin()
    except (OSError, ValueError, tomllib.TOMLDecodeError) as exc:
        print(f"Configuration locale invalide: {exc}", file=sys.stderr)
        return 1

    for crate, versions in locked.items():
        print(_compare(crate, versions))
    print(_compare("tauri-cli", [cli_version]))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
