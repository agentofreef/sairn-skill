import errno
import io
import json
import os
import tempfile
from contextlib import redirect_stdout
from pathlib import Path
from types import ModuleType, SimpleNamespace


SCRIPT = Path(__file__).resolve().with_name("activate-rust-runtime-macos.sh")
RELEASE = "0.1.52"


def load_installer():
    shell, marker, body = SCRIPT.read_text().partition("<<'PY'\n")
    assert marker and body.endswith("\nPY\n")
    installer = ModuleType("installer_fixture")
    exec(compile("\n" * (shell.count("\n") + 1) + body[:-3], str(SCRIPT), "exec"), vars(installer))
    return installer


def snapshot(root):
    return {path: (entry.st_mode, entry.st_ino, entry.st_ctime_ns)
            for path in root.rglob("*") for entry in (path.stat(),)}


def relocation(root, *, dry_run=False, change=None):
    installer = load_installer()
    installer.pwd = SimpleNamespace(getpwuid=lambda uid: SimpleNamespace(pw_dir=str(root)))
    state = root / "state"
    state.mkdir(parents=True)
    service = installer.Service(state)
    legacy = service.legacy_releases / RELEASE
    destination = service.releases / RELEASE
    stage = destination if change == "stale-mtime" else root / "stage"
    old_program, new_program = legacy / installer.RUNTIME, destination / installer.RUNTIME
    pair = {installer.RUNTIME: b"fixture daemon", installer.WORKER: b"fixture worker"}
    for directory in (legacy, stage):
        directory.mkdir(parents=True)
        for name, contents in pair.items():
            (directory / name).write_bytes(contents)
            (directory / name).chmod(0o700)
    if change == "mismatch":
        (stage / installer.WORKER).write_bytes(b"mismatched executable")
    for definition in (service.manual, service.login):
        definition.parent.mkdir(parents=True)
        installer.write_definition(definition, service.definition(old_program))

    active = old_program
    events = []

    def pid(program):
        if active is None:
            return None
        assert program == active
        return 101 if active == old_program else 102

    def handshake(state_dir, reported_pid, program, release):
        assert state_dir == state and reported_pid == pid(program) and release == RELEASE
        instance = "old-ipc" if program == old_program else "new-ipc"
        if change == "stale-mtime" and instance == "old-ipc" and instance in events:
            target = stage / installer.WORKER
            assert installer.filecmp.cmp(target, legacy / installer.WORKER, shallow=False)
            before = target.stat()
            target.write_bytes(pair[installer.WORKER].upper())
            os.utime(target, ns=(before.st_atime_ns, before.st_mtime_ns))
            assert (target.stat().st_size, target.stat().st_mtime_ns) == (before.st_size, before.st_mtime_ns)
        events.append(instance)
        return dict(pid=reported_pid, protocol=1, version=release, instance=instance)

    def command(path, option):
        assert path == str(legacy / installer.WORKER) and option == "--version"
        events.append("legacy-worker-version")
        return SimpleNamespace(returncode=0, stdout=f"{installer.WORKER} {RELEASE}\n")

    def launch_change(action, *args):
        nonlocal active
        try:
            with installer.lifecycle_lock(state):
                raise AssertionError("handoff did not hold the lifecycle lock")
        except BlockingIOError:
            pass
        events.append(action)
        if action == "bootout":
            assert args == (service.target,) and active == old_program
            active = None
        else:
            assert action == "bootstrap" and args == (service.domain, str(service.manual)) and active is None
            for definition in (service.manual, service.login):
                assert service.read_definition(definition) == (new_program, RELEASE)
            active = new_program

    def process_exists(reported_pid):
        assert reported_pid == 101 and active is None
        events.append("old-pid-exited")
        return False

    installer.handshake = handshake
    installer.command = command
    installer.launch_change = launch_change
    installer.machine_free = lambda: active is None
    installer.process_exists = process_exists
    service.pid = pid
    service.require_enabled = lambda: None

    refusal = {"mismatch": "staged agent-social-worker differs",
               "stale-mtime": "publication agent-social-worker differs"}.get(change)
    before = snapshot(root) if dry_run else None
    output = io.StringIO()
    with redirect_stdout(output):
        try:
            installer.activate(service, stage, RELEASE, dry_run, relocate_legacy=True)
        except RuntimeError as error:
            assert refusal and refusal in str(error), error
        else:
            assert refusal is None, f"expected refusal: {refusal}"
    if dry_run:
        assert snapshot(root) == before and active == old_program
        assert events == ([] if refusal else ["old-ipc", "legacy-worker-version"])
        assert ("Dry run:" in output.getvalue()) == (refusal is None)
    elif refusal:
        assert active == old_program and events == ["old-ipc", "legacy-worker-version", "old-ipc"]
        assert service.installed() == ((old_program, RELEASE), True)
    else:
        assert active == new_program and '"instance": "new-ipc"' in output.getvalue()
        assert events == ["old-ipc", "legacy-worker-version", "old-ipc", "bootout", "old-pid-exited", "bootstrap", "new-ipc"]
        for name, contents in pair.items():
            assert (destination / name).read_bytes() == (legacy / name).read_bytes() == contents


