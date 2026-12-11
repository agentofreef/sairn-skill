#!/bin/bash
set -eu
umask 077
unset DEVELOPER_DIR

if [[ ${1:-} = --help || ${1:-} = -h ]]; then
    /bin/cat <<'HELP'
Usage: bash install-macos.sh (--yes | --verify) [--release-only] [--desktop-only] [--add-to-path]
       bash install-macos.sh --update

macOS 14+, native Apple Silicon or Intel, as the GUI user (not sudo).
--yes installs absent components of the version in the Skill's release-pin.json,
      starts only a fresh Runtime, and opens Desktop.
--verify checks an existing install of that version without activating or launching it.
--update refreshes the SAIRN Skills, then upgrades a verified per-user installation
      to the refreshed pin.
--release-only is the default: setup only installs release packages.
--desktop-only leaves Runtime, Jcode and shell profiles untouched.
--add-to-path also approves adding ~/.local/bin to the login shell's profile.
Packages download from https://social.foundry-router.online/release/<version>/,
then from GitHub's release download, and must match the pinned size and SHA-256.
Jcode (jcode-release.json) comes from that site's copy, then Jcode's GitHub release.
Runtime state: ~/Library/Application Support/agent-social/runtime
Desktop: ~/Applications/SAIRN.app. CLI/Jcode: ~/.local/bin.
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
    || ! /usr/bin/xcrun --find git >/dev/null 2>&1; then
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
from pathlib import Path

REPO = 'agentofreef/sairn-skill'
JCODE_REPO = '1jehuang/jcode'
# The Skill's release-pin.json is the only install input. Packages come from the SAIRN release
# site first, then GitHub's plain release download; nothing asks an API for "latest".
RELEASE_SITE = 'https://social.foundry-router.online/release/'
GITHUB_RELEASE = f'https://github.com/{REPO}/releases/download/'
MAIN_PIN = f'https://raw.githubusercontent.com/{REPO}/main/skills/sairn-init/scripts/release-pin.json'
# --update runs in two stages, like install-windows.cjs: stage 1 refreshes the Skills and re-runs
# this file from disk as `--update` with these two variables. Never change that contract.
SKILLS_CLI = 'skills@1.10.1'
REFRESHED, REFRESH_DETAIL = 'SAIRN_SKILL_REFRESHED', 'SAIRN_SKILL_REFRESH_DETAIL'
PROXY_VARIABLES = ('https_proxy', 'HTTPS_PROXY', 'http_proxy', 'HTTP_PROXY', 'all_proxy', 'ALL_PROXY', 'no_proxy', 'NO_PROXY')
RUNTIME, WORKER = 'agent-social-runtime', 'agent-social-worker'
BINARIES = ('sairn', RUNTIME, WORKER, 'jcode')
HELPER = 'activate-rust-runtime-macos.sh'
APP, BUNDLE_ID = 'SAIRN.app', 'com.agentofreef.sairn'
ARCHES = {'arm64': 'arm64', 'x86_64': 'x64'}
JCODE_ASSETS = {'arm64': 'jcode-macos-aarch64.tar.gz', 'x86_64': 'jcode-macos-x86_64.tar.gz'}
MAX_ASSET = 256 * 1024 * 1024
SYSTEM = {'PATH': '/usr/bin:/bin:/usr/sbin:/sbin', 'LC_ALL': 'C'}
UID = os.geteuid()
LOCK = ('127.0.0.1', 28041)
LABEL = 'com.agentofreef.agent-social-runtime'
VERSION = r'(?:0|[1-9][0-9]{0,19})(?:\.(?:0|[1-9][0-9]{0,19})){2}'
DIGEST = '[0-9a-f]{64}'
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


def network_env():
    # curl reaches the network the way the person's shell does, including its proxy.
    return dict(SYSTEM, **{name: os.environ[name] for name in PROXY_VARIABLES if os.environ.get(name)})


