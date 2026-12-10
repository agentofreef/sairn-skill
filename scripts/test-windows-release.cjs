'use strict';

const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const fs = require('node:fs');
const { tmpdir } = require('node:os');
const { join, win32 } = require('node:path');
const { test } = require('node:test');
const { releasePlan, latestRelease, stageRelease, verifyInstalledDesktop, installDesktop } = require('../skills/sairn-init/scripts/windows-release.cjs');

const version = '0.2.43';
const tag = `runtime-v${version}`;
const repository = 'agentofreef/sairn-skill';
const assetBase = `https://github.com/${repository}/releases/download/${tag}`;
const latestApi = `https://api.github.com/repos/${repository}/releases/latest`;
const runtimeFiles = ['agent-social-runtime.exe', 'agent-social-worker.exe', 'sairn.exe'];
const binFiles = [...runtimeFiles, 'jcode.exe'];
const runtimeHash = '1'.repeat(64);
const runtimeSigner = '2'.repeat(64);
const jcodeHash = '3'.repeat(64);
const jcodeTag = 'v1.5.0';
const jcodeRepo = '1jehuang/jcode';
const jcodeApi = `https://api.github.com/repos/${jcodeRepo}/releases/tags/${jcodeTag}`;
const jcodeSize = 124368384;
const installerHash = '5'.repeat(64);
const installerSigner = '6'.repeat(64);
const appHash = '7'.repeat(64);
const appSigner = '8'.repeat(64);
const uninstallerHash = '9'.repeat(64);
const uninstallerSigner = 'a'.repeat(64);
const noticeHash = 'b'.repeat(64);

