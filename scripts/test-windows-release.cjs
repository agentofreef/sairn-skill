'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const { tmpdir } = require('node:os');
const { join, win32 } = require('node:path');
const { Writable } = require('node:stream');
const { test } = require('node:test');
const { setTimeout: delay } = require('node:timers/promises');
const { releasePlan, pinnedRelease, stageRelease, verifyInstalledDesktop, installDesktop } = require('../skills/sairn-init/scripts/windows-release.cjs');
const { parsePin, releaseBases } = require('../skills/sairn-init/scripts/release-pin.cjs');

const version = '0.2.43';
const tag = `runtime-v${version}`;
const [primaryBase, githubBase] = releaseBases(version);
const runtimeFiles = ['agent-social-runtime.exe', 'agent-social-worker.exe', 'sairn.exe'];
const binFiles = [...runtimeFiles, 'jcode.exe'];
const runtimeHash = '1'.repeat(64);
const jcodeHash = '3'.repeat(64);
const jcodeTag = 'v1.5.0';
const jcodeVersionOutput = `jcode ${jcodeTag} (abcdef0)`;
const jcodeSize = 124368384;
const runtimeSize = 6730115;
const desktopSize = 3145728;
const installerHash = '5'.repeat(64);
const appHash = '7'.repeat(64);
const uninstallerHash = '9'.repeat(64);
const noticeHash = 'b'.repeat(64);

