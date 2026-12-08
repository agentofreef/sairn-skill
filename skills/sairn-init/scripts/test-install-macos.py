import hashlib
import io
import json
import plistlib
import stat
import sys
import tarfile
import tempfile
import types
import unittest
import zipfile
from contextlib import redirect_stderr
from pathlib import Path
from unittest.mock import patch

SCRIPT = Path(__file__).with_name('install-macos.sh')
SHELL, CODE = SCRIPT.read_text().split("<<'PY'\n", 1)
installer = types.ModuleType('installer')
exec(compile('\n' * SHELL.count('\n') + CODE.rsplit('\nPY', 1)[0], str(SCRIPT), 'exec'), vars(installer))
VERSION, TEAM, TAG = '0.2.40', 'TEAM012345', 'v0.2.40'
SHA = 'f' * 64
SOURCE = {'enabled': True, 'tag': 'source-v0.2.40', 'commit': '1' * 40}
ARGS = types.SimpleNamespace(yes=True, verify=False, desktop_only=False, add_to_path=False, source_dir=None)


class InstallerTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(dir='/tmp')
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.home = self.root / 'home'
        self.home.mkdir(mode=0o700)
        self.state = self.home / 'runtime'

    def tar(self, path, entries):
        with tarfile.open(path, 'w:gz') as archive:
            for name, content in entries.items():
                entry = tarfile.TarInfo(name)
                if content is None:
                    entry.type = tarfile.SYMTYPE
                    entry.linkname = '../../outside'
                    archive.addfile(entry)
                else:
                    entry.size = len(content)
                    archive.addfile(entry, io.BytesIO(content))

    def target(self, arch):
        target = {'jcode_sha256': SHA}
        for kind, suffix in (('runtime', 'tar.gz'), ('desktop', 'zip')):
            name = f'sairn-{kind}-macos-{arch}.{suffix}'
            target[kind] = dict(name=name, url=f'https://github.com/{installer.REPO}/releases/download/{TAG}/{name}', sha256=SHA)
        return target

    def pins(self):
        release = {'enabled': True, 'tag': TAG, 'version': VERSION, 'team_id': TEAM,
                   'targets': {arch: self.target(arch) for arch in ('arm64', 'x64')}}
        return {'release': release, 'source': {'enabled': False}}

    def test_release_disabled_with_no_approved_source(self):
        pins = self.pins()
        pins['release']['enabled'] = False
        with patch.object(installer, 'run') as commands, redirect_stderr(io.StringIO()):
            args = types.SimpleNamespace(yes=True, source_dir=None)
            with self.assertRaisesRegex(ValueError, 'no approved macOS release or public source tag'):
                installer.stage_suite(pins, args, self.root, 'arm64', self.home)
            commands.assert_not_called()

    def test_ready_signed_release_precedes_source(self):
        for machine in ('arm64', 'x86_64'):
            stage = self.root / machine
            stage.mkdir()
            signed = stage / 'signed-release'
            candidate = (VERSION, TEAM, signed / 'runtime', signed / installer.APP)
            with patch.object(installer, 'stage_release', return_value=candidate) as release, \
                    patch.object(installer, 'stage_source') as source, \
                    patch.object(installer, 'verify_app', return_value='desktop-signature') as verify_app, \
                    patch.object(installer, 'verify_runtime') as verify_runtime:
                self.assertEqual(installer.stage_suite(self.pins(), ARGS, stage, machine, self.home, True),
                                 ((*candidate, 'desktop-signature'), None))
                release.assert_called_once_with(self.pins()['release'], signed, machine, False)
                verify_app.assert_called_once_with(candidate[3], machine, VERSION, TEAM)
                verify_runtime.assert_called_once_with(candidate[2], machine, VERSION, TEAM,
                                                      dict(installer.SYSTEM, HOME=str(signed)), True)
                source.assert_not_called()

    def test_release_failures_try_verified_source_in_separate_scratch(self):
        for step, reason in [('stage_release', 'download failed'), ('stage_release', 'SHA-256 mismatch'),
                             ('verify_app', 'bad publisher'), ('verify_app', 'notarization rejected'),
                             ('verify_runtime', 'Runtime helper lacks --fresh-only')]:
            with self.subTest(reason=reason):
                stage = self.root / reason
                stage.mkdir()
                signed, local = stage / 'signed-release', stage / 'source-build'
                release = (VERSION, TEAM, signed / 'runtime', signed / installer.APP)
                built = (VERSION, None, local / 'runtime', local / installer.APP)
                stderr = io.StringIO()
                with patch.object(installer, 'stage_release', return_value=release) as stage_release, \
                        patch.object(installer, 'stage_source', return_value=built) as stage_source, \
                        patch.object(installer, 'verify_app', return_value='ad-hoc-signature') as verify_app, \
                        patch.object(installer, 'verify_runtime') as verify_runtime, redirect_stderr(stderr):
                    selected = {'stage_release': stage_release, 'verify_app': verify_app, 'verify_runtime': verify_runtime}[step]
                    selected.side_effect = [ValueError(reason), selected.return_value]
                    suite, cache = installer.stage_suite(dict(self.pins(), source=SOURCE), ARGS, stage, 'arm64', self.home, True)
                    self.assertEqual(suite, (*built, 'ad-hoc-signature'))
                    self.assertIsNotNone(cache)
                    stage_source.assert_called_once_with(installer.source_pin(SOURCE, ARGS), local, 'arm64', self.home)
                    self.assertEqual(verify_app.call_args.args, (built[3], 'arm64', VERSION, None))
                    self.assertEqual(verify_runtime.call_args.args, (built[2], 'arm64', VERSION, None,
                                                                     dict(installer.SYSTEM, HOME=str(local)), True))
                    self.assertIn(reason, stderr.getvalue())
                    self.assertEqual(list(self.home.iterdir()), [])

    def test_failed_verify_does_not_build(self):
        args = types.SimpleNamespace(yes=False, desktop_only=False)
        with patch.object(installer, 'stage_release', side_effect=ValueError('bad publisher')), \
                patch.object(installer, 'stage_source') as source:
            with self.assertRaisesRegex(ValueError, 'bad publisher.*--verify does not build'):
                installer.stage_suite(self.pins(), args, self.root, 'arm64', self.home)
            source.assert_not_called()

    def test_unavailable_source_reports_both_failures(self):
        args = types.SimpleNamespace(yes=True, desktop_only=False, source_dir=None)
        with patch.object(installer, 'stage_release', side_effect=ValueError('bad publisher')), redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(ValueError, 'bad publisher.*no approved macOS release or public source tag'):
                installer.stage_suite(self.pins(), args, self.root, 'arm64', self.home)

    def source_candidate(self, directory):
        app = directory / installer.APP
        binary = app / 'Contents/MacOS/sairn-desktop'
        binary.parent.mkdir(parents=True)
        binary.write_bytes(b'first desktop build')
        binary.chmod(0o700)
        runtime = directory / 'runtime'
        runtime.mkdir()
        for name in (*installer.BINARIES, installer.HELPER, 'JCODE-LICENSE.txt'):
            path = runtime / name
            path.write_bytes(f'first runtime build: {name}'.encode())
            path.chmod(0o700)
        return VERSION, None, runtime, app

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS exclusive copy')
    def test_source_repeat_uses_exact_private_build_even_after_release_is_enabled(self):
        pins = dict(self.pins(), source=SOURCE)
        first, second = (self.root / name for name in ('first', 'second'))
        first.mkdir()
        second.mkdir()

        def build(pin, local, machine, home):
            return self.source_candidate(local / 'built')

        def app_identity(app, machine, version, team):
            return installer.digest(app / 'Contents/MacOS/sairn-desktop')

        with patch.object(installer, 'stage_release', side_effect=ValueError('release unavailable')) as release, \
                patch.object(installer, 'stage_source', side_effect=build) as source, \
                patch.object(installer, 'verify_app', side_effect=app_identity), \
                patch.object(installer, 'verify_runtime'), redirect_stderr(io.StringIO()):
            suite, pending = installer.stage_suite(pins, ARGS, first, 'arm64', self.home, True)
            installer.save_source_cache(self.home, *pending, suite)
            destination = self.home / 'Applications' / installer.APP
            destination.parent.mkdir()
            installer.copy_new(suite[3], destination)
            expected = installer.digest(suite[2] / installer.RUNTIME)
            (suite[2] / installer.RUNTIME).write_bytes(b'second build would have different bytes')
            reused, pending = installer.stage_suite(pins, ARGS, second, 'arm64', self.home, existing=True)
            self.assertIsNone(pending)
            self.assertEqual(reused[-1], app_identity(destination, 'arm64', VERSION, None))
            self.assertEqual(installer.digest(reused[2] / installer.RUNTIME), expected)
            release.assert_called_once()
            source.assert_called_once()

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS exclusive copy')
    def test_source_cache_is_bound_to_active_pin_and_detects_changes(self):
        pins = dict(self.pins(), source=SOURCE)
        pins['release']['enabled'] = False
        candidate = (*self.source_candidate(self.root / 'built'), 'identity')
        key = installer.source_cache_key(installer.source_pin(SOURCE, ARGS), 'arm64', ARGS.desktop_only)
        cache = installer.source_cache_path(self.home, key)
        installer.save_source_cache(self.home, cache, key, candidate)
        with patch.object(installer, 'stage_source') as build, patch.object(installer, 'verify_app') as verify, \
                redirect_stderr(io.StringIO()):
            different = dict(pins, source=dict(SOURCE, commit='2' * 40))
            with self.assertRaisesRegex(ValueError, 'no cached build for this exact source pin'):
                installer.stage_suite(different, ARGS, self.root, 'arm64', self.home, existing=True)
            disabled = dict(pins, source=dict(SOURCE, enabled=False))
            with self.assertRaisesRegex(ValueError, 'no approved macOS release or public source tag'):
                installer.stage_suite(disabled, ARGS, self.root, 'arm64', self.home, existing=True)
            (cache / 'runtime' / 'jcode').write_bytes(b'tampered')
            with self.assertRaisesRegex(ValueError, 'source cache hash mismatch'):
                installer.stage_suite(pins, ARGS, self.root, 'arm64', self.home, existing=True)
            cache.chmod(0o755)
            with self.assertRaisesRegex(ValueError, 'unsafe path'):
                installer.stage_suite(pins, ARGS, self.root, 'arm64', self.home, existing=True)
            build.assert_not_called()
            verify.assert_not_called()

    def test_desktop_only_release_never_requires_or_downloads_runtime(self):
        pins = self.pins()
        target = pins['release']['targets']['arm64']
        desktop = target['desktop']
        del target['jcode_sha256'], target['runtime']
        artifact = b'reviewed desktop archive'
        desktop['sha256'] = hashlib.sha256(artifact).hexdigest()
        listing = {'tag_name': TAG, 'draft': False, 'prerelease': False, 'published_at': '2026-12-08T00:00:00Z',
                   'assets': [dict(name=desktop['name'], browser_download_url=desktop['url'],
                                   digest=f'sha256:{desktop["sha256"]}', state='uploaded')]}
        listing_url = f'https://api.github.com/repos/{installer.REPO}/releases/tags/{TAG}'
        payloads = {listing_url: json.dumps(listing).encode(), desktop['url']: artifact}

        def download(url, path):
            path.write_bytes(payloads[url])

        args = types.SimpleNamespace(yes=True, desktop_only=True)
        with patch.object(installer, 'download', side_effect=download) as fetch, patch.object(installer, 'unpack_desktop'), \
                patch.object(installer, 'quarantine'), patch.object(installer, 'verify_app', return_value='publisher'), \
                patch.object(installer, 'stage_source') as source, patch.object(installer, 'verify_runtime') as runtime:
            staged, cache = installer.stage_suite(pins, args, self.root, 'arm64', self.home, True)
            self.assertEqual(staged[-1], 'publisher')
            self.assertIsNone(cache)
            self.assertEqual([call.args[0] for call in fetch.call_args_list], [listing_url, desktop['url']])
            source.assert_not_called()
            runtime.assert_not_called()
            self.assertEqual(list(self.home.iterdir()), [])

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS staging path')
    def test_main_does_not_retry_after_installation_begins(self):
        candidate = (VERSION, TEAM, self.root / 'runtime', self.root / installer.APP)
        for mode, installer_method in (([], 'install_runtime'), (['--desktop-only'], 'install_desktop')):
            with self.subTest(mode=mode):
                script = self.root / SCRIPT.name
                script.with_name('macos-release.json').write_text(json.dumps(self.pins()))
                with patch.object(sys, 'argv', ['-', str(script), '--yes', *mode]), \
                        patch.dict(installer.os.environ, HOME=str(self.home), clear=True), \
                        patch.object(installer.os, 'uname', return_value=types.SimpleNamespace(machine='arm64')), \
                        patch.object(installer.pwd, 'getpwuid', return_value=types.SimpleNamespace(pw_dir=str(self.home), pw_shell='/bin/bash')), \
                        patch.object(installer, 'daemon_snapshot', return_value=None), patch.object(installer, 'run'), \
                        patch.object(installer, 'output', return_value=''), patch.object(installer, 'verify_app'), \
                        patch.object(installer, 'verify_runtime'), patch.object(installer, 'stage_release', return_value=candidate), \
                        patch.object(installer, installer_method, side_effect=ValueError('failed after install began')) as install, \
                        patch.object(installer, 'stage_source') as source:
                    with self.assertRaisesRegex(ValueError, 'failed after install began'):
                        installer.main()
                    install.assert_called_once()
                    source.assert_not_called()

    def test_release_exact_tag_assets_and_publisher_pins(self):
        for arch in ('arm64', 'x64'):
            target = self.target(arch)
            release = {'tag': TAG, 'version': VERSION, 'team_id': TEAM, 'targets': {arch: target}}
            self.assertIs(installer.release_target(release, arch), target)
            listing = {'tag_name': TAG, 'draft': False, 'prerelease': False, 'published_at': '2026-12-08T00:00:00Z',
                       'assets': [{'name': pin['name'], 'browser_download_url': pin['url'], 'digest': f'sha256:{SHA}', 'state': 'uploaded'}
                                  for pin in (target['desktop'], target['runtime'])]}
            installer.check_release(listing, TAG, target)
            for changes in ({'tag_name': 'other'}, {'draft': True}, {'prerelease': True}, {'published_at': None},
                            {'assets': listing['assets'][:1]}):
                with self.assertRaises(ValueError):
                    installer.check_release(dict(listing, **changes), TAG, target)
            listing['assets'][0]['digest'] = 'sha256:' + '0' * 64
            with self.assertRaisesRegex(ValueError, 'asset does not match'):
                installer.check_release(listing, TAG, target)
            target['runtime']['url'] = 'https://other.example/runtime.tar.gz'
            with self.assertRaisesRegex(ValueError, 'asset pin'):
                installer.release_target(release, arch)

    def test_runtime_exact_manifest_and_executable_digest(self):
        entries = {name: name.encode() for name in (*installer.BINARIES, installer.HELPER, 'JCODE-LICENSE.txt')}
        entries['release.json'] = json.dumps({'version': VERSION, 'arch': 'x64', 'jcode_revision': installer.JCODE_COMMIT}).encode()
        entries['SHA256SUMS.txt'] = ''.join(f'{hashlib.sha256(data).hexdigest()}  {name}\n' for name, data in entries.items()).encode()
        archive = self.root / 'runtime.tar.gz'
        self.tar(archive, entries)
        jcode_sha = hashlib.sha256(entries['jcode']).hexdigest()
        installer.unpack_runtime(archive, self.root / 'verified', VERSION, 'x64', jcode_sha)
        with self.assertRaisesRegex(ValueError, 'manifest'):
            installer.unpack_runtime(archive, self.root / 'wrong-arch', VERSION, 'arm64', jcode_sha)
        with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch: jcode'):
            installer.unpack_runtime(archive, self.root / 'wrong-jcode', VERSION, 'x64', SHA)
        self.tar(archive, dict(entries, jcode=None))
        with self.assertRaisesRegex(ValueError, 'linked entry'):
            installer.unpack_runtime(archive, self.root / 'linked', VERSION, 'x64', jcode_sha)

    def test_desktop_archive_rejects_escape_alias_and_symlink_before_extraction(self):
        malicious = ('SAIRN.app/../../outside', 'sairn.app/Contents/readme', 'SAIRN.app/contents/readme',
                     'SAIRN.app/Contents/Info.plist', 'SAIRN.app/Contents/linked', '__MACOSX/file')
        with patch.object(installer, 'run') as command:
            for index, name in enumerate(malicious):
                archive = self.root / f'trap-{index}.zip'
                with zipfile.ZipFile(archive, 'w') as package:
                    package.writestr('SAIRN.app/Contents/Info.plist', b'reviewed')
                    item = zipfile.ZipInfo(name)
                    if name.endswith('/linked'):
                        item.create_system = 3
                        item.external_attr = (stat.S_IFLNK | 0o777) << 16
                    if name.endswith('/Info.plist'):
                        with self.assertWarns(UserWarning):
                            package.writestr(item, b'replaced')
                    else:
                        package.writestr(item, b'../../outside')
                with self.assertRaises(ValueError):
                    installer.unpack_desktop(archive, self.root / f'dest-{index}')
            command.assert_not_called()

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS ditto')
    def test_real_ditto_desktop_archive_and_exclusive_copy_in_scratch(self):
        app = self.root / installer.APP
        info = app / 'Contents/Info.plist'
        info.parent.mkdir(parents=True)
        info.write_bytes(plistlib.dumps({'CFBundleIdentifier': installer.BUNDLE_ID}))
        archive = self.root / 'app.zip'
        installer.run('/usr/bin/ditto', '-c', '-k', '--keepParent', app, archive)
        extracted = self.root / 'desktop'
        installer.unpack_desktop(archive, extracted)
        installer.quarantine(extracted / installer.APP)
        destination = self.home / installer.APP
        installer.copy_new(extracted / installer.APP, destination)
        self.assertEqual((destination / 'Contents/Info.plist').read_bytes(), info.read_bytes())
        flags = installer.output('/usr/bin/xattr', '-p', 'com.apple.quarantine', destination).split(';', 1)[0]
        self.assertEqual(int(flags, 16) & 0x81, 0x81)
        with self.assertRaisesRegex(OSError, 'without replacing'):
            installer.copy_new(extracted / installer.APP, destination)

    def test_signature_and_app_policy_are_checked_before_use(self):
        app = self.root / installer.APP
        binary = app / 'Contents/MacOS/sairn-desktop'
        binary.parent.mkdir(parents=True)
        binary.write_text('not executable code')
        binary.chmod(0o700)
        (app / 'Contents/Info.plist').write_bytes(plistlib.dumps({
            'CFBundleIdentifier': installer.BUNDLE_ID, 'CFBundleShortVersionString': VERSION,
            'CFBundlePackageType': 'APPL', 'CFBundleExecutable': binary.name,
        }))
        signature = types.SimpleNamespace(returncode=0, stderr=f'Authority=Developer ID Application: SAIRN\nTeamIdentifier={TEAM}\nCDHash={"a" * 40}\n')
        with patch.object(installer, 'output', return_value='arm64'), patch.object(installer, 'run', return_value=signature) as run:
            self.assertEqual(installer.verify_app(app, 'arm64', VERSION, TEAM), 'a' * 40)
            self.assertIn('certificate leaf[subject.OU]', run.call_args_list[0].args[-2])
            self.assertEqual([call.args[0] for call in run.call_args_list],
                             ['/usr/bin/codesign', '/usr/bin/codesign', '/usr/bin/stapler', '/usr/bin/syspolicy_check'])
            run.reset_mock()
            with self.assertRaisesRegex(ValueError, 'not a native'):
                installer.verify_app(app, 'x86_64', VERSION, TEAM)
            run.assert_not_called()
            with self.assertRaisesRegex(ValueError, 'publisher mismatch'):
                installer.verify_app(app, 'arm64', VERSION, 'WRONG01234')
            run.reset_mock()
            run.return_value = types.SimpleNamespace(returncode=1)
            with self.assertRaisesRegex(ValueError, 'code signature verification failed for SAIRN.app'):
                installer.verify_app(app, 'arm64', VERSION, TEAM)
            run.assert_called_once()

    def test_source_uses_builder_interface_and_resolves_exact_commit(self):
        checkout = self.root / 'checkout'
        checkout.mkdir()
        (checkout / 'release-versions.json').write_text(json.dumps({'desktop': VERSION}))
        with patch.object(installer, 'checkout_source', return_value=checkout), patch.object(installer, 'build_tools', return_value={}), \
                patch.object(installer, 'run') as commands:
            result = installer.stage_source(installer.source_pin(SOURCE, ARGS), self.root, 'x86_64', self.home)
            self.assertEqual(result, (VERSION, None, self.root / 'built/runtime', self.root / 'built/SAIRN.app'))
            self.assertEqual(commands.call_args.args, ('/bin/bash', 'scripts/build-macos.sh', self.root / 'built', 'x64'))
            self.assertEqual(commands.call_args.kwargs['cwd'], checkout)
        with patch.object(installer, 'run') as commands, patch.object(installer, 'output', side_effect=[
            str(checkout), '0' * 40,
        ]):
            commands.return_value.returncode = 0
            args = types.SimpleNamespace(source_dir=checkout, source_revision='1' * 40)
            with self.assertRaisesRegex(ValueError, 'commit does not match'):
                installer.checkout_source(installer.source_pin({}, args), self.root)
            self.assertFalse(any('checkout' in call.args for call in commands.call_args_list))

    def test_missing_tools_use_arch_specific_official_pins(self):
        with patch.dict(installer.os.environ, SAIRN_JCODE_SOURCE_CACHE=str(self.home / 'jcode-cache')), \
                patch.object(installer.shutil, 'which', return_value=None), patch.object(installer, 'download') as fetch, \
                patch.object(installer, 'check_digest') as verify, patch.object(installer, 'run') as commands, \
                patch.object(installer, 'output', side_effect=['x86_64', 'x64']), patch.object(Path, 'chmod'):
            env = installer.build_tools(self.root, 'x86_64', self.home)
            self.assertEqual([call.args[0] for call in fetch.call_args_list], [
                f'https://static.rust-lang.org/rustup/archive/{installer.RUSTUP}/x86_64-apple-darwin/rustup-init',
                f'https://nodejs.org/dist/v{installer.NODE}/node-v{installer.NODE}-darwin-x64.tar.gz',
            ])
            self.assertEqual([call.args[1] for call in verify.call_args_list], [installer.RUSTUP_SHA['x64'], installer.NODE_SHA['x64']])
            self.assertIn('--no-modify-path', commands.call_args_list[0].args)
            self.assertTrue(Path(env['RUSTUP_HOME']).is_relative_to(self.root))
            self.assertNotIn('SAIRN_JCODE_SOURCE_CACHE', env)

    def test_desktop_only_preserves_stopped_or_running_daemon(self):
        before_running = (self.root / installer.RUNTIME, {'pid': 123, 'instance': 'fixture', 'protocol': 1, 'version': '0.2.39'})
        for before in (None, before_running):
            args = types.SimpleNamespace(desktop_only=True, verify=False)
            destination = self.home / 'Applications' / installer.APP
            with patch.object(installer, 'daemon_snapshot', return_value=before) as snapshot, \
                    patch.object(installer, 'verify_app', return_value=SHA), patch.object(installer, 'run') as run, \
                    patch.object(installer, 'wait_for_window') as wait, patch.object(installer, 'copy_new') as copy:
                installer.install_desktop(args, self.home, self.state, self.root / installer.APP, 'arm64', VERSION, TEAM, SHA, before)
                self.assertEqual(snapshot.call_count, 3)
                run.assert_called_once_with('/usr/bin/open', destination)
                copy.assert_called_once_with(self.root / installer.APP, destination)
                wait.assert_called_once_with(destination)
            self.assertFalse(self.state.exists())
            self.assertFalse((self.home / '.local').exists())

    def test_desktop_stops_if_daemon_changes_after_copy(self):
        args = types.SimpleNamespace(verify=False)
        with patch.object(installer, 'daemon_snapshot', side_effect=[None, ('unexpected daemon', {})]), \
                patch.object(installer, 'verify_app', return_value=SHA), patch.object(installer, 'run') as run, \
                patch.object(installer, 'copy_new'):
            with self.assertRaisesRegex(ValueError, 'Daemon changed during Desktop copy'):
                installer.install_desktop(args, self.home, self.state, self.root / installer.APP, 'arm64', VERSION, TEAM, SHA, None)
            run.assert_not_called()

    def test_desktop_verify_does_not_copy_or_launch(self):
        args = types.SimpleNamespace(verify=True)
        (self.home / 'Applications' / installer.APP).mkdir(parents=True)
        with patch.object(installer, 'daemon_snapshot', return_value=None), patch.object(installer, 'verify_app', return_value=SHA), \
                patch.object(installer, 'run') as run, patch.object(installer, 'copy_new') as copy:
            installer.install_desktop(args, self.home, self.state, self.root / installer.APP, 'arm64', VERSION, TEAM, SHA, None)
            run.assert_not_called()
            copy.assert_not_called()

    def test_unknown_machine_lock_blocks_without_binding(self):
        netstat = 'Proto Recv-Q Send-Q Local Address Foreign Address\nudp4 0 0 127.0.0.1.28041 *.*'
        with patch.object(installer, 'output', side_effect=[netstat, '123 /bin/other']), patch.object(installer.socket, 'socket') as socket:
            with self.assertRaisesRegex(ValueError, 'not attributable'):
                installer.daemon_snapshot(self.state)
            socket.assert_not_called()

    def test_preexisting_stopped_runtime_does_not_activate(self):
        self.state.mkdir(mode=0o700)
        with patch.object(installer, 'output') as command, patch.object(installer, 'ensure_cli') as cli:
            with self.assertRaisesRegex(ValueError, 'already exists'):
                installer.install_runtime(ARGS, self.home, '/bin/bash', self.state, self.root, VERSION, {}, None)
            command.assert_not_called()
            cli.assert_not_called()

    def test_running_runtime_only_uses_helper_verify(self):
        program = self.state / 'nsh-releases' / VERSION / installer.RUNTIME
        program.parent.mkdir(mode=0o700, parents=True)
        for name in (installer.RUNTIME, installer.WORKER):
            (program.parent / name).write_text(name)
        info = {'version': VERSION, 'protocol': 1, 'pid': 12, 'instance': 'test'}
        before = (program, info)
        verified = f'Verified gui/test: {json.dumps(info)}'
        cli_info = json.dumps(dict(info, managed_enrollment=True))
        with patch.object(installer, 'identical'), patch.object(installer, 'ensure_cli', return_value=self.home / 'sairn'), \
                patch.object(installer, 'daemon_snapshot', return_value=before), \
                patch.object(installer, 'output', side_effect=[verified, verified, cli_info]) as output:
            self.assertEqual(installer.install_runtime(ARGS, self.home, '/bin/bash', self.state, self.root, VERSION, {}, before), before)
            self.assertEqual([call.args[2] for call in output.call_args_list], ['verify', 'verify', 'info'])

    def test_runtime_readiness_requires_fresh_guard_when_starting(self):
        runtime = self.root / 'runtime'
        with patch.object(installer, 'entry'), patch.object(installer, 'native'), patch.object(installer, 'signature'), \
                patch.object(installer, 'verify_cli'), patch.object(installer, 'verify_jcode'), \
                patch.object(installer, 'output', side_effect=[f'{installer.RUNTIME} {VERSION}', f'{installer.WORKER} {VERSION}',
                                                              'usage: activate [--dry-run|--yes]']):
            with self.assertRaisesRegex(ValueError, 'helper lacks --fresh-only'):
                installer.verify_runtime(runtime, 'arm64', VERSION, TEAM, {}, True)

    def test_fresh_runtime_checks_guarded_preview_before_activation(self):
        program = self.state / 'runtime-releases' / VERSION / installer.RUNTIME
        info = {'version': VERSION, 'protocol': 1, 'pid': 23, 'instance': 'fresh'}
        current = (program, info)
        verified = f'Verified gui/test: {json.dumps(info)}'
        cli_info = json.dumps(dict(info, managed_enrollment=True))
        dry_run = 'Dry run: would activate gui/test; preserve login startup=False\nPrevious verified IPC v1 info: null'
        with patch.object(installer, 'fresh_registration'), patch.object(installer, 'identical'), \
                patch.object(installer, 'ensure_cli', return_value=self.home / 'sairn'), patch.object(installer, 'copy_new') as copy, \
                patch.object(installer, 'daemon_snapshot', side_effect=[None, None, current]), \
                patch.object(installer, 'output', side_effect=[dry_run, 'Activated', verified, cli_info]) as output:
            self.assertEqual(installer.install_runtime(ARGS, self.home, '/bin/bash', self.state, self.root, VERSION, {}, None), current)
            self.assertEqual(copy.call_count, 2)
            self.assertEqual(output.call_args_list[0].args[-2:], ('--fresh-only', '--dry-run'))
            self.assertEqual(output.call_args_list[1].args[-2:], ('--fresh-only', '--yes'))


if __name__ == '__main__':
    unittest.main()
