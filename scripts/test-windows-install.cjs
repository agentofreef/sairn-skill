'use strict';

const assert = require('node:assert/strict');
const childProcess = require('node:child_process');
const { createHash } = require('node:crypto');
const { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } = require('node:fs');
const { tmpdir } = require('node:os');
const { join } = require('node:path');
const { test } = require('node:test');
const { runInNewContext } = require('node:vm');
const { assertLocalPath, assertNative, hash } = require('../skills/sairn-init/scripts/windows-host.cjs');
const { retireCli } = require('../skills/sairn-init/scripts/windows-update.cjs');
const { acquireLock, install, releaseLock, startProgram } = require('../skills/sairn-init/scripts/install-windows.cjs');

test('rejects ambiguous paths and accepts a drive-qualified profile', () => {
  assert.doesNotThrow(() => assertLocalPath('C:\\Users\\SAIRN QA\\AppData\\Local'));
  for (const path of ['C:relative', '\\\\server\\share', 'C:\\a\\..\\b', 'C:\\a\\NUL.txt', 'C:\\a:stream', 'C:\\a\\space ']) {
    assert.throws(() => assertLocalPath(path), /unambiguous local Windows path/);
  }
});

function arm64Image() {
  const image = Buffer.alloc(70);
  image.writeUInt16LE(0x5a4d, 0);
  image.writeUInt32LE(64, 60);
  image.writeUInt32LE(0x4550, 64);
  image.writeUInt16LE(0xaa64, 68);
  return image;
}

test('rejects the wrong PE architecture and out-of-bounds headers', testContext => {
  const stage = mkdtempSync(join(tmpdir(), 'sairn-pe-'));
  testContext.after(() => rmSync(stage, { recursive: true }));
  const file = join(stage, 'fixture.exe');
  const image = arm64Image();
  writeFileSync(file, image);
  assert.doesNotThrow(() => assertNative(file, 'arm64'));
  assert.throws(() => assertNative(file, 'x64'), /native Windows x64/);
  image.writeUInt32LE(0x7fffffff, 60);
  writeFileSync(file, image);
  assert.throws(() => assertNative(file, 'arm64'), /native Windows arm64/);
});

function hostFixture(execFile) {
  const image = arm64Image();
  const systemDir = 'C:\\Windows\\System32';
  const profile = 'C:\\Users\\Fixture';
  const localAppData = `${profile}\\AppData\\Local`;
  const calls = [], messages = [];
  const fixture = {
    calls, messages,
    reply: { status: 0, stdout: JSON.stringify({ nativeMachine: 0xaa64, systemDir, profile, localAppData }) },
  };
  const dependencies = {
    'node:child_process': { execFile, spawnSync(file, args, options) {
      calls.push({ file, args, options });
      return fixture.reply;
    } },
    'node:fs': {
      realpathSync: { native: file => file }, openSync: () => image, closeSync() {},
      fstatSync: handle => ({ size: handle.length }),
      readSync: (handle, target, offset, length, position) => handle.copy(target, offset, position, position + length),
    },
  };
  const sandbox = {
    Buffer, module: {}, require: name => dependencies[name] ?? require(name), console: { error: text => messages.push(text) },
    process: { platform: 'win32', arch: 'arm64', env: { LOCALAPPDATA: localAppData }, execPath: 'C:\\node.exe',
      report: { getReport: () => ({ sharedObjects: [`${systemDir}\\ntdll.dll`] }) } },
  };
  runInNewContext(readFileSync(require.resolve('../skills/sairn-init/scripts/windows-host.cjs'), 'utf8'), sandbox);
  return Object.assign(fixture, { host: sandbox.module.exports.host });
}

test('download processes stay bounded and distinguish curl exits from timeouts without leaking child output', async () => {
  const file = 'C:\\Windows\\System32\\curl.exe';
  const args = ['-q', '--', 'https://example.invalid/private'];
  const options = { cwd: 'C:\\Windows\\System32', env: { HTTPS_PROXY: 'private' }, timeout: 5460_000 };
  let finish;
  const ctx = hostFixture((command, argv, settings, done) => {
    assert.equal(command, file);
    assert.deepEqual(argv, args);
    assert.deepEqual({ ...settings }, { ...options, windowsHide: true, maxBuffer: 16 * 1024 * 1024 });
    finish = done;
    return {};
  }).host();
  const success = ctx.runDownload(file, args, options);
  finish(null, '123\r\n', 'private');
  assert.deepEqual({ ...await success }, { status: 0, stdout: '123' });
  const retry = ctx.runDownload(file, args, options);
  finish({ code: 28 }, '', 'private');
  assert.equal((await retry).status, 28);
  for (const [failure, code] of [[{ killed: true, code: null }, 'ETIMEDOUT'], [{ code: 'ENOENT' }, 'ENOENT']]) {
    const failed = ctx.runDownload(file, args, options);
    finish({ ...failure, message: 'private' }, '', 'private');
    await assert.rejects(failed, { processError: true, code, message: `Could not run curl.exe (${code}).` });
  }
});

