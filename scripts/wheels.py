#!/usr/bin/env python3
"""Repackage dist's release archives as PyPI wheels.

Usage: python3 -I scripts/wheels.py <archives-dir> <out-dir>

Each wheel carries the exact binary from one dist archive under
valency-<version>.data/scripts/, so pip, uv and pipx put `valency` on PATH.
Standard library only.
"""

import base64
import hashlib
import io
import json
import re
import sys
import tarfile
import tomllib
import zipfile
from pathlib import Path

NAME = "valency"
CARGO = tomllib.loads((Path(__file__).resolve().parent.parent / "Cargo.toml").read_text())["package"]
# 1980-01-01, the earliest time a zip entry can hold, keeps wheels reproducible.
ZIP_TIME = (1980, 1, 1, 0, 0, 0)

# dist target -> wheel platform tag. The Linux binaries are static musl, so they
# run on glibc and musl alike. macOS minimums are the Rust targets' defaults.
TARGETS = {
    "x86_64-unknown-linux-musl": "manylinux_2_17_x86_64.manylinux2014_x86_64.musllinux_1_1_x86_64",
    "aarch64-unknown-linux-musl": "manylinux_2_17_aarch64.manylinux2014_aarch64.musllinux_1_1_aarch64",
    "x86_64-apple-darwin": "macosx_10_12_x86_64",
    "aarch64-apple-darwin": "macosx_11_0_arm64",
    "x86_64-pc-windows-msvc": "win_amd64",
}


def pep440(semver):
    m = re.fullmatch(r"(\d+\.\d+\.\d+)(?:-(alpha|beta|rc)\.(\d+))?", semver)
    if not m:
        sys.exit(f"wheels.py: cannot convert version {semver!r} to PEP 440")
    release, pre, n = m.groups()
    if not pre:
        return release
    return release + {"alpha": "a", "beta": "b", "rc": "rc"}[pre] + str(int(n))


def app_version(archives):
    versions = set()
    for path in archives.rglob("*dist-manifest.json"):
        for release in json.loads(path.read_text()).get("releases", []):
            if release.get("app_name") == NAME:
                versions.add(release["app_version"])
    if len(versions) != 1:
        sys.exit(f"wheels.py: expected one {NAME} version in dist manifests, found {sorted(versions)}")
    return versions.pop()


def read_archive(path, windows):
    """Return (binary, license, readme) bytes from a dist archive."""
    files = {}
    if windows:
        with zipfile.ZipFile(path) as z:
            for info in z.infolist():
                files[info.filename.rsplit("/", 1)[-1]] = z.read(info)
    else:
        with tarfile.open(path, "r:xz") as t:
            for member in t.getmembers():
                if member.isfile():
                    files[member.name.rsplit("/", 1)[-1]] = t.extractfile(member).read()
    binary = NAME + (".exe" if windows else "")
    missing = [f for f in (binary, "LICENSE", "README.md") if f not in files]
    if missing:
        sys.exit(f"wheels.py: {path.name} has no {', '.join(missing)}")
    return files[binary], files["LICENSE"], files["README.md"]


def metadata(version, readme):
    # Core metadata is UTF-8. The email module would encode the README body as ASCII.
    readme.decode("utf-8")
    fields = [
        ("Metadata-Version", "2.4"),
        ("Name", NAME),
        ("Version", version),
        ("Summary", CARGO["description"]),
        ("License-Expression", CARGO["license"]),
        ("License-File", "LICENSE"),
        ("Project-URL", f"Repository, {CARGO['repository']}"),
        ("Project-URL", f"Documentation, {CARGO['repository']}#readme"),
        ("Description-Content-Type", "text/markdown"),
    ]
    header = "".join(f"{key}: {value}\n" for key, value in fields)
    return (header + "\n").encode("utf-8") + readme


def wheel_file(tag):
    lines = ["Wheel-Version: 1.0", "Generator: valency scripts/wheels.py", "Root-Is-Purelib: false"]
    lines += [f"Tag: py3-none-{t}" for t in tag.split(".")]
    return ("\n".join(lines) + "\n").encode()


def digest(data):
    raw = hashlib.sha256(data).digest()
    return "sha256=" + base64.urlsafe_b64encode(raw).rstrip(b"=").decode()


def write_wheel(out, version, tag, binary, binary_name, license_text, readme):
    dist_info = f"{NAME}-{version}.dist-info"
    entries = [
        (f"{NAME}-{version}.data/scripts/{binary_name}", binary, 0o755),
        (f"{dist_info}/licenses/LICENSE", license_text, 0o644),
        (f"{dist_info}/METADATA", metadata(version, readme), 0o644),
        (f"{dist_info}/WHEEL", wheel_file(tag), 0o644),
    ]
    record = io.StringIO()
    for name, data, _ in entries:
        record.write(f"{name},{digest(data)},{len(data)}\n")
    record.write(f"{dist_info}/RECORD,,\n")
    entries.append((f"{dist_info}/RECORD", record.getvalue().encode(), 0o644))

    path = out / f"{NAME}-{version}-py3-none-{tag}.whl"
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, data, mode in entries:
            info = zipfile.ZipInfo(name, ZIP_TIME)
            info.external_attr = (0o100000 | mode) << 16
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, data)
    return path


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: python3 -I scripts/wheels.py <archives-dir> <out-dir>")
    archives, out = Path(sys.argv[1]), Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)
    version = pep440(app_version(archives))
    for target, tag in TARGETS.items():
        windows = target.endswith("windows-msvc")
        archive_name = f"{NAME}-{target}.{'zip' if windows else 'tar.xz'}"
        found = list(archives.rglob(archive_name))
        if len(found) != 1:
            sys.exit(f"wheels.py: expected one {archive_name} under {archives}, found {len(found)}")
        binary, license_text, readme = read_archive(found[0], windows)
        name = NAME + (".exe" if windows else "")
        print(write_wheel(out, version, tag, binary, name, license_text, readme))


if __name__ == "__main__":
    main()
