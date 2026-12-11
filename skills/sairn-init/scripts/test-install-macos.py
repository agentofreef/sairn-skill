import hashlib
import io
import json
import plistlib
import shutil
import signal
import stat
import subprocess
import sys
import tarfile
import tempfile
import types
import unittest
import zipfile
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import ANY, patch

SCRIPT = Path(__file__).with_name('install-macos.sh')
BUILDER = SCRIPT.resolve().parents[3] / 'scripts/build-macos.sh'
SHELL, CODE = SCRIPT.read_text().split("<<'PY'\n", 1)
installer = types.ModuleType('installer')
exec(compile('\n' * SHELL.count('\n') + CODE.rsplit('\nPY', 1)[0], str(SCRIPT), 'exec'), vars(installer))
VERSION, TEAM, TAG = '0.2.40', 'TEAM012345', 'runtime-v0.2.40'
UPSTREAM_TAG = 'v1.5.0'
SHA = 'f' * 64
VENDOR_PAYLOAD = b'first runtime build: jcode'
VENDOR_SHA = hashlib.sha256(VENDOR_PAYLOAD).hexdigest()
SITE = 'https://social.foundry-router.online/release/'
ARGS = types.SimpleNamespace(yes=True, verify=False, desktop_only=False, add_to_path=False, release_only=False)
IDENTITY = dict(tag=UPSTREAM_TAG, sha256=VENDOR_SHA)


def github(version, name):
    return f'https://github.com/{installer.REPO}/releases/download/runtime-v{version}/{name}'


class InstallerTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(dir='/tmp')
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.home = self.root / 'home'
        self.home.mkdir(mode=0o700)
        self.state = self.home / 'runtime'
        # A test must never replace its own process with the real installer.
        guard = patch.object(installer.os, 'execve', side_effect=AssertionError('unexpected re-exec of the installer'))
        guard.start()
        self.addCleanup(guard.stop)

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

    def pin_document(self, version=VERSION, team=None):
        """A schema-1 release pin shaped like the shipped release-pin.json."""
        targets = {'windows-arm64': {'runtime': dict(name='sairn-runtime-windows-arm64.zip', size=9, sha256=SHA),
                                     'desktop': dict(name='sairn-desktop-windows-arm64.exe', size=9, sha256=SHA)}}
        for arch in ('arm64', 'x64'):
            targets[f'macos-{arch}'] = {'runtime': dict(name=f'sairn-runtime-macos-{arch}.tar.gz', size=11, sha256=SHA),
                                        'desktop': dict(name=f'sairn-desktop-macos-{arch}.zip', size=22, sha256=SHA)}
        return dict(schema=1, version=version, bases=[f'{SITE}{version}/', github(version, '')],
                    macosTeamId=team, targets=targets)

    def release(self, machine='arm64', document=None, **options):
        path = self.root / 'release-pin.json'
        path.write_text(json.dumps(document or self.pin_document(**options)))
        return installer.read_release_pin(path, machine)

    def vendor_manifest(self, pins=None):
        targets = {
            'macos-arm64': dict(name='jcode-macos-aarch64.tar.gz', size=33, sha256=SHA, binary_sha256=VENDOR_SHA),
            'macos-x64': dict(name='jcode-macos-x86_64.tar.gz', size=33, sha256=SHA, binary_sha256=VENDOR_SHA),
            'windows-arm64': dict(name='jcode-windows-aarch64.exe', size=44, sha256=SHA, binary_sha256=SHA),
            'windows-x64': dict(name='jcode-windows-x86_64.exe', size=44, sha256=SHA, binary_sha256=SHA),
        }
        return dict(tag=UPSTREAM_TAG, targets=dict(targets, **(pins or {})))

    def vendor_pin(self, machine='arm64', manifest=None):
        path = self.root / 'jcode-release.json'
        path.write_text(json.dumps(manifest or self.vendor_manifest()))
        return installer.read_jcode_pin(path, machine)

    def write_pins(self, script, document=None, manifest=None):
        script.with_name('release-pin.json').write_text(json.dumps(document or self.pin_document()))
        script.with_name('jcode-release.json').write_text(json.dumps(manifest or self.vendor_manifest()))

    def official_archive(self, machine, payload, *, members=None):
        name = installer.JCODE_ASSETS[machine]
        archive = self.root / name
        self.tar(archive, {name.removesuffix('.tar.gz'): payload} if members is None else members)
        entry = dict(name=name, size=archive.stat().st_size, sha256=installer.digest(archive),
                     binary_sha256=hashlib.sha256(payload).hexdigest())
        manifest = self.vendor_manifest({f'macos-{installer.ARCHES[machine]}': entry})
        return self.vendor_pin(machine, manifest), archive

    def official_runtime(self, machine, pin):
        entries = {name: name.encode() for name in (*installer.BINARIES[:-1], installer.HELPER, 'JCODE-LICENSE.txt')}
        entries['release.json'] = json.dumps(dict(version=VERSION, arch=installer.ARCHES[machine],
                                                  jcode_tag=pin['tag'], jcode_sha256=pin['binary_sha256'])).encode()
        entries['SHA256SUMS.txt'] = ''.join(f'{hashlib.sha256(data).hexdigest()}  {name}\n' for name, data in entries.items()).encode()
        return entries

    def serve(self, payloads):
        def download(url, dest, *, max_bytes=None):
            response = payloads[url]
            if isinstance(response, Exception):
                raise response
            dest.write_bytes(response)
        return download

    # Release and Jcode pins

    def test_release_pin_selects_the_native_target_and_both_download_bases(self):
        for machine, arch in installer.ARCHES.items():
            release = self.release(machine)
            self.assertEqual((release['version'], release['tag'], release['team_id']), (VERSION, TAG, None))
            for kind, suffix, size in (('runtime', 'tar.gz', 11), ('desktop', 'zip', 22)):
                name = f'sairn-{kind}-macos-{arch}.{suffix}'
                self.assertEqual(release[kind], dict(name=name, size=size, sha256=SHA,
                                                     urls=[f'{SITE}{VERSION}/{name}', github(VERSION, name)]))
        self.assertEqual(self.release(team=TEAM)['team_id'], TEAM)
        good = self.pin_document()
        without_x64 = dict(good, targets={key: value for key, value in good['targets'].items() if key != 'macos-x64'})
        cases = [
            ('arm64', dict(good, schema=2), 'schema or version'),
            ('arm64', dict(good, version='0.2.40-rc.1'), 'schema or version'),
            ('arm64', dict(good, bases=list(reversed(good['bases']))), 'bases'),
            ('arm64', dict(good, bases=[f'{SITE}latest/', good['bases'][1]]), 'bases'),
            ('arm64', dict(good, macosTeamId='team'), 'macosTeamId'),
            ('x86_64', without_x64, 'no macOS x64 package'),
        ]
        for field, value in (('size', 0), ('size', installer.MAX_ASSET + 1), ('size', '11'), ('sha256', 'F' * 64),
                             ('name', 'sairn-runtime-macos-x64.tar.gz')):
            document = json.loads(json.dumps(good))
            document['targets']['macos-arm64']['runtime'][field] = value
            cases.append(('arm64', document, 'macos-arm64.runtime'))
        for machine, document, message in cases:
            with self.subTest(message=message, document=document), self.assertRaisesRegex(ValueError, message):
                self.release(machine, document)

    def test_shipped_pins_install_every_macos_architecture_from_the_release_site(self):
        for machine, arch in installer.ARCHES.items():
            with self.subTest(machine=machine):
                release = installer.read_release_pin(SCRIPT.with_name('release-pin.json'), machine)
                jcode = installer.read_jcode_pin(SCRIPT.with_name('jcode-release.json'), machine)
                for urls in (release['runtime']['urls'], release['desktop']['urls'], jcode['urls']):
                    self.assertEqual(len(urls), 2)
                    self.assertTrue(urls[0].startswith(installer.RELEASE_SITE), urls)
                    self.assertTrue(urls[1].startswith('https://github.com/'), urls)
                    self.assertNotIn('/latest/', urls[0])
                self.assertEqual(jcode['name'], installer.JCODE_ASSETS[machine])

    def test_jcode_pin_reads_only_the_native_target_and_prefers_the_release_site(self):
        for machine in installer.ARCHES:
            name = installer.JCODE_ASSETS[machine]
            self.assertEqual(self.vendor_pin(machine), dict(
                tag=UPSTREAM_TAG, name=name, size=33, sha256=SHA, binary_sha256=VENDOR_SHA,
                urls=[f'{SITE}jcode/{UPSTREAM_TAG}/{name}',
                      f'https://github.com/{installer.JCODE_REPO}/releases/download/{UPSTREAM_TAG}/{name}']))
        # Windows entries carry their own fields; they are not this installer's input.
        self.assertEqual(self.vendor_pin('arm64', self.vendor_manifest({'windows-x64': {'future': True}}))['size'], 33)
        good = self.vendor_manifest()['targets']['macos-arm64']
        for change in ({'size': None}, {'size': 0}, {'name': 'jcode-macos-x86_64.tar.gz'}, {'binary_sha256': 'bad'}):
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, 'invalid jcode-release.json pin for macOS arm64'):
                self.vendor_pin('arm64', self.vendor_manifest({'macos-arm64': dict(good, **change)}))
        with self.assertRaisesRegex(ValueError, 'invalid jcode-release.json'):
            self.vendor_pin('arm64', dict(self.vendor_manifest(), tag='latest'))

    # Downloads

    def test_download_passes_the_pinned_size_limit_and_proxy_but_no_other_environment(self):
        url = f'{SITE}{VERSION}/sairn-desktop-macos-arm64.zip'
        with patch.dict(installer.os.environ, {'HTTPS_PROXY': 'http://proxy.test:8080', 'no_proxy': 'localhost',
                                               'GITHUB_TOKEN': 'not for downloads'}, clear=True), \
                patch.object(installer, 'run', return_value=types.SimpleNamespace(returncode=0, stderr='')) as run:
            installer.download(url, self.root / 'desktop.zip', max_bytes=22)
        argv, env = run.call_args.args, run.call_args.kwargs['env']
        self.assertEqual((argv[0], argv[-1]), ('/usr/bin/curl', url))
        self.assertEqual(argv[argv.index('--max-filesize') + 1], '22')
        # A stalled link is aborted after a minute and retried, as on Windows; a slow one gets 30 minutes.
        for option, value in (('--speed-limit', '1024'), ('--speed-time', '60'), ('--max-time', '1800'), ('--retry', '2')):
            self.assertEqual(argv[argv.index(option) + 1], value)
        self.assertIn('--retry-all-errors', argv)
        self.assertEqual(run.call_args.kwargs['timeout'], 3 * 1800 + 60)
        self.assertEqual(env, dict(installer.SYSTEM, HTTPS_PROXY='http://proxy.test:8080', no_proxy='localhost'))

    def test_fetch_falls_back_to_github_only_after_the_release_site_fails_or_serves_other_bytes(self):
        payload = b'pinned bytes'
        site, mirror = f'{SITE}{VERSION}/a.zip', github(VERSION, 'a.zip')
        destination = self.root / 'a.zip'
        for name, responses, expected in (
                ('release site works', {site: payload}, [site]),
                ('release site unreachable', {site: ValueError('download failed for site: 404'), mirror: payload}, [site, mirror]),
                ('release site serves a different size', {site: b'tampered bytes', mirror: payload}, [site, mirror]),
                ('release site serves other bytes', {site: b'pinned bytez', mirror: payload}, [site, mirror])):
            with self.subTest(name), patch.object(installer, 'download', side_effect=self.serve(responses)) as download, \
                    redirect_stdout(io.StringIO()) as output:
                installer.fetch([site, mirror], destination, len(payload), hashlib.sha256(payload).hexdigest(), 'SAIRN asset')
                self.assertEqual([call.args[0] for call in download.call_args_list], expected)
                self.assertEqual(destination.read_bytes(), payload)
                self.assertIn(f'Downloaded a.zip from {expected[-1]}', output.getvalue())
        responses = {site: ValueError('download failed for site: 404'), mirror: b'pinned bytez'}
        with patch.object(installer, 'download', side_effect=self.serve(responses)):
            with self.assertRaisesRegex(ValueError, r'SAIRN asset did not download.*social\.foundry-router.*github\.com.*SHA-256 mismatch'):
                installer.fetch([site, mirror], destination, len(payload), hashlib.sha256(payload).hexdigest(), 'SAIRN asset')

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS exclusive copy')
    def test_stage_release_downloads_every_package_and_jcode_from_the_release_site(self):
        for machine, arch in installer.ARCHES.items():
            with self.subTest(machine=machine):
                stage = self.root / f'stage-{arch}'
                stage.mkdir()
                vendor, jcode_archive = self.official_archive(machine, VENDOR_PAYLOAD)
                runtime_archive = self.root / f'runtime-{arch}.tar.gz'
                self.tar(runtime_archive, self.official_runtime(machine, vendor))
                desktop = b'desktop zip stand-in'
                document = self.pin_document()
                target = document['targets'][f'macos-{arch}']
                target['runtime'].update(size=runtime_archive.stat().st_size, sha256=installer.digest(runtime_archive))
                target['desktop'].update(size=len(desktop), sha256=hashlib.sha256(desktop).hexdigest())
                release = self.release(machine, document)
                served = {release['runtime']['urls'][0]: runtime_archive.read_bytes(), release['desktop']['urls'][0]: desktop,
                          vendor['urls'][0]: jcode_archive.read_bytes()}
                app = stage / 'desktop' / installer.APP
                with patch.object(installer, 'download', side_effect=self.serve(served)) as download, \
                        patch.object(installer, 'unpack_desktop', side_effect=lambda _archive, directory: (directory / installer.APP).mkdir(parents=True)), \
                        patch.object(installer, 'native'), patch.object(installer, 'signature'), redirect_stdout(io.StringIO()):
                    self.assertEqual(installer.stage_release(release, stage, machine, False, jcode=vendor),
                                     (VERSION, None, stage / 'runtime', app))
                self.assertEqual([call.args[0] for call in download.call_args_list],
                                 [release['runtime']['urls'][0], release['desktop']['urls'][0], vendor['urls'][0]])
                self.assertEqual(installer.digest(stage / 'runtime/jcode'), VENDOR_SHA)
                desktop_only = self.root / f'desktop-only-{arch}'
                desktop_only.mkdir()
                with patch.object(installer, 'download', side_effect=self.serve(served)) as download, \
                        patch.object(installer, 'unpack_desktop'), redirect_stdout(io.StringIO()):
                    installer.stage_release(release, desktop_only, machine, True, jcode=vendor)
                self.assertEqual([call.args[0] for call in download.call_args_list], [release['desktop']['urls'][0]])

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS exclusive copy')
    def test_official_jcode_reuses_an_installed_pinned_copy_and_downloads_otherwise(self):
        vendor, archive = self.official_archive('arm64', VENDOR_PAYLOAD)
        installed = self.home / 'jcode'
        installed.write_bytes(VENDOR_PAYLOAD)
        installed.chmod(0o700)
        for name, content, downloads in (('pinned copy', VENDOR_PAYLOAD, []),
                                         ('self-updated copy', b'self-updated jcode', [vendor['urls'][0]])):
            stage = self.root / name
            stage.mkdir()
            installed.write_bytes(content)
            with self.subTest(name), patch.object(installer, 'download', side_effect=self.serve({vendor['urls'][0]: archive.read_bytes()})) as download, \
                    patch.object(installer, 'native') as native, patch.object(installer, 'signature') as sign, \
                    redirect_stdout(io.StringIO()) as output:
                binary = installer.stage_official_jcode(vendor, stage, 'arm64', installed)
                self.assertEqual([call.args[0] for call in download.call_args_list], downloads)
                self.assertEqual(binary.read_bytes(), VENDOR_PAYLOAD)
                self.assertEqual(stat.S_IMODE(binary.stat().st_mode), 0o700)
                native.assert_called_once_with(binary, 'arm64')
                sign.assert_called_once_with(binary, None)
                self.assertEqual('Reusing the installed official Jcode' in output.getvalue(), not downloads)

    def test_official_jcode_rejects_changed_bytes_links_aliases_and_extra_members(self):
        binary = installer.JCODE_ASSETS['arm64'].removesuffix('.tar.gz')
        cases = (
            ({binary: b'fixture'}, True, 'Jcode v1.5.0 did not download'),
            ({binary: b'replaced'}, False, 'SHA-256 mismatch: upstream-jcode'),
            ({binary: None}, False, 'unexpected or linked entry'),
            ({'./' + binary: b'fixture'}, False, 'unexpected or linked entry'),
            ({binary: b'fixture', 'another': b'extra'}, False, 'unexpected or linked entry'),
        )
        for index, (members, change_archive, message) in enumerate(cases):
            with self.subTest(members=list(members), change_archive=change_archive):
                stage = self.root / f'case-{index}'
                stage.mkdir()
                pin, archive = self.official_archive('arm64', b'fixture', members=members)
                content = b'wrong tar bytes' if change_archive else archive.read_bytes()
                with patch.object(installer, 'download', side_effect=self.serve({url: content for url in pin['urls']})), \
                        patch.object(installer, 'native') as native:
                    with self.assertRaisesRegex(ValueError, message):
                        installer.stage_official_jcode(pin, stage, 'arm64')
                    native.assert_not_called()

    def test_runtime_exact_manifest_and_suite_executable_digest(self):
        vendor = self.vendor_pin('x86_64')
        official = installer.official_jcode_identity(vendor)
        entries = self.official_runtime('x86_64', vendor)
        archive = self.root / 'runtime.tar.gz'
        self.tar(archive, entries)
        installer.unpack_runtime(archive, self.root / 'verified', VERSION, 'x64', official)
        with self.assertRaisesRegex(ValueError, 'manifest'):
            installer.unpack_runtime(archive, self.root / 'wrong-arch', VERSION, 'arm64', official)
        with self.assertRaisesRegex(ValueError, 'manifest'):
            installer.unpack_runtime(archive, self.root / 'wrong-vendor', VERSION, 'x64', dict(official, sha256=SHA))
        self.tar(archive, dict(entries, sairn=b'tampered CLI'))
        with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch: sairn'):
            installer.unpack_runtime(archive, self.root / 'wrong-cli', VERSION, 'x64', official)
        self.tar(archive, dict(entries, sairn=None))
        with self.assertRaisesRegex(ValueError, 'linked entry'):
            installer.unpack_runtime(archive, self.root / 'linked', VERSION, 'x64', official)
        self.tar(archive, dict(entries, jcode=VENDOR_PAYLOAD))
        with self.assertRaisesRegex(ValueError, 'unexpected or linked entry'):
            installer.unpack_runtime(archive, self.root / 'bundled', VERSION, 'x64', official)

    def test_runtime_checks_suite_publisher_and_runs_the_pinned_jcode_without_policy_overrides(self):
        runtime = self.root / 'runtime'
        runtime.mkdir()
        (runtime / installer.HELPER).touch()
        (runtime / 'release.json').write_bytes(self.official_runtime('arm64', self.vendor_pin())['release.json'])
        jcode = runtime / 'jcode'
        jcode.write_bytes(VENDOR_PAYLOAD)

        def command(program, *args, **kwargs):
            reported = 'jcode v1.5.0 (bcbc2f5fd)' if program == jcode else f'{Path(program).name} {VERSION}'
            return types.SimpleNamespace(returncode=0, stdout=reported, stderr='')

        with patch.object(installer, 'native') as native, patch.object(installer, 'signature') as signature, \
                patch.object(installer, 'verify_cli'), patch.object(installer, 'run', side_effect=command) as execute:
            installer.verify_runtime(runtime, 'arm64', VERSION, TEAM, {}, False)
            self.assertEqual([call.args for call in native.call_args_list], [(runtime / name, 'arm64') for name in installer.BINARIES])
            self.assertEqual([call.args for call in signature.call_args_list],
                             [(runtime / name, None if name == 'jcode' else TEAM) for name in installer.BINARIES])
            self.assertIn((jcode, '--no-update', '--no-selfdev', '--version'), [call.args for call in execute.call_args_list])
            programs = {str(call.args[0]) for call in execute.call_args_list}
            self.assertFalse(programs & {'/usr/sbin/spctl', '/usr/bin/xattr'})
        with patch.object(installer, 'run', side_effect=lambda program, *args, **kwargs: (
                types.SimpleNamespace(returncode=-signal.SIGKILL, stderr='') if program == jcode else command(program))):
            with self.assertRaisesRegex(installer.UpdateBlocked, 'macOS denied or stopped jcode'):
                installer.verify_official_jcode(jcode, {}, IDENTITY)

    def test_runtime_readiness_requires_fresh_guard_when_starting(self):
        runtime = self.root / 'runtime'
        runtime.mkdir()
        (runtime / installer.HELPER).touch()
        (runtime / 'release.json').write_bytes(self.official_runtime('arm64', self.vendor_pin())['release.json'])
        with patch.object(installer, 'native'), patch.object(installer, 'signature'), \
                patch.object(installer, 'verify_cli'), patch.object(installer, 'verify_official_jcode'), \
                patch.object(installer, 'update_output', side_effect=[f'{installer.RUNTIME} {VERSION}', f'{installer.WORKER} {VERSION}']), \
                patch.object(installer, 'output', return_value='usage: activate [--dry-run|--yes]'):
            with self.assertRaisesRegex(ValueError, 'helper lacks --fresh-only'):
                installer.verify_runtime(runtime, 'arm64', VERSION, TEAM, {}, True)

    # Skill refresh (--update stage 1) and the freshness probe (stage 2)

    def test_skill_scope_uses_a_project_lock_that_lists_sairn_init_else_global(self):
        project = self.root / 'project'
        scripts = project / '.agents/skills/sairn-init/scripts'
        scripts.mkdir(parents=True)
        lock = project / 'skills-lock.json'
        for content, expected in ((None, ('--global', self.home)), ('{', ('--global', self.home)),
                                  (json.dumps({'skills': {'other': {}}}), ('--global', self.home)),
                                  (json.dumps({'skills': {'sairn-init': {}}}), ('--project', project))):
            with self.subTest(content=content):
                lock.unlink(missing_ok=True)
                if content is not None:
                    lock.write_text(content)
                self.assertEqual(installer.skill_scope(scripts, self.home), expected)

    def test_refresh_stage_runs_the_pinned_skills_cli_then_reruns_the_refreshed_file(self):
        script = self.root / 'scripts' / SCRIPT.name
        environment = {'PATH': '/opt/node/bin:/usr/bin', 'HOME': str(self.home)}
        for npx, outcome, detail in (('/opt/node/bin/npx', 'All global skills are up to date', 'All global skills are up to date'),
                                     ('/opt/node/bin/npx', OSError('exec format error'), 'npx could not run: exec format error'),
                                     (None, None, 'npx was not found on PATH')):
            result = types.SimpleNamespace(returncode=0, stdout='', stderr=outcome) if isinstance(outcome, str) else None
            with self.subTest(detail=detail), patch.dict(installer.os.environ, environment, clear=True), \
                    patch.object(installer.shutil, 'which', return_value=npx), \
                    patch.object(installer.subprocess, 'run', return_value=result, side_effect=outcome if isinstance(outcome, Exception) else None) as cli, \
                    patch.object(installer.os, 'chdir') as chdir, \
                    patch.object(installer.os, 'execve', side_effect=SystemExit(0)) as rerun:
                with self.assertRaises(SystemExit):
                    installer.refresh_stage(script, self.home)
                # The refresh can replace the Skill directory this run started in, so the re-run starts in home.
                chdir.assert_called_once_with(self.home)
                if npx:
                    self.assertEqual(cli.call_args.args[0], (npx, '--yes', 'skills@1.10.1', 'update', 'sairn', 'sairn-init', '--global', '-y'))
                    self.assertEqual((cli.call_args.kwargs['cwd'], cli.call_args.kwargs['timeout']), (self.home, 180))
                else:
                    cli.assert_not_called()
                program, argv, env = rerun.call_args.args
                self.assertEqual((program, argv), ('/bin/bash', ['/bin/bash', str(script), '--update']))
                self.assertEqual(env, dict(environment, SAIRN_SKILL_REFRESHED='1', SAIRN_SKILL_REFRESH_DETAIL=detail))

    def test_refresh_timeout_reports_failure_without_running_the_update(self):
        with patch.object(installer.shutil, 'which', return_value='/opt/node/bin/npx'), \
                patch.object(installer.subprocess, 'run', side_effect=subprocess.TimeoutExpired('npx', 180)), \
                patch.object(installer.os, 'execve') as rerun, redirect_stdout(io.StringIO()) as output:
            with self.assertRaises(SystemExit) as exit:
                installer.refresh_stage(self.root / SCRIPT.name, self.home)
        self.assertEqual(exit.exception.code, 1)
        for line in ('Status: skill-refresh-failed', 'Command: npx skills update sairn sairn-init --global -y',
                     f'Directory: {self.home}', 'did not finish within 180 seconds'):
            self.assertIn(line, output.getvalue())
        rerun.assert_not_called()

    def test_probe_freshness_reads_only_mains_pin_version(self):
        for code, body, expected in ((0, '{"schema": 99, "version": "0.2.40"}', ('confirmed', '0.2.40')),
                                     (0, '{"version": "0.2.39"}', ('confirmed', '0.2.39')),
                                     (0, '{"version": "0.2.41"}', ('stale', '0.2.41')),
                                     (22, '', ('unconfirmed', None)), (0, '{', ('unconfirmed', None)),
                                     (0, '[]', ('unconfirmed', None)), (0, '{"version": "0.3.0-rc.1"}', ('unconfirmed', None))):
            with self.subTest(body=body), patch.object(installer, 'run', return_value=types.SimpleNamespace(returncode=code, stdout=body)) as run:
                self.assertEqual(installer.probe_freshness(VERSION), expected)
                self.assertEqual(run.call_args.args[-1], installer.MAIN_PIN)
                self.assertTrue(installer.MAIN_PIN.startswith('https://raw.githubusercontent.com/'))
        with patch.object(installer, 'run', side_effect=subprocess.TimeoutExpired('curl', 35)):
            self.assertEqual(installer.probe_freshness(VERSION), ('unconfirmed', None))

    def main_patches(self, script, *mode, env=None):
        environment = dict({'HOME': str(self.home)}, **(env or {}))
        return (patch.object(sys, 'argv', ['-', str(script), *mode]), patch.dict(installer.os.environ, environment, clear=True),
                patch.object(installer.os, 'uname', return_value=types.SimpleNamespace(machine='arm64')),
                patch.object(installer.pwd, 'getpwuid', return_value=types.SimpleNamespace(pw_dir=str(self.home), pw_shell='/bin/bash')))

    def test_update_refreshes_the_skill_before_reading_any_pin(self):
        script = self.root / SCRIPT.name
        argv, environ, uname, account = self.main_patches(script, '--update')
        with argv, environ, uname, account, patch.object(installer, 'refresh_stage', side_effect=SystemExit(0)) as refresh, \
                patch.object(installer, 'read_release_pin') as pin:
            with self.assertRaises(SystemExit):
                installer.main()
        refresh.assert_called_once_with(script, self.home)
        pin.assert_not_called()

    def test_refreshed_update_reports_a_skill_refresh_that_did_not_take_effect(self):
        script = self.root / SCRIPT.name
        self.write_pins(script)
        refreshed = {'SAIRN_SKILL_REFRESHED': '1', 'SAIRN_SKILL_REFRESH_DETAIL': 'All global skills are up to date'}
        argv, environ, uname, account = self.main_patches(script, '--update', env=refreshed)
        with argv, environ, uname, account, patch.object(installer, 'refresh_stage') as refresh, \
                patch.object(installer, 'probe_freshness', return_value=('stale', '0.2.41')), \
                patch.object(installer, 'daemon_snapshot') as snapshot, patch.object(installer, 'suite_update') as update, \
                redirect_stdout(io.StringIO()) as output:
            with self.assertRaises(SystemExit) as exit:
                installer.main()
        self.assertEqual(exit.exception.code, 1)
        for line in ('Status: skill-refresh-failed', 'LocalPinVersion: 0.2.40', 'RemoteVersion: 0.2.41',
                     'Detail: All global skills are up to date', 'Command: npx skills update sairn sairn-init --global -y'):
            self.assertIn(line, output.getvalue())
        for call in (refresh, snapshot, update):
            call.assert_not_called()

    def test_main_refuses_a_missing_or_invalid_pin_before_any_staging(self):
        script = self.root / SCRIPT.name
        refreshed = {'SAIRN_SKILL_REFRESHED': '1'}
        for file in ('release-pin.json', 'jcode-release.json'):
            for document in (None, '{', 'null', '[]', '{}'):
                for mode in (['--yes'], ['--verify', '--desktop-only'], ['--update']):
                    self.write_pins(script)
                    path = script.with_name(file)
                    path.unlink()
                    if document is not None:
                        path.write_text(document)
                    argv, environ, uname, account = self.main_patches(script, *mode, env=refreshed)
                    with self.subTest(file=file, document=document, mode=mode), argv, environ, uname, account, \
                            patch.object(installer, 'probe_freshness', return_value=('confirmed', VERSION)), \
                            patch.object(installer, 'run') as command, patch.object(installer, 'daemon_snapshot') as snapshot, \
                            patch.object(installer, 'stage_release') as stage, patch.object(installer, 'suite_update') as update:
                        with self.assertRaises(installer.SETUP_ERRORS):
                            installer.main()
                        for call in (command, snapshot, stage, update):
                            call.assert_not_called()

    # Fresh setup

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS exclusive copy')
    def test_fresh_setup_stages_the_pinned_release_and_remembers_it_for_the_next_update(self):
        script = self.root / SCRIPT.name
        self.write_pins(script)
        state = self.home / 'Library/Application Support/agent-social/runtime'
        installed = {installer.APP: 'ad-hoc-desktop'}
        real_run = installer.run

        def run(*argv, **options):
            if argv[0] != '/bin/launchctl':
                return real_run(*argv, **options)

        def stage_release(release, staging, machine, desktop_only, *, jcode, installed_jcode=None):
            runtime = staging / 'runtime'
            runtime.mkdir()
            for name in installer.BINARIES:
                payload = VENDOR_PAYLOAD if name == 'jcode' else name.encode()
                (runtime / name).write_bytes(payload)
                installed[name] = hashlib.sha256(payload).hexdigest()
            (runtime / 'release.json').write_bytes(self.official_runtime(machine, jcode)['release.json'])
            return release['version'], release['team_id'], runtime, staging / installer.APP

        def install_runtime(*args):
            state.mkdir(mode=0o700, parents=True)

        argv, environ, uname, account = self.main_patches(script, '--yes', '--release-only')
        with argv, environ, uname, account, patch.object(installer, 'daemon_snapshot', return_value=None), \
                patch.object(installer, 'run', side_effect=run), patch.object(installer, 'output', return_value=''), \
                patch.object(installer, 'verify_app', return_value=installed[installer.APP]), patch.object(installer, 'verify_runtime'), \
                patch.object(installer, 'stage_release', side_effect=stage_release) as stage, \
                patch.object(installer, 'install_runtime', side_effect=install_runtime), patch.object(installer, 'install_desktop'):
            installer.main()
        release = stage.call_args.args[0]
        self.assertEqual((release['version'], release['runtime']['urls'][0]), (VERSION, f'{SITE}{VERSION}/sairn-runtime-macos-arm64.tar.gz'))
        self.assertEqual(stage.call_args.kwargs['jcode']['urls'][0], f'{SITE}jcode/{UPSTREAM_TAG}/jcode-macos-aarch64.tar.gz')
        self.assertEqual(stage.call_args.kwargs['installed_jcode'], self.home / '.local/bin/jcode')
        self.assertEqual(installer.provenance(self.home, state, {}, installed, 'arm64', VERSION, None),
                         {'kind': 'release', 'tag': TAG, 'jcode': IDENTITY})

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS staging path')
    def test_main_does_not_retry_after_installation_begins(self):
        candidate = (VERSION, TEAM, self.root / 'runtime', self.root / installer.APP)
        for mode, installer_method in (([], 'install_runtime'), (['--desktop-only'], 'install_desktop')):
            with self.subTest(mode=mode):
                script = self.root / SCRIPT.name
                self.write_pins(script)
                argv, environ, uname, account = self.main_patches(script, '--yes', *mode)
                with argv, environ, uname, account, patch.object(installer, 'daemon_snapshot', return_value=None), \
                        patch.object(installer, 'run'), patch.object(installer, 'output', return_value=''), \
                        patch.object(installer, 'verify_app'), patch.object(installer, 'verify_runtime'), \
                        patch.object(installer, 'stage_release', return_value=candidate) as stage, \
                        patch.object(installer, installer_method, side_effect=ValueError('failed after install began')) as install:
                    with self.assertRaisesRegex(ValueError, 'failed after install began'):
                        installer.main()
                    install.assert_called_once()
                    stage.assert_called_once()

    # Update

    def update_fixture(self, jcode=VENDOR_SHA):
        program = self.state / 'runtime-releases' / VERSION / installer.RUNTIME
        baseline = (program, {'version': VERSION, 'pid': 43, 'instance': 'current'})
        installed = {installer.APP: SHA, 'sairn': SHA, installer.RUNTIME: SHA, installer.WORKER: SHA, 'jcode': jcode}
        origin = dict(kind='release', tag=TAG, jcode=IDENTITY)
        return baseline, installed, origin, installer.update_paths(self.home, program)

    def update_patches(self, installed, origin):
        return (patch.object(installer, 'home_path'), patch.object(installer, 'fingerprints', return_value=installed),
                patch.object(installer, 'provenance', return_value=origin),
                patch.object(installer, 'check_update_tools', return_value='jcode v1.5.0'))

    def test_update_reports_current_unconfirmed_or_ahead_without_staging(self):
        baseline, installed, origin, paths = self.update_fixture()
        for version, freshness, message, check in (
                (VERSION, 'confirmed', 'already up to date', 'already-current'),
                (VERSION, 'unconfirmed', 'could not be confirmed', 'current-unconfirmed'),
                ('0.2.9', 'confirmed', 'no downgrade', 'installed-newer')):
            home, fingerprints, provenance, tools = self.update_patches(installed, origin)
            with self.subTest(check=check), home, fingerprints, provenance, tools as verify, \
                    patch.object(installer, 'confirm_update_path') as path, patch.object(installer, 'download') as download, \
                    patch.object(installer, 'stage_release') as stage, patch.object(installer, 'repair_jcode') as repair, \
                    patch.object(installer, 'apply_update') as cutover, redirect_stdout(io.StringIO()) as output:
                installer.suite_update(self.release(version=version), self.vendor_pin(), freshness, self.root, 'arm64',
                                       self.home, self.state, '/bin/zsh', baseline)
                for line in (message, f'verified SAIRN {VERSION}', f'UpdateCheck: {check}', f'SkillRefresh: {freshness}'):
                    self.assertIn(line, output.getvalue())
                self.assertEqual(verify.call_args.kwargs['official'], IDENTITY)
                path.assert_called_once_with(self.home, '/bin/zsh', paths, jcode=True)
                for change in (download, stage, repair, cutover):
                    change.assert_not_called()

    def test_update_installs_the_pinned_newer_release_and_keeps_a_pinned_jcode(self):
        for jcode, kept in ((VENDOR_SHA, IDENTITY), (SHA, None), (None, None)):
            baseline, installed, origin, paths = self.update_fixture(jcode)
            release = self.release(version='0.3.0')
            work = Path(tempfile.mkdtemp(dir=self.root))
            home, fingerprints, provenance, tools = self.update_patches(installed, origin)
            with self.subTest(jcode=jcode), home, fingerprints, provenance, tools as verify, \
                    patch.object(installer, 'confirm_update_path') as path, patch.object(installer, 'stage_release') as stage, \
                    patch.object(installer, 'prepare_update') as prepare, patch.object(installer, 'apply_update') as cutover, \
                    patch.object(installer, 'repair_jcode') as repair, redirect_stdout(io.StringIO()) as output:
                installer.suite_update(release, self.vendor_pin(), 'confirmed', work, 'arm64', self.home, self.state, '/bin/zsh', baseline)
                self.assertIs(stage.call_args.args[0], release)
                self.assertEqual(stage.call_args.kwargs['installed_jcode'], paths['jcode'] if kept else None)
                self.assertEqual(verify.call_args.kwargs['official'], kept)
                self.assertEqual(path.call_args.kwargs['jcode'], kept is not None)
                self.assertIs(cutover.call_args.args[0], prepare.return_value)
                self.assertEqual(cutover.call_args.args[1], dict(kind='release', tag='runtime-v0.3.0'))
                self.assertEqual(cutover.call_args.args[-1], kept)
                self.assertIn('UpdateCheck: updated', output.getvalue())
                self.assertIn('/releases/tag/runtime-v0.3.0', output.getvalue())
                repair.assert_not_called()

    def test_update_repairs_only_a_missing_or_changed_jcode_of_the_current_release(self):
        for jcode in (None, SHA):
            baseline, installed, origin, paths = self.update_fixture(jcode)
            work = Path(tempfile.mkdtemp(dir=self.root))
            vendor = self.vendor_pin()
            home, fingerprints, provenance, tools = self.update_patches(installed, origin)
            with self.subTest(jcode=jcode), home, fingerprints, provenance, tools as verify, \
                    patch.object(installer, 'confirm_update_path') as path, patch.object(installer, 'stage_release') as stage, \
                    patch.object(installer, 'apply_update') as cutover, patch.object(installer, 'repair_jcode') as repair, \
                    redirect_stdout(io.StringIO()) as output:
                installer.suite_update(self.release(), vendor, 'confirmed', work, 'arm64', self.home, self.state, '/bin/zsh', baseline)
                repair.assert_called_once_with(vendor, work / 'release', 'arm64', self.home, self.state, '/bin/zsh', ANY,
                                               paths, installed, origin, VERSION)
                self.assertIsNone(verify.call_args.kwargs['official'])
                self.assertFalse(path.call_args.kwargs['jcode'])
                self.assertIn('UpdateCheck: repaired', output.getvalue())
                stage.assert_not_called()
                cutover.assert_not_called()

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS exclusive copy and exchange')
    def test_jcode_repair_replaces_only_jcode_and_its_receipt_or_restores_both(self):
        vendor, archive = self.official_archive('arm64', VENDOR_PAYLOAD)
        for changed, tag, failure in ((b'self-updated jcode', TAG, None), (None, TAG, None), (b'self-updated jcode', None, None),
                                      (b'self-updated jcode', TAG, ValueError('Jcode did not report the pinned release')),
                                      (None, TAG, ValueError('Jcode did not report the pinned release'))):
            with self.subTest(changed=changed, tag=tag, failure=failure):
                home = Path(tempfile.mkdtemp(dir=self.root))
                state = home / 'runtime'
                state.mkdir(mode=0o700)
                (home / '.local/bin').mkdir(parents=True)
                paths = installer.update_paths(home, state / 'runtime-releases' / VERSION / installer.RUNTIME)
                if changed is not None:
                    paths['jcode'].write_bytes(changed)
                _, installed, origin, _ = self.update_fixture(changed and hashlib.sha256(changed).hexdigest())
                origin = dict(origin, tag=tag)
                receipt = state / installer.UPDATE_RECEIPT
                if tag:
                    installer.write_update_receipt(receipt, 'arm64', VERSION, origin, dict(installed, jcode=VENDOR_SHA))
                before = receipt.read_bytes() if tag else None
                stage = home / 'work'
                stage.mkdir()
                with patch.object(installer, 'download', side_effect=self.serve({vendor['urls'][0]: archive.read_bytes()})), \
                        patch.object(installer, 'native'), patch.object(installer, 'signature'), \
                        patch.object(installer, 'verify_official_jcode', return_value='jcode v1.5.0', side_effect=failure), \
                        patch.object(installer, 'confirm_update_path') as path, redirect_stdout(io.StringIO()):
                    if failure:
                        with self.assertRaisesRegex(ValueError, 'did not report'):
                            installer.repair_jcode(vendor, stage, 'arm64', home, state, '/bin/zsh', {}, paths, installed, origin, VERSION)
                        self.assertEqual(paths['jcode'].read_bytes() if changed else paths['jcode'].exists(), changed or False)
                        self.assertEqual(receipt.read_bytes() if tag else receipt.exists(), before or False)
                        path.assert_not_called()
                        continue
                    installer.repair_jcode(vendor, stage, 'arm64', home, state, '/bin/zsh', {}, paths, installed, origin, VERSION)
                self.assertEqual(paths['jcode'].read_bytes(), VENDOR_PAYLOAD)
                saved = json.loads(receipt.read_text())
                self.assertEqual((saved['files'], saved['origin']), (dict(installed, jcode=VENDOR_SHA), dict(origin, tag=TAG)))
                path.assert_called_once_with(home, '/bin/zsh', paths)
                # The next update recognizes the repaired install from its receipt.
                self.assertEqual(installer.provenance(home, state, paths, dict(installed, jcode=VENDOR_SHA), 'arm64', VERSION, None),
                                 dict(origin, tag=TAG))

    def test_update_path_check_refuses_another_jcode_even_when_ours_is_missing(self):
        paths = installer.update_paths(self.home, self.state / 'runtime-releases' / VERSION / installer.RUNTIME)
        sairn, ours, theirs = str(paths['sairn']), str(paths['jcode']), '/opt/homebrew/bin/jcode'
        for jcode, resolved, which, message in (
                (False, (sairn, ''), None, None),
                (False, (sairn, ours), None, None),
                (False, (sairn, theirs), None, 'jcode resolves to a different installation'),
                (False, (sairn, ''), theirs, 'jcode resolves to a different installation'),
                (True, (sairn, ours), None, None),
                (True, (sairn, ''), None, 'did not resolve')):
            with self.subTest(jcode=jcode, resolved=resolved, which=which), \
                    patch.object(installer, 'login_shell', return_value=([], resolved)), \
                    patch.object(installer.shutil, 'which', side_effect=lambda name: which if name == 'jcode' else None):
                if message:
                    with self.assertRaisesRegex(ValueError, message):
                        installer.confirm_update_path(self.home, '/bin/zsh', paths, jcode=jcode)
                else:
                    installer.confirm_update_path(self.home, '/bin/zsh', paths, jcode=jcode)

    def test_update_tools_skip_only_a_jcode_that_will_be_replaced(self):
        program = self.state / 'runtime-releases' / VERSION / installer.RUNTIME
        baseline = (program, {'version': VERSION, 'pid': None})
        paths = installer.update_paths(self.home, program)
        with patch.object(installer, 'verify_cli') as cli, patch.object(installer, 'confirm_snapshot'), \
                patch.object(installer, 'update_output', side_effect=lambda path, *args, **kw: f'{Path(path).name} {VERSION}') as run, \
                patch.object(installer, 'verify_official_jcode', return_value='jcode v1.5.0') as official:
            self.assertIn('not the pinned', installer.check_update_tools(paths, self.state, baseline, {}, official=None))
            official.assert_not_called()
            self.assertNotIn(paths['jcode'], [call.args[0] for call in run.call_args_list])
            self.assertEqual(installer.check_update_tools(paths, self.state, baseline, {}, official=IDENTITY), 'jcode v1.5.0')
            official.assert_called_once_with(paths['jcode'], {}, IDENTITY)
            self.assertEqual(cli.call_count, 2)

    def test_receipt_tolerates_only_a_missing_or_changed_jcode(self):
        self.state.mkdir(mode=0o700)
        runtime = self.root / 'staged'
        runtime.mkdir()
        (runtime / 'release.json').write_text(json.dumps(dict(version=VERSION, arch='arm64', jcode_tag=UPSTREAM_TAG, jcode_sha256=SHA)))
        files = {name: SHA for name in (*installer.BINARIES, installer.APP)}
        origin = installer.staged_origin(dict(kind='release', tag=TAG), runtime, files)
        self.assertEqual(origin, dict(kind='release', tag=TAG, jcode=dict(tag=UPSTREAM_TAG, sha256=SHA)))
        installer.write_update_receipt(self.state / installer.UPDATE_RECEIPT, 'arm64', VERSION, origin, files)
        for jcode in (SHA, None, '0' * 64):
            self.assertEqual(installer.provenance(self.home, self.state, {}, dict(files, jcode=jcode), 'arm64', VERSION, TEAM), origin)
        with self.assertRaisesRegex(ValueError, 'no longer match'):
            installer.provenance(self.home, self.state, {}, dict(files, sairn='0' * 64), 'arm64', VERSION, TEAM)
        with self.assertRaisesRegex(ValueError, 'invalid upstream Jcode identity'):
            installer.staged_origin(dict(kind='release', tag=TAG), runtime, dict(files, jcode='0' * 64))

    def test_fingerprints_record_a_missing_or_unusable_jcode_as_none(self):
        program = self.state / 'runtime-releases' / VERSION / installer.RUNTIME
        program.parent.mkdir(parents=True)
        paths = installer.update_paths(self.home, program)
        paths['jcode'].parent.mkdir(parents=True)
        for name in installer.BINARIES[:-1]:
            paths[name].write_bytes(name.encode())
        expected = {installer.APP: 'app', **{name: hashlib.sha256(name.encode()).hexdigest() for name in installer.BINARIES[:-1]}}
        with patch.object(installer, 'verify_app', return_value='app'), patch.object(installer, 'native'), \
                patch.object(installer, 'signature'):
            self.assertEqual(installer.fingerprints(paths, 'arm64', VERSION), dict(expected, jcode=None))
            paths['jcode'].write_bytes(VENDOR_PAYLOAD)
            self.assertEqual(installer.fingerprints(paths, 'arm64', VERSION), dict(expected, jcode=VENDOR_SHA))
            paths['jcode'].unlink()
            paths['jcode'].symlink_to(paths['sairn'])
            self.assertEqual(installer.fingerprints(paths, 'arm64', VERSION), dict(expected, jcode=None))

    def test_candidate_file_drift_restores_the_previous_suite_and_blocks(self):
        previous = dict(version='0.2.39', pid=42, protocol=1, instance='old')
        program = self.state / 'runtime-releases/0.2.39' / installer.RUNTIME
        baseline = (program, previous)
        candidate = dict(version=VERSION, pid=43, protocol=1, instance='candidate')
        current = (self.state / 'runtime-releases' / VERSION / installer.RUNTIME, candidate)
        runtime = self.root / 'runtime'
        runtime.mkdir()
        (runtime / 'release.json').write_bytes(self.official_runtime('arm64', self.vendor_pin())['release.json'])

        def handoff(_helper, _runtime, _state, _version, _env, _previous, _stopped, smoke, _restore, _stage):
            with self.assertRaises(ValueError) as failure:
                smoke(candidate)
            return dict(phase='restored', info=previous, rejected=False), failure.exception

        suite = (VERSION, TEAM, runtime, self.root / installer.APP), {installer.APP: SHA, 'jcode': VENDOR_SHA}
        origin = dict(kind='release', tag=TAG)
        with patch.object(installer, 'verify_update_job'), patch.object(installer, 'home_path'), \
                patch.object(installer, 'UpdateFile'), patch.object(installer, 'fingerprints', return_value={}), \
                patch.object(installer, 'check_update_tools', return_value='jcode v1.5.0'), \
                patch.object(installer, 'daemon_snapshot', side_effect=[baseline, current, baseline]), \
                patch.object(installer, 'transfer_update', side_effect=handoff), redirect_stdout(io.StringIO()):
            with self.assertRaisesRegex(installer.UpdateBlocked, 'installed candidate differs from staging'):
                installer.apply_update(suite, origin, self.root, 'arm64', self.home, self.state, '/bin/zsh', {},
                                       installer.update_paths(self.home, program), baseline, {}, origin, None)

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS exclusive copy and exchange')
    def test_atomic_update_retains_original_and_refuses_foreign_entry(self):
        previous, candidate = self.home / 'jcode', self.root / 'jcode'
        previous.write_bytes(b'previous')
        candidate.write_bytes(b'candidate')
        previous_inode = previous.stat().st_ino
        replacement = installer.UpdateFile(previous, candidate)
        replacement.apply()
        self.assertEqual(previous.read_bytes(), b'candidate')
        self.assertEqual(replacement.backup.stat().st_ino, previous_inode)
        replacement.restore()
        self.assertEqual(previous.stat().st_ino, previous_inode)
        self.assertEqual(replacement.backup.read_bytes(), b'candidate')
        previous.write_bytes(b'foreign now')
        with self.assertRaisesRegex(ValueError, 'update target changed'):
            replacement.apply()
        self.assertEqual(previous.read_bytes(), b'foreign now')

    def test_stopped_runtime_requires_a_saved_definition_and_checks_without_starting(self):
        self.state.mkdir(mode=0o700)
        with self.assertRaisesRegex(ValueError, 'no matching saved Runtime definition'):
            installer.stopped_baseline(self.home, self.state)
        suffix = hashlib.sha256(f'{installer.UID}\0{self.state}'.encode()).hexdigest()[:32]
        label = f'{installer.LABEL}.{suffix}'
        saved = self.home / f'Library/LaunchAgents/{label}.plist'
        saved.parent.mkdir(parents=True)
        program = self.state / 'runtime-releases' / VERSION / installer.RUNTIME
        saved.write_bytes(plistlib.dumps(dict(Label=label, ProgramArguments=[str(program), 'serve', '--state-dir', str(self.state)])))
        saved.chmod(0o600)
        stopped = dict(version=VERSION, pid=None, protocol=None, instance=None)
        self.assertEqual(installer.stopped_baseline(self.home, self.state), (program, stopped))
        saved.write_bytes(plistlib.dumps(dict(Label=label, ProgramArguments=[str(program), 'serve', '--state-dir', str(self.home / 'old-runtime')])))
        with self.assertRaisesRegex(ValueError, 'saved Runtime definition is not recognizable'):
            installer.stopped_baseline(self.home, self.state)
        with patch.object(installer, 'update_output', return_value=f'Verified gui/test: {json.dumps(stopped)}') as command:
            installer.verify_update_job(self.root / installer.HELPER, self.state, stopped, {})
            self.assertEqual(command.call_args.args[-1], '--stopped')
            self.assertNotIn('activate', command.call_args.args)

    def test_update_has_no_other_options(self):
        for option in ('--desktop-only', '--release-only', '--add-to-path', '--yes'):
            result = subprocess.run(['/bin/bash', SCRIPT, '--update', option], capture_output=True, text=True)
            self.assertEqual(result.returncode, 2)
            self.assertIn('--update', result.stderr)

    def test_only_policy_like_failures_are_reported_as_blocked(self):
        for code, stderr, kind in [(-signal.SIGKILL, '', installer.UpdateBlocked),
                                   (1, 'LSOpenURLsWithRole() failed with error -10826', installer.UpdateBlocked),
                                   (1, 'Permission denied', installer.UpdateBlocked),
                                   (-signal.SIGSEGV, '', ValueError), (1, 'startup failed', ValueError)]:
            with self.subTest(code=code, stderr=stderr), patch.object(installer, 'run',
                    return_value=types.SimpleNamespace(returncode=code, stderr=stderr)):
                with self.assertRaises(kind) as error:
                    installer.update_output('/usr/bin/open', 'SAIRN.app')
                self.assertIs(type(error.exception), kind)

    def test_smoke_reopens_an_already_running_desktop(self):
        app = self.home / 'Applications' / installer.APP
        with patch.object(installer, 'desktop_pid', return_value=43) as desktop_pid, \
                patch.object(installer, 'update_output') as open_app, patch.object(installer, 'wait_for_window') as window:
            installer.smoke_desktop(app)
            desktop_pid.assert_called_once_with(app)
            open_app.assert_called_once_with('/usr/bin/open', app)
            window.assert_called_once_with(app, update=True)

    # Desktop, Daemon and Runtime activation (unchanged machinery)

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
    def test_real_ditto_desktop_archive_and_exclusive_copy_without_download_marking(self):
        app = self.root / installer.APP
        info = app / 'Contents/Info.plist'
        info.parent.mkdir(parents=True)
        info.write_bytes(plistlib.dumps({'CFBundleIdentifier': installer.BUNDLE_ID}))
        archive = self.root / 'app.zip'
        installer.run('/usr/bin/ditto', '-c', '-k', '--keepParent', app, archive)
        extracted = self.root / 'desktop'
        installer.unpack_desktop(archive, extracted)
        destination = self.home / installer.APP
        installer.copy_new(extracted / installer.APP, destination)
        self.assertEqual((destination / 'Contents/Info.plist').read_bytes(), info.read_bytes())
        self.assertNotEqual(installer.run('/usr/bin/xattr', '-p', 'com.apple.quarantine', destination, check=False).returncode, 0)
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
            run.return_value = types.SimpleNamespace(returncode=0, stderr=f'Signature=adhoc\nCDHash={"a" * 40}\n')
            self.assertEqual(installer.verify_app(app, 'arm64', VERSION, None), 'a' * 40)
            self.assertEqual([call.args[0] for call in run.call_args_list], ['/usr/bin/codesign', '/usr/bin/codesign'])
            run.reset_mock()
            run.return_value = signature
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

    # Maintainer builder (scripts/build-macos.sh)

    @unittest.skipUnless(sys.platform == 'darwin' and shutil.which('node'), 'requires macOS package tools and Node')
    def test_builder_pins_worker_and_never_signs_or_packages_vendor_jcode(self):
        repo = self.root / 'source'
        scripts, tools = repo / 'scripts', self.root / 'tools'
        manifest = repo / 'skills/sairn-init/scripts/jcode-release.json'
        for directory in (scripts, tools, manifest.parent, repo / 'desktop-tauri', repo / 'third_party'):
            directory.mkdir(parents=True)
        build = scripts / 'build-macos.sh'
        text = BUILDER.read_text()
        for tool in ('codesign', 'xcrun', 'lipo'):
            text = text.replace(f'/usr/bin/{tool}', str(tools / tool))
        build.write_text(text)
        (scripts / 'sync-release-versions.mjs').touch()
        (scripts / installer.HELPER).touch()
        (repo / 'third_party/JCODE-LICENSE.txt').touch()
        (repo / 'release-versions.json').write_text(json.dumps({'desktop': VERSION}))
        payload = b'publisher asset'
        vendor, _ = self.official_archive('arm64', payload)
        entry = {key: vendor[key] for key in ('name', 'size', 'sha256', 'binary_sha256')}
        manifest.write_text(json.dumps(self.vendor_manifest({'macos-arm64': entry})))
        binary = self.root / 'vendor-jcode'
        binary.write_bytes(payload)
        binary.chmod(0o700)
        target_dir = self.root / 'cargo-target'
        release_dir = target_dir / 'aarch64-apple-darwin/release'
        app = release_dir / 'bundle/macos/SAIRN.app/Contents/MacOS'
        app.mkdir(parents=True)
        for path in (app / 'sairn-desktop', *(release_dir / name for name in installer.BINARIES[:-1])):
            path.write_text('stand-in SAIRN artifact')
            path.chmod(0o700)
        for name, script in {
            'codesign': 'printf "%s\\n" "$*" >> "$SIGN_LOG"',
            'xcrun': 'test "$*" = "--find clang"',
            'lipo': 'test "$1" = "-archs" && printf "arm64\\n"',
            'cargo': 'test "$SAIRN_MACOS_JCODE_SHA256" = "$PIN_SHA" && printf "%s\\n" "$*" >> "$CARGO_LOG"',
            'rustup': 'exit 0', 'npm': 'exit 0',
        }.items():
            (tools / name).write_text('#!/bin/bash\n' + script + '\n')
            (tools / name).chmod(0o700)
        (tools / 'node').symlink_to(shutil.which('node'))
        sign_log, cargo_log = self.root / 'sign.log', self.root / 'cargo.log'
        env = dict(installer.SYSTEM, PATH=f'{tools}:{installer.SYSTEM["PATH"]}', HOME=str(self.home),
                   CARGO_TARGET_DIR=str(target_dir), SIGN_LOG=str(sign_log), CARGO_LOG=str(cargo_log),
                   PIN_SHA=vendor['binary_sha256'])
        command = ('/bin/bash', build)
        wrong = self.root / 'unapproved-jcode'
        wrong.write_bytes(b'not the official asset')
        wrong.chmod(0o700)
        bad = subprocess.run((*command, self.root / 'invalid-build', 'arm64', wrong), env=env, text=True, capture_output=True)
        self.assertNotEqual(bad.returncode, 0, bad.stdout)
        self.assertIn('official Jcode executable SHA-256 mismatch', bad.stderr)
        self.assertFalse(cargo_log.exists())
        self.assertFalse(sign_log.exists())

        output = self.root / 'packages-build'
        subprocess.run((*command, output, 'arm64'), env=env, check=True, capture_output=True)
        with tarfile.open(output / 'packages/sairn-runtime-macos-arm64.tar.gz', 'r:gz') as package:
            self.assertEqual(set(package.getnames()), set(self.official_runtime('arm64', vendor)))
            self.assertEqual(json.load(package.extractfile('release.json')), json.loads(self.official_runtime('arm64', vendor)['release.json']))
        prepared = self.root / 'prepare-build'
        signing = dict(env, SAIRN_APPLE_SIGNING_IDENTITY='Developer ID Application: Stub', SAIRN_APPLE_NOTARY_PREPARE='1')
        subprocess.run((*command, prepared, 'arm64', binary), env=signing, check=True, capture_output=True)
        with zipfile.ZipFile(prepared / 'notarization.zip') as package:
            self.assertNotIn('jcode', {Path(name).name for name in package.namelist()})
            self.assertIn('distribution/runtime/agent-social-worker', package.namelist())
        self.assertFalse((prepared / 'packages').exists())
        self.assertEqual([line for line in sign_log.read_text().splitlines() if str(binary) in line],
                         [f'--verify --strict {binary}'])
        self.assertEqual(sum('agent-social-worker' in line for line in cargo_log.read_text().splitlines()), 2)
        self.assertFalse((output / 'runtime/jcode').exists())
        self.assertFalse((prepared / 'runtime/jcode').exists())
        self.assertEqual(installer.digest(binary), vendor['binary_sha256'])


if __name__ == '__main__':
    unittest.main()