test('PowerShell startup has its own bounded budget and a safe diagnostic even on the initial probe', () => {
  const fixture = hostFixture();
  fixture.reply = { status: null, error: { code: 'ETIMEDOUT', message: 'sensitive arguments' }, stderr: 'private path' };
  assert.throws(fixture.host, { processError: true, code: 'ETIMEDOUT', message: 'Could not run powershell.exe (ETIMEDOUT).' });
  assert.equal(fixture.calls.length, 1);
  assert.equal(fixture.calls[0].options.timeout, 60_000);
  assert.deepEqual(fixture.messages, ['SAIRN_POWERSHELL operation=host-probe result=timeout timeout_seconds=60']);
});

test('a managed policy refusal retains the installer message without the PowerShell trace', () => {
  const fixture = hostFixture();
  const refusal = 'Managed Windows policy restricts setup; use your approved deployment route.';
  fixture.reply = { status: 1, stderr: `${refusal}\r\nAt C:\\private\\file:1\r\n+ throw 'fixture-secret'` };
  assert.throws(fixture.host, { message: `powershell.exe exited 1: ${refusal}` });
  assert.deepEqual(fixture.messages, ['SAIRN_POWERSHELL operation=host-probe result=failed timeout_seconds=60']);
});

test('PowerShell budgets and diagnostics come only from the operation, not arguments, environment or child output', () => {
  const fixture = hostFixture();
  const ctx = fixture.host();
  const script = 'Write-Error $env:SECRET';
  const params = { SECRET: 'fixture-secret' };
  fixture.reply = { status: 1, stderr: 'C:\\private\\file\nWrite-Error $env:SECRET\nfixture-secret' };
  for (const [operation, seconds] of [['read-path', 60], ['stop-daemon', 90], ['extract-runtime', 300], ['install-desktop', 300]]) {
    assert.throws(() => ctx.ps(script, params, { operation }), { message: 'powershell.exe exited 1.' });
    assert.equal(fixture.calls.at(-1).options.timeout, seconds * 1000);
    assert.equal(fixture.messages.at(-1), `SAIRN_POWERSHELL operation=${operation} result=failed timeout_seconds=${seconds}`);
  }
  assert.throws(() => ctx.ps(script, params, { operation: 'not-allowed\nfixture-secret' }), /Unsupported PowerShell operation/);
  assert.equal(fixture.calls.length, 5);
  assert.equal(fixture.messages.length, 4);
  ctx.run('C:\\sairn.exe', ['version'], { allowFailure: true });
  assert.equal(fixture.calls.at(-1).options.timeout, 15_000);
});

test('hashes a complete staged file including its partial final chunk', t => {
  const stage = mkdtempSync(join(tmpdir(), 'sairn-hash-'));
  t.after(() => rmSync(stage, { recursive: true }));
  const file = join(stage, 'fixture');
  const data = Buffer.concat([Buffer.alloc(1024 * 1024, 1), Buffer.from('tail')]);
  writeFileSync(file, data);
  assert.equal(hash(file), createHash('sha256').update(data).digest('hex'));
});

test('detached cleanup retries only the unique retired file, never the live CLI or a directory', testContext => {
  const stage = 'C:\\Users\\Fixture Name\\sairn-install-unique';
  const retiredCli = `${stage}\\previous-for-release\\sairn.exe`;
  const file = `${stage}.old-cli`;
  const env = { SystemRoot: 'C:\\Windows' };
  const systemDir = 'C:\\Windows\\System32';
  const unref = testContext.mock.fn();
  const spawn = testContext.mock.method(childProcess, 'spawn', () => ({ once() {}, unref }));
  retireCli({ stage, retiredCli, env, windows: { systemDir }, ps(command, params) {
    assert.match(command, /\[IO\.File\]::Move/);
    assert.deepEqual(params, { SAIRN_MOVE_FROM: retiredCli, SAIRN_MOVE_TO: file });
  } });
  assert.equal(unref.mock.callCount(), 1);
  const [node, [flag, code, target], options] = spawn.mock.calls[0].arguments;
  assert.deepEqual([node, flag, target], [process.execPath, '-e', file]);
  assert.deepEqual(options, { cwd: systemDir, env, detached: true, windowsHide: true, stdio: 'ignore' });
  for (const [failure, expected] of [['EPERM', 3], ['EBUSY', 3], ['ENOENT', 1], ['EACCES', 120]]) {
    let attempts = 0;
    runInNewContext(code, {
      process: { argv: [node, target] }, setTimeout: retry => retry(),
      require: () => ({ unlink(path, done) {
        assert.equal(path, file);
        attempts++;
        done(attempts < 3 || failure === 'EACCES' ? { code: failure } : null);
      } }),
    });
    assert.equal(attempts, expected);
  }
});

