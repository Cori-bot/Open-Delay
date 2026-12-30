#!/usr/bin/env python3
"""Run the full RustSec audit and fail on findings in the Windows release graph."""

from __future__ import annotations

import json
import subprocess
import sys
from collections.abc import Mapping
from pathlib import Path
from typing import Any


ROOT = Path(__file__).resolve().parents[1]
TARGET = "x86_64-pc-windows-msvc"
DESKTOP_PACKAGE = "open-delay-desktop"


class AuditError(RuntimeError):
    pass


def _run(command: list[str], *, cwd: Path = ROOT) -> subprocess.CompletedProcess[str]:
    try:
        return subprocess.run(command, cwd=cwd, encoding="utf-8", capture_output=True, check=False)
    except OSError as exc:
        raise AuditError(f"Impossible d’exécuter {command[0]} : {exc}") from exc


def _json_command(command: list[str]) -> dict[str, Any]:
    result = _run(command)
    if result.returncode != 0:
        raise AuditError(
            f"Échec de {' '.join(command)} (code {result.returncode}) : "
            f"{result.stderr.strip() or result.stdout.strip()}"
        )
    try:
        data = json.loads(result.stdout)
    except json.JSONDecodeError as exc:
        raise AuditError(f"Rapport JSON invalide de {' '.join(command)} : {exc}") from exc
    if not isinstance(data, dict):
        raise AuditError(f"Rapport JSON incomplet de {' '.join(command)}")
    return data


def package_key(package: Mapping[str, Any]) -> tuple[str, str, str | None]:
    name, version, source = package.get("name"), package.get("version"), package.get("source")
    if not isinstance(name, str) or not name or not isinstance(version, str) or not version or "source" not in package:
        raise AuditError("Identité de paquet absente ou invalide")
    if source is not None and not isinstance(source, str):
        raise AuditError(f"Source de paquet invalide : {name} {version}")
    return name, version, source


def windows_release_packages(metadata: Mapping[str, Any]) -> set[tuple[str, str, str | None]]:
    packages = metadata.get("packages")
    resolve = metadata.get("resolve")
    if not isinstance(packages, list) or not isinstance(resolve, dict):
        raise AuditError("cargo metadata incomplet : packages/resolve absents")
    nodes = resolve.get("nodes")
    root_id = resolve.get("root")
    if not isinstance(nodes, list) or not nodes:
        raise AuditError("cargo metadata incomplet : graphe de résolution absent")

    packages_by_id: dict[str, Mapping[str, Any]] = {}
    for package in packages:
        if not isinstance(package, dict) or not isinstance(package.get("id"), str):
            raise AuditError("cargo metadata contient un paquet invalide")
        packages_by_id[package["id"]] = package
    if root_id is None:
        members = metadata.get("workspace_members")
        candidates = [
            package_id for package_id in members or []
            if package_id in packages_by_id and packages_by_id[package_id].get("name") == DESKTOP_PACKAGE
        ]
        if not isinstance(members, list) or len(candidates) != 1:
            raise AuditError(f"Racine desktop ambiguë ou absente (attendu {DESKTOP_PACKAGE})")
        root_id = candidates[0]
    if not isinstance(root_id, str) or root_id not in packages_by_id or packages_by_id[root_id].get("name") != DESKTOP_PACKAGE:
        raise AuditError(f"Racine cargo metadata inattendue (attendu {DESKTOP_PACKAGE})")

    nodes_by_id: dict[str, Mapping[str, Any]] = {}
    for node in nodes:
        if not isinstance(node, dict) or not isinstance(node.get("id"), str):
            raise AuditError("cargo metadata contient un nœud invalide")
        nodes_by_id[node["id"]] = node
    if root_id not in nodes_by_id:
        raise AuditError("Le nœud desktop est absent du graphe Cargo")

    reachable: set[str] = set()
    pending = [root_id]
    while pending:
        package_id = pending.pop()
        if package_id in reachable:
            continue
        node = nodes_by_id.get(package_id)
        if node is None:
            raise AuditError(f"Graphe Cargo incomplet : nœud absent {package_id}")
        reachable.add(package_id)
        deps = node.get("deps")
        if not isinstance(deps, list):
            raise AuditError(f"Graphe Cargo incomplet : dépendances absentes pour {package_id}")
        for dep in deps:
            if not isinstance(dep, dict) or not isinstance(dep.get("pkg"), str):
                raise AuditError(f"Dépendance Cargo invalide dans {package_id}")
            dep_id = dep["pkg"]
            if dep_id not in nodes_by_id or dep_id not in packages_by_id:
                raise AuditError(f"Graphe Cargo incomplet : paquet absent {dep_id}")
            kinds = dep.get("dep_kinds")
            if not isinstance(kinds, list):
                raise AuditError(f"Types de dépendance absents pour {dep_id}")
            # Null is Cargo's representation of a normal dependency. Build
            # edges include procedural macros used while compiling the release.
            if any(isinstance(kind, dict) and kind.get("kind") in (None, "normal", "build") for kind in kinds):
                pending.append(dep_id)

    return {package_key(packages_by_id[package_id]) for package_id in reachable}


def audit_report() -> tuple[dict[str, Any], int, str]:
    # Exactly one complete audit, with no --deny/--ignore or target filtering.
    result = _run(["cargo", "audit", "--json"])
    try:
        report = json.loads(result.stdout)
    except json.JSONDecodeError as exc:
        raise AuditError(f"Rapport JSON invalide de cargo audit : {exc}") from exc
    if not isinstance(report, dict):
        raise AuditError("Rapport JSON incomplet de cargo audit")
    return report, result.returncode, result.stderr


