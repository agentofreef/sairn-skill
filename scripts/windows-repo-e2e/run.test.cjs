'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const { join } = require('node:path');
const fs = require('node:fs');
const { tmpdir } = require('node:os');
const { parse, receipt, finish, commands, folderIdentity, checkLocations, verifyFolder, readProvider } = require('./run.cjs');

test('only agent creation waits for the CLI registration deadline and records safe failure details', async () => {
  const events = [];
  const calls = [];
  let diagnostic = { stage: 'register_worker', cause: 'timeout', worker_check: 'inbox_checkpoint',
    phase: 'response', attempts: 2, elapsed_ms: 20252, stage_ms: { register_worker: 20500, private: 'secret' },
    token: 'secret', message: 'private' };
  const { cli } = commands('sairn', {}, '', event => events.push(event), async (_exe, args, options) => {
    calls.push([args[0], args[1], options.timeout]);
    throw Object.assign(new Error('secret'), {
      stderr: JSON.stringify({ error: { code: 'agent_management_unconfirmed', diagnostic } }),
    });
  });
  await assert.rejects(cli('agent', 'create'), /cli_agent_management_unconfirmed/);
  await assert.rejects(cli('agent', 'remove'), /cli_agent_management_unconfirmed/);
  diagnostic = { ...diagnostic, worker_check: 'secret', phase: 'secret', attempts: 3, elapsed_ms: -1 };
  await assert.rejects(cli('agent', 'create'), /cli_agent_management_unconfirmed/);
  diagnostic = { ...diagnostic, worker_check: 'topic_membership', phase: 'budget', attempts: 0, elapsed_ms: 0 };
  await assert.rejects(cli('agent', 'create'), /cli_agent_management_unconfirmed/);
  diagnostic = { ...diagnostic, worker_check: 'git_baseline' };
  await assert.rejects(cli('agent', 'create'), /cli_agent_management_unconfirmed/);
  assert.deepEqual(calls, [
    ['agent', 'create', 135000], ['agent', 'remove', 90000], ['agent', 'create', 135000],
    ['agent', 'create', 135000], ['agent', 'create', 135000],
  ]);
  assert.deepEqual(events, [
    { step: 'registration_failed', stage: 'register_worker', cause: 'timeout', stageMs: 20500,
      workerCheck: 'inbox_checkpoint', phase: 'response', attempts: 2, elapsedMs: 20252 },
    { step: 'registration_failed', stage: 'register_worker', cause: 'timeout', stageMs: 20500 },
    { step: 'registration_failed', stage: 'register_worker', cause: 'timeout', stageMs: 20500,
      workerCheck: 'topic_membership', phase: 'budget', attempts: 0, elapsedMs: 0 },
    { step: 'registration_failed', stage: 'register_worker', cause: 'timeout', stageMs: 20500 },
  ]);
});