test('release-only stops before prerequisites when no release is usable', async () => {
  const ctx = { arch: 'arm64', runtimeDir: 'C:\\SAIRN', binDir: 'C:\\SAIRN\\bin', checkPath: () => false, ps: () => '{}' };
  const release = { async stageRelease() { throw new Error('SHA-256 mismatch: jcode.exe'); } };
  const build = { ensureRuntimeTools: () => assert.fail('runtime prerequisites must not run') };
  const initial = { runtime: false, desktop: false };

  await assert.rejects(install(ctx, release, build, initial, { rejected: 'No complete suite is published.' }),
    /Windows arm64.*No complete suite is published/);
  await assert.rejects(install(ctx, release, build, initial, { plan: { tag: 'runtime-v1.2.3' } }),
    /Windows arm64 \(runtime-v1\.2\.3\).*SHA-256 mismatch: jcode\.exe/);
});

test('forwards only supported model variables, and only to the Runtime launch', t => {
  const variables = {
    OPENAI_API_KEY: 'fixture-provider-token', OPENAI_BASE_URL: 'https://example.invalid/v1',
    ANTHROPIC_API_KEY: 'fixture-alternate-token', JCODE_MODEL: 'fixture-model', OTHER_SECRET: 'not-for-runtime',
  };
  for (const [name, value] of Object.entries(variables)) {
    const previous = process.env[name];
    t.after(() => { if (previous === undefined) delete process.env[name]; else process.env[name] = previous; });
    process.env[name] = value;
  }
  const calls = [];
  const ctx = { ps(command, params, options) { calls.push({ command, params, options }); return '123'; } };
  assert.equal(startProgram(ctx, 'C:\\SAIRN\\agent-social-runtime.exe', true), 123);
  assert.equal(startProgram(ctx, 'C:\\SAIRN\\sairn-desktop.exe'), 123);
  const { OTHER_SECRET, ...allowed } = variables;
  for (const [name, value] of Object.entries(allowed)) assert.equal(calls[0].options.env[name], value);
  assert.equal(Object.hasOwn(calls[0].options.env, 'OTHER_SECRET'), false);
  assert.equal(calls[1].options.env, undefined);
  assert.deepEqual(calls.map(call => call.options.operation), ['start-daemon', 'start-desktop']);
  for (const call of calls) for (const [name, value] of Object.entries(variables)) {
    assert.ok(!call.command.includes(value));
    assert.ok(!Object.hasOwn(call.params, name));
  }
});