def findings(report: Mapping[str, Any]) -> list[tuple[str, Mapping[str, Any]]]:
    warnings = report.get("warnings")
    vulnerabilities = report.get("vulnerabilities")
    if not isinstance(warnings, dict) or not isinstance(vulnerabilities, dict):
        raise AuditError("Rapport cargo audit incomplet : warnings/vulnerabilities absents")
    if not isinstance(vulnerabilities.get("found"), bool) or not isinstance(vulnerabilities.get("count"), int):
        raise AuditError("Rapport cargo audit incomplet : état global des vulnérabilités absent")
    vuln_list = vulnerabilities.get("list")
    if not isinstance(vuln_list, list) or vulnerabilities["count"] != len(vuln_list):
        raise AuditError("Rapport cargo audit incomplet : liste globale des vulnérabilités invalide")
    if vulnerabilities["found"] != bool(vuln_list):
        raise AuditError("Rapport cargo audit incohérent : indicateur global des vulnérabilités")

    result: list[tuple[str, Mapping[str, Any]]] = [("vulnerability", item) for item in vuln_list]
    for category, items in warnings.items():
        if not isinstance(items, list):
            raise AuditError(f"Rapport cargo audit incomplet : catégorie {category} invalide")
        for item in items:
            if not isinstance(item, dict) or not isinstance(item.get("package"), dict):
                raise AuditError(f"Rapport cargo audit incomplet : avis {category} invalide")
            result.append((str(category), item))
    return result


def windows_blockers(
    all_findings: list[tuple[str, Mapping[str, Any]]],
    windows_packages: set[tuple[str, str, str | None]],
) -> list[str]:
    blockers: list[str] = []
    for category, item in all_findings:
        package = item["package"]
        key = package_key(package)
        if key in windows_packages:
            advisory = item.get("advisory") or {}
            blockers.append(
                f"{category}: {key[0]} {key[1]} ({key[2] or 'source locale'}) — "
                f"{advisory.get('id', 'avis sans identifiant')} {advisory.get('title', '')}".rstrip()
            )
    return blockers


def selected_packages(candidates, tree: str):
    # Metadata unifies features across the workspace. Cargo tree resolves
    # features for the selected binary, separating host and target units.
    by_version = {}
    for key in candidates:
        by_version.setdefault(key[:2], set()).add(key)
    selected = set()
    for line in tree.splitlines():
        fields = line.split()
        if len(fields) < 2 or not fields[1].startswith("v"):
            raise AuditError(f"Ligne cargo tree invalide : {line}")
        matches = by_version.get((fields[0], fields[1][1:]), set())
        if len(matches) != 1:
            raise AuditError(f"Source Cargo absente ou ambiguë : {line}")
        selected.update(matches)
    names = {key[0] for key in selected}
    if not {DESKTOP_PACKAGE, "tauri", "tauri-build"} <= names:
        raise AuditError("Graphe desktop incomplet")
    return selected


def run() -> int:
    report, audit_exit, audit_stderr = audit_report()
    if audit_stderr.strip():
        print(audit_stderr.strip(), file=sys.stderr)
    all_findings = findings(report)
    print("Audit RustSec global (Cargo.lock complet, sans exclusion) :")
    for category, item in all_findings:
        package = item["package"]
        advisory = item.get("advisory") or {}
        title = advisory.get("title") or item.get("kind") or category
        print(f"  {category}: {package.get('name')} {package.get('version')} — {title}")
    print(f"Avis globaux affichés : {len(all_findings)}")

    metadata = _json_command([
        "cargo", "metadata", "--locked", "--format-version", "1",
        "--filter-platform", TARGET,
    ])
    tree = _run([
        "cargo", "tree", "--locked", "--color", "never", "-p", DESKTOP_PACKAGE,
        "--target", TARGET, "--edges", "normal,build", "--prefix", "none", "--format", "{p}",
    ])
    if tree.returncode:
        raise AuditError(f"Échec de cargo tree : {tree.stderr.strip()}")
    windows_packages = selected_packages(windows_release_packages(metadata), tree.stdout)
    print(f"Graphe Windows release ({TARGET}) : {len(windows_packages)} paquets exacts")

    try:
        blockers = windows_blockers(all_findings, windows_packages)
    except AuditError as exc:
        raise AuditError(f"Avis sans identité exacte : {exc}") from exc

    print(f"Avis concernant Windows : {len(blockers)}")
    if report["vulnerabilities"]["found"]:
        print(f"ÉCHEC : {report['vulnerabilities']['count']} vulnérabilité(s) dans l’audit global.", file=sys.stderr)
    if blockers:
        print("ÉCHEC : avis RustSec sur le graphe Windows release :", file=sys.stderr)
        for blocker in blockers:
            print(f"  {blocker}", file=sys.stderr)
    if audit_exit != 0 and not report["vulnerabilities"]["found"]:
        print(f"ÉCHEC : cargo audit a terminé avec le code {audit_exit}.", file=sys.stderr)
    return 1 if audit_exit != 0 or report["vulnerabilities"]["found"] or blockers else 0


def main() -> int:
    try:
        return run()
    except AuditError as exc:
        print(f"ÉCHEC audit Windows : {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