def fresh_activation(root, case):
    installer = load_installer()
    installer.pwd = SimpleNamespace(getpwuid=lambda uid: SimpleNamespace(pw_dir=str(root)))
    state, stage = root / "state", root / "stage"
    state.mkdir(parents=True)
    stage.mkdir()
    service = installer.Service(state)
    program = service.releases / RELEASE / installer.RUNTIME
    other_login = service.login.with_name(f"{installer.LABEL}.older.plist")
    for name in (installer.RUNTIME, installer.WORKER):
        (stage / name).write_text(name)
        (stage / name).chmod(0o700)

    events = []
    dry_run = case in ("preview", "changed-after-preview")
    staged_pair = case in ("success", "changed-before-bootstrap")
    if staged_pair:
        program.parent.mkdir(parents=True)
        for path in stage.iterdir():
            destination = program.parent / path.name
            destination.write_bytes(path.read_bytes())
            destination.chmod(0o700)

    def assert_locked():
        if dry_run:
            assert not (state / "runtime-lifecycle.lock").exists()
            return
        try:
            with installer.lifecycle_lock(state):
                raise AssertionError("fresh checks or launch ran without the lifecycle lock")
        except BlockingIOError:
            pass

    def register(path):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("existing registration")

    def launchctl(action, target):
        assert_locked()
        if action == "print-disabled":
            if case == "changed-under-lock":
                register(service.login)
            return SimpleNamespace(returncode=0, stdout="\tdisabled services = {\n\t}\n")
        assert action == "print"
        if target == service.domain:
            events.append("domain")
            return SimpleNamespace(returncode=0, stdout=f"{installer.LABEL}.legacy" if case == "existing-job" else "empty")
        assert target == service.target
        if case == "job-loaded" or (case == "job-appeared" and events.count("target")):
            return SimpleNamespace(returncode=0, stdout="\tstate = not running\n")
        events.append("target")
        return SimpleNamespace(returncode=113, stdout="")

    def launch_change(action, *args):
        assert_locked()
        assert case == "success" and action == "bootstrap" and args == (service.domain, str(service.manual))
        assert service.installed() == ((program, RELEASE), False)
        events.append(action)

    def verify(found, version, previous_instance=None, wait=False):
        assert (found, version, previous_instance, wait) == (program, RELEASE, None, True)
        return dict(pid=23, protocol=1, version=version, instance="new-ipc")

    installer.launchctl = launchctl
    installer.launch_change = launch_change
    installer.machine_free = lambda: case != "busy-machine"
    installer.command = lambda path, option: SimpleNamespace(returncode=0, stdout=f"{Path(path).name} {RELEASE}\n")
    service.verify = verify
    write_definition = installer.write_definition

    def write_race(path, contents, *, exclusive):
        if case == "publication-race":
            register(path)
        write_definition(path, contents, exclusive=exclusive)
        if case == "changed-before-bootstrap":
            register(other_login)

    if case in ("publication-race", "changed-before-bootstrap"):
        installer.write_definition = write_race
    if case == "existing-manual":
        register(service.manual)
    elif case == "other-state-login":
        register(other_login)
    elif case == "relocate-conflict":
        try:
            installer.activate(service, stage, RELEASE, False, relocate_legacy=True, fresh_only=True)
        except RuntimeError as error:
            assert "cannot be used with --relocate-legacy" in str(error), error
        else:
            raise AssertionError("allowed --fresh-only with --relocate-legacy")
        assert events == [] and not (state / "runtime-lifecycle.lock").exists()
        return

    refusal = {"existing-manual": "existing Runtime registration", "other-state-login": "existing Runtime registration",
               "changed-after-preview": "existing Runtime registration", "changed-under-lock": "existing Runtime registration",
               "changed-before-bootstrap": "existing Runtime registration", "existing-job": "existing Runtime launchd job",
               "job-loaded": "launchd job does not match", "job-appeared": "launchd job does not match",
               "busy-machine": "no takeover"}.get(case)
    output = io.StringIO()
    with redirect_stdout(output):
        if dry_run:
            before = snapshot(root)
            installer.activate(service, stage, RELEASE, True, fresh_only=True)
            assert snapshot(root) == before
            assert output.getvalue().splitlines()[0].endswith("preserve login startup=False")
            assert output.getvalue().splitlines()[1] == "Previous verified IPC v1 info: null"
            if case == "preview":
                return
            dry_run = False
            register(service.login)
        try:
            if case == "lock-held":
                with installer.lifecycle_lock(state):
                    installer.activate(service, stage, RELEASE, False, fresh_only=True)
            else:
                installer.activate(service, stage, RELEASE, False, fresh_only=True)
        except RuntimeError as error:
            assert refusal and refusal in str(error), error
        except OSError as error:
            assert (case, error.errno) in (("publication-race", errno.EEXIST), ("lock-held", errno.EWOULDBLOCK)), error
        else:
            assert case == "success"
    if case == "success":
        assert events == ["domain", "target", "target", "domain", "domain", "bootstrap"]
        assert '"instance": "new-ipc"' in output.getvalue()
        assert not service.login.exists()
    else:
        assert "bootstrap" not in events
        if case in ("publication-race", "existing-manual"):
            assert service.manual.read_text() == "existing registration"
        elif case == "changed-before-bootstrap":
            assert service.installed() == ((program, RELEASE), False)
            assert other_login.read_text() == "existing registration"
        else:
            assert not service.manual.exists()
        if case == "lock-held":
            assert events == []
        elif case not in ("publication-race", "changed-before-bootstrap"):
            assert not program.exists()