def download(url, dest, *, max_bytes=MAX_ASSET):
    # As on Windows: a transfer under 1 KB/s for a minute is aborted and retried; a slow one gets 30 minutes.
    response = run('/usr/bin/curl', '-q', '--fail', '--silent', '--show-error', '--location', '--max-redirs', '4',
                   '--proto', '=https', '--proto-redir', '=https', '--connect-timeout', '15',
                   '--speed-limit', '1024', '--speed-time', '60', '--max-time', '1800', '--retry', '2', '--retry-all-errors',
                   '--max-filesize', str(max_bytes), '--output', dest, '--', url, env=network_env(), timeout=3 * 1800 + 60,
                   check=False)
    require(response.returncode == 0, f'download failed for {url}: {response.stderr.strip()}')


def fetch(urls, dest, size, checksum, label):
    """Download from the first URL whose bytes match the pinned size and SHA-256."""
    failures = []
    for url in urls:
        dest.unlink(missing_ok=True)
        try:
            download(url, dest, max_bytes=size)
            require(dest.lstat().st_size == size, f'size mismatch: {dest.name}')
            check_digest(dest, checksum)
        except (OSError, ValueError, subprocess.TimeoutExpired) as error:
            failures.append(f'{url}: {error}')
            continue
        print(f'Downloaded {dest.name} from {url}', flush=True)
        return
    raise ValueError(f'{label} did not download with the pinned size and SHA-256 ({"; ".join(failures)})')


def read_release_pin(path, machine):
    """Read this Mac's target from the Skill's release pin (schema 1, shared with Windows)."""
    pin = json.loads(path.read_text(encoding='utf-8'))
    require(isinstance(pin, dict) and pin.get('schema') == 1 and matches(VERSION, pin.get('version')),
            'invalid release-pin.json: schema or version')
    version, arch = pin['version'], ARCHES[machine]
    bases = [f'{RELEASE_SITE}{version}/', f'{GITHUB_RELEASE}runtime-v{version}/']
    require(pin.get('bases') == bases, 'invalid release-pin.json: bases must be the SAIRN release site, then GitHub')
    team = pin.get('macosTeamId')
    require(team is None or matches('[A-Z0-9]{10}', team), 'invalid release-pin.json: macosTeamId')
    target = pin.get('targets', {}).get(f'macos-{arch}')
    require(isinstance(target, dict), f'no macOS {arch} package in this Skill release pin')
    release = dict(version=version, tag=f'runtime-v{version}', team_id=team)
    for kind, name in (('runtime', f'sairn-runtime-macos-{arch}.tar.gz'), ('desktop', f'sairn-desktop-macos-{arch}.zip')):
        asset = target.get(kind)
        require(isinstance(asset, dict) and asset.get('name') == name and type(asset.get('size')) is int
                and 0 < asset['size'] <= MAX_ASSET and matches(DIGEST, asset.get('sha256')),
                f'invalid release-pin.json: macos-{arch}.{kind}')
        release[kind] = dict(name=name, size=asset['size'], sha256=asset['sha256'], urls=[base + name for base in bases])
    return release


def read_jcode_pin(path, machine):
    """Jcode is a dependency pinned in jcode-release.json; only this Mac's target is read."""
    manifest = json.loads(path.read_text(encoding='utf-8'))
    arch, name = ARCHES[machine], JCODE_ASSETS[machine]
    tag = manifest.get('tag') if isinstance(manifest, dict) else None
    pin = manifest.get('targets', {}).get(f'macos-{arch}') if isinstance(manifest, dict) else None
    require(matches(rf'v{VERSION}', tag) and isinstance(pin, dict) and pin.get('name') == name
            and type(pin.get('size')) is int and 0 < pin['size'] <= MAX_ASSET
            and matches(DIGEST, pin.get('sha256')) and matches(DIGEST, pin.get('binary_sha256')),
            f'invalid jcode-release.json pin for macOS {arch}')
    # The SAIRN release site keeps a copy of each pinned official Jcode; Jcode's own release is the fallback.
    urls = [f'{RELEASE_SITE}jcode/{tag}/{name}', f'https://github.com/{JCODE_REPO}/releases/download/{tag}/{name}']
    return dict(tag=tag, name=name, size=pin['size'], sha256=pin['sha256'], binary_sha256=pin['binary_sha256'], urls=urls)


