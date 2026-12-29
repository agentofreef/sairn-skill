'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { join } = require('node:path').win32;
const windows = require('../../skills/sairn-init/scripts/windows-host.cjs');
const refresh = require('../../skills/sairn-init/scripts/skill-refresh.cjs');
const { upgrade } = require('./upgrade.cjs');

const previous = '0.3.9';
const target = '0.3.16';
const profile = 'C:\\Users\\Tester';
const localAppData = join(profile, 'AppData', 'Local');
const runtime = join(localAppData, 'Programs', 'SAIRN');
const bin = join(runtime, 'bin');
const desktop = join(localAppData, 'SAIRN', 'sairn-desktop.exe');
const project = join(profile, 'project');
const projectLock = join(project, 'skills-lock.json');
const globalLock = join(profile, '.agents', '.skill-lock.json');
const digest = '3'.repeat(64);

function installation(version, arch, global) {
  const root = global ? profile : project;
  const initSkillDir = join(root, '.agents', 'skills', 'sairn-init');
  const receipt = {
    schema: 1, arch, version, releaseTag: 'runtime-v' + version, initSkillDir,
    desktopPins: { UninstallKey: 'SAIRN', AppSha256: digest },
  };
  const entry = {
    source: 'agentofreef/sairn-skill', sourceType: 'github', skillPath: 'skills/sairn-init/SKILL.md',
    ...(global ? { skillFolderHash: '1'.repeat(40), commit: '2'.repeat(40), ref: 'main' } : { computedHash: digest }),
  };
  const lock = { version: global ? 3 : 2, skills: { 'sairn-init': entry } };
  const pin = {
    schema: 1, version,
    bases: ['https://social.foundry-router.online/release/' + version + '/',
      'https://github.com/agentofreef/sairn-skill/releases/download/runtime-v' + version + '/'],
    targets: {
      ['windows-' + arch]: {
        runtime: { name: 'sairn-runtime-windows-' + arch + '.zip', size: 20, sha256: digest },
        desktop: {
          name: 'sairn-desktop-windows-' + arch + '.exe', size: 50, sha256: digest, uninstallKey: 'SAIRN',
          appSha256: digest, uninstallerSha256: digest, noticeSha256: digest,
        },
      },
    },
  };
  const files = new Map([
    [join(runtime, 'signed-build.json'), receipt],
    [join(initSkillDir, 'SKILL.md'), 'skill'],
    [join(initSkillDir, 'scripts', 'install-windows.cjs'), 'installer'],
    [join(initSkillDir, 'scripts', 'release-pin.json'), pin],
    [global ? globalLock : projectLock, lock],
  ]);
  return { files, receipt, lock, pin, hash: digest };
}

function machine(pid, installed) {
  const identity = { session: 3, owner: 'test-user', born: '133876000000000000' };
  const processes = [
    { ...identity, name: 'agent-social-runtime.exe', pid, path: join(bin, 'agent-social-runtime.exe') },
  ];
  if (installed === target) processes.push({
    ...identity, name: 'sairn-desktop.exe', pid: 300, path: desktop, visible: true, minimized: false, version: target + '.0',
  });
  return { standardUser: true, workstation: true, command: join(bin, 'sairn.exe'), userBin: bin, processes };
}

function snapshot(installed, instance, pid) {
  return {
    machine: machine(pid, installed),
    '--version': { version: installed },
    'update --check': {
      status: installed === target ? 'already-current' : 'update-available', version: installed, pinned_version: target,
    },
    'agent connections': { items: [], has_more: false, next_cursor: '' },
    'runtime bindings': [],
    'runtime status': { serving: true, managedInboxReadiness: true, connections: [], sessions: [] },
    'runtime info': { protocol: 1, version: installed, pid, instance, managed_enrollment: true, jcode_workspace: true },
    update: {
      status: installed === target ? 'already-current' : 'updated',
      previous_version: installed, version: target, skill_refresh: 'confirmed',
    },
  };
}

