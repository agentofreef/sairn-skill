#!/bin/bash
set -eu
exec /usr/bin/python3 -I -B - "$@" <<'PY'
import argparse
import ctypes
import errno
import filecmp
import hashlib
import http.client
import json
import os
import plistlib
import pwd
import re
import shutil
import socket
import stat
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager, nullcontext
from pathlib import Path

RUNTIME = "agent-social-runtime"
WORKER = "agent-social-worker"
LABEL = f"com.agentofreef.{RUNTIME}"
MINIMUM = (0, 1, 38)
MINIMUM_ACTIVATION = (0, 1, 47)
MACHINE_LOCK = ("127.0.0.1", 28041)
PROTOCOL_HEADER = "X-Agent-Social-Daemon-Protocol"
DARWIN_LIB = "/usr/lib/libSystem.B.dylib"
SOL_LOCAL, LOCAL_PEERPID, RENAME_EXCL = 0, 0x002, 0x00000004
UID = os.geteuid()
UPDATE_ERRORS = (OSError, ValueError, RuntimeError, http.client.HTTPException, subprocess.TimeoutExpired,
                 plistlib.InvalidFileException, KeyboardInterrupt)


class RuntimeNotReady(RuntimeError):
    pass


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def version(value):
    if not isinstance(value, str) or not re.fullmatch(r"(?:0|[1-9][0-9]{0,19})(?:\.(?:0|[1-9][0-9]{0,19})){2}", value):
        raise ValueError("expected a stable MAJOR.MINOR.PATCH release version")
    return tuple(map(int, value.split(".")))


def absolute(value):
    if not value.startswith("/") or value.startswith("//") or value == "/" or os.path.normpath(value) != value or not value.isprintable():
        raise ValueError("paths must be absolute, normalized and free of control characters")
    return Path(value)


def checked(path, kind, forbidden=0o077, optional=False):
    try:
        entry = path.lstat()
    except FileNotFoundError:
        if optional:
            return None
        raise
    require(kind(entry.st_mode) and entry.st_uid == UID and not entry.st_mode & forbidden
            and (kind != stat.S_ISREG or entry.st_nlink == 1), f"unsafe path: {path}")
    return entry


def executable(path, forbidden=0o077):
    require(checked(path, stat.S_ISREG, forbidden | 0o7000).st_mode & 0o100, f"not executable: {path}")


def command(*args):
    return subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=15,
                          env={"LC_ALL": "C", "PATH": "/usr/bin:/bin:/usr/sbin:/sbin"})


def launchctl(*args):
    return command("/bin/launchctl", *args)


def launch_change(action, *args):
    result = launchctl(action, *args)
    require(result.returncode == 0, f"launchctl {action} failed (exit {result.returncode}); inspect the job before retrying")


@contextmanager
def lifecycle_lock(state):
    path = state / "runtime-lifecycle.lock"
    flags = os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_EXLOCK
    with os.fdopen(os.open(path, flags, 0o600), "rb+") as lock:
        entry = checked(path, stat.S_ISREG)
        require(os.path.samestat(entry, os.fstat(lock.fileno())), "lifecycle lock changed during open")
        yield


def machine_free():
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as reservation:
        try:
            reservation.bind(MACHINE_LOCK)
        except OSError as error:
            if error.errno == errno.EADDRINUSE:
                return False
            raise
    return True


def require_lock_owner(pid):
    address, port = MACHINE_LOCK
    result = command("/usr/sbin/lsof", "-nP", "-a", f"-i4UDP:{port}", "-Fpn")
    fields = result.stdout.splitlines()
    require(result.returncode == 0 and not result.stderr and len(fields) == 3
            and fields[0] == f"p{pid}" and re.fullmatch(r"f[0-9]+", fields[1])
            and fields[2] == f"n{address}:{port}", f"cannot attribute the UDP machine lock to PID {pid}")


