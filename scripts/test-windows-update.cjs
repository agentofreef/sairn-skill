'use strict';

const assert = require('node:assert/strict');
const childProcess = require('node:child_process');
const { createHash } = require('node:crypto');
const fs = require('node:fs');
const { tmpdir } = require('node:os');
const { join, resolve, win32 } = require('node:path');
const { test } = require('node:test');
const { hash } = require('../skills/sairn-init/scripts/windows-host.cjs');
const { acquireLock, cleanupStage, install, releaseLock, update } = require('../skills/sairn-init/scripts/install-windows.cjs');
const { jcodeVersionOutput } = require('../skills/sairn-init/scripts/windows-release.cjs');

const oldVersion = '1.2.3';
const nextVersion = '1.2.4';
const jcodeVersion = 'jcode v1.4.0-sairn.1';
const jcodeTag = 'v1.5.0';
const nextJcodeVersion = `jcode ${jcodeTag} (abcdef0)`;
const officialJcode = `${nextJcodeVersion}|upstream`;
const officialJcodeSha256 = createHash('sha256').update(officialJcode).digest('hex');
const binFiles = ['sairn.exe', 'agent-social-runtime.exe', 'agent-social-worker.exe', 'jcode.exe'];
const runtime = 'agent-social-runtime';
const desktop = 'sairn-desktop';
const notesBase = 'https://github.com/agentofreef/sairn-skill/releases/tag';
const initSkillDir = resolve(__dirname, '../skills/sairn-init');