function fixture(context, arch = 'arm64', global = false) {
  const before = snapshot(previous, '12345678-1234-4321-8321-123456789012', 100);
  const installed = snapshot(target, '23456789-1234-4321-8321-123456789012', 200);
  Object.assign(before, installation(previous, arch, global));
  Object.assign(installed, installation(target, arch, global));
  const after = structuredClone(installed);
  const stages = [before, installed, after];
  const calls = [];
  const events = [];
  let attempts = 0;
  const locks = new Set();
  const host = {
    arch, env: { USERPROFILE: profile },
    windows: { nativeMachine: arch === 'arm64' ? 0xaa64 : 0x8664, sessionId: 3, userSid: 'test-user', localAppData, profile },
    checkPath(file) { return locks.has(file) || stages[attempts].files.has(file); },
    ps(script, params, operation) {
      if (operation.operation !== 'list-processes') throw new Error('unexpected probe');
      return JSON.stringify(stages[attempts].machine);
    },
  };
  context.mock.method(windows, 'host', () => host);
  context.mock.method(windows, 'assertNative', (file, cpu) => {
    if (arch !== cpu || file === host.emulated) throw new Error('private executable path');
  });
  const read = file => {
    if (!stages[attempts].files.has(file)) throw new Error('private file path');
    return JSON.stringify(stages[attempts].files.get(file));
  };
  context.mock.method(fs, 'readFileSync', read);
  context.mock.method(fs.realpathSync, 'native', file => file === host.redirected ? 'other' : file);
  context.mock.method(fs, 'lstatSync', file => ({ isFile: () => true, size: read(file).length, nlink: 1 }));
  context.mock.method(refresh, 'installedHash', (dir, tree) => {
    if (dir !== stages[attempts].receipt.initSkillDir || (stages[attempts].files.has(globalLock) && tree !== '1'.repeat(40))) return null;
    return stages[attempts].hash;
  });

  const options = {
    arch, version: target,
    async cli(...args) {
      const command = args.join(' ');
      calls.push(command);
      const result = stages[attempts]?.[command];
      if (command === 'update') attempts++;
      if (result instanceof Error) throw result;
      if (!result) throw new Error('unexpected command');
      return structuredClone(result);
    },
    record(event) {
      events.push(event);
      calls.push(event.step);
    },
  };
  return { before, installed, after, host, locks, options, events, calls, attempts: () => attempts };
}

async function blocked(fixture, message, attempts = 0) {
  await assert.rejects(upgrade(fixture.options), { message });
  assert.equal(fixture.attempts(), attempts);
  if (!attempts) assert.deepEqual(fixture.events, []);
}

test('requires an exact stable version, native architecture and both callbacks', async context => {
  const host = context.mock.method(windows, 'host', () => { throw new Error('unexpected host access'); });
  const options = { version: '0.3.16', arch: 'arm64', cli: async () => {}, record: () => {} };
  await assert.rejects(upgrade(), { message: 'upgrade_input' });
  for (const version of [null, 3, 'v0.3.16', '0.3.16-rc', '0.03.16', '0.3', '4294967296.1.0', '0.3.16\n']) {
    await assert.rejects(upgrade({ ...options, version }), { message: 'upgrade_input' });
  }
  for (const patch of [{ arch: 'x86' }, { arch: undefined }, { record: null }, { cli: 'sairn' }]) {
    await assert.rejects(upgrade({ ...options, ...patch }), { message: 'upgrade_input' });
  }
  assert.equal(host.mock.callCount(), 0);
});

test('fails closed before running a command on an unverified Windows host', async context => {
  context.mock.method(windows, 'host', () => { throw new Error('private host details'); });
  const calls = [];
  const cli = async (...args) => calls.push(args);
  const record = event => calls.push(event);
  await assert.rejects(upgrade({ version: '0.3.16', arch: 'arm64', cli, record }), { message: 'upgrade_host' });
  assert.deepEqual(calls, []);
});

test('rejects an emulated Node or a different requested CPU', async context => {
  const run = fixture(context);
  run.options.arch = 'x64';
  await blocked(run, 'upgrade_host');
  run.host.arch = 'x64';
  await blocked(run, 'upgrade_host');
  assert.deepEqual(run.calls, []);
});

test('cannot resolve the updater under a redirected user profile', async context => {
  const run = fixture(context);
  run.host.env.USERPROFILE = 'C:\\Other';
  await blocked(run, 'upgrade_host');
  assert.deepEqual(run.calls, []);
});

test('requires a strictly higher stable version even when the check claims an update', async context => {
  const run = fixture(context);
  for (const version of [target, '0.3.17', '0.4.0', '1.0.0', '0.3.09', '0.3.9-dev', null]) {
    run.before['--version'].version = version;
    run.before['update --check'].version = version;
    run.before['runtime info'].version = version;
    await blocked(run, 'upgrade_version');
  }
});