def official_jcode_identity(pin):
    return {'tag': pin['tag'], 'sha256': pin['binary_sha256']}


def validate_jcode_identity(pin, checksum=None):
    require(isinstance(pin, dict) and set(pin) == {'tag', 'sha256'}
            and matches(rf'v{VERSION}', pin['tag']) and matches(DIGEST, pin['sha256'])
            and (checksum is None or pin['sha256'] == checksum), 'invalid upstream Jcode identity')
    return pin


def runtime_jcode_identity(runtime):
    manifest = json.loads((runtime / 'release.json').read_text())
    return validate_jcode_identity({'tag': manifest.get('jcode_tag'), 'sha256': manifest.get('jcode_sha256')})


def check_runtime_manifest(manifest, version, arch, official):
    expected = dict(version=version, arch=arch, jcode_tag=official['tag'], jcode_sha256=official['sha256'])
    require(manifest == expected, 'Runtime manifest does not match the pins')


def file_digest(path):
    """The SHA-256 of a safe, owned regular file, or None when it is missing or unusable."""
    try:
        return digest(path) if entry(path, stat.S_ISREG, optional=True) is not None else None
    except (OSError, ValueError):
        return None


def stage_official_jcode(pin, stage, machine, installed=None):
    binary = stage / 'upstream-jcode'
    if installed is not None and file_digest(installed) == pin['binary_sha256']:
        # Jcode is a dependency: an installed copy that is still the pinned official binary is reused.
        copy_new(installed, binary)
        print(f'Reusing the installed official Jcode {pin["tag"]}.', flush=True)
    else:
        archive = stage / pin['name']
        fetch(pin['urls'], archive, pin['size'], pin['sha256'], f'Jcode {pin["tag"]}')
        with tarfile.open(archive, 'r:gz') as package:
            members = iter(package)
            item = next(members, None)
            require(item is not None and item.name == pin['name'].removesuffix('.tar.gz') and item.type == tarfile.REGTYPE
                    and item.offset == 0 and not item.issparse() and not item.pax_headers and next(members, None) is None,
                    'unexpected or linked entry in the upstream Jcode archive')
            with package.extractfile(item) as source, binary.open('xb') as destination:
                shutil.copyfileobj(source, destination)
    check_digest(binary, pin['binary_sha256'])
    binary.chmod(0o700)
    native(binary, machine)
    signature(binary, None)
    return binary


def copy_official_jcode(binary, runtime, official):
    copy_new(binary, runtime / 'jcode')
    check_digest(runtime / 'jcode', official['sha256'])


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
    run('/usr/bin/ditto', '-x', '-k', archive, directory)
    require(list(directory.iterdir()) == [directory / APP], 'unexpected Desktop payload')


def stage_release(release, stage, machine, desktop_only, *, jcode, installed_jcode=None):
    kinds = ('desktop',) if desktop_only else ('runtime', 'desktop')
    official = None if desktop_only else official_jcode_identity(jcode)
    for kind in kinds:
        pin = release[kind]
        archive = stage / pin['name']
        fetch(pin['urls'], archive, pin['size'], pin['sha256'], f'SAIRN {release["version"]} {kind}')
        if kind == 'runtime':
            unpack_runtime(archive, stage / 'runtime', release['version'], ARCHES[machine], official)
        else:
            unpack_desktop(archive, stage / 'desktop')
    if official is not None:
        binary = stage_official_jcode(jcode, stage, machine, installed_jcode)
        copy_official_jcode(binary, stage / 'runtime', official)
    return release['version'], release['team_id'], stage / 'runtime', stage / 'desktop' / APP