function fixture(t, { running = true, same = false, stockInstalled = same, withoutReceipt = false } = {}) {
  const scratch = fs.mkdtempSync(join(tmpdir(), 'sairn-update-'));
  let assertPreserved;
  t.after(() => {
    try { assertPreserved?.(); }
    finally { fs.rmSync(scratch, { recursive: true, force: true }); }
  });
  const localAppData = 'C:\\Users\\Fixture Name\\AppData\\Local';
  const path = (...parts) => win32.join(localAppData, ...parts);
  function local(file) {
    if (file === localAppData) return scratch;
    return typeof file === 'string' && file.startsWith(`${localAppData}\\`)
      ? join(scratch, ...file.slice(localAppData.length + 1).split('\\')) : file;
  }
  for (const method of ['mkdirSync', 'lstatSync', 'statSync', 'readFileSync', 'writeFileSync', 'renameSync', 'rmSync']) {
    const original = fs[method];
    t.mock.method(fs, method, (file, ...args) => original(local(file), ...(method === 'renameSync' ? [local(args[0])] : args)));
  }
  const makeDir = file => fs.mkdirSync(local(file), { recursive: true });
  const put = (file, text) => { makeDir(win32.dirname(file)); fs.writeFileSync(file, text); };
  const exists = file => fs.existsSync(local(file));
  const remove = file => fs.rmSync(local(file));
  const digest = file => hash(local(file));
  const ctx = {
    arch: 'x64', windows: { localAppData, userSid: 'fixture-sid', sessionId: 1 },
    plan: { jcode: {
      tag: jcodeTag, targets: { 'windows-x64': { name: 'jcode-windows-x86_64.exe', size: Buffer.byteLength(officialJcode), sha256: officialJcodeSha256, binary_sha256: officialJcodeSha256 } },
    } },
    stage: path('update-stage'), programs: path('Programs'), runtimeDir: path('Programs', 'SAIRN'),
    desktopDir: path('SAIRN'), desktopExe: path('SAIRN', `${desktop}.exe`), stateDir: path('agent-social', 'runtime'),
    binDir: path('Programs', 'SAIRN', 'bin'), runtimeExe: path('Programs', 'SAIRN', 'bin', `${runtime}.exe`),
    checkPath(file, { missing } = {}) {
      if (!exists(file) && missing) return false;
      assert.ok(fs.lstatSync(file));
      return true;
    },
    hash: digest,
  };
  const entries = new Map();
  const events = [];
  const checks = { lookups: 0, plans: 0, stages: 0 };
  let prevPid;
  let nextPid = 200;
  const version = file => fs.readFileSync(file, 'utf8').split('|')[0];
  function createProcess(name, file, { window = false, parent, owner = ctx.windows.userSid } = {}) {
    const pid = ++nextPid;
    const item = { name, path: file, session: 1, pid, window, born: String(10000 + pid), parent, owner,
      version: exists(file) ? version(file) : nextVersion, instance: `00000000-0000-0000-0000-${String(pid).padStart(12, '0')}` };
    entries.set(pid, item);
    return item;
  }
  function writeBin(bin, suiteVersion, jcode, family) {
    for (const name of binFiles) put(win32.join(bin, name), name === 'jcode.exe'
      ? (jcode === nextJcodeVersion ? officialJcode : `${jcode}|${family}`) : `${suiteVersion}|${family}`);
  }
  function writeDesktop(dir, suiteVersion, family) {
    put(win32.join(dir, `${desktop}.exe`), `${suiteVersion}|${family}`);
    put(win32.join(dir, 'licenses', 'OFL-KaTeX.txt'), `${suiteVersion}|notice`);
    put(win32.join(dir, 'uninstall.exe'), `${suiteVersion}|uninstaller`);
  }
  function makeRegistry(suiteVersion, signed) {
    const entry = (values, acl) => ({ acl, values: Object.entries(values).sort(([left], [right]) => left.localeCompare(right))
      .map(([name, value]) => ({ name, kind: typeof value === 'number' ? 'DWord' : 'String', value })) });
    return { uninstall: signed ? entry({
      DisplayName: 'SAIRN', DisplayVersion: suiteVersion, InstallLocation: `"${ctx.desktopDir}"`,
      UninstallString: `"${win32.join(ctx.desktopDir, 'uninstall.exe')}"`, DisplayIcon: `"${ctx.desktopExe}"`,
      Publisher: 'agentofreef', MainBinaryName: `${desktop}.exe`, NoModify: 1, NoRepair: 1, EstimatedSize: 500,
    }, 'uninstall-acl') : null, product: signed ? entry({ '': ctx.desktopDir }, 'product-acl') : null };
  }
  const originalRegistry = makeRegistry(oldVersion, true);
  const userPath = { raw: ctx.binDir, expanded: ctx.binDir, kind: 'ExpandString', machine: 'C:\\Windows\\System32' };
  function desktopPins(dir) {
    return {
      UninstallKey: 'SAIRN', AppSha256: digest(win32.join(dir, `${desktop}.exe`)),
      UninstallerSha256: digest(win32.join(dir, 'uninstall.exe')),
      NoticeSha256: digest(win32.join(dir, 'licenses', 'OFL-KaTeX.txt')),
    };
  }
  makeDir(ctx.stage);
  writeBin(ctx.binDir, oldVersion, stockInstalled ? nextJcodeVersion : jcodeVersion, 'old');
  writeDesktop(ctx.desktopDir, oldVersion, 'old');
  const stateFile = win32.join(ctx.stateDir, 'projection.sqlite3-wal');
  const agentFile = path('agent-social', 'runtime', 'agents', 'fixture.json');
  const modelFile = path('agent-social', 'config', 'jcode.env');
  for (const file of [stateFile, agentFile, modelFile]) put(file, `previous:${file}`);
  const oldFiles = Object.fromEntries([...binFiles.map(name => [name, win32.join(ctx.binDir, name)]),
    [`${desktop}.exe`, ctx.desktopExe], ['licenses\\OFL-KaTeX.txt', win32.join(ctx.desktopDir, 'licenses', 'OFL-KaTeX.txt')],
    ['uninstall.exe', win32.join(ctx.desktopDir, 'uninstall.exe')]]);
  const oldReceipt = {
    schema: 1, releaseTag: `runtime-v${oldVersion}`, desktopPins: desktopPins(ctx.desktopDir), arch: ctx.arch, version: oldVersion, ...(stockInstalled ? { jcodeTag, jcodeVersion: nextJcodeVersion } : { jcodeVersion }),
    sha256: Object.fromEntries(Object.entries(oldFiles).map(([name, file]) => [name, digest(file)])),
  };
  const oldReceiptFile = win32.join(ctx.runtimeDir, 'signed-build.json');
  if (!withoutReceipt) put(oldReceiptFile, JSON.stringify(oldReceipt));
  if (running) prevPid = createProcess(runtime, ctx.runtimeExe).pid;
  const config = {
    registry: structuredClone(originalRegistry), userPath: { ...userPath }, console: true, stopOutcome: 'clean',
    release: true, releaseVersion: same ? oldVersion : nextVersion, nextDesktopWindow: true, installing: withoutReceipt,
  };
  ctx.ps = (command, vars = {}) => {
    if (vars.SAIRN_PATH_BIN) {
      const rest = (config.userPath.raw ?? '').split(';').filter(part => part.toLowerCase() !== vars.SAIRN_PATH_BIN.toLowerCase()).join(';');
      config.userPath.raw = config.userPath.expanded = rest ? `${vars.SAIRN_PATH_BIN};${rest}` : vars.SAIRN_PATH_BIN;
      events.push(['path-write', config.userPath.raw]);
      return '';
    }
    if (command.includes('GetValueKind(\'Path\')')) return JSON.stringify(config.userPath);
    if (command.includes('Get-Command $name')) {
      const commands = {};
      for (const name of ['sairn', 'jcode']) {
        const match = vars.Path.split(';').filter(Boolean).map(dir => win32.join(dir, `${name}.exe`)).find(exists);
        if (match) commands[name] = match;
      }
      return JSON.stringify(commands);
    }
    if (vars.SAIRN_DESKTOP_PID) return entries.get(Number(vars.SAIRN_DESKTOP_PID)).owner;
    if (command.includes('Get-Process -Name')) {
      return JSON.stringify([...entries.values()].filter(item => item.name !== 'sairn' || command.includes("'sairn'")));
    }
    if (command.includes('function Snapshot')) {
      if (vars.SAIRN_REGISTRY_AFTER) {
        config.registry = JSON.parse(Buffer.from(vars.SAIRN_REGISTRY_AFTER, 'base64').toString());
        events.push(['registry-write', config.registry.uninstall?.values.find(entry => entry.name === 'DisplayVersion').value]);
      }
      return JSON.stringify(config.registry);
    }
    if ('SAIRN_MOVE_FROM' in vars) {
      const from = vars.SAIRN_MOVE_FROM;
      const mapped = [...entries.values()].find(item => item.name === 'sairn' && item.path === from);
      if (mapped) assert.match(command, /\[IO\.File\]::Move/);
      if ([...entries.values()].some(item => item.name === 'sairn' && item.path.startsWith(`${from}\\`))) {
        throw new Error('Cannot move a directory containing a mapped CLI.');
      }
      config.beforeMove?.(from, vars.SAIRN_MOVE_TO);
      if (vars.SAIRN_MOVE_FROM === win32.join(ctx.stage, 'release', 'SAIRN') && vars.SAIRN_MOVE_TO === ctx.runtimeDir) config.beforePromote?.();
      if (exists(vars.SAIRN_MOVE_TO)) throw new Error('Cannot create a file when that file already exists.');
      fs.renameSync(vars.SAIRN_MOVE_FROM, vars.SAIRN_MOVE_TO);
      if (mapped) mapped.path = vars.SAIRN_MOVE_TO;
      events.push(['move', vars.SAIRN_MOVE_FROM, vars.SAIRN_MOVE_TO]);
      return '';
    }
    if ('SAIRN_START_FILE' in vars) {
      const isDaemon = vars.SAIRN_START_RUNTIME === '1';
      const name = isDaemon ? runtime : desktop;
      const suiteVersion = version(vars.SAIRN_START_FILE);
      const family = fs.readFileSync(vars.SAIRN_START_FILE, 'utf8').split('|')[1];
      const nextWindow = family !== 'signed' || config.nextDesktopWindow;
      const item = createProcess(name, vars.SAIRN_START_FILE, { window: !isDaemon && nextWindow });
      events.push(['start', name, suiteVersion, item.pid]);
      const start = config.startOutcome?.(item, family);
      if (start) { entries.delete(item.pid); return JSON.stringify({ pid: item.pid, born: item.born, ...start }); }
      return vars.SAIRN_TRACK_START === '1' ? JSON.stringify({ pid: item.pid, born: item.born }) : String(item.pid);
    }
    if ('SAIRN_UPDATE_ACTION' in vars) {
      const item = vars.SAIRN_UPDATE_FILE === process.execPath ? config.launcher : entries.get(Number(vars.SAIRN_UPDATE_PID));
      if (!item) return 'null';
      if (item.path !== vars.SAIRN_UPDATE_FILE || vars.SAIRN_UPDATE_USER !== item.owner || Number(vars.SAIRN_UPDATE_SESSION) !== item.session ||
          (vars.SAIRN_UPDATE_BORN && item.born !== vars.SAIRN_UPDATE_BORN)) throw new Error('Could not confirm the SAIRN process identity. No signal was sent.');
      const action = vars.SAIRN_UPDATE_ACTION;
      let outcome = 'verified';
      if (action === 'probe-console') {
        outcome = config.console ? 'verified' : 'not-sent';
        events.push([action, item.pid]);
      } else if (action === 'stop-daemon') {
        config.beforeStop?.();
        outcome = item.pid === prevPid ? config.stopOutcome : 'clean';
        events.push([action, item.pid, outcome]);
        if (outcome === 'clean') entries.delete(item.pid);
      } else if (action === 'cleanup-desktop') {
        events.push([action, item.pid, item.window]);
        entries.delete(item.pid);
      }
      return JSON.stringify({ pid: item.pid, born: item.born, parent: item.parent, outcome });
    }
    assert.fail(`Unexpected PowerShell operation: ${command}`);
  };
  ctx.run = (file, args, options) => {
    const name = win32.basename(file, '.exe');
    if (args.includes('info')) {
      const item = [...entries.values()].find(entry => entry.name === runtime && entry.path === ctx.runtimeExe);
      if (!item) return { status: 1, stderr: '{"error":{"code":"daemon_unavailable"}}' };
      return { status: 0, stdout: JSON.stringify({ protocol: 1, managed_enrollment: true, version: item.version, pid: item.pid, instance: item.instance }) };
    }
    assert.equal(options?.allowFailure, true);
    if (name === 'jcode') assert.deepEqual(args, ['--no-update', '--no-selfdev', '--version']);
    if (file.startsWith(`${path('update-stage', 'release')}\\`)) {
      const failure = config.releaseProbe?.(name, args);
      if (failure instanceof Error) throw failure;
      if (failure) return { status: failure };
    }
    const stdout = name === 'sairn' ? JSON.stringify({ version: version(file) }) :
      name === 'jcode' ? version(file) : `${name} ${version(file)}`;
    return { status: 0, stdout };
  };

  const stageOptions = [];
  const release = {
    jcodeVersionOutput,
    pinnedRelease() {
      checks.lookups++;
      if (config.latestError) throw config.latestError;
      const version = config.selectedVersion ?? config.releaseVersion;
      const tag = `runtime-v${version}`;
      return { version, tag, notes: `${notesBase}/${tag}`, plan() {
        checks.plans++;
        if (config.planError) throw config.planError;
        if (!config.release) throw new Error('Incomplete published platform package.');
        return { version, desktopPins: config.pinnedDesktop };
      } };
    },
    async stageRelease(_, plan, options) {
      checks.stages++;
      stageOptions.push(options);
      if (config.stageError) throw config.stageError;
      const dir = path('update-stage', 'release');
      const bin = win32.join(dir, 'SAIRN', 'bin');
      const stagedDesktop = win32.join(dir, 'installer-image');
      const suiteVersion = config.releaseVersion;
      assert.equal(plan.version, suiteVersion);
      const family = suiteVersion === oldVersion ? 'old' : 'signed';
      writeBin(bin, suiteVersion, nextJcodeVersion, family);
      // Like the real staging: the first offered local Jcode that runs is copied, else the pinned one is used.
      const probe = file => { try { return exists(file) ? jcodeVersionOutput(ctx, file) : null; } catch { return null; } };
      let staged = { jcodeVersion: nextJcodeVersion, jcodeTag };
      for (const file of options?.jcode ?? []) {
        const found = probe(file);
        if (!found) continue;
        put(win32.join(bin, 'jcode.exe'), fs.readFileSync(file, 'utf8'));
        staged = found;
        break;
      }
      writeDesktop(stagedDesktop, suiteVersion, family);
      const pins = desktopPins(stagedDesktop);
      config.pinnedDesktop = structuredClone(pins);
      return { version: suiteVersion, releaseTag: `runtime-v${suiteVersion}`, bin, ...staged,
        jcodeSha256: digest(win32.join(bin, 'jcode.exe')), desktopPins: pins };
    },
    verifyInstalledDesktop(_, pins, suiteVersion) {
      if (!exists(ctx.desktopDir) && !config.registry.uninstall) return false;
      if (!exists(ctx.desktopExe) || version(ctx.desktopExe) !== suiteVersion) {
        throw new Error('The existing Desktop path or per-user receipt is incomplete or differs from the release.');
      }
      assert.deepEqual(pins, desktopPins(ctx.desktopDir), 'must verify the pinned Desktop hashes');
      return true;
    },
    installDesktop(_, candidate, options) {
      assert.ok(!exists(ctx.desktopDir));
      assert.equal(config.registry.uninstall, null);
      if (config.installing) assert.equal(options, undefined);
      else {
        assert.deepEqual(options, { update: true });
        assert.deepEqual([...entries.values()], config.caller ? [config.caller] : []);
      }
      events.push(['nsis']);
      if (config.installError) return config.installError(candidate);
      writeDesktop(ctx.desktopDir, candidate.version, candidate.version === oldVersion ? 'old' : 'signed');
      config.registry = makeRegistry(candidate.version, true);
    },
  };
  const build = {
    ensureRuntimeTools(_, options) { assert.deepEqual(options, config.installing ? undefined : { update: true }); events.push(['prerequisites']); },
  };
  function uninstall({ keepDesktop = false } = {}) {
    fs.renameSync(ctx.runtimeDir, path('fixture-unused-runtime'));
    if (!keepDesktop) {
      fs.renameSync(ctx.desktopDir, path('fixture-unused-desktop'));
      config.registry = makeRegistry(oldVersion, false);
    }
  }
  async function freshInstall() {
    assert.equal(entries.size, 0);
    assert(!exists(oldReceiptFile));
    uninstall();
    const savedState = path('fixture-unused-state');
    fs.renameSync(ctx.stateDir, savedState);
    config.installing = true;
    try {
      return await install(ctx, release, build, { runtime: false },
        config.release ? { plan: { version: config.releaseVersion } } : { rejected: 'public release metadata unavailable' });
    } finally {
      config.installing = false;
      fs.renameSync(savedState, ctx.stateDir);
    }
  }
  function quitDesktop() {
    for (const [pid, item] of entries) if (item.name === desktop) entries.delete(pid);
  }
  function waitingCli() {
    config.caller = createProcess('sairn', win32.join(ctx.binDir, 'sairn.exe'));
    config.launcher = { pid: process.ppid, path: process.execPath, parent: config.caller.pid, born: '20000',
      owner: ctx.windows.userSid, session: ctx.windows.sessionId };
    const original = process.env.SAIRN_CLI_UPDATE;
    process.env.SAIRN_CLI_UPDATE = '1';
    t.after(() => {
      if (original === undefined) delete process.env.SAIRN_CLI_UPDATE;
      else process.env.SAIRN_CLI_UPDATE = original;
    });
    return { caller: config.caller, launcher: config.launcher };
  }
  const run = (freshness = 'confirmed') => update(ctx, release, build, { runtime: exists(ctx.runtimeDir) }, { freshness });
  function previousIntact() {
    assert.deepEqual(config.registry, originalRegistry);
    assert.equal(fs.readFileSync(oldReceiptFile, 'utf8'), JSON.stringify(oldReceipt));
    for (const [name, file] of Object.entries(oldFiles)) assert.equal(digest(file), oldReceipt.sha256[name]);
    const daemons = [...entries.values()].filter(item => item.name === runtime);
    assert.equal(daemons.length, Number(running));
    if (running) assert.equal(daemons[0].version, oldVersion);
  }
  function recovered() {
    assert.equal(ctx.recoveryDirectory, null);
    previousIntact();
  }
  assertPreserved = () => {
    for (const file of [stateFile, agentFile, modelFile]) assert.equal(fs.readFileSync(local(file), 'utf8'), `previous:${file}`);
    assert.deepEqual(config.userPath, userPath);
  };
  return { ctx, config, events, checks, run, put, exists, remove, createProcess, previousIntact, recovered, prevPid, oldReceiptFile,
    freshInstall, uninstall, quitDesktop, release, stageOptions, userPath, waitingCli, exit: pid => entries.delete(pid) };
}

