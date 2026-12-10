'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const { win32 } = require('node:path');
const { test } = require('node:test');
const { releasePlan, pinnedRelease, stageRelease, verifyInstalledDesktop, installDesktop } = require('../skills/sairn-init/scripts/windows-release.cjs');
const { parsePin, releaseBases } = require('../skills/sairn-init/scripts/release-pin.cjs');

const version = '0.2.43';
const tag = `runtime-v${version}`;
const [primaryBase, githubBase] = releaseBases(version);
const runtimeFiles = ['agent-social-runtime.exe', 'agent-social-worker.exe', 'sairn.exe'];
const binFiles = [...runtimeFiles, 'jcode.exe'];
const runtimeHash = '1'.repeat(64);
const runtimeSigner = '2'.repeat(64);
const jcodeHash = '3'.repeat(64);
const jcodeTag = 'v1.5.0';
const jcodeVersionOutput = `jcode ${jcodeTag} (abcdef0)`;
const jcodeSize = 124368384;
const runtimeSize = 6730115;
const desktopSize = 3145728;
const installerHash = '5'.repeat(64);
const installerSigner = '6'.repeat(64);
const appHash = '7'.repeat(64);
const appSigner = '8'.repeat(64);
const uninstallerHash = '9'.repeat(64);
const uninstallerSigner = 'a'.repeat(64);
const noticeHash = 'b'.repeat(64);