def ready_suite(candidate, stage, machine, desktop_only, fresh_runtime):
    version, team, runtime, app = candidate
    identity = verify_app(app, machine, version, team)
    if not desktop_only:
        verify_runtime(runtime, machine, version, team, dict(SYSTEM, HOME=str(stage)), fresh_runtime)
    return version, team, runtime, app, identity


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


def verify_official_jcode(jcode, env, official):
    check_digest(jcode, official['sha256'])
    reported = update_output(jcode, '--no-update', '--no-selfdev', '--version', env=env)
    require(matches(rf'jcode {re.escape(official["tag"])}(?: [^\r\n]+)?', reported),
            'upstream Jcode did not report the pinned release version')
    return reported


def verify_runtime(runtime, machine, version, team, env, fresh_runtime):
    entry(runtime, stat.S_ISDIR)
    entry(runtime / HELPER, stat.S_ISREG)
    official = runtime_jcode_identity(runtime)
    for name in BINARIES:
        native(runtime / name, machine)
        signature(runtime / name, None if name == 'jcode' else team)
    verify_cli(runtime / 'sairn', version, env, update=True)
    verify_official_jcode(runtime / 'jcode', env, official)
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
        run('/usr/bin/ditto', source, copied)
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
            if name == 'jcode':
                copy_official_jcode(runtime / name, bindir, official)
            else:
                copy_new(runtime / name, bindir / name)
            print(f'Installed {bindir / name}', flush=True)
    _, resolved = login_shell(home, shell)
    require(resolved == (str(bindir / 'sairn'), str(bindir / 'jcode')), 'CLI/Jcode did not resolve in a fresh login shell')
    for name in ('sairn', 'jcode'):
        identical(bindir / name, runtime / name)
    verify_cli(bindir / 'sairn', version, env)
    verify_official_jcode(bindir / 'jcode', env, official)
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


def fingerprints(paths, machine, version, team=None):
    values = {APP: verify_app(paths[APP], machine, version, team, update=True)}
    for name in BINARIES[:-1]:
        native(paths[name], machine)
        signature(paths[name], team)
        values[name] = digest(paths[name])
    # Jcode is a dependency: a missing or changed copy is replaced by the next update, not refused.
    values['jcode'] = file_digest(paths['jcode'])
    return values


def write_update_receipt(path, machine, version, origin, files):
    with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'w') as stream:
        json.dump(dict(format=1, arch=ARCHES[machine], version=version, origin=origin, files=files), stream)


def provenance(home, state, paths, installed, machine, version, publisher):
    receipt = state / UPDATE_RECEIPT
    if home_path(home, receipt, stat.S_ISREG, optional=True):
        require(entry(receipt, stat.S_ISREG, private=True).st_size <= 16384, 'unsafe update receipt')
        saved = json.loads(receipt.read_text())
        origin, files = saved['origin'], saved.get('files')
        require(saved.get('format') == 1 and saved.get('arch') == ARCHES[machine] and saved.get('version') == version
                and isinstance(files, dict) and dict(files, jcode=None) == dict(installed, jcode=None)
                and origin.get('kind') in ('release', 'source')
                and matches(r'[A-Za-z0-9][A-Za-z0-9._-]*', origin.get('tag'))
                and (origin['kind'] != 'source' or matches('[0-9a-f]{40}', origin.get('commit'))),
                'installed files no longer match the last verified update receipt')
        return origin
    require(matches(r'[A-Z0-9]{10}', publisher), 'unrecognized installation: no SAIRN install receipt or approved publisher')
    require(fingerprints(paths, machine, version, publisher) == installed, 'installed files changed while verifying ownership')
    return dict(kind='release', tag=None)


def check_update_tools(paths, state, snapshot, env, *, official=None):
    _, identity = snapshot
    version = identity['version']
    verify_cli(paths['sairn'], version, env, update=True)
    jcode = (verify_official_jcode(paths['jcode'], env, official) if official is not None
             else 'Jcode missing or not the pinned official build')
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


