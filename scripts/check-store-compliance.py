#!/usr/bin/env python3
"""Static compliance gate for `--bundle-profile=store` KuKu Remote builds."""

import argparse
import json
import sys
from pathlib import Path

FORBIDDEN_DIST_PATTERNS = [
    "kukuota://",
    "kukuota.localhost",
    "kukuplugin://",
    "kukuplugin.localhost",
    "get_hot_ui_boot_descriptor",
    "install_plugin_kpk_base64",
    "/v1/plugins/",
    "cloud_plugin_market_api",
    "sync_plugin_revocations_json",
]

FORBIDDEN_STORE_PLUGIN_IDS = {
    "kuku.mcp-gateway",
    "kuku.port-mapping",
    "kuku.piv-security",
    "kuku.labs-gfx",
    "kuku.gamepad-vigem",
}


def scan_dist(dist_dir: Path) -> list[str]:
    violations: list[str] = []
    if not dist_dir.is_dir():
        violations.append(f"dist directory does not exist: {dist_dir}")
        return violations
    for p in sorted(dist_dir.rglob("*")):
        if not p.is_file():
            continue
        if p.suffix.lower() not in {".js", ".mjs", ".html", ".json"}:
            continue
        text = p.read_text(encoding="utf-8", errors="ignore")
        for pat in FORBIDDEN_DIST_PATTERNS:
            if pat in text:
                violations.append(f"forbidden store pattern '{pat}' found in {p.relative_to(dist_dir)}")
    return violations


def scan_store_profile(profile_path: Path, plugins_dir: Path) -> list[str]:
    violations: list[str] = []
    if not profile_path.is_file():
        violations.append(f"store profile missing: {profile_path}")
        return violations
    profile = json.loads(profile_path.read_text(encoding="utf-8"))
    bundled = profile.get("bundled", [])
    if not isinstance(bundled, list):
        violations.append("store.json 'bundled' must be a list")
        return violations
    for pid in bundled:
        if pid in FORBIDDEN_STORE_PLUGIN_IDS:
            violations.append(f"forbidden plugin '{pid}' listed in store profile")
        manifest_path = plugins_dir / pid / "manifest.json"
        if not manifest_path.is_file():
            violations.append(f"manifest missing for bundled plugin '{pid}': {manifest_path}")
            continue
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        platforms = manifest.get("supported_platforms") or []
        if not manifest.get("store_bundled", False) and "store_bundled" not in platforms:
            violations.append(f"plugin '{pid}' does not declare store_bundled in manifest.json")
    return violations


def scan_binary(binary_path: Path) -> list[str]:
    violations: list[str] = []
    if not binary_path.is_file():
        violations.append(f"binary not found: {binary_path}")
        return violations
    raw = binary_path.read_bytes()
    for pat in FORBIDDEN_DIST_PATTERNS:
        if pat.encode("utf-8") in raw:
            violations.append(f"forbidden symbol/string '{pat}' found in binary {binary_path}")
    return violations


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify store-channel compliance")
    parser.add_argument("--dist", type=Path, help="Path to built store frontend dist/ directory")
    parser.add_argument("--store-profile", type=Path, help="Path to kuku-plugins/profiles/store.json")
    parser.add_argument("--plugins-dir", type=Path, help="Path to kuku-plugins/plugins/")
    parser.add_argument("--binary", type=Path, help="Optional path to compiled store binary")
    args = parser.parse_args()

    violations: list[str] = []
    if args.dist:
        violations.extend(scan_dist(args.dist))
    if args.store_profile and args.plugins_dir:
        violations.extend(scan_store_profile(args.store_profile, args.plugins_dir))
    if args.binary:
        violations.extend(scan_binary(args.binary))

    if violations:
        print("FAIL: store compliance violations detected:", file=sys.stderr)
        for v in violations:
            print(f"  - {v}", file=sys.stderr)
        return 1

    print("PASS (0 store compliance violations)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
