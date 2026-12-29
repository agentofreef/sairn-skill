'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const { join } = require('node:path');
const { createHash } = require('node:crypto');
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

function fixtureHash(name, version) {
  const digest = createHash('sha256').update('SKILL.md\x005\x00# hi\n');
  if (name === 'sairn-init') {
    const pin = pinJson(version);
    digest.update(`scripts/release-pin.json\0${pin.length}\0${pin}`);
  }
  return digest.digest('hex');
}

function fixtureTree(name, version) {
  if (name !== 'sairn-init') return '6f41f87a3efe7bb163b16d1fb57cdc510c344a2a';
  return {
    '0.2.67': '1123a8ceca87d44c33be5b15084665e1a727564e',
    '0.2.68': '45722fa1b08848837e1b464d5268c68947c891db',
  }[version];
}

function copyFixture(context, { global = false, shared = false, ref = null, stale = '.claude' } = {}) {
  const root = fs.realpathSync(fs.mkdtempSync(join(os.tmpdir(), 'sairn refresh ')));
  context.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const home = global ? root : join(root, 'unrelated-home');
  const lockFile = global ? join(root, '.agents', '.skill-lock.json') : join(root, 'skills-lock.json');
  const folder = (name, agent = '.claude') => join(root, agent, 'skills', name);
  const scriptDir = join(folder('sairn-init'), 'scripts');
  const lock = { version: global ? 3 : 2, skills: {} };
  const source = 'agentofreef/sairn-skill';
  const writeLock = () => fs.writeFileSync(lockFile, JSON.stringify(lock));
  fs.mkdirSync(join(root, '.agents'), { recursive: true });
  for (const name of ['sairn', 'sairn-init', 'sairn-update']) {
    lock.skills[name] = { sourceType: 'github', source, skillPath: `skills/${name}/SKILL.md`, ref };
    lock.skills[name][global ? 'skillFolderHash' : 'computedHash'] = fixtureHash(name, shared ? '0.2.67' : '0.2.66');
    if (name === 'sairn-update') continue;
    for (const agent of shared ? ['.claude', '.agents'] : ['.claude']) {
      const dir = folder(name, agent);
      fs.mkdirSync(dir, { recursive: true });
      fs.writeFileSync(join(dir, 'SKILL.md'), '# hi\n');
      if (name === 'sairn-init') {
        fs.mkdirSync(join(dir, 'scripts'));
        fs.writeFileSync(join(dir, 'scripts', 'release-pin.json'), pinJson(agent === stale ? '0.2.66' : '0.2.67'));
      }
    }
  }
  writeLock();
  const calls = [];
  const run = (file, args, options, version = '0.2.67') => {
    calls.push({ file, args, options });
    const claude = args.includes('claude-code');
    const installed = Object.keys(lock.skills).filter(name => args.includes(name)).map(name => {
      const path = folder(name, claude ? '.claude' : '.agents');
      if (name === 'sairn-init') fs.writeFileSync(join(path, 'scripts', 'release-pin.json'), pinJson(version));
      const hash = fixtureHash(name, version);
      if (!global) lock.skills[name].computedHash = hash;
      else if (lock.skills[name].skillFolderHash.length === 64) lock.skills[name].skillFolderHash = hash;
      return { name, path, hash, status: 'installed', source, ref, mode: 'copy', scope: global ? 'global' : 'project',
        agents: [claude ? 'Claude Code' : 'Codex'] };
    });
    writeLock();
    return { status: 0, stdout: JSON.stringify(installed) };
  };
  const history = { ['d'.repeat(40)]: { 'sairn-init': fixtureHash('sairn-init', '0.2.66') } };
  const start = (runner = run, dir = scriptDir) => refreshStage({ env: {}, run: runner },
    { scriptDir: dir, home, execPath: node, exists: () => true, history });
  return { root, home, folder, lock, writeLock, scriptDir, calls, run, start, history };
}