def confirm_update_path(home, shell, paths, *, jcode=True):
    # jcode=False: our Jcode may be missing because it is about to be replaced, but no other jcode may come first.
    _, resolved = login_shell(home, shell)
    for name, command in zip(('sairn', 'jcode'), resolved):
        for candidate in (command, shutil.which(name), shutil.which('agent-social') if name == 'sairn' else None):
            require(not candidate or Path(candidate) == paths[name], f'{name} resolves to a different installation')
    names = ('sairn', 'jcode') if jcode else ('sairn',)
    require(resolved[:len(names)] == tuple(str(paths[name]) for name in names),
            'CLI and Jcode did not resolve to ~/.local/bin in the login shell')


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


def staged_origin(origin, runtime, hashes):
    return dict(origin, jcode=validate_jcode_identity(runtime_jcode_identity(runtime), hashes['jcode']))


def prepare_update(candidate, stage, machine):
    version, team, runtime, app = candidate
    env = dict(SYSTEM, HOME=str(stage))
    identity = verify_app(app, machine, version, team, update=True)
    verify_runtime(runtime, machine, version, team, env, False)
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


def apply_update(suite, origin, stage, machine, home, state, shell, env, paths, baseline, installed, old_origin, old_jcode):
    candidate, hashes = suite
    version, team, runtime, app = candidate
    origin = staged_origin(origin, runtime, hashes)
    official = origin['jcode']
    helper = runtime / HELPER
    previous = baseline[1]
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
        require(fingerprints(new_paths, machine, version, team) == hashes, 'installed candidate differs from staging')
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
            jcode = check_update_tools(paths, state, restored, env, official=old_jcode)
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


def print_update_check(result, freshness):
    print(f'UpdateCheck: {result}', flush=True)
    print(f'SkillRefresh: {freshness}', flush=True)


def repair_jcode(jcode, stage, machine, home, state, shell, env, paths, installed, origin, version):
    """Install the pinned official Jcode again when the current suite's copy is missing or changed."""
    official = official_jcode_identity(jcode)
    binary = stage_official_jcode(jcode, stage, machine)
    receipt = stage / 'install-receipt.json'
    origin = dict(origin, tag=origin.get('tag') or f'runtime-v{version}', jcode=official)
    write_update_receipt(receipt, machine, version, origin, dict(installed, jcode=official['sha256']))
    changes = [UpdateFile(paths['jcode'], binary), UpdateFile(state / UPDATE_RECEIPT, receipt)]
    print('Installer backup paths: ' + ', '.join(str(change.backup) for change in changes), flush=True)
    try:
        for change in changes:
            change.apply()
        reported = verify_official_jcode(paths['jcode'], env, official)
        confirm_update_path(home, shell, paths)
    except SETUP_ERRORS:
        for change in reversed(changes):
            change.restore()
        raise
    print(f'Repaired {paths["jcode"]}: {reported}.', flush=True)


