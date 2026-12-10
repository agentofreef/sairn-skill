'use strict';

const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const fs = require('node:fs');
const { tmpdir } = require('node:os');
const { join, win32 } = require('node:path');
const { test } = require('node:test');
const { hash } = require('../skills/sairn-init/scripts/windows-host.cjs');
const { install, receiptFiles, update } = require('../skills/sairn-init/scripts/install-windows.cjs');
const { rejected } = require('../skills/sairn-init/scripts/windows-release.cjs');

const oldVersion = '1.2.3';
const nextVersion = '1.2.4';
const oldCommit = 'a'.repeat(40);
const nextCommit = 'b'.repeat(40);
const jcodeVersion = 'jcode v1.4.0-sairn.1';
const jcodeTag = 'v1.5.0';
const nextJcodeVersion = `jcode ${jcodeTag} (abcdef0)`;
const officialJcode = `${nextJcodeVersion}|upstream`;
const officialJcodeSha256 = createHash('sha256').update(officialJcode).digest('hex');
const binFiles = ['sairn.exe', 'agent-social-runtime.exe', 'agent-social-worker.exe', 'jcode.exe'];
const runtime = 'agent-social-runtime';
const desktop = 'sairn-desktop';
const notesBase = 'https://github.com/agentofreef/sairn-skill/releases/tag';