function fixture(arch = 'arm64', { hashOnly = false, fresh = true } = {}) {
  const jcodeName = `jcode-windows-${arch === 'arm64' ? 'aarch64' : 'x86_64'}.exe`;
  const jcodeUrl = `https://github.com/1jehuang/jcode/releases/download/${jcodeTag}/${jcodeName}`;
  const jcodeTarget = { name: jcodeName, size: jcodeSize, sha256: jcodeHash, binary_sha256: jcodeHash };
  const runtimeName = `sairn-runtime-windows-${arch}.zip`;
  const desktopName = `sairn-desktop-windows-${arch}.exe`;
  const windows = {
    localAppData: 'C:\\Users\\Fixture User\\AppData\\Local',
    systemDir: 'C:\\Windows\\System32', userSid: 'S-1-5-21-1-2-3-1001', sessionId: 1,
  };
  const stage = win32.join(windows.localAppData, 'sairn-install-test');
  const desktopDir = win32.join(windows.localAppData, 'SAIRN');
  const desktopApp = win32.join(desktopDir, 'sairn-desktop.exe');
  const signers = hashOnly ? {} : { signerSha256: installerSigner, appSignerSha256: appSigner, uninstallerSignerSha256: uninstallerSigner };
  const pin = parsePin({
    schema: 1, version, bases: releaseBases(version), macosTeamId: null,
    targets: { [`windows-${arch}`]: {
      fresh,
      runtime: { name: runtimeName, size: runtimeSize, sha256: runtimeHash, ...(hashOnly ? {} : { signerSha256: runtimeSigner }) },
      desktop: {
        name: desktopName, size: desktopSize, sha256: installerHash, uninstallKey: 'SAIRN', appSha256: appHash,
        uninstallerSha256: uninstallerHash, noticeSha256: noticeHash, ...signers,
      },
    } },
  });
  const served = new Map([[jcodeUrl, { name: jcodeName, sha256: jcodeHash, size: jcodeSize, stock: true }]]);
  for (const [name, sha256, size, signer] of [[runtimeName, runtimeHash, runtimeSize, runtimeSigner], [desktopName, installerHash, desktopSize, installerSigner]]) {
    for (const base of [primaryBase, githubBase]) served.set(base + name, { name, sha256, size, signer: hashOnly ? undefined : signer });
  }
  const files = new Map([[stage, { ownerOnly: true }], [win32.join(windows.systemDir, 'curl.exe'), {}]]);
  const events = [];
  const downloads = [];
  const faults = { receipt: 'absent', productVersion: `${version}.0`, responses: {} };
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
      if (win32.basename(file) === 'jcode.exe') {
        assert.deepEqual(args, ['--no-update', '--no-selfdev', '--version']);
        events.push(['probe', file]);
        return { status: 0, stdout: faults.jcodeVersion ?? jcodeVersionOutput };
      }
      assert.equal(file, win32.join(windows.systemDir, 'curl.exe'));
      assert.equal(options.cwd, windows.systemDir);
      assert.equal(args[0], '-q');
      assert.deepEqual(args.slice(args.indexOf('--proto'), args.indexOf('--proto') + 2), ['--proto', '=https']);
      assert.equal(args.at(-2), '--');
      const url = args.at(-1);
      assert.doesNotMatch(url, /api\.github\.com/);
      assert.equal(args[args.indexOf('--proto-redir') + 1], '=https');
      assert.equal(args[args.indexOf('--max-redirs') + 1], '4');
      const asset = served.get(url);
      assert(asset, `Unpinned download ${url}`);
      assert.equal(args[args.indexOf('--max-filesize') + 1], String(asset.size));
      assert.equal(args[args.indexOf('--write-out') + 1], '%{size_download}');
      const destination = args[args.indexOf('--output') + 1];
      events.push(['download', url]);
      downloads.push({ args, timeout: options.timeout, env: options.env });
      const fault = faults.responses[url] ?? {};
      if (fault.status) {
        if (fault.partial) files.set(destination, { hash: 'e'.repeat(64) });
        return { status: fault.status, stdout: '' };
      }
      const hash = fault.hash ?? (faults.invalidDownload === asset.name ? 'f'.repeat(64) : asset.sha256);
      files.set(destination, { hash, arch: asset.stock && !faults.badJcodeArch ? arch : 'x86', signer: asset.signer });
      return { status: 0, stdout: String(asset.size - (asset.stock && faults.badJcodeSize ? 1 : 0)) };
    },
    ps(command, env) {
      assert.match(command, /^\$ErrorActionPreference = 'Stop';/);
      assert.doesNotMatch(command, /\.ps1\b|ExecutionPolicy|Unblock-File/);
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
      } else if (command.includes('::ExtractToFile')) {
        events.push(['extract']);
        assert.match(command, /\$zip\.Entries\.Count -ne \$names\.Count/);
        assert.match(command, /Equals\(\$_\.FullName, \$name, \[StringComparison\]::Ordinal\)/);
        assert.match(command, /ExtractToFile\(\$entry, \$destination, \$false\)/);
        assert.equal(file.hash, runtimeHash);
        if (faults.badZip) return 'Unexpected entries in the Runtime ZIP.';
        for (const name of runtimeFiles) files.set(win32.join(env.SAIRN_RELEASE_BIN, name), { arch, hash: runtimeHash, signer: runtimeSigner });
      } else if (command.includes('GetFileSystemEntries')) {
        const entries = [...files.keys()].filter(file => win32.dirname(file) === env.SAIRN_RELEASE_BIN).map(file => win32.basename(file));
        return JSON.stringify(faults.badInventory ? [...entries.slice(1), 'unexpected.exe'] : entries);
      } else if (command.includes('GetVersionInfo')) {
        assert.equal(path, desktopApp);
        return JSON.stringify(faults.productVersion);
      } else if (command.includes('RegistryKey')) {
        assert.match(command, /foreach \(\$hive in 'LocalMachine', 'CurrentUser'\)/);
        assert.match(command, /foreach \(\$view in 'Registry64', 'Registry32'\)/);
        assert.match(command, /DoNotExpandEnvironmentNames/);
        assert.equal(env.SAIRN_RELEASE_DESKTOP, desktopDir);
        assert.equal(env.SAIRN_RELEASE_VERSION, version);
        assert.equal(env.SAIRN_RELEASE_RECEIPT, 'SAIRN');
        return faults.receipt;
      } else if (command.includes('Start-Process')) {
        assert.match(command, /'\/S \/NS \/D='.*'\/S \/D='/);
        assert.match(command, /catch \{\s*ConvertTo-Json -Compress -InputObject @\{notStarted=\$_\.Exception\.Message\}\s*return\s*\}/);
        assert.match(command, /-ArgumentList \(\$flags \+ \$desktop\) -Wait -PassThru\n\[string\]\$setup\.ExitCode/);
        assert.doesNotMatch(command, /[' ]\/P\b/);
        assert.doesNotMatch(command, /Zone\.Identifier/);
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
  return { ctx, pin, jcodeTarget, jcodeUrl, runtimeName, desktopName, files, events, downloads, faults, desktopApp };
}

test('pinnedRelease builds every URL from the pin bases', () => {
  const { ctx, pin, runtimeName } = fixture();
  const release = pinnedRelease(ctx, pin);
  assert.deepEqual([release.version, release.tag, release.notes], [version, tag, `https://github.com/agentofreef/sairn-skill/releases/tag/${tag}`]);
  assert.deepEqual(release.plan().assets[0].urls, [primaryBase + runtimeName, githubBase + runtimeName]);
});

test('falls back to GitHub when the primary serves wrong bytes', () => {
  const { ctx, pin, faults, events, files, runtimeName } = fixture();
  faults.responses[primaryBase + runtimeName] = { hash: 'f'.repeat(64) };
  stageRelease(ctx, releasePlan(ctx, pin));
  assert.deepEqual(events.filter(([kind, url]) => kind === 'download' && url.endsWith(runtimeName)).map(([, url]) => url),
    [primaryBase + runtimeName, githubBase + runtimeName]);
  assert.equal(files.get(win32.join(ctx.stage, 'release', runtimeName)).hash, runtimeHash);
});

test('falls back when the primary is unreachable', () => {
  const { ctx, pin, faults, events, desktopName } = fixture();
  faults.responses[primaryBase + desktopName] = { status: 7 };
  stageRelease(ctx, releasePlan(ctx, pin));
  assert.deepEqual(events.filter(([kind, url]) => kind === 'download' && url.endsWith(desktopName)).map(([, url]) => url),
    [primaryBase + desktopName, githubBase + desktopName]);
});

test('a partial file from a failed location never survives the next one', () => {
  const { ctx, pin, faults, files, runtimeName } = fixture();
  faults.responses[primaryBase + runtimeName] = { status: 28, partial: true };
  stageRelease(ctx, releasePlan(ctx, pin));
  assert.equal(files.get(win32.join(ctx.stage, 'release', runtimeName)).hash, runtimeHash);
});

test('a stalled download is retried, and a slow one that still moves is not cut off', () => {
  const { ctx, pin, downloads } = fixture();
  stageRelease(ctx, releasePlan(ctx, pin));
  assert.equal(downloads.length, 3);
  for (const { args, timeout } of downloads) {
    const value = flag => args[args.indexOf(flag) + 1];
    assert.deepEqual([value('--speed-limit'), value('--speed-time')], ['1024', '60']);
    assert.equal(value('--retry'), '2');
    assert(args.includes('--retry-all-errors'));
    // The 124 MB Jcode must finish at 70 KB/s, and the process limit must outlast every attempt.
    assert(Number(value('--max-time')) >= 1800);
    assert(timeout > 3 * Number(value('--max-time')) * 1000);
  }
});

test("downloads use the proxy from the person's shell", t => {
  const saved = process.env.HTTPS_PROXY;
  process.env.HTTPS_PROXY = 'http://proxy.example:8080';
  t.after(() => { if (saved === undefined) delete process.env.HTTPS_PROXY; else process.env.HTTPS_PROXY = saved; });
  const { ctx, pin, downloads } = fixture();
  stageRelease(ctx, releasePlan(ctx, pin));
  assert.equal(downloads.length, 3);
  for (const { env } of downloads) assert.equal(env?.HTTPS_PROXY, 'http://proxy.example:8080');
});

test('rejects when no location serves the pinned bytes', () => {
  const { ctx, pin, faults, runtimeName } = fixture();
  faults.responses[primaryBase + runtimeName] = { status: 7 };
  faults.responses[githubBase + runtimeName] = { hash: 'f'.repeat(64) };
  assert.throws(() => stageRelease(ctx, releasePlan(ctx, pin)), error => {
    assert.match(error.message, /Could not download sairn-runtime-windows-arm64\.zip from any release location/);
    assert(error.message.includes(primaryBase + runtimeName) && error.message.includes(githubBase + runtimeName));
    return true;
  });
});

test('fresh setup requires an enabled target', () => {
  const { ctx, pin } = fixture('arm64', { fresh: false });
  assert.throws(() => releasePlan(ctx, pin), /Fresh setup is not enabled for Windows arm64/);
  assert.equal(pinnedRelease(ctx, pin).fresh, false);
  const x64 = fixture('x64');
  assert.throws(() => pinnedRelease({ ...x64.ctx, arch: 'arm64' }, x64.pin), /No Windows arm64 package/);
});

test('upstream Jcode pins fail closed on wrong arch, unsafe names, digests, and sizes', () => {
  for (const [mutate, error] of [
    [target => { target.name = 'jcode-windows-aarch64.tar.gz'; }, /No pinned official/],
    [target => { target.name = 'jcode-windows-x86_64.exe'; }, /No pinned official/],
    [target => { target.name = '..\\jcode-windows-aarch64.exe'; }, /No pinned official/],
    [target => { target.binary_sha256 = 'f'.repeat(64); }, /digests must match/],
    [target => { delete target.size; }, /No pinned official Jcode executable size/],
    [target => { target.size = 257 * 1024 * 1024; }, /No pinned official Jcode executable size/],
  ]) {
    const { ctx, pin, jcodeTarget, events } = fixture();
    mutate(jcodeTarget);
    assert.throws(() => releasePlan(ctx, pin), error);
    assert.deepEqual(events, []);
  }
});

test('stages upstream Jcode separately from the signed Runtime and NSIS stub', () => {
  for (const arch of ['arm64', 'x64']) {
    const { ctx, pin, events, jcodeUrl, runtimeName, desktopName } = fixture(arch);
    const plan = releasePlan(ctx, pin);
    assert.equal(plan.tag, tag);
    assert.throws(() => stageRelease(ctx, { ...plan }), /validated release plan/);
    assert.throws(() => stageRelease({ ...ctx, arch: 'x86' }, plan), /architecture/);
    const candidate = stageRelease(ctx, plan);
    assert.deepEqual(Object.keys(candidate).sort(), ['bin', 'desktopInstaller', 'desktopPins', 'jcodeSha256', 'jcodeTag', 'jcodeVersion', 'releaseTag', 'version']);
    assert.equal(candidate.releaseTag, tag);
    assert.equal(candidate.version, version);
    assert.equal(candidate.jcodeVersion, jcodeVersionOutput);
    assert.equal(candidate.jcodeTag, jcodeTag);
    assert.equal(candidate.jcodeSha256, jcodeHash);
    assert.deepEqual(events.filter(([kind]) => kind === 'download').map(([, url]) => url),
      [primaryBase + runtimeName, primaryBase + desktopName, jcodeUrl]);
    assert.equal(candidate.desktopPins.NoticeSha256, noticeHash);
    const executablePaths = binFiles.map(name => win32.join(candidate.bin, name));
    assert.deepEqual(events.filter(([kind]) => kind === 'native').map(([, file]) => file).sort(), executablePaths.sort());
    assert.throws(() => stageRelease(ctx, plan), /already exists/);
  }
});

test('hash-only staging runs no attachment check or zone write and still verifies every hash', () => {
  for (const arch of ['arm64', 'x64']) {
    const { ctx, pin, desktopApp, files, runtimeName, desktopName } = fixture(arch, { hashOnly: true });
    const commands = [];
    const hashed = [];
    const { ps, hash } = ctx;
    ctx.ps = (command, ...rest) => { commands.push(command); return ps(command, ...rest); };
    ctx.hash = file => { hashed.push(file); return hash(file); };
    const candidate = stageRelease(ctx, releasePlan(ctx, pin));
    assert.equal(installDesktop(ctx, candidate), desktopApp);
    assert(!commands.some(command => /Zone\.Identifier|IAttachmentExecute|CheckPolicy/.test(command)));
    for (const file of [win32.join(ctx.stage, 'release', runtimeName), win32.join(ctx.stage, 'release', desktopName), win32.join(candidate.bin, 'jcode.exe')]) {
      assert(hashed.includes(file), `${file} was not hash-checked`);
    }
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

const previousJcode = {
  file: 'C:\\Users\\Fixture User\\AppData\\Local\\Programs\\SAIRN\\bin\\jcode.exe',
  sha256: '4'.repeat(64), tag: jcodeTag, versionOutput: `jcode ${jcodeTag} (1234567)`,
};

function copyInto(t, files) {
  t.mock.method(fs, 'copyFileSync', (from, to) => {
    assert(!files.has(to), 'copy must not overwrite');
    files.set(to, { ...files.get(from) });
  });
}

test('reuses the previous official Jcode without downloading it', t => {
  const { ctx, pin, files, events } = fixture();
  files.set(previousJcode.file, { hash: previousJcode.sha256, arch: 'arm64' });
  copyInto(t, files);
  const candidate = stageRelease(ctx, releasePlan(ctx, pin), { jcode: previousJcode });
  assert(!events.some(([kind, url]) => kind === 'download' && url.includes('1jehuang/jcode')));
  assert.equal(files.get(win32.join(candidate.bin, 'jcode.exe')).hash, previousJcode.sha256);
  assert.deepEqual([candidate.jcodeVersion, candidate.jcodeTag, candidate.jcodeSha256],
    [previousJcode.versionOutput, jcodeTag, previousJcode.sha256]);
});

test('refuses a previous Jcode whose bytes changed', t => {
  const { ctx, pin, files } = fixture();
  files.set(previousJcode.file, { hash: 'c'.repeat(64), arch: 'arm64' });
  copyInto(t, files);
  assert.throws(() => stageRelease(ctx, releasePlan(ctx, pin), { jcode: previousJcode }), /Jcode does not match/);
});

test('downloads the pinned Jcode once when none is available', () => {
  const { ctx, pin, events } = fixture();
  const candidate = stageRelease(ctx, releasePlan(ctx, pin));
  assert.deepEqual(events.filter(([kind, url]) => kind === 'download' && url.includes('1jehuang/jcode')).map(([, url]) => url),
    ['https://github.com/1jehuang/jcode/releases/download/v1.5.0/jcode-windows-aarch64.exe']);
  assert.equal(candidate.jcodeVersion, jcodeVersionOutput);
  const legacy = fixture();
  legacy.faults.jcodeVersion = 'jcode v1.4.0-sairn.1';
  assert.throws(() => stageRelease(legacy.ctx, releasePlan(legacy.ctx, legacy.pin)), /did not report the pinned official v1\.5\.0/);
});

test('reject tampering, unsafe archive or staged inventory, and post-policy transformations', () => {
  for (const [assigned, detail, policy, hashOnly] of [
    [{ invalidDownload: 'sairn-runtime-windows-arm64.zip' }, /SHA-256 mismatch/, false],
    [{ invalidDownload: 'jcode-windows-aarch64.exe' }, /SHA-256 mismatch/, false, true],
    [{ badJcodeSize: true }, /size mismatch/, false],
    [{ badJcodeArch: true }, /Wrong PE machine/, false],
    [{ badZip: true }, /Unexpected entries in the Runtime ZIP/, false],
    [{ badInventory: true }, /Unexpected contents in the staged bin/, false],
  ]) {
    const { ctx, pin, faults, events } = fixture('arm64', { hashOnly });
    Object.assign(faults, assigned);
    assert.throws(() => stageRelease(ctx, releasePlan(ctx, pin)), error => {
      assert.match(error.message, detail);
      assert.equal(error.policyBlocked === true, policy);
      return true;
    });
    if (assigned.invalidDownload === 'sairn-runtime-windows-arm64.zip') assert(!events.some(([kind]) => kind === 'extract'));
    assert(!events.some(([kind]) => kind === 'install'));
  }
});

test('Desktop will not install over an existing or partial receipt and never runs a changed installer', () => {
  const { ctx, pin, events, faults, files } = fixture();
  const candidate = stageRelease(ctx, releasePlan(ctx, pin));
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
  const { ctx, pin, desktopApp, events, faults } = fixture();
  const candidate = stageRelease(ctx, releasePlan(ctx, pin));
  assert.equal(installDesktop(ctx, candidate), desktopApp);
  assert.equal(verifyInstalledDesktop(ctx, candidate.desktopPins, version), true);
  assert.throws(() => installDesktop(ctx, candidate), /already exists/);
  assert.deepEqual(events.filter(([kind]) => kind === 'install'), [['install', candidate.desktopInstaller]]);
  faults.productVersion = `${version} `;
  assert.throws(() => verifyInstalledDesktop(ctx, candidate.desktopPins, version), /product version/);
});

test('a verified Desktop requires its bundled license notice to match the pin', () => {
  const { ctx, pin, files } = fixture();
  const candidate = stageRelease(ctx, releasePlan(ctx, pin));
  installDesktop(ctx, candidate);
  const notice = win32.join(ctx.desktopDir, 'licenses', 'OFL-KaTeX.txt');
  files.get(notice).hash = appHash;
  assert.throws(() => verifyInstalledDesktop(ctx, candidate.desktopPins, version), /SHA-256 mismatch: OFL-KaTeX\.txt/);
  files.delete(notice);
  assert.throws(() => verifyInstalledDesktop(ctx, candidate.desktopPins, version), /Missing fixture path .*OFL-KaTeX\.txt/);
});

test('a successful installer process without a verified receipt is a failure', () => {
  const { ctx, pin, faults } = fixture();
  faults.noDesktop = true;
  const candidate = stageRelease(ctx, releasePlan(ctx, pin));
  assert.throws(() => installDesktop(ctx, candidate), /did not produce a verified installation/);
});

test('signed update still requires an empty Desktop path and runs the scoped silent route', () => {
  const { ctx, pin, faults, files } = fixture();
  faults.update = true;
  const candidate = stageRelease(ctx, releasePlan(ctx, pin));
  files.set(ctx.desktopDir, {});
  assert.throws(() => installDesktop(ctx, candidate, { update: true }), /incomplete or differs/);
  files.delete(ctx.desktopDir);
  assert.doesNotThrow(() => installDesktop(ctx, candidate, { update: true }));
});

for (const [label, outcome, flag, message] of [
  ['preflight refusal', JSON.stringify({ notStarted: 'Desktop requires the installing user in their interactive Windows session without elevation.' }),
    'installerNotStarted', /interactive Windows session/],
  ['shell cancellation', Object.assign(new Error('The operation was canceled by the user.'), { nativeErrorCode: 1223 }),
    'installerUnconfirmed', /canceled by the user/],
  ['installer exit with the same numeric code', '1223', 'installerExited', /exited 1223/],
  ['process timeout', Object.assign(new Error('PowerShell timed out.'), { processError: true }), 'installerUnconfirmed', /timed out/],
  ['unclassified shell error', new Error('PowerShell stopped during launch.'), 'installerUnconfirmed', /stopped during launch/],
  ['ambiguous outcome', JSON.stringify({ notStarted: 'Refused', exit: 0 }), 'installerUnconfirmed', /not confirmed/],
  ['missing process evidence', '', 'installerUnconfirmed', /not confirmed/],
]) {
  test(`classifies NSIS ${label} without inferring a launch outcome`, () => {
    const { ctx, pin, faults } = fixture();
    const candidate = stageRelease(ctx, releasePlan(ctx, pin));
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