test('updates a running signed suite and records the actual Jcode and exact versions', async t => {
  const { ctx, config, events, checks, run } = fixture(t);
  const result = await run();
  assert.equal(result.Origin, 'pinned-release');
  assert.equal(result.PreviousVersion, oldVersion);
  assert.equal(result.PreviousJcode, jcodeVersion);
  assert.equal(result.Jcode, nextJcodeVersion);
  assert.notEqual(result.PreviousJcodeSha256, result.JcodeSha256);
  assert.equal(result.ReleaseTag, `runtime-v${nextVersion}`);
  assert.equal(result.LatestReleaseTag, result.ReleaseTag);
  assert.equal(result.ReleaseNotes, `${notesBase}/${result.ReleaseTag}`);
  assert.equal(result.UpdateCheck, 'updated');
  assert.equal(result.Daemon.version, nextVersion);
  assert.equal(result.Desktop.window, true);
  assert.equal(result.NoOp, false);
  assert.ok(config.registry.uninstall);
  assert.deepEqual(checks, { lookups: 1, plans: 1, stages: 1 });
  assert.deepEqual(events.filter(([action]) => action !== 'move').map(([action]) => action),
    ['probe-console', 'prerequisites', 'stop-daemon', 'registry-write', 'nsis', 'start', 'start']);
  // The staged payload (owner-only, made by stageRelease) is moved into place as it is.
  assert.ok(events.some(([action, from, to]) => action === 'move' && from === win32.join(ctx.stage, 'release', 'SAIRN') && to === ctx.runtimeDir));
});

test('the waiting CLI gets the verified update before only its retired image is cleaned up', async testContext => {
  const { ctx, events, run, waitingCli, oldReceiptFile, exists } = fixture(testContext);
  const { caller } = waitingCli();
  const installed = caller.path;
  const spawn = testContext.mock.method(childProcess, 'spawn', () => ({ once() {}, unref() {} }));
  assert.equal(JSON.parse(fs.readFileSync(oldReceiptFile)).initSkillDir, undefined);
  const result = await run();
  assert.deepEqual([result.Status, result.UpdateCheck, result.SkillRefresh, result.PreviousVersion, result.Version],
    ['verified', 'updated', 'confirmed', oldVersion, nextVersion]);
  assert.equal(JSON.parse(fs.readFileSync(oldReceiptFile)).initSkillDir, initSkillDir);
  assert.equal(fs.readFileSync(installed, 'utf8'), `${nextVersion}|signed`);
  assert.equal(fs.readFileSync(caller.path, 'utf8'), `${oldVersion}|old`);
  assert.ok(!events.some(([action, pid]) => ['stop-daemon', 'cleanup-desktop'].includes(action) && pid === caller.pid));
  assert.equal(spawn.mock.callCount(), 0);
  cleanupStage(ctx);
  assert.ok(!exists(ctx.stage));
  assert.ok(exists(caller.path));
  assert.equal(spawn.mock.callCount(), 1);
  assert.equal(spawn.mock.calls[0].arguments[1].at(-1), caller.path);
});

for (const failure of ['runtime move', 'desktop install']) {
  test(`restores the mapped CLI and legacy receipt after failed ${failure}`, async testContext => {
    const { ctx, config, run, waitingCli, recovered } = fixture(testContext, { running: false });
    const { caller } = waitingCli();
    const installed = caller.path;
    if (failure === 'runtime move') config.beforeMove = from => {
      if (from === ctx.runtimeDir) throw new Error('Directory locked.');
    };
    else config.installError = () => { throw Object.assign(new Error('NSIS failed.'), { installerExited: true }); };
    await assert.rejects(run(), /Previous suite verified; Daemon still stopped/);
    assert.equal(caller.path, installed);
    cleanupStage(ctx);
    recovered();
  });
}

test('unconfirmed cutover keeps the mapped CLI in the recovery backup', async testContext => {
  const { ctx, config, run, waitingCli, exists } = fixture(testContext);
  const { caller } = waitingCli();
  config.installError = () => { throw Object.assign(new Error('Unknown outcome.'), { installerUnconfirmed: true }); };
  await assert.rejects(run(), /Recovery is unconfirmed/);
  cleanupStage(ctx);
  assert.ok(caller.path.startsWith(`${ctx.recoveryDirectory}\\`));
  assert.equal(fs.readFileSync(caller.path, 'utf8'), `${oldVersion}|old`);
  assert.ok(exists(win32.join(ctx.recoveryDirectory, 'runtime', 'signed-build.json')));
});

