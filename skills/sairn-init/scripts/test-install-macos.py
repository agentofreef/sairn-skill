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
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

SCRIPT = Path(__file__).with_name('install-macos.sh')
BUILDER = SCRIPT.resolve().parents[3] / 'scripts/build-macos.sh'
SHELL, CODE = SCRIPT.read_text().split("<<'PY'\n", 1)
installer = types.ModuleType('installer')
exec(compile('\n' * SHELL.count('\n') + CODE.rsplit('\nPY', 1)[0], str(SCRIPT), 'exec'), vars(installer))
VERSION, TEAM, TAG = '0.2.40', 'TEAM012345', 'v0.2.40'
UPSTREAM_TAG = 'v1.5.0'
SHA = 'f' * 64
VENDOR_SHA = hashlib.sha256(b'first runtime build: jcode').hexdigest()
SOURCE = {'enabled': True, 'tag': 'source-v0.2.40', 'commit': '1' * 40}
ARGS = types.SimpleNamespace(yes=True, verify=False, desktop_only=False, add_to_path=False, source_dir=None, release_only=False)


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
                   'targets': {arch: dict(self.target(arch), jcode_sha256=VENDOR_SHA) for arch in ('arm64', 'x64')}}
        return {'release': release, 'source': {'enabled': False}, 'upstream_jcode': self.vendor_manifest()}

    def latest_listing(self, version=VERSION):
        tag = f'runtime-v{version}'
        assets = []
        for arch in ('arm64', 'x64'):
            for kind in ('runtime', 'desktop'):
                name = self.target(arch)[kind]['name']
                url = f'https://github.com/{installer.REPO}/releases/download/{tag}/{name}'
                assets.append(dict(name=name, browser_download_url=url, digest=f'sha256:{SHA}', state='uploaded'))
        return dict(tag_name=tag, draft=False, prerelease=False, published_at='2026-12-08T00:00:00Z', assets=assets)

    def vendor_manifest(self, machine='arm64', pin=None):
        targets = {target: dict(name=name, sha256=SHA, binary_sha256=VENDOR_SHA if target.startswith('macos-') else SHA)
                   for target, name in installer.JCODE_TARGETS.items()}
        if pin is not None:
            targets[f'macos-{installer.ARCHES[machine]}'] = {key: value for key, value in pin.items() if key != 'tag'}
        return dict(tag=UPSTREAM_TAG, targets=targets)

    def vendor_pin(self, machine='arm64'):
        return installer.official_jcode_pin(self.vendor_manifest(), machine)

    def write_install_pins(self, script, pins=None):
        pins = dict(self.pins() if pins is None else pins)
        upstream = pins.pop('upstream_jcode')
        script.with_name('macos-release.json').write_text(json.dumps(pins))
        script.with_name('jcode-release.json').write_text(json.dumps(upstream))

    def official_archive(self, machine, payload, *, members=None):
        name = installer.JCODE_ASSETS[machine]
        archive = self.root / name
        binary = name.removesuffix('.tar.gz')
        self.tar(archive, {binary: payload} if members is None else members)
        return dict(tag=UPSTREAM_TAG, name=name, sha256=installer.digest(archive),
                    binary_sha256=hashlib.sha256(payload).hexdigest()), archive

    def upstream_release(self, pin):
        url = f'https://github.com/{installer.JCODE_REPO}/releases/download/{pin["tag"]}/{pin["name"]}'
        published = dict(tag_name=pin['tag'], draft=False, prerelease=False, published_at='2026-12-08T06:25:14Z',
                         assets=[dict(name=pin['name'], state='uploaded', browser_download_url=url, digest=f'sha256:{pin["sha256"]}')])
        return url, published

    def official_runtime(self, machine, pin):
        entries = {name: name.encode() for name in (*installer.BINARIES[:-1], installer.HELPER, 'JCODE-LICENSE.txt')}
        entries['release.json'] = json.dumps(dict(version=VERSION, arch=installer.ARCHES[machine],
                                                  jcode_tag=pin['tag'], jcode_sha256=pin['binary_sha256'])).encode()
        entries['SHA256SUMS.txt'] = ''.join(f'{hashlib.sha256(data).hexdigest()}  {name}\n' for name, data in entries.items()).encode()
        return entries

    def test_release_disabled_with_no_approved_source(self):
        pins = self.pins()
        pins['release']['enabled'] = False
        with patch.object(installer, 'run') as commands, redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(ValueError, 'no approved macOS release or public source tag'):
                installer.stage_suite(pins, ARGS, self.root, 'arm64', self.home)
            commands.assert_not_called()

    def test_release_only_never_uses_source_when_the_release_is_missing_or_rejected(self):
        args = types.SimpleNamespace(yes=True, release_only=True, desktop_only=False)
        for machine, arch in installer.ARCHES.items():
            for enabled, reason in [(False, 'release is disabled'), (True, 'bad publisher')]:
                with self.subTest(arch=arch, enabled=enabled):
                    stage = self.root / f'{arch}-{enabled}'
                    stage.mkdir()
                    pins = self.pins()
                    pins['release']['enabled'] = enabled
                    pins['source'] = SOURCE
                    with patch.object(installer, 'stage_release', side_effect=ValueError('bad publisher')), \
                            patch.object(installer, 'read_source_cache') as cached, \
                            patch.object(installer, 'stage_source') as build:
                        with self.assertRaisesRegex(ValueError, f'macOS {arch} .*{reason}.* no source build attempted'):
                            installer.stage_suite(pins, args, stage, machine, self.home, existing=True)
                        cached.assert_not_called()
                        build.assert_not_called()

    def test_ready_signed_release_precedes_source(self):
        args = types.SimpleNamespace(yes=True, release_only=True, desktop_only=False)
        for machine in ('arm64', 'x86_64'):
            stage = self.root / machine
            stage.mkdir()
            signed = stage / 'pinned-release'
            candidate = (VERSION, TEAM, signed / 'runtime', signed / installer.APP)
            with patch.object(installer, 'stage_release', return_value=candidate) as release, \
                    patch.object(installer, 'stage_source') as source, \
                    patch.object(installer, 'verify_app', return_value='desktop-signature') as verify_app, \
                    patch.object(installer, 'verify_runtime') as verify_runtime:
                self.assertEqual(installer.stage_suite(self.pins(), args, stage, machine, self.home, True),
                                 ((*candidate, 'desktop-signature'), None))
                release.assert_called_once_with(self.pins()['release'], signed, machine, False, upstream=self.vendor_pin(machine))
                verify_app.assert_called_once_with(candidate[3], machine, VERSION, TEAM)
                verify_runtime.assert_called_once_with(candidate[2], machine, VERSION, TEAM,
                                                      dict(installer.SYSTEM, HOME=str(signed)), True)
                source.assert_not_called()

    def test_downloaded_release_denied_by_macos_does_not_try_source(self):
        pins = self.pins()
        pins['release']['team_id'] = None
        pins['source'] = SOURCE
        with patch.object(installer, 'stage_release'), \
                patch.object(installer, 'ready_suite', side_effect=installer.UpdateBlocked('macOS denied launch')), \
                patch.object(installer, 'stage_source') as build:
            with self.assertRaisesRegex(installer.UpdateBlocked, 'macOS denied launch'):
                installer.stage_suite(pins, ARGS, self.root, 'arm64', self.home)
            build.assert_not_called()

    def test_release_failures_try_verified_source_in_separate_scratch(self):
        for step, reason in [('stage_release', 'download failed'), ('stage_release', 'SHA-256 mismatch'),
                             ('verify_app', 'bad publisher'), ('verify_app', 'notarization rejected'),
                             ('verify_runtime', 'Runtime helper lacks --fresh-only')]:
            with self.subTest(reason=reason):
                stage = self.root / reason
                stage.mkdir()
                signed, local = stage / 'pinned-release', stage / 'source-build'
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
                    stage_source.assert_called_once_with(installer.source_pin(SOURCE, ARGS), local, 'arm64', self.home,
                                                         upstream=self.vendor_pin())
                    self.assertEqual(verify_app.call_args.args, (built[3], 'arm64', VERSION, None))
                    self.assertEqual(verify_runtime.call_args.args, (built[2], 'arm64', VERSION, None,
                                                                     dict(installer.SYSTEM, HOME=str(local)), True))
                    self.assertIn(reason, stderr.getvalue())
                    self.assertEqual(list(self.home.iterdir()), [])

    def test_failed_verify_does_not_build(self):
        args = types.SimpleNamespace(yes=False, desktop_only=False, release_only=False)
        with patch.object(installer, 'stage_release', side_effect=ValueError('bad publisher')), \
                patch.object(installer, 'stage_source') as source:
            with self.assertRaisesRegex(ValueError, 'bad publisher.*--verify does not build'):
                installer.stage_suite(self.pins(), args, self.root, 'arm64', self.home)
            source.assert_not_called()

    def test_unavailable_source_reports_both_failures(self):
        args = ARGS
        with patch.object(installer, 'stage_release', side_effect=ValueError('bad publisher')), redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(ValueError, 'bad publisher.*no approved macOS release or public source tag'):
                installer.stage_suite(self.pins(), args, self.root, 'arm64', self.home)

    def source_candidate(self, directory, *, legacy=False):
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
        if not legacy:
            (runtime / 'release.json').write_bytes(self.official_runtime('arm64', self.vendor_pin())['release.json'])
            installer.quarantine(runtime / 'jcode')
        return VERSION, None, runtime, app

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS exclusive copy')
    def test_source_repeat_uses_exact_private_build_even_after_release_is_enabled(self):
        pins = dict(self.pins(), source=SOURCE)
        first, second = (self.root / name for name in ('first', 'second'))
        first.mkdir()
        second.mkdir()

        def build(pin, local, machine, home, *, upstream):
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
        official = installer.official_jcode_identity(self.vendor_pin())
        key = installer.source_cache_key(installer.source_pin(SOURCE, ARGS), 'arm64', ARGS.desktop_only, official)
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
            with self.assertRaisesRegex(ValueError, 'invalid upstream Jcode identity'):
                installer.stage_suite(pins, ARGS, self.root, 'arm64', self.home, existing=True)
            cache.chmod(0o755)
            with self.assertRaisesRegex(ValueError, 'unsafe path'):
                installer.stage_suite(pins, ARGS, self.root, 'arm64', self.home, existing=True)
            build.assert_not_called()
            verify.assert_not_called()

    def test_desktop_only_release_never_requires_or_downloads_runtime(self):
        pins = self.pins()
        pins['release']['team_id'] = None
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

        args = types.SimpleNamespace(yes=True, desktop_only=True, release_only=True)
        with patch.object(installer, 'download', side_effect=download) as fetch, patch.object(installer, 'unpack_desktop') as unpack, \
                patch.object(installer, 'quarantine'), patch.object(installer, 'verify_app', return_value='publisher'), \
                patch.object(installer, 'stage_source') as source, patch.object(installer, 'verify_runtime') as runtime:
            staged, cache = installer.stage_suite(pins, args, self.root, 'arm64', self.home, True)
            self.assertEqual(staged[-1], 'publisher')
            self.assertIsNone(cache)
            self.assertEqual([call.args[0] for call in fetch.call_args_list], [listing_url, desktop['url']])
            source.assert_not_called()
            runtime.assert_not_called()
            self.assertEqual(list(self.home.iterdir()), [])
            unpack.reset_mock()
            payloads[desktop['url']] = b'not the pinned desktop archive'
            with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch'):
                installer.stage_release(pins['release'], self.root, 'arm64', True, upstream=self.vendor_pin())
            unpack.assert_not_called()

    def test_main_refuses_missing_or_malformed_vendor_manifest_before_any_staging(self):
        script = self.root / SCRIPT.name
        manifest = script.with_name('jcode-release.json')
        pins = dict(self.pins(), source=dict(SOURCE, jcode={'macos-arm64': self.vendor_pin()}))
        self.write_install_pins(script, pins)
        valid = manifest.read_text()
        wrong_arch = json.loads(valid)
        wrong_arch['targets']['macos-x64']['binary_sha256'] = 'invalid'
        corrupt = (None, '{', 'null', '{}', json.dumps(wrong_arch), valid.replace('"tag":', '"tag": "v1.0.0", "tag":'))
        modes = (['--yes'], ['--update'], ['--verify', '--desktop-only'],
                 ['--yes', '--source-dir', str(self.root), '--source-revision', SOURCE['commit']])
        for document in corrupt:
            manifest.unlink(missing_ok=True)
            if document is not None:
                manifest.write_text(document)
            for mode in modes:
                with self.subTest(mode=mode[0], document=document), patch.object(sys, 'argv', ['-', str(script), *mode]), \
                        patch.object(installer.os, 'uname', return_value=types.SimpleNamespace(machine='arm64')), \
                        patch.object(installer, 'run') as command, patch.object(installer, 'daemon_snapshot') as snapshot, \
                        patch.object(installer, 'stage_suite') as setup, patch.object(installer, 'suite_update') as update:
                    with self.assertRaisesRegex(ValueError, '(missing required|invalid) jcode-release.json'):
                        installer.main()
                    command.assert_not_called()
                    snapshot.assert_not_called()
                    setup.assert_not_called()
                    update.assert_not_called()

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS staging path')
    def test_main_does_not_retry_after_installation_begins(self):
        candidate = (VERSION, TEAM, self.root / 'runtime', self.root / installer.APP)
        for mode, installer_method in (([], 'install_runtime'), (['--desktop-only'], 'install_desktop')):
            with self.subTest(mode=mode):
                script = self.root / SCRIPT.name
                self.write_install_pins(script)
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
            self.assertIs(installer.release_target(dict(release, team_id=None), arch), target)
            with self.assertRaisesRegex(ValueError, 'publisher pin'):
                installer.release_target(dict(release, team_id=''), arch)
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

    def test_latest_github_check_distinguishes_no_release_from_errors(self):
        listing = self.latest_listing()
        for status, code, body, expected in (
                ('200', 0, json.dumps(listing), listing), ('404', 0, '{}', None),
                ('403', 0, '{}', 'HTTP 403'), ('429', 0, '{}', 'HTTP 429'),
                ('404', 28, '{}', 'curl exit 28'), ('200', 0, '{', 'valid release metadata'),
                ('200', 0, json.dumps(dict(listing, tag_name='runtime-v0.2.41-rc.1')), 'stable Agent Kit'),
                ('200', 0, json.dumps(dict(listing, draft=True)), 'not public and stable'),
                ('200', 0, json.dumps(dict(listing, prerelease=True)), 'not public and stable'),
                ('200', 0, json.dumps(dict(listing, published_at='bad')), 'publication time'),
                ('200', 0, json.dumps(dict(listing, assets='bad')), 'invalid asset list')):
            with self.subTest(status=status, code=code, expected=expected), patch.object(
                    installer, 'run', return_value=types.SimpleNamespace(stdout=f'{body}\n{status}', returncode=code)) as curl:
                if isinstance(expected, str):
                    with self.assertRaisesRegex(ValueError, expected):
                        installer.latest_release()
                else:
                    self.assertEqual(installer.latest_release(), expected)
                self.assertEqual(curl.call_args.args[-1], f'https://api.github.com/repos/{installer.REPO}/releases/latest')
                self.assertNotIn('--location', curl.call_args.args)

    def test_latest_macos_pins_require_exact_native_assets_and_digest(self):
        listing = self.latest_listing('0.2.99')
        for machine, arch in installer.ARCHES.items():
            vendor = self.vendor_pin(machine)
            pins = installer.latest_macos_pins(listing, self.root, machine, vendor, TEAM)
            self.assertEqual((pins['tag'], pins['version'], pins['team_id']), ('runtime-v0.2.99', '0.2.99', TEAM))
            target = installer.release_target(pins, arch)
            self.assertEqual(target['runtime']['name'], f'sairn-runtime-macos-{arch}.tar.gz')
            self.assertEqual(target['runtime']['sha256'], SHA)
            self.assertEqual(target['jcode_sha256'], vendor['binary_sha256'])
        native, *others = listing['assets']
        for assets in (others, [native, *listing['assets']], [dict(native, digest=None), *others],
                       [dict(native, state='new'), *others], [dict(native, browser_download_url='https://example.test'), *others]):
            with self.subTest(assets=assets), patch.object(installer, 'download') as download:
                with self.assertRaisesRegex(ValueError, 'GitHub Runtime asset does not match the pin'):
                    installer.latest_macos_pins(dict(listing, assets=assets), self.root, 'arm64', self.vendor_pin(), None)
                download.assert_not_called()

    def test_latest_macos_manifest_is_verified_before_using_publisher(self):
        listing = self.latest_listing()
        name = 'sairn-release.json'
        url = f'https://github.com/{installer.REPO}/releases/download/{listing["tag_name"]}/{name}'
        for version, bundled, checksum_ok, message in (
                (VERSION, None, True, None), (VERSION, 'OTHER12345', True, 'conflicts'),
                ('0.2.99', None, True, 'manifest version'), (VERSION, None, False, 'SHA-256 mismatch')):
            manifest = json.dumps(dict(version=version, macos_team_id=TEAM)).encode()
            checksum = hashlib.sha256(manifest).hexdigest() if checksum_ok else SHA
            asset = dict(name=name, browser_download_url=url, state='uploaded', digest=f'sha256:{checksum}', size=len(manifest))
            with self.subTest(message=message), patch.object(installer, 'download', side_effect=lambda _url, dest, **kw: dest.write_bytes(manifest)) as fetch:
                args = (dict(listing, assets=[*listing['assets'], asset]), self.root, 'arm64', self.vendor_pin(), bundled)
                if message:
                    with self.assertRaisesRegex(ValueError, message):
                        installer.latest_macos_pins(*args)
                else:
                    self.assertEqual(installer.latest_macos_pins(*args)['team_id'], TEAM)
                fetch.assert_called_once_with(url, self.root / name, max_bytes=65536)

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS staging path')
    def test_main_remembers_hash_pinned_release_for_next_update(self):
        script = self.root / SCRIPT.name
        pins = self.pins()
        del pins['release']['team_id']
        self.write_install_pins(script, pins)
        state = self.home / 'Library/Application Support/agent-social/runtime'
        installed = {installer.APP: 'ad-hoc-desktop'}
        real_run = installer.run

        def run(*argv, **options):
            if argv[0] != '/bin/launchctl':
                return real_run(*argv, **options)

        def stage_release(pins, staging, machine, desktop_only, *, upstream):
            runtime = staging / 'runtime'
            runtime.mkdir()
            for name in installer.BINARIES:
                payload = b'first runtime build: jcode' if name == 'jcode' else name.encode()
                (runtime / name).write_bytes(payload)
                installed[name] = hashlib.sha256(payload).hexdigest()
            (runtime / 'release.json').write_bytes(self.official_runtime(machine, upstream)['release.json'])
            return VERSION, None, runtime, staging / installer.APP

        def install_runtime(*args):
            state.mkdir(mode=0o700, parents=True)

        with patch.object(sys, 'argv', ['-', str(script), '--yes', '--release-only']), \
                patch.dict(installer.os.environ, HOME=str(self.home), clear=True), \
                patch.object(installer.os, 'uname', return_value=types.SimpleNamespace(machine='arm64')), \
                patch.object(installer.pwd, 'getpwuid', return_value=types.SimpleNamespace(pw_dir=str(self.home), pw_shell='/bin/bash')), \
                patch.object(installer, 'daemon_snapshot', return_value=None), patch.object(installer, 'run', side_effect=run), \
                patch.object(installer, 'output', return_value=''), patch.object(installer, 'verify_app', return_value=installed[installer.APP]), \
                patch.object(installer, 'verify_runtime'), patch.object(installer, 'stage_release', side_effect=stage_release), \
                patch.object(installer, 'install_runtime', side_effect=install_runtime), patch.object(installer, 'install_desktop'):
            installer.main()
        self.assertEqual(installer.provenance(self.home, state, {}, installed, 'arm64', VERSION, None),
                         {'kind': 'release', 'tag': TAG, 'jcode': dict(tag=UPSTREAM_TAG, sha256=VENDOR_SHA)})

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

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS quarantine attributes and exclusive copy')
    def test_official_jcode_stages_only_verified_native_bytes_and_preserves_quarantine(self):
        for machine, arch in installer.ARCHES.items():
            with self.subTest(machine=machine):
                stage = self.root / arch
                stage.mkdir()
                payload = arch.encode()
                pin, archive = self.official_archive(machine, payload)
                url, published = self.upstream_release(pin)
                api = f'https://api.github.com/repos/{installer.JCODE_REPO}/releases/tags/{UPSTREAM_TAG}'
                quarantine = b'0083;1234;Fixture Browser;fixture'

                def download(request, destination):
                    if request == api:
                        destination.write_text(json.dumps(published))
                    else:
                        self.assertEqual(request, url)
                        shutil.copyfile(archive, destination)
                        installer.run('/usr/bin/xattr', '-wx', 'com.apple.quarantine', quarantine.hex(), destination)

                manifest = self.vendor_manifest(machine, pin)
                plan = installer.official_jcode_pin(manifest, machine)
                self.assertEqual(plan, pin)
                with patch.object(installer, 'download', side_effect=download) as mocked, \
                        patch.object(installer, 'native') as native, patch.object(installer, 'signature') as sign:
                    binary = installer.stage_official_jcode(plan, stage, machine)
                self.assertEqual([call.args[0] for call in mocked.call_args_list], [api, url])
                self.assertEqual(binary.read_bytes(), payload)
                self.assertEqual(stat.S_IMODE(binary.stat().st_mode), 0o700)
                self.assertEqual(installer.quarantine_flags(binary), quarantine)
                native.assert_called_once_with(binary, machine)
                sign.assert_called_once_with(binary, None)
                runtime = stage / 'runtime'
                runtime.mkdir()
                installer.copy_official_jcode(binary, runtime, installer.official_jcode_identity(pin))
                self.assertEqual(installer.digest(runtime / 'jcode'), pin['binary_sha256'])
                self.assertEqual(installer.quarantine_flags(runtime / 'jcode'), quarantine)

    def test_official_jcode_rejects_mismatched_api_url_digest_and_state_before_asset_download(self):
        pin, _ = self.official_archive('arm64', b'vendor')
        for key, value in (('browser_download_url', 'https://example.invalid/jcode'), ('digest', None), ('state', 'new')):
            with self.subTest(key=key):
                _, published = self.upstream_release(pin)
                published['assets'][0][key] = value
                with patch.object(installer, 'download', side_effect=lambda url, dest: dest.write_text(json.dumps(published))) as download:
                    with self.assertRaisesRegex(ValueError, 'GitHub Jcode asset does not match the pin'):
                        installer.stage_official_jcode(pin, self.root, 'arm64')
                download.assert_called_once()

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS quarantine attributes')
    def test_official_jcode_rejects_changed_bytes_links_aliases_and_extra_members(self):
        binary = installer.JCODE_ASSETS['arm64'].removesuffix('.tar.gz')
        cases = (
            ({binary: b'fixture'}, True, 'SHA-256 mismatch: jcode-macos'),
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
                url, published = self.upstream_release(pin)

                def download(request, destination):
                    if request == url:
                        destination.write_bytes(b'wrong tar bytes' if change_archive else archive.read_bytes())
                    else:
                        destination.write_text(json.dumps(published))

                with patch.object(installer, 'download', side_effect=download), patch.object(installer, 'native') as native:
                    with self.assertRaisesRegex(ValueError, message):
                        installer.stage_official_jcode(pin, stage, 'arm64')
                    native.assert_not_called()

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS quarantine attributes')
    def test_official_release_requires_external_jcode_and_retains_suite_publisher_checks(self):
        stage = self.root / 'candidate'
        stage.mkdir()
        payload = b'official Jcode fixture'
        vendor, _ = self.official_archive('arm64', payload)
        binary = self.root / 'vendor-bin'
        binary.write_bytes(payload)
        binary.chmod(0o700)
        installer.quarantine(binary)
        release = self.pins()['release']
        target = release['targets']['arm64']
        with patch.object(installer, 'download') as download:
            with self.assertRaisesRegex(ValueError, 'Runtime Jcode SHA-256 does not match'):
                installer.stage_release(release, stage, 'arm64', False, upstream=vendor)
            download.assert_not_called()
        target['jcode_sha256'] = vendor['binary_sha256']
        entries = self.official_runtime('arm64', vendor)
        archive = self.root / target['runtime']['name']
        self.tar(archive, entries)
        target['runtime']['sha256'] = installer.digest(archive)
        target['desktop']['sha256'] = hashlib.sha256(b'').hexdigest()
        runtime = stage / 'runtime'

        def download(url, destination):
            if url.endswith('/' + TAG):
                assets = [dict(name=target[kind]['name'], state='uploaded', browser_download_url=target[kind]['url'],
                               digest=f'sha256:{target[kind]["sha256"]}') for kind in ('runtime', 'desktop')]
                destination.write_text(json.dumps(dict(tag_name=TAG, draft=False, prerelease=False, published_at='2026-12-08', assets=assets)))
            elif url == target['runtime']['url']:
                shutil.copyfile(archive, destination)
            else:
                destination.touch()

        app = stage / 'desktop' / installer.APP
        with patch.object(installer, 'download', side_effect=download), \
                patch.object(installer, 'unpack_desktop', side_effect=lambda *args: app.mkdir(parents=True)), \
                patch.object(installer, 'stage_official_jcode', return_value=binary) as acquire:
            self.assertEqual(installer.stage_release(release, stage, 'arm64', False, upstream=vendor), (VERSION, TEAM, runtime, app))
            acquire.assert_called_once_with(vendor, stage, 'arm64')
        installed = runtime / 'jcode'
        original_run = installer.run

        def update_command(program, *args, **kwargs):
            if program == '/usr/bin/xattr':
                return original_run(program, *args, **kwargs)
            if program == '/usr/sbin/spctl':
                return types.SimpleNamespace(returncode=0)
            reported = 'jcode v1.5.0 (bcbc2f5fd)' if program == installed else f'{program.name} {VERSION}'
            return types.SimpleNamespace(returncode=0, stdout=reported)

        with patch.object(installer, 'native') as native, patch.object(installer, 'signature') as signature, \
                patch.object(installer, 'verify_cli'), patch.object(installer, 'run', side_effect=update_command) as execute:
            installer.verify_runtime(runtime, 'arm64', VERSION, TEAM, {}, False, update=True)
            self.assertEqual([call.args for call in native.call_args_list], [(runtime / name, 'arm64') for name in installer.BINARIES])
            self.assertEqual([call.args for call in signature.call_args_list],
                             [(runtime / name, None if name == 'jcode' else TEAM) for name in installer.BINARIES])
            self.assertIn((installed, '--no-update', '--no-selfdev', '--version'), [call.args for call in execute.call_args_list])
        with patch.object(installer, 'run', side_effect=lambda program, *args, **kwargs: (
                types.SimpleNamespace(returncode=-signal.SIGKILL, stderr='') if program == installed
                else update_command(program, *args, **kwargs))):
            with self.assertRaisesRegex(installer.UpdateBlocked, 'macOS denied or stopped jcode'):
                installer.verify_official_jcode(installed, {}, installer.official_jcode_identity(vendor))
        self.tar(archive, dict(entries, jcode=payload))
        with self.assertRaisesRegex(ValueError, 'unexpected or linked entry'):
            installer.unpack_runtime(archive, self.root / 'bundled', VERSION, 'arm64', installer.official_jcode_identity(vendor))

    def test_gatekeeper_rejection_or_unconfirmed_assessment_never_launches_upstream_jcode(self):
        binary = self.root / 'vendor-bin'
        binary.write_bytes(b'first runtime build: jcode')
        for result in (types.SimpleNamespace(returncode=3), OSError('policy service unavailable')):
            with self.subTest(result=result), patch.object(installer, 'quarantine_flags', return_value=b'0081;fixture'), \
                    patch.object(installer, 'run', side_effect=[result]) as assess, patch.object(installer, 'update_output') as execute:
                with self.assertRaisesRegex(installer.UpdateBlocked, 'macOS.*policy'):
                    installer.verify_official_jcode(binary, {}, installer.official_jcode_identity(self.vendor_pin()))
                assess.assert_called_once_with('/usr/sbin/spctl', '--assess', '--type', 'execute', binary, timeout=90, check=False)
                execute.assert_not_called()

    @unittest.skipUnless(sys.platform == 'darwin' and shutil.which('node'), 'requires macOS package tools and Node')
    def test_builder_pins_worker_and_never_signs_or_packages_vendor_jcode(self):
        repo = self.root / 'source'
        scripts, tools = repo / 'scripts', self.root / 'tools'
        manifest = repo / 'skills/sairn-init/scripts/jcode-release.json'
        for directory in (scripts, tools, manifest.parent, repo / 'desktop-tauri', repo / 'third_party'):
            directory.mkdir(parents=True)
        build = scripts / 'build-macos.sh'
        self.assertEqual(installer.digest(BUILDER), installer.SOURCE_BUILDER_SHA256)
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
        manifest.write_text(json.dumps(self.vendor_manifest(pin=vendor)))
        binary = self.root / 'vendor-jcode'
        binary.write_bytes(payload)
        binary.chmod(0o700)
        installer.quarantine(binary)
        attrs = installer.quarantine_flags(binary)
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
        self.assertEqual(installer.quarantine_flags(binary), attrs)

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

    def test_standalone_checkout_requires_the_exact_reviewed_commit(self):
        checkout = self.root / 'checkout'
        checkout.mkdir()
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
        runtime.mkdir()
        (runtime / installer.HELPER).touch()
        with patch.object(installer, 'native'), patch.object(installer, 'signature'), \
                patch.object(installer, 'verify_cli'), patch.object(installer, 'verify_jcode'), \
                patch.object(installer, 'update_output', side_effect=[f'{installer.RUNTIME} {VERSION}', f'{installer.WORKER} {VERSION}']), \
                patch.object(installer, 'output', return_value='usage: activate [--dry-run|--yes]'):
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


    def test_update_has_no_other_options(self):
        for option in ('--desktop-only', '--release-only', '--add-to-path', '--source-dir', '--source-revision', '--yes'):
            result = subprocess.run(['/bin/bash', SCRIPT, '--update', option], capture_output=True, text=True)
            self.assertEqual(result.returncode, 2)
            self.assertIn('--update', result.stderr)

    def test_only_policy_like_failures_block_source_fallback(self):
        for code, stderr, kind in [(-signal.SIGKILL, '', installer.UpdateBlocked),
                                   (1, 'LSOpenURLsWithRole() failed with error -10826', installer.UpdateBlocked),
                                   (1, 'Permission denied', installer.UpdateBlocked),
                                   (-signal.SIGSEGV, '', ValueError), (1, 'startup failed', ValueError)]:
            with self.subTest(code=code, stderr=stderr), patch.object(installer, 'run',
                    return_value=types.SimpleNamespace(returncode=code, stderr=stderr)):
                with self.assertRaises(kind) as error:
                    installer.update_output('/usr/bin/open', 'SAIRN.app')
                self.assertIs(type(error.exception), kind)

    def test_source_update_requires_a_tag_at_the_selected_version(self):
        self.assertEqual(installer.source_update_pin(SOURCE, ARGS, VERSION),
                         (dict(tag=SOURCE['tag'], commit=SOURCE['commit']), VERSION))
        with self.assertRaisesRegex(ValueError, 'not for the selected release version'):
            installer.source_update_pin(SOURCE, ARGS, '0.2.41')
        with self.assertRaisesRegex(ValueError, 'requires a tagged stable shared source version'):
            installer.source_update_pin(dict(SOURCE, tag='main'), ARGS, None)

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS exclusive copy')
    def test_legacy_source_cache_still_identifies_installed_files_but_is_not_a_candidate(self):
        pin = installer.source_pin(SOURCE, ARGS)
        key = installer.source_cache_key(pin, 'arm64', False)
        cache = installer.source_cache_path(self.home, key)
        suite = (*self.source_candidate(self.root / 'legacy', legacy=True), 'identity')
        installer.save_source_cache(self.home, cache, key, suite)
        installed = {installer.APP: suite[-1], **{name: installer.digest(suite[2] / name) for name in installer.BINARIES}}
        pins = dict(self.pins(), source=SOURCE)
        pins['release']['enabled'] = False
        with patch.object(installer, 'verify_app', return_value=suite[-1]), patch.object(installer, 'stage_source') as build, \
                redirect_stderr(io.StringIO()):
            self.assertEqual(installer.provenance(self.home, self.state, {}, installed, 'arm64', VERSION, TEAM),
                             dict(kind='source', **pin))
            with self.assertRaisesRegex(ValueError, 'no cached build for this exact source pin'):
                installer.stage_suite(pins, ARGS, self.root, 'arm64', self.home, existing=True)
            build.assert_not_called()

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS quarantine attributes and exclusive copy')
    def test_source_official_builder_uses_matching_manifest_then_stages_external_binary(self):
        checkout = self.root / 'checkout'
        metadata = checkout / 'skills/sairn-init/scripts/jcode-release.json'
        metadata.parent.mkdir(parents=True)
        builder = checkout / 'scripts/build-macos.sh'
        builder.parent.mkdir()
        shutil.copyfile(BUILDER, builder)
        (checkout / 'release-versions.json').write_text(json.dumps({'desktop': VERSION}))
        binary = self.root / 'vendor-bin'
        binary.write_bytes(b'official Jcode source input')
        binary.chmod(0o700)
        installer.quarantine(binary)
        vendor, _ = self.official_archive('arm64', binary.read_bytes())
        options = dict(upstream=vendor, expected_version=VERSION)
        original_run = installer.run

        def run(program, *args, **kwargs):
            if program != '/bin/bash':
                return original_run(program, *args, **kwargs)
            self.assertEqual(args, (builder, self.root / 'built', 'arm64', binary))
            self.assertEqual(kwargs['cwd'], checkout)
            runtime = args[1] / 'runtime'
            runtime.mkdir(parents=True)
            for name, data in self.official_runtime('arm64', vendor).items():
                (runtime / name).write_bytes(data)

        with patch.object(installer, 'checkout_source', return_value=checkout), \
                patch.object(installer, 'stage_official_jcode', return_value=binary) as acquire, \
                patch.object(installer, 'verify_official_jcode') as check, \
                patch.object(installer, 'build_tools', return_value={}) as tools, patch.object(installer, 'run', side_effect=run) as commands:
            with self.assertRaisesRegex(ValueError, 'missing required jcode-release.json'):
                installer.stage_source(SOURCE, self.root, 'arm64', self.home, **options)
            metadata.write_text('{')
            with self.assertRaisesRegex(ValueError, 'invalid jcode-release.json'):
                installer.stage_source(SOURCE, self.root, 'arm64', self.home, **options)
            metadata.write_text(json.dumps(self.vendor_manifest(pin=dict(vendor, binary_sha256=SHA))))
            with self.assertRaisesRegex(ValueError, 'different upstream Jcode pin'):
                installer.stage_source(SOURCE, self.root, 'arm64', self.home, **options)
            metadata.write_text(json.dumps(self.vendor_manifest(pin=vendor)))
            with self.assertRaisesRegex(ValueError, 'version does not match the selected update version'):
                installer.stage_source(SOURCE, self.root, 'arm64', self.home, upstream=vendor, expected_version='0.2.41')
            tools.assert_not_called()
            acquire.assert_not_called()
            commands.assert_not_called()
            _, _, runtime, _ = installer.stage_source(SOURCE, self.root, 'arm64', self.home, **options)
        self.assertEqual([call.args for call in commands.call_args_list if call.args[0] == '/bin/bash'],
                         [('/bin/bash', builder, self.root / 'built', 'arm64', binary)])
        self.assertEqual(installer.digest(runtime / 'jcode'), vendor['binary_sha256'])
        self.assertEqual(installer.quarantine_flags(runtime / 'jcode'), installer.quarantine_flags(binary))
        acquire.assert_called_once_with(vendor, self.root, 'arm64')
        check.assert_called_once_with(binary, dict(installer.SYSTEM, HOME=str(self.root)), installer.official_jcode_identity(vendor))

    def test_receipt_keeps_installed_upstream_version_independent_of_next_install_pin(self):
        self.state.mkdir(mode=0o700)
        runtime = self.root / 'staged'
        runtime.mkdir()
        (runtime / 'release.json').write_text(json.dumps(dict(version=VERSION, arch='arm64',
                                                              jcode_tag=UPSTREAM_TAG, jcode_sha256=SHA)))
        files = {name: SHA for name in (*installer.BINARIES, installer.APP)}
        old_origin = dict(kind='release', tag=TAG)
        origin = installer.staged_origin(old_origin, runtime, files)
        self.assertEqual(origin, dict(old_origin, jcode=dict(tag=UPSTREAM_TAG, sha256=SHA)))
        receipt = self.state / installer.UPDATE_RECEIPT
        installer.write_update_receipt(receipt, 'arm64', VERSION, origin, files)
        self.assertEqual(installer.provenance(self.home, self.state, {}, files, 'arm64', VERSION, TEAM), origin)
        saved = json.loads(receipt.read_text())
        saved['origin']['jcode']['sha256'] = '0' * 64
        receipt.write_text(json.dumps(saved))
        with self.assertRaisesRegex(ValueError, 'invalid upstream Jcode identity'):
            installer.provenance(self.home, self.state, {}, files, 'arm64', VERSION, TEAM)

    def test_fresh_update_and_standalone_setup_refuse_unapproved_builders_without_running_help(self):
        checkout = self.root / 'checkout'
        builder = checkout / 'scripts/build-macos.sh'
        builder.parent.mkdir(parents=True)
        metadata = checkout / 'skills/sairn-init/scripts/jcode-release.json'
        metadata.parent.mkdir(parents=True)
        metadata.write_text(json.dumps(self.vendor_manifest()))
        legacy = dict(enabled=True, tag='source-v0.2.45', commit='14de368d193b58d7a248d8c89b465240a10de54b',
                      jcode={'macos-arm64': self.vendor_pin()})
        pins = dict(self.pins(), source=legacy)
        pins['release'].update(enabled=False, version=None)
        standalone = types.SimpleNamespace(**(vars(ARGS) | dict(source_dir=checkout, source_revision=legacy['commit'])))
        origin = dict(kind='source', tag=SOURCE['tag'], commit=SOURCE['commit'])
        baseline = (self.state / 'runtime-releases/0.2.39' / installer.RUNTIME,
                    {'version': '0.2.39', 'pid': 42, 'instance': 'old'})
        for usage in ('[PREBUILT_JCODE]', '[OFFICIAL_JCODE]'):
            builder.write_text(f'#!/bin/bash\nprintf "usage: {usage}\\n"\n')
            with self.subTest(usage=usage), patch.object(installer, 'checkout_source', return_value=checkout) as fetch, \
                    patch.object(installer, 'build_tools') as tools, patch.object(installer, 'run') as commands, \
                    patch.object(installer, 'download') as download, patch.object(installer, 'home_path'), \
                        patch.object(installer, 'latest_release', return_value=self.latest_listing('0.2.45')), \
                        patch.object(installer, 'stage_release', side_effect=ValueError('release unavailable')), \
                        patch.object(installer, 'fingerprints'), patch.object(installer, 'provenance', return_value=origin), \
                    patch.object(installer, 'check_update_tools'), patch.object(installer, 'confirm_update_path'), \
                    redirect_stderr(io.StringIO()):
                for args in (ARGS, standalone):
                    with self.assertRaisesRegex(ValueError, 'lacks the approved SAIRN-only builder; no build attempted'):
                        installer.stage_suite(pins, args, Path(tempfile.mkdtemp(dir=self.root)), 'arm64', self.home)
                    self.assertEqual(fetch.call_args.args[0], installer.source_pin(legacy, args))
                with self.assertRaisesRegex(ValueError, 'lacks the approved SAIRN-only builder; no build attempted'):
                    installer.suite_update(pins, ARGS, Path(tempfile.mkdtemp(dir=self.root)), 'arm64', self.home,
                                           self.state, '/bin/zsh', baseline)
                self.assertEqual(fetch.call_count, 3)
                tools.assert_not_called()
                commands.assert_not_called()
                download.assert_not_called()

    def test_legacy_update_receipts_still_verify_the_installed_patched_jcode(self):
        self.state.mkdir(mode=0o700)
        receipt = self.state / installer.UPDATE_RECEIPT
        files = {name: SHA for name in (*installer.BINARIES, installer.APP)}
        baseline = (self.state / installer.RUNTIME, {'version': VERSION, 'pid': None})
        paths = installer.update_paths(self.home, baseline[0])
        for origin in (dict(kind='release', tag=TAG), dict(kind='source', tag=SOURCE['tag'], commit=SOURCE['commit'])):
            with self.subTest(origin=origin), patch.object(installer, 'verify_cli'), patch.object(installer, 'confirm_snapshot'), \
                    patch.object(installer, 'update_output', side_effect=lambda path, *args, **kw: f'{path.name} {VERSION}'), \
                    patch.object(installer, 'verify_update_jcode', return_value='legacy Jcode') as legacy, \
                    patch.object(installer, 'verify_official_jcode') as official:
                installer.write_update_receipt(receipt, 'arm64', VERSION, origin, files)
                saved = installer.provenance(self.home, self.state, paths, files, 'arm64', VERSION, TEAM)
                self.assertEqual(saved, origin)
                self.assertEqual(installer.check_update_tools(paths, self.state, baseline, {}, official=saved.get('jcode')), 'legacy Jcode')
                legacy.assert_called_once_with(paths['jcode'], {})
                official.assert_not_called()
                receipt.unlink()

    def test_atomic_update_retains_original_and_quarantine_and_refuses_foreign_entry(self):
        previous, candidate = self.home / 'jcode', self.root / 'jcode'
        previous.write_bytes(b'previous')
        candidate.write_bytes(b'candidate')
        installer.quarantine(candidate)
        previous_inode = previous.stat().st_ino
        replacement = installer.UpdateFile(previous, candidate)
        replacement.apply()
        self.assertEqual(previous.read_bytes(), b'candidate')
        self.assertEqual(installer.quarantine_flags(previous), installer.quarantine_flags(candidate))
        self.assertEqual(replacement.backup.stat().st_ino, previous_inode)
        replacement.restore()
        self.assertEqual(previous.stat().st_ino, previous_inode)
        self.assertEqual(replacement.backup.read_bytes(), b'candidate')
        previous.write_bytes(b'foreign now')
        with self.assertRaisesRegex(ValueError, 'update target changed'):
            replacement.apply()
        self.assertEqual(previous.read_bytes(), b'foreign now')

    def test_noop_verifies_installed_desktop_and_same_daemon_without_handoff(self):
        baseline = (self.state / installer.RUNTIME, {'version': VERSION, 'pid': 43, 'instance': 'current'})
        paths = installer.update_paths(self.home, baseline[0])
        with patch.object(installer, 'verify_update_job') as job, patch.object(installer, 'fingerprints', return_value={'app': SHA}), \
                patch.object(installer, 'check_update_tools', return_value='patched jcode'), \
                patch.object(installer, 'daemon_snapshot', return_value=baseline), patch.object(installer, 'smoke_desktop') as desktop, \
                patch.object(installer, 'transfer_update') as handoff:
            installer.verify_noop(self.root / installer.HELPER, {'kind': 'release', 'tag': TAG}, 'arm64', self.state, {},
                                  paths, baseline, {'app': SHA})
            job.assert_called_once()
            desktop.assert_called_once_with(paths[installer.APP])
            handoff.assert_not_called()

    def test_update_does_not_stage_when_installed_is_current_ahead_or_no_release_exists(self):
        program = self.state / 'runtime-releases' / VERSION / installer.RUNTIME
        baseline = (program, {'version': VERSION, 'pid': 43, 'instance': 'current'})
        pins = self.pins()
        pins['source'] = SOURCE
        origin = dict(kind='source', tag=SOURCE['tag'], commit=SOURCE['commit'])
        for listing, message in ((self.latest_listing(), 'already up to date'),
                                 (self.latest_listing('0.2.9'), 'no downgrade'), (None, 'No public stable Agent Kit release')):
            with self.subTest(message=message), patch.object(installer, 'latest_release', return_value=listing), \
                    patch.object(installer, 'home_path'), patch.object(installer, 'fingerprints'), \
                    patch.object(installer, 'provenance', return_value=origin), patch.object(installer, 'check_update_tools') as verify, \
                    patch.object(installer, 'confirm_update_path'), patch.object(installer, 'download') as download, \
                    patch.object(installer, 'stage_source') as build, patch.object(installer, 'apply_update') as cutover, \
                    redirect_stdout(io.StringIO()) as output:
                installer.suite_update(pins, ARGS, self.root, 'arm64', self.home, self.state, '/bin/zsh', baseline)
                self.assertIn(message, output.getvalue())
                self.assertIn(f'verified SAIRN {VERSION}', output.getvalue())
                verify.assert_called_once()
                for change in (download, build, cutover):
                    change.assert_not_called()

    def test_update_uses_latest_newer_version_not_the_bundled_release(self):
        baseline = (self.state / 'runtime-releases' / VERSION / installer.RUNTIME,
                    {'version': VERSION, 'pid': 43, 'instance': 'current'})
        pins = self.pins()
        pins['release'].update(enabled=False, targets={})
        listing = self.latest_listing('0.3.0')
        with patch.object(installer, 'latest_release', return_value=listing), patch.object(installer, 'home_path'), \
                patch.object(installer, 'fingerprints'), patch.object(installer, 'provenance', return_value=dict(kind='release', tag=TAG)), \
                patch.object(installer, 'check_update_tools'), patch.object(installer, 'confirm_update_path'), \
                patch.object(installer, 'stage_release') as stage, patch.object(installer, 'prepare_update'), \
                patch.object(installer, 'apply_update') as cutover, redirect_stdout(io.StringIO()) as output:
            installer.suite_update(pins, ARGS, self.root, 'arm64', self.home, self.state, '/bin/zsh', baseline)
            self.assertEqual(stage.call_args.args[0]['version'], '0.3.0')
            self.assertIs(stage.call_args.kwargs['published'], listing)
            self.assertEqual(cutover.call_args.args[1], dict(kind='release', tag='runtime-v0.3.0'))
            self.assertIn('/releases/tag/runtime-v0.3.0', output.getvalue())

    def test_smoke_reopens_an_already_running_desktop(self):
        app = self.home / 'Applications' / installer.APP
        with patch.object(installer, 'desktop_pid', return_value=43) as desktop_pid, \
                patch.object(installer, 'update_output') as open_app, patch.object(installer, 'wait_for_window') as window:
            installer.smoke_desktop(app)
            desktop_pid.assert_called_once_with(app)
            open_app.assert_called_once_with('/usr/bin/open', app)
            window.assert_called_once_with(app, update=True)

    def test_update_falls_back_only_after_eligible_signed_failure(self):
        program = self.state / 'runtime-releases/0.2.39' / installer.RUNTIME
        baseline = (program, {'version': '0.2.39', 'pid': 42, 'instance': 'old'})
        restored = (program, dict(baseline[1], pid=43, instance='restored'))
        for failure in (installer.CandidateRejected('app exited'), installer.UpdateBlocked('recovery unconfirmed')):
            work = Path(tempfile.mkdtemp(dir=self.root))
            with self.subTest(failure=type(failure)), patch.object(installer, 'home_path'), \
                    patch.object(installer, 'latest_release', return_value=self.latest_listing()), \
                    patch.object(installer, 'fingerprints', return_value={}), \
                    patch.object(installer, 'provenance', return_value={'kind': 'release', 'tag': None}), \
                    patch.object(installer, 'check_update_tools', return_value='patched jcode'), patch.object(installer, 'confirm_update_path'), \
                    patch.object(installer, 'daemon_snapshot', return_value=restored), patch.object(installer, 'stage_release'), \
                    patch.object(installer, 'prepare_update'), patch.object(installer, 'apply_update', side_effect=[failure, None]) as apply, \
                    patch.object(installer, 'stage_source') as source:
                if isinstance(failure, installer.UpdateBlocked):
                    with self.assertRaises(installer.UpdateBlocked):
                        installer.suite_update(self.pins(), ARGS, work, 'arm64', self.home, self.state, '/bin/zsh', baseline)
                    source.assert_not_called()
                else:
                    installer.suite_update(dict(self.pins(), source=SOURCE), ARGS, work, 'arm64', self.home, self.state, '/bin/zsh', baseline)
                    source.assert_called_once()
                    self.assertEqual(apply.call_args.args[-3], restored)

    def test_candidate_file_drift_blocks_fallback_even_after_confirmed_recovery(self):
        previous = dict(version='0.2.39', pid=42, protocol=1, instance='old')
        program = self.state / 'runtime-releases/0.2.39' / installer.RUNTIME
        baseline = (program, previous)
        candidate = dict(version=VERSION, pid=43, protocol=1, instance='candidate')
        current = (self.state / 'runtime-releases' / VERSION / installer.RUNTIME, candidate)

        def handoff(_helper, _runtime, _state, _version, _env, _previous, _stopped, smoke, _restore, _stage):
            with self.assertRaises(ValueError) as failure:
                smoke(candidate)
            return dict(phase='restored', info=previous, rejected=False), failure.exception

        suite = (VERSION, TEAM, self.root / 'runtime', self.root / installer.APP), {installer.APP: SHA}
        origin = dict(kind='release', tag=TAG)
        with patch.object(installer, 'verify_update_job'), patch.object(installer, 'home_path'), \
                patch.object(installer, 'UpdateFile'), patch.object(installer, 'fingerprints', return_value={}), \
                patch.object(installer, 'check_update_tools', return_value='patched jcode'), \
                patch.object(installer, 'daemon_snapshot', side_effect=[baseline, current, baseline]), \
                patch.object(installer, 'transfer_update', side_effect=handoff):
            with self.assertRaisesRegex(installer.UpdateBlocked, 'installed candidate differs from staging'):
                installer.apply_update(suite, origin, self.root, 'arm64', self.home, self.state, '/bin/zsh', {},
                                       installer.update_paths(self.home, program), baseline, {}, origin)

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

    def test_failed_latest_lookup_or_missing_native_asset_never_changes_baseline(self):
        baseline = (self.state / 'runtime-releases' / VERSION / installer.RUNTIME,
                    {'version': VERSION, 'pid': 43, 'instance': 'current'})
        listing = dict(self.latest_listing('0.3.0'), assets=[])
        with patch.object(installer, 'latest_release', return_value=listing) as latest, patch.object(installer, 'home_path'), \
                patch.object(installer, 'fingerprints'), patch.object(installer, 'provenance', return_value=dict(kind='release', tag=TAG)), \
                patch.object(installer, 'check_update_tools'), patch.object(installer, 'confirm_update_path'), \
                patch.object(installer, 'download') as download, patch.object(installer, 'stage_source') as build, \
                patch.object(installer, 'apply_update') as cutover, redirect_stdout(io.StringIO()) as output, \
                redirect_stderr(io.StringIO()) as errors:
            with self.assertRaisesRegex(ValueError, 'no approved source fallback'):
                installer.suite_update(self.pins(), ARGS, self.root, 'arm64', self.home, self.state, '/bin/zsh', baseline)
            self.assertIn('GitHub Runtime asset does not match the pin', errors.getvalue())
            self.assertNotIn('already up to date', output.getvalue())
            latest.side_effect = ValueError('could not check GitHub Latest (HTTP 403)')
            with self.assertRaisesRegex(ValueError, 'could not check GitHub Latest'):
                installer.suite_update(dict(self.pins(), source=SOURCE), ARGS, self.root, 'arm64', self.home, self.state, '/bin/zsh', baseline)
            for change in (download, build, cutover):
                change.assert_not_called()


if __name__ == '__main__':
    unittest.main()
