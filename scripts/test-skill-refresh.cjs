'use strict';

const assert = require('node:assert/strict');
const { test } = require('node:test');
const { skillScope, refreshSkill, probeFreshness, refreshStage, freshnessStage } = require('../skills/sairn-init/scripts/skill-refresh.cjs');
const { parseArgs } = require('../skills/sairn-init/scripts/install-windows.cjs');
const { releaseBases, expectedAssetNames } = require('../skills/sairn-init/scripts/release-pin.cjs');

function pinJson(version) {
  const names = expectedAssetNames('windows-arm64');
  return JSON.stringify({
    schema: 1, version, bases: releaseBases(version), macosTeamId: null,
    targets: { 'windows-arm64': {
      runtime: { name: names.runtime, size: 10, sha256: '1'.repeat(64) },
      desktop: { name: names.desktop, size: 10, sha256: '2'.repeat(64), uninstallKey: 'SAIRN',
        appSha256: '3'.repeat(64), uninstallerSha256: '4'.repeat(64), noticeSha256: '5'.repeat(64) },
    } },
  });
}

const node = 'C:\\Program Files\\nodejs\\node.exe';
const globalScripts = 'C:\\Users\\me\\.agents\\skills\\sairn-init\\scripts';
const missing = () => { throw Object.assign(new Error('missing'), { code: 'ENOENT' }); };

test('detects project scope from a lock that lists sairn-init', () => {
  const scripts = 'C:\\proj\\.agents\\skills\\sairn-init\\scripts';
  const read = file => (file === 'C:\\proj\\skills-lock.json' ? '{"version":1,"skills":{"sairn-init":{}}}' : missing());
  assert.deepEqual(skillScope(scripts, read, 'C:\\Users\\me'), { flag: '--project', cwd: 'C:\\proj' });
  assert.deepEqual(skillScope(scripts, missing, 'C:\\Users\\me'), { flag: '--global', cwd: 'C:\\Users\\me' });
});

test('a skills-lock.json without sairn-init above a global install keeps it global', () => {
  const read = file => (file === 'C:\\Users\\me\\skills-lock.json' ? '{"version":1,"skills":{"bilibili-cli":{}}}' : missing());
  assert.deepEqual(skillScope(globalScripts, read, 'C:\\Users\\me'), { flag: '--global', cwd: 'C:\\Users\\me' });
});

test('runs the pinned skills CLI without prompting, with the shell proxy and telemetry opt-out', () => {
  const calls = [];
  const ctx = { env: { Path: 'C:\\Windows' }, run: (file, args, options) => { calls.push({ file, args, options }); return { status: 0, stdout: 'ok', stderr: '' }; } };
  const result = refreshSkill(ctx, { flag: '--global', cwd: 'C:\\Users\\me' },
    { execPath: node, exists: () => true, env: { HTTPS_PROXY: 'http://127.0.0.1:7890', DO_NOT_TRACK: '1', SECRET: 'x' } });
  assert.equal(result.ok, true);
  assert.equal(calls[0].file, node);
  assert.deepEqual(calls[0].args, ['C:\\Program Files\\nodejs\\node_modules\\npm\\bin\\npx-cli.js', '--yes',
    'skills@1.10.1', 'update', 'sairn', 'sairn-init', 'sairn-update', 'sairn-artifact', '--global', '-y']);
  assert.equal(calls[0].options.cwd, 'C:\\Users\\me');
  assert.equal(calls[0].options.env.HTTPS_PROXY, 'http://127.0.0.1:7890');
  assert.equal(calls[0].options.env.DO_NOT_TRACK, '1');
  assert.equal(calls[0].options.env.SECRET, undefined);
  assert.deepEqual(refreshSkill(ctx, { flag: '--global', cwd: 'C:\\' }, { execPath: node, exists: () => false, env: {} }),
    { ok: false, detail: 'npm npx-cli.js not found' });
});

test('missing npx or a nonzero refresh never hands off to the pin check', () => {
  const ctx = { env: {}, run: () => ({ status: 1, stdout: 'Up to date' }) };
  for (const available of [false, true]) {
    const stage = refreshStage(ctx, { scriptDir: globalScripts,
      refresh: (context, scope) => refreshSkill(context, scope, { execPath: node, exists: () => available }) });
    assert.equal(stage.env, undefined);
    assert.equal(stage.report.Status, 'skill-refresh-failed');
  }
});

