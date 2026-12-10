#!/bin/bash
set -eu
umask 077
unset DEVELOPER_DIR

if [[ ${1:-} = --help || ${1:-} = -h ]]; then
    /bin/cat <<'HELP'
Usage: bash install-macos.sh (--yes | --verify) [--release-only] [--desktop-only]
       [--source-dir CHECKOUT --source-revision REVIEWED_COMMIT] [--add-to-path]
       bash install-macos.sh --update

macOS 14+, native Apple Silicon or Intel, as the GUI user (not sudo).
--yes installs absent components, starts only a fresh Runtime, and opens Desktop.
--verify checks an existing pinned release without activating or launching it.
--update checks GitHub Latest and upgrades a verified per-user installation on request.
--release-only requires a verified release and never compiles Jcode or the suite.
--desktop-only leaves Runtime, Jcode and shell profiles untouched.
--add-to-path also approves adding ~/.local/bin to the login shell's profile.
Runtime state: ~/Library/Application Support/agent-social/runtime
Desktop: ~/Applications/SAIRN.app. CLI/Jcode: ~/.local/bin.
The bundled pins select the approved release first. Without --release-only,
--yes can try reviewed source: the pinned public tag or an exact reviewed
commit from a standalone checkout. --verify never builds.
Repeat source setup reuses only a verified, owner-private build for that pin.
All setup modes require the bundled jcode-release.json. Jcode is downloaded
separately from upstream. Source staging requires matching pins and the
SHA-256-approved SAIRN-only builder, even for --source-dir. Older builders
are not run; existing legacy receipts are still read for update and rollback.
Build-only usage in a disposable macOS guest:
  /bin/bash scripts/build-macos.sh /absolute/new-output [arm64|x64 [OFFICIAL_JCODE]]
HELP
    exit 0
