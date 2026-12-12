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

test('rejects the wrong PE architecture and out-of-bounds headers', t => {
  const stage = mkdtempSync(join(tmpdir(), 'sairn-pe-'));
  t.after(() => rmSync(stage, { recursive: true }));
  const file = join(stage, 'fixture.exe');
  const image = Buffer.alloc(70);
  image.writeUInt16LE(0x5a4d, 0);
  image.writeUInt32LE(64, 60);
  image.writeUInt32LE(0x4550, 64);
  image.writeUInt16LE(0xaa64, 68);
  writeFileSync(file, image);
  assert.doesNotThrow(() => assertNative(file, 'arm64'));
  assert.throws(() => assertNative(file, 'x64'), /native Windows x64/);
  image.writeUInt32LE(0x7fffffff, 60);
  writeFileSync(file, image);
  assert.throws(() => assertNative(file, 'arm64'), /native Windows arm64/);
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
  const release = { stageRelease() { throw new Error('SHA-256 mismatch: jcode.exe'); } };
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
  assert.equal(calls[1].options, undefined);
  for (const call of calls) for (const [name, value] of Object.entries(variables)) {
    assert.ok(!call.command.includes(value));
    assert.ok(!Object.hasOwn(call.params, name));
  }
});

// The fake PowerShell reports this process as started at '555' and other processes from `running`.
function lockFixture(t, running = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'sairn-lock-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const ctx = { ps: (_, env) => (env.SAIRN_LOCK_PID === String(process.pid) ? '555' : running[env.SAIRN_LOCK_PID] ?? '') };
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