test('a refresh that times out stops the update and is not re-run', () => {
  const ctx = { env: {}, run: () => { throw Object.assign(new Error('Could not run node.exe (ETIMEDOUT).'), { processError: true, code: 'ETIMEDOUT' }); } };
  const refreshed = refreshSkill(ctx, { flag: '--global', cwd: 'C:\\Users\\me' }, { execPath: node, exists: () => true, env: {} });
  assert.equal(refreshed.timedOut, true);
  const stage = refreshStage(ctx, { scriptDir: globalScripts, refresh: () => refreshed });
  assert.equal(stage.env, undefined);
  assert.equal(stage.report.Status, 'skill-refresh-failed');
  assert.match(stage.report.Detail, /did not finish/);
  assert.match(stage.report.Command, /^npx\.cmd skills update sairn sairn-init sairn-update sairn-artifact --global -y$/);
  assert.equal(typeof stage.report.Directory, 'string');
});

test('stage 1 hands over to the refreshed file through a fixed contract', () => {
  const stage = refreshStage({}, { scriptDir: globalScripts, refresh: () => ({ ok: true, detail: 'All global skills are up to date' }) });
  assert.deepEqual(stage, { env: { SAIRN_SKILL_REFRESHED: '1', SAIRN_SKILL_REFRESH_DETAIL: 'All global skills are up to date' } });
});

test('treats an older remote pin as confirmed and a newer one as stale', () => {
  const served = version => () => ({ status: 0, stdout: pinJson(version) });
  assert.deepEqual(probeFreshness({}, '0.2.52', { fetch: served('0.2.51') }), { state: 'confirmed', remoteVersion: '0.2.51' });
  assert.deepEqual(probeFreshness({}, '0.2.52', { fetch: served('0.2.52') }), { state: 'confirmed', remoteVersion: '0.2.52' });
  assert.deepEqual(probeFreshness({}, '0.2.52', { fetch: served('0.2.53') }), { state: 'stale', remoteVersion: '0.2.53' });
  assert.deepEqual(probeFreshness({}, '0.2.9', { fetch: served('0.2.10') }), { state: 'stale', remoteVersion: '0.2.10' });
});

test("main's pin in a newer format still shows that a newer version exists", () => {
  const newer = JSON.stringify({ schema: 2, version: '0.3.0', somethingNew: true });
  assert.deepEqual(probeFreshness({}, '0.2.52', { fetch: () => ({ status: 0, stdout: newer }) }), { state: 'stale', remoteVersion: '0.3.0' });
});

test('an unreachable or malformed remote pin is unconfirmed', () => {
  for (const response of [{ status: 6, stdout: '' }, { status: 0, stdout: '<html>' }, { status: 0, stdout: '{"schema":1}' }, { status: 0, stdout: '{"version":"0.3"}' }]) {
    assert.deepEqual(probeFreshness({}, '0.2.52', { fetch: () => response }), { state: 'unconfirmed', remoteVersion: null });
  }
});

test('stage 2 reads the refreshed pin itself and reports a refresh that did not take effect', () => {
  const check = freshnessStage({}, {
    scriptDir: globalScripts, localPin: () => ({ version: '0.2.52' }), probe: () => ({ state: 'stale', remoteVersion: '0.2.53' }),
    env: { SAIRN_SKILL_REFRESH_DETAIL: 'All global skills are up to date' },
  });
  assert.equal(check.freshness, undefined);
  assert.equal(check.report.Status, 'skill-refresh-failed');
  assert.deepEqual([check.report.LocalPinVersion, check.report.RemoteVersion, check.report.Detail],
    ['0.2.52', '0.2.53', 'All global skills are up to date']);
  assert.match(check.report.Command, /^npx\.cmd skills update sairn sairn-init sairn-update sairn-artifact --global -y$/);
  assert.equal(typeof check.report.Directory, 'string');
});

test('stage 2 passes a confirmed or unconfirmed check to the update', () => {
  for (const state of ['confirmed', 'unconfirmed']) {
    const check = freshnessStage({}, { scriptDir: globalScripts, localPin: () => ({ version: '0.2.52' }), probe: () => ({ state, remoteVersion: null }), env: {} });
    assert.deepEqual(check, { freshness: state });
  }
});

test('the re-run is plain --update, and a hand-written skill check is refused', () => {
  assert.deepEqual(parseArgs(['--update']), { mode: 'update' });
  assert.throws(() => parseArgs(['--update', '--skill-check=confirmed']), /Use install-windows\.cjs/);
  assert.deepEqual(parseArgs(['--install', '--release-only']), { mode: 'install' });
  assert.deepEqual(parseArgs([]), { mode: 'preview' });
});