test('a project refresh repairs the Claude copy even when the shared Skill and lock are current', context => {
  const fixture = copyFixture(context, { shared: true });
  const stage = fixture.start();
  assert.equal(stage.env?.SAIRN_SKILL_REFRESHED, '1');
  const target = fixture.calls.find(call => call.args.includes('claude-code'));
  assert.equal(target.options.cwd, fixture.root);
  assert.deepEqual(target.args.slice(1), ['--yes', 'skills@1.10.1', 'add', 'agentofreef/sairn-skill', '--agent', 'claude-code', '--skill', 'sairn', 'sairn-init', '-y', '--json']);
  assert.equal(JSON.parse(fs.readFileSync(join(fixture.scriptDir, 'release-pin.json'))).version, '0.2.67');
  assert.equal(fixture.calls.some(call => call.args.includes('sairn-update') || call.args.includes('sairn-artifact')), false);
});

test('either installer can refresh a verified older copy without changing the branch or scope', context => {
  const agents = ['.agents', '.claude'];
  for (const stale of agents) for (const active of agents) for (const ref of [null, 'release-test']) {
    const fixture = copyFixture(context, { shared: true, stale, ref });
    const scripts = agent => join(fixture.folder('sairn-init', agent), 'scripts');
    const stage = fixture.start(fixture.run, scripts(active));
    assert.equal(stage.env?.SAIRN_SKILL_REFRESHED, '1', `stale=${stale}, active=${active}, ref=${ref}`);
    assert.equal(fixture.calls.length, 2);
    for (const call of fixture.calls) {
      assert.equal(call.options.cwd, fixture.root);
      assert.equal(call.args[4], 'agentofreef/sairn-skill' + (ref ? `#${ref}` : ''));
      assert.deepEqual(call.args.slice(7), ['--skill', 'sairn', 'sairn-init', '-y', '--json']);
    }
    for (const agent of agents) assert.equal(fs.readFileSync(join(scripts(agent), 'release-pin.json'), 'utf8'), pinJson('0.2.67'));
  }
});

test('an edited installer never authorizes a write, even if it is running or has a known older pin', context => {
  for (const edited of ['.agents', '.claude']) for (const active of ['.agents', '.claude']) {
    const fixture = copyFixture(context, { shared: true });
    const file = join(fixture.folder('sairn-init', edited), 'SKILL.md');
    fs.writeFileSync(file, 'local installer notes');
    const stage = fixture.start(fixture.run, join(fixture.folder('sairn-init', active), 'scripts'));
    assert.equal(stage.report?.Reason, 'copy-source');
    assert.equal(stage.report.Agent, edited === '.agents' ? 'codex' : 'claude-code');
    assert.equal(stage.report.Skill, 'sairn-init');
    assert.ok(stage.report.Detail.includes(`${edited}/skills/sairn-init`));
    assert.equal(fixture.calls.length, 0);
    assert.equal(fs.readFileSync(file, 'utf8'), 'local installer notes');
  }
});

test('a lower pin alone is not sufficient to replace a copy', context => {
  const fixture = copyFixture(context, { shared: true });
  const scriptDir = join(fixture.folder('sairn-init', '.agents'), 'scripts');
  const stage = refreshStage({ run: fixture.run }, { scriptDir, home: fixture.home, execPath: node, exists: () => true });
  assert.equal(stage.report?.Reason, 'copy-source');
  assert.equal(fixture.calls.length, 0);
});