def require_idle(state):
    require(machine_free(), "unknown holder of the UDP machine lock (127.0.0.1:28041); no takeover")
    path = state / "daemon.sock"
    if checked(path, stat.S_ISSOCK, optional=True):
        with socket.socket(socket.AF_UNIX) as client:
            client.settimeout(2)
            try:
                client.connect(str(path))
            except (FileNotFoundError, ConnectionRefusedError):
                return
        raise RuntimeError("a daemon socket is still live without a verified launchd job")


def process_exists(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        pass
    return True


def handshake(state, pid, program, release):
    libsystem = ctypes.CDLL(DARWIN_LIB)
    path = ctypes.create_string_buffer(4096)
    require(libsystem.proc_pidpath(pid, path, len(path)) > 0
            and os.path.samefile(os.fsdecode(path.value), program), "running PID does not match the launchd executable")
    endpoint = state / "daemon.sock"
    checked(endpoint, stat.S_ISSOCK)
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(2)
        client.connect(str(endpoint))
        uid, gid = ctypes.c_uint(), ctypes.c_uint()
        peer_pid = int.from_bytes(client.getsockopt(SOL_LOCAL, LOCAL_PEERPID, ctypes.sizeof(ctypes.c_int)), sys.byteorder, signed=True)
        require(peer_pid == pid and libsystem.getpeereid(client.fileno(), ctypes.byref(uid), ctypes.byref(gid)) == 0
                and uid.value == UID, "IPC peer does not match the launchd PID and current user")
        connection = http.client.HTTPConnection("agent-social.local")
        connection.sock = client
        connection.request("GET", "/local/v1/info")
        with connection.getresponse() as response:
            require(response.status == 200 and response.headers.get_all(PROTOCOL_HEADER) == ["1"], "IPC v1 response header is missing or invalid")
            payload = response.read(8193)
    require(len(payload) <= 8192, "IPC info exceeds its response limit")
    info = json.loads(payload)
    require(isinstance(info, dict) and type(info.get("pid")) is int and info["pid"] == pid
            and type(info.get("protocol")) is int and info["protocol"] == 1 and info.get("version") == release
            and isinstance(info.get("instance"), str) and re.fullmatch(r"[A-Za-z0-9-]{1,128}", info["instance"]),
            "IPC v1 info does not match the launchd PID and release")
    require_lock_owner(pid)
    return {key: info[key] for key in ("version", "protocol", "pid", "instance")}


class Service:
    def __init__(self, state):
        checked(state, stat.S_ISDIR)
        require(len(os.fsencode(state / "daemon.sock")) < 104, "state directory is too long for the macOS Unix socket")
        self.state = state
        self.releases = state / "runtime-releases"
        self.legacy_releases = state / "nsh-releases"
        digest = hashlib.sha256(f"{UID}\0{state}".encode()).hexdigest()[:32]
        self.label = f"{LABEL}.{digest}"
        self.domain = f"gui/{UID}"
        self.target = f"{self.domain}/{self.label}"
        library = Path(pwd.getpwuid(UID).pw_dir) / "Library"
        self.manual = library / "Application Support" / "agent-social" / "runtime-services" / f"{self.label}.plist"
        self.login = library / "LaunchAgents" / self.manual.name

    def definition(self, program):
        return {"Label": self.label, "ProgramArguments": [str(program), "serve", "--state-dir", str(self.state)],
                "KeepAlive": {"SuccessfulExit": False}, "ThrottleInterval": 10, "ExitTimeOut": 10}

    def read_definition(self, path):
        checked(path.parent, stat.S_ISDIR, 0o022, optional=True)
        entry = checked(path, stat.S_ISREG, optional=True)
        if entry is None:
            return None
        require(entry.st_size <= 65536, f"unexpected launchd definition: {path}")
        contents = plistlib.loads(path.read_bytes())
        args = contents.get("ProgramArguments", []) if isinstance(contents, dict) else []
        require(isinstance(args, list) and len(args) == 4 and isinstance(args[0], str), f"unexpected launchd definition: {path}")
        program = absolute(args[0])
        if program.parent == self.state and program.name.startswith(f"{RUNTIME}-"):
            release = program.name[len(RUNTIME) + 1:]
        elif program.parent.parent in (self.releases, self.legacy_releases) and program.name == RUNTIME:
            checked(program.parent.parent, stat.S_ISDIR)
            checked(program.parent, stat.S_ISDIR)
            release = program.parent.name
        else:
            raise RuntimeError(f"unrecognized runtime path referenced by {path}")
        version(release)
        require(contents == self.definition(program), f"unexpected launchd definition: {path}")
        executable(program)
        return (program, release)

    def installed(self):
        manual, login = self.read_definition(self.manual), self.read_definition(self.login)
        require(not (manual and login and manual != login), "manual and login service definitions disagree")
        return manual or login, login is not None

    def require_fresh_registration(self, prepared=None):
        if prepared is not None:
            require(self.read_definition(self.manual) == (prepared, prepared.parent.name),
                    "--fresh-only Runtime registration changed before bootstrap")
        for definition in (self.manual, self.login):
            if checked(definition.parent, stat.S_ISDIR, 0o022, optional=True):
                require(not any(path.name.startswith(LABEL) and path.suffix == ".plist"
                                and not (prepared is not None and path == self.manual)
                                for path in definition.parent.iterdir()),
                    "--fresh-only refuses an existing Runtime registration")
        domain = launchctl("print", self.domain)
        require(domain.returncode == 0, "cannot check the GUI domain for existing Runtime jobs")
        require(LABEL not in domain.stdout, "--fresh-only refuses an existing Runtime launchd job")

    def pid(self, program):
        result = launchctl("print", self.target)
        if result.returncode == 113:
            return None
        require(result.returncode == 0, f"cannot inspect launchd job {self.target} (exit {result.returncode})")
        output = result.stdout
        pairs = re.findall(r"(?m)^\t(path|program|state|pid) = ([^\n]+)$", output)
        fields = dict(pairs)
        arguments = re.findall(r"(?m)^\targuments = \{\n((?:\t\t[^\n]*\n)+)\t\}$", output)
        require(program is not None and len(fields) == len(pairs) and fields.get("path") in (str(self.manual), str(self.login))
                and fields.get("program") == str(program) and len(arguments) == 1
                and [line[2:] for line in arguments[0].splitlines()] == self.definition(program)["ProgramArguments"]
                and "state" in fields, "launchd job does not match the expected definition and arguments")
        if fields["state"] != "running":
            return 0
        require(re.fullmatch(r"[1-9][0-9]*", fields.get("pid", "")), "launchd did not report a stable running PID")
        return int(fields["pid"])

    def require_enabled(self):
        result = launchctl("print-disabled", self.domain)
        disabled = re.search(r"^\tdisabled services = \{\n(.*?)^\t\}$", result.stdout, re.M | re.S)
        require(result.returncode == 0 and disabled, "cannot verify launchd startup policy")
        entry = re.search(rf'^\s*"{re.escape(self.label)}" => ([^\n]+)$', disabled[1], re.M)
        require(not entry or entry[1] in ("enabled", "false"), "runtime is disabled in launchd; refusing to change startup policy")

    def require_only_registration(self):
        for path in (self.manual, self.login):
            if checked(path.parent, stat.S_ISDIR, 0o022, optional=True):
                require(not any(other != path for other in path.parent.glob(f"{LABEL}*.plist")),
                        "another Runtime registration exists; refusing update")
        domain = launchctl("print", self.domain)
        labels = {label.removesuffix(".plist") for label in re.findall(rf"{re.escape(LABEL)}[.\w-]*", domain.stdout)}
        require(domain.returncode == 0 and labels <= {self.label}, "another Runtime job exists or the GUI domain could not be verified")

    def verify(self, program, release, previous_instance=None, wait=False):
        deadline = time.monotonic() + (20 if wait else 0)
        while True:
            pid = self.pid(program)
            if pid:
                try:
                    info = handshake(self.state, pid, program, release)
                except (FileNotFoundError, ConnectionRefusedError, ProcessLookupError):
                    pass
                else:
                    require(info["instance"] != previous_instance and self.pid(program) == pid,
                            "launchd/IPC instance changed or the previous instance is still running")
                    return info
            if time.monotonic() >= deadline:
                raise RuntimeNotReady("expected launchd job never completed its IPC v1 handshake")
            time.sleep(0.25)


def write_definition(path, contents, *, exclusive=False):
    with tempfile.TemporaryDirectory(prefix=".runtime-plist-", dir=path.parent) as directory:
        temporary = Path(directory) / path.name
        temporary.write_bytes(plistlib.dumps(contents))
        if exclusive:
            publish_new(temporary, path)
        else:
            os.replace(temporary, path)


def publish_new(source, destination):
    rename = ctypes.CDLL(DARWIN_LIB, use_errno=True).renamex_np
    if rename(os.fsencode(source), os.fsencode(destination), RENAME_EXCL) != 0:
        raise OSError(ctypes.get_errno(), f"could not publish to {destination}")


def verify_worker_version(path, release):
    if version(release) >= MINIMUM_ACTIVATION:
        reported = command(str(path), "--version")
        require(reported.returncode == 0 and reported.stdout.splitlines() == [f"{WORKER} {release}"],
                f"paired worker did not report the exact release version {release}; preview and legacy workers cannot be activated")


def require_same_pair(source, installed, mismatch):
    filecmp.clear_cache()
    for name in (RUNTIME, WORKER):
        executable(installed / name)
        require(filecmp.cmp(source / name, installed / name, shallow=False), mismatch.format(name=name))


def send_update(channel, phase, **fields):
    channel.write(json.dumps(dict(phase=phase, **fields)).encode() + b"\n")
    channel.flush()


def stopped_identity(release):
    return dict(version=release, pid=None, protocol=None, instance=None)


def stop_job(service, program, pid):
    launch_change("bootout", service.target)
    deadline = time.monotonic() + 20
    while service.pid(program) is not None or (pid and process_exists(pid)):
        require(time.monotonic() < deadline, "previous launchd job or PID did not exit")
        time.sleep(0.25)


def update_copy(source, destination):
    result = command("/usr/bin/ditto", "--qtn", source, destination)
    require(result.returncode == 0, f"could not stage {destination.name} with its original attributes")
    original = command("/usr/bin/xattr", "-px", "com.apple.quarantine", source)
    if original.returncode == 0:
        copied = command("/usr/bin/xattr", "-px", "com.apple.quarantine", destination)
        require(copied.returncode == 0 and copied.stdout == original.stdout,
                f"quarantine did not survive copying {destination.name}")


def managed_update(service, stage, release, program, installed, previous, old_info, channel):
    old_program, old_release = previous
    service.require_only_registration()
    service.releases.mkdir(mode=0o700, exist_ok=True)
    service.manual.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    recovery = Path(tempfile.mkdtemp(prefix=".sairn-update-", dir=service.releases))
    pending = recovery / release
    if not installed:
        pending.mkdir(mode=0o700)
        for name in (RUNTIME, WORKER):
            update_copy(stage / name, pending / name)
        require_same_pair(stage, pending, "copy of staged {name} changed before update")
    originals = {}
    for kind, path in (("manual", service.manual), ("login", service.login)):
        if service.read_definition(path) is not None:
            original = recovery / f"{kind}.plist"
            update_copy(path, original)
            originals[path] = original
    require(originals and service.installed() == (previous, service.login in originals), "previous startup definition changed before update")
    if old_info:
        require(service.verify(*previous) == old_info, "previous Runtime changed before update")
    else:
        require(service.pid(old_program) is None, "previously stopped Runtime appeared before update")
    print(f"Runtime recovery files: {recovery}", flush=True)
    new_files, new_definitions, bootstrap_attempted = False, [], False
    info = None
    try:
        if old_info:
            stop_job(service, old_program, old_info["pid"])
        require_idle(service.state)
        send_update(channel, "stopped")
        require(channel.readline(16) == b"ok\n", "installer did not approve publishing the staged Runtime")
        if not installed:
            publish_new(pending, program.parent)
            new_files = True
        for path in (service.manual, service.login):
            original = originals.get(path)
            require((service.read_definition(path) is None if original is None else path.read_bytes() == original.read_bytes()),
                    "startup definition changed during update")
            if path == service.manual or original:
                write_definition(path, service.definition(program), exclusive=original is None)
                new_definitions.append(path)
        require_idle(service.state)
        service.require_enabled()
        bootstrap_attempted = True
        launch_change("bootstrap", service.domain, str(service.manual))
        info = service.verify(program, release, old_info["instance"] if old_info else None, wait=True)
        send_update(channel, "activated", info=info)
        require(channel.readline(16) == b"ok\n", "installer did not confirm the installed candidate")
        if not old_info:
            stop_job(service, program, info["pid"])
            require_idle(service.state)
        else:
            require(service.verify(program, release) == info, "candidate Runtime changed during installed verification")
    except UPDATE_ERRORS as error:
        try:
            if bootstrap_attempted:
                pid = service.pid(program)
                if pid is not None:
                    stop_job(service, program, pid)
                require(not info or not process_exists(info["pid"]), "candidate PID did not exit before recovery")
                old_pid = None
            else:
                old_pid = service.pid(old_program)
                require(old_pid is None or (old_info and old_pid == old_info["pid"]), "previous job changed during recovery")
            for path in reversed(new_definitions):
                require(service.read_definition(path) == (program, release), "startup definition changed before recovery")
                original = originals.get(path)
                if original:
                    with tempfile.TemporaryDirectory(prefix=".runtime-restore-", dir=path.parent) as directory:
                        copy = Path(directory) / path.name
                        update_copy(original, copy)
                        os.replace(copy, path)
                else:
                    publish_new(path, recovery / "candidate-manual.plist")
            if new_files:
                require_same_pair(stage, program.parent, "installed {name} changed before recovery")
                publish_new(program.parent, pending)
            send_update(channel, "restore")
            require(channel.readline(16) == b"ok\n", "installer did not confirm restoring the previous app and tools")
            require(service.installed() == (previous, service.login in originals), "previous startup policy was not restored")
            for path in (service.manual, service.login):
                original = originals.get(path)
                require((service.read_definition(path) is None if original is None else path.read_bytes() == original.read_bytes()),
                        "previous startup definition was not restored")
            if not old_info:
                require(service.pid(old_program) is None, "previously stopped Runtime appeared during recovery")
                require_idle(service.state)
                restored = stopped_identity(old_release)
            elif old_pid is None:
                require(not process_exists(old_info["pid"]), "previous PID did not exit before recovery")
                require_idle(service.state)
                service.require_enabled()
                launch_change("bootstrap", service.domain, str(next(iter(originals))))
                restored = service.verify(old_program, old_release, old_info["instance"], wait=True)
            else:
                restored = service.verify(*previous)
                require(restored == old_info, "previous IPC instance changed during recovery")
        except UPDATE_ERRORS as recovery_error:
            raise RuntimeError(f"{error}; recovery unconfirmed: {recovery_error}; keep backups at {recovery}") from recovery_error
        send_update(channel, "restored", info=restored, reason=str(error), rejected=isinstance(error, RuntimeNotReady))
        return
    send_update(channel, "done", info=info, stopped=old_info is None)


def activate(service, stage, release, dry_run, relocate_legacy=False, *, fresh_only=False, update=None):
    require(not (relocate_legacy and fresh_only), "--fresh-only cannot be used with --relocate-legacy")
    checked(stage, stat.S_ISDIR, 0o022)
    for name in (RUNTIME, WORKER):
        executable(stage / name, 0o022)
    require(not filecmp.cmp(stage / RUNTIME, stage / WORKER, shallow=False), "staged worker cannot be the daemon binary")
    if not relocate_legacy:
        reported = command(str(stage / RUNTIME), "--version")
        require(reported.returncode == 0 and reported.stdout.splitlines() == [f"{RUNTIME} {release}"],
                f"staged runtime did not report the exact requested version {release}")
        verify_worker_version(stage / WORKER, release)
    with nullcontext() if dry_run else lifecycle_lock(service.state):
        if fresh_only:
            service.require_fresh_registration()
            previous, login = None, False
        else:
            previous, login = service.installed()
        old_program, old_release = previous or (None, None)
        require(old_release is None or version(release) >= version(old_release), f"refusing runtime downgrade from {old_release} to {release}")
        checked(service.releases, stat.S_ISDIR, optional=True)
        reuse_legacy = (old_program is not None and old_release == release
                        and old_program.parent.parent == service.legacy_releases)
        if relocate_legacy:
            require(reuse_legacy, "relocation requires the exact installed legacy Rust release")
            require_same_pair(stage, old_program.parent, "staged {name} differs from the installed legacy pair")
            reuse_legacy = False
        destination = old_program.parent if reuse_legacy else service.releases / release
        program = destination / RUNTIME
        installed = checked(destination, stat.S_ISDIR, optional=not reuse_legacy)
        if installed:
            require_same_pair(stage, destination, f"installed {{name}} differs from the staged {release}; stage a newer version")
        old_pid = service.pid(old_program)
        require(not fresh_only or old_pid is None, "--fresh-only requires an unloaded Runtime launchd job")
        require(old_pid != 0, "launchd job is loaded without a verifiable running PID; resolve it before activation")
        old_info = service.verify(old_program, old_release) if old_pid else None
        require(not relocate_legacy or old_info is not None, "relocation requires the verified running legacy Rust job")
        if relocate_legacy:
            verify_worker_version(old_program.with_name(WORKER), release)
        if old_info:
            require(old_info["pid"] == old_pid, "previous launchd PID changed during verification")
        else:
            require_idle(service.state)
        if update is not None:
            raw = update.readline(8193)
            require(raw.endswith(b"\n") and len(raw) <= 8192 and previous is not None
                    and json.loads(raw) == (old_info or stopped_identity(old_release)),
                    "managed update requires the same verified Runtime and launchd state")
            require(version(release) > version(old_release), "managed update must advance the existing Runtime version")
            service.require_enabled()
            managed_update(service, stage, release, program, installed, previous, old_info, update)
            return
        if old_program == program and old_info:
            print(f"Already active: {json.dumps(old_info, sort_keys=True)}")
            return
        service.require_enabled()
        if dry_run:
            print(f"Dry run: would activate {service.target} at {program} ({release}); preserve login startup={login}")
            print(f"Previous verified IPC v1 info: {json.dumps(old_info, sort_keys=True)}")
            return

        if not installed:
            service.releases.mkdir(mode=0o700, exist_ok=True)
        service.manual.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        staging = (nullcontext() if installed else
                   tempfile.TemporaryDirectory(prefix=".runtime-stage-", dir=service.releases))
        with staging as directory:
            if not installed:
                pending = Path(directory) / release
                pending.mkdir(mode=0o700)
                for name in (RUNTIME, WORKER):
                    shutil.copyfile(stage / name, pending / name)
                    (pending / name).chmod(0o700)
                if not relocate_legacy:
                    staged = command(str(pending / RUNTIME), "--version")
                    require(staged.returncode == 0 and staged.stdout == reported.stdout, "copied runtime version did not match staging")
            require(service.pid(old_program) == old_pid, "launchd job changed before handoff")
            if old_info:
                require(service.verify(old_program, old_release) == old_info, "previous IPC instance changed before handoff")
                if relocate_legacy:
                    require_same_pair(destination if installed else pending, old_program.parent,
                                      "publication {name} differs from the installed legacy pair")
                stop_job(service, old_program, old_pid)
            if fresh_only:
                service.require_fresh_registration()
            require_idle(service.state)
            if not installed:
                publish_new(pending, destination)
            contents = service.definition(program)
            write_definition(service.manual, contents, exclusive=fresh_only)
            if login:
                write_definition(service.login, contents)
        if fresh_only:
            service.require_fresh_registration(program)
        require_idle(service.state)
        launch_change("bootstrap", service.domain, str(service.manual))
        info = service.verify(program, release, old_info["instance"] if old_info else None, wait=True)
        print(f"Activated {service.target}: {json.dumps(info, sort_keys=True)}")


def main():
    parser = argparse.ArgumentParser(prog="activate-rust-runtime-macos.sh", description="Activate or verify the per-user macOS Rust Runtime launchd service.")
    modes = parser.add_subparsers(dest="mode", required=True)
    for name in ("activate", "verify"):
        mode = modes.add_parser(name)
        mode.add_argument("--version", required=True)
        mode.add_argument("--state-dir", type=absolute, required=True)
        if name == "verify":
            mode.add_argument("--stopped", action="store_true", help="verify a saved definition without starting its Runtime")
        if name == "activate":
            mode.add_argument("--stage-dir", type=absolute, required=True)
            operation = mode.add_mutually_exclusive_group()
            operation.add_argument("--relocate-legacy", action="store_true",
                                   help="move the verified running Rust pair to the current layout at the same version")
            operation.add_argument("--fresh-only", action="store_true",
                                   help="refuse existing Runtime registrations, launchd jobs, or a live Daemon")
            operation.add_argument("--managed-update-fd", type=int,
                                   help="coordinate an installer update and recovery over an inherited private socket")
            consent = mode.add_mutually_exclusive_group(required=True)
            consent.add_argument("--dry-run", action="store_true")
            consent.add_argument("--yes", action="store_true")
    args = parser.parse_args()
    require(sys.platform == "darwin" and UID != 0, "run as the owning macOS GUI user, without sudo")
    require(version(args.version) >= MINIMUM, "Rust Runtime verification requires version 0.1.38 or later")
    if args.mode == "activate":
        require(version(args.version) >= MINIMUM_ACTIVATION,
                "new activations require a matched Rust release (0.1.47 or later)")
    os.umask(0o077)
    service = Service(args.state_dir)
    if args.mode == "activate":
        if args.managed_update_fd is not None:
            require(args.yes and args.managed_update_fd > 2, "managed update requires --yes and an inherited socket")
            with socket.socket(fileno=args.managed_update_fd) as connection:
                require(connection.family == socket.AF_UNIX and connection.getsockopt(socket.SOL_SOCKET, socket.SO_TYPE) == socket.SOCK_STREAM,
                        "managed update requires a private Unix stream socket")
                connection.settimeout(600)
                with connection.makefile("rwb") as channel:
                    activate(service, args.stage_dir, args.version, False, update=channel)
        else:
            activate(service, args.stage_dir, args.version, args.dry_run, args.relocate_legacy, fresh_only=args.fresh_only)
    else:
        previous, _ = service.installed()
        require(previous in ((service.releases / args.version / RUNTIME, args.version),
                             (service.legacy_releases / args.version / RUNTIME, args.version)),
                "the exact requested Rust Runtime version is not activated")
        program, _ = previous
        executable(program.with_name(WORKER))
        verify_worker_version(program.with_name(WORKER), args.version)
        if args.stopped:
            service.require_only_registration()
            require(service.pid(program) is None, "expected the previously stopped Runtime to be unloaded")
            require_idle(service.state)
            info = stopped_identity(args.version)
        else:
            info = service.verify(program, args.version)
        print(f"Verified {service.target}: {json.dumps(info, sort_keys=True)}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, ValueError, plistlib.InvalidFileException, http.client.HTTPException, subprocess.TimeoutExpired) as error:
        sys.exit(f"Rust Runtime cutover refused or unconfirmed: {error}")
PY