function fixture(t, { oldSigned = true, running = true, same = false, stockInstalled = same, withoutReceipt = false, hashOnly = false } = {}) {
  const scratch = fs.mkdtempSync(join(tmpdir(), 'sairn-update-'));
  let assertPreserved;
  t.after(() => {
    try { assertPreserved?.(); }
    finally { fs.rmSync(scratch, { recursive: true, force: true }); }
  });
  const localAppData = 'C:\\Users\\Fixture Name\\AppData\\Local';
  const path = (...parts) => win32.join(localAppData, ...parts);
  const local = file => typeof file === 'string' && file.startsWith(`${localAppData}\\`)
    ? join(scratch, ...file.slice(localAppData.length + 1).split('\\')) : file;
  for (const method of ['readdirSync', 'lstatSync', 'readFileSync', 'writeFileSync', 'renameSync']) {
    const original = fs[method];
    t.mock.method(fs, method, (file, ...args) => original(local(file), ...(method === 'renameSync' ? [local(args[0])] : args)));
  }
  const makeDir = file => fs.mkdirSync(local(file), { recursive: true });
  const put = (file, text) => { makeDir(win32.dirname(file)); fs.writeFileSync(file, text); };
  const exists = file => fs.existsSync(local(file));
  const digest = file => hash(local(file));
  const ctx = {
    arch: 'x64', windows: { localAppData, userSid: 'fixture-sid', sessionId: 1 },
    plan: { source: { enabled: true, tag: `source-v${nextVersion}`, commit: nextCommit }, jcode: {
      tag: jcodeTag, targets: { 'windows-x64': { name: 'jcode-windows-x86_64.exe', size: 160230912, sha256: officialJcodeSha256, binary_sha256: officialJcodeSha256 } },
    } },
    stage: path('update-stage'), programs: path('Programs'), runtimeDir: path('Programs', 'SAIRN'),
    desktopDir: path('SAIRN'), desktopExe: path('SAIRN', `${desktop}.exe`), stateDir: path('agent-social', 'runtime'),
    binDir: path('Programs', 'SAIRN', 'bin'), runtimeExe: path('Programs', 'SAIRN', 'bin', `${runtime}.exe`),
    checkPath(file, { missing, ownerOnly, privateFile } = {}) {
      if (!exists(file) && missing) return false;
      const stat = fs.lstatSync(file);
      assert.ok(!stat.isSymbolicLink(), 'must not follow a fixture link');
      if (ownerOnly) assert.ok(stat.isDirectory());
      if (privateFile) assert.ok(stat.isFile());
      return true;
    },
    newPrivate(file) { assert.ok(!exists(file)); fs.mkdirSync(local(file)); },
    hash: digest,
    assertNative(file) { assert.ok(fs.lstatSync(file).isFile()); },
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
  function writeDesktop(dir, suiteVersion, signed, family) {
    put(win32.join(dir, `${desktop}.exe`), `${suiteVersion}|${family}`);
    put(win32.join(dir, 'licenses', 'OFL-KaTeX.txt'), `${suiteVersion}|notice`);
    if (signed) put(win32.join(dir, 'uninstall.exe'), `${suiteVersion}|uninstaller`);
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
  const originalRegistry = makeRegistry(oldVersion, oldSigned);
  const userPath = { raw: ctx.binDir, expanded: ctx.binDir, kind: 'ExpandString', machine: 'C:\\Windows\\System32' };
  const signer = 'c'.repeat(64);
  function desktopPins(dir) {
    return {
      UninstallKey: 'SAIRN', AppSha256: digest(win32.join(dir, `${desktop}.exe`)),
      UninstallerSha256: digest(win32.join(dir, 'uninstall.exe')),
      NoticeSha256: digest(win32.join(dir, 'licenses', 'OFL-KaTeX.txt')),
      ...(hashOnly ? {} : { AppSignerSha256: signer, UninstallerSignerSha256: signer }),
    };
  }
  makeDir(ctx.stage);
  writeBin(ctx.binDir, oldVersion, stockInstalled ? nextJcodeVersion : jcodeVersion, 'old');
  writeDesktop(ctx.desktopDir, oldVersion, oldSigned, 'old');
  const stateFile = win32.join(ctx.stateDir, 'projection.sqlite3-wal');
  const agentFile = path('agent-social', 'runtime', 'agents', 'fixture.json');
  const modelFile = path('agent-social', 'config', 'jcode.env');
  for (const file of [stateFile, agentFile, modelFile]) put(file, `previous:${file}`);
  const oldFiles = receiptFiles(ctx.binDir, ctx.desktopDir);
  if (oldSigned) oldFiles['uninstall.exe'] = win32.join(ctx.desktopDir, 'uninstall.exe');
  const oldReceipt = {
    ...(oldSigned ? { schema: 1, releaseTag: `runtime-v${oldVersion}`, desktopPins: desktopPins(ctx.desktopDir) }
      : { schema: 2, sourceCommit: oldCommit }),
    arch: ctx.arch, version: oldVersion, ...(stockInstalled ? { jcodeTag, jcodeVersion: nextJcodeVersion } : { jcodeVersion }),
    sha256: Object.fromEntries(Object.entries(oldFiles).map(([name, file]) => [name, digest(file)])),
  };
  const oldReceiptFile = win32.join(ctx.runtimeDir, oldSigned ? 'signed-build.json' : 'local-build.json');
  if (!withoutReceipt) put(oldReceiptFile, JSON.stringify(oldReceipt));
  if (running) prevPid = createProcess(runtime, ctx.runtimeExe).pid;
  let portableBin;
  const config = {
    registry: structuredClone(originalRegistry), userPath: { ...userPath }, console: true, stopOutcome: 'clean',
    release: true, releaseVersion: same ? oldVersion : nextVersion, nextDesktopWindow: true, installing: withoutReceipt,
  };
  ctx.ps = (command, vars = {}) => {
    if (vars.SAIRN_PATH_NEW) {
      if (config.pathError) throw config.pathError;
      assert.deepEqual(JSON.parse(Buffer.from(vars.SAIRN_PATH_OLD, 'base64').toString()),
        { value: config.userPath.raw, machine: config.userPath.machine });
      config.userPath.raw = config.userPath.expanded = vars.SAIRN_PATH_NEW;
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
    if ('SAIRN_DESKTOP_VERSION_FILE' in vars) return version(vars.SAIRN_DESKTOP_VERSION_FILE);
    if (command.includes('Get-Process -Name')) return JSON.stringify([...entries.values()]);
    if (command.includes('An existing Desktop is registered')) {
      assert.equal(config.registry.uninstall, null);
      return '';
    }
    if (command.includes('function Snapshot')) {
      if (vars.SAIRN_REGISTRY_BEFORE) {
        assert.equal(Buffer.from(vars.SAIRN_REGISTRY_BEFORE, 'base64').toString(), JSON.stringify(config.registry));
        config.registry = JSON.parse(Buffer.from(vars.SAIRN_REGISTRY_AFTER, 'base64').toString());
        events.push(['registry-write', config.registry.uninstall?.values.find(entry => entry.name === 'DisplayVersion').value]);
      }
      return JSON.stringify(config.registry);
    }
    if ('SAIRN_MOVE_FROM' in vars) {
      if (vars.SAIRN_MOVE_FROM === win32.join(ctx.stage, 'runtime-install') && vars.SAIRN_MOVE_TO === ctx.runtimeDir) config.beforePromote?.();
      assert.ok(!exists(vars.SAIRN_MOVE_TO));
      fs.renameSync(vars.SAIRN_MOVE_FROM, vars.SAIRN_MOVE_TO);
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
      const item = entries.get(Number(vars.SAIRN_UPDATE_PID));
      if (!item) return 'null';
      if (item.path !== vars.SAIRN_UPDATE_FILE || vars.SAIRN_UPDATE_USER !== item.owner || Number(vars.SAIRN_UPDATE_SESSION) !== item.session ||
          (vars.SAIRN_UPDATE_BORN && item.born !== vars.SAIRN_UPDATE_BORN)) throw new Error('Could not confirm the SAIRN process identity. No signal was sent.');
      const action = vars.SAIRN_UPDATE_ACTION;
      let outcome = 'verified';
      if (action === 'probe-console') {
        outcome = config.console ? 'verified' : 'not-sent';
        events.push([action, item.pid]);
      } else if (action === 'stop-daemon') {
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

  const release = {
    latestRelease() {
      checks.lookups++;
      if (config.latestError) throw config.latestError;
      if (config.noLatest) return null;
      const version = config.selectedVersion ?? config.releaseVersion;
      const tag = `runtime-v${version}`;
      return { version, tag, notes: `${notesBase}/${tag}`, plan() {
        checks.plans++;
        if (config.planError) throw config.planError;
        if (!config.release) throw rejected('Incomplete published platform package.');
        return { version };
      } };
    },
    stageRelease(_, plan) {
      checks.stages++;
      if (config.stageError) throw config.stageError;
      const dir = path('update-stage', 'release');
      const bin = win32.join(dir, 'bin');
      const stagedDesktop = win32.join(dir, 'installer-image');
      const suiteVersion = config.releaseVersion;
      assert.equal(plan.version, suiteVersion);
      const family = suiteVersion === oldVersion ? 'old' : 'signed';
      writeBin(bin, suiteVersion, nextJcodeVersion, family);
      if (config.tamperStagedJcode) put(win32.join(bin, 'jcode.exe'), 'unexpected executable');
      writeDesktop(stagedDesktop, suiteVersion, true, family);
      const pins = desktopPins(stagedDesktop);
      return { version: suiteVersion, releaseTag: `runtime-v${suiteVersion}`, bin,
        jcodeTag, jcodeVersion: nextJcodeVersion, jcodeSha256: officialJcodeSha256, desktopPins: pins };
    },
    verifyInstalledDesktop(_, pins, suiteVersion) {
      if (!exists(ctx.desktopDir) && !config.registry.uninstall) return false;
      assert.equal(version(ctx.desktopExe), suiteVersion);
      assert.deepEqual(pins, desktopPins(ctx.desktopDir), 'must verify the actual selected signers as well as hashes');
      return true;
    },
    installDesktop(_, candidate, options) {
      assert.ok(!exists(ctx.desktopDir));
      assert.equal(config.registry.uninstall, null);
      if (config.installing && !config.migratingPortable) assert.equal(options, undefined);
      else {
        assert.deepEqual(options, { update: true });
        assert.equal(entries.size, 0);
      }
      events.push(['nsis']);
      if (config.installError) return config.installError(candidate);
      writeDesktop(ctx.desktopDir, candidate.version, true, candidate.version === oldVersion ? 'old' : 'signed');
      config.registry = makeRegistry(candidate.version, true);
    },
  };
  const build = {
    ensureRuntimeTools(_, options) { assert.deepEqual(options, config.installing ? undefined : { update: true }); events.push(['prerequisites']); },
    buildSource(_, options) {
      assert.deepEqual(options, config.installing ? undefined : { update: true });
      events.push(['source', exists(ctx.runtimeExe) ? version(ctx.runtimeExe) : undefined, [...entries.values()].find(item => item.name === runtime)?.version]);
      config.beforeBuild?.();
      const bin = path('update-stage', 'source', 'bin');
      const dir = path('update-stage', 'source', 'desktop');
      writeBin(bin, nextVersion, nextJcodeVersion, 'source');
      writeDesktop(dir, nextVersion, false, 'source');
      return { version: nextVersion, sourceCommit: nextCommit, jcodeTag, jcodeVersion: nextJcodeVersion,
        jcodeSha256: digest(win32.join(bin, 'jcode.exe')), bin, desktopExe: win32.join(dir, `${desktop}.exe`) };
    },
  };
  async function freshInstall({ releaseOnly = true } = {}) {
    assert.equal(entries.size, 0);
    assert(!exists(oldReceiptFile));
    fs.renameSync(ctx.runtimeDir, path('fixture-unused-runtime'));
    fs.renameSync(ctx.desktopDir, path('fixture-unused-desktop'));
    const savedState = path('fixture-unused-state');
    fs.renameSync(ctx.stateDir, savedState);
    config.registry = makeRegistry(oldVersion, false);
    config.installing = true;
    try {
      return await install(ctx, release, build, { runtime: false, desktop: false }, userPath,
        config.release ? { plan: { version: config.releaseVersion } } : { rejected: 'public release metadata unavailable' }, releaseOnly);
    } finally {
      config.installing = false;
      fs.renameSync(savedState, ctx.stateDir);
    }
  }
  function quitDesktop() {
    for (const [pid, item] of entries) if (item.name === desktop) entries.delete(pid);
  }
  function preparePortable(legacyVersion = '0.2.39', registeredDesktop = false) {
    assert(!running && withoutReceipt);
    const root = path('Programs', `SAIRN-${legacyVersion}`);
    portableBin = win32.join(root, 'bin');
    fs.renameSync(ctx.runtimeDir, root);
    if (registeredDesktop) writeDesktop(ctx.desktopDir, legacyVersion, true, 'old');
    else fs.renameSync(ctx.desktopDir, path('fixture-unused-desktop'));
    config.registry = makeRegistry(legacyVersion, registeredDesktop);
    config.migratingPortable = true;
    config.userPath.raw = config.userPath.expanded = `${portableBin};${path('Tools')}`;
    return portableBin;
  }
  const run = () => update(ctx, release, build, { runtime: exists(ctx.runtimeDir), desktop: exists(ctx.desktopDir) }, { ...config.userPath });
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
    if (!portableBin) assert.deepEqual(config.userPath, userPath);
  };
  return { ctx, config, events, checks, run, put, exists, createProcess, previousIntact, recovered, prevPid, oldReceiptFile,
    freshInstall, preparePortable, quitDesktop, release };
}

test('updates a running signed suite and records the actual Jcode and exact versions', async t => {
  const { config, events, checks, run } = fixture(t);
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
    ['probe-console', 'prerequisites', 'probe-console', 'stop-daemon', 'registry-write', 'nsis', 'start', 'start']);
});

test('a fresh hash-only install produces a release receipt that supports no-op and cutover', async testContext => {
  const { config, freshInstall, run, quitDesktop, oldReceiptFile } = fixture(testContext, {
    same: true, running: false, withoutReceipt: true, hashOnly: true,
  });
  assert.equal((await freshInstall()).Origin, 'pinned-release');
  const receipt = JSON.parse(fs.readFileSync(oldReceiptFile, 'utf8'));
  assert.equal(receipt.schema, 1);
  assert.equal(receipt.releaseTag, `runtime-v${oldVersion}`);
  assert(!Object.hasOwn(receipt.desktopPins, 'AppSignerSha256'));
  assert(!Object.hasOwn(receipt.desktopPins, 'UninstallerSignerSha256'));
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
  assert.equal(JSON.parse(fs.readFileSync(oldReceiptFile, 'utf8')).releaseTag, `runtime-v${nextVersion}`);
});

for (const [directory, name] of [['binDir', 'jcode.exe'], ['desktopDir', 'licenses\\OFL-KaTeX.txt']]) {
  test(`a fresh hash-only install will not record a changed ${name}`, async testContext => {
    const { config, ctx, exists, freshInstall, oldReceiptFile } = fixture(testContext, {
      same: true, running: false, withoutReceipt: true, hashOnly: true,
    });
    config.startOutcome = item => {
      if (item.name === desktop) fs.writeFileSync(win32.join(ctx[directory], name), 'changed after verification');
    };
    await assert.rejects(freshInstall(), { message: `Installed file does not match its receipt: ${name}` });
    assert.equal(exists(oldReceiptFile), false);
  });
}

test('a verified upstream source no-op keeps the Daemon stopped and refuses changed executable bytes', async testContext => {
  const { ctx, config, events, checks, run, put } = fixture(testContext, { oldSigned: false, running: false, stockInstalled: true });
  config.selectedVersion = oldVersion;
  ctx.plan.source.enabled = false;
  const result = await run();
  assert.equal(result.UpdateCheck, 'already-current');
  assert.equal(result.Daemon, null);
  put(win32.join(ctx.binDir, 'jcode.exe'), 'tampered');
  await assert.rejects(run(), /Installed file does not match its receipt: jcode.exe/);
  assert.deepEqual(checks, { lookups: 1, plans: 0, stages: 0 });
  assert.deepEqual(events, []);
});

for (const [state, selectedVersion, expected] of [
  ['tag is equal', oldVersion, 'already-current'], ['tag is older', '1.1.99', 'installed-newer'], ['no published release', null, 'no-release'],
]) {
  test(`verified no-op without downloads or mutation when ${state}`, async testContext => {
    const { config, checks, events, run, oldReceiptFile, prevPid, previousIntact } = fixture(testContext, { same: true });
    config.selectedVersion = selectedVersion;
    config.noLatest = selectedVersion === null;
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

test('does not claim a signed no-op without verifying the installed receipt signer pins', async t => {
  const { checks, events, oldReceiptFile, run, put } = fixture(t, { same: true });
  const receipt = JSON.parse(fs.readFileSync(oldReceiptFile, 'utf8'));
  receipt.desktopPins.AppSignerSha256 = '0'.repeat(64);
  put(oldReceiptFile, JSON.stringify(receipt));
  await assert.rejects(run(), /actual selected signers/);
  assert.deepEqual(checks, { lookups: 0, plans: 0, stages: 0 });
  assert.deepEqual(events, []);
});

test('installs the latest release beside an old portable Runtime and preserves state and PATH entries', async testContext => {
  const { ctx, config, events, run, exists, preparePortable } = fixture(testContext, { withoutReceipt: true, running: false });
  const oldBin = preparePortable();
  const oldPath = config.userPath.raw;
  const result = await run();
  assert.equal(result.UpdateCheck, 'installed-from-release');
  assert.equal(result.PreviousVersion, null);
  assert.equal(result.Version, nextVersion);
  assert.equal(result.ReleaseNotes, `${notesBase}/runtime-v${nextVersion}`);
  assert.equal(result.Daemon.version, nextVersion);
  assert.equal(result.Desktop.window, true);
  assert.equal(config.userPath.raw, `${ctx.binDir};${oldPath}`);
  assert.ok(exists(win32.join(ctx.runtimeDir, 'signed-build.json')));
  for (const name of binFiles) assert.match(fs.readFileSync(win32.join(oldBin, name), 'utf8'), /\|old$/);
  assert.ok(!events.some(([action]) => ['source', 'stop-daemon'].includes(action)));
});

test('upgrades a separately registered 0.2.39 Desktop and installs the new Runtime beside the portable copy', async testContext => {
  const { ctx, config, events, run, exists, preparePortable } = fixture(testContext, { withoutReceipt: true, running: false });
  const oldBin = preparePortable('0.2.39', true);
  const oldPath = config.userPath.raw;
  const result = await run();
  assert.equal(result.UpdateCheck, 'installed-from-release');
  assert.equal(result.NoOp, false);
  assert.equal(result.ReleaseNotes, `${notesBase}/runtime-v${nextVersion}`);
  assert.equal(result.Version, nextVersion);
  assert.equal(result.Daemon.version, nextVersion);
  assert.equal(result.Desktop.window, true);
  assert.equal(config.userPath.raw, `${ctx.binDir};${oldPath}`);
  assert.ok(exists(win32.join(ctx.runtimeDir, 'signed-build.json')));
  assert.deepEqual(events.filter(([action]) => action === 'registry-write'), [['registry-write', undefined]]);
  assert.ok(!events.some(([action]) => ['source', 'stop-daemon'].includes(action)));
  for (const name of binFiles) assert.match(fs.readFileSync(win32.join(oldBin, name), 'utf8'), /\|old$/);
});

test('restores the old standalone Desktop and unchanged PATH if the replacement installer fails', async testContext => {
  const { ctx, config, events, run, exists, preparePortable } = fixture(testContext, { withoutReceipt: true, running: false });
  const oldBin = preparePortable('0.2.39', true);
  const oldPath = config.userPath.raw;
  const oldRegistry = structuredClone(config.registry);
  config.installError = () => { throw Object.assign(new Error('Desktop installer exited 2.'), { installerExited: true }); };
  await assert.rejects(run(), /Desktop installer exited 2.*Previous Desktop preserved/);
  assert.deepEqual(config.registry, oldRegistry);
  assert.equal(config.userPath.raw, oldPath);
  assert.equal(fs.readFileSync(ctx.desktopExe, 'utf8'), '0.2.39|old');
  assert.ok(exists(win32.join(oldBin, 'sairn.exe')));
  assert.ok(!exists(ctx.runtimeDir));
  assert.ok(!events.some(([action]) => ['path-write', 'start', 'stop-daemon'].includes(action)));
});

test('leaves a portable-only install intact and does not start the new Daemon if Desktop is refused', async testContext => {
  const { ctx, config, events, run, exists, preparePortable } = fixture(testContext, { withoutReceipt: true, running: false });
  const oldBin = preparePortable();
  const oldPath = config.userPath.raw;
  const oldRegistry = structuredClone(config.registry);
  config.installError = () => { throw Object.assign(new Error('Desktop installer refused.'), { installerNotStarted: true }); };
  await assert.rejects(run(), /Desktop installer refused.*The portable Runtime was not changed/);
  assert.deepEqual(config.registry, oldRegistry);
  assert.equal(config.userPath.raw, oldPath);
  assert.ok(exists(win32.join(oldBin, 'sairn.exe')));
  assert.ok(!exists(ctx.runtimeDir) && !exists(ctx.desktopDir));
  assert.equal(ctx.recoveryDirectory, null);
  assert.ok(!events.some(([action]) => ['path-write', 'start', 'stop-daemon'].includes(action)));
});

test('retries only PATH after the registered Desktop and portable Runtime cutover succeeded', async testContext => {
  const { ctx, config, events, run, exists, preparePortable } = fixture(testContext, { withoutReceipt: true, running: false });
  preparePortable('0.2.39', true);
  const oldPath = config.userPath.raw;
  config.pathError = new Error('Windows refused the PATH write.');
  await assert.rejects(run(), /was installed, but the user PATH could not be set/);
  assert.equal(config.userPath.raw, oldPath);
  assert.ok(exists(win32.join(ctx.runtimeDir, 'signed-build.json')));

  config.pathError = undefined;
  const checkpoint = events.length;
  const result = await run();
  assert.equal(result.UpdateCheck, 'already-current');
  assert.equal(result.UserPathPreserved, false);
  assert.deepEqual(events.slice(checkpoint), [['path-write', `${ctx.binDir};${oldPath}`]]);
});

test('does not park a Desktop whose registered uninstaller is unrelated', async testContext => {
  const { ctx, config, checks, events, run, exists, preparePortable } = fixture(testContext, { withoutReceipt: true, running: false });
  preparePortable('0.2.39', true);
  config.registry.uninstall.values.find(value => value.name === 'UninstallString').value = 'C:\\Tools\\other.exe';
  await assert.rejects(run(), /Unexpected value in the SAIRN Desktop uninstall receipt/);
  assert.deepEqual(checks, { lookups: 1, plans: 0, stages: 0 });
  assert.deepEqual(events, []);
  assert.ok(exists(ctx.desktopExe));
  assert.ok(!exists(ctx.runtimeDir));
});

test('does not stop a portable Daemon or activate a second one', async testContext => {
  const { config, checks, events, exists, ctx, createProcess, run, preparePortable } = fixture(testContext, { withoutReceipt: true, running: false });
  const oldBin = preparePortable();
  createProcess(runtime, win32.join(oldBin, `${runtime}.exe`));
  const oldPath = config.userPath.raw;
  await assert.rejects(run(), /stop any other Runtime or Worker/);
  assert.deepEqual(checks, { lookups: 1, plans: 0, stages: 0 });
  assert.deepEqual(events, []);
  assert.equal(config.userPath.raw, oldPath);
  assert.ok(!exists(ctx.runtimeDir));
});

test('does not demote a newer portable version or change a machine PATH conflict', async testContext => {
  const { config, checks, events, run, preparePortable } = fixture(testContext, { withoutReceipt: true, running: false });
  const oldBin = preparePortable('99.0.0');
  await assert.rejects(run(), /portable SAIRN path names a version newer/);
  config.userPath.machine += `;${oldBin}`;
  await assert.rejects(run(), /PATH does not resolve the expected sairn/);
  assert.deepEqual(checks, { lookups: 2, plans: 0, stages: 0 });
  assert.deepEqual(events, []);
});

test('does not shadow an unrelated Jcode before installing', async testContext => {
  const { config, checks, events, run, put, preparePortable } = fixture(testContext, { withoutReceipt: true, running: false });
  const oldBin = preparePortable();
  const tools = win32.join(win32.dirname(oldBin), 'other-tools');
  put(win32.join(tools, 'jcode.exe'), 'not part of the portable SAIRN suite');
  config.userPath.raw = config.userPath.expanded = `${tools};${oldBin}`;
  await assert.rejects(run(), /An unrelated jcode command is already on PATH/);
  assert.deepEqual(checks, { lookups: 1, plans: 0, stages: 0 });
  assert.deepEqual(events, []);
});

test('resumes an unreceipted install only when its files match the latest release', async testContext => {
  const { ctx, checks, events, exists, oldReceiptFile, run, put } = fixture(testContext, { withoutReceipt: true, same: true, running: false });
  const original = fs.readFileSync(ctx.runtimeExe, 'utf8');
  put(ctx.runtimeExe, `${oldVersion}|tampered`);
  await assert.rejects(run(), /does not match its receipt: agent-social-runtime\.exe/);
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

test('rejects extra files beside an unreceipted Runtime before starting it', async testContext => {
  const { ctx, events, exists, oldReceiptFile, run, put } = fixture(testContext, { withoutReceipt: true, same: true, running: false });
  put(win32.join(ctx.binDir, 'unexpected.dll'), 'unexpected');
  await assert.rejects(run(), /installation directory has unexpected contents/);
  assert.deepEqual(events, []);
  assert.equal(exists(oldReceiptFile), false);
});

for (const [field, message, flags, plans, stages] of [
  ['latestError', 'GitHub latest release lookup failed (HTTP 429).', {}, 0, 0],
  ['planError', 'Jcode release metadata could not be verified.', { releaseLookupFailed: true }, 1, 0],
  ['stageError', 'Windows attachment approval failed.', { policyBlocked: true }, 1, 1],
  ['stageError', 'Unexpected signing certificate.', { signerRejected: true }, 1, 1],
]) {
  test(`does not fall back on ${message}`, async testContext => {
    const { config, ctx, checks, events, run, previousIntact } = fixture(testContext, { running: false });
    config[field] = Object.assign(rejected(message), flags);
    await assert.rejects(run(), { message });
    assert.deepEqual(checks, { lookups: 1, plans, stages });
    assert.deepEqual(events, []);
    assert.equal(ctx.recoveryDirectory, undefined);
    previousIntact();
  });
}

test('an incomplete newer release with source disabled stops without mutation', async testContext => {
  const { config, ctx, checks, events, run, previousIntact } = fixture(testContext, { running: false });
  config.release = false;
  ctx.plan.source.enabled = false;
  await assert.rejects(run(), /Latest release runtime-v1\.2\.4 is unusable .* No exact public source version is enabled/);
  assert.deepEqual(checks, { lookups: 1, plans: 1, stages: 0 });
  assert.deepEqual(events, []);
  assert.equal(ctx.recoveryDirectory, undefined);
  previousIntact();
});

test('a confirmed installer error before receipt restores a stopped suite without starting it or falling back', async t => {
  const { config, events, run, recovered } = fixture(t, { running: false });
  config.installError = () => { throw Object.assign(new Error('Desktop installer exited 2.'), { installerExited: true }); };
  await assert.rejects(run(), /installer exited 2.*Previous suite verified; Daemon still stopped/);
  recovered();
  assert.ok(!events.some(([action]) => ['start', 'stop-daemon', 'source'].includes(action)));
});

for (const running of [false, true]) {
  test(`a refused NSIS launch restores the previous ${running ? 'running' : 'stopped'} suite without fallback`, async t => {
    const { config, events, run, recovered } = fixture(t, { running });
    config.installError = () => {
      throw Object.assign(rejected('Windows refused to launch NSIS.'), { installerNotStarted: true });
    };
    await assert.rejects(run(), /refused to launch NSIS.*Previous suite verified/);
    recovered();
    assert.deepEqual(events.filter(([action]) => action === 'start').map(([, name, version]) => [name, version]),
      running ? [[runtime, oldVersion]] : []);
    assert.ok(!events.some(([action]) => action === 'source'));
  });
}

for (const change of ['registry', 'path']) {
  test(`a refused NSIS launch preserves unexpected Desktop ${change} changes`, async t => {
    const { ctx, config, events, exists, put, run } = fixture(t, { running: false });
    config.installError = () => {
      if (change === 'registry') config.registry.product.values.push({ name: 'Installer Language', kind: 'String', value: '1033' });
      else put(ctx.desktopExe, 'not the new installer');
      throw Object.assign(new Error('Windows refused to launch NSIS.'), { installerNotStarted: true });
    };
    await assert.rejects(run(), /Recovery is unconfirmed.*Desktop path or registry changed/);
    assert.ok(exists(win32.join(ctx.recoveryDirectory, 'desktop', `${desktop}.exe`)));
    if (change === 'path') assert.equal(fs.readFileSync(ctx.desktopExe, 'utf8'), 'not the new installer');
    assert.equal(events.filter(([action]) => action === 'registry-write').length, 1);
    assert.ok(!events.some(([action, , to]) => action === 'move' && to.includes('candidate-')));
  });
}

for (const change of ['registry', 'runtime']) {
  test(`failed Runtime promotion leaves unexpected ${change} untouched before NSIS`, async t => {
    const { ctx, config, events, exists, put, run } = fixture(t, { running: false });
    const unrelated = win32.join(ctx.runtimeDir, 'unrelated.txt');
    config.beforePromote = () => {
      if (change === 'registry') config.registry.product.values.push({ name: 'Installer Language', kind: 'String', value: '1033' });
      else put(unrelated, 'keep');
      throw new Error('Runtime promotion failed.');
    };
    await assert.rejects(run(), /Recovery is unconfirmed.*(?:Desktop path or registry changed|Runtime restore path is occupied)/);
    if (change === 'registry') assert.equal(config.registry.product.values.at(-1).value, '1033');
    else assert.equal(fs.readFileSync(unrelated, 'utf8'), 'keep');
    assert.ok(exists(win32.join(ctx.recoveryDirectory, 'runtime', 'signed-build.json')));
    assert.ok(exists(win32.join(ctx.recoveryDirectory, 'desktop', `${desktop}.exe`)));
    assert.equal(events.filter(([action]) => action === 'registry-write').length, 1);
    assert.ok(!events.some(([action]) => action === 'nsis' || action === 'source'));
  });
}

test('a rejected signed payload falls back only after the previous stopped suite was verified', async t => {
  const { ctx, config, events, put, run } = fixture(t, { running: false });
  config.installError = candidate => {
    put(ctx.desktopExe, `${candidate.version}|signed`);
    throw Object.assign(rejected('Desktop payload was rejected.'), { installerExited: true });
  };
  const result = await run();
  assert.match(result.ReleaseRejected, /Previous suite verified; Daemon still stopped/);
  assert.equal(result.Origin, 'local-source');
  assert.equal(result.SourceCommit, nextCommit);
  assert.equal(result.Version, nextVersion);
  assert.equal(result.ReleaseNotes, `${notesBase}/runtime-v${nextVersion}`);
  assert.equal(result.Jcode, nextJcodeVersion);
  assert.deepEqual(events.find(([action]) => action === 'source'), ['source', oldVersion, undefined]);
});

test('an ordinary Jcode version probe exit rejects the signed candidate before cutover and allows source', async t => {
  const { config, events, run } = fixture(t, { running: false });
  config.releaseProbe = name => name === 'jcode' ? 2 : null;
  const result = await run();
  assert.match(result.ReleaseRejected, /jcode version probe failed \(exit 2\)/);
  assert.equal(result.Origin, 'local-source');
  assert.equal(events[0][0], 'source');
  assert.ok(!events.some(([action]) => action === 'nsis'));
});

for (const failure of [1260, 0xc0000428, Object.assign(new Error('spawn unconfirmed'), { processError: true })]) {
  test(`a staged probe policy or process blocker (${failure}) does not fall back or shut down`, async t => {
    const { config, events, run } = fixture(t);
    config.releaseProbe = () => failure;
    await assert.rejects(run(), /version probe failed|spawn unconfirmed/);
    assert.deepEqual(events, []);
  });
}

for (const [start, fallsBack] of [[{ startError: 193 }, true], [{ startError: 1260 }, false], [{ exitCode: -1073740760 }, false]]) {
  test(`signed launch outcome ${JSON.stringify(start)} ${fallsBack ? 'allows' : 'blocks'} source after rollback`, async t => {
    const { config, events, run, recovered } = fixture(t, { running: false });
    config.startOutcome = (item, family) => item.name === desktop && family === 'signed' ? start : null;
    if (fallsBack) assert.equal((await run()).Origin, 'local-source');
    else {
      await assert.rejects(run(), /Previous suite verified; Daemon still stopped/);
      recovered();
    }
    assert.equal(events.some(([action]) => action === 'source'), fallsBack);
  });
}

test('rolls back the failed candidate Desktop with no HWND before attempting source on the restored running suite', async t => {
  const { config, events, prevPid, run } = fixture(t);
  config.nextDesktopWindow = false;
  let time = Date.now();
  t.mock.method(Date, 'now', () => (time += 31_000));
  const result = await run();
  assert.match(result.ReleaseRejected, /did not open a window.*Previous suite verified; Daemon running/);
  const firstDesktop = events.find(([action, name]) => action === 'start' && name === desktop);
  assert.deepEqual(events.filter(([action]) => action === 'cleanup-desktop'), [['cleanup-desktop', firstDesktop[3], false]]);
  assert.deepEqual(events.find(([action]) => action === 'source'), ['source', oldVersion, oldVersion]);
  assert.notEqual(events.find(([action, name, version]) => action === 'start' && name === runtime && version === oldVersion)[3], prevPid);
});

test('an updater that cannot confirm its original Ctrl+C never infers rollback from the still-live PID', async t => {
  const { config, ctx, events, prevPid, run } = fixture(t);
  config.stopOutcome = 'unconfirmed';
  await assert.rejects(run(), /Recovery is unconfirmed.*original Daemon shutdown.*Do not retry automatically/);
  assert.ok(ctx.recoveryDirectory);
  assert.deepEqual(events.at(-1), ['stop-daemon', prevPid, 'unconfirmed']);
});

test('a console that becomes shared after preflight does not receive Ctrl+C or cause fallback', async t => {
  const { config, events, run, recovered } = fixture(t);
  config.stopOutcome = 'not-sent';
  await assert.rejects(run(), /No signal was sent.*Previous suite verified/);
  recovered();
  assert.ok(!events.some(([action]) => ['move', 'start', 'source'].includes(action)));
});

for (const badEntry of ['wrong-type', 'unknown-license', 'extra-bin', 'wrong-app', 'wrong-uninstaller', 'wrong-notice']) {
  test(`leaves both stages available when NSIS rollback finds ${badEntry}`, async t => {
    const { config, ctx, events, put, exists, run } = fixture(t, { running: false });
    const license = win32.join(ctx.desktopDir, 'licenses', 'OFL-KaTeX.txt');
    config.installError = () => {
      if (badEntry === 'wrong-type') put(win32.join(ctx.desktopExe, 'unrelated'), 'keep');
      if (badEntry === 'unknown-license') put(win32.join(ctx.desktopDir, 'licenses', 'unrelated.txt'), 'keep');
      if (badEntry === 'extra-bin') put(win32.join(ctx.binDir, 'unrelated.txt'), 'keep');
      if (badEntry === 'wrong-app') put(ctx.desktopExe, 'keep');
      if (badEntry === 'wrong-uninstaller') put(win32.join(ctx.desktopDir, 'uninstall.exe'), 'keep');
      if (badEntry === 'wrong-notice') put(license, 'keep');
      throw Object.assign(rejected('Desktop payload was rejected.'), { installerExited: true });
    };
    await assert.rejects(run(), /Recovery is unconfirmed.*(?:unexpected contents|Unexpected file type|Unexpected candidate Desktop file)/);
    if (badEntry === 'wrong-app') assert.equal(fs.readFileSync(ctx.desktopExe, 'utf8'), 'keep');
    if (badEntry === 'wrong-uninstaller') assert.equal(fs.readFileSync(win32.join(ctx.desktopDir, 'uninstall.exe'), 'utf8'), 'keep');
    if (badEntry === 'wrong-notice') assert.equal(fs.readFileSync(license, 'utf8'), 'keep');
    assert.ok(exists(win32.join(ctx.recoveryDirectory, 'runtime', 'signed-build.json')));
    assert.ok(exists(win32.join(ctx.recoveryDirectory, 'desktop', `${desktop}.exe`)));
    assert.ok(!events.some(([action, , to]) => action === 'move' && to.includes('candidate-')));
    assert.ok(!events.some(([action]) => action === 'source'));
  });
}

test('an unconfirmed NSIS wait retains the previous install and registry evidence', async t => {
  const { ctx, config, events, exists, run } = fixture(t, { running: false });
  config.installError = () => { throw Object.assign(new Error('NSIS did not confirm exit.'), { installerUnconfirmed: true }); };
  await assert.rejects(run(), /Recovery is unconfirmed.*Do not retry automatically/);
  assert.ok(exists(win32.join(ctx.recoveryDirectory, 'desktop-registry.json')));
  assert.ok(exists(win32.join(ctx.recoveryDirectory, 'runtime', 'signed-build.json')));
  assert.ok(exists(win32.join(ctx.recoveryDirectory, 'desktop', `${desktop}.exe`)));
  assert.ok(!events.some(([action, from, to]) => action === 'source' || (action === 'move' &&
    (from.startsWith(ctx.recoveryDirectory) || to.includes('candidate-')))));
});

for (const defect of ['shared console', 'other Desktop', 'unknown Worker', 'bad registry', 'bad receipt', 'mismatched tag', 'missing pin']) {
  test(`refuses source before build for ${defect}`, async t => {
    const { config, ctx, events, createProcess, run, oldReceiptFile, put } = fixture(t, { oldSigned: defect === 'bad registry' });
    config.release = false;
    if (defect === 'shared console') config.console = false;
    if (defect === 'other Desktop') createProcess(desktop, ctx.desktopExe);
    if (defect === 'unknown Worker') createProcess('agent-social-worker', 'C:\\Other\\agent-social-worker.exe');
    if (defect === 'bad registry') config.registry.product.values.push({ name: 'foreign', kind: 'String', value: 'data' });
    if (defect === 'bad receipt') put(oldReceiptFile, '{}');
    if (defect === 'mismatched tag') config.selectedVersion = '1.2.5';
    if (defect === 'missing pin') delete ctx.plan.jcode.targets['windows-x64'];
    const messages = {
      'shared console': /dedicated console/, 'other Desktop': /Quit SAIRN Desktop from the tray/, 'unknown Worker': /process identity/,
      'bad registry': /product registry is not the fixed per-user installation/, 'bad receipt': /does not match this Skill pin/,
      'mismatched tag': /does not match the selected pinned suite 1\.2\.5/, 'missing pin': /No pinned official Jcode/,
    };
    await assert.rejects(run(), messages[defect]);
    assert.ok(!events.some(([action]) => action !== 'probe-console'));
  });
}

test('rechecks the approved registry immediately before cutover after a source build', async t => {
  const { config, events, run } = fixture(t);
  config.release = false;
  config.beforeBuild = () => config.registry.product.values.push({ name: 'Installer Language', kind: 'String', value: '1033' });
  await assert.rejects(run(), /registry or Daemon changed while preparing/);
  assert.deepEqual(events.map(([action]) => action), ['probe-console', 'source']);
});
