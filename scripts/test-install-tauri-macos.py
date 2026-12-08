import os
import plistlib
import shutil
import subprocess
import tempfile
from pathlib import Path

INSTALLER = Path(__file__).resolve().with_name("install-tauri-macos.sh")
BUNDLE_ID = "com.agentofreef.sairn"


def bundle(parent, name, identifier, version):
    app = parent / name / "SAIRN.app"
    contents = app / "Contents"
    (contents / "MacOS").mkdir(parents=True)
    shutil.copy("/usr/bin/true", contents / "MacOS" / "sairn-desktop")
    (contents / "Info.plist").write_bytes(plistlib.dumps({
        "CFBundlePackageType": "APPL",
        "CFBundleExecutable": "sairn-desktop",
        "CFBundleIdentifier": identifier,
        "CFBundleShortVersionString": version,
    }))
    (contents / "Resources").mkdir()
    (contents / "Resources" / version).write_text(version)
    subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", app], check=True)
    return app


def install(app, destination, version, *, mode="--yes", refusal=None):
    result = subprocess.run([INSTALLER, "--app", app, "--destination", destination, "--version", version, mode],
                            capture_output=True, text=True)
    if refusal is None:
        assert result.returncode == 0, result.stderr
    else:
        assert result.returncode != 0 and refusal in result.stderr, (result.stdout, result.stderr)


def installed(destination, version, absent):
    resources = destination / "Contents" / "Resources"
    assert (resources / version).is_file() and not (resources / absent).exists()


with tempfile.TemporaryDirectory(prefix="sairn-tauri-fixture-") as directory:
    root = Path(directory).resolve()
    legacy = bundle(root, "legacy", BUNDLE_ID + ".nsh", "0.1.74")
    saved = bundle(root, "saved", BUNDLE_ID, "0.1.75")
    update = bundle(root, "update", BUNDLE_ID, "0.1.76")
    other = bundle(root, "unrelated", "com.example.unrelated", "0.1.76")
    fresh = root / "fresh" / "SAIRN.app"
    fresh.parent.mkdir()
    destination = root / "existing" / "SAIRN.app"
    destination.parent.mkdir()

    install(saved, fresh, "0.1.75", mode="--dry-run")
    assert not fresh.exists() and not list(fresh.parent.iterdir())
    install(legacy, fresh, "0.1.74", refusal="not a SAIRN Tauri bundle")
    install(saved, fresh, "0.1.76", refusal="bundle version does not match")
    install(saved, other, "0.1.75", refusal="refusing to replace an unrelated bundle")
    install(saved, saved, "0.1.75", refusal="source and destination must be separate")
    case_alias = root / "SAVED" / "SAIRN.app"
    if case_alias.exists():
        install(saved, case_alias, "0.1.75", refusal="source and destination must be separate")
    nested = saved / "Contents" / "SAIRN.app"
    install(saved, nested, "0.1.75", refusal="source and destination must be separate")
    fresh.symlink_to(legacy)
    install(saved, fresh, "0.1.75", refusal="unsafe or unowned path")
    assert fresh.is_symlink()
    fresh.unlink()

    install(saved, fresh, "0.1.75")
    installed(fresh, "0.1.75", "0.1.74")
    subprocess.run(["/usr/bin/ditto", legacy, destination], check=True)
    install(update, destination, "0.1.76")
    installed(destination, "0.1.76", "0.1.74")
    install(saved, destination, "0.1.75")
    installed(destination, "0.1.75", "0.1.76")

    (update / "Contents" / "Resources" / "0.1.76").write_text("tampered")
    install(update, destination, "0.1.76", refusal="/usr/bin/codesign")
    installed(destination, "0.1.75", "0.1.76")
    assert not list(root.glob("*/.sairn-install-*"))
    assert not os.path.lexists(INSTALLER.with_name("activate-nsh-macos.sh"))
    print("SAIRN Tauri installer fixture passed")