test('a CLI restore collision keeps the parked image and never overwrites the new occupant', async testContext => {
  const { ctx, config, put, run, waitingCli } = fixture(testContext, { running: false });
  const { caller } = waitingCli();
  const installed = caller.path;
  config.beforeMove = from => {
    if (from !== ctx.runtimeDir) return;
    put(installed, 'unrelated');
    throw new Error('Directory locked.');
  };
  await assert.rejects(run(), /Recovery is unconfirmed.*Do not retry automatically/);
  assert.equal(fs.readFileSync(installed, 'utf8'), 'unrelated');
  assert.equal(fs.readFileSync(caller.path, 'utf8'), `${oldVersion}|old`);
});

for (const defect of ['unrelated parent', 'wrong owner', 'other session', 'other CLI', 'missing opt-in']) {
  test(`refuses a CLI exemption before shutdown for ${defect}`, async testContext => {
    const { createProcess, events, run, waitingCli, previousIntact } = fixture(testContext);
    const { caller, launcher } = waitingCli();
    if (defect === 'unrelated parent') launcher.parent++;
    if (defect === 'wrong owner') caller.owner = 'another-user';
    if (defect === 'other session') caller.session++;
    if (defect === 'other CLI') createProcess('sairn', caller.path);
    if (defect === 'missing opt-in') delete process.env.SAIRN_CLI_UPDATE;
    await assert.rejects(run(), /CLI|process identity/);
    assert.deepEqual(events, []);
    previousIntact();
  });
}

test('a different CLI appearing after preflight blocks the directory swap', async testContext => {
  const { config, createProcess, events, run, waitingCli } = fixture(testContext);
  const { caller } = waitingCli();
  config.beforeStop = () => createProcess('sairn', caller.path);
  await assert.rejects(run(), /Close other SAIRN CLI processes/);
  assert.ok(!events.some(([action]) => action === 'move'));
});

test('a reused waiting CLI PID is rejected before parking the file', async testContext => {
  const { config, events, run, waitingCli, recovered } = fixture(testContext);
  const { caller } = waitingCli();
  config.beforeStop = () => { caller.born = '30000'; };
  await assert.rejects(run(), /process identity.*Previous suite verified/);
  assert.ok(!events.some(([action]) => action === 'move'));
  recovered();
});

test('a CLI no-op does not park the executable or rewrite a legacy receipt', async testContext => {
  const { events, previousIntact, run, waitingCli } = fixture(testContext, { same: true });
  waitingCli();
  assert.equal((await run()).UpdateCheck, 'already-current');
  assert.deepEqual(events, []);
  previousIntact();
});

for (const same of [true, false]) {
  test(`refuses ${same ? 'a no-op' : 'an upgrade'} launched from an unmanaged CLI`, async testContext => {
    const { events, run, waitingCli, previousIntact } = fixture(testContext, { same });
    const { caller } = waitingCli();
    caller.path = 'C:\\Other\\sairn.exe';
    await assert.rejects(run(), /not the installed SAIRN CLI/);
    assert.deepEqual(events, []);
    previousIntact();
  });

  test(`rejects a shadowed CLI on PATH before ${same ? 'a no-op' : 'an upgrade'}`, async testContext => {
    const { ctx, config, events, previousIntact, put, run, userPath, waitingCli } = fixture(testContext, { same });
    waitingCli();
    config.userPath.machine = win32.join(ctx.windows.localAppData, 'Machine Tools');
    put(win32.join(config.userPath.machine, 'sairn.exe'), 'other');
    Object.assign(userPath, config.userPath);
    await assert.rejects(run(), /different sairn on PATH/);
    assert.deepEqual(events, []);
    previousIntact();
  });
}

test('a CLI update without a receipt never starts fresh setup', async testContext => {
  const { events, checks, run, waitingCli, oldReceiptFile, exists } = fixture(testContext, { withoutReceipt: true, running: false });
  waitingCli();
  await assert.rejects(run(), /installation receipt/);
  assert.deepEqual(events, []);
  assert.equal(checks.stages, 0);
  assert.equal(exists(oldReceiptFile), false);
});

test('a fresh install produces a release receipt that supports no-op and cutover', async testContext => {
  const { config, freshInstall, run, quitDesktop, oldReceiptFile } = fixture(testContext, {
    same: true, running: false, withoutReceipt: true,
  });
  assert.equal((await freshInstall()).Origin, 'pinned-release');
  const receipt = JSON.parse(fs.readFileSync(oldReceiptFile, 'utf8'));
  assert.equal(receipt.schema, 1);
  assert.equal(receipt.initSkillDir, initSkillDir);
  assert.equal(receipt.releaseTag, `runtime-v${oldVersion}`);
  assert.deepEqual(Object.keys(receipt.desktopPins).sort(), ['AppSha256', 'NoticeSha256', 'UninstallKey', 'UninstallerSha256']);
  assert.equal(receipt.sha256['uninstall.exe'], receipt.desktopPins.UninstallerSha256);
  assert.equal(receipt.sha256['licenses\\OFL-KaTeX.txt'], receipt.desktopPins.NoticeSha256);
  assert.equal((await run()).NoOp, true);

  quitDesktop();
  config.releaseVersion = nextVersion;
  const result = await run();
  assert.equal(result.NoOp, false);
  assert.equal(result.PreviousVersion, oldVersion);
  assert.equal(result.Version, nextVersion);
  assert.equal(result.Origin, 'pinned-release');
  const upgraded = JSON.parse(fs.readFileSync(oldReceiptFile, 'utf8'));
  assert.equal(upgraded.releaseTag, `runtime-v${nextVersion}`);
  assert.equal(upgraded.initSkillDir, initSkillDir);
});

test('a verified no-op keeps a stopped Daemon stopped', async testContext => {
  const { config, events, checks, run } = fixture(testContext, { running: false, stockInstalled: true });
  config.selectedVersion = oldVersion;
  const result = await run();
  assert.deepEqual([result.UpdateCheck, result.NoOp, result.Daemon], ['already-current', true, null]);
  assert.deepEqual(checks, { lookups: 1, plans: 0, stages: 0 });
  assert.deepEqual(events, []);
});

const otherJcode = 'jcode v1.6.0 (self-updated)|other';

test('the current release keeps an installed Jcode of another build that runs', async t => {
  const { ctx, events, checks, run, put } = fixture(t, { same: true });
  const jcode = win32.join(ctx.binDir, 'jcode.exe');
  put(jcode, otherJcode);
  const result = await run();
  assert.deepEqual([result.UpdateCheck, result.NoOp], ['already-current', true]);
  assert.equal(fs.readFileSync(jcode, 'utf8'), otherJcode);
  // The result names the Jcode that runs now, not the one the receipt recorded.
  assert.deepEqual([result.PreviousJcode, result.Jcode], [nextJcodeVersion, 'jcode v1.6.0 (self-updated)']);
  assert.equal(result.JcodeSha256, createHash('sha256').update(otherJcode).digest('hex'));
  assert.deepEqual(checks, { lookups: 1, plans: 0, stages: 0 });
  assert.ok(!events.some(([action]) => ['stop-daemon', 'start', 'nsis'].includes(action)));
});

test('a newer release keeps an installed Jcode of another build that runs', async t => {
  const { ctx, run, put } = fixture(t, { stockInstalled: true });
  const jcode = win32.join(ctx.binDir, 'jcode.exe');
  put(jcode, otherJcode);
  const result = await run();
  assert.deepEqual([result.UpdateCheck, result.Version, result.Jcode], ['updated', nextVersion, 'jcode v1.6.0 (self-updated)']);
  assert.equal(fs.readFileSync(jcode, 'utf8'), otherJcode);
});