test('a sibling must match the lock or the verified snapshot of its older installer', context => {
  for (const ref of [null, 'candidate']) for (const sameSnapshot of [true, false]) {
    const fixture = copyFixture(context, { shared: true, ref });
    const file = join(fixture.folder('sairn'), 'SKILL.md');
    fs.writeFileSync(file, 'legacy');
    const hash = createHash('sha256').update('SKILL.md\x006\x00legacy').digest('hex');
    fixture.history['d'.repeat(40)].sairn = sameSnapshot ? hash : 'a'.repeat(64);
    fixture.history['e'.repeat(40)] = { 'sairn-init': 'f'.repeat(64), sairn: hash };
    const stage = fixture.start((...args) => {
      fs.writeFileSync(file, '# hi\n');
      return fixture.run(...args);
    }, join(fixture.folder('sairn-init', '.agents'), 'scripts'));
    if (sameSnapshot) assert.equal(stage.env?.SAIRN_SKILL_REFRESHED, '1');
    else {
      assert.equal(stage.report?.Skill, 'sairn');
      assert.equal(fixture.calls.length, 0);
      assert.equal(fs.readFileSync(file, 'utf8'), 'legacy');
    }
  }
});

test('a global Git lock verifies both versions locally and reports an edited installer before its older siblings', context => {
  for (const edited of [false, true]) {
    const fixture = copyFixture(context, { shared: true, global: true, ref: 'candidate' });
    const commit = 'a'.repeat(40);
    fixture.history[commit] = {};
    for (const [name, entry] of Object.entries(fixture.lock.skills)) {
      fixture.history[commit][name] = entry.skillFolderHash;
      entry.skillFolderHash = fixtureTree(name, '0.2.67');
      entry.commit = commit;
    }
    fixture.writeLock();
    const sibling = join(fixture.folder('sairn'), 'SKILL.md');
    fs.writeFileSync(sibling, 'legacy');
    fixture.history['d'.repeat(40)].sairn = createHash('sha256').update('SKILL.md\x006\x00legacy').digest('hex');
    if (edited) fs.appendFileSync(join(fixture.folder('sairn-init'), 'SKILL.md'), 'local edits');
    const stage = fixture.start((file, args, options) => {
      assert.equal(options.cwd, fixture.home);
      assert.ok(args.includes('--global'));
      fs.writeFileSync(sibling, '# hi\n');
      return fixture.run(file, args, options);
    }, join(fixture.folder('sairn-init', '.agents'), 'scripts'));
    if (edited) {
      assert.equal(stage.report?.Skill, 'sairn-init');
      assert.equal(stage.report.Agent, 'claude-code');
      assert.equal(fixture.calls.length, 0);
      assert.equal(fs.readFileSync(sibling, 'utf8'), 'legacy');
    } else {
      assert.equal(stage.env?.SAIRN_SKILL_REFRESHED, '1');
      assert.equal(fixture.calls.length, 2);
    }
  }
});

test('the shared entry can refresh a verified older global Claude copy without adding optional Skills', context => {
  const fixture = copyFixture(context, { shared: true, global: true, ref: 'candidate' });
  const stage = fixture.start(fixture.run, join(fixture.folder('sairn-init', '.agents'), 'scripts'));
  assert.equal(stage.env?.SAIRN_SKILL_REFRESHED, '1');
  assert.equal(fixture.calls.length, 2);
  for (const { args, options } of fixture.calls) {
    assert.equal(options.cwd, fixture.home);
    assert.deepEqual(args.slice(7), ['--skill', 'sairn', 'sairn-init', '--global', '-y', '--json']);
  }
});

test('global Claude-only installs retain the explicit release ref and do not add a shared copy', context => {
  const fixture = copyFixture(context, { global: true, ref: 'release-0.2.67' });
  assert.equal(fixture.start().env?.SAIRN_SKILL_REFRESHED, '1');
  assert.equal(fixture.calls.length, 1);
  assert.equal(fixture.calls[0].options.cwd, fixture.home);
  assert.deepEqual(fixture.calls[0].args.slice(1), ['--yes', 'skills@1.10.1', 'add', 'agentofreef/sairn-skill#release-0.2.67', '--agent', 'claude-code', '--skill', 'sairn', 'sairn-init', '--global', '-y', '--json']);
  assert.equal(fs.existsSync(fixture.folder('sairn-init', '.agents')), false);
});