function scratch(context) {
  const dir = fs.mkdtempSync(join(fs.realpathSync.native(tmpdir()), 'qa-safe-'));
  context.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

test('custom profiles cannot be linked, oversized or part of the target checkout', context => {
  const dir = scratch(context);
  const config = join(dir, 'sample.json');
  const read = env => parse(['plan', '--profile=' + config], env);
  fs.copyFileSync(join(__dirname, 'mas.json'), config);
  assert.equal(read({}).profile.repoId, 233472199);
  assert.throws(() => read({ SAIRN_TEST_PROJECT: dir }), /unsafe_scratch/);
  fs.linkSync(config, join(dir, 'also.json'));
  assert.throws(() => read({}), /unsafe_file/);
  fs.unlinkSync(join(dir, 'also.json'));
  fs.truncateSync(config, 128 * 1024 + 1);
  assert.throws(() => read({}), /profile_size/);
});

test('the QA directory is not allowed to overlap the source or a personal Agent', () => {
  const agent = { serving: true, agents: [{ repo: 'C:\\projects', workspace: 'C:\\agent-state' }] };
  const qa = 'C:\\temporary\\qa';
  for (const root of [qa, qa + '\\project', 'C:\\temporary']) {
    assert.throws(() => checkLocations(agent, qa, root, true), /unsafe_scratch/);
  }
  assert.throws(() => checkLocations(agent, 'C:\\projects\\qa', 'C:\\src', true), /shared_checkout/);
  checkLocations(agent, qa, 'C:\\projects\\public', true);
});

test('never recursively removes an unrelated replacement of the QA directory', async context => {
  const root = scratch(context);
  const folder = join(root, 'copy');
  fs.mkdirSync(folder);
  const identity = folderIdentity(folder);
  fs.renameSync(folder, join(root, 'saved'));
  fs.mkdirSync(folder);
  const note = join(folder, 'do-not-delete');
  fs.writeFileSync(note, 'unrelated');
  assert.throws(() => verifyFolder(identity), /unsafe_scratch/);
  await assert.rejects(finish(null, null, null, null, identity), /unsafe_scratch/);
  assert.ok(fs.existsSync(note));
});

test('provider must be a small regular file outside the original tree and scratch area', context => {
  const root = scratch(context);
  const qa = scratch(context);
  const valid = scratch(context);
  for (const parent of [root, qa, valid]) {
    const file = join(parent, 'model.env');
    fs.writeFileSync(file, 'OPENAI_BASE_URL=https://test.example/v1\nOPENAI_TOKEN=demo\nOPENAI_MODEL=smoke\n');
    if (parent === valid) assert.match(readProvider(file, root, qa), /JCODE_MODEL=smoke/);
    else assert.throws(() => readProvider(file, root, qa), /unsafe_scratch/);
  }
});

test('document-only testing requires its own scope and cannot claim a full checkout', () => {
  const env = { SAIRN_TEST_OWNER: 'usr_' + '1'.repeat(32), SAIRN_TEST_VERSION: '0.3.17',
    SAIRN_TEST_PROJECT: __dirname, SAIRN_TEST_RUN: 'test-documents',
    SAIRN_TEST_APPROVE: 'test-documents:massgravel/Microsoft-Activation-Scripts:0.3.17:rehearse' };
  const docs = parse(['probe', '--documents'], env);
  assert.deepEqual(docs.profile.documents, ['README.md', 'LICENSE', 'MAS/Separate-Files-Version/Activators/_ReadMe.txt']);
  assert.notEqual(docs.scopeKey, parse(['probe'], env).scopeKey);
  env.SAIRN_TEST_SCOPE = docs.scopeKey;
  assert.throws(() => parse(['rehearse'], env), /scope_mismatch/);
  assert.equal(parse(['rehearse', '--documents'], env).documents, true);
  assert.throws(() => parse(['oracle', '--documents'], env));
});

test('cannot journal a successful result before releasing credentials and browser', async () => {
  const events = [];
  const browser = { async close() { events.push('browser'); throw new Error('browser_close'); } };
  const journal = { record(event) { events.push(event.step); } };
  await assert.rejects(finish(journal, browser, undefined, { verified: 6 }), /browser_close/);
  assert.deepEqual(events, ['browser']);
});

test('rejects unconfirmed gateway caps and stale approval fingerprints before touching the device', () => {
  const env = { SAIRN_TEST_PROJECT: __dirname, SAIRN_TEST_PROVIDER: __filename,
    SAIRN_TEST_OWNER: 'usr_' + '1'.repeat(32), SAIRN_TEST_VERSION: '0.3.16', SAIRN_TEST_RUN: 'test-one' };
  const { scopeKey } = parse(['probe'], env);
  assert.match(scopeKey, /^[a-f0-9]{64}$/);
  assert.equal(parse(['plan', '--upgrade'], env).scopeKey, scopeKey);
  env.SAIRN_TEST_SCOPE = scopeKey;
  env.SAIRN_TEST_APPROVE = 'test-one:massgravel/Microsoft-Activation-Scripts:0.3.16:6:cli:installed';
  assert.throws(() => parse(['run'], env), /model_budget_unconfirmed/);
  env.SAIRN_TEST_GATEWAY_CAP = 'enforced:36';
  assert.equal(parse(['run'], env).budget, 6);
  const upgrade = { ...env, SAIRN_TEST_APPROVE: env.SAIRN_TEST_APPROVE.replace('installed', 'upgrade') };
  assert.throws(() => parse(['run', '--upgrade'], upgrade), /rolling_main_not_approved/);
  env.SAIRN_TEST_OWNER = 'usr_' + '2'.repeat(32);
  assert.throws(() => parse(['run'], env), /scope_mismatch/);
});

test('planning requires no login, never reads model keys or starts CLI, never implies release', () => {
  const entry = join(__dirname, 'run.cjs');
  const result = spawnSync(process.execPath, [entry, 'plan', '--rounds=3'], {
    encoding: 'utf8', env: { ...process.env, SAIRN_TEST_PROVIDER: 'never-read', SAIRN_TEST_PASSWORD: 'never-export' },
  });
  assert.equal(result.status, 0);
  const plan = JSON.parse(result.stdout);
  assert.equal(plan.planned, 18);
  assert.equal(plan.releaseReady, false);
  assert.doesNotMatch(result.stdout + result.stderr, /never-/);
  for (const args of [[], ['run'], ['probe', '--upgrade'], ['run', '--rounds=4'], ['run', '--rounds=3', '--web', '--web']]) {
    assert.throws(() => parse(args, {}));
  }
});

test('installed image set and version must match the actual CLI / daemon throughout', () => {
  const files = ['sairn.exe', 'agent-social-runtime.exe', 'agent-social-worker.exe', 'jcode.exe', 'sairn-desktop.exe'];
  const record = { schema: 1, version: '0.3.16', releaseTag: 'runtime-v0.3.16', arch: 'arm64', sha256: {} };
  const info = { version: record.version, protocol: 1, instance: 'same', jcode_workspace: true, managed_enrollment: true, grant_start_guard: true };
  const check = () => receipt(record, info, { version: record.version, arch: record.arch }, () => 'f'.repeat(64));
  assert.throws(check);
  for (const name of files) record.sha256[name] = 'f'.repeat(64);
  assert.doesNotThrow(check);
  info.version = '0.3.15';
  assert.throws(check);
  info.version = record.version;
  record.sha256['agent-social-worker.exe'] = 'e'.repeat(64);
  assert.throws(check);
});
