'use strict';

const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { mkdtempSync, rmSync, writeFileSync } = require('node:fs');
const { tmpdir } = require('node:os');
const { join } = require('node:path');
const { test } = require('node:test');
const { assertLocalPath, assertNative, hash } = require('../skills/sairn-init/scripts/windows-host.cjs');
const { install, startProgram } = require('../skills/sairn-init/scripts/install-windows.cjs');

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