function fixture(arch = 'arm64', { hashOnly = false } = {}) {
  const jcodeName = `jcode-windows-${arch === 'arm64' ? 'aarch64' : 'x86_64'}.exe`;
  const jcodeUrl = `https://github.com/${jcodeRepo}/releases/download/${jcodeTag}/${jcodeName}`;
  const jcodeTarget = { name: jcodeName, sha256: jcodeHash, binary_sha256: jcodeHash };
  const windows = {
    localAppData: 'C:\\Users\\Fixture User\\AppData\\Local',
    systemDir: 'C:\\Windows\\System32', userSid: 'S-1-5-21-1-2-3-1001', sessionId: 1,
  };
  const stage = win32.join(windows.localAppData, 'sairn-install-test');
  const desktopDir = win32.join(windows.localAppData, 'SAIRN');
  const desktopApp = win32.join(desktopDir, 'sairn-desktop.exe');
  const pins = {
    Status: 'ready', Version: version,
    Runtime: { Name: 'runtime.zip', Sha256: runtimeHash, SignerSha256: runtimeSigner },
    Jcode: { Sha256: jcodeHash, VersionOutput: `jcode ${jcodeTag} (abcdef0)` },
    Desktop: {
      Name: 'desktop-setup.exe', Sha256: installerHash, SignerSha256: installerSigner, UninstallKey: 'SAIRN',
      AppSha256: appHash, AppSignerSha256: appSigner, UninstallerSha256: uninstallerHash, UninstallerSignerSha256: uninstallerSigner,
      NoticeSha256: noticeHash.toUpperCase(),
    },
  };
  if (hashOnly) {
    for (const asset of [pins.Runtime, pins.Desktop]) delete asset.SignerSha256;
    delete pins.Desktop.AppSignerSha256;
    delete pins.Desktop.UninstallerSignerSha256;
  }
  const published = {
    tag_name: tag, draft: false, prerelease: false, published_at: '2026-12-08T01:02:03Z',
    assets: [pins.Runtime, pins.Desktop].map(asset => ({
      name: asset.Name, state: 'uploaded', browser_download_url: `${assetBase}/${asset.Name}`, digest: `sha256:${asset.Sha256}`,
    })),
  };
  const upstream = { ...published, tag_name: jcodeTag, assets: [
    { name: jcodeName, state: 'uploaded', browser_download_url: jcodeUrl, digest: `sha256:${jcodeHash}`, size: jcodeSize },
  ] };
  const files = new Map([[stage, { ownerOnly: true }], [win32.join(windows.systemDir, 'curl.exe'), {}]]);
  const events = [];
  const faults = { receipt: 'absent', productVersion: `${version}.0` };
  const ctx = {
    arch, windows, stage, desktopDir, binFiles, plan: { jcode: { tag: jcodeTag, targets: { [`windows-${arch}`]: jcodeTarget } } },
    checkPath(file, { missing = false, ownerOnly = false } = {}) {
      if (missing && !files.has(file)) return false;
      assert(files.has(file), `Missing fixture path ${file}`);
      if (ownerOnly) assert.equal(files.get(file).ownerOnly, true);
      return true;
    },
    hash(file) { return files.get(file).hash; },
    assertNative(file, target) {
      assert.equal(target, arch);
      assert.equal(files.get(file).arch, target, 'Wrong PE machine');
      events.push(['native', file]);
    },
    run(file, args, options) {
      assert.equal(file, win32.join(windows.systemDir, 'curl.exe'));
      assert.equal(options.cwd, windows.systemDir);
      assert.equal(args[0], '-q');
      assert.deepEqual(args.slice(args.indexOf('--proto'), args.indexOf('--proto') + 2), ['--proto', '=https']);
      assert.equal(args.at(-2), '--');
      const url = args.at(-1);
      if (!args.includes('--output')) {
        events.push(['metadata', url]);
        assert(!args.includes('--location'));
        if (url === jcodeApi) return { status: 0, stdout: JSON.stringify(upstream) };
        assert.equal(url, `https://api.github.com/repos/${repository}/releases/tags/${tag}`);
        return { status: faults.metadataStatus || 0, stdout: JSON.stringify(published) };
      }
      assert.equal(args[args.indexOf('--proto-redir') + 1], '=https');
      assert.equal(args[args.indexOf('--max-redirs') + 1], '4');
      const stock = url === jcodeUrl;
      const asset = stock ? { Name: jcodeName, Sha256: jcodeHash } : [pins.Runtime, pins.Desktop].find(entry => `${assetBase}/${entry.Name}` === url);
      assert(asset, `Unpinned download ${url}`);
      const destination = args[args.indexOf('--output') + 1];
      const hash = faults.invalidDownload === asset.Name ? 'f'.repeat(64) : asset.Sha256.toLowerCase();
      files.set(destination, { hash, arch: stock && !faults.badJcodeArch ? arch : 'x86', signer: asset.SignerSha256 });
      events.push(['download', url]);
      if (stock) {
        assert.equal(args[args.indexOf('--max-filesize') + 1], String(jcodeSize));
        assert.equal(args[args.indexOf('--write-out') + 1], '%{size_download}');
      }
      return { status: 0, stdout: stock ? String(jcodeSize - (faults.badJcodeSize ? 1 : 0)) : '' };
    },
    ps(command, env) {
      assert.match(command, /^\$ErrorActionPreference = 'Stop';/);
      assert.doesNotMatch(command, /\.ps1\b|ExecutionPolicy|Unblock-File/);
      if (command.includes('Import-PowerShellDataFile')) {
        assert.match(command, /-LiteralPath \$env:SAIRN_RELEASE_MANIFEST \| ConvertTo-Json/);
        assert(env.SAIRN_RELEASE_MANIFEST.endsWith(`windows-${arch}-release.psd1`));
        return JSON.stringify(pins);
      }
      if (env.SAIRN_RELEASE_STAGE) {
        assert.match(command, /SetAccessRuleProtection\(\$true, \$false\)/);
        assert.equal(env.SAIRN_RELEASE_USER, windows.userSid);
        for (const dir of [env.SAIRN_RELEASE_STAGE, env.SAIRN_RELEASE_PAYLOAD, env.SAIRN_RELEASE_BIN]) files.set(dir, { ownerOnly: true });
        return '';
      }
      const path = env.SAIRN_RELEASE_FILE;
      const file = files.get(path);
      if (command.includes('Get-AuthenticodeSignature')) {
        assert(!hashOnly, 'an omitted signer must not run a signature probe');
        assert.notEqual(win32.basename(path), 'jcode.exe', 'official Jcode is hash-bound, not SAIRN-signed');
        assert.match(command, /Status -ne 'Valid'/);
        assert.match(command, /SignatureType -ne 'Authenticode'/);
        assert.match(command, /signature\.TimeStamperCertificate/);
        assert.match(command, /ComputeHash\(\$signature\.SignerCertificate\.RawData\)/);
        if (faults.signerError) throw faults.signerError;
        if (file.signer.toLowerCase() !== env.SAIRN_RELEASE_SIGNER) return 'mismatch';
        events.push(['signer', path]);
        return 'valid';
      } else if (command.includes('Set-Content')) {
        assert.match(command, /-Stream Zone\.Identifier/);
        assert.match(command, /ZoneId=3/);
        file.zone = 3;
      } else if (command.includes('::ExtractToFile')) {
        events.push(['extract']);
        assert.match(command, /\$zip\.Entries\.Count -ne \$names\.Count/);
        assert.match(command, /Equals\(\$_\.FullName, \$name, \[StringComparison\]::Ordinal\)/);
        assert.match(command, /ExtractToFile\(\$entry, \$destination, \$false\)/);
        assert.equal(file.hash, runtimeHash);
        assert.equal(file.zone, 3);
        if (faults.badZip) return 'Unexpected entries in the Runtime ZIP.';
        for (const name of runtimeFiles) files.set(win32.join(env.SAIRN_RELEASE_BIN, name), { arch, hash: runtimeHash, signer: runtimeSigner });
      } else if (command.includes('GetFileSystemEntries')) {
        const entries = [...files.keys()].filter(file => win32.dirname(file) === env.SAIRN_RELEASE_BIN).map(file => win32.basename(file));
        return JSON.stringify(faults.badInventory ? [...entries.slice(1), 'unexpected.exe'] : entries);
      } else if (command.includes('CheckPolicy()')) {
        assert.match(command, /attachment\.Save\(\)/);
        assert.match(command, /-Stream Zone\.Identifier/);
        assert.equal(file.zone, 3);
        if (win32.basename(path) === 'jcode.exe') assert.equal(env.SAIRN_RELEASE_URL, jcodeUrl);
        else {
          if (!hashOnly) assert(events.some(([kind, signed]) => kind === 'signer' && signed === path));
          assert(env.SAIRN_RELEASE_URL.startsWith(`${assetBase}/`));
        }
        events.push(['attachment', path]);
        if (faults.blockAttachment) throw new Error('Windows blocked this attachment.');
        if (faults.removeZone) throw new Error('Windows did not preserve the Internet download zone.');
        if (faults.changeAttachment) file.hash = 'f'.repeat(64);
        file.attached = true;
      } else if (command.includes('GetVersionInfo')) {
        assert.equal(path, desktopApp);
        return JSON.stringify(faults.productVersion);
      } else if (command.includes('RegistryKey')) {
        assert.match(command, /foreach \(\$hive in 'LocalMachine', 'CurrentUser'\)/);
        assert.match(command, /foreach \(\$view in 'Registry64', 'Registry32'\)/);
        assert.match(command, /DoNotExpandEnvironmentNames/);
        assert.equal(env.SAIRN_RELEASE_DESKTOP, desktopDir);
        assert.equal(env.SAIRN_RELEASE_VERSION, version);
        assert.equal(env.SAIRN_RELEASE_RECEIPT, pins.Desktop.UninstallKey);
        return faults.receipt;
      } else if (command.includes('Start-Process')) {
        assert.match(command, /'\/S \/NS \/D='.*'\/S \/D='/);
        assert.match(command, /catch \{\s*ConvertTo-Json -Compress -InputObject @\{notStarted=\$_\.Exception\.Message\}\s*return\s*\}/);
        assert.match(command, /-ArgumentList \(\$flags \+ \$desktop\) -Wait -PassThru\n\[string\]\$setup\.ExitCode/);
        assert.doesNotMatch(command, /[' ]\/P\b/);
        assert.match(command, /-Stream Zone\.Identifier/);
        assert.equal(file.attached, true);
        assert.equal(env.SAIRN_RELEASE_DESKTOP, desktopDir);
        assert.equal(env.SAIRN_RELEASE_USER, windows.userSid);
        assert.equal(env.SAIRN_RELEASE_SESSION, String(windows.sessionId));
        assert.equal(env.SAIRN_RELEASE_UPDATE, faults.update ? '1' : '0');
        events.push(['install', path]);
        if (faults.nsisOutcome instanceof Error) throw faults.nsisOutcome;
        if (faults.nsisOutcome !== undefined) return faults.nsisOutcome;
        if (!faults.noDesktop) {
          files.set(desktopDir, {});
          files.set(desktopApp, { arch, hash: appHash, signer: appSigner });
          files.set(win32.join(desktopDir, 'uninstall.exe'), { arch: 'x86', hash: uninstallerHash, signer: uninstallerSigner });
          files.set(win32.join(desktopDir, 'licenses', 'OFL-KaTeX.txt'), { hash: noticeHash });
          faults.receipt = 'present';
        }
        return '0';
      } else {
        assert.fail(`Unexpected inline command: ${command}`);
      }
      return '';
    },
  };
  return { ctx, pins, published, upstream, jcodeTarget, jcodeUrl, files, events, faults, desktopApp };
}

function mockLatest({ ctx, events }, respond) {
  const run = ctx.run;
  ctx.run = (file, args, options) => {
    if (args.at(-1) !== latestApi) return run(file, args, options);
    assert.equal(file, win32.join(ctx.windows.systemDir, 'curl.exe'));
    assert.equal(args[0], '-q');
    assert(!args.some(arg => /location|netrc|authorization|cookie|oauth/i.test(arg)));
    assert.equal(args[args.indexOf('--write-out') + 1], '\\n%{http_code}');
    assert.deepEqual(args.slice(-2), ['--', latestApi]);
    events.push(['metadata', latestApi]);
    return respond();
  };
}

function latestFixture(testContext, arch = 'arm64', hashOnly = false) {
  const fixtureData = fixture(arch, { hashOnly });
  const { ctx, pins, published, events, files, faults } = fixtureData;
  const scratch = fs.mkdtempSync(join(tmpdir(), 'sairn-latest-manifest-'));
  testContext.after(() => fs.rmSync(scratch, { recursive: true, force: true }));
  const manifestName = 'sairn-release.json';
  const windowsFile = win32.join(ctx.stage, manifestName);
  const manifestFile = join(scratch, manifestName);
  const open = fs.openSync;
  testContext.mock.method(fs, 'openSync', (file, ...args) => open(file === windowsFile ? manifestFile : file, ...args));

  pins.Runtime.Name = `sairn-runtime-windows-${arch}.zip`;
  pins.Desktop.Name = `sairn-desktop-windows-${arch}.exe`;
  for (const [index, pin] of [pins.Runtime, pins.Desktop].entries()) {
    Object.assign(published.assets[index], { name: pin.Name, browser_download_url: `${assetBase}/${pin.Name}` });
  }
  const asset = { name: manifestName, state: 'uploaded', browser_download_url: `${assetBase}/${manifestName}` };
  published.assets.push(asset);
  const target = { Desktop: { ...pins.Desktop }, Jcode: { ...pins.Jcode } };
  delete target.Desktop.Name;
  delete target.Desktop.Sha256;
  if (!hashOnly) target.Runtime = { SignerSha256: pins.Runtime.SignerSha256 };
  const manifest = { version, macos_team_id: null, windows: { [arch]: target } };
  const hashBytes = bytes => createHash('sha256').update(bytes).digest('hex');
  let payload;
  function setManifest(data) {
    payload = Buffer.isBuffer(data) ? data : Buffer.from(`${JSON.stringify(data)}\n`);
    Object.assign(asset, { size: payload.length, digest: `sha256:${hashBytes(payload)}` });
  }
  setManifest(manifest);
  published.html_url = 'https://bad.invalid/not-the-installed-tag';
  published.body = 'Do not return this untrusted body.';
  mockLatest(fixtureData, () => ({ status: 0, stdout: `${JSON.stringify(published)}\n200` }));
  const run = ctx.run;
  ctx.run = (file, args, options) => {
    if (args.at(-1) === jcodeApi && faults.jcodeMetadataError) {
      events.push(['metadata', jcodeApi]);
      return { status: 22, stdout: '', stderr: 'HTTP 429' };
    }
    if (args.at(-1) !== `${assetBase}/${manifestName}`) return run(file, args, options);
    assert.equal(args[args.indexOf('--output') + 1], windowsFile);
    assert.equal(args[args.indexOf('--max-filesize') + 1], String(asset.size));
    assert.equal(args[args.indexOf('--write-out') + 1], '%{size_download}');
    const bytes = faults.manifestPayload ?? payload;
    fs.writeFileSync(manifestFile, bytes);
    files.set(windowsFile, { hash: faults.manifestHash ?? hashBytes(bytes) });
    events.push(['download', args.at(-1)]);
    return { status: 0, stdout: String(faults.manifestTransferSize ?? bytes.length) };
  };
  return { ...fixtureData, manifest, manifestAsset: asset, setManifest };
}

test('only an HTTP 404 from the fixed endpoint means no latest release', () => {
  const fixtureData = fixture();
  mockLatest(fixtureData, () => ({ status: 22, stdout: '404' }));
  assert.equal(latestRelease(fixtureData.ctx), null);
  assert.deepEqual(fixtureData.events, [['metadata', latestApi]]);
  for (const [status, output, expected] of [
    [28, '404', /curl exit 28/], [22, '403', /HTTP 403/], [22, '429', /HTTP 429/], [22, '500', /HTTP 500/],
    [0, `${JSON.stringify(fixtureData.published)}\n302`, /HTTP 302/], [0, 'invalid JSON\n200', /not JSON/],
  ]) {
    const invalid = fixture();
    mockLatest(invalid, () => ({ status, stdout: output, stderr: 'do not report the network body' }));
    assert.throws(() => latestRelease(invalid.ctx), expected);
    assert.deepEqual(invalid.events, [['metadata', latestApi]]);
  }
});

test('Latest must denote an exact published stable Runtime tag', () => {
  for (const overrides of [
    { tag_name: 'source-v0.2.43' }, { tag_name: 'runtime-v0.2.43-rc.1' }, { tag_name: 'runtime-v0.02.43' },
    { tag_name: 'runtime-v0.2.43\n' }, { tag_name: 'runtime-v0.2.43/another-tag' },
    { draft: true }, { prerelease: true }, { published_at: null }, { assets: null },
  ]) {
    const fixtureData = fixture();
    mockLatest(fixtureData, () => ({ status: 0, stdout: `${JSON.stringify({ ...fixtureData.published, ...overrides })}\n200` }));
    assert.throws(() => latestRelease(fixtureData.ctx), /not a published stable SAIRN Runtime release/);
    assert.deepEqual(fixtureData.events, [['metadata', latestApi]]);
  }
});

for (const arch of ['arm64', 'x64']) {
  test(`latest ${arch} plan loads only the verified manifest and selects native assets`, testContext => {
    const hashOnly = arch === 'x64';
    const { ctx, events, jcodeUrl } = latestFixture(testContext, arch, hashOnly);
    const latest = latestRelease(ctx);
    assert.equal(latest.version, version);
    assert.equal(latest.tag, tag);
    assert.equal(latest.notes, `https://github.com/${repository}/releases/tag/${tag}`);
    assert(!Object.hasOwn(latest, 'body'));
    assert.deepEqual(events, [['metadata', latestApi]]);
    const plan = latest.plan();
    assert.equal(plan.arch, arch);
    assert.equal(plan.assets[0].signerSha256, hashOnly ? undefined : runtimeSigner);
    assert.equal(plan.desktopPins.AppSignerSha256, hashOnly ? undefined : appSigner);
    assert.deepEqual(events, [['metadata', latestApi], ['download', `${assetBase}/sairn-release.json`], ['metadata', jcodeApi]]);
    stageRelease(ctx, plan);
    assert.deepEqual(events.filter(([action]) => action === 'download').slice(1), [
      ['download', `${assetBase}/sairn-runtime-windows-${arch}.zip`], ['download', `${assetBase}/sairn-desktop-windows-${arch}.exe`],
      ['download', jcodeUrl],
    ]);
  });
}

for (const [name, alter, expected, downloads] of [
  ['missing target', ({ published }) => published.assets.shift(), /sairn-runtime-windows-arm64.zip/, 0],
  ['duplicate target', ({ published }) => published.assets.push({ ...published.assets[1] }), /sairn-desktop-windows-arm64.exe/, 0],
  ['non-uploaded target', ({ published }) => { published.assets[1].state = 'new'; }, /sairn-desktop-windows-arm64.exe/, 0],
  ['wrong target URL', ({ published }) => { published.assets[0].browser_download_url += '?token=never-trust'; }, /sairn-runtime-windows-arm64.zip/, 0],
  ['missing target digest', ({ published }) => { delete published.assets[0].digest; }, /sairn-runtime-windows-arm64.zip/, 0],
  ['missing manifest', ({ published }) => published.assets.pop(), /sairn-release.json/, 0],
  ['oversized manifest', ({ manifestAsset }) => { manifestAsset.size = 64 * 1024 + 1; }, /Invalid size/, 0],
  ['manifest transfer size mismatch', ({ faults }) => { faults.manifestTransferSize = 1; }, /Downloaded size mismatch/, 1],
  ['manifest digest mismatch', ({ faults, manifestAsset }) => { faults.manifestPayload = Buffer.alloc(manifestAsset.size); }, /SHA-256 mismatch/, 1],
  ['changed bytes after manifest verification', ({ faults, manifestAsset }) => {
    faults.manifestPayload = Buffer.alloc(manifestAsset.size);
    faults.manifestHash = manifestAsset.digest.slice(7);
  }, /does not match its public size and SHA-256/, 1],
  ['invalid JSON', ({ setManifest }) => setManifest(Buffer.from('{')), /is not UTF-8 JSON/, 1],
  ['mismatched manifest version', ({ manifest, setManifest }) => setManifest({ ...manifest, version: '0.2.99' }), /does not describe Windows/, 1],
  ['invalid receipt key', ({ manifest, setManifest }) => {
    manifest.windows.arm64.Desktop.UninstallKey = 'Different'; setManifest(manifest);
  }, /does not describe Windows/, 1],
  ['missing Desktop receipt hash', ({ manifest, setManifest }) => {
    delete manifest.windows.arm64.Desktop.NoticeSha256; setManifest(manifest);
  }, /Desktop\.NoticeSha256/, 1],
  ['unofficial Jcode', ({ manifest, setManifest }) => {
    manifest.windows.arm64.Jcode.Sha256 = '0'.repeat(64); setManifest(manifest);
  }, /official upstream executable SHA-256/, 1],
]) {
  test(`latest rejects ${name} before any executable download`, testContext => {
    const data = latestFixture(testContext);
    alter(data);
    const latest = latestRelease(data.ctx);
    assert.throws(() => latest.plan(), expected);
    assert.deepEqual(data.events, [['metadata', latestApi], ...Array.from({ length: downloads }, () => ['download', `${assetBase}/sairn-release.json`])]);
  });
}

test('an upstream Jcode metadata lookup error is distinct from an unusable candidate', testContext => {
  const { ctx, faults, events } = latestFixture(testContext);
  faults.jcodeMetadataError = true;
  assert.throws(() => latestRelease(ctx).plan(), { releaseLookupFailed: true });
  assert.deepEqual(events, [['metadata', latestApi], ['download', `${assetBase}/sairn-release.json`], ['metadata', jcodeApi]]);
});

test('unavailable and malformed contracts fail before any network access', () => {
  for (const [alter, detail] of [
    [pins => Object.assign(pins, { Status: 'unavailable', Reason: 'not yet published' }), /not yet published/],
    [pins => { pins.Version += '-preview'; }, /stable version/],
    [pins => { pins.Runtime.Name = '..\\runtime.zip'; }, /release filename/],
    [pins => { pins.Runtime.Name = 'NUL.zip'; }, /release filename/],
    [pins => { pins.Jcode.Name = 'jcode.exe'; }, /official upstream executable SHA-256/],
    [pins => { pins.Jcode.VersionOutput = 'jcode v1.4.0-sairn.1'; }, /exact upstream Jcode version/],
    [pins => { pins.Jcode.Sha256 = 'f'.repeat(64); }, /official upstream executable SHA-256/],
    [pins => { pins.Desktop.AppSignerSha256 = 'f'.repeat(40); }, /Desktop\.AppSignerSha256/],
    [pins => { pins.Desktop.UninstallerSignerSha256 = null; }, /Desktop\.UninstallerSignerSha256/],
    [pins => { pins.Jcode.SignerSha256 = jcodeHash; }, /official upstream executable SHA-256/],
    [pins => { delete pins.Runtime.SignerSha256; pins.Runtime.signersha256 = false; }, /Runtime\.SignerSha256/],
    [pins => { pins.Runtime.signersha256 = runtimeSigner; }, /Ambiguous Runtime\.SignerSha256/],
    [pins => { delete pins.Runtime.Sha256; delete pins.Runtime.SignerSha256; }, /Runtime\.Sha256/],
    [pins => { delete pins.Desktop.AppSha256; delete pins.Desktop.AppSignerSha256; }, /Desktop\.AppSha256/],
    [pins => { delete pins.Desktop.UninstallerSha256; delete pins.Desktop.UninstallerSignerSha256; }, /Desktop\.UninstallerSha256/],
    [pins => { delete pins.Desktop.NoticeSha256; }, /Desktop\.NoticeSha256/],
    [pins => { pins.Desktop.NoticeSha256 = 'g'.repeat(64); }, /Desktop\.NoticeSha256/],
  ]) {
    const { ctx, pins, events } = fixture();
    alter(pins);
    assert.throws(() => releasePlan(ctx), detail);
    assert.deepEqual(events, []);
  }
});

test('upstream Jcode assets fail closed on wrong arch or unsafe names, releases, digests, and sizes', () => {
  for (const [mutate, error] of [
    [target => { target.name = 'jcode-windows-aarch64.tar.gz'; }, /No pinned official/],
    [target => { target.name = 'jcode-windows-x86_64.exe'; }, /No pinned official/],
    [target => { target.name = '..\\jcode-windows-aarch64.exe'; }, /No pinned official/],
    [target => { target.binary_sha256 = 'f'.repeat(64); }, /digests must match/],
  ]) {
    const { ctx, jcodeTarget, events } = fixture();
    mutate(jcodeTarget);
    assert.throws(() => releasePlan(ctx), error);
    assert.deepEqual(events, []);
  }
  for (const [mutate, error] of [
    [release => { release.tag_name = 'v1.5.1'; }, /published production/],
    [release => { release.prerelease = true; }, /published production/],
    [release => { release.assets[0].state = 'open'; }, /matching public release asset/],
    [release => { release.assets[0].digest = undefined; }, /matching public release asset/],
    [release => { release.assets[0].browser_download_url = `${assetBase}/jcode-windows-aarch64.exe`; }, /matching public release asset/],
    [release => { release.assets.push(release.assets[0]); }, /matching public release asset/],
    [release => { release.assets[0].size = 0; }, /Invalid public release size/],
    [release => { release.assets[0].size = 257 * 1024 * 1024; }, /Invalid public release size/],
  ]) {
    const { ctx, upstream, events } = fixture();
    mutate(upstream);
    assert.throws(() => releasePlan(ctx), error);
    assert.deepEqual(events.map(([kind]) => kind), ['metadata', 'metadata']);
  }
});

test('require published stable metadata and exactly one matching tagged asset with a digest', () => {
  for (const [alter, detail] of [
    [release => { release.tag_name = 'runtime-v0.2.42'; }, /published production/],
    [release => { release.prerelease = true; }, /published production/],
    [release => { release.draft = 'false'; }, /published production/],
    [release => { release.published_at = null; }, /published production/],
    [release => { release.assets[0].name = 'Runtime.zip'; }, /matching public release asset/],
    [release => { release.assets[0].digest = ''; }, /matching public release asset/],
    [release => { release.assets[0].state = 'new'; }, /matching public release asset/],
    [release => { release.assets[0].browser_download_url = `${assetBase}/another.zip`; }, /matching public release asset/],
    [release => { release.assets.push(release.assets[0]); }, /matching public release asset/],
  ]) {
    const { ctx, published, events } = fixture();
    alter(published);
    assert.throws(() => releasePlan(ctx), detail);
    assert.deepEqual(events.map(([kind]) => kind), ['metadata']);
  }
});

test('missing public metadata retains the intended stable version for source alignment', () => {
  const { ctx, faults } = fixture();
  faults.metadataStatus = 22;
  assert.throws(() => releasePlan(ctx), { candidateRejected: true, releaseVersion: version });
});

test('stages upstream Jcode separately from the signed Runtime and NSIS stub', () => {
  for (const arch of ['arm64', 'x64']) {
    const { ctx, pins, files, events, jcodeUrl } = fixture(arch);
    delete pins.Runtime.SignerSha256;
    pins.Runtime.signersha256 = runtimeSigner;
    const plan = releasePlan(ctx);
    assert.equal(plan.tag, tag);
    assert.throws(() => stageRelease(ctx, { ...plan }), /validated release plan/);
    assert.throws(() => stageRelease({ ...ctx, arch: 'x86' }, plan), /architecture/);
    const candidate = stageRelease(ctx, plan);
    assert.deepEqual(Object.keys(candidate).sort(), ['bin', 'desktopInstaller', 'desktopPins', 'jcodeSha256', 'jcodeTag', 'jcodeVersion', 'releaseTag', 'version']);
    assert.equal(candidate.releaseTag, tag);
    assert.equal(candidate.version, version);
    assert.equal(candidate.jcodeVersion, pins.Jcode.VersionOutput);
    assert.equal(candidate.jcodeTag, jcodeTag);
    assert.equal(candidate.jcodeSha256, jcodeHash);
    assert.deepEqual(events.filter(([kind]) => kind === 'download').map(([, url]) => url),
      [`${assetBase}/runtime.zip`, `${assetBase}/desktop-setup.exe`, jcodeUrl]);
    assert.equal(candidate.desktopPins.NoticeSha256, noticeHash);
    const executablePaths = binFiles.map(name => win32.join(candidate.bin, name));
    assert.deepEqual(events.filter(([kind]) => kind === 'native').map(([, file]) => file).sort(), executablePaths.sort());
    for (const file of [...executablePaths, candidate.desktopInstaller]) assert.equal(files.get(file).attached, true);
    assert.throws(() => stageRelease(ctx, plan), /already exists/);
  }
});

test('hash-only pins still require attachment checks and every installed Desktop hash', () => {
  for (const arch of ['arm64', 'x64']) {
    const { ctx, desktopApp, files, events } = fixture(arch, { hashOnly: true });
    const candidate = stageRelease(ctx, releasePlan(ctx));
    const executables = [...binFiles.map(name => win32.join(candidate.bin, name)), candidate.desktopInstaller];
    assert.deepEqual(events.filter(([kind]) => kind === 'attachment').map(([, path]) => path).sort(), executables.sort());
    assert.equal(installDesktop(ctx, candidate), desktopApp);
    const receipt = JSON.parse(JSON.stringify(candidate.desktopPins));
    assert.deepEqual(receipt, { UninstallKey: 'SAIRN', AppSha256: appHash, UninstallerSha256: uninstallerHash, NoticeSha256: noticeHash });
    assert(verifyInstalledDesktop(ctx, receipt, version));
    assert.throws(() => verifyInstalledDesktop(ctx, { ...receipt, AppSignerSha256: null }, version), /Desktop\.AppSignerSha256/);
    for (const name of ['sairn-desktop.exe', 'uninstall.exe', 'licenses\\OFL-KaTeX.txt']) {
      const file = files.get(win32.join(ctx.desktopDir, name));
      const original = file.hash;
      file.hash = runtimeHash;
      assert.throws(() => verifyInstalledDesktop(ctx, receipt, version), /SHA-256 mismatch/);
      file.hash = original;
    }
  }
});

test('reject tampering, unsafe archive or staged inventory, and post-policy transformations', () => {
  for (const [assigned, detail, policy, hashOnly] of [
    [{ invalidDownload: 'runtime.zip' }, /SHA-256 mismatch/, false],
    [{ invalidDownload: 'jcode-windows-aarch64.exe' }, /SHA-256 mismatch/, false, true],
    [{ badJcodeSize: true }, /Downloaded size mismatch/, false],
    [{ badJcodeArch: true }, /Wrong PE machine/, false],
    [{ badZip: true }, /Unexpected entries in the Runtime ZIP/, false],
    [{ badInventory: true }, /Unexpected contents in the staged bin/, false],
    [{ blockAttachment: true }, /Windows blocked this attachment/, true, true],
    [{ removeZone: true }, /did not preserve the Internet download zone/, true, true],
    [{ changeAttachment: true }, /SHA-256 mismatch/, true],
  ]) {
    const { ctx, faults, events } = fixture('arm64', { hashOnly });
    Object.assign(faults, assigned);
    assert.throws(() => stageRelease(ctx, releasePlan(ctx)), error => {
      assert.match(error.message, detail);
      assert.equal(error.policyBlocked === true, policy);
      return true;
    });
    if (assigned.invalidDownload === 'runtime.zip') assert(!events.some(([kind]) => kind === 'extract'));
    assert(!events.some(([kind]) => kind === 'install'));
  }
});

test('Desktop will not install over an existing or partial receipt and never runs a changed installer', () => {
  const { ctx, events, faults, files } = fixture();
  const candidate = stageRelease(ctx, releasePlan(ctx));
  const verifyNotStarted = detail => error => {
    assert.match(error.message, detail);
    assert.equal(error.installerNotStarted, true);
    assert.ok(!error.installerUnconfirmed && !error.installerExited);
    return true;
  };
  assert.throws(() => installDesktop(ctx, { ...candidate, desktopInstaller: win32.join(ctx.stage, 'foreign.exe') }),
    verifyNotStarted(/verified release Desktop installer/));
  faults.receipt = 'present';
  assert.throws(() => installDesktop(ctx, candidate), verifyNotStarted(/incomplete or differs/));
  faults.receipt = 'absent';
  const root = win32.join(ctx.stage, 'release');
  files.delete(root);
  assert.throws(() => installDesktop(ctx, candidate), verifyNotStarted(/Missing fixture path/));
  files.set(root, { ownerOnly: true });
  files.get(candidate.desktopInstaller).hash = runtimeHash;
  assert.throws(() => installDesktop(ctx, candidate), verifyNotStarted(/SHA-256 mismatch/));
  files.get(candidate.desktopInstaller).hash = installerHash;
  files.get(candidate.desktopInstaller).signer = runtimeSigner;
  assert.throws(() => installDesktop(ctx, candidate), verifyNotStarted(/Unexpected signing certificate/));
  faults.signerError = Object.assign(new Error('Signature probe timed out.'), { processError: true });
  assert.throws(() => installDesktop(ctx, candidate), error => {
    assert.equal(error.cause, faults.signerError);
    assert.ok(!error.processError);
    return verifyNotStarted(/Signature probe timed out/)(error);
  });
  assert(!events.some(([kind]) => kind === 'install'));
});

test('Desktop runs NSIS only once and returns the verified application, not a launched GUI', () => {
  const { ctx, desktopApp, events, faults } = fixture();
  const candidate = stageRelease(ctx, releasePlan(ctx));
  assert.equal(installDesktop(ctx, candidate), desktopApp);
  assert.equal(verifyInstalledDesktop(ctx, candidate.desktopPins, version), true);
  assert.throws(() => installDesktop(ctx, candidate), /already exists/);
  assert.deepEqual(events.filter(([kind]) => kind === 'install'), [['install', candidate.desktopInstaller]]);
  faults.productVersion = `${version} `;
  assert.throws(() => verifyInstalledDesktop(ctx, candidate.desktopPins, version), /product version/);
});

test('a verified Desktop requires its bundled license notice to match the pin', () => {
  const { ctx, files } = fixture();
  const candidate = stageRelease(ctx, releasePlan(ctx));
  installDesktop(ctx, candidate);
  const notice = win32.join(ctx.desktopDir, 'licenses', 'OFL-KaTeX.txt');
  files.get(notice).hash = appHash;
  assert.throws(() => verifyInstalledDesktop(ctx, candidate.desktopPins, version), /SHA-256 mismatch: OFL-KaTeX\.txt/);
  files.delete(notice);
  assert.throws(() => verifyInstalledDesktop(ctx, candidate.desktopPins, version), /Missing fixture path .*OFL-KaTeX\.txt/);
});

test('a successful installer process without a verified receipt is a failure', () => {
  const { ctx, faults } = fixture();
  faults.noDesktop = true;
  const candidate = stageRelease(ctx, releasePlan(ctx));
  assert.throws(() => installDesktop(ctx, candidate), /did not produce a verified installation/);
});

test('signed update still requires an empty Desktop path and runs the scoped silent route', () => {
  const { ctx, faults, files } = fixture();
  faults.update = true;
  const candidate = stageRelease(ctx, releasePlan(ctx));
  files.set(ctx.desktopDir, {});
  assert.throws(() => installDesktop(ctx, candidate, { update: true }), /incomplete or differs/);
  files.delete(ctx.desktopDir);
  assert.doesNotThrow(() => installDesktop(ctx, candidate, { update: true }));
});

for (const [label, outcome, flag, message] of [
  ['attachment preflight refusal', JSON.stringify({ notStarted: 'Windows did not preserve the Internet download zone.' }),
    'installerNotStarted', /download zone/],
  ['shell cancellation', Object.assign(new Error('The operation was canceled by the user.'), { nativeErrorCode: 1223 }),
    'installerUnconfirmed', /canceled by the user/],
  ['installer exit with the same numeric code', '1223', 'installerExited', /exited 1223/],
  ['process timeout', Object.assign(new Error('PowerShell timed out.'), { processError: true }), 'installerUnconfirmed', /timed out/],
  ['unclassified shell error', new Error('PowerShell stopped during launch.'), 'installerUnconfirmed', /stopped during launch/],
  ['ambiguous outcome', JSON.stringify({ notStarted: 'Refused', exit: 0 }), 'installerUnconfirmed', /not confirmed/],
  ['missing process evidence', '', 'installerUnconfirmed', /not confirmed/],
]) {
  test(`classifies NSIS ${label} without inferring a launch outcome`, () => {
    const { ctx, faults } = fixture();
    const candidate = stageRelease(ctx, releasePlan(ctx));
    Object.assign(faults, { update: true, nsisOutcome: outcome });
    assert.throws(() => installDesktop(ctx, candidate, { update: true }), error => {
      assert.match(error.message, message);
      for (const state of ['installerNotStarted', 'installerUnconfirmed', 'installerExited']) {
        assert.equal(error[state] === true, state === flag);
      }
      return true;
    });
  });
}
