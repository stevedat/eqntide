#!/usr/bin/env python3
"""Validate workspace/tag versions and the complete native release asset set."""

import argparse
import hashlib
import os
from pathlib import Path
import re

import package_native

CHECKSUM_LINE_RE = re.compile(r"([0-9a-f]{64})  ([^\s/\\]+)")


def validate_tag(tag, version):
    """Return the release label only for a matching stable or SemVer prerelease tag."""
    match = re.fullmatch(r"v(\d+\.\d+\.\d+)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?", tag)
    if match is None or match[1] != version:
        raise ValueError(f"Release tag {tag!r} must match v{version} or v{version}-<prerelease>.")
    identifiers = version.split(".") + (match[2].split(".") if match[2] else [])
    if any(part.isdigit() and len(part) > 1 and part.startswith("0") for part in identifiers):
        raise ValueError(f"Release tag {tag!r} has a numeric identifier with a leading zero.")
    return tag[1:]


def expected_assets(root, release):
    """Return the deterministic list of expected Linux, Windows, and macOS release asset paths."""
    linux = root / "linux" / release
    windows = root / "windows" / release
    macos = root / "macos" / release
    assets = [linux / f"eqntide-{release}-linux-x64.{suffix}" for suffix in ("tar.gz", "deb", "rpm")]
    assets.append(windows / f"eqntide-{release}-windows-x64-setup.exe")
    for arch in ("arm64", "x64"):
        for suffix in ("dmg", "tar.gz"):
            assets.append(macos / f"eqntide-{release}-macos-{arch}.{suffix}")
    return sorted(assets, key=lambda path: path.name)


def sha256_file(path):
    """Compute lowercase hexadecimal SHA-256 digest of `path`."""
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while True:
            chunk = handle.read(65536)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def validate_assets(root, release):
    """Require each expected Windows/Linux release file to exist and contain data."""
    expected = expected_assets(root, release)
    missing = [str(path) for path in expected if not path.is_file() or path.stat().st_size == 0]
    if missing:
        raise ValueError("Missing or empty release assets: " + ", ".join(missing))


def write_checksums(root, release):
    """Generate deterministic `SHA256SUMS.txt` under `root` for all native release assets."""
    validate_assets(root, release)
    lines = [f"{sha256_file(path)}  {path.name}\n" for path in expected_assets(root, release)]
    manifest = root / "SHA256SUMS.txt"
    manifest.write_text("".join(lines), encoding="utf-8")
    return manifest


def validate_checksums(root, release):
    """Validate `SHA256SUMS.txt` presence, GNU format, completeness, and SHA-256 digests."""
    manifest = root / "SHA256SUMS.txt"
    if not manifest.is_file() or manifest.stat().st_size == 0:
        raise ValueError(f"Missing or empty checksum manifest: {manifest}")
    assets = {path.name: path for path in expected_assets(root, release)}
    recorded = {}
    for line_num, raw_line in enumerate(manifest.read_text(encoding="utf-8").splitlines(), start=1):
        match = CHECKSUM_LINE_RE.fullmatch(raw_line)
        if match is None:
            raise ValueError(f"Malformed checksum line {line_num} in {manifest}: {raw_line!r}")
        digest, name = match.group(1), match.group(2)
        if name in recorded:
            raise ValueError(f"Duplicate checksum entry for {name!r} in {manifest}")
        recorded[name] = digest
    if set(recorded.keys()) != set(assets.keys()):
        missing = sorted(set(assets.keys()) - set(recorded.keys()))
        extra = sorted(set(recorded.keys()) - set(assets.keys()))
        raise ValueError(
            f"Checksum manifest asset mismatch in {manifest} (missing={missing}, extra={extra})"
        )
    for name, path in sorted(assets.items()):
        actual = sha256_file(path)
        if recorded[name] != actual:
            raise ValueError(
                f"SHA-256 mismatch for {name}: manifest={recorded[name]}, actual={actual}"
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", type=Path, help="Validate downloaded release assets under this directory")
    parser.add_argument("--write-checksums", type=Path, help="Write SHA256SUMS.txt for release assets under this directory")
    args = parser.parse_args()
    package_native.validate_versions(package_native.VERSION)
    ref = os.environ.get("GITHUB_REF", "")
    if ref.startswith("refs/tags/"):
        tag = ref.removeprefix("refs/tags/")
        release = validate_tag(tag, package_native.VERSION)
        resolved = package_native.resolve_release_version()
        if resolved != release:
            raise ValueError(f"Packaging label {resolved!r} does not match tag label {release!r}.")
        if args.write_checksums is not None:
            write_checksums(args.write_checksums, release)
        if args.artifacts is not None:
            validate_assets(args.artifacts, release)
            validate_checksums(args.artifacts, release)
        print(f"Validated release {tag} ({'prerelease' if '-' in tag else 'stable'}).")
    elif args.artifacts is not None or args.write_checksums is not None:
        parser.error("--artifacts and --write-checksums require a release tag in GITHUB_REF")
    else:
        print(f"Validated workspace version {package_native.VERSION} (non-tag build).")


if __name__ == "__main__":
    main()