test('a stale global installer accepts current or original siblings but not local edits', context => {
  for (const content of ['# hi\n', 'legacy', 'local']) {
    const fixture = copyFixture(context, { global: true, shared: true });
    const commit = 'a'.repeat(40);
    for (const [name, entry] of Object.entries(fixture.lock.skills)) {
      entry.commit = commit;
      entry.skillFolderHash = fixtureTree(name, '0.2.67');
    }
    const otherCommit = 'c'.repeat(40);
    fixture.lock.skills['sairn-update'].commit = otherCommit;
    fs.mkdirSync(fixture.folder('sairn-update'));
    fs.writeFileSync(join(fixture.folder('sairn-update'), 'SKILL.md'), '# hi\n');
    fixture.writeLock();
    const file = join(fixture.folder('sairn'), 'SKILL.md');
    fs.writeFileSync(file, content);
    const checks = [];
    const stage = fixture.start((executable, args, options) => {
      if (options.cwd === fixture.root) {
        assert.ok(args.includes('--global'));
        fs.writeFileSync(file, '# hi\n');
        return fixture.run(executable, args, options);
      }
      assert.ok(!args.includes('--global'));
      const ref = args[args.indexOf('add') + 1].split('#')[1];
      checks.push(ref);
      const hashes = ['sairn', 'sairn-init', 'sairn-update'].filter(name => args.includes(name)).map(name => ({
        name, ref, source: 'agentofreef/sairn-skill', status: 'installed',
        hash: ref === 'source-v0.2.66' ? createHash('sha256').update('SKILL.md\x006\x00legacy').digest('hex') : fixtureHash(name, '0.2.67'),
      }));
      return { status: 0, stdout: JSON.stringify(hashes) };
    });
    assert.deepEqual(checks, content === '# hi\n' ? [commit, otherCommit] : [commit, otherCommit, 'source-v0.2.66']);
    if (content === 'local') {
      assert.equal(stage.report?.Reason, 'copy-source');
      assert.equal(fixture.calls.length, 0);
      assert.equal(fs.readFileSync(file, 'utf8'), content);
    } else assert.equal(stage.env?.SAIRN_SKILL_REFRESHED, '1');
  }
});

test('an unavailable official reference is distinct from local edits and leaks no tool output', context => {
  const fixture = copyFixture(context, { shared: true });
  fs.writeFileSync(join(fixture.folder('sairn'), 'SKILL.md'), 'legacy');
  const { report } = fixture.start((file, args, options) => {
    assert.notEqual(options.cwd, fixture.root);
    return { status: 1, stderr: 'private output' };
  });
  assert.equal(report.Reason, 'copy-reference');
  assert.match(report.Detail, /official/i);
  assert.doesNotMatch(JSON.stringify(report), /private output/);
});

test('an unrelated source, missing project lock or unsafe ref never redirects a Claude refresh', context => {
  const fixture = copyFixture(context);
  const original = fixture.lock.skills['sairn-init'];
  for (const changes of [{ source: 'another/sairn-skill' }, { sourceType: 'local' }, { ref: 'main@other' },
    { sourceUrl: 'https://example.com/agentofreef/sairn-skill.git' }, { skillPath: 'other/SKILL.md' }, null]) {
    fixture.lock.skills['sairn-init'] = changes ? { ...original, ...changes } : undefined;
    fixture.writeLock();
    const result = fixture.start();
    assert.equal(result.report?.Status, 'skill-refresh-failed');
    assert.match(result.report.Detail, /Claude Code/);
    assert.equal(fixture.calls.length, 0);
  }
});