function fixture(arch = 'arm64') {
  const jcodeName = `jcode-windows-${arch === 'arm64' ? 'aarch64' : 'x86_64'}.exe`;
  const jcodeUrl = `https://social.foundry-router.online/release/jcode/${jcodeTag}/${jcodeName}`;
  const jcodeGithubUrl = `https://github.com/1jehuang/jcode/releases/download/${jcodeTag}/${jcodeName}`;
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
  const pin = parsePin({
    schema: 1, version, bases: releaseBases(version), macosTeamId: null,
    targets: { [`windows-${arch}`]: {
      runtime: { name: runtimeName, size: runtimeSize, sha256: runtimeHash },
      desktop: {
        name: desktopName, size: desktopSize, sha256: installerHash, uninstallKey: 'SAIRN', appSha256: appHash,
        uninstallerSha256: uninstallerHash, noticeSha256: noticeHash,
      },
    } },
  });
  const served = new Map([jcodeUrl, jcodeGithubUrl].map(url => [url, { name: jcodeName, sha256: jcodeHash, size: jcodeSize, stock: true }]));
  for (const [name, sha256, size] of [[runtimeName, runtimeHash, runtimeSize], [desktopName, installerHash, desktopSize]]) {
    for (const base of [primaryBase, githubBase]) served.set(base + name, { name, sha256, size });
  }
  const files = new Map([[stage, {}], [win32.join(windows.systemDir, 'curl.exe'), {}]]);
  const events = [];
  const downloads = [];
  const output = [];
  const faults = { receipt: 'absent', productVersion: `${version}.0`, responses: {} };
  const ctx = {
    arch, windows, stage, desktopDir, binFiles, plan: { jcode: { tag: jcodeTag, targets: { [`windows-${arch}`]: jcodeTarget } } },
    stderr: { write: text => output.push(text) },
    checkPath(file, { missing = false } = {}) {
      if (missing && !files.has(file)) return false;
      assert(files.has(file), `Missing fixture path ${file}`);
      return true;
    },
    hash(file) { return files.get(file).hash; },
    run(file, args) {
      assert.equal(win32.basename(file), 'jcode.exe');
      assert.deepEqual(args, ['--no-update', '--no-selfdev', '--version']);
      events.push(['probe', file]);
      const entry = files.get(file);
      return { status: entry?.exit ?? 0, stdout: entry?.versionOutput ?? faults.jcodeVersion ?? jcodeVersionOutput };
    },
    async runDownload(file, args, options) {
      assert.equal(file, win32.join(windows.systemDir, 'curl.exe'));
      assert.equal(options.cwd, windows.systemDir);
      assert.deepEqual(args.slice(0, 9), ['-q', '--fail', '--silent', '--show-error', '--proto', '=https', '--connect-timeout', '15', '--location']);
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
      const fault = faults.responses[url] ?? {};
      events.push(['download', url]);
      downloads.push({ args, timeout: options.timeout, env: options.env });
      fault.transfer?.(destination);
      if (fault.status) {
        if (fault.partial) files.set(destination, { hash: 'e'.repeat(64), size: Math.ceil(asset.size / 2) });
        return { status: fault.status, stdout: '' };
      }
      const hash = fault.hash ?? (faults.invalidDownload === asset.name ? 'f'.repeat(64) : asset.sha256);
      files.set(destination, { hash, size: asset.size });
      return { status: 0, stdout: String(asset.size - (asset.stock && faults.badJcodeSize ? 1 : 0)) };
    },
    ps(command, env) {
      assert.match(command, /^\$ErrorActionPreference = 'Stop';/);
      assert.doesNotMatch(command, /\.ps1\b|ExecutionPolicy|Unblock-File/);
      if (env.SAIRN_RELEASE_STAGE) {
        // The payload becomes the Runtime directory; the Daemon needs its bin to stay owner-only.
        assert.match(command, /SetAccessRuleProtection\(\$true, \$false\)/);
        assert.deepEqual([env.SAIRN_RELEASE_PAYLOAD, env.SAIRN_RELEASE_BIN],
          [win32.join(env.SAIRN_RELEASE_STAGE, 'SAIRN'), win32.join(env.SAIRN_RELEASE_STAGE, 'SAIRN', 'bin')]);
        for (const dir of [env.SAIRN_RELEASE_STAGE, env.SAIRN_RELEASE_PAYLOAD, env.SAIRN_RELEASE_BIN]) files.set(dir, {});
        return '';
      }
      const path = env.SAIRN_RELEASE_FILE;
      const file = files.get(path);
      if (command.includes('::ExtractToFile')) {
        events.push(['extract']);
        assert.match(command, /\$zip\.GetEntry\(\$name\)/);
        assert.match(command, /ExtractToFile\(\$entry, \[IO\.Path\]::Combine\(\$env:SAIRN_RELEASE_BIN, \$name\), \$false\)/);
        assert.equal(file.hash, runtimeHash);
        for (const name of runtimeFiles) files.set(win32.join(env.SAIRN_RELEASE_BIN, name), { hash: runtimeHash });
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
          files.set(desktopApp, { hash: appHash });
          files.set(win32.join(desktopDir, 'uninstall.exe'), { hash: uninstallerHash });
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
  return { ctx, pin, jcodeTarget, jcodeUrl, jcodeGithubUrl, runtimeName, desktopName, files, events, downloads, faults, desktopApp, output };
}

function cliUpdate(testContext, enabled = true) {
  const previous = process.env.SAIRN_CLI_UPDATE;
  process.env.SAIRN_CLI_UPDATE = enabled ? '1' : '0';
  testContext.after(() => {
    if (previous === undefined) delete process.env.SAIRN_CLI_UPDATE;
    else process.env.SAIRN_CLI_UPDATE = previous;
  });
}

test('CLI sees actual in-flight bytes once per change and 100 only after verification', async testContext => {
  cliUpdate(testContext);
  const { ctx, pin, runtimeName, output } = fixture();
  const root = fs.mkdtempSync(join(tmpdir(), 'sairn-progress-'));
  testContext.after(() => fs.rmSync(root, { recursive: true }));
  const archive = join(root, runtimeName);
  const destination = win32.join(ctx.stage, 'release', runtimeName);
  const { statSync } = fs;
  testContext.mock.method(fs, 'statSync', (file, options) => statSync(file === destination ? archive : file, options));
  const runtime = 'SAIRN_UPDATE download=Runtime source=R2 progress=';
  const { runDownload, hash } = ctx;
  ctx.runDownload = async (file, args, options) => {
    if (args.at(-1) === primaryBase + runtimeName) {
      fs.writeFileSync(archive, Buffer.alloc(Math.ceil(runtimeSize / 4)));
      await delay(500);
      assert.deepEqual(output, [`${runtime}0\n`, `${runtime}25\n`]);
      fs.truncateSync(archive, runtimeSize);
      await delay(300);
      assert.equal(output.at(-1), `${runtime}99\n`);
    }
    return runDownload(file, args, options);
  };
  ctx.hash = file => {
    if (file === destination) assert.equal(output.at(-1), `${runtime}99\n`);
    return hash(file);
  };
  await stageRelease(ctx, releasePlan(ctx, pin));
  assert.deepEqual(output, [
    `${runtime}0\n`, `${runtime}25\n`, `${runtime}99\n`, `${runtime}100\n`,
    'SAIRN_UPDATE download=Desktop source=R2 progress=0\n', 'SAIRN_UPDATE download=Desktop source=R2 progress=100\n',
    'SAIRN_UPDATE download=Jcode source=R2 progress=0\n', 'SAIRN_UPDATE download=Jcode source=R2 progress=100\n',
  ]);
});

for (const terminal of [true, false]) {
  test(`direct downloads render ${terminal ? 'a live terminal bar' : 'coarse piped lines'} on stderr`, async testContext => {
    cliUpdate(testContext, false);
    const { ctx, pin, faults, files, runtimeName, output } = fixture();
    ctx.stderr.isTTY = terminal;
    localFiles(testContext, files);
    testContext.mock.timers.enable({ apis: ['setInterval'] });
    faults.responses[primaryBase + runtimeName] = { status: 28, transfer(destination) {
      for (const percent of [25, 26]) {
        files.set(destination, { size: Math.ceil(runtimeSize * percent / 100) });
        testContext.mock.timers.tick(1000);
      }
    } };
    await stageRelease(ctx, releasePlan(ctx, pin));
    assert.deepEqual(output.filter(line => line.includes('Runtime')), terminal ? [
      '\rRuntime [R2] [--------------------]   0%',
      '\rRuntime [R2] [#####---------------]  25%',
      '\rRuntime [R2] [#####---------------]  26%',
      '\rRuntime [R2] [#####---------------] failed\n',
      '\rRuntime [GitHub] [--------------------]   0%',
      '\rRuntime [GitHub] [####################] 100%\n',
    ] : ['Runtime [R2] 0%\n', 'Runtime [R2] 25%\n', 'Runtime [R2] failed\n', 'Runtime [GitHub] 0%\n', 'Runtime [GitHub] 100%\n']);
    assert.doesNotMatch(output.join(''), /SAIRN_UPDATE|https?:|\\/);
  });
}

test('pinnedRelease builds every URL from the pin bases', () => {
  const { ctx, pin, runtimeName } = fixture();
  const release = pinnedRelease(ctx, pin);
  assert.deepEqual([release.version, release.tag, release.notes], [version, tag, `https://github.com/agentofreef/sairn-skill/releases/tag/${tag}`]);
  assert.deepEqual(release.plan().assets[0].urls, [primaryBase + runtimeName, githubBase + runtimeName]);
});

for (const [reason, response] of [['a bad digest', { hash: 'f'.repeat(64) }], ['a partial file', { status: 28, partial: true }]]) {
  test(`GitHub stays at zero waiting for data after R2 leaves ${reason}`, async testContext => {
    cliUpdate(testContext);
    const { ctx, pin, faults, events, files, runtimeName, output } = fixture();
    localFiles(testContext, files);
    testContext.mock.timers.enable({ apis: ['setInterval'] });
    faults.responses[primaryBase + runtimeName] = response;
    faults.responses[githubBase + runtimeName] = { transfer(destination) {
      testContext.mock.timers.tick(2000);
      assert.equal(output.at(-1), 'SAIRN_UPDATE download=Runtime source=GitHub progress=0\n');
      assert(!files.has(destination));
      files.set(destination, { size: Math.ceil(runtimeSize / 3) });
      testContext.mock.timers.tick(1000);
    } };
    await stageRelease(ctx, releasePlan(ctx, pin));
    assert.deepEqual(output.filter(line => line.includes('Runtime')), [
      'SAIRN_UPDATE download=Runtime source=R2 progress=0\n',
      'SAIRN_UPDATE download=Runtime source=R2 progress=failed\n',
      'SAIRN_UPDATE download=Runtime source=GitHub progress=0\n',
      'SAIRN_UPDATE download=Runtime source=GitHub progress=33\n',
      'SAIRN_UPDATE download=Runtime source=GitHub progress=100\n',
    ]);
    assert.deepEqual(events.filter(([kind, url]) => kind === 'download' && url.endsWith(runtimeName)).map(([, url]) => url),
      [primaryBase + runtimeName, githubBase + runtimeName]);
    assert.equal(files.get(win32.join(ctx.stage, 'release', runtimeName)).hash, runtimeHash);
  });
}

test('falls back when the primary is unreachable', async testContext => {
  const { ctx, pin, faults, events, desktopName, files } = fixture();
  localFiles(testContext, files);
  faults.responses[primaryBase + desktopName] = { status: 7 };
  await stageRelease(ctx, releasePlan(ctx, pin));
  assert.deepEqual(events.filter(([kind, url]) => kind === 'download' && url.endsWith(desktopName)).map(([, url]) => url),
    [primaryBase + desktopName, githubBase + desktopName]);
});

test('a curl process deadline restarts the transfer from GitHub, not other launch failures', async testContext => {
  cliUpdate(testContext);
  const { ctx, pin, files, runtimeName, output, downloads } = fixture();
  localFiles(testContext, files);
  const { runDownload } = ctx;
  let code = 'ETIMEDOUT';
  ctx.runDownload = async (file, args, options) => {
    if (args.at(-1) === primaryBase + runtimeName) {
      throw Object.assign(new Error('private detail'), { processError: true, code });
    }
    return runDownload(file, args, options);
  };
  await stageRelease(ctx, releasePlan(ctx, pin));
  assert.deepEqual(output.slice(1, 4), [
    'SAIRN_UPDATE download=Runtime source=R2 progress=failed\n',
    'SAIRN_UPDATE download=Runtime source=GitHub progress=0\n',
    'SAIRN_UPDATE download=Runtime source=GitHub progress=100\n',
  ]);
  code = 'ENOENT';
  ctx.stage = win32.join(ctx.stage, 'next');
  await assert.rejects(stageRelease(ctx, releasePlan(ctx, pin)), { code });
  assert.equal(downloads.length, 3);
});

test('losing the progress pipe does not interrupt staging', async () => {
  const { ctx, pin, downloads } = fixture();
  ctx.stderr = new Writable({ write(chunk, encoding, done) {
    setImmediate(() => done(Object.assign(new Error('pipe closed'), { code: 'EPIPE' })));
  } });
  const closed = new Promise(resolve => ctx.stderr.once('close', resolve));
  const candidate = await stageRelease(ctx, releasePlan(ctx, pin));
  await closed;
  assert.equal(candidate.version, version);
  assert.equal(downloads.length, 3);
});

test('a locked failed transfer stops safely before GitHub can inherit the file', async testContext => {
  cliUpdate(testContext);
  const { ctx, pin, faults, downloads, runtimeName, output } = fixture();
  faults.responses[primaryBase + runtimeName] = { status: 28, partial: true };
  testContext.mock.method(fs, 'rmSync', file => { throw new Error(`Access denied: ${file}`); });
  await assert.rejects(stageRelease(ctx, releasePlan(ctx, pin)), { message: 'Could not remove the failed Runtime download.' });
  assert.equal(downloads.length, 1);
  assert.equal(output.at(-1), 'SAIRN_UPDATE download=Runtime source=R2 progress=failed\n');
});

test('a stalled download is retried, and a slow one that still moves is not cut off', async () => {
  const { ctx, pin, downloads } = fixture();
  await stageRelease(ctx, releasePlan(ctx, pin));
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

test("downloads use the proxy from the person's shell", async testContext => {
  const saved = process.env.HTTPS_PROXY;
  process.env.HTTPS_PROXY = 'http://proxy.example:8080';
  testContext.after(() => { if (saved === undefined) delete process.env.HTTPS_PROXY; else process.env.HTTPS_PROXY = saved; });
  const { ctx, pin, downloads } = fixture();
  await stageRelease(ctx, releasePlan(ctx, pin));
  assert.equal(downloads.length, 3);
  for (const { env } of downloads) assert.equal(env?.HTTPS_PROXY, 'http://proxy.example:8080');
});

test('rejects when no location serves the pinned bytes', async testContext => {
  cliUpdate(testContext, false);
  const { ctx, pin, faults, runtimeName, files } = fixture();
  localFiles(testContext, files);
  faults.responses[primaryBase + runtimeName] = { status: 7 };
  faults.responses[githubBase + runtimeName] = { hash: 'f'.repeat(64) };
  await assert.rejects(stageRelease(ctx, releasePlan(ctx, pin)), error => {
    assert.match(error.message, /Could not download sairn-runtime-windows-arm64\.zip from any release location/);
    assert(error.message.includes(primaryBase + runtimeName) && error.message.includes(githubBase + runtimeName));
    return true;
  });
});

test('any target in the pin can be set up, and a missing one is refused', () => {
  const { ctx, pin } = fixture('arm64');
  assert.equal(releasePlan(ctx, pin).tag, tag);
  const x64 = fixture('x64');
  assert.throws(() => releasePlan({ ...x64.ctx, arch: 'arm64' }, x64.pin), /No Windows arm64 package/);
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

test('stages upstream Jcode separately from the signed Runtime and NSIS stub', async () => {
  for (const arch of ['arm64', 'x64']) {
    const { ctx, pin, events, files, jcodeUrl, runtimeName, desktopName } = fixture(arch);
    const plan = releasePlan(ctx, pin);
    assert.equal(plan.tag, tag);
    await assert.rejects(stageRelease(ctx, { ...plan }), /validated release plan/);
    await assert.rejects(stageRelease({ ...ctx, arch: 'x86' }, plan), /architecture/);
    const candidate = await stageRelease(ctx, plan);
    assert.deepEqual(Object.keys(candidate).sort(), ['bin', 'desktopInstaller', 'desktopPins', 'jcodeSha256', 'jcodeTag', 'jcodeVersion', 'releaseTag', 'version']);
    assert.equal(candidate.releaseTag, tag);
    assert.equal(candidate.version, version);
    assert.equal(candidate.jcodeVersion, jcodeVersionOutput);
    assert.equal(candidate.jcodeTag, jcodeTag);
    assert.equal(candidate.jcodeSha256, jcodeHash);
    assert.deepEqual(events.filter(([kind]) => kind === 'download').map(([, url]) => url),
      [primaryBase + runtimeName, primaryBase + desktopName, jcodeUrl]);
    assert.equal(candidate.desktopPins.NoticeSha256, noticeHash);
    assert.deepEqual([...files.keys()].filter(file => win32.dirname(file) === candidate.bin).map(file => win32.basename(file)).sort(), [...binFiles].sort());
  }
});

test('staging runs no signature, attachment or zone check and still verifies every hash', async () => {
  for (const arch of ['arm64', 'x64']) {
    const { ctx, pin, desktopApp, files, runtimeName, desktopName } = fixture(arch);
    const commands = [];
    const hashed = [];
    const { ps, hash } = ctx;
    ctx.ps = (command, ...rest) => { commands.push(command); return ps(command, ...rest); };
    ctx.hash = file => { hashed.push(file); return hash(file); };
    const candidate = await stageRelease(ctx, releasePlan(ctx, pin));
    assert.equal(installDesktop(ctx, candidate), desktopApp);
    assert(!commands.some(command => /Get-AuthenticodeSignature|Zone\.Identifier|IAttachmentExecute|CheckPolicy/.test(command)));
    for (const file of [win32.join(ctx.stage, 'release', runtimeName), win32.join(ctx.stage, 'release', desktopName), win32.join(candidate.bin, 'jcode.exe')]) {
      assert(hashed.includes(file), `${file} was not hash-checked`);
    }
    const receipt = JSON.parse(JSON.stringify(candidate.desktopPins));
    assert.deepEqual(receipt, { UninstallKey: 'SAIRN', AppSha256: appHash, UninstallerSha256: uninstallerHash, NoticeSha256: noticeHash });
    assert(verifyInstalledDesktop(ctx, receipt, version));
    for (const name of ['sairn-desktop.exe', 'uninstall.exe', 'licenses\\OFL-KaTeX.txt']) {
      const file = files.get(win32.join(ctx.desktopDir, name));
      const original = file.hash;
      file.hash = runtimeHash;
      assert.throws(() => verifyInstalledDesktop(ctx, receipt, version), /SHA-256 mismatch/);
      file.hash = original;
    }
  }
});

const installedJcode = 'C:\\Users\\Fixture User\\AppData\\Local\\Programs\\SAIRN\\bin\\jcode.exe';

// Local files as fs sees them; `statError` or `readError` make that call fail (a read leaves a partial copy).
function localFiles(t, files) {
  const failure = (code, file) => Object.assign(new Error(`${code}: ${file}`), { code });
  t.mock.method(fs, 'statSync', file => {
    const entry = files.get(file);
    if (!entry) throw failure('ENOENT', file);
    if (entry.statError) throw failure(entry.statError, file);
    return entry;
  });
  t.mock.method(fs, 'copyFileSync', (from, to) => {
    assert(!files.has(to), 'copy must not overwrite');
    if (files.get(from).readError) {
      files.set(to, { hash: 'partial' });
      throw failure(files.get(from).readError, from);
    }
    files.set(to, { ...files.get(from) });
  });
  t.mock.method(fs, 'rmSync', file => files.delete(file));
}

test('reuses an installed Jcode of any build that runs, before the jcode on PATH', async testContext => {
  cliUpdate(testContext);
  const { ctx, pin, files, events, output } = fixture();
  const onPath = 'C:\\Tools\\jcode.exe';
  files.set(installedJcode, { hash: 'c'.repeat(64), size: jcodeSize, versionOutput: 'jcode v1.6.0 (self-updated)' });
  files.set(onPath, { hash: jcodeHash, size: jcodeSize });
  localFiles(testContext, files);
  const candidate = await stageRelease(ctx, releasePlan(ctx, pin), { jcode: [installedJcode, onPath] });
  assert(!events.some(([kind, url]) => kind === 'download' && url.includes('/jcode/')));
  assert.deepEqual(output.map(line => line.split(' ')[1]), ['download=Runtime', 'download=Runtime', 'download=Desktop', 'download=Desktop']);
  assert.equal(files.get(win32.join(candidate.bin, 'jcode.exe')).hash, 'c'.repeat(64));
  assert.deepEqual([candidate.jcodeVersion, candidate.jcodeTag, candidate.jcodeSha256], ['jcode v1.6.0 (self-updated)', 'v1.6.0', 'c'.repeat(64)]);
});

test('copies the jcode on PATH when the installed one is missing or does not run', async testContext => {
  for (const installed of [null, { hash: 'd'.repeat(64), size: jcodeSize, exit: 1 }]) {
    const { ctx, pin, files, events } = fixture();
    const onPath = 'C:\\Tools\\jcode.exe';
    if (installed) files.set(installedJcode, installed);
    files.set(onPath, { hash: 'e'.repeat(64), size: jcodeSize, versionOutput: 'jcode v1.7.0' });
    localFiles(testContext, files);
    const candidate = await stageRelease(ctx, releasePlan(ctx, pin), { jcode: [installedJcode, onPath] });
    assert(!events.some(([kind, url]) => kind === 'download' && url.includes('/jcode/')));
    assert.equal(files.get(win32.join(candidate.bin, 'jcode.exe')).hash, 'e'.repeat(64));
    assert.deepEqual([candidate.jcodeVersion, candidate.jcodeTag], ['jcode v1.7.0', 'v1.7.0']);
    testContext.mock.restoreAll();
  }
});

test('a local Jcode that cannot be read is skipped, and the pinned Jcode is downloaded', async testContext => {
  for (const failure of ['statError', 'readError']) {
    const { ctx, pin, files, events, jcodeUrl } = fixture();
    const onPath = 'C:\\Tools\\jcode.exe';
    files.set(onPath, { hash: jcodeHash, size: jcodeSize, [failure]: 'EPERM' });
    localFiles(testContext, files);
    const candidate = await stageRelease(ctx, releasePlan(ctx, pin), { jcode: [onPath] });
    assert.deepEqual(events.filter(([kind, url]) => kind === 'download' && url.includes('/jcode/')).map(([, url]) => url), [jcodeUrl]);
    assert.equal(files.get(win32.join(candidate.bin, 'jcode.exe')).hash, jcodeHash);
    testContext.mock.restoreAll();
  }
});

test('downloads the pinned Jcode when no local one runs', async testContext => {
  for (const installed of [null, { hash: 'c'.repeat(64), size: 256 * 1024 * 1024 + 1 }, { hash: 'c'.repeat(64), size: jcodeSize, exit: 1 },
    { hash: 'c'.repeat(64), size: jcodeSize, versionOutput: 'jcode v1.4.0-sairn.1' }]) {
    const { ctx, pin, files, events, jcodeUrl } = fixture();
    if (installed) files.set(installedJcode, installed);
    localFiles(testContext, files);
    const candidate = await stageRelease(ctx, releasePlan(ctx, pin), { jcode: [installedJcode] });
    assert.deepEqual(events.filter(([kind, url]) => kind === 'download' && url.includes('/jcode/')).map(([, url]) => url), [jcodeUrl]);
    assert.equal(files.get(win32.join(candidate.bin, 'jcode.exe')).hash, jcodeHash);
    assert.deepEqual([candidate.jcodeVersion, candidate.jcodeTag, candidate.jcodeSha256], [jcodeVersionOutput, jcodeTag, jcodeHash]);
    testContext.mock.restoreAll();
  }
});

test('downloads Jcode from the SAIRN release site first and falls back to its GitHub release', async testContext => {
  const { ctx, pin, faults, events, files, jcodeUrl, jcodeGithubUrl } = fixture();
  localFiles(testContext, files);
  faults.responses[jcodeUrl] = { status: 22 };
  await stageRelease(ctx, releasePlan(ctx, pin));
  assert.deepEqual(events.filter(([kind, url]) => kind === 'download' && url.includes('/jcode/')).map(([, url]) => url),
    [jcodeUrl, jcodeGithubUrl]);
});

test('downloads the pinned Jcode once when none is available', async () => {
  const { ctx, pin, events } = fixture();
  const candidate = await stageRelease(ctx, releasePlan(ctx, pin));
  assert.deepEqual(events.filter(([kind, url]) => kind === 'download' && url.includes('/jcode/')).map(([, url]) => url),
    ['https://social.foundry-router.online/release/jcode/v1.5.0/jcode-windows-aarch64.exe']);
  assert.equal(candidate.jcodeVersion, jcodeVersionOutput);
  const legacy = fixture();
  legacy.faults.jcodeVersion = 'jcode v1.4.0-sairn.1';
  await assert.rejects(stageRelease(legacy.ctx, releasePlan(legacy.ctx, legacy.pin)), /did not report a stable version/);
});

test('rejects downloads that do not match the pinned size and SHA-256', async testContext => {
  cliUpdate(testContext);
  for (const [assigned, detail] of [
    [{ invalidDownload: 'sairn-runtime-windows-arm64.zip' }, /SHA-256 mismatch/],
    [{ invalidDownload: 'jcode-windows-aarch64.exe' }, /SHA-256 mismatch/],
    [{ badJcodeSize: true }, /size mismatch/],
  ]) {
    const { ctx, pin, faults, events, files, output } = fixture('arm64');
    localFiles(testContext, files);
    Object.assign(faults, assigned);
    await assert.rejects(stageRelease(ctx, releasePlan(ctx, pin)), error => {
      assert.match(error.message, detail);
      assert.doesNotMatch(error.message, /https?:|\\/);
      return true;
    });
    assert.deepEqual(output.slice(-4).map(line => line.split('progress=')[1]), ['0\n', 'failed\n', '0\n', 'failed\n']);
    if (assigned.invalidDownload === 'sairn-runtime-windows-arm64.zip') assert(!events.some(([kind]) => kind === 'extract'));
    assert(!events.some(([kind]) => kind === 'install'));
    testContext.mock.restoreAll();
  }
});

test('Desktop will not install over an existing or partial receipt', async () => {
  const { ctx, pin, events, faults, files } = fixture();
  const candidate = await stageRelease(ctx, releasePlan(ctx, pin));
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
  assert(!events.some(([kind]) => kind === 'install'));
});

test('Desktop runs NSIS only once and returns the verified application, not a launched GUI', async () => {
  const { ctx, pin, desktopApp, events, faults } = fixture();
  const candidate = await stageRelease(ctx, releasePlan(ctx, pin));
  assert.equal(installDesktop(ctx, candidate), desktopApp);
  assert.equal(verifyInstalledDesktop(ctx, candidate.desktopPins, version), true);
  assert.throws(() => installDesktop(ctx, candidate), /already exists/);
  assert.deepEqual(events.filter(([kind]) => kind === 'install'), [['install', candidate.desktopInstaller]]);
  faults.productVersion = `${version} `;
  assert.throws(() => verifyInstalledDesktop(ctx, candidate.desktopPins, version), /product version/);
});

test('a verified Desktop requires its bundled license notice to match the pin', async () => {
  const { ctx, pin, files } = fixture();
  const candidate = await stageRelease(ctx, releasePlan(ctx, pin));
  installDesktop(ctx, candidate);
  const notice = win32.join(ctx.desktopDir, 'licenses', 'OFL-KaTeX.txt');
  files.get(notice).hash = appHash;
  assert.throws(() => verifyInstalledDesktop(ctx, candidate.desktopPins, version), /SHA-256 mismatch: OFL-KaTeX\.txt/);
  files.delete(notice);
  assert.throws(() => verifyInstalledDesktop(ctx, candidate.desktopPins, version), /Missing fixture path .*OFL-KaTeX\.txt/);
});

test('a successful installer process without a verified receipt is a failure', async () => {
  const { ctx, pin, faults } = fixture();
  faults.noDesktop = true;
  const candidate = await stageRelease(ctx, releasePlan(ctx, pin));
  assert.throws(() => installDesktop(ctx, candidate), /did not produce a verified installation/);
});

test('signed update still requires an empty Desktop path and runs the scoped silent route', async () => {
  const { ctx, pin, faults, files } = fixture();
  faults.update = true;
  const candidate = await stageRelease(ctx, releasePlan(ctx, pin));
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
  test(`classifies NSIS ${label} without inferring a launch outcome`, async () => {
    const { ctx, pin, faults } = fixture();
    const candidate = await stageRelease(ctx, releasePlan(ctx, pin));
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