test('a candidate pin or mismatched public check cannot authorize an update', async context => {
  const run = fixture(context);
  const check = run.before['update --check'];
  for (const patch of [{ pinned_version: '0.3.15' }, { version: '0.3.8' }, { status: 'installed-newer' },
    { status: 'already-current' }, { status: 'current-unconfirmed' }, { source: 'candidate' }]) {
    run.before['update --check'] = { ...check, ...patch };
    await blocked(run, 'upgrade_pin');
  }
});

test('blocks any managed Agent, cloud grant, pending page, external session or incomplete roster', async context => {
  const run = fixture(context);
  for (const grant of [
    { items: [{ revoked_at: 'yesterday' }], has_more: false }, { items: [], has_more: true },
    { items: [], has_more: false, next_cursor: 'more' }, { items: [] }, { has_more: false },
  ]) {
    run.before['agent connections'] = grant;
    await blocked(run, 'upgrade_busy');
  }
  run.before['agent connections'] = { items: [], has_more: false, next_cursor: '' };
  for (const bindings of [[{ AgentID: 'user' }], [{ AgentID: 'test' }], {}]) {
    run.before['runtime bindings'] = bindings;
    await blocked(run, 'upgrade_busy');
  }
  run.before['runtime bindings'] = [];
  const status = run.before['runtime status'];
  for (const patch of [
    { agents: [{ online: false }] }, { agents: null }, { sessions: [{}] }, { connections: [{}] },
    { sessions: null }, { connections: undefined }, { serving: false }, { managedInboxReadiness: false },
    { tasks: [{}] }, { externalTasks: [{}] }, { external_jobs: [{}] },
  ]) {
    run.before['runtime status'] = { ...status, ...patch };
    await blocked(run, 'upgrade_busy');
  }
});

test('requires a running matching native IPC v1 Daemon', async context => {
  const run = fixture(context);
  const info = run.before['runtime info'];
  for (const patch of [{ protocol: '1' }, { version: '0.3.8' }, { pid: 0 }, { pid: 0x80000000 },
    { instance: 'unknown' }, { instance: '00000000-0000-0000-0000-000000000000' }, { managed_enrollment: false }]) {
    run.before['runtime info'] = { ...info, ...patch };
    await blocked(run, 'upgrade_ipc');
  }
});

test('rejects a changed IPC instance between the account and process checks', async context => {
  const run = fixture(context);
  const { cli } = run.options;
  let samples = 0;
  run.options.cli = async (...args) => {
    const result = await cli(...args);
    if (args.join(' ') === 'runtime info' && ++samples === 2) result.instance = run.installed['runtime info'].instance;
    return result;
  };
  await blocked(run, 'upgrade_ipc');
});

test('requires a standard Windows client with the installed native binaries already on PATH', async context => {
  const run = fixture(context);
  const evidence = run.before.machine;
  for (const patch of [{ standardUser: false }, { workstation: false }, { command: 'other.exe' }, { userBin: '' }]) {
    run.before.machine = { ...evidence, ...patch };
    await blocked(run, 'upgrade_windows');
  }
  run.before.machine = evidence;
  for (const file of [join(bin, 'sairn.exe'), join(bin, 'agent-social-runtime.exe'), join(bin, 'agent-social-worker.exe'),
    join(bin, 'jcode.exe'), desktop]) {
    run.host.emulated = file;
    await blocked(run, 'upgrade_windows');
  }
});

test('rejects other processes, hidden Desktop, installer, stale setup lock and unverified Daemon', async context => {
  const run = fixture(context);
  const processes = run.before.machine.processes;
  const daemon = processes[0];
  for (const name of ['sairn-desktop.exe', 'sairn-desktop-windows-x64.exe', 'install-windows.cjs',
    'sairn.exe', 'jcode.exe', 'agent-social-worker.exe', 'agent-social-runtime.exe']) {
    processes.push({ ...daemon, name, visible: false });
    await blocked(run, 'upgrade_windows');
    processes.pop();
  }
  for (const patch of [{ owner: 'other' }, { session: 4 }, { path: 'other.exe' }, { pid: 101 }, { born: '' }]) {
    processes[0] = { ...daemon, ...patch };
    await blocked(run, 'upgrade_windows');
  }
  processes[0] = daemon;
  for (const suffix of ['', '.reclaim']) {
    run.locks.add(join(localAppData, 'sairn-install.lock' + suffix));
    await blocked(run, 'upgrade_windows');
    run.locks.clear();
  }
  run.host.ps = () => { throw new Error('private process data'); };
  await blocked(run, 'upgrade_windows');
});