fi
if [[ ${1:-} = --update && $# != 1 ]]; then
    printf '%s\n' 'Usage: bash install-macos.sh --update' >&2
    exit 2
fi
if [[ ${1:-} != --yes && ${1:-} != --verify && ${1:-} != --update ]]; then
    printf '%s\n' 'Start with --yes after approval, or use --update, --verify or --help.' >&2
    exit 2
fi

if [[ $(/usr/bin/uname -s) != Darwin || $(/usr/bin/id -u) = 0 ]]; then
    printf '%s\n' 'Run as the macOS GUI user, without sudo.' >&2
    exit 1
fi
os_version=$(/usr/bin/sw_vers -productVersion)
if [[ ${os_version%%.*} -lt 14 || $(/usr/sbin/sysctl -in sysctl.proc_translated) = 1 ]]; then
    printf '%s\n' 'macOS 14+ and a native shell are required (no Rosetta).' >&2
    exit 1
fi
if ! /usr/bin/xcode-select -p >/dev/null 2>&1 || ! /usr/bin/xcrun --find python3 >/dev/null 2>&1 \
    || ! /usr/bin/xcrun --find git >/dev/null 2>&1 || ! /usr/bin/xcrun --find clang >/dev/null 2>&1; then
    if [[ ( ${1:-} = --yes || ${1:-} = --update ) ]] && /usr/bin/xcode-select --install; then
        printf '%s\n' 'Apple’s Command Line Tools installer was requested. Finish its normal approval prompt and rerun.' >&2
    else
        printf '%s\n' 'Apple Command Line Tools / Xcode Python are unavailable. Install or repair them through Apple, then rerun.' >&2
    fi
    exit 1
fi

exec /usr/bin/python3 -I -B - "$0" "$@" <<'PY'
import argparse
import ctypes
import hashlib
import http.client
import json
import os
import plistlib
import pwd
import re
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import unicodedata
import zipfile
from datetime import datetime
from pathlib import Path

REPO = 'agentofreef/sairn-skill'
JCODE_REPO = '1jehuang/jcode'
RUNTIME, WORKER = 'agent-social-runtime', 'agent-social-worker'
BINARIES = ('sairn', RUNTIME, WORKER, 'jcode')
HELPER = 'activate-rust-runtime-macos.sh'
APP, BUNDLE_ID = 'SAIRN.app', 'com.agentofreef.sairn'
JCODE_COMMIT = 'bd3c2a49736bae1c603835f88a82d952dcf20bb1'
SOURCE_BUILDER_SHA256 = '872bf8d01824f3ac943affb643e25afd199e21d0c405d6a4ff359fde4216bb64'
PATCHES = {
    'jcode-v1.4.0-stdin.patch': '89c9e57b1ca327c2b203e7be1a93d63bf83d0d6feb72bcf2d0768b9c10b478a8',
    'jcode-v1.4.0-stdin-no-logs.patch': 'be298d95a6a8aa3ceaffa0786f34faa5cedcb9c25442ec51900a7b5cf18a8cc8',
}
ARCHES = {'arm64': 'arm64', 'x86_64': 'x64'}
JCODE_ASSETS = {'arm64': 'jcode-macos-aarch64.tar.gz', 'x86_64': 'jcode-macos-x86_64.tar.gz'}
JCODE_TARGETS = {**{f'macos-{arch}': JCODE_ASSETS[machine] for machine, arch in ARCHES.items()},
                 'windows-arm64': 'jcode-windows-aarch64.exe', 'windows-x64': 'jcode-windows-x86_64.exe'}
NODE = '22.22.3'
NODE_SHA = {
    'arm64': '0da7ff74ef8611328c8212f17943368713a2ad953fb7d89a8c8a0eae87c23207',
    'x64': '45830ba752fa0d892c6dcd640946669801293cac820a33591ded40ac075198ec',
}
RUSTUP = '1.28.2'
RUSTUP_SHA = {
    'arm64': '20ef5516c31b1ac2290084199ba77dbbcaa1406c45c1d978ca68558ef5964ef5',
    'x64': '9c331076f62b4d0edeae63d9d1c9442d5fe39b37b05025ec8d41c5ed35486496',
}
SYSTEM = {'PATH': '/usr/bin:/bin:/usr/sbin:/sbin', 'LC_ALL': 'C'}
UID = os.geteuid()
LOCK = ('127.0.0.1', 28041)
LABEL = 'com.agentofreef.agent-social-runtime'
VERSION = r'(?:0|[1-9][0-9]{0,19})(?:\.(?:0|[1-9][0-9]{0,19})){2}'
DIGEST = '[0-9a-f]{64}'
JCODE_VERSION = r'jcode v1\.4\.0-sairn\.1 \(([0-9a-f]{7,40})\)'
SETUP_ERRORS = (OSError, ValueError, KeyError, TypeError, AttributeError, EOFError,
                http.client.HTTPException, tarfile.TarError, zipfile.BadZipFile,
                plistlib.InvalidFileException, subprocess.TimeoutExpired)
UPDATE_RECEIPT = 'sairn-init-install.json'


class UpdateBlocked(ValueError):
    pass


class CandidateRejected(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise ValueError(message)


def matches(pattern, value):
    return isinstance(value, str) and re.fullmatch(pattern, value) is not None


def run(*argv, env=None, cwd=None, timeout=30, check=True, capture=True):
    result = subprocess.run(argv, env=SYSTEM if env is None else env, cwd=cwd, timeout=timeout,
                            stdin=subprocess.DEVNULL, capture_output=capture, text=True)
    if check:
        require(result.returncode == 0, f'{Path(argv[0]).name} failed (exit {result.returncode})')
    return result


def output(*argv, **kwargs):
    return run(*argv, **kwargs).stdout.strip()


def update_output(*argv, **kwargs):
    result = run(*argv, check=False, **kwargs)
    if result.returncode == -signal.SIGKILL or (result.returncode and re.search(
            r'operation not permitted|permission denied|gatekeeper|not authorized|not permitted to launch|'
            r'kLSNoLaunchPermissionErr|(?:Code=|error )-(?:10826|128|54)\b',
            result.stderr, re.I)):
        raise UpdateBlocked(f'macOS denied or stopped {Path(argv[0]).name}; no policy bypass')
    require(result.returncode == 0, f'{Path(argv[0]).name} failed (exit {result.returncode})')
    return result.stdout.strip()


def digest(path):
    checksum = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            checksum.update(block)
    return checksum.hexdigest()


def check_digest(path, expected):
    require(matches(DIGEST, expected) and digest(path) == expected, f'SHA-256 mismatch: {path.name}')


def download(url, dest, *, max_bytes=None):
    limit = ('--max-filesize', str(max_bytes)) if max_bytes is not None else ()
    response = run('/usr/bin/curl', '-q', '--fail', '--silent', '--show-error', '--location', '--max-redirs', '4',
                   '--proto', '=https', '--proto-redir', '=https', '--connect-timeout', '15', '--max-time', '600',
                   *limit, '--output', dest, '--', url, timeout=610, check=False)
    require(response.returncode == 0, f'download failed for {url}: {response.stderr.strip()}')


def release_target(pins, arch, kinds=('runtime', 'desktop')):
    version, tag, team = pins['version'], pins['tag'], pins.get('team_id')
    require(matches(VERSION, version) and matches(r'[A-Za-z0-9][A-Za-z0-9._-]*', tag),
            'incomplete macOS release version or tag pin')
    require(team is None or matches(r'[A-Z0-9]{10}', team), 'invalid macOS release publisher pin')
    target = pins['targets'][arch]
    require(isinstance(target, dict), 'missing native macOS asset pins')
    if 'runtime' in kinds:
        require(matches(DIGEST, target.get('jcode_sha256')), 'missing native macOS Jcode pin')
    for kind in kinds:
        suffix = '.tar.gz' if kind == 'runtime' else '.zip'
        asset = target[kind]
        name = asset.get('name')
        require(matches(r'[A-Za-z0-9][A-Za-z0-9._-]*', name) and name.endswith(suffix)
                and asset.get('url') == f'https://github.com/{REPO}/releases/download/{tag}/{name}'
                and matches(DIGEST, asset.get('sha256')), f'invalid macOS {kind} asset pin')
    return target


def check_public_release(published, tag):
    require(published.get('tag_name') == tag and published.get('draft') is False
            and published.get('prerelease') is False and isinstance(published.get('published_at'), str)
            and published['published_at'], 'the pinned GitHub release is not public and stable')


def check_release_asset(published, name, url, checksum, kind):
    assets = [asset for asset in published['assets'] if asset.get('name') == name]
    require(len(assets) == 1 and assets[0].get('state') == 'uploaded'
            and assets[0].get('browser_download_url') == url
            and matches(rf'sha256:{DIGEST}', assets[0].get('digest'))
            and (checksum is None or assets[0]['digest'] == f'sha256:{checksum}'),
            f'GitHub {kind} asset does not match the pin')
    return assets[0]


def check_release(published, tag, target, kinds=('runtime', 'desktop')):
    check_public_release(published, tag)
    for kind in kinds:
        pin = target[kind]
        check_release_asset(published, pin['name'], pin['url'], pin['sha256'], kind)


def latest_release():
    response = run('/usr/bin/curl', '-q', '--silent', '--show-error', '--proto', '=https', '--connect-timeout', '15',
                   '--max-time', '30', '--max-filesize', '2097152', '--header', 'Accept: application/vnd.github+json',
                   '--write-out', '\n%{http_code}', '--', f'https://api.github.com/repos/{REPO}/releases/latest',
                   timeout=35, check=False)
    require(response.returncode == 0, f'could not check GitHub Latest (curl exit {response.returncode})')
    payload, _, status = response.stdout.rpartition('\n')
    if status == '404':
        return None
    require(status == '200', f'could not check GitHub Latest (HTTP {status if matches("[0-9]{3}", status) else "unknown"})')
    try:
        published = json.loads(payload)
    except ValueError as error:
        raise ValueError('GitHub Latest did not return valid release metadata') from error
    require(isinstance(published, dict) and matches(rf'runtime-v{VERSION}', published.get('tag_name')),
            'GitHub Latest does not identify a stable Agent Kit runtime')
    check_public_release(published, published['tag_name'])
    try:
        datetime.strptime(published['published_at'], '%Y-%m-%dT%H:%M:%SZ')
    except ValueError as error:
        raise ValueError('GitHub Latest returned an invalid publication time') from error
    require(isinstance(published.get('assets'), list) and all(isinstance(asset, dict) for asset in published['assets']),
            'GitHub Latest returned an invalid asset list')
    return published


def latest_macos_pins(published, stage, machine, upstream, team):
    tag = published['tag_name']
    version = tag[len('runtime-v'):]
    arch = ARCHES[machine]

    def native_asset(kind, name):
        url = f'https://github.com/{REPO}/releases/download/{tag}/{name}'
        asset = check_release_asset(published, name, url, None, kind)
        return dict(name=name, url=url, sha256=asset['digest'][len('sha256:'):]), asset.get('size')

    runtime, _ = native_asset('Runtime', f'sairn-runtime-macos-{arch}.tar.gz')
    desktop, _ = native_asset('Desktop', f'sairn-desktop-macos-{arch}.zip')
    name = 'sairn-release.json'
    if any(asset.get('name') == name for asset in published['assets']):
        pin, size = native_asset('release manifest', name)
        require(type(size) is int and 0 < size <= 65536, 'invalid release manifest size')
        manifest = stage / name
        download(pin['url'], manifest, max_bytes=65536)
        require(entry(manifest, stat.S_ISREG).st_size == size, 'release manifest size mismatch')
        with manifest.open('rb') as stream:
            content = stream.read(size + 1)
        require(len(content) == size and hashlib.sha256(content).hexdigest() == pin['sha256'], f'SHA-256 mismatch: {name}')
        contract = json.loads(content.decode('utf-8'))
        require(isinstance(contract, dict) and contract.get('version') == version, 'release manifest version mismatch')
        publisher = contract.get('macos_team_id')
        require(publisher is None or matches('[A-Z0-9]{10}', publisher), 'invalid release manifest macOS publisher pin')
        require(not (team and publisher) or publisher == team, 'release manifest conflicts with the configured macOS publisher pin')
        team = team or publisher
    return dict(tag=tag, version=version, team_id=team,
                targets={arch: dict(runtime=runtime, desktop=desktop, jcode_sha256=upstream['binary_sha256'])})


def jcode_target(manifest, target):
    tag, pin = manifest['tag'], manifest['targets'][target]
    require(matches(rf'v{VERSION}', tag) and isinstance(pin, dict) and set(pin) == {'name', 'sha256', 'binary_sha256'}
            and pin['name'] == JCODE_TARGETS[target] and matches(DIGEST, pin['sha256'])
            and matches(DIGEST, pin['binary_sha256'])
            and (not target.startswith('windows-') or pin['binary_sha256'] == pin['sha256']),
            f'invalid upstream Jcode release pin for {target}')
    return dict(tag=tag, **pin)


def read_jcode_manifest(path):
    def unique_object(pairs):
        values = dict(pairs)
        require(len(values) == len(pairs), 'duplicate keys')
        return values

    try:
        info = path.lstat()
        require(stat.S_ISREG(info.st_mode) and info.st_size <= 16384, 'not a regular, bounded file')
        manifest = json.loads(path.read_text(encoding='utf-8'), object_pairs_hook=unique_object)
        require(isinstance(manifest, dict) and set(manifest) == {'tag', 'targets'} and isinstance(manifest['targets'], dict)
                and set(manifest['targets']) == set(JCODE_TARGETS), 'expected exactly the four native target pins')
        for target in JCODE_TARGETS:
            jcode_target(manifest, target)
    except FileNotFoundError as error:
        raise ValueError('missing required jcode-release.json') from error
    except (OSError, ValueError, RecursionError) as error:
        raise ValueError(f'invalid jcode-release.json: {error}') from error
    return manifest


def official_jcode_pin(manifest, machine):
    return jcode_target(manifest, f'macos-{ARCHES[machine]}')


def official_jcode_identity(pin):
    return {'tag': pin['tag'], 'sha256': pin['binary_sha256']}


def validate_jcode_identity(pin, checksum=None):
    require(isinstance(pin, dict) and set(pin) == {'tag', 'sha256'}
            and matches(rf'v{VERSION}', pin['tag']) and matches(DIGEST, pin['sha256'])
            and (checksum is None or pin['sha256'] == checksum), 'invalid upstream Jcode identity')
    return pin


def runtime_jcode_identity(runtime):
    metadata = runtime / 'release.json'
    if entry(metadata, stat.S_ISREG, optional=True) is None:
        return None
    manifest = json.loads(metadata.read_text())
    if 'jcode_tag' not in manifest and 'jcode_sha256' not in manifest:
        return None
    return validate_jcode_identity({'tag': manifest.get('jcode_tag'), 'sha256': manifest.get('jcode_sha256')})


def check_runtime_manifest(manifest, version, arch, official):
    expected = dict(version=version, arch=arch, jcode_tag=official['tag'], jcode_sha256=official['sha256'])
    require(manifest == expected, 'Runtime manifest does not match the pins')


def stage_official_jcode(pin, stage, machine):
    listing = stage / 'jcode-release-api.json'
    tag, name = pin['tag'], pin['name']
    url = f'https://github.com/{JCODE_REPO}/releases/download/{tag}/{name}'
    download(f'https://api.github.com/repos/{JCODE_REPO}/releases/tags/{tag}', listing)
    published = json.loads(listing.read_text())
    check_public_release(published, tag)
    check_release_asset(published, name, url, pin['sha256'], 'Jcode')
    archive = stage / name
    download(url, archive)
    check_digest(archive, pin['sha256'])
    quarantine(archive)
    downloaded = quarantine_flags(archive)
    binary = stage / 'upstream-jcode'
    with tarfile.open(archive, 'r:gz') as package:
        members = iter(package)
        item = next(members, None)
        require(item is not None and item.name == name.removesuffix('.tar.gz') and item.type == tarfile.REGTYPE
                and item.offset == 0 and not item.issparse() and not item.pax_headers and next(members, None) is None,
                'unexpected or linked entry in the upstream Jcode archive')
        with package.extractfile(item) as source, binary.open('xb') as destination:
            shutil.copyfileobj(source, destination)
    check_digest(binary, pin['binary_sha256'])
    binary.chmod(0o700)
    run('/usr/bin/xattr', '-wx', 'com.apple.quarantine', downloaded.hex(), binary)
    require(quarantine_flags(binary) == downloaded, 'upstream Jcode quarantine changed during extraction')
    native(binary, machine)
    signature(binary, None)
    return binary


def copy_official_jcode(binary, runtime, official):
    downloaded = quarantine_flags(binary)
    copied = runtime / 'jcode'
    copy_new(binary, copied)
    check_digest(copied, official['sha256'])
    require(quarantine_flags(copied) == downloaded, 'staged Jcode quarantine differs from the download')


def unpack_runtime(archive, directory, version, arch, official):
    binaries = BINARIES[:-1]
    payload = set(binaries) | {HELPER, 'JCODE-LICENSE.txt', 'release.json', 'SHA256SUMS.txt'}
    directory.mkdir()
    with tarfile.open(archive, 'r:gz') as package:
        seen = set()
        for entry in package:
            if entry.name == '.' and entry.isdir():
                continue
            name = entry.name.removeprefix('./')
            require(name in payload and name not in seen and entry.isfile() and not entry.issparse(),
                    'unexpected or linked entry in the Runtime archive')
            seen.add(name)
            with package.extractfile(entry) as source, (directory / name).open('xb') as dest:
                shutil.copyfileobj(source, dest)
            if name in binaries:
                (directory / name).chmod(0o700)
    require(seen == payload, 'incomplete Runtime archive')
    check_runtime_manifest(json.loads((directory / 'release.json').read_text()), version, arch, official)
    verified = set()
    for line in (directory / 'SHA256SUMS.txt').read_text().splitlines():
        checksum = re.fullmatch(rf'({DIGEST}) [ *]([A-Za-z0-9._-]+)', line)
        require(checksum and checksum[2] in payload - {'SHA256SUMS.txt'} - verified, 'unexpected Runtime checksum entry')
        check_digest(directory / checksum[2], checksum[1])
        verified.add(checksum[2])
    require(verified == payload - {'SHA256SUMS.txt'}, 'incomplete Runtime checksums')


def unpack_desktop(archive, directory):
    with zipfile.ZipFile(archive) as package:
        paths, leaves, parents = {}, {}, set()
        for entry in package.infolist():
            raw = entry.orig_filename
            parts = tuple(raw.rstrip('/').split('/'))
            mode = stat.S_IFMT(entry.external_attr >> 16)
            require(raw == entry.filename == '/'.join(parts) + ('/' if entry.is_dir() else '')
                    and parts[0] == APP and (len(parts) > 1 or entry.is_dir())
                    and all(part.isprintable() and part not in ('', '.', '..') and '\\' not in part for part in parts)
                    and mode in (0, stat.S_IFDIR if entry.is_dir() else stat.S_IFREG), 'unexpected or linked entry in the Desktop archive')
            for length in range(1, len(parts) + 1):
                prefix = parts[:length]
                key = tuple(unicodedata.normalize('NFD', part.casefold()) for part in prefix)
                require(paths.setdefault(key, prefix) == prefix, 'aliased Desktop archive path')
                if length < len(parts):
                    require(leaves.get(key) is not False, 'a Desktop archive file is used as a parent')
                    parents.add(key)
            require(key not in leaves and (entry.is_dir() or key not in parents),
                    'duplicate or conflicting Desktop archive path')
            leaves[key] = entry.is_dir()
        require((APP, 'Contents', 'Info.plist') in paths.values(), 'missing Desktop bundle')
    directory.mkdir()
    run('/usr/bin/ditto', '-x', '-k', '--qtn', archive, directory)
    require(list(directory.iterdir()) == [directory / APP], 'unexpected Desktop payload')


def quarantine(path):
    if run('/usr/bin/xattr', '-p', 'com.apple.quarantine', path, check=False).returncode:
        run('/usr/bin/xattr', '-w', 'com.apple.quarantine', f'0081;{int(time.time()):x};SAIRN Init;', path)


def stage_release(pins, stage, machine, desktop_only, *, upstream, published=None):
    kinds = ('desktop',) if desktop_only else ('runtime', 'desktop')
    target = release_target(pins, ARCHES[machine], kinds)
    official = None if desktop_only else official_jcode_identity(upstream)
    if official is not None:
        require(target['jcode_sha256'] == official['sha256'], 'Runtime Jcode SHA-256 does not match the upstream executable pin')
    if published is None:
        listing = stage / 'github-release.json'
        download(f'https://api.github.com/repos/{REPO}/releases/tags/{pins["tag"]}', listing)
        published = json.loads(listing.read_text())
    check_release(published, pins['tag'], target, kinds)
    for kind in kinds:
        pin = target[kind]
        archive = stage / pin['name']
        download(pin['url'], archive)
        check_digest(archive, pin['sha256'])
        if kind == 'runtime':
            unpack_runtime(archive, stage / 'runtime', pins['version'], ARCHES[machine], official)
            for name in BINARIES[:-1]:
                quarantine(stage / 'runtime' / name)
        else:
            quarantine(archive)
            unpack_desktop(archive, stage / 'desktop')
            quarantine(stage / 'desktop' / APP)
    if official is not None:
        binary = stage_official_jcode(upstream, stage, machine)
        copy_official_jcode(binary, stage / 'runtime', official)
    return pins['version'], pins.get('team_id'), stage / 'runtime', stage / 'desktop' / APP


def git_env(home):
    return dict(SYSTEM, HOME=str(home), GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null',
                GIT_TERMINAL_PROMPT='0', GIT_NO_REPLACE_OBJECTS='1', GIT_ALLOW_PROTOCOL='https:file')


def source_pin(pins, args):
    if args.source_dir:
        require(matches('[0-9a-f]{40}', args.source_revision), 'standalone source requires an exact reviewed commit SHA')
        return {'commit': args.source_revision, 'checkout': str(args.source_dir.resolve(strict=True))}
    require(pins.get('enabled') is True, 'no approved macOS release or public source tag; supply a reviewed standalone checkout and commit')
    tag, ref = pins['tag'], pins['commit']
    require(matches(r'[A-Za-z0-9][A-Za-z0-9._-]*', tag) and matches('[0-9a-f]{40}', ref), 'incomplete public source pin')
    return {'commit': ref, 'tag': tag}


def checkout_source(pin, stage):
    ref = pin['commit']
    origin = pin.get('checkout', f'https://github.com/{REPO}.git')

    require(run('/usr/bin/git', '--version', check=False).returncode == 0,
            'Apple Git is unavailable in the selected Xcode/Command Line Tools; repair them through Apple')
    require(run('/usr/bin/xcrun', '--find', 'clang', check=False).returncode == 0, 'the selected Xcode/Command Line Tools lack clang')
    env = git_env(stage)
    if 'checkout' in pin:
        require(output('/usr/bin/git', '-C', origin, 'rev-parse', '--show-toplevel', env=env) == origin,
                'source directory is not the root of a standalone checkout')
    checkout = stage / 'source'
    run('/usr/bin/git', 'init', '-q', '--template=', checkout, env=env)
    git = ('/usr/bin/git', '-C', checkout, '-c', 'credential.helper=', '-c', 'core.hooksPath=/dev/null')
    run(*git, 'fetch', '-q', '--depth=1', '--no-tags', '--no-recurse-submodules', origin,
        ref if 'checkout' in pin else f'refs/tags/{pin["tag"]}', env=env, timeout=600, capture=False)
    require(output(*git, 'rev-parse', 'FETCH_HEAD^{commit}', env=env) == ref, 'source commit does not match the reviewed pin')
    run(*git, 'checkout', '-q', '--detach', '--no-recurse-submodules', ref, env=env)
    required = ('native-cli/Cargo.lock', 'native-daemon/Cargo.lock', 'local-ipc/Cargo.lock',
                'desktop-tauri/package-lock.json', 'release-versions.json', 'scripts/build-macos.sh')
    for name in required:
        path = checkout / name
        require(path.is_file() and path.resolve() == path, f'missing standalone source file: {name}')
    print(f'Reviewed source commit: {ref}', flush=True)
    return checkout


def build_tools(stage, machine, home):
    arch = ARCHES[machine]
    host = f'{"aarch64" if arch == "arm64" else "x86_64"}-apple-darwin'
    build_home = stage / 'build-home'
    build_home.mkdir()
    cargo_home = build_home / '.cargo'
    env = dict(git_env(build_home), CARGO_HOME=str(cargo_home), RUSTUP_HOME=str(build_home / '.rustup'),
               CARGO_TERM_COLOR='never', RUSTUP_DIST_SERVER='https://static.rust-lang.org',
               RUSTUP_UPDATE_ROOT='https://static.rust-lang.org/rustup')
    search = os.environ.get('PATH', '') + os.pathsep + str(home / '.cargo/bin')
    rustup = shutil.which('rustup', path=search)
    rust = Path(rustup).parent if rustup else None
    if not (rust and (rust / 'cargo').is_file() and machine in output('/usr/bin/lipo', '-archs', rustup, check=False).split()):
        print('Bootstrapping official rustup in the build staging directory.', flush=True)
        installer = stage / 'rustup-init'
        download(f'https://static.rust-lang.org/rustup/archive/{RUSTUP}/{host}/rustup-init', installer)
        check_digest(installer, RUSTUP_SHA[arch])
        installer.chmod(0o700)
        run(installer, '-y', '--no-modify-path', '--profile', 'minimal', '--default-host', host,
            '--default-toolchain', 'none', env=env, timeout=1200, capture=False)
        rust = cargo_home / 'bin'
    node_path = shutil.which('node', path=search)
    node = Path(node_path).parent if node_path else None
    if node and (node / 'npm').is_file():
        reported = output(node_path, '-p', 'process.arch+":"+process.versions.node', check=False)
        found = re.fullmatch(rf'{arch}:([0-9]+)\.([0-9]+)\.([0-9]+)', reported)
    else:
        found = None
    if not found or tuple(map(int, found.groups())) < (22, 12, 0):
        print(f'Bootstrapping official Node.js {NODE} in the build staging directory.', flush=True)
        name = f'node-v{NODE}-darwin-{arch}'
        archive = stage / f'{name}.tar.gz'
        download(f'https://nodejs.org/dist/v{NODE}/{archive.name}', archive)
        check_digest(archive, NODE_SHA[arch])
        run('/usr/bin/tar', '-xzf', archive, '-C', stage)
        node = stage / name / 'bin'
    env['PATH'] = f'{rust}:{node}:{SYSTEM["PATH"]}'
    require(machine in output('/usr/bin/lipo', '-archs', rust / 'rustup').split()
            and output(node / 'node', '-p', 'process.arch', env=env) == arch, 'bootstrapped tools are not native')
    return env


def stage_source(pin, stage, machine, home, *, upstream, expected_version=None):
    checkout = checkout_source(pin, stage)
    builder = checkout / 'scripts/build-macos.sh'
    entry(builder, stat.S_ISREG)
    require(digest(builder) == SOURCE_BUILDER_SHA256,
            'source checkout lacks the approved SAIRN-only builder; no build attempted')
    manifest = read_jcode_manifest(checkout / 'skills/sairn-init/scripts/jcode-release.json')
    require(official_jcode_pin(manifest, machine) == upstream,
            'reviewed source uses a different upstream Jcode pin; no build attempted')
    version = json.loads((checkout / 'release-versions.json').read_text())['desktop']
    require(matches(VERSION, version), 'source checkout has no stable Desktop suite version')
    require(expected_version is None or version == expected_version, 'reviewed source version does not match the selected update version')
    artifacts = stage / 'built'
    official = official_jcode_identity(upstream)
    jcode = stage_official_jcode(upstream, stage, machine)
    verify_official_jcode(jcode, dict(SYSTEM, HOME=str(stage)), official)
    env = build_tools(stage, machine, home)
    print(f'Building SAIRN {version} against pinned upstream Jcode.', flush=True)
    run('/bin/bash', builder, artifacts, ARCHES[machine], jcode, cwd=checkout, env=env, timeout=None, capture=False)
    runtime = artifacts / 'runtime'
    entry(runtime, stat.S_ISDIR)
    check_runtime_manifest(json.loads((runtime / 'release.json').read_text()), version, ARCHES[machine], official)
    require(entry(runtime / 'jcode', stat.S_ISREG, optional=True) is None, 'reviewed builder bundled upstream Jcode')
    copy_official_jcode(jcode, runtime, official)
    return version, None, runtime, artifacts / APP


def ready_suite(candidate, stage, machine, desktop_only, fresh_runtime):
    version, team, runtime, app = candidate
    identity = verify_app(app, machine, version, team)
    if not desktop_only:
        verify_runtime(runtime, machine, version, team, dict(SYSTEM, HOME=str(stage)), fresh_runtime)
    return version, team, runtime, app, identity


def source_cache_key(pin, machine, desktop_only, official=None):
    key = {'format': 1, 'source': pin, 'arch': ARCHES[machine], 'desktop_only': desktop_only}
    if official is None:
        return dict(key, jcode_revision=JCODE_COMMIT, patches=PATCHES)
    return dict(key, official_jcode=official)


def source_cache_path(home, key):
    directory = home / 'Library/Application Support/agent-social/sairn-init-source'
    home_path(home, directory, optional=True)
    entry(directory, stat.S_ISDIR, optional=True, private=True)
    name = hashlib.sha256(json.dumps(key, sort_keys=True).encode()).hexdigest()
    return directory / name


def source_cache_files(directory, key):
    app = directory / APP
    entry(app, stat.S_ISDIR)
    files = {}
    for path in app.rglob('*'):
        is_dir = stat.S_ISDIR(path.lstat().st_mode)
        entry(path, stat.S_ISDIR if is_dir else stat.S_ISREG)
        files[str(path.relative_to(directory))] = None if is_dir else digest(path)
    if not key['desktop_only']:
        runtime = directory / 'runtime'
        entry(runtime, stat.S_ISDIR)
        names = (*BINARIES, HELPER, 'JCODE-LICENSE.txt')
        require(runtime_jcode_identity(runtime) == key.get('official_jcode'), 'source cache has a different upstream Jcode identity')
        if 'official_jcode' in key:
            quarantine_flags(runtime / 'jcode')
            names = (*names, 'release.json')
        for name in names:
            path = runtime / name
            entry(path, stat.S_ISREG)
            files[str(path.relative_to(directory))] = digest(path)
        if 'official_jcode' in key:
            validate_jcode_identity(key['official_jcode'], files['runtime/jcode'])
    return files


def read_source_cache(directory, key):
    if entry(directory, stat.S_ISDIR, optional=True, private=True) is None:
        return None
    receipt = directory / 'receipt.json'
    info = entry(receipt, stat.S_ISREG, private=True)
    require(info.st_size <= 1024 * 1024, 'oversized source cache receipt; no replacement')
    saved = json.loads(receipt.read_text())
    require(saved.get('key') == key and matches(VERSION, saved.get('version')), 'source cache receipt does not match the reviewed pin')
    require(saved.get('files') == source_cache_files(directory, key), 'source cache hash mismatch; no replacement')
    return saved['version'], None, directory / 'runtime', directory / APP


def save_source_cache(home, directory, key, suite):
    home_path(home, directory.parent, optional=True)
    version, _, runtime, app, _ = suite
    directory.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    entry(directory.parent, stat.S_ISDIR, private=True)
    with tempfile.TemporaryDirectory(prefix='.source-', dir=directory.parent) as temporary:
        draft = Path(temporary) / 'artifacts'
        draft.mkdir(mode=0o700)
        copy_new(app, draft / APP)
        if not key['desktop_only']:
            copy_new(runtime, draft / 'runtime')
            if 'official_jcode' in key:
                require(quarantine_flags(draft / 'runtime/jcode') == quarantine_flags(runtime / 'jcode'),
                        'source cache changed the staged Jcode quarantine')
        receipt = {'key': key, 'version': version, 'files': source_cache_files(draft, key)}
        with os.fdopen(os.open(draft / 'receipt.json', os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'w') as stream:
            json.dump(receipt, stream, sort_keys=True)
        publish_new(draft, directory)


def stage_suite(pins, args, stage, machine, home, fresh_runtime=False, existing=False):
    release = pins['release']
    require(type(release['enabled']) is bool, 'invalid release gate')
    source = pins['source']
    upstream = official_jcode_pin(pins['upstream_jcode'], machine)

    def source_key():
        return source_cache_key(source_pin(source, args), machine, args.desktop_only, official_jcode_identity(upstream))

    key = cache = None
    if args.yes and not args.release_only and existing and (args.source_dir or source.get('enabled') is True):
        key = source_key()
        cache = source_cache_path(home, key)
        cached = read_source_cache(cache, key)
        if cached:
            suite = ready_suite(cached, stage, machine, args.desktop_only, fresh_runtime)
            print(f'Using the verified local build for source commit {key["source"]["commit"]}.', flush=True)
            return suite, None
    reason = 'approved macOS release is disabled'
    if release['enabled']:
        reason = f'no approved pinned release for {ARCHES[machine]}'
        try:
            if release['targets'][ARCHES[machine]] is not None:
                published = stage / 'pinned-release'
                published.mkdir()
                candidate = stage_release(release, published, machine, args.desktop_only, upstream=upstream)
                return ready_suite(candidate, published, machine, args.desktop_only, fresh_runtime), None
        except (UpdateBlocked, PermissionError):
            raise
        except SETUP_ERRORS as error:
            reason = str(error)
    require(not args.release_only, f'pinned release unavailable for macOS {ARCHES[machine]} ({reason}); no source build attempted')
    require(args.yes, f'pinned release unavailable ({reason}); --verify does not build from source')
    print(f'Pinned release unavailable ({reason}); trying reviewed source.', file=sys.stderr, flush=True)
    try:
        if key is None:
            key = source_key()
        require(not existing, 'an existing installation has no cached build for this exact source pin; no rebuild or replacement')
        cache = source_cache_path(home, key)
        local = stage / 'source-build'
        local.mkdir()
        cached = read_source_cache(cache, key)
        if cached:
            return ready_suite(cached, local, machine, args.desktop_only, fresh_runtime), None
        candidate = stage_source(key['source'], local, machine, home, upstream=upstream)
        return ready_suite(candidate, local, machine, args.desktop_only, fresh_runtime), (cache, key)
    except (UpdateBlocked, PermissionError):
        raise
    except SETUP_ERRORS as error:
        raise ValueError(f'pinned release unavailable ({reason}); reviewed source staging failed: {error}') from error


def entry(path, kind, optional=False, private=False):
    try:
        info = path.lstat()
    except FileNotFoundError:
        if optional:
            return None
        raise
    require(kind(info.st_mode) and info.st_uid == UID and not info.st_mode & (0o077 if private else 0o022)
            and (kind != stat.S_ISREG or info.st_nlink == 1), f'unsafe path: {path}')
    return info


def home_path(home, path, kind=stat.S_ISDIR, optional=False):
    require(path == home or home in path.parents, f'path is outside the user’s home: {path}')
    for parent in reversed((path, *path.parents)):
        if parent == home or home in parent.parents:
            info = entry(parent, kind if parent == path else stat.S_ISDIR, optional=optional and parent != home)
            if info is None:
                return None
    return info


def native(path, machine):
    info = entry(path, stat.S_ISREG)
    require(info.st_mode & 0o100 and not info.st_mode & 0o7000
            and output('/usr/bin/lipo', '-archs', path).split() == [machine], f'not a native {machine} executable: {path.name}')


def signature(path, team, deep=False):
    options = ['--deep'] if deep else []
    if team:
        requirement = (f'anchor apple generic and certificate leaf[subject.OU] = "{team}" and '
                       'certificate leaf[field.1.2.840.113635.100.6.1.13] exists')
        options.extend(('-R', requirement))
    checked = run('/usr/bin/codesign', '--verify', '--strict', *options, path, check=False)
    require(checked.returncode == 0, f'code signature verification failed for {path.name} (codesign exit {checked.returncode})')
    details = run('/usr/bin/codesign', '--display', '--verbose=4', path).stderr.splitlines()
    if team:
        require(f'TeamIdentifier={team}' in details and any(line.startswith('Authority=Developer ID Application: ') for line in details),
                f'Developer ID publisher mismatch: {path.name}')
    hashes = [line.partition('=')[2] for line in details if line.startswith('CDHash=')]
    require(len(hashes) == 1 and matches('[0-9a-f]{40}', hashes[0]), f'no signed code identity: {path.name}')
    return hashes[0]


def verify_app(app, machine, version, team, *, update=False):
    entry(app, stat.S_ISDIR)
    for path in app.rglob('*'):
        require(path.name.casefold() not in BINARIES, 'Desktop must not contain Runtime executables')
        entry(path, stat.S_ISDIR if path.is_dir() else stat.S_ISREG)
    plist = plistlib.loads((app / 'Contents/Info.plist').read_bytes())
    executable = plist.get('CFBundleExecutable')
    require(plist.get('CFBundleIdentifier') == BUNDLE_ID and plist.get('CFBundleShortVersionString') == version
            and plist.get('CFBundlePackageType') == 'APPL' and executable == 'sairn-desktop', 'wrong Desktop bundle identity or version')
    native(app / 'Contents/MacOS' / executable, machine)
    identity = signature(app, team, deep=True)
    if team:
        run('/usr/bin/stapler', 'validate', app, timeout=90)
        if update:
            result = run('/usr/bin/syspolicy_check', 'distribution', app, timeout=90, check=False)
            if result.returncode:
                raise UpdateBlocked('macOS security policy did not approve Desktop; do not bypass it')
        else:
            run('/usr/bin/syspolicy_check', 'distribution', app, timeout=90)
    return identity


def verify_cli(cli, version, env, *, update=False):
    read = update_output if update else output
    require(json.loads(read(cli, '--version', '--json', env=env)) == {'version': version}, 'CLI release mismatch')


def verify_jcode(jcode, env, *, check_policy=False):
    read = update_output if check_policy else output
    reported = re.fullmatch(JCODE_VERSION, read(jcode, '--version', env=env))
    require(reported and JCODE_COMMIT.startswith(reported[1]), 'expected patched Jcode 1.4.0-sairn.1 at the pinned revision')


def verify_update_jcode(jcode, env):
    command = (jcode, '--no-update', '--no-selfdev')
    reported = update_output(*command, '--version', env=env)
    match = re.fullmatch(JCODE_VERSION, reported)
    require(match and JCODE_COMMIT.startswith(match[1]), 'expected patched Jcode 1.4.0-sairn.1 at the pinned revision')
    require(re.search(r'^\s+--stdin(?:\s|$)', update_output(*command, 'run', '--help', env=env), re.M),
            'patched Jcode lacks stdin support')
    return reported


def verify_official_jcode(jcode, env, official):
    check_digest(jcode, official['sha256'])
    quarantine_flags(jcode)
    try:
        assessment = run('/usr/sbin/spctl', '--assess', '--type', 'execute', jcode, timeout=90, check=False)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise UpdateBlocked('macOS Jcode execution policy could not be confirmed; no policy bypass') from error
    if assessment.returncode:
        raise UpdateBlocked('macOS security policy did not approve upstream Jcode; do not bypass it')
    reported = update_output(jcode, '--no-update', '--no-selfdev', '--version', env=env)
    require(matches(rf'jcode {re.escape(official["tag"])}(?: [^\r\n]+)?', reported),
            'upstream Jcode did not report the pinned release version')
    return reported


def quarantine_flags(path):
    raw = bytes.fromhex(update_output('/usr/bin/xattr', '-px', 'com.apple.quarantine', path))
    flags = raw.split(b';', 1)[0]
    require(re.fullmatch(rb'[a-fA-F0-9]{4}', flags) and int(flags, 16) & 1, f'missing downloaded quarantine on {path.name}')
    return raw


def verify_runtime(runtime, machine, version, team, env, fresh_runtime, *, update=False):
    entry(runtime, stat.S_ISDIR)
    entry(runtime / HELPER, stat.S_ISREG)
    official = runtime_jcode_identity(runtime)
    for name in BINARIES:
        native(runtime / name, machine)
        signature(runtime / name, None if name == 'jcode' and official is not None else team)
    verify_cli(runtime / 'sairn', version, env, update=True)
    if official is not None:
        verify_official_jcode(runtime / 'jcode', env, official)
    elif update:
        verify_update_jcode(runtime / 'jcode', env)
    else:
        verify_jcode(runtime / 'jcode', env, check_policy=True)
    for name in (RUNTIME, WORKER):
        require(update_output(runtime / name, '--version', env=env) == f'{name} {version}', f'{name} version mismatch')
    if fresh_runtime:
        help_text = output('/bin/bash', runtime / HELPER, 'activate', '--help', env=env)
        require(re.search(r'^\s+--fresh-only(?:\s|$)', help_text, re.MULTILINE), 'Runtime helper lacks --fresh-only; cannot safely activate')


def daemon_snapshot(state):
    sockets = output('/usr/sbin/netstat', '-an', '-p', 'udp')
    if sockets:
        require(re.search(r'(?m)^Proto\s+Recv-Q\s+Send-Q\s+Local Address', sockets), 'cannot verify the Daemon machine lock')
    held = any(row[3].endswith(f'.{LOCK[1]}') for row in map(str.split, sockets.splitlines()) if len(row) > 3 and row[0].startswith('udp'))
    processes = set()
    for line in output('/bin/ps', '-axww', '-o', 'pid=,comm=').splitlines():
        pid, executable = line.split(maxsplit=1)
        name = Path(executable).name
        if name == RUNTIME or name.startswith(f'{RUNTIME}-'):
            processes.add(int(pid))
    endpoint = state / 'daemon.sock'
    if not held and not processes:
        if entry(endpoint, stat.S_ISSOCK, optional=True, private=True):
            with socket.socket(socket.AF_UNIX) as client:
                client.settimeout(2)
                try:
                    client.connect(str(endpoint))
                except (ConnectionRefusedError, FileNotFoundError):
                    return None
            raise ValueError('a live IPC socket exists without a verified Daemon')
        return None
    require(held and len(processes) == 1, 'Daemon process or machine lock is not attributable; no takeover')
    pid, = processes
    entry(state, stat.S_ISDIR, private=True)
    entry(endpoint, stat.S_ISSOCK, private=True)
    lib = ctypes.CDLL('/usr/lib/libSystem.B.dylib')
    path = ctypes.create_string_buffer(4096)
    require(lib.proc_pidpath(pid, path, len(path)) > 0, 'cannot identify the running Daemon executable')
    program = Path(os.fsdecode(path.value))
    require(program.name == RUNTIME or program.name.startswith(f'{RUNTIME}-'), 'running executable is not the SAIRN Daemon')
    entry(program, stat.S_ISREG)
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(2)
        client.connect(str(endpoint))
        uid, gid = ctypes.c_uint(), ctypes.c_uint()
        peer = int.from_bytes(client.getsockopt(0, 2, 4), sys.byteorder, signed=True)
        require(peer == pid and lib.getpeereid(client.fileno(), ctypes.byref(uid), ctypes.byref(gid)) == 0
                and uid.value == UID, 'IPC peer does not match the owning user and Daemon PID')
        connection = http.client.HTTPConnection('agent-social.local')
        connection.sock = client
        connection.request('GET', '/local/v1/info')
        with connection.getresponse() as response:
            require(response.status == 200 and response.headers.get_all('X-Agent-Social-Daemon-Protocol') == ['1'], 'invalid Daemon IPC v1 response')
            body = response.read(8193)
    require(len(body) <= 8192, 'oversized Daemon info response')
    info = json.loads(body)
    require(info.get('pid') == pid and type(info.get('protocol')) is int and info['protocol'] == 1
            and matches(VERSION, info.get('version')) and matches('[A-Za-z0-9-]{1,128}', info.get('instance')),
            'invalid Daemon baseline identity')
    lock = output('/usr/sbin/lsof', '-nP', '-a', f'-i4UDP:{LOCK[1]}', '-Fpn').splitlines()
    require(len(lock) == 3 and lock[0] == f'p{pid}' and matches(r'f[0-9]+', lock[1]) and lock[2] == f'n{LOCK[0]}:{LOCK[1]}',
            'the machine lock does not belong to the IPC peer')
    return program, {key: info[key] for key in ('protocol', 'pid', 'instance', 'version')}


def fresh_registration(home):
    domain = output('/bin/launchctl', 'print', f'gui/{UID}')
    require(LABEL not in domain, 'an existing Runtime launchd job was found; no replacement')
    for directory in (home / 'Library/LaunchAgents', home / 'Library/Application Support/agent-social/runtime-services'):
        if home_path(home, directory, optional=True):
            require(not any(directory.glob(f'{LABEL}*.plist')), 'an existing Runtime launchd registration was found')


def identical(path, staged):
    entry(path, stat.S_ISREG)
    require(os.access(path, os.X_OK) and digest(path) == digest(staged), f'not the reviewed executable: {path}; refusing replacement')


def publish_new(source, destination):
    rename = ctypes.CDLL('/usr/lib/libSystem.B.dylib', use_errno=True).renamex_np
    if rename(os.fsencode(source), os.fsencode(destination), 4):
        raise OSError(ctypes.get_errno(), f'could not publish without replacing: {destination}')


def copy_new(source, destination):
    with tempfile.TemporaryDirectory(prefix='.sairn-init-', dir=destination.parent) as directory:
        copied = Path(directory) / destination.name
        run('/usr/bin/ditto', '--qtn', source, copied)
        attr = 'com.apple.quarantine'
        original = run('/usr/bin/xattr', '-px', attr, source, check=False)
        if original.returncode == 0:
            flags = bytes.fromhex(original.stdout).split(b';', 1)[0]
            require(re.fullmatch(rb'[0-9a-fA-F]{4}', flags), f'invalid quarantine flags on {destination.name}')
            if int(flags, 16) & 1:
                copied_attr = run('/usr/bin/xattr', '-px', attr, copied, check=False)
                if copied_attr.returncode:
                    run('/usr/bin/xattr', '-wx', attr, ''.join(original.stdout.split()), copied)
                current = bytes.fromhex(output('/usr/bin/xattr', '-px', attr, copied)).split(b';', 1)[0]
                require(re.fullmatch(rb'[0-9a-fA-F]{4}', current) and int(current, 16) & 1,
                        f'quarantine was not preserved on {destination.name}')
        publish_new(copied, destination)


def login_shell(home, shell):
    env = dict(SYSTEM, HOME=str(home), SHELL=shell, USER=pwd.getpwuid(UID).pw_name, LOGNAME=pwd.getpwuid(UID).pw_name)
    result = output(shell, '-lc', 'printf "\\nSAIRN_INIT_PATH=%s\\nSAIRN_INIT_CLI=%s\\nSAIRN_INIT_JCODE=%s\\n" '
                    '"$PATH" "$(command -v sairn || :)" "$(command -v jcode || :)"', env=env, cwd=home, timeout=15)
    fields = dict(line.split('=', 1) for line in result.splitlines() if line.startswith('SAIRN_INIT_'))
    return fields['SAIRN_INIT_PATH'].split(os.pathsep), (fields['SAIRN_INIT_CLI'], fields['SAIRN_INIT_JCODE'])


def ensure_cli(home, shell, runtime, args, env, version):
    official = runtime_jcode_identity(runtime)
    bindir = home / '.local/bin'
    home_path(home, bindir, optional=True)
    login_path, resolved = login_shell(home, shell)
    absent = []
    for name, command in zip(('sairn', 'jcode'), resolved):
        destination = bindir / name
        for candidate in (command, shutil.which(name), shutil.which('agent-social') if name == 'sairn' else None):
            if candidate:
                require(Path(candidate) == destination, f'{name} resolves outside ~/.local/bin; review the existing install separately')
        if home_path(home, destination, stat.S_ISREG, optional=True):
            identical(destination, runtime / name)
        else:
            absent.append(name)
    require(not args.verify or not absent, 'CLI or Jcode is not installed')
    if str(bindir) not in login_path:
        require(args.add_to_path and shell in ('/bin/bash', '/bin/zsh'), 'normal login shell needs ~/.local/bin on PATH (approve --add-to-path for Bash or zsh)')
        names = ('.zprofile',) if shell == '/bin/zsh' else ('.bash_profile', '.bash_login', '.profile')
        profile = next((home / name for name in names if home_path(home, home / name, stat.S_ISREG, optional=True)), home / names[0])
        with os.fdopen(os.open(profile, os.O_WRONLY | os.O_APPEND | os.O_CREAT | os.O_NOFOLLOW, 0o600), 'a') as stream:
            stream.write('\nexport PATH="$HOME/.local/bin:$PATH"\n')
    if absent:
        bindir.mkdir(mode=0o700, parents=True, exist_ok=True)
        for name in absent:
            if name == 'jcode' and official is not None:
                copy_official_jcode(runtime / name, bindir, official)
            else:
                copy_new(runtime / name, bindir / name)
            print(f'Installed {bindir / name}', flush=True)
    _, resolved = login_shell(home, shell)
    require(resolved == (str(bindir / 'sairn'), str(bindir / 'jcode')), 'CLI/Jcode did not resolve in a fresh login shell')
    for name in ('sairn', 'jcode'):
        identical(bindir / name, runtime / name)
    verify_cli(bindir / 'sairn', version, env)
    if official is not None:
        verify_official_jcode(bindir / 'jcode', env, official)
    else:
        verify_jcode(bindir / 'jcode', env)
    return bindir / 'sairn'


def install_runtime(args, home, shell, state, stage, version, env, before):
    helper = ('/bin/bash', stage / HELPER)
    common = ('--version', version, '--state-dir', state)
    if before is not None:
        program, info = before
        require(info['version'] == version and program.parent.parent in (state / 'runtime-releases', state / 'nsh-releases')
                and program.parent.name == version, 'existing Daemon is not the exact matching Runtime')
        for name in (RUNTIME, WORKER):
            home_path(home, program.parent / name, stat.S_ISREG)
            identical(program.parent / name, stage / name)
        output(*helper, 'verify', *common, env=env)
    else:
        require(not args.verify and not home_path(home, state, optional=True), 'Runtime state already exists or no Daemon is running; no replacement')
        fresh_registration(home)
        activate = (*helper, 'activate', *common, '--stage-dir', stage, '--fresh-only')
    cli = ensure_cli(home, shell, stage, args, env, version)
    require(daemon_snapshot(state) == before, 'Daemon baseline changed before Runtime setup')
    if before is None:
        fresh_registration(home)
        state.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        state.mkdir(mode=0o700)
        try:
            preview = output(*activate, '--dry-run', env=env).splitlines()
            require(len(preview) == 2 and preview[1] == 'Previous verified IPC v1 info: null'
                    and preview[0].startswith('Dry run: would activate ') and preview[0].endswith('preserve login startup=False'),
                    'Runtime helper did not confirm a fresh, manual-only activation')
        except (ValueError, OSError, subprocess.TimeoutExpired):
            try:
                state.rmdir()
            except OSError:
                pass
            raise
        print(f'Created fresh Runtime state at {state}', flush=True)
        install_dir = state / 'runtime-releases' / version
        install_dir.mkdir(mode=0o700, parents=True)
        for name in (RUNTIME, WORKER):
            copy_new(stage / name, install_dir / name)
            identical(install_dir / name, stage / name)
        fresh_registration(home)
        require(daemon_snapshot(state) is None, 'Daemon appeared before activation; no takeover')
        output(*activate, '--yes', env=env, timeout=90)
    confirmed = output(*helper, 'verify', *common, env=env)
    current = daemon_snapshot(state)
    require(current is not None and (before is None or current == before), 'Runtime verification did not confirm the same Daemon')
    info = json.loads(output(cli, 'runtime', 'info', '--state-dir', state, '--json', env=env))
    require(confirmed.startswith('Verified ') and json.loads(confirmed.partition(': ')[2]) == current[1]
            and all(info.get(key) == value for key, value in current[1].items()) and info.get('managed_enrollment') is True,
            'helper, CLI and IPC could not confirm the same managed Runtime')
    print(f'Verified CLI, Jcode, Worker and Daemon {version} (IPC v1, PID {info["pid"]}, instance {info["instance"]}).')
    return current


def wait_for_window(app, *, update=False):
    script = '''ObjC.import('AppKit'); ObjC.import('CoreGraphics');
function run(argv) {
  var apps = $.NSWorkspace.sharedWorkspace.runningApplications;
  var windows = ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo(17, 0))) || [];
  for (var index = 0; index < apps.count; index++) {
    var app = apps.objectAtIndex(index);
    var url = app.bundleURL;
    if (!url.isNil() && ObjC.unwrap(url.path) === argv[0] && windows.some(function (window) {
      var bounds = window.kCGWindowBounds;
      return window.kCGWindowOwnerPID === Number(app.processIdentifier) && window.kCGWindowLayer === 0 &&
        bounds && bounds.Width > 0 && bounds.Height > 0;
    })) return 'ready';
  }
  return 'waiting';
}'''
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        read = update_output if update else output
        if read('/usr/bin/osascript', '-l', 'JavaScript', '-e', script, app, timeout=10) == 'ready':
            return
        time.sleep(0.5)
    raise ValueError('Desktop was opened but a window from the verified bundle was not confirmed')


def install_desktop(args, home, state, staged_app, machine, version, team, identity, before):
    applications = home / 'Applications'
    app = applications / APP
    exists = home_path(home, app, optional=True) is not None
    require(exists or not args.verify, 'Desktop is not installed')
    require(daemon_snapshot(state) == before, 'Daemon baseline changed before Desktop setup')
    if not exists:
        applications.mkdir(mode=0o700, exist_ok=True)
        copy_new(staged_app, app)
        print(f'Installed {app}', flush=True)
    require(verify_app(app, machine, version, team) == identity, 'installed Desktop differs from the reviewed bundle; no replacement')
    require(daemon_snapshot(state) == before, 'Daemon changed during Desktop copy or verification; no Runtime repair attempted')
    if not args.verify:
        try:
            run('/usr/bin/open', app)
            wait_for_window(app)
        finally:
            require(daemon_snapshot(state) == before, 'Daemon changed during Desktop launch; no Runtime repair attempted')
    action = 'Verified' if args.verify else 'Opened and verified'
    print(f'{action} {app}; Daemon {"still stopped" if before is None else "unchanged"}.')


def update_paths(home, program):
    return {**{name: home / '.local/bin' / name for name in ('sairn', 'jcode')}, RUNTIME: program,
            WORKER: program.with_name(WORKER), APP: home / 'Applications' / APP}


def stopped_baseline(home, state):
    require(home_path(home, state, optional=True), 'no running Runtime or existing state for update')
    entry(state, stat.S_ISDIR, private=True)
    suffix = hashlib.sha256(f'{UID}\0{state}'.encode()).hexdigest()[:32]
    label = f'{LABEL}.{suffix}'
    programs = set()
    for directory in (home / 'Library/LaunchAgents', state.parent / 'runtime-services'):
        definition = directory / f'{label}.plist'
        details = home_path(home, definition, stat.S_ISREG, optional=True)
        if details:
            require(entry(definition, stat.S_ISREG, private=True).st_size <= 65536, 'oversized saved Runtime definition')
            plist = plistlib.loads(definition.read_bytes())
            arguments = plist.get('ProgramArguments')
            require(plist.get('Label') == label and isinstance(arguments, list) and len(arguments) == 4
                    and isinstance(arguments[0], str) and arguments[1:] == ['serve', '--state-dir', str(state)],
                    'saved Runtime definition is not recognizable')
            programs.add(Path(arguments[0]))
    require(len(programs) == 1, 'no matching saved Runtime definition or startup definitions disagree')
    program, = programs
    version = program.parent.name
    require(matches(VERSION, version), 'saved Runtime definition did not identify a stable version')
    return program, dict(version=version, pid=None, protocol=None, instance=None)


def confirm_snapshot(state, baseline):
    try:
        require(daemon_snapshot(state) == (baseline if baseline[1]['pid'] else None), 'Runtime changed during installed verification')
    except SETUP_ERRORS as error:
        raise UpdateBlocked(f'unsafe Runtime state: {error}') from error


def fingerprints(paths, machine, version, team=None, *, official=None):
    values = {APP: verify_app(paths[APP], machine, version, team, update=True)}
    for name in BINARIES:
        native(paths[name], machine)
        signature(paths[name], None if name == 'jcode' and official is not None else team)
        values[name] = digest(paths[name])
    if official is not None:
        validate_jcode_identity(official, values['jcode'])
    return values


def write_update_receipt(path, machine, version, origin, files):
    with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'w') as stream:
        json.dump(dict(format=1, arch=ARCHES[machine], version=version, origin=origin, files=files), stream)


def provenance(home, state, paths, installed, machine, version, publisher):
    receipt = state / UPDATE_RECEIPT
    info = home_path(home, receipt, stat.S_ISREG, optional=True)
    if info:
        require(entry(receipt, stat.S_ISREG, private=True).st_size <= 16384, 'unsafe update receipt')
        saved = json.loads(receipt.read_text())
        origin = saved['origin']
        require(saved.get('format') == 1 and saved.get('arch') == ARCHES[machine] and saved.get('version') == version
                and saved.get('files') == installed and origin.get('kind') in ('release', 'source')
                and matches(r'[A-Za-z0-9][A-Za-z0-9._-]*', origin.get('tag'))
                and (origin['kind'] != 'source' or matches('[0-9a-f]{40}', origin.get('commit'))),
                'installed files no longer match the last verified update receipt')
        if 'jcode' in origin:
            validate_jcode_identity(origin['jcode'], installed['jcode'])
        return origin

    cache = home / 'Library/Application Support/agent-social/sairn-init-source'
    if home_path(home, cache, optional=True):
        entry(cache, stat.S_ISDIR, private=True)
        for directory in cache.iterdir():
            if not matches(DIGEST, directory.name):
                continue
            entry(directory, stat.S_ISDIR, private=True)
            cache_receipt = directory / 'receipt.json'
            if not entry(cache_receipt, stat.S_ISREG, optional=True, private=True):
                continue
            require(cache_receipt.stat().st_size <= 1024 * 1024, 'oversized source cache receipt')
            saved = json.loads(cache_receipt.read_text())
            key = saved.get('key', {})
            if (saved.get('version') != version or key.get('arch') != ARCHES[machine] or key.get('desktop_only') is not False
                    or any(saved.get('files', {}).get(f'runtime/{name}') != installed[name] for name in BINARIES)):
                continue
            pin = key.get('source', {})
            official = key.get('official_jcode')
            if (matches('[0-9a-f]{40}', pin.get('commit')) and key == source_cache_key(pin, machine, False, official)
                    and source_cache_path(home, key) == directory and read_source_cache(directory, key)
                    and verify_app(directory / APP, machine, version, None) == installed[APP]):
                origin = dict(kind='source', tag=pin.get('tag'), commit=pin['commit'])
                if official is not None:
                    origin['jcode'] = validate_jcode_identity(official, installed['jcode'])
                return origin

    require(matches(r'[A-Z0-9]{10}', publisher), 'unrecognized installation: no verified source receipt or approved publisher')
    require(fingerprints(paths, machine, version, publisher) == installed, 'installed files changed while verifying ownership')
    return dict(kind='release', tag=None)


def check_update_tools(paths, state, snapshot, env, *, official=None):
    _, identity = snapshot
    version = identity['version']
    verify_cli(paths['sairn'], version, env, update=True)
    jcode = (verify_official_jcode(paths['jcode'], env, official) if official is not None else
             verify_update_jcode(paths['jcode'], env))
    for name in (RUNTIME, WORKER):
        require(update_output(paths[name], '--version', env=env) == f'{name} {version}', f'{name} version mismatch')
    if identity['pid']:
        info = json.loads(update_output(paths['sairn'], 'runtime', 'info', '--state-dir', state, '--json', env=env))
        require(info.get('managed_enrollment') is True and all(info.get(key) == value for key, value in identity.items()),
                'CLI and private IPC did not confirm the same managed Runtime')
    confirm_snapshot(state, snapshot)
    return jcode


def verify_update_job(helper, state, identity, env):
    flags = () if identity['pid'] else ('--stopped',)
    checked = update_output('/bin/bash', helper, 'verify', '--version', identity['version'], '--state-dir', state, *flags, env=env)
    require(checked.startswith('Verified ') and json.loads(checked.partition(': ')[2]) == identity,
            'activation helper did not confirm the same managed launchd job')


def confirm_update_path(home, shell, paths):
    _, resolved = login_shell(home, shell)
    for name, command in zip(('sairn', 'jcode'), resolved):
        for candidate in (command, shutil.which(name), shutil.which('agent-social') if name == 'sairn' else None):
            require(not candidate or Path(candidate) == paths[name], f'{name} resolves to a different installation')
    require(resolved == tuple(str(paths[name]) for name in ('sairn', 'jcode')), 'CLI and Jcode did not resolve to ~/.local/bin in the login shell')


def file_identity(path):
    try:
        info = path.lstat()
    except FileNotFoundError:
        return None
    return (info.st_dev, info.st_ino, info.st_mode, info.st_uid, info.st_size, info.st_mtime_ns)


def exchange_files(source, destination):
    rename = ctypes.CDLL('/usr/lib/libSystem.B.dylib', use_errno=True).renamex_np
    if rename(os.fsencode(source), os.fsencode(destination), 2):
        raise OSError(ctypes.get_errno(), f'could not atomically exchange {destination}')


class UpdateFile:
    def __init__(self, destination, candidate):
        self.destination = destination
        self.original = file_identity(destination)
        directory = Path(tempfile.mkdtemp(prefix='.sairn-update-', dir=destination.parent))
        self.backup = directory / 'retained'
        copy_new(candidate, self.backup)
        self.candidate = file_identity(self.backup)
        self.applied = False

    def apply(self):
        require(file_identity(self.destination) == self.original and file_identity(self.backup) == self.candidate,
                f'update target changed: {self.destination}')
        (exchange_files if self.original else publish_new)(self.backup, self.destination)
        self.applied = True

    def restore(self):
        if not self.applied:
            return
        require(file_identity(self.destination) == self.candidate and file_identity(self.backup) == self.original,
                f'update target or backup changed: {self.destination}')
        if self.original:
            exchange_files(self.backup, self.destination)
        else:
            publish_new(self.destination, self.backup)
        self.applied = False


def desktop_pid(app, quit_pid=0):
    script = '''ObjC.import('AppKit');
function run(argv) {
  var apps = $.NSWorkspace.sharedWorkspace.runningApplications, found = [];
  for (var index = 0; index < apps.count; index++) {
    var app = apps.objectAtIndex(index), identifier = app.bundleIdentifier;
    if (identifier.isNil() || ObjC.unwrap(identifier) !== argv[1]) continue;
    var url = app.bundleURL, executable = app.executableURL;
    if (url.isNil() || executable.isNil() || ObjC.unwrap(url.path) !== argv[0] ||
        ObjC.unwrap(executable.path) !== argv[0] + '/Contents/MacOS/sairn-desktop') return 'foreign';
    found.push(app);
  }
  if (found.length > 1) return 'multiple';
  if (!found.length) return '0';
  var pid = Number(found[0].processIdentifier);
  if (Number(argv[2]) && (pid !== Number(argv[2]) || !found[0].terminate)) return 'refused';
  return String(pid);
}'''
    reported = update_output('/usr/bin/osascript', '-l', 'JavaScript', '-e', script, app, BUNDLE_ID, str(quit_pid), timeout=10)
    if not re.fullmatch(r'0|[1-9][0-9]*', reported):
        raise UpdateBlocked('cannot safely identify or quit the installed Desktop process')
    return int(reported)


def quit_desktop(app, pid):
    desktop_pid(app, pid)
    deadline = time.monotonic() + 20
    while (current := desktop_pid(app)) != 0:
        if current != pid or time.monotonic() >= deadline:
            raise UpdateBlocked('Desktop did not quit normally; no force quit or replacement')
        time.sleep(0.25)


def smoke_desktop(app):
    desktop_pid(app)
    update_output('/usr/bin/open', app)
    wait_for_window(app, update=True)


def transfer_update(helper, runtime, state, version, env, previous, stopped, smoke, restore, stage):
    controller, child = socket.socketpair()
    try:
        with child, controller, (stage / 'activation.log').open('w+b') as log:
            fd = child.fileno()
            command = ('/bin/bash', helper, 'activate', '--version', version, '--state-dir', state,
                       '--stage-dir', runtime, '--yes', '--managed-update-fd', str(fd))
            with subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                                  pass_fds=(fd,), start_new_session=True) as process:
                child.close()
                controller.settimeout(600)
                error = None
                final = None
                try:
                    with controller.makefile('rwb') as channel:
                        channel.write(json.dumps(previous).encode() + b'\n')
                        channel.flush()
                        while raw := channel.readline(8193):
                            require(raw.endswith(b'\n') and len(raw) <= 8192, 'invalid response from Runtime helper')
                            message = json.loads(raw)
                            phase = message['phase']
                            if phase in ('done', 'restored'):
                                final = message
                                break
                            try:
                                if phase == 'stopped':
                                    stopped()
                                elif phase == 'activated':
                                    smoke(message['info'])
                                elif phase == 'restore':
                                    restore()
                                else:
                                    raise UpdateBlocked('unexpected update phase from Runtime helper')
                            except (*SETUP_ERRORS, KeyboardInterrupt) as failure:
                                error = error or failure
                                channel.write(b'failed\n')
                            else:
                                channel.write(b'ok\n')
                            channel.flush()
                finally:
                    controller.close()
                result = process.wait(timeout=35)
            log.seek(0)
            details = log.read(16384).decode(errors='replace').strip()
            if details:
                print(details, file=sys.stderr, flush=True)
            require(result == 0 and final is not None, 'update did not confirm activation or recovery; keep the listed backups')
            return final, error
    except SETUP_ERRORS as error:
        raise UpdateBlocked(f'Runtime handoff or recovery unconfirmed: {error}') from error


def source_update_pin(pins, args, selected):
    pin = source_pin(pins, args)
    require(matches(rf'source-v{VERSION}', pin.get('tag')), 'update requires a tagged stable shared source version')
    version = pin['tag'][len('source-v'):]
    require(version == selected, 'shared source pin is not for the selected release version')
    return pin, version


def source_update_origin(pin, upstream):
    return dict(kind='source', **pin, jcode=official_jcode_identity(upstream))


def staged_origin(origin, runtime, hashes):
    official = runtime_jcode_identity(runtime)
    return origin if official is None else dict(origin, jcode=validate_jcode_identity(official, hashes['jcode']))


def prepare_update(candidate, stage, machine, *, from_release=False):
    version, team, runtime, app = candidate
    env = dict(SYSTEM, HOME=str(stage))
    identity = verify_app(app, machine, version, team, update=True)
    verify_runtime(runtime, machine, version, team, env, False, update=True)
    for name in BINARIES if from_release else ('jcode',):
        quarantine_flags(runtime / name)
    require('--managed-update-fd' in update_output('/bin/bash', runtime / HELPER, 'activate', '--help', env=env),
            'candidate lacks the guarded macOS update activation helper')
    values = {APP: identity, **{name: digest(runtime / name) for name in BINARIES}}
    return candidate, values


def origin_text(origin):
    return (f'source {origin["tag"] or "(no tag recorded)"} commit {origin["commit"]}' if origin['kind'] == 'source'
            else f'pinned release {origin["tag"] or "(no historical tag recorded)"}')


def report_update(action, identity, jcode, origin, *, stopped_after_smoke=False):
    if identity['pid']:
        runtime = f'IPC v1, PID {identity["pid"]}, instance {identity["instance"]}'
        if stopped_after_smoke:
            runtime = f'verified {runtime} during smoke; Runtime left stopped'
    else:
        runtime = 'saved Runtime; stopped, no IPC session'
    print(f'{action} SAIRN {identity["version"]}; {jcode}; {origin_text(origin)} ({runtime}).', flush=True)


def verify_noop(helper, origin, machine, state, env, paths, baseline, installed):
    previous = baseline[1]
    verify_update_job(helper, state, previous, env)
    require(fingerprints(paths, machine, previous['version']) == installed, 'installed suite changed during staging')
    jcode = check_update_tools(paths, state, baseline, env, official=origin.get('jcode'))
    try:
        smoke_desktop(paths[APP])
    except (UpdateBlocked, PermissionError):
        raise
    except SETUP_ERRORS as error:
        raise CandidateRejected(f'installed Desktop smoke failed: {error}') from error
    confirm_snapshot(state, baseline)
    report_update('Current (no cutover): verified', previous, jcode, origin)


def apply_update(suite, origin, stage, machine, home, state, shell, env, paths, baseline, installed, old_origin):
    candidate, hashes = suite
    version, team, runtime, app = candidate
    origin = staged_origin(origin, runtime, hashes)
    official = origin.get('jcode')
    helper = runtime / HELPER
    previous = baseline[1]
    if version == previous['version']:
        require(hashes == installed,
                'same suite version has different unrecognized artifacts; refusing a same-version replacement')
        verify_noop(helper, origin, machine, state, env, paths, baseline, installed)
        return

    verify_update_job(helper, state, previous, env)
    confirm_snapshot(state, baseline)
    receipt = stage / 'install-receipt.json'
    write_update_receipt(receipt, machine, version, origin, hashes)
    changes = [UpdateFile(paths[APP], app), *(UpdateFile(paths[name], runtime / name) for name in ('sairn', 'jcode')),
               UpdateFile(state / UPDATE_RECEIPT, receipt)]
    print('Installer backup paths: ' + ', '.join(str(change.backup) for change in changes), flush=True)
    app = paths[APP]
    old_desktop = 0
    current_jcode = None

    def stopped():
        nonlocal old_desktop
        require(fingerprints(paths, machine, previous['version']) == installed, 'installed suite changed before replacement')
        require(daemon_snapshot(state) is None, 'unattributable Runtime before replacement')
        old_desktop = desktop_pid(app)
        if old_desktop:
            quit_desktop(app, old_desktop)
        for change in changes:
            change.apply()

    def smoke(identity):
        nonlocal current_jcode
        current = (state / 'runtime-releases' / version / RUNTIME, identity)
        new_paths = update_paths(home, current[0])
        for path in new_paths.values():
            home_path(home, path, stat.S_ISDIR if path == app else stat.S_ISREG)
        require(daemon_snapshot(state) == current, 'candidate IPC or machine-lock ownership changed')
        require(fingerprints(new_paths, machine, version, team, official=official) == hashes, 'installed candidate differs from staging')
        require(quarantine_flags(new_paths['jcode']) == quarantine_flags(runtime / 'jcode'), 'installed Jcode quarantine changed')
        try:
            current_jcode = check_update_tools(new_paths, state, current, env, official=official)
        except (UpdateBlocked, PermissionError):
            raise
        except SETUP_ERRORS as error:
            raise CandidateRejected(f'installed candidate smoke failed: {error}') from error
        confirm_update_path(home, shell, paths)
        if desktop_pid(app):
            raise UpdateBlocked('another Desktop appeared during update')
        try:
            smoke_desktop(app)
        except (UpdateBlocked, PermissionError):
            raise
        except SETUP_ERRORS as error:
            raise CandidateRejected(f'installed Desktop smoke failed: {error}') from error
        require(daemon_snapshot(state) == current, 'candidate Runtime changed while opening Desktop')

    def restore():
        if changes[0].applied and (pid := desktop_pid(app)):
            require(file_identity(app) == changes[0].candidate, 'Desktop changed before recovery')
            quit_desktop(app, pid)
        for change in reversed(changes):
            change.restore()
        require(fingerprints(paths, machine, previous['version']) == installed, 'previous suite files could not be confirmed after restoration')

    result, error = transfer_update(helper, runtime, state, version, env, previous, stopped, smoke, restore, stage)
    if result['phase'] == 'restored':
        try:
            restored = (baseline[0], result['info'])
            require(restored[1]['version'] == previous['version'], 'unexpected restored Runtime version')
            verify_update_job(helper, state, restored[1], env)
            jcode = check_update_tools(paths, state, restored, env, official=old_origin.get('jcode'))
            if old_desktop and not desktop_pid(app):
                smoke_desktop(app)
            confirm_snapshot(state, restored)
        except SETUP_ERRORS as recovery:
            raise UpdateBlocked(f'recovery unconfirmed: {recovery}; keep the listed backups') from recovery
        report_update('Restored and verified', restored[1], jcode, old_origin)
        if isinstance(error, CandidateRejected) or (error is None and result['rejected']):
            raise CandidateRejected(str(error or result['reason']))
        raise UpdateBlocked(f'update blocked; previous install restored: {error or result["reason"]}')
    require(error is None and current_jcode and result['info']['version'] == version, 'candidate success could not be confirmed')
    if result['stopped']:
        stopped = dict(version=version, pid=None, protocol=None, instance=None)
        verify_update_job(helper, state, stopped, env)
        confirm_snapshot(state, (state / 'runtime-releases' / version / RUNTIME, stopped))
    report_update('Current: updated and verified', result['info'], current_jcode, origin, stopped_after_smoke=result['stopped'])


def suite_update(pins, args, stage, machine, home, state, shell, baseline):
    upstream = official_jcode_pin(pins['upstream_jcode'], machine)
    baseline = baseline or stopped_baseline(home, state)
    program, previous = baseline
    version = previous['version']
    require(program.name == RUNTIME and program.parent in (state / 'runtime-releases' / version, state / 'nsh-releases' / version),
            'Runtime is not in an owned versioned installation; refusing update')
    paths = update_paths(home, program)
    for path in paths.values():
        home_path(home, path, stat.S_ISDIR if path == paths[APP] else stat.S_ISREG)
    published = latest_release()
    tag = published['tag_name'] if published is not None else None
    selected = tag[len('runtime-v'):] if tag is not None else None
    team = pins['release'].get('team_id')
    installed = fingerprints(paths, machine, version)
    old_origin = provenance(home, state, paths, installed, machine, version, team)
    env = dict(SYSTEM, HOME=str(home))
    jcode = check_update_tools(paths, state, baseline, env, official=old_origin.get('jcode'))
    confirm_update_path(home, shell, paths)
    if selected is None or tuple(map(int, selected.split('.'))) <= tuple(map(int, version.split('.'))):
        check = 'verified' if previous['pid'] else 'files verified'
        report_update(f'Current (no cutover): {check}', previous, jcode, old_origin)
        if selected is None:
            print('No public stable Agent Kit release was found; no update applied.', flush=True)
        elif selected == version:
            print(f'SAIRN {version} is already up to date; no update needed.', flush=True)
        else:
            print(f'The installed SAIRN {version} is newer than GitHub Latest {selected}; no downgrade.', flush=True)
        return
    report_update('Previous: verified', previous, jcode, old_origin)
    reason = None
    work = stage / 'pinned-release'
    work.mkdir()
    try:
        release = latest_macos_pins(published, work, machine, upstream, team)
        staged = stage_release(release, work, machine, False, upstream=upstream, published=published)
        suite = prepare_update(staged, work, machine, from_release=True)
    except (UpdateBlocked, PermissionError):
        raise
    except SETUP_ERRORS as error:
        reason = str(error)
    else:
        try:
            apply_update(suite, dict(kind='release', tag=tag), work, machine, home, state, shell, env,
                         paths, baseline, installed, old_origin)
        except CandidateRejected as error:
            reason = str(error)
            current = daemon_snapshot(state)
            require((current is not None and current[0] == program and current[1]['version'] == version)
                    if previous['pid'] else current is None,
                    'the previous Runtime is no longer confirmed; refusing source fallback')
            baseline = current or baseline
    if reason is not None:
        print(f'Latest SAIRN {selected} package unavailable ({reason}).', file=sys.stderr, flush=True)
        require(pins['source'].get('enabled') is True, 'no approved source fallback; kept the previous suite')
        pin, source_version = source_update_pin(pins['source'], args, selected)
        local = stage / 'source-update'
        local.mkdir()
        origin = source_update_origin(pin, upstream)
        suite = prepare_update(stage_source(pin, local, machine, home, upstream=upstream, expected_version=source_version), local, machine)
        apply_update(suite, origin, local, machine, home, state, shell, env, paths, baseline, installed, old_origin)
    print(f'Release notes: https://github.com/{REPO}/releases/tag/{tag}', flush=True)


def main():
    metadata = Path(sys.argv[1]).resolve().with_name('macos-release.json')
    parser = argparse.ArgumentParser(prog='install-macos.sh', allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--yes', action='store_true')
    mode.add_argument('--verify', action='store_true')
    mode.add_argument('--update', action='store_true')
    parser.add_argument('--release-only', action='store_true')
    parser.add_argument('--desktop-only', action='store_true')
    parser.add_argument('--add-to-path', action='store_true')
    parser.add_argument('--source-dir', type=Path)
    parser.add_argument('--source-revision')
    args = parser.parse_args(sys.argv[2:])
    require(not args.update or sys.argv[2:] == ['--update'], '--update does not accept additional options')
    require(bool(args.source_dir) == bool(args.source_revision), 'provide both standalone source options')
    require(not args.release_only or not args.source_dir, '--release-only cannot be used with a source checkout')
    require(not args.add_to_path or (args.yes and not args.desktop_only), '--add-to-path requires a full --yes install')
    machine = os.uname().machine
    require(machine in ARCHES, 'unsupported macOS CPU architecture')
    upstream = read_jcode_manifest(metadata.with_name('jcode-release.json'))
    pins = dict(json.loads(metadata.read_text()), upstream_jcode=upstream)
    account = pwd.getpwuid(UID)
    home = Path(account.pw_dir)
    require(Path(os.environ.get('HOME', '')) == home and home.resolve() == home, 'use the logged-in GUI user’s physical home directory')
    home_path(home, home)
    run('/bin/launchctl', 'print', f'gui/{UID}')
    state = home / 'Library/Application Support/agent-social/runtime'
    variable = 'AGENT_SOCIAL_DAEMON_STATE_DIR'
    override = os.environ.get(variable)
    gui_override = output('/bin/launchctl', 'getenv', variable)
    require(not (override and gui_override and override != gui_override), 'shell and GUI disagree on the Runtime state directory')
    override = override or gui_override
    if override:
        require(args.desktop_only or override == str(state), 'full setup refuses a custom Runtime state directory')
        state = Path(override)
    require(state.is_absolute() and home in state.parents and '..' not in state.parts and len(os.fsencode(state / 'daemon.sock')) < 104
            and (not override or override == str(state)) and str(state).isprintable(),
            'invalid, non-home or too-long Runtime state directory')
    state_exists = home_path(home, state, optional=True) is not None
    before = daemon_snapshot(state)
    if args.update:
        with tempfile.TemporaryDirectory(prefix='sairn-init-update-', dir='/private/tmp') as directory:
            suite_update(pins, args, Path(directory), machine, home, state, account.pw_shell, before)
        return
    if not args.desktop_only and before is None:
        require(not args.verify and not state_exists, 'Runtime state already exists or no Daemon is running; no replacement')
    app = home / 'Applications' / APP
    existing = home_path(home, app, optional=True) is not None
    if not args.desktop_only:
        existing = existing or before is not None
        if not existing:
            existing = any(home_path(home, home / '.local/bin' / name, stat.S_ISREG, optional=True) is not None
                           for name in ('sairn', 'jcode'))
    with tempfile.TemporaryDirectory(prefix='sairn-init-', dir='/private/tmp') as directory:
        stage = Path(directory)
        suite, cache = stage_suite(pins, args, stage, machine, home, args.yes and before is None, existing)
        version, team, runtime, staged_app, identity = suite
        env = dict(SYSTEM, HOME=str(home))
        if not args.desktop_only:
            if home_path(home, app, optional=True):
                require(verify_app(app, machine, version, team) == identity, 'existing Desktop differs; no replacement')
            else:
                require(not args.verify, 'Desktop is not installed')
        if cache:
            save_source_cache(home, *cache, suite)
        if not args.desktop_only:
            before = install_runtime(args, home, account.pw_shell, state, runtime, version, env, before)
        install_desktop(args, home, state, staged_app, machine, version, team, identity, before)
        if args.yes and not args.desktop_only and runtime.parent == stage / 'pinned-release':
            receipt = state / UPDATE_RECEIPT
            if not home_path(home, receipt, stat.S_ISREG, optional=True):
                draft = stage / UPDATE_RECEIPT
                files = {APP: identity, **{name: digest(runtime / name) for name in BINARIES}}
                origin = staged_origin(dict(kind='release', tag=pins['release']['tag']), runtime, files)
                write_update_receipt(draft, machine, version, origin, files)
                copy_new(draft, receipt)


if __name__ == '__main__':
    try:
        main()
    except SETUP_ERRORS as error:
        if sys.argv[2:3] == ['--update']:
            sys.exit(f'SAIRN macOS update refused or unconfirmed: {error}.')
        sys.exit(f'SAIRN macOS setup refused or unconfirmed: {error}. No automatic rollback or Runtime repair.')
PY
