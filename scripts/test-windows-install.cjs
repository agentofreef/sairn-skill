'use strict';

const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { mkdtempSync, rmSync, writeFileSync } = require('node:fs');
const { tmpdir } = require('node:os');
const { join } = require('node:path');
const { test } = require('node:test');
const { assertLocalPath, assertNative, hash } = require('../skills/sairn-init/scripts/windows-host.cjs');
const { install, receiptFiles, startProgram, verifyReceipt } = require('../skills/sairn-init/scripts/install-windows.cjs');
const { readJcodeManifest } = require('../skills/sairn-init/scripts/windows-release.cjs');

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

test('reuse requires the exact source and all six installed file digests', () => {
  const files = receiptFiles('C:\\SAIRN\\bin', 'C:\\SAIRN Desktop');
  const commit = 'e'.repeat(40);
  const digest = 'a'.repeat(64);
  const checked = [];
  const ctx = {
    arch: 'arm64', plan: { source: { commit, tag: 'source-v1.2.3' } },
    checkPath: file => checked.push(file), hash: () => digest,
  };
  const receipt = {
    schema: 2, arch: 'arm64', sourceCommit: commit, version: '1.2.3', jcodeVersion: 'jcode v1.4.0-sairn.1',
    sha256: Object.fromEntries(Object.keys(files).map(name => [name, digest])),
  };
  verifyReceipt(ctx, receipt, files);
  assert.deepEqual(checked, Object.values(files));
  assert.equal(checked.length, 6);
  assert.throws(() => verifyReceipt(ctx, { ...receipt, arch: 'x64' }, files), /does not match this Skill pin/);
  assert.throws(() => verifyReceipt(ctx, { ...receipt, sourceCommit: 'f'.repeat(40) }, files), /does not match this Skill pin/);
  receipt.sha256['jcode.exe'] = 'b'.repeat(64);
  assert.throws(() => verifyReceipt(ctx, receipt, files), /does not match its receipt: jcode/);
});

test('release-only stops before prerequisites or source builds when no release is usable', async () => {
  const ctx = { arch: 'arm64', runtimeDir: 'C:\\SAIRN', checkPath: () => false };
  const release = { stageRelease() { throw new Error('SHA-256 mismatch: jcode.exe'); } };
  const build = {
    ensureRuntimeTools: () => assert.fail('runtime prerequisites must not run'),
    buildSource: () => assert.fail('source build must not run'),
  };
  const initial = { runtime: false, desktop: false };

  await assert.rejects(install(ctx, release, build, initial, null, { rejected: 'No complete suite is published.' }, true),
    /Windows arm64.*No complete suite is published/);
  await assert.rejects(install(ctx, release, build, initial, null, { plan: { tag: 'runtime-v1.2.3' } }, true),
    /Windows arm64 \(runtime-v1\.2\.3\).*SHA-256 mismatch: jcode\.exe/);
});

test('fresh source fallback accepts no selected release but refuses a mismatched known version', async () => {
  const ctx = {
    arch: 'arm64', runtimeDir: 'C:\\SAIRN', checkPath: () => false, ps: () => '[]',
    plan: { source: { enabled: true, tag: 'source-v1.2.3', commit: 'e'.repeat(40) }, jcode: readJcodeManifest() },
  };
  const initial = { runtime: false, desktop: false };
  const reachedBuild = new Error('Reached the source build fixture.');
  const build = { buildSource() { throw reachedBuild; } };
  const ready = { rejected: 'No complete suite is published.' };

  await assert.rejects(install(ctx, {}, build, initial, null, ready, false), error => error === reachedBuild);
  await assert.rejects(install(ctx, {}, build, initial, null, { ...ready, version: '1.2.4' }, false),
    /Source 1\.2\.3 does not match the selected pinned suite 1\.2\.4/);
});

test('release-only leaves an existing local-source installation untouched', async () => {
  const ctx = { arch: 'x64', runtimeDir: 'C:\\SAIRN', checkPath: () => true };
  const release = { stageRelease: () => assert.fail('must not stage an install over an existing local build') };
  const build = {
    ensureRuntimeTools: () => assert.fail('runtime prerequisites must not run'),
    buildSource: () => assert.fail('source build must not run'),
  };
  await assert.rejects(install(ctx, release, build, { runtime: true, desktop: true }, null,
    { plan: { tag: 'runtime-v1.2.3' } }, true), /local-source installation left unchanged/);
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