test('a zero exit that skipped or wrote elsewhere cannot hand off a Claude installer', context => {
  const fixture = copyFixture(context);
  for (const stdout of ['up to date', '[]', '[{"status":"skipped"}]', '[{"status":"installed","name":"sairn-init","path":"elsewhere"}]']) {
    const result = fixture.start(() => ({ status: 0, stdout, stderr: 'private output' }));
    assert.equal(result.env, undefined);
    assert.equal(result.report.Status, 'skill-refresh-failed');
    assert.match(result.report.Command, /--agent claude-code --skill sairn sairn-init/);
    assert.doesNotMatch(JSON.stringify(result), /private output/);
  }
});

test('refreshing from the shared entry keeps a standalone Claude install, but never follows a linked one', context => {
  const fixture = copyFixture(context, { shared: true });
  const shared = fixture.folder('sairn-init', '.agents');
  const sharedScripts = join(shared, 'scripts');
  fs.writeFileSync(join(fixture.scriptDir, 'release-pin.json'), pinJson('0.2.67'));
  assert.ok(fixture.start(fixture.run, sharedScripts).env);
  assert.deepEqual(fixture.calls.map(call => call.args[call.args.indexOf('--agent') + 1]), ['claude-code', 'codex']);
  fs.rmSync(fixture.folder('sairn-init'), { recursive: true });
  fs.symlinkSync(shared, fixture.folder('sairn-init'), 'junction');
  const result = fixture.start((file, args) => {
    assert.deepEqual(args.slice(3), ['update', 'sairn', 'sairn-init', 'sairn-update', 'sairn-artifact', '--project', '-y']);
    return { status: 0 };
  }, sharedScripts);
  assert.ok(result.env);
  assert.ok(fs.lstatSync(fixture.folder('sairn-init')).isSymbolicLink());
});

test('a project lock in the home folder cannot retarget a global Claude installation', context => {
  const fixture = copyFixture(context, { global: true, ref: 'release-0.2.67' });
  const project = { ...fixture.lock.skills['sairn-init'], ref: null };
  fs.writeFileSync(join(fixture.home, 'skills-lock.json'), JSON.stringify({ version: 2, skills: { 'sairn-init': project } }));
  assert.equal(fixture.start().report?.Reason, 'copy-source');
  assert.equal(fixture.calls.length, 0);
});

test('a sibling copy with local changes stops the refresh before the first write', context => {
  const fixture = copyFixture(context, { shared: true });
  const changed = join(fixture.folder('sairn', '.agents'), 'SKILL.md');
  fs.writeFileSync(changed, 'hand-written');
  assert.equal(fixture.start().report?.Reason, 'copy-source');
  assert.equal(fixture.calls.length, 0);
  assert.equal(fs.readFileSync(changed, 'utf8'), 'hand-written');
});

test('a hand-written sibling of the running installer cannot be overwritten by a matching lock name', context => {
  const fixture = copyFixture(context);
  const file = join(fixture.folder('sairn'), 'SKILL.md');
  fs.writeFileSync(file, 'manual local changes');
  assert.equal(fixture.start().report?.Reason, 'copy-source');
  assert.equal(fixture.calls.length, 0);
  assert.equal(fs.readFileSync(file, 'utf8'), 'manual local changes');
});

test('a split project checks the stale sibling against the original release in isolation before overwriting', context => {
  for (const modified of [true, false]) {
    const fixture = copyFixture(context, { shared: true });
    const file = join(fixture.folder('sairn'), 'SKILL.md');
    fs.writeFileSync(file, modified ? 'modified' : 'legacy');
    let check;
    const stage = fixture.start((executable, args, options) => {
      if (options.cwd === fixture.root) {
        assert.ok(check);
        fs.writeFileSync(file, '# hi\n');
        return fixture.run(executable, args, options);
      }
      check = options.cwd;
      assert.ok(args.includes('agentofreef/sairn-skill#source-v0.2.66'));
      assert.ok(!args.includes('--global'));
      return { status: 0, stdout: JSON.stringify([{ name: 'sairn', source: 'agentofreef/sairn-skill', ref: 'source-v0.2.66',
        hash: createHash('sha256').update('SKILL.md\x006\x00legacy').digest('hex'), status: 'installed' }]) };
    });
    assert.ok(check && !fs.existsSync(check));
    if (modified) {
      assert.equal(stage.report?.Reason, 'copy-source');
      assert.equal(fixture.calls.length, 0);
      assert.equal(fs.readFileSync(file, 'utf8'), 'modified');
    } else assert.ok(stage.env);
  }
});