for (const change of ['broken', 'missing']) {
  test(`the current release is repaired when its installed Jcode is ${change}`, async t => {
    const { ctx, events, checks, run, put, remove } = fixture(t, { same: true });
    const jcode = win32.join(ctx.binDir, 'jcode.exe');
    if (change === 'broken') put(jcode, 'not a Jcode|other');
    else remove(jcode);
    const result = await run();
    assert.deepEqual([result.UpdateCheck, result.NoOp, result.PreviousVersion, result.Version], ['repaired', false, oldVersion, oldVersion]);
    assert.equal(fs.readFileSync(jcode, 'utf8'), officialJcode);
    assert.equal(result.JcodeSha256, officialJcodeSha256);
    assert.deepEqual(checks, { lookups: 1, plans: 1, stages: 1 });
    assert.ok(['stop-daemon', 'nsis', 'start'].every(action => events.some(([name]) => name === action)));
  });

  test(`a newer release replaces a ${change} installed Jcode with the pinned one`, async t => {
    const { ctx, run, put, remove } = fixture(t, { stockInstalled: true });
    const jcode = win32.join(ctx.binDir, 'jcode.exe');
    if (change === 'broken') put(jcode, 'not a Jcode|other');
    else remove(jcode);
    const result = await run();
    assert.deepEqual([result.UpdateCheck, result.Version], ['updated', nextVersion]);
    assert.equal(fs.readFileSync(jcode, 'utf8'), officialJcode);
    assert.equal(result.JcodeSha256, officialJcodeSha256);
  });

  test(`a failed update over a ${change} installed Jcode still confirms its rollback`, async t => {
    const { ctx, config, exists, run, put, remove } = fixture(t, { stockInstalled: true, running: false });
    const jcode = win32.join(ctx.binDir, 'jcode.exe');
    if (change === 'broken') put(jcode, 'not a Jcode|other');
    else remove(jcode);
    config.installError = () => { throw Object.assign(new Error('Desktop installer exited 2.'), { installerExited: true }); };
    await assert.rejects(run(), /installer exited 2.*Previous suite verified; Daemon still stopped/);
    assert.equal(ctx.recoveryDirectory, null);
    assert.equal(exists(jcode), change === 'broken');
  });
}

for (const [state, selectedVersion, expected] of [
  ['tag is equal', oldVersion, 'already-current'], ['tag is older', '1.1.99', 'installed-newer'],
]) {
  test(`verified no-op without downloads or mutation when ${state}`, async testContext => {
    const { config, checks, events, run, oldReceiptFile, prevPid, previousIntact } = fixture(testContext, { same: true });
    config.selectedVersion = selectedVersion;
    const receiptMtime = fs.lstatSync(oldReceiptFile, { bigint: true }).mtimeNs;
    const result = await run();
    assert.equal(result.NoOp, true);
    assert.equal(result.UpdateCheck, expected);
    assert.equal(result.LatestReleaseTag, selectedVersion && `runtime-v${selectedVersion}`);
    assert.equal(result.ReleaseNotes, null);
    assert.equal(result.Version, oldVersion);
    assert.equal(result.Daemon.pid, prevPid);
    assert.equal(fs.lstatSync(oldReceiptFile, { bigint: true }).mtimeNs, receiptMtime);
    assert.deepEqual(checks, { lookups: 1, plans: 0, stages: 0 });
    assert.deepEqual(events, []);
    previousIntact();
  });
}

test('compares versions numerically before planning a newer release', async testContext => {
  const { config, run } = fixture(testContext, { running: false });
  config.releaseVersion = '1.2.10';
  const result = await run();
  assert.equal(result.UpdateCheck, 'updated');
  assert.equal(result.Version, '1.2.10');
});

test('resumes an unreceipted install only when its files match the latest release', async testContext => {
  const { ctx, checks, events, exists, oldReceiptFile, run, put } = fixture(testContext, { withoutReceipt: true, same: true, running: false });
  const original = fs.readFileSync(ctx.runtimeExe, 'utf8');
  put(ctx.runtimeExe, `${oldVersion}|tampered`);
  await assert.rejects(run(), /installed agent-social-runtime\.exe does not match this release/);
  assert.deepEqual(events, []);
  assert.equal(exists(oldReceiptFile), false);
  assert.equal(fs.readFileSync(ctx.runtimeExe, 'utf8'), `${oldVersion}|tampered`);

  put(ctx.runtimeExe, original);
  const result = await run();
  assert.equal(result.UpdateCheck, 'installed-from-release');
  assert.equal(result.Version, oldVersion);
  assert.deepEqual(checks, { lookups: 2, plans: 2, stages: 2 });
  assert.ok(exists(oldReceiptFile));
  assert.ok(!events.some(([action]) => ['move', 'nsis', 'path-write'].includes(action)));
});

for (const [field, message, plans, stages] of [
  ['latestError', 'Invalid release pin: version must be a stable SemVer.', 0, 0],
  ['planError', 'No pinned official Jcode executable for Windows x64.', 1, 0],
  ['stageError', 'Could not download sairn-runtime-windows-x64.zip from any release location.', 1, 1],
]) {
  test(`stops without changes on ${message}`, async testContext => {
    const { config, ctx, checks, events, run, previousIntact } = fixture(testContext, { running: false });
    config[field] = new Error(message);
    await assert.rejects(run(), { message });
    assert.deepEqual(checks, { lookups: 1, plans, stages });
    assert.deepEqual(events, []);
    assert.equal(ctx.recoveryDirectory, undefined);
    previousIntact();
  });
}

test('an incomplete newer release stops without mutation', async testContext => {
  const { config, ctx, checks, events, run, previousIntact } = fixture(testContext, { running: false });
  config.release = false;
  await assert.rejects(run(), /Incomplete published platform package/);
  assert.deepEqual(checks, { lookups: 1, plans: 1, stages: 0 });
  assert.deepEqual(events, []);
  assert.equal(ctx.recoveryDirectory, undefined);
  previousIntact();
});

test('a confirmed installer error before receipt restores a stopped suite without starting it', async t => {
  const { config, events, run, recovered } = fixture(t, { running: false });
  config.installError = () => { throw Object.assign(new Error('Desktop installer exited 2.'), { installerExited: true }); };
  await assert.rejects(run(), /installer exited 2.*Previous suite verified; Daemon still stopped/);
  recovered();
  assert.ok(!events.some(([action]) => ['start', 'stop-daemon'].includes(action)));
});

for (const running of [false, true]) {
  test(`a refused NSIS launch restores the previous ${running ? 'running' : 'stopped'} suite`, async t => {
    const { config, events, run, recovered } = fixture(t, { running });
    config.installError = () => {
      throw Object.assign(new Error('Windows refused to launch NSIS.'), { installerNotStarted: true });
    };
    await assert.rejects(run(), /refused to launch NSIS.*Previous suite verified/);
    recovered();
    assert.deepEqual(events.filter(([action]) => action === 'start').map(([, name, version]) => [name, version]),
      running ? [[runtime, oldVersion]] : []);
  });
}

test('a failed update restores SAIRN registry values that changed meanwhile', async t => {
  for (const when of ['nsis', 'promotion']) {
    const { config, run, recovered } = fixture(t, { running: false });
    const fail = () => {
      config.registry.product.values.push({ name: 'Installer Language', kind: 'String', value: '1033' });
      throw Object.assign(new Error(`The ${when} step failed.`), { installerNotStarted: true });
    };
    if (when === 'nsis') config.installError = fail;
    else config.beforePromote = fail;
    await assert.rejects(run(), new RegExp(`${when} step failed.*Previous suite verified; Daemon still stopped`));
    recovered();
  }
});

test('rollback never overwrites a Desktop that appeared during the update', async t => {
  const { ctx, config, exists, put, run } = fixture(t, { running: false });
  config.installError = () => {
    put(ctx.desktopExe, 'not the new installer');
    throw Object.assign(new Error('Windows refused to launch NSIS.'), { installerNotStarted: true });
  };
  await assert.rejects(run(), /Recovery is unconfirmed.*Do not retry automatically/);
  assert.equal(fs.readFileSync(ctx.desktopExe, 'utf8'), 'not the new installer');
  assert.ok(exists(win32.join(ctx.recoveryDirectory, 'desktop', `${desktop}.exe`)));
});

test('rollback never overwrites a Runtime path that appeared during the update', async t => {
  const { ctx, config, events, exists, put, run } = fixture(t, { running: false });
  const unrelated = win32.join(ctx.runtimeDir, 'unrelated.txt');
  config.beforePromote = () => {
    put(unrelated, 'keep');
    throw new Error('Runtime promotion failed.');
  };
  await assert.rejects(run(), /Recovery is unconfirmed.*Runtime restore path is occupied/);
  assert.equal(fs.readFileSync(unrelated, 'utf8'), 'keep');
  assert.ok(exists(win32.join(ctx.recoveryDirectory, 'runtime', 'signed-build.json')));
  assert.ok(exists(win32.join(ctx.recoveryDirectory, 'desktop', `${desktop}.exe`)));
  assert.ok(!events.some(([action]) => action === 'nsis'));
});

