#!/bin/bash
set -eu
exec /usr/bin/python3 -I -B - "$@" <<'PY'
import argparse
import ctypes
import os
import plistlib
import re
import stat
import subprocess
import sys
import tempfile
from pathlib import Path
from xml.parsers.expat import ExpatError

APP_NAME = "SAIRN.app"
BUNDLE_ID = "com.agentofreef.sairn"
LEGACY_ID = "com.agentofreef.sairn.nsh"
EXECUTABLE = "sairn-desktop"
RENAME_SWAP, RENAME_EXCL = 0x00000002, 0x00000004


def require(condition, message):
    if not condition:
        raise ValueError(message)


def absolute(value):
    path = Path(value)
    require(path.is_absolute() and str(path) == value and not value.startswith("//")
            and ".." not in path.parts and value.isprintable(), "use an absolute normalized path")
    require(path.parent.resolve(strict=True) == path.parent, f"use the real parent path: {path.parent}")
    return path


def owned(path, kind):
    entry = path.lstat()
    require(kind(entry.st_mode) and entry.st_uid == os.geteuid() and not entry.st_mode & 0o022,
            f"unsafe or unowned path: {path}")
    return entry


def bundle_info(app):
    owned(app, stat.S_ISDIR)
    owned(app / "Contents", stat.S_ISDIR)
    plist = app / "Contents" / "Info.plist"
    owned(plist, stat.S_ISREG)
    with plist.open("rb") as stream:
        info = plistlib.load(stream)
    require(isinstance(info, dict) and info.get("CFBundlePackageType") == "APPL", f"not an app bundle: {app}")
    return info


def validate(app, version):
    info = bundle_info(app)
    require(info.get("CFBundleIdentifier") == BUNDLE_ID and info.get("CFBundleExecutable") == EXECUTABLE,
            f"not a SAIRN Tauri bundle: {app}")
    require(info.get("CFBundleShortVersionString") == version, f"bundle version does not match {version}: {app}")
    binary_dir = app / "Contents" / "MacOS"
    owned(binary_dir, stat.S_ISDIR)
    require(owned(binary_dir / EXECUTABLE, stat.S_ISREG).st_mode & stat.S_IXUSR, f"not executable: {app}")
    subprocess.run(["/usr/bin/codesign", "--verify", "--deep", "--strict", str(app)], check=True)


def publish(staged, destination, replace):
    rename = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True).renamex_np
    rename.argtypes = (ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint)
    rename.restype = ctypes.c_int
    if rename(os.fsencode(staged), os.fsencode(destination), RENAME_SWAP if replace else RENAME_EXCL) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), str(destination))


def main():
    parser = argparse.ArgumentParser(prog="install-tauri-macos.sh", allow_abbrev=False,
                                     description="Install a reviewed local SAIRN Tauri bundle only.",
                                     epilog="Quit SAIRN before replacing it. To roll back, install a separately saved "
                                            "Tauri bundle at its exact version. This never launches SAIRN or manages the Runtime.")
    parser.add_argument("--app", required=True)
    parser.add_argument("--destination", required=True)
    parser.add_argument("--version", required=True)
    consent = parser.add_mutually_exclusive_group(required=True)
    consent.add_argument("--dry-run", action="store_true")
    consent.add_argument("--yes", action="store_true")
    args = parser.parse_args()
    require(sys.platform == "darwin" and os.geteuid() != 0, "run as the owning macOS user, without sudo")
    require(re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", args.version),
            "expected a stable MAJOR.MINOR.PATCH version")
    app, destination = absolute(args.app), absolute(args.destination)
    require(app.name == destination.name == APP_NAME, f"source and destination must be named {APP_NAME}")
    validate(app, args.version)
    owned(destination.parent, stat.S_ISDIR)
    previous = owned(destination, stat.S_ISDIR) if os.path.lexists(destination) else None
    require(not any(app.samefile(parent) for parent in destination.parents)
            and (previous is None or not any(destination.samefile(path) for path in (app, *app.parents))),
            "source and destination must be separate bundles")
    if previous is not None:
        require(bundle_info(destination).get("CFBundleIdentifier") in (BUNDLE_ID, LEGACY_ID),
                f"refusing to replace an unrelated bundle: {destination}")
    if args.dry_run:
        print(f"Dry run: verified SAIRN Tauri {args.version}; would install at {destination}")
        return

    with tempfile.TemporaryDirectory(prefix=".sairn-install-", dir=destination.parent) as directory:
        staged = Path(directory) / APP_NAME
        subprocess.run(["/usr/bin/ditto", str(app), str(staged)], check=True)
        validate(staged, args.version)
        if previous is not None:
            require(os.path.samestat(previous, owned(destination, stat.S_ISDIR)), "destination changed while staging")
        publish(staged, destination, previous is not None)
        print(f"Installed SAIRN Tauri {args.version} at {destination}; Runtime unchanged", flush=True)


try:
    main()
except (OSError, ValueError, ExpatError, plistlib.InvalidFileException, subprocess.SubprocessError) as error:
    sys.exit(f"SAIRN Tauri install error: {error}")
PY