test('two individually verified copies resolving the same ref to different content block handoff', context => {
  const fixture = copyFixture(context, { shared: true });
  const result = fixture.start((file, args, options) => fixture.run(file, args, options, args.includes('codex') ? '0.2.68' : '0.2.67'));
  assert.equal(fixture.calls.length, 2);
  assert.equal(result.report?.Status, 'skill-refresh-failed');
  assert.equal(result.env, undefined);
});

test('partial writes or stale lock contents block handoff even with a successful installation report', context => {
  for (const broken of ['file', 'lock']) {
    const fixture = copyFixture(context);
    const result = fixture.start((...args) => {
      const report = fixture.run(...args);
      if (broken === 'file') fs.writeFileSync(join(fixture.scriptDir, 'release-pin.json'), pinJson('0.2.66'));
      else {
        fixture.lock.skills['sairn-init'].computedHash = '0'.repeat(64);
        fixture.writeLock();
      }
      return report;
    });
    assert.equal(result.report?.Status, 'skill-refresh-failed');
    assert.equal(result.report.Agent, 'claude-code');
    assert.equal(fixture.calls.length, 1);
  }
});

for (const format of ['SHA-256', 'Git']) {
  test(`global ${format} locks must match each refreshed copy before handoff`, context => {
    for (const broken of ['claude-code', 'codex', null]) {
      const fixture = copyFixture(context, { global: true, shared: true, ref: 'candidate', stale: null });
      const original = 'e'.repeat(40);
      const next = 'f'.repeat(40);
      const names = ['sairn', 'sairn-init'];
      for (const [commit, version] of [[original, '0.2.67'], [next, '0.2.68']]) {
        fixture.history[commit] = Object.fromEntries(names.map(name => [name, fixtureHash(name, version)]));
      }
      const lockAt = commit => {
        for (const name of names) {
          const entry = fixture.lock.skills[name];
          entry.commit = commit;
          entry.skillFolderHash = format === 'Git' ? fixtureTree(name, commit === original ? '0.2.67' : '0.2.68') : fixture.history[commit][name];
        }
        fixture.writeLock();
      };
      lockAt(original);
      const run = (file, args, options) => {
        const report = fixture.run(file, args, options, '0.2.68');
        lockAt(broken && args.includes(broken) ? original : next);
        return report;
      };
      const result = fixture.start(run);
      if (broken) {
        assert.equal(result.env, undefined);
        assert.equal(result.report?.Status, 'skill-refresh-failed');
        assert.equal(result.report.Reason, 'copy-lock');
        assert.equal(result.report.Agent, broken);
        assert.equal(result.report.Skill, 'sairn-init');
        assert.match(result.report.Detail, /lock/i);
        assert.equal(fixture.calls.length, broken === 'claude-code' ? 1 : 2);
      } else {
        assert.equal(result.env?.SAIRN_SKILL_REFRESHED, '1');
        assert.equal(fixture.start(run).env?.SAIRN_SKILL_REFRESHED, '1');
        assert.equal(fixture.calls.length, 4);
      }
    }
  });
}