test('refuses a missing, mismatched or redirected installation and a modified updater', async context => {
  const run = fixture(context);
  const { receipt, files, pin } = run.before;
  const original = { ...receipt };
  for (const patch of [
    { schema: 2 }, { arch: 'x64' }, { version: target }, { releaseTag: 'latest' }, { initSkillDir: undefined },
    { initSkillDir: '\\\\server\\share\\.agents\\skills\\sairn-init' }, { desktopPins: {} },
  ]) {
    Object.assign(receipt, patch);
    await blocked(run, 'upgrade_source');
    Object.assign(receipt, original);
  }
  for (const file of [...files.keys()]) {
    const data = files.get(file);
    files.delete(file);
    await blocked(run, 'upgrade_source');
    files.set(file, data);
  }
  run.host.redirected = join(receipt.initSkillDir, 'scripts', 'install-windows.cjs');
  await blocked(run, 'upgrade_source');
  run.host.redirected = undefined;
  run.before.hash = '4'.repeat(64);
  await blocked(run, 'upgrade_source');
  run.before.hash = digest;
  pin.bases[0] = 'https://private.invalid/';
  await blocked(run, 'upgrade_source');
});

test('rejects ambiguous, third-party or candidate Skill sources even with a matching public version', async context => {
  const run = fixture(context);
  const { skills } = run.before.lock;
  const init = skills['sairn-init'];
  for (const patch of [
    { ref: 'release-0.3.16' }, { ref: '' }, { sourceType: 'local' }, { source: 'other/sairn-skill' },
    { sourceUrl: 'https://private.invalid/' }, { skillPath: 'elsewhere' }, { via: 'other' }, { computedHash: undefined },
  ]) {
    skills['sairn-init'] = { ...init, ...patch };
    await blocked(run, 'upgrade_source');
  }
  skills['sairn-init'] = init;
  skills.sairn = { ...init, skillPath: 'skills/sairn/SKILL.md', ref: 'candidate' };
  await blocked(run, 'upgrade_source');
});

test('refuses overlapping project and global locks and unverifiable Git trees', async context => {
  const run = fixture(context, 'x64', true);
  const conflicting = join(profile, 'skills-lock.json');
  run.before.files.set(conflicting, { skills: { 'sairn-init': { ref: 'candidate' } } });
  await blocked(run, 'upgrade_source');
  run.before.files.delete(conflicting);
  run.before.hash = null;
  await blocked(run, 'upgrade_source');
});

test('a global install must not become project-scoped in the same folder', async context => {
  const run = fixture(context, 'x64', true);
  const { files, lock } = run.installed;
  files.delete(globalLock);
  files.set(join(profile, 'skills-lock.json'), {
    version: 2, skills: { 'sairn-init': { ...lock.skills['sairn-init'], computedHash: digest } },
  });
  await blocked(run, 'upgrade_source', 1);
});

for (const arch of ['arm64', 'x64']) {
  test('one verified public upgrade followed by one guarded same-version no-op on ' + arch, async context => {
    const run = fixture(context, arch, arch === 'x64');
    run.before['runtime status'].agents = [];
    run.before['runtime info'].private = 'never log';
    const result = await upgrade(run.options);
    const release = { source: 'main', previousVersion: previous, version: target, arch };
    assert.deepEqual(result, {
      ...release, status: 'updated', noop: 'already-current', protocol: 1, desktopVisible: true, noopRestarted: false,
    });
    assert.deepEqual(run.events, [
      { step: 'upgrade_apply_started', ...release },
      { step: 'upgrade_verified', ...release, status: 'updated' },
      { step: 'upgrade_noop_started', version: target },
      { step: 'upgrade_noop_verified', ...result },
    ]);
    const probes = ['--version', 'update --check', 'runtime info', 'agent connections', 'runtime bindings', 'runtime status', 'runtime info'];
    assert.deepEqual(run.calls, [
      ...probes, 'upgrade_apply_started', 'update', ...probes, 'upgrade_verified',
      'upgrade_noop_started', 'update', ...probes, 'upgrade_noop_verified',
    ]);
  });
}