test('a rejected signed payload is reported after the previous stopped suite was verified', async t => {
  const { ctx, config, events, put, run, recovered } = fixture(t, { running: false });
  config.installError = candidate => {
    put(ctx.desktopExe, `${candidate.version}|signed`);
    throw Object.assign(new Error('Desktop payload was rejected.'), { installerExited: true });
  };
  await assert.rejects(run(), /Desktop payload was rejected.*Previous suite verified; Daemon still stopped/);
  recovered();
});

test('an ordinary Jcode version probe exit rejects the candidate before cutover', async t => {
  const { config, events, run, previousIntact } = fixture(t, { running: false });
  config.releaseProbe = name => name === 'jcode' ? 2 : null;
  await assert.rejects(run(), /jcode version probe failed \(exit 2\)/);
  assert.ok(!events.some(([action]) => action === 'nsis'));
  previousIntact();
});

for (const failure of [1260, 0xc0000428, Object.assign(new Error('spawn unconfirmed'), { processError: true })]) {
  test(`a failed staged version probe (${failure}) does not shut anything down`, async t => {
    const { config, events, run } = fixture(t);
    config.releaseProbe = () => failure;
    await assert.rejects(run(), /version probe failed|spawn unconfirmed/);
    assert.deepEqual(events, []);
  });
}

for (const start of [{ startError: 193 }, { startError: 1260 }, { exitCode: -1073740760 }]) {
  test(`candidate launch outcome ${JSON.stringify(start)} rolls back`, async t => {
    const { config, run, recovered } = fixture(t, { running: false });
    config.startOutcome = (item, family) => item.name === desktop && family === 'signed' ? start : null;
    await assert.rejects(run(), /Previous suite verified; Daemon still stopped/);
    recovered();
  });
}

test('rolls back the failed candidate Desktop with no HWND and restarts the previous Daemon', async t => {
  const { config, events, prevPid, run } = fixture(t);
  config.nextDesktopWindow = false;
  let time = Date.now();
  t.mock.method(Date, 'now', () => (time += 31_000));
  await assert.rejects(run(), /did not open a window.*Previous suite verified; Daemon running/);
  const firstDesktop = events.find(([action, name]) => action === 'start' && name === desktop);
  assert.deepEqual(events.filter(([action]) => action === 'cleanup-desktop'), [['cleanup-desktop', firstDesktop[3], false]]);
  assert.notEqual(events.find(([action, name, version]) => action === 'start' && name === runtime && version === oldVersion)[3], prevPid);
});

test('an updater that cannot confirm its original Ctrl+C never infers rollback from the still-live PID', async t => {
  const { config, ctx, events, prevPid, run } = fixture(t);
  config.stopOutcome = 'unconfirmed';
  await assert.rejects(run(), /Recovery is unconfirmed.*original Daemon shutdown.*Do not retry automatically/);
  assert.ok(ctx.recoveryDirectory);
  assert.deepEqual(events.at(-1), ['stop-daemon', prevPid, 'unconfirmed']);
});

// The lock is taken by a tiny owner context: this fixture's PowerShell mock does not answer process lookups.
function takeLock(ctx) {
  const owner = { ps: () => '555' };
  acquireLock(owner, win32.join(ctx.windows.localAppData, 'sairn-install.lock'));
  ctx.lock = owner.lock;
  return owner.lock.path;
}

function interruptedSetup(context, options) {
  const suite = fixture(context, options);
  const { ctx, put, config } = suite;
  const lock = win32.join(ctx.windows.localAppData, 'sairn-install.lock');
  const stage = win32.join(ctx.windows.localAppData, 'sairn-install-bc2cdeef-e19f-4995-8866-a714762ca70b');
  const recovery = win32.join(stage, 'previous-for-release');
  const record = JSON.stringify({ pid: 4242, born: '123', recovery });
  put(lock, record);
  const snapshot = win32.join(recovery, 'desktop-registry.json');
  put(snapshot, JSON.stringify(config.registry));
  const original = ctx.ps;
  ctx.ps = (command, params, settings) => {
    if (params?.SAIRN_LOCK_PID) return params.SAIRN_LOCK_PID === '4242' ? config.owner ?? 'missing' : '555';
    return original(command, params, settings);
  };
  return { ...suite, lock, record, snapshot, recovery, acquire: () => acquireLock(ctx, lock, suite.release) };
}

test('an explicit update verifies an intact old suite behind a legacy recovery lock and upgrades it', async context => {
  const { ctx, acquire, lock, snapshot, events, run, exists, waitingCli } = interruptedSetup(context);
  waitingCli();
  acquire();
  assert.deepEqual(events, []);
  const result = await run();
  assert.equal(result.UpdateCheck, 'updated');
  assert.equal(result.Recovery, 'verified-existing');
  releaseLock(ctx);
  assert.ok(!exists(lock) && exists(snapshot));
});

async function interruptedReplacement(context) {
  const suite = interruptedSetup(context);
  const { ctx, run, recovery, config } = suite;
  const previousRegistry = fs.readFileSync(win32.join(recovery, 'desktop-registry.json'));
  const installed = await run();
  fs.rmSync(recovery, { recursive: true });
  fs.renameSync(win32.join(ctx.stage, 'previous-for-release'), recovery);
  assert.deepEqual(fs.readFileSync(win32.join(recovery, 'desktop-registry.json')), previousRegistry);
  config.owner = '456';
  return { ...suite, installed };
}

test('a completed replacement can be verified on the next invocation without restarting its Daemon', async context => {
  const { ctx, acquire, run, events, recovery, lock, exists, installed } = await interruptedReplacement(context);
  const before = events.length;
  acquire();
  const current = await run();
  assert.equal(current.UpdateCheck, 'already-current');
  assert.equal(current.Recovery, 'verified-existing');
  assert.equal(current.Daemon.pid, installed.Daemon.pid);
  assert.equal(events.length, before);
  releaseLock(ctx);
  assert.ok(!exists(lock) && exists(win32.join(recovery, 'runtime', 'signed-build.json')));
});

test('an interrupted update before file replacement can continue from a stopped old suite', async context => {
  const { ctx, acquire, run, events } = interruptedSetup(context, { running: false });
  acquire();
  assert.deepEqual(events, []);
  assert.equal((await run()).UpdateCheck, 'updated');
  releaseLock(ctx);
});

test('a later pinned release can upgrade a verified replacement with the old CLI parked separately', async context => {
  const { ctx, config, events, run, quitDesktop, waitingCli, acquire, lock, recovery, exists } = await interruptedReplacement(context);
  const parked = win32.join(recovery, 'sairn.exe');
  fs.renameSync(win32.join(recovery, 'runtime', 'bin', 'sairn.exe'), parked);
  config.releaseVersion = '1.2.5';
  quitDesktop();
  waitingCli();
  const before = events.length;
  acquire();
  assert.equal(events.length, before);
  const result = await run();
  assert.equal(result.Recovery, 'verified-existing');
  assert.equal(result.UpdateCheck, 'updated');
  assert.equal(result.PreviousVersion, nextVersion);
  assert.equal(result.Version, config.releaseVersion);
  releaseLock(ctx);
  assert.ok(!exists(lock));
  assert.equal(fs.readFileSync(parked, 'utf8'), `${oldVersion}|old`);
});

for (const [failure, change, expected] of [
  ['no Daemon', suite => suite.exit(suite.installed.Daemon.pid), /Daemon/],
  ['missing previous receipt', suite => suite.remove(win32.join(suite.recovery, 'runtime', 'signed-build.json')), /backup|receipt/i],
  ['damaged previous Desktop', suite => suite.put(win32.join(suite.recovery, 'desktop', `${desktop}.exe`), 'other'), /desktop/i],
  ['wrong parked CLI', suite => suite.put(win32.join(suite.recovery, 'sairn.exe'), 'wrong'), /sairn.exe/],
  ['mismatched pin', suite => { suite.config.pinnedDesktop.AppSha256 = 'a'.repeat(64); }, /pin/i],
  ['missing previous files', suite => {
    for (const name of ['runtime', 'desktop']) fs.rmSync(win32.join(suite.recovery, name), { recursive: true });
  }, /backup|registry/i],
]) {
  test(`a replacement with ${failure} is not mistaken for a finished update`, async context => {
    const suite = await interruptedReplacement(context);
    change(suite);
    const before = suite.events.length;
    assert.throws(suite.acquire, error => {
      assert.match(error.message, /Recovery is unconfirmed/);
      assert.match(error.message, expected);
      return true;
    });
    assert.equal(suite.events.length, before);
    assert.equal(fs.readFileSync(suite.lock, 'utf8'), suite.record);
    assert.ok(suite.exists(suite.snapshot));
  });
}

