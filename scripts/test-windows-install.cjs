'use strict';

const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { mkdtempSync, rmSync, writeFileSync } = require('node:fs');
const { tmpdir } = require('node:os');
const { join } = require('node:path');
const { test } = require('node:test');
const { assertLocalPath, assertNative, hash } = require('../skills/sairn-init/scripts/windows-host.cjs');
const { receiptFiles, verifyReceipt } = require('../skills/sairn-init/scripts/install-windows.cjs');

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