test('both launch modes isolate the PowerShell output pipes before Start-Process and keep a dedicated Daemon console', () => {
  for (const runtime of [true, false]) for (const track of [true, false]) {
    const ctx = { ps(command, params, { operation }) {
      assert.equal(operation, runtime ? 'start-daemon' : 'start-desktop');
      assert.equal(params.SAIRN_TRACK_START, track ? '1' : '0');
      const [beforeLaunch] = command.split('Start-Process');
      assert.match(beforeLaunch, /foreach \(\$device in -11,\s*-12\)/);
      assert.match(beforeLaunch, /GetStdHandle\(\$device\)/);
      assert.match(beforeLaunch, /if \(!.*SetHandleInformation\(\$handle,\s*1,\s*0\)\) \{ throw/);
      assert.match(command, /Start-Process @options/);
      assert.match(command, /ArgumentList='serve'.*WindowStyle='Hidden'/);
      assert.match(command, /PassThru=\$true/);
      assert.match(command, /\$child\.StartTime\.ToFileTimeUtc\(\)/);
      assert.match(command, /\$child\.WaitForExit\(750\)/);
      assert.doesNotMatch(command, /NoNewWindow|RedirectStandard|-Wait\b/);
      return track ? '{"pid":123,"born":"456"}' : '123';
    } };
    const launch = startProgram(ctx, 'C:\\SAIRN\\fixture.exe', runtime, track);
    assert.deepEqual(launch, track ? { pid: 123, born: '456' } : 123);
  }
});

// The fake PowerShell reports this process as started at '555' and other processes from `running`.
function lockFixture(t, running = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'sairn-lock-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const ctx = { ps: (command, env) => (env.SAIRN_LOCK_PID === String(process.pid) ? '555' : running[env.SAIRN_LOCK_PID] ?? 'missing') };
  return { ctx, lock: join(dir, 'sairn-install.lock') };
}
const owner = lock => JSON.parse(readFileSync(lock, 'utf8'));

test('the setup lock records its owner and is removed after a normal run', t => {
  const { ctx, lock } = lockFixture(t);
  acquireLock(ctx, lock);
  assert.deepEqual(owner(lock), { pid: process.pid, born: '555' });
  assert.throws(() => acquireLock({ ...ctx, ps: () => '555' }, lock), /Another SAIRN setup is running/);
  releaseLock(ctx);
  assert.equal(existsSync(lock), false);
});

test('a lock whose owner process is gone, or whose PID now belongs to another process, is replaced', t => {
  for (const running of [{}, { 4242: '777' }]) {
    const { ctx, lock } = lockFixture(t, running);
    writeFileSync(lock, JSON.stringify({ pid: 4242, born: '123' }));
    acquireLock(ctx, lock);
    assert.deepEqual(owner(lock), { pid: process.pid, born: '555' });
  }
});

test('a lock held by a running setup, or without a readable owner, is refused', t => {
  const running = lockFixture(t, { 4242: '123' });
  writeFileSync(running.lock, JSON.stringify({ pid: 4242, born: '123' }));
  assert.throws(() => acquireLock(running.ctx, running.lock), /Another SAIRN setup is running.*No existing state was changed/);
  const unknown = lockFixture(t);
  mkdirSync(unknown.lock);
  assert.throws(() => acquireLock(unknown.ctx, unknown.lock), /without a readable owner/);
});

test('an uncertain process lookup or missing owner birth time cannot clear the setup lock', testContext => {
  for (const [born, observed] of [['123', ''], ['123', 'invalid'], [null, '777']]) {
    const { ctx, lock } = lockFixture(testContext, { 4242: observed });
    const previous = { pid: 4242, born };
    writeFileSync(lock, JSON.stringify(previous));
    assert.throws(() => acquireLock(ctx, lock), /owner/);
    assert.deepEqual(owner(lock), previous);
  }
});

test('a recovery lock written during a slow owner probe is not removed', testContext => {
  const { ctx, lock } = lockFixture(testContext);
  const recovery = { pid: 4242, born: '123', recovery: 'previous-for-release' };
  writeFileSync(lock, JSON.stringify({ pid: 4242, born: '123' }));
  const probe = ctx.ps;
  ctx.ps = (command, params, { operation }) => {
    assert.equal(operation, 'lock-owner');
    if (params.SAIRN_LOCK_PID === '4242') writeFileSync(lock, JSON.stringify(recovery));
    return probe(command, params);
  };
  assert.throws(() => acquireLock(ctx, lock), /lock changed.*Do not retry automatically/);
  assert.deepEqual(owner(lock), recovery);
});

test('two stale-lock contenders cannot both start replacing the suite', testContext => {
  const { ctx, lock } = lockFixture(testContext);
  const files = require('node:fs');
  const remove = files.rmSync;
  writeFileSync(lock, JSON.stringify({ pid: 4242, born: '123' }));
  testContext.mock.method(files, 'rmSync', file => {
    assert.equal(file, lock);
    assert.throws(() => acquireLock({ ps: ctx.ps }, lock), /lock.*reclaim/i);
    remove(file);
  }, { times: 1 });
  acquireLock(ctx, lock);
  assert.deepEqual(owner(lock), { pid: process.pid, born: '555' });
  assert.equal(existsSync(`${lock}.reclaim`), false);
  releaseLock(ctx);
});

test('a concurrent setup winning the lock during startup is reported and left alone', testContext => {
  const { ctx, lock } = lockFixture(testContext);
  const competing = { pid: 4242, born: '123' };
  ctx.ps = () => { writeFileSync(lock, JSON.stringify(competing)); return '555'; };
  assert.throws(() => acquireLock(ctx, lock), /Another SAIRN setup is running/);
  assert.deepEqual(owner(lock), competing);
});

test('a lock that names a backup is refused even when its owner is gone, and is kept', t => {
  const { ctx, lock } = lockFixture(t);
  const recovery = 'C:\\Users\\me\\AppData\\Local\\sairn-install-1\\previous-for-release';
  writeFileSync(lock, JSON.stringify({ pid: 4242, born: '123', recovery }));
  assert.throws(() => acquireLock(ctx, lock), error => {
    assert.match(error.message, /previous suite may need to be restored from/);
    assert.ok(error.message.includes(recovery));
    assert.match(error.message, /Do not retry automatically/);
    return true;
  });
  assert.equal(owner(lock).recovery, recovery);
});