def suite_update(release, jcode, freshness, stage, machine, home, state, shell, baseline):
    baseline = baseline or stopped_baseline(home, state)
    program, previous = baseline
    version = previous['version']
    require(program.name == RUNTIME and program.parent in (state / 'runtime-releases' / version, state / 'nsh-releases' / version),
            'Runtime is not in an owned versioned installation; refusing update')
    paths = update_paths(home, program)
    for name, path in paths.items():
        if name != 'jcode':
            home_path(home, path, stat.S_ISDIR if name == APP else stat.S_ISREG)
    installed = fingerprints(paths, machine, version)
    old_origin = provenance(home, state, paths, installed, machine, version, release['team_id'])
    env = dict(SYSTEM, HOME=str(home))
    pinned = official_jcode_identity(jcode)
    current_jcode = pinned if installed['jcode'] == pinned['sha256'] else None
    jcode_text = check_update_tools(paths, state, baseline, env, official=current_jcode)
    confirm_update_path(home, shell, paths, jcode=current_jcode is not None)
    selected = release['version']
    pinned_key, installed_key = (tuple(map(int, value.split('.'))) for value in (selected, version))
    order = (pinned_key > installed_key) - (pinned_key < installed_key)
    if order < 0 or (order == 0 and current_jcode):
        check = 'verified' if previous['pid'] else 'files verified'
        report_update(f'Current (no cutover): {check}', previous, jcode_text, old_origin)
        if order < 0:
            print(f'The installed SAIRN {version} is newer than this Skill’s pinned {selected}; no downgrade.', flush=True)
            print_update_check('installed-newer', freshness)
        elif freshness == 'confirmed':
            print(f'SAIRN {version} is already up to date; no update needed.', flush=True)
            print_update_check('already-current', freshness)
        else:
            print(f'SAIRN {version} matches this Skill’s pin, but whether a newer release exists could not be confirmed;'
                  ' nothing changed.', flush=True)
            print_update_check('current-unconfirmed', freshness)
        return
    report_update('Previous: verified', previous, jcode_text, old_origin)
    work = stage / 'release'
    work.mkdir()
    if order == 0:
        # Same release: only its Jcode is missing or changed, so only Jcode is installed again.
        repair_jcode(jcode, work, machine, home, state, shell, env, paths, installed, old_origin, version)
        print_update_check('repaired', freshness)
        return
    staged = stage_release(release, work, machine, False, jcode=jcode, installed_jcode=paths['jcode'] if current_jcode else None)
    suite = prepare_update(staged, work, machine)
    apply_update(suite, dict(kind='release', tag=release['tag']), work, machine, home, state, shell, env,
                 paths, baseline, installed, old_origin, current_jcode)
    print_update_check('updated', freshness)
    print(f'Release notes: https://github.com/{REPO}/releases/tag/{release["tag"]}', flush=True)


def skill_scope(script_dir, home):
    """A project install has a skills-lock.json listing sairn-init in an ancestor directory."""
    for directory in (script_dir, *script_dir.parents):
        try:
            if 'sairn-init' in json.loads((directory / 'skills-lock.json').read_text()).get('skills', {}):
                return '--project', directory
        except (OSError, ValueError, AttributeError, TypeError):
            continue
    return '--global', home


def refresh_failed(flag, directory, **fields):
    print('Status: skill-refresh-failed', flush=True)
    for key, value in fields.items():
        print(f'{key}: {value}', flush=True)
    print(f'Command: npx skills update sairn sairn-init {flag} -y', flush=True)
    print(f'Directory: {directory}', flush=True)
    sys.exit(1)


def refresh_stage(script, home):
    """Stage 1 of --update: refresh the Skills, then run the refreshed file without reading any of it."""
    flag, directory = skill_scope(script.parent, home)
    npx = shutil.which('npx')
    if npx is None:
        detail = 'npx was not found on PATH'
    else:
        # The skills CLI's exit code and message are not trusted (skills 1.10.1 says "up to date"
        # after a failed global check); stage 2 checks the refreshed pin against main's instead.
        try:
            result = subprocess.run((npx, '--yes', SKILLS_CLI, 'update', 'sairn', 'sairn-init', flag, '-y'),
                                    cwd=directory, env=dict(os.environ, DO_NOT_TRACK='1', DISABLE_TELEMETRY='1'),
                                    stdin=subprocess.DEVNULL, capture_output=True, text=True, errors='replace', timeout=180)
            detail = (result.stderr or result.stdout or '')[-500:] or 'no output'
        except subprocess.TimeoutExpired:
            # Only the direct child was stopped; the skills CLI may still be rewriting the Skill.
            refresh_failed(flag, directory, Detail='The Skill refresh did not finish within 180 seconds and may still be '
                           'changing the Skill files. Wait a minute, then run the update again.')
        except OSError as error:
            detail = f'npx could not run: {error}'
    os.chdir(home)  # the refresh may have replaced the Skill directory this run started in
    os.execve('/bin/bash', ['/bin/bash', str(script), '--update'], dict(os.environ, **{REFRESHED: '1', REFRESH_DETAIL: detail}))