for (const recovery of ['', null, 12, 'C:\\elsewhere\\previous-for-release']) {
  test(`an invalid recovery path (${recovery}) cannot be reclaimed or bypassed by setup`, context => {
    const { ctx, lock, record, acquire, events } = interruptedSetup(context);
    const malformed = JSON.stringify({ ...JSON.parse(record), recovery });
    fs.writeFileSync(lock, malformed);
    assert.throws(() => acquireLock(ctx, lock), /Do not retry automatically/);
    assert.throws(acquire, /Recovery is unconfirmed.*backup/i);
    assert.equal(fs.readFileSync(lock, 'utf8'), malformed);
    assert.deepEqual(events, []);
  });
}

test('a live updater is busy, not a recovery candidate', context => {
  const { config, lock, record, acquire, events } = interruptedSetup(context);
  config.owner = '123';
  assert.throws(acquire, /Another SAIRN setup is running/);
  assert.equal(fs.readFileSync(lock, 'utf8'), record);
  assert.deepEqual(events, []);
});

for (const [reason, change, expected] of [
  ['missing receipt', suite => suite.remove(suite.oldReceiptFile), /receipt/i],
  ['uncertain owner', suite => { suite.config.owner = 'unknown'; }, /owner/],
  ['unexpected CLI', suite => suite.createProcess('sairn', win32.join(suite.ctx.binDir, 'sairn.exe')), /CLI/],
  ['partial move', suite => suite.put(win32.join(suite.recovery, 'sairn.exe'), 'parked'), /backup/i],
  ['changed old registry', suite => { suite.config.registry.product.values.push({ name: 'Installer Language', kind: 'String', value: '1033' }); }, /registry/i],
  ['mixed Worker', suite => suite.put(win32.join(suite.ctx.binDir, 'agent-social-worker.exe'), `${oldVersion}|different`), /worker/i],
  ['missing Desktop', suite => suite.remove(suite.ctx.desktopExe), /Desktop/],
  ['missing registry evidence', suite => suite.remove(suite.snapshot), /backup/i],
  ['foreign Worker', suite => suite.createProcess('agent-social-worker', win32.join(suite.ctx.binDir, 'agent-social-worker.exe')), /Worker/],
  ['invalid registry', suite => { suite.config.registry.product = null; }, /registry/i],
]) {
  test(`an interrupted update preserves the lock and makes no changes on ${reason}`, context => {
    const suite = interruptedSetup(context);
    change(suite);
    assert.throws(suite.acquire, error => {
      assert.match(error.message, /Recovery is unconfirmed/);
      assert.match(error.message, expected);
      return true;
    });
    assert.deepEqual(suite.events, []);
    assert.equal(fs.readFileSync(suite.lock, 'utf8'), suite.record);
    assert.ok(suite.exists(suite.recovery));
  });
}

test('a competing replacement of the recovery record cannot be reclaimed', context => {
  const { ctx, acquire, lock, record, events } = interruptedSetup(context);
  const original = ctx.ps;
  const other = record.replace('4242', '4321');
  ctx.ps = (command, params, settings) => {
    if (settings?.operation === 'read-registry') fs.writeFileSync(lock, other);
    return original(command, params, settings);
  };
  assert.throws(acquire, /lock changed/);
  assert.equal(ctx.recoveryVerified, undefined);
  assert.equal(fs.readFileSync(lock, 'utf8'), other);
  assert.deepEqual(events, []);
});

test('a failed recovery marker write cannot truncate the setup lock or start replacement', async context => {
  const { ctx, run, events, previousIntact } = fixture(context);
  const lock = takeLock(ctx);
  const original = fs.readFileSync(lock, 'utf8');
  const rename = fs.renameSync;
  context.mock.method(fs, 'renameSync', (from, to) => {
    if (to === lock) throw new Error('Recovery marker write interrupted.');
    return rename(from, to);
  });
  await assert.rejects(run(), /marker write interrupted/);
  assert.equal(fs.readFileSync(lock, 'utf8'), original);
  assert.ok(!events.some(([action]) => ['stop-daemon', 'move', 'nsis'].includes(action)));
  previousIntact();
});

test('a different lock owner is never overwritten during cutover or cleanup', async context => {
  const { ctx, run, events, previousIntact } = fixture(context);
  const lock = takeLock(ctx);
  const other = JSON.stringify({ pid: 4321, born: '1122' });
  fs.writeFileSync(lock, other);
  await assert.rejects(run(), /lock changed/);
  assert.throws(() => releaseLock(ctx), /lock changed/);
  assert.equal(fs.readFileSync(lock, 'utf8'), other);
  assert.ok(!events.some(([action]) => ['stop-daemon', 'move', 'nsis'].includes(action)));
  previousIntact();
});

test('the setup lock names the backup before the update changes anything, and a killed run leaves it', async t => {
  const { ctx, config, run } = fixture(t);
  const lock = takeLock(ctx);
  let atStop;
  config.beforeStop = () => { atStop = JSON.parse(fs.readFileSync(lock, 'utf8')); };
  config.stopOutcome = 'unconfirmed';
  await assert.rejects(run(), /Recovery is unconfirmed/);
  releaseLock(ctx);
  assert.deepEqual(atStop, { pid: process.pid, born: '555', recovery: ctx.recoveryDirectory });
  assert.deepEqual(JSON.parse(fs.readFileSync(lock, 'utf8')), atStop);
  assert.throws(() => acquireLock({ ps: () => '' }, lock), /previous suite may need to be restored from .*previous-for-release/);
});

for (const operation of ['move-directory', 'start-daemon', 'start-desktop']) {
  test(`a PowerShell timeout after ${operation} retains the lock and backup without retrying or rolling back`, async testContext => {
    const { ctx, exists, run } = fixture(testContext);
    const lock = takeLock(ctx);
    const original = ctx.ps;
    const operations = [];
    ctx.ps = (command, params, options) => {
      const result = original(command, params, options);
      operations.push(options.operation);
      if (options.operation === operation) {
        throw Object.assign(new Error('Could not run powershell.exe (ETIMEDOUT).'), { processError: true, code: 'ETIMEDOUT' });
      }
      return result;
    };
    await assert.rejects(run(), /ETIMEDOUT.*Recovery is unconfirmed.*Do not retry automatically/);
    cleanupStage(ctx);
    releaseLock(ctx);
    assert.equal(operations.indexOf(operation), operations.length - 1);
    const backup = win32.join(ctx.stage, 'previous-for-release');
    assert.equal(JSON.parse(fs.readFileSync(lock, 'utf8')).recovery, backup);
    assert.ok(exists(win32.join(backup, 'desktop-registry.json')));
    assert.ok(exists(win32.join(backup, 'runtime', 'signed-build.json')));
  });
}

test('a confirmed update or rollback releases the setup lock that named the backup', async t => {
  for (const fail of [false, true]) {
    const { ctx, config, exists, run } = fixture(t);
    const lock = takeLock(ctx);
    let during;
    config.beforeStop = () => { during = JSON.parse(fs.readFileSync(lock, 'utf8')).recovery; };
    if (fail) config.installError = () => { throw Object.assign(new Error('Desktop installer exited 2.'), { installerExited: true }); };
    await (fail ? assert.rejects(run(), /Previous suite verified/) : run());
    assert.match(during, /previous-for-release$/);
    releaseLock(ctx);
    assert.equal(exists(lock), false);
  }
});

test('a console that becomes shared after preflight does not receive Ctrl+C', async t => {
  const { config, events, run, recovered } = fixture(t);
  config.stopOutcome = 'not-sent';
  await assert.rejects(run(), /No signal was sent.*Previous suite verified/);
  recovered();
  assert.ok(!events.some(([action]) => ['move', 'start'].includes(action)));
});