test('a current Git commit cannot hide a stale tree, or a current tree a stale commit', context => {
  for (const stale of ['commit', 'tree', null]) {
    const fixture = copyFixture(context, { global: true });
    const commit = 'a'.repeat(40);
    fixture.history[commit] = { 'sairn-init': fixtureHash('sairn-init', stale === 'commit' ? '0.2.67' : '0.2.68') };
    const stage = fixture.start((...args) => {
      const report = fixture.run(...args, '0.2.68');
      fs.writeFileSync(join(fixture.folder('sairn-init'), 'SKILL.md'), '# hi\r\n');
      Object.assign(fixture.lock.skills['sairn-init'], { commit,
        skillFolderHash: fixtureTree('sairn-init', stale === 'tree' ? '0.2.67' : '0.2.68') });
      fixture.writeLock();
      return report;
    });
    if (stale) {
      assert.equal(stage.env, undefined, stale);
      assert.equal(stage.report?.Reason, 'copy-lock');
    } else assert.equal(stage.env?.SAIRN_SKILL_REFRESHED, '1');
  }
});

test('a missing, malformed or incomplete global lock never hands off', context => {
  for (const patch of [null, { skillFolderHash: 'broken' }, { skillFolderHash: 'a'.repeat(40) }]) {
    const fixture = copyFixture(context, { global: true });
    const stage = fixture.start((...args) => {
      const report = fixture.run(...args);
      if (patch) Object.assign(fixture.lock.skills.sairn, patch);
      else delete fixture.lock.skills.sairn;
      fixture.writeLock();
      return report;
    });
    assert.equal(stage.env, undefined);
    assert.equal(stage.report?.Reason, 'copy-lock');
    assert.equal(stage.report.Skill, 'sairn');
  }
});

test('an unfamiliar refreshed Git lock is checked in isolation once per commit, not trusted or saved', context => {
  for (const outcome of ['match', 'stale', 'offline']) {
    const fixture = copyFixture(context, { global: true, shared: true, stale: null });
    const commit = 'f'.repeat(40);
    const checks = [];
    const stage = fixture.start((file, args, options) => {
      const names = ['sairn', 'sairn-init'];
      if (options.cwd === fixture.root) {
        const report = fixture.run(file, args, options, '0.2.68');
        for (const name of names) Object.assign(fixture.lock.skills[name], { commit, skillFolderHash: fixtureTree(name, '0.2.68') });
        fixture.writeLock();
        return report;
      }
      checks.push({ args, cwd: options.cwd });
      if (outcome === 'offline') return { status: 1, stderr: 'private output' };
      return { status: 0, stdout: JSON.stringify(names.map(name => ({ name, source: 'agentofreef/sairn-skill', ref: commit,
        hash: fixtureHash(name, outcome === 'stale' ? '0.2.67' : '0.2.68'), status: 'installed' }))) };
    });
    assert.equal(checks.length, 1);
    assert.ok(checks[0].args.includes(`agentofreef/sairn-skill#${commit}`));
    assert.ok(!checks[0].args.includes('--global'));
    assert.ok(!fs.existsSync(checks[0].cwd));
    assert.equal(fixture.history[commit], undefined);
    if (outcome === 'match') {
      assert.equal(stage.env?.SAIRN_SKILL_REFRESHED, '1');
      assert.equal(fixture.calls.length, 2);
    } else {
      assert.equal(stage.env, undefined);
      assert.equal(stage.report?.Reason, 'copy-lock');
      assert.equal(fixture.calls.length, 1);
      assert.doesNotMatch(JSON.stringify(stage), /private output/);
      if (outcome === 'offline') assert.match(stage.report.Detail, /official/i);
    }
  }
});

