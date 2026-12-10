'use strict';

const assert = require('node:assert/strict');
const { test } = require('node:test');
const { skillScope, refreshSkill, probeFreshness, updateStage1 } = require('../skills/sairn-init/scripts/skill-refresh.cjs');
const { parseArgs } = require('../skills/sairn-init/scripts/install-windows.cjs');
const { releaseBases, expectedAssetNames } = require('../skills/sairn-init/scripts/release-pin.cjs');

function pinJson(version) {
  const names = expectedAssetNames('windows-arm64');
  return JSON.stringify({
    schema: 1, version, bases: releaseBases(version), macosTeamId: null,
    targets: { 'windows-arm64': {
      fresh: false,
      runtime: { name: names.runtime, size: 10, sha256: '1'.repeat(64) },
      desktop: { name: names.desktop, size: 10, sha256: '2'.repeat(64), uninstallKey: 'SAIRN',
        appSha256: '3'.repeat(64), uninstallerSha256: '4'.repeat(64), noticeSha256: '5'.repeat(64) },
    } },
  });
}

test('detects project and global scope', () => {
  const scripts = 'C:\\proj\\.agents\\skills\\sairn-init\\scripts';
  assert.deepEqual(skillScope(scripts, file => file === 'C:\\proj\\skills-lock.json', 'C:\\Users\\me'), { flag: '--project', cwd: 'C:\\proj' });
  assert.deepEqual(skillScope(scripts, () => false, 'C:\\Users\\me'), { flag: '--global', cwd: 'C:\\Users\\me' });
});

test('runs the pinned skills CLI without prompting', () => {
  const calls = [];
  const ctx = { env: { Path: 'C:\\Windows' }, run: (file, args, options) => { calls.push({ file, args, options }); return { status: 0, stdout: 'ok', stderr: '' }; } };
  const node = 'C:\\Program Files\\nodejs\\node.exe';
  const result = refreshSkill(ctx, { flag: '--global', cwd: 'C:\\Users\\me' },
    { execPath: node, exists: () => true, env: { HTTPS_PROXY: 'http://127.0.0.1:7890', SECRET: 'x' } });
  assert.equal(result.ok, true);
  assert.equal(calls[0].file, node);
  assert.deepEqual(calls[0].args, ['C:\\Program Files\\nodejs\\node_modules\\npm\\bin\\npx-cli.js', '--yes',
    'skills@1.10.1', 'update', 'sairn', 'sairn-init', '--global', '-y']);
  assert.equal(calls[0].options.cwd, 'C:\\Users\\me');
  assert.equal(calls[0].options.env.HTTPS_PROXY, 'http://127.0.0.1:7890');
  assert.equal(calls[0].options.env.SECRET, undefined);
  assert.deepEqual(refreshSkill(ctx, { flag: '--global', cwd: 'C:\\' }, { execPath: node, exists: () => false, env: {} }),
    { ok: false, detail: 'npm npx-cli.js not found' });
});

test('treats an older remote pin as confirmed and a newer one as stale', () => {
  const served = version => () => ({ status: 0, stdout: pinJson(version) });
  assert.deepEqual(probeFreshness({}, '0.2.52', { fetch: served('0.2.51') }), { state: 'confirmed', remoteVersion: '0.2.51' });
  assert.deepEqual(probeFreshness({}, '0.2.52', { fetch: served('0.2.52') }), { state: 'confirmed', remoteVersion: '0.2.52' });
  assert.deepEqual(probeFreshness({}, '0.2.52', { fetch: served('0.2.53') }), { state: 'stale', remoteVersion: '0.2.53' });
  assert.deepEqual(probeFreshness({}, '0.2.9', { fetch: served('0.2.10') }), { state: 'stale', remoteVersion: '0.2.10' });
});

test('an unreachable or malformed remote pin is unconfirmed', () => {
  for (const response of [{ status: 6, stdout: '' }, { status: 0, stdout: '<html>' }, { status: 0, stdout: '{"schema":1}' }]) {
    assert.deepEqual(probeFreshness({}, '0.2.52', { fetch: () => response }), { state: 'unconfirmed', remoteVersion: null });
  }
});

test('a successful but ineffective refresh is reported, not installed', () => {
  const stage = updateStage1({}, {
    scriptDir: 'C:\\Users\\me\\.agents\\skills\\sairn-init\\scripts',
    refresh: () => ({ ok: true, detail: 'All global skills are up to date' }),
    localPin: () => ({ version: '0.2.52' }),
    probe: () => ({ state: 'stale', remoteVersion: '0.2.53' }),
  });
  assert.equal(stage.reexec, undefined);
  assert.equal(stage.report.Status, 'skill-refresh-failed');
  assert.equal(stage.report.LocalPinVersion, '0.2.52');
  assert.equal(stage.report.RemoteVersion, '0.2.53');
  assert.match(stage.report.Command, /^npx\.cmd skills update sairn sairn-init --(global|project) -y$/);
});

test('a confirmed or unconfirmed check re-runs the updater once', () => {
  for (const state of ['confirmed', 'unconfirmed']) {
    const stage = updateStage1({}, { scriptDir: 'C:\\s', refresh: () => ({ ok: false, detail: '' }), localPin: () => ({ version: '0.2.52' }), probe: () => ({ state, remoteVersion: null }) });
    assert.deepEqual(stage, { reexec: state });
  }
});

test('the re-run never refreshes again', () => {
  assert.deepEqual(parseArgs(['--update']), { mode: 'update', stage: 1 });
  assert.deepEqual(parseArgs(['--update', '--skill-check=confirmed']), { mode: 'update', stage: 2, freshness: 'confirmed' });
  assert.deepEqual(parseArgs(['--update', '--skill-check=unconfirmed']), { mode: 'update', stage: 2, freshness: 'unconfirmed' });
  assert.throws(() => parseArgs(['--update', '--skill-check=stale']), /Use install-windows\.cjs/);
  assert.deepEqual(parseArgs(['--install', '--release-only']), { mode: 'install' });
  assert.deepEqual(parseArgs([]), { mode: 'preview' });
});