def update_activation(root, case):
    installer = load_installer()
    installer.pwd = SimpleNamespace(getpwuid=lambda uid: SimpleNamespace(pw_dir=str(root)))
    state, stage = root / "state", root / "stage"
    newer = "0.1.53"
    state.mkdir(parents=True)
    stage.mkdir()
    service = installer.Service(state)
    old_dir, candidate_dir = service.releases / RELEASE, service.releases / newer
    old_dir.mkdir(parents=True)
    for directory in (old_dir, stage):
        for name in (installer.RUNTIME, installer.WORKER):
            executable = directory / name
            executable.write_text(f"{name} {RELEASE if directory == old_dir else newer}\n")
            executable.chmod(0o700)
    old_program, candidate = old_dir / installer.RUNTIME, candidate_dir / installer.RUNTIME
    stopped = case.startswith("stopped-")
    definitions = [service.manual] if stopped or case == "manual-success" else [service.manual, service.login]
    for definition in definitions:
        definition.parent.mkdir(parents=True)
        installer.write_definition(definition, service.definition(old_program))
    original_plists = [definition.read_bytes() for definition in definitions]
    data = state / "data.sqlite"
    data.write_bytes(b"live state")
    old_info = dict(pid=101, protocol=1, version=RELEASE, instance="old")
    active, instance = None if stopped else old_program, old_info
    events = []

    def verify(program, release, previous_instance=None, wait=False):
        assert program == active
        if program == candidate and case == "candidate-crash":
            raise installer.RuntimeNotReady("candidate failed its handshake")
        if program == old_program and case == "unconfirmed-recovery" and instance is not old_info:
            raise installer.RuntimeNotReady("previous Runtime failed its handshake")
        assert instance["version"] == release and instance["instance"] != previous_instance
        return instance

    def launch_change(action, *args):
        nonlocal active, instance
        try:
            with installer.lifecycle_lock(state):
                raise AssertionError("update did not hold its lifecycle lock")
        except BlockingIOError:
            pass
        events.append(action)
        if action == "bootout":
            assert args == (service.target,) and active is not None
            active = None
        else:
            assert args == (service.domain, str(service.manual)) and active is None
            previous, login = service.installed()
            assert login == (service.login in definitions)
            program, release = previous
            if program == candidate and case == "policy-denial":
                raise RuntimeError("launchctl bootstrap permission denied")
            instance = dict(pid=102 if program == candidate else 103, protocol=1, version=release,
                            instance="candidate" if program == candidate else "restored")
            active = program
            if program == candidate:
                data.write_bytes(b"new live state")

    class Channel:
        def readline(self, size):
            if not events:
                return json.dumps(installer.stopped_identity(RELEASE) if stopped else old_info).encode() + b"\n"
            return b"failed\n" if events[-1] == "activated" and case in ("smoke-failure", "unconfirmed-recovery", "stopped-smoke-failure") else b"ok\n"

    def send_update(channel, phase, **fields):
        events.append(phase)
        if phase == "restored":
            assert fields["info"]["instance"] == (None if stopped else "restored")
            assert fields["rejected"] == (case == "candidate-crash")

    real_command = installer.command
    installer.command = lambda path, *args: (SimpleNamespace(returncode=0, stdout=Path(path).read_text())
                                              if args == ("--version",) else real_command(path, *args))
    installer.launchctl = lambda *args: SimpleNamespace(returncode=0, stdout=service.label)
    installer.launch_change = launch_change
    installer.process_exists = lambda pid: False
    installer.machine_free = lambda: active is None
    installer.send_update = send_update
    service.verify = verify
    service.require_enabled = lambda: None
    service.pid = lambda program: instance["pid"] if active == program else None
    with redirect_stdout(io.StringIO()):
        try:
            installer.activate(service, stage, newer, False, update=Channel())
        except RuntimeError as error:
            assert case == "unconfirmed-recovery" and "recovery unconfirmed" in str(error), error
        else:
            assert case != "unconfirmed-recovery"
    assert events[:2 if stopped else 3] == (["stopped", "bootstrap"] if stopped else ["bootout", "stopped", "bootstrap"])
    if case.endswith("success"):
        assert events[-2:] == (["bootout", "done"] if stopped else ["activated", "done"])
        assert active == (None if stopped else candidate) and candidate_dir.exists()
    else:
        assert "restore" in events and active == (None if stopped else old_program) and not candidate_dir.exists()
        assert (events[-1] == "restored") == (case != "unconfirmed-recovery")
        assert [definition.read_bytes() for definition in definitions] == original_plists
    assert old_program.exists()
    assert data.read_bytes() == (b"live state" if case == "policy-denial" else b"new live state")


if __name__ == "__main__":
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="sairn-relocate-", dir="/tmp") as directory:
        root = Path(directory).resolve()
        relocation(root / "dry", dry_run=True)
        relocation(root / "mismatch", dry_run=True, change="mismatch")
        relocation(root / "stale", change="stale-mtime")
        relocation(root / "handoff")
        cases = ("preview", "success", "existing-manual", "other-state-login", "existing-job", "job-loaded",
                 "job-appeared", "busy-machine", "changed-after-preview", "changed-under-lock", "publication-race",
                 "changed-before-bootstrap", "lock-held", "relocate-conflict")
        for case in cases:
            fresh_activation(root / case, case)
        updates = ("manual-success", "login-success", "candidate-crash", "policy-denial", "smoke-failure", "unconfirmed-recovery",
                   "stopped-success", "stopped-smoke-failure")
        for case in updates:
            update_activation(root / case, case)
    print("SAIRN Runtime relocation fixture passed (4 cases)")
    print(f"SAIRN Runtime fresh-only fixture passed ({len(cases)} cases)")
    print(f"SAIRN Runtime managed update fixture passed ({len(updates)} cases)")