def probe_freshness(local_version):
    """Stage 2 of --update. Only main's version is read: its pin may use a format newer than this parser knows."""
    try:
        result = run('/usr/bin/curl', '-q', '--fail', '--silent', '--show-error', '--proto', '=https', '--connect-timeout', '15',
                     '--max-time', '30', '--max-filesize', '65536', '--', MAIN_PIN, env=network_env(), timeout=35, check=False)
        remote = json.loads(result.stdout).get('version') if result.returncode == 0 else None
    except (OSError, ValueError, AttributeError, subprocess.TimeoutExpired):
        remote = None
    if not matches(VERSION, remote):
        return 'unconfirmed', None
    newer = tuple(map(int, remote.split('.'))) > tuple(map(int, local_version.split('.')))
    return ('stale' if newer else 'confirmed'), remote


def main():
    script = Path(sys.argv[1]).resolve()
    parser = argparse.ArgumentParser(prog='install-macos.sh', allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--yes', action='store_true')
    mode.add_argument('--verify', action='store_true')
    mode.add_argument('--update', action='store_true')
    parser.add_argument('--release-only', action='store_true')
    parser.add_argument('--desktop-only', action='store_true')
    parser.add_argument('--add-to-path', action='store_true')
    args = parser.parse_args(sys.argv[2:])
    require(not args.update or sys.argv[2:] == ['--update'], '--update does not accept additional options')
    require(not args.add_to_path or (args.yes and not args.desktop_only), '--add-to-path requires a full --yes install')
    machine = os.uname().machine
    require(machine in ARCHES, 'unsupported macOS CPU architecture')
    account = pwd.getpwuid(UID)
    home = Path(account.pw_dir)
    require(Path(os.environ.get('HOME', '')) == home and home.resolve() == home, 'use the logged-in GUI user’s physical home directory')
    if args.update and os.environ.get(REFRESHED) != '1':
        refresh_stage(script, home)
    release = read_release_pin(script.with_name('release-pin.json'), machine)
    jcode = read_jcode_pin(script.with_name('jcode-release.json'), machine)
    freshness = None
    if args.update:
        freshness, remote = probe_freshness(release['version'])
        if freshness == 'stale':
            refresh_failed(*skill_scope(script.parent, home), LocalPinVersion=release['version'], RemoteVersion=remote,
                           Detail=os.environ.get(REFRESH_DETAIL, ''))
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
            suite_update(release, jcode, freshness, Path(directory), machine, home, state, account.pw_shell, before)
        return
    if not args.desktop_only and before is None:
        require(not args.verify and not state_exists, 'Runtime state already exists or no Daemon is running; no replacement')
    app = home / 'Applications' / APP
    with tempfile.TemporaryDirectory(prefix='sairn-init-', dir='/private/tmp') as directory:
        stage = Path(directory)
        candidate = stage_release(release, stage, machine, args.desktop_only, jcode=jcode,
                                  installed_jcode=home / '.local/bin/jcode')
        version, team, runtime, staged_app, identity = ready_suite(candidate, stage, machine, args.desktop_only,
                                                                   args.yes and before is None)
        env = dict(SYSTEM, HOME=str(home))
        if not args.desktop_only:
            if home_path(home, app, optional=True):
                require(verify_app(app, machine, version, team) == identity, 'existing Desktop differs; no replacement')
            else:
                require(not args.verify, 'Desktop is not installed')
            before = install_runtime(args, home, account.pw_shell, state, runtime, version, env, before)
        install_desktop(args, home, state, staged_app, machine, version, team, identity, before)
        if args.yes and not args.desktop_only:
            receipt = state / UPDATE_RECEIPT
            if not home_path(home, receipt, stat.S_ISREG, optional=True):
                draft = stage / UPDATE_RECEIPT
                files = {APP: identity, **{name: digest(runtime / name) for name in BINARIES}}
                origin = staged_origin(dict(kind='release', tag=release['tag']), runtime, files)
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