test('a shared-only refresh preserves a branch or tag and reports the active lock even outside the project', context => {
  for (const global of [false, true]) {
    const fixture = copyFixture(context, { shared: true, global, ref: global ? 'source-v0.3.16' : 'release-0.3.16' });
    fs.rmSync(join(fixture.root, '.claude'), { recursive: true });
    const scriptDir = join(fixture.folder('sairn-init', '.agents'), 'scripts');
    const scope = global ? 'global' : 'project';
    const lock = global ? join(fixture.root, '.agents', '.skill-lock.json') : join(fixture.root, 'skills-lock.json');
    const before = fs.readFileSync(lock, 'utf8');
    const calls = [];
    const stage = fixture.start((file, args, options) => {
      calls.push({ args, cwd: options.cwd });
      return { status: 0, stdout: 'Up to date' };
    }, scriptDir);
    assert.equal(calls.length, 1);
    assert.equal(calls[0].cwd, fixture.root);
    assert.deepEqual(calls[0].args.slice(3), ['update', 'sairn', 'sairn-init', 'sairn-update', 'sairn-artifact', `--${scope}`, '-y']);
    const { report } = freshnessStage({}, { scriptDir, home: fixture.home, env: stage.env,
      localPin: () => ({ version: '0.3.16' }), probe: () => ({ state: 'stale', remoteVersion: '0.3.17' }) });
    assert.equal(report.Status, 'skill-refresh-failed');
    assert.equal(report.Pinned, true);
    assert.equal(report.Scope, scope);
    assert.equal(report.Agent, 'codex');
    assert.equal(report.Directory, fixture.root);
    assert.match(report.Detail, /branch or tag/);
    assert.doesNotMatch(report.Detail, /Claude/);
    assert.equal(fs.readFileSync(lock, 'utf8'), before);
    assert.equal(fs.existsSync(join(fixture.root, '.claude')), false);
  }
});

test('a stale shared copy never borrows a ref from a foreign, unsafe or conflicting lock', context => {
  const fixture = copyFixture(context, { shared: true, global: true });
  fs.rmSync(join(fixture.root, '.claude'), { recursive: true });
  const scriptDir = join(fixture.folder('sairn-init', '.agents'), 'scripts');
  const diagnose = () => freshnessStage({}, { scriptDir, home: fixture.home,
    localPin: () => ({ version: '0.3.16' }), probe: () => ({ state: 'stale', remoteVersion: '0.3.17' }) }).report;
  assert.equal(diagnose().Pinned, false);
  assert.equal(diagnose().Agent, 'codex');
  const entry = fixture.lock.skills['sairn-init'];
  for (const changes of [{ source: 'another/skill', ref: 'candidate' }, { ref: 'bad@ref' }]) {
    fixture.lock.skills['sairn-init'] = { ...entry, ...changes };
    fixture.writeLock();
    assert.equal(diagnose().Pinned, false);
  }
  fixture.lock.skills['sairn-init'] = { ...entry, ref: 'global-ref' };
  fixture.writeLock();
  fs.writeFileSync(join(fixture.home, 'skills-lock.json'), JSON.stringify({ skills: { 'sairn-init': { ...entry, ref: 'project-ref' } } }));
  assert.equal(diagnose().Pinned, false);
  assert.equal(diagnose().Agent, undefined);
});

test('a stale pinned copy reports the actual target and ref; foreign siblings are not reinstalled', context => {
  const fixture = copyFixture(context, { ref: 'release-0.2.67' });
  fixture.lock.skills.sairn.source = 'another/sairn';
  fixture.lock.skills['sairn-init'].installMode = 'copy';
  fixture.writeLock();
  assert.ok(fixture.start().env);
  assert.deepEqual(fixture.calls[0].args.slice(-5), ['--skill', 'sairn-init', '--copy', '-y', '--json']);
  const { report } = freshnessStage({}, { scriptDir: fixture.scriptDir, home: fixture.home,
    localPin: () => ({ version: '0.2.67' }), probe: () => ({ state: 'stale', remoteVersion: '0.3.0' }) });
  assert.match(report.Command, /add agentofreef\/sairn-skill#release-0.2.67 --agent claude-code --skill sairn-init --copy/);
  assert.equal(report.Pinned, true);
  assert.equal(report.Scope, 'project');
  assert.equal(report.Agent, 'claude-code');
  assert.equal(report.Directory, fixture.root);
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