test('an unconfirmed NSIS wait retains the previous install and registry evidence', async t => {
  const { ctx, config, events, exists, run } = fixture(t, { running: false });
  config.installError = () => { throw Object.assign(new Error('NSIS did not confirm exit.'), { installerUnconfirmed: true }); };
  await assert.rejects(run(), /Recovery is unconfirmed.*Do not retry automatically/);
  assert.ok(exists(win32.join(ctx.recoveryDirectory, 'desktop-registry.json')));
  assert.ok(exists(win32.join(ctx.recoveryDirectory, 'runtime', 'signed-build.json')));
  assert.ok(exists(win32.join(ctx.recoveryDirectory, 'desktop', `${desktop}.exe`)));
  assert.ok(!events.some(([action, from, to]) => action === 'move' &&
    (from.startsWith(ctx.recoveryDirectory) || to.includes('candidate-'))));
});

test('an update without a SAIRN receipt is the same fresh setup as --install', async t => {
  const { ctx, config, events, exists, oldReceiptFile, run, uninstall } = fixture(t, { withoutReceipt: true, running: false });
  uninstall();
  const result = await run();
  assert.deepEqual([result.UpdateCheck, result.NoOp, result.PreviousVersion, result.Version], ['installed-from-release', false, null, nextVersion]);
  assert.equal(result.Daemon.version, nextVersion);
  assert.equal(result.Desktop.window, true);
  assert.equal(JSON.parse(fs.readFileSync(oldReceiptFile, 'utf8')).version, nextVersion);
  assert.equal(config.registry.uninstall.values.find(entry => entry.name === 'DisplayVersion').value, nextVersion);
  assert.ok(exists(ctx.runtimeExe));
  assert.ok(events.some(([action, from, to]) => action === 'move' && from === win32.join(ctx.stage, 'release', 'SAIRN') && to === ctx.runtimeDir));
  assert.deepEqual(events.filter(([action]) => ['stop-daemon', 'registry-write'].includes(action)), []);
});

test('setup keeps a user PATH that changed while it ran and puts the SAIRN bin first', async t => {
  const { ctx, config, events, run, uninstall, userPath } = fixture(t, { withoutReceipt: true, running: false });
  uninstall();
  config.userPath.raw = config.userPath.expanded = 'C:\\Tools';
  config.startOutcome = item => {
    if (item.name === desktop) config.userPath.raw = config.userPath.expanded = 'C:\\Tools;C:\\Added';
  };
  await run();
  const expected = `${ctx.binDir};C:\\Tools;C:\\Added`;
  assert.deepEqual(events.filter(([action]) => action === 'path-write'), [['path-write', expected]]);
  assert.equal(config.userPath.kind, 'ExpandString');
  Object.assign(userPath, config.userPath);
});

test('other sairn and jcode commands on PATH do not block setup, and PathCommands reports what a new terminal finds', async t => {
  const { ctx, config, put, run, uninstall, userPath } = fixture(t, { withoutReceipt: true, running: false });
  uninstall();
  const machineTools = win32.join(ctx.windows.localAppData, 'Machine Tools');
  const userTools = win32.join(ctx.windows.localAppData, 'User Tools');
  for (const file of [win32.join(machineTools, 'sairn.exe'), win32.join(machineTools, 'jcode.exe'), win32.join(userTools, 'jcode.exe')]) put(file, 'other');
  config.userPath.machine = machineTools;
  config.userPath.raw = config.userPath.expanded = userTools;
  const result = await run();
  assert.equal(result.UpdateCheck, 'installed-from-release');
  assert.equal(config.userPath.raw, `${ctx.binDir};${userTools}`);
  assert.deepEqual(result.PathCommands, { sairn: win32.join(machineTools, 'sairn.exe'), jcode: win32.join(machineTools, 'jcode.exe') });
  Object.assign(userPath, config.userPath);
});

for (const same of [false, true]) {
  test(`a ${same ? 'no-op' : 'release'} update does not refuse another jcode first on the machine PATH`, async t => {
    const { ctx, config, put, run, userPath } = fixture(t, { same });
    const machineTools = win32.join(ctx.windows.localAppData, 'Machine Tools');
    put(win32.join(machineTools, 'jcode.exe'), 'other');
    config.userPath.machine = machineTools;
    const result = await run();
    assert.equal(result.UpdateCheck, same ? 'already-current' : 'updated');
    assert.deepEqual(result.PathCommands, { sairn: win32.join(ctx.binDir, 'sairn.exe'), jcode: win32.join(machineTools, 'jcode.exe') });
    Object.assign(userPath, config.userPath);
  });
}

test('offers the installed jcode.exe and the jcode on PATH to staging', async t => {
  const { ctx, config, put, run, stageOptions, uninstall, userPath } = fixture(t, { withoutReceipt: true, running: false });
  uninstall();
  const tools = win32.join(ctx.windows.localAppData, 'Tools');
  put(win32.join(tools, 'jcode.exe'), 'a jcode on PATH');
  config.userPath.raw = config.userPath.expanded = tools;
  await run();
  assert.deepEqual(stageOptions, [{ jcode: [win32.join(ctx.binDir, 'jcode.exe'), win32.join(tools, 'jcode.exe')] }]);
  Object.assign(userPath, config.userPath);
});

test('an update without a SAIRN receipt does not start a Daemon beside an unknown Runtime', async t => {
  const { createProcess, events, run, uninstall } = fixture(t, { withoutReceipt: true, running: false });
  uninstall();
  createProcess(runtime, 'C:\\Other\\agent-social-runtime.exe');
  await assert.rejects(run(), /Close the existing Daemon|Runtime process is present without verified IPC/);
  assert.ok(!events.some(([action]) => ['start', 'stop-daemon', 'nsis'].includes(action)));
});

for (const registeredOnly of [false, true]) {
  test(`an update without a SAIRN receipt never overwrites an existing ${registeredOnly ? 'registered' : 'installed'} Desktop`, async t => {
    const { ctx, config, events, exists, run, uninstall } = fixture(t, { withoutReceipt: true, running: false });
    uninstall({ keepDesktop: true });
    if (registeredOnly) fs.renameSync(ctx.desktopDir, win32.join(ctx.windows.localAppData, 'fixture-unused-desktop'));
    const registry = structuredClone(config.registry);
    await assert.rejects(run(), /differs from the release/);
    assert.deepEqual(events, []);
    assert.deepEqual(config.registry, registry);
    assert.equal(exists(ctx.desktopExe), !registeredOnly);
    assert.ok(!exists(ctx.runtimeDir));
  });
}

for (const defect of ['shared console', 'other Desktop', 'unknown Worker', 'bad registry']) {
  test(`refuses a release update before any change for ${defect}`, async t => {
    const { config, ctx, events, checks, createProcess, run } = fixture(t);
    if (defect === 'shared console') config.console = false;
    if (defect === 'other Desktop') createProcess(desktop, ctx.desktopExe);
    if (defect === 'unknown Worker') createProcess('agent-social-worker', 'C:\\Other\\agent-social-worker.exe');
    if (defect === 'bad registry') config.registry.product.values.push({ name: 'foreign', kind: 'String', value: 'data' });
    const messages = {
      'shared console': /dedicated console/, 'other Desktop': /Quit SAIRN Desktop from the tray/, 'unknown Worker': /process identity/,
      'bad registry': /product registry is not the fixed per-user installation/,
    };
    await assert.rejects(run(), messages[defect]);
    assert.ok(!events.some(([action]) => action !== 'probe-console'));
    assert.ok(checks.stages <= 1);
  });
}

test('offers the installed jcode.exe to staging, which keeps it while it runs', async t => {
  const { ctx, run, stageOptions } = fixture(t, { stockInstalled: true });
  await run();
  assert.deepEqual(stageOptions, [{ jcode: [win32.join(ctx.binDir, 'jcode.exe')] }]);
});

test('reports already-current only after a confirmed refresh', async t => {
  const { events, run } = fixture(t, { same: true });
  const unconfirmed = await run('unconfirmed');
  assert.deepEqual([unconfirmed.UpdateCheck, unconfirmed.NoOp, unconfirmed.SkillRefresh], ['current-unconfirmed', true, 'unconfirmed']);
  const confirmed = await run('confirmed');
  assert.deepEqual([confirmed.UpdateCheck, confirmed.SkillRefresh], ['already-current', 'confirmed']);
  assert.ok(!events.some(([action]) => ['stop-daemon', 'start', 'nsis'].includes(action)));
});