test('stops before either invocation if its synchronous ledger entry fails', async context => {
  const run = fixture(context);
  run.options.record = () => { throw new Error('private ledger path'); };
  await blocked(run, 'upgrade_ledger');
  run.options.record = async () => {};
  await blocked(run, 'upgrade_ledger');
  run.options.record = async () => { throw new Error('private log failure'); };
  await blocked(run, 'upgrade_ledger');
  run.options.record = event => {
    if (event.step === 'upgrade_noop_started') throw new Error('private ledger path');
  };
  await blocked(run, 'upgrade_ledger', 1);
});

test('an unavailable read must not reach the updater or disclose CLI output', async context => {
  const run = fixture(context);
  run.before['agent connections'] = new Error('private account data');
  await blocked(run, 'upgrade_probe');
});

for (const stage of ['before', 'installed']) {
  const attempts = stage === 'before' ? 1 : 2;
  test('never replays an uncertain ' + (attempts === 1 ? 'replacement' : 'no-op'), async context => {
    const run = fixture(context);
    run[stage].update = new Error('private installer output');
    await blocked(run, 'upgrade_unconfirmed', attempts);
    assert.equal(run.calls.at(-1), 'update');
    assert.equal(run.events.at(-1).step, attempts === 1 ? 'upgrade_apply_started' : 'upgrade_noop_started');
  });
  for (const patch of [
    { status: 'repaired' }, { status: attempts === 1 ? 'already-current' : 'updated' },
    { skill_refresh: 'unconfirmed' }, { previous_version: '0.3.7' }, { version: '0.3.20' }, { recovery: 'verified-existing' },
    { source: 'candidate' },
  ]) {
    test('rejects inconsistent ' + stage + ' receipt ' + JSON.stringify(patch), async context => {
      const run = fixture(context);
      Object.assign(run[stage].update, patch);
      await blocked(run, 'upgrade_unconfirmed', attempts);
      assert.equal(run.calls.at(-1), 'update');
    });
  }
}

for (const [reason, code, change] of [
  ['old CLI on PATH', 'upgrade_version', stage => { stage['--version'].version = previous; }],
  ['moving public pin', 'upgrade_pin', stage => { stage['update --check'].pinned_version = '0.3.17'; }],
  ['new binding', 'upgrade_busy', stage => { stage['runtime bindings'].push({}); }],
  ['IPC lost', 'upgrade_probe', stage => { stage['runtime info'] = new Error('private pipe'); }],
  ['wrong protocol', 'upgrade_ipc', stage => { stage['runtime info'].protocol = 2; }],
  ['old instance', 'upgrade_restart', (stage, run) => { stage['runtime info'].instance = run.before['runtime info'].instance; }],
  ['hidden Desktop', 'upgrade_windows', stage => { stage.machine.processes[1].visible = false; }],
  ['minimized Desktop', 'upgrade_windows', stage => { stage.machine.processes[1].minimized = true; }],
  ['missing Desktop', 'upgrade_windows', stage => { stage.machine.processes.pop(); }],
  ['wrong window owner', 'upgrade_windows', stage => { stage.machine.processes[1].owner = 'other'; }],
  ['wrong window path', 'upgrade_windows', stage => { stage.machine.processes[1].path = 'other.exe'; }],
  ['old running Desktop', 'upgrade_windows', stage => { stage.machine.processes[1].version = previous; }],
  ['old local receipt', 'upgrade_source', stage => { stage.receipt.version = previous; }],
  ['changed ref', 'upgrade_source', stage => { stage.lock.skills['sairn-init'].ref = 'candidate'; }],
]) {
  test('does not attempt the no-op after ' + reason, async context => {
    const run = fixture(context);
    change(run.installed, run);
    await blocked(run, code, 1);
    assert.deepEqual(run.events.map(event => event.step), ['upgrade_apply_started']);
  });
}

for (const [reason, change] of [
  ['instance', stage => { stage['runtime info'].instance = '34567890-1234-4321-8321-123456789012'; }],
  ['PID', stage => { stage['runtime info'].pid = 201; stage.machine.processes[0].pid = 201; }],
  ['creation time', stage => { stage.machine.processes[0].born = '133876000002000000'; }],
  ['Desktop PID', stage => { stage.machine.processes[1].pid = 301; }],
  ['Desktop creation time', stage => { stage.machine.processes[1].born = '133876000002000000'; }],
]) {
  test('a changed ' + reason + ' disproves a same-version no-op', async context => {
    const run = fixture(context);
    change(run.after);
    await blocked(run, 'upgrade_restart', 2);
    assert.equal(run.events.at(-1).step, 'upgrade_noop_started');
  });
}
