'use strict';

// --update runs in two stages. Stage 1 (the installed code) refreshes the Skills, then re-runs
// install-windows.cjs from disk as `--update` with SAIRN_SKILL_REFRESHED=1. Stage 2 (the refreshed
// code, possibly a newer version) reads the refreshed pin with its own parser and checks it
// against main's. That argument and those two variables are a contract with every later
// version: never change them. The skills CLI's exit code and message are not trusted: skills
// 1.10.1 says "up to date" after a failed global check.
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { createHash } = require('node:crypto');
const { samePath } = require('./windows-host.cjs');
const { readPin } = require('./release-pin.cjs');
const { curl, pick, proxyVariables } = require('./windows-release.cjs');
const skillHistory = require('./skill-history.json');

const skillsCli = 'skills@1.10.1';
const repository = 'agentofreef/sairn-skill';
const skillNames = ['sairn', 'sairn-init', 'sairn-update', 'sairn-artifact'];
const mainPin = 'https://raw.githubusercontent.com/agentofreef/sairn-skill/main/skills/sairn-init/scripts/release-pin.json';
const stableVersion = /^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/;
const refreshed = 'SAIRN_SKILL_REFRESHED';
const refreshDetail = 'SAIRN_SKILL_REFRESH_DETAIL';

function newer(left, right) {
  const [a, b] = [left, right].map(version => version.split('.').map(Number));
  const index = a.findIndex((part, i) => part !== b[i]);
  return index !== -1 && a[index] > b[index];
}

function readLock(file, read = fs.readFileSync) {
  try { return JSON.parse(read(file, 'utf8'))?.skills ?? {}; }
  catch { return {}; }
}

// A project install has a skills-lock.json listing sairn-init in an ancestor directory. A lock
// for other Skills (for example one in the home folder above ~/.agents) does not count.
function skillScope(scriptDir, read = fs.readFileSync, home = os.homedir()) {
  const { dirname, join } = scriptDir.includes('\\') ? path.win32 : path;
  for (let dir = scriptDir; ; dir = dirname(dir)) {
    if (Object.hasOwn(readLock(join(dir, 'skills-lock.json'), read), 'sairn-init')) return { flag: '--project', cwd: dir };
    if (dirname(dir) === dir) return { flag: '--global', cwd: home };
  }
}

function standalone(dir) {
  const skill = path.join(dir, 'SKILL.md');
  const stat = fs.lstatSync(skill, { throwIfNoEntry: false });
  return stat?.isFile() && samePath(fs.realpathSync.native(skill), skill);
}

function officialEntry(entry, name) {
  return entry?.source === repository && entry.sourceType === 'github' && entry.skillPath === `skills/${name}/SKILL.md` &&
    (entry.sourceUrl == null || entry.sourceUrl === `https://github.com/${repository}.git` || entry.sourceUrl === `https://github.com/${repository}`) &&
    !entry.skillName && !entry.via && !entry.subagents && (entry.installMode == null || entry.installMode === 'copy') &&
    (entry.ref == null || (typeof entry.ref === 'string' && /^[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(entry.ref)));
}

function installerCopy(dir) {
  const installer = path.join(dir, 'sairn-init');
  if (!standalone(installer)) return {};
  const hash = installedHash(installer);
  if (!hash) return {};
  try {
    return { hash, version: readPin(path.join(installer, 'scripts', 'release-pin.json')).version };
  } catch { return { hash }; }
}

function copyPlan(scriptDir, scope, home = os.homedir(), history = skillHistory) {
  const root = path.resolve(scriptDir, '../../../..');
  const claude = path.join(root, '.claude', 'skills');
  const shared = path.join(root, '.agents', 'skills');
  const active = path.dirname(path.dirname(scriptDir));
  if (!samePath(active, claude) && !samePath(active, shared)) return {};
  if (samePath(active, shared) && !standalone(path.join(claude, 'sairn-init'))) return {};
  const global = scope.flag === '--global';
  const globalLock = path.join(root, '.agents', '.skill-lock.json');
  const file = global ? globalLock : path.join(root, 'skills-lock.json');
  const entries = readLock(file);
  if (!samePath(root, scope.cwd) || !officialEntry(entries['sairn-init'], 'sairn-init') ||
      !standalone(path.join(active, 'sairn-init'))) return unknownCopy();
  if (samePath(root, home)) {
    const other = readLock(global ? path.join(root, 'skills-lock.json') : globalLock);
    if (skillNames.some(name => other[name] && entries[name])) return unknownCopy();
  }
  const groups = new Map();
  const invalid = [];
  const references = [];
  const local = installerCopy(claude);
  const common = installerCopy(shared);
  for (const [dir, agent, installer, peer] of [[claude, 'claude-code', local, common], [shared, 'codex', common, local]]) {
    const older = installer.version && peer.version && newer(peer.version, installer.version);
    const snapshot = older && Object.values(history).find(record => record['sairn-init'] === installer.hash);
    for (const name of skillNames) {
      const entry = entries[name];
      const folder = path.join(dir, name);
      if (!officialEntry(entry, name) || !standalone(folder)) continue;
      const hash = name === 'sairn-init' ? installer.hash : installedHash(folder);
      const locked = global ? entry.skillFolderHash : entry.computedHash;
      const commit = global && /^[a-f0-9]{40}$/.test(locked) && /^[a-f0-9]{40}$/.test(entry.commit) ? entry.commit : null;
      if (!hash || (!commit && !/^[a-f0-9]{64}$/.test(locked))) {
        invalid.push({ agent, name });
        continue;
      }
      const expected = commit ? history[commit]?.[name] : locked;
      if (hash !== expected && hash !== snapshot?.[name]) {
        const previous = older && name !== 'sairn-init' && !snapshot?.[name] && !entry.ref && `source-v${installer.version}`;
        const remote = expected ? null : commit;
        if (!remote && !previous) {
          invalid.push({ agent, name });
          continue;
        }
        references.push({ agent, name, hash, commit: remote, previous });
      }
      const source = entry.ref ? `${repository}#${entry.ref}` : repository;
      const key = `${agent}:${source}:${entry.installMode ?? ''}`;
      if (!groups.has(key)) groups.set(key, { dir, file, agent, source, ref: entry.ref ?? null, copy: entry.installMode === 'copy', names: [] });
      groups.get(key).names.push(name);
    }
  }
  if (invalid.length) return unknownCopy(invalid);
  const targets = [...groups.values()].map(group => ({ ...group, args: ['add', group.source, '--agent', group.agent, '--skill',
    ...group.names, ...(global ? ['--global'] : []), ...(group.copy ? ['--copy'] : []), '-y', '--json'] }));
  return { groups: targets, references };
}

function installedHash(dir) {
  const files = fs.readdirSync(dir, { withFileTypes: true, recursive: true });
  if (files.some(file => file.isSymbolicLink())) return null;
  const names = files.filter(file => file.isFile() && file.name !== 'metadata.json')
    .map(file => path.relative(dir, path.join(file.parentPath, file.name)).split(path.sep).join('/'))
    .filter(name => !/(^|\/)(\.git|__pycache__|__pypackages__)\//.test(name));
  const digest = createHash('sha256');
  for (const name of names.sort((left, right) => Buffer.compare(Buffer.from(left), Buffer.from(right)))) {
    const data = fs.readFileSync(path.join(dir, name));
    const content = data.includes(0) ? data : Buffer.from(data.toString('latin1').replaceAll('\r\n', '\n'), 'latin1');
    digest.update(`${name}\0${content.length}\0`).update(content);
  }
  return digest.digest('hex');
}

function verifiedCopies(stdout, group, scope, hashes) {
  try {
    const results = JSON.parse(stdout);
    const entries = readLock(group.file);
    return Array.isArray(results) && results.length === group.names.length && group.names.every(name => {
      const result = results.find(item => item.name === name);
      const dir = path.join(group.dir, name);
      const entry = entries[name];
      if (hashes.has(name) && hashes.get(name) !== result?.hash) return false;
      const verified = result?.status === 'installed' && result.mode === 'copy' && result.source === repository &&
        result.ref === group.ref && result.scope === scope.flag.slice(2) && samePath(result.path, dir) &&
        officialEntry(entry, name) && (entry.ref ?? null) === group.ref &&
        (scope.flag === '--global' || entry.computedHash === result.hash) &&
        standalone(dir) && result.hash && installedHash(dir) === result.hash;
      if (verified) hashes.set(name, result.hash);
      return verified;
    });
  } catch { return false; }
}

function failed(scope, fields, group) {
  const command = group ? `npx.cmd --yes ${skillsCli} ${group.args.join(' ')}` : `npx.cmd skills update ${skillNames.join(' ')} ${scope.flag} -y`;
  return { Status: 'skill-refresh-failed', ...fields, Command: command, Directory: scope.cwd };
}

function runSkills(ctx, scope, args, { execPath = process.execPath, exists = fs.existsSync, env = process.env }) {
  const { dirname, join } = path.win32;
  const npx = join(dirname(execPath), 'node_modules', 'npm', 'bin', 'npx-cli.js');
  if (!exists(npx)) return { ok: false, detail: 'npm npx-cli.js not found' };
  try {
    const result = ctx.run(execPath, [npx, '--yes', skillsCli, ...args], {
      cwd: scope.cwd, timeout: 180_000, allowFailure: true,
      env: { ...ctx.env, ...pick([...proxyVariables, 'DO_NOT_TRACK', 'DISABLE_TELEMETRY'], env) },
    });
    if (result.status !== 0) return { ok: false, detail: `The skills command failed (exit ${result.status}).` };
    return { ok: true, stdout: result.stdout };
  } catch (error) {
    if (error.code !== 'ETIMEDOUT') throw error;
    // Only the direct child was stopped; the skills CLI may still be rewriting the Skill.
    return { ok: false, timedOut: true, detail: 'The Skill refresh did not finish within 180 seconds and may still be changing the Skill files. Wait a minute, then run the update again.' };
  }
}

function refreshSkill(ctx, scope, options = {}) {
  const { group, hashes } = options;
  const result = runSkills(ctx, scope, group?.args ?? ['update', ...skillNames, scope.flag, '-y'], options);
  if (!result.ok) return result;
  if (group && !verifiedCopies(result.stdout, group, scope, hashes)) return { ok: false, detail: 'The installed Skill files did not match the requested copy.' };
  return { ok: true, detail: 'The skills command completed.' };
}

function referenceHashes(ctx, ref, names, options) {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'sairn-skill-check-'));
  const args = ['add', `${repository}#${ref}`, '--agent', 'codex', '--skill', ...names, '-y', '--json'];
  let result;
  try {
    result = runSkills(ctx, { cwd }, args, options);
    if (!result.ok) return result;
    const files = JSON.parse(result.stdout);
    if (!Array.isArray(files) || files.length !== names.size || !files.every(item => names.has(item.name) &&
        item.source === repository && item.ref === ref && item.status === 'installed' && /^[a-f0-9]{64}$/.test(item.hash))) return { ok: false };
    const hashes = new Map(files.map(item => [item.name, item.hash]));
    return { ok: hashes.size === names.size, hashes };
  } catch { return { ok: false }; }
  finally { if (!result?.timedOut) fs.rmSync(cwd, { recursive: true, force: true }); }
}

function unknownCopy(copies = []) {
  const { agent, name } = copies.find(copy => copy.name === 'sairn-init') ?? copies[0] ?? {};
  if (agent && name) {
    const folder = agent === 'claude-code' ? '.claude' : '.agents';
    return { report: { Status: 'skill-refresh-failed', Reason: 'copy-source', Agent: agent, Skill: name,
      Detail: `Could not verify ${folder}/skills/${name}. Back up any local edits and check the original Skill source before retrying. The suite was not replaced.` } };
  }
  return { report: { Status: 'skill-refresh-failed', Reason: 'copy-source',
    Detail: 'Cannot match the Claude Code and shared Skill copies to one SAIRN installation. Check for local changes or conflicting project and global locks before updating.' } };
}

function refreshStage(ctx, { scriptDir = __dirname, home, refresh = refreshSkill, history, ...options } = {}) {
  const scope = skillScope(scriptDir, undefined, home);
  const { groups, references = [], report } = copyPlan(scriptDir, scope, home, history);
  if (report) return { report };
  let pending = references;
  const refs = [...pending.map(check => check.commit), ...pending.map(check => check.previous)];
  for (const ref of new Set(refs.filter(Boolean))) {
    const applies = check => check.commit === ref || check.previous === ref;
    const names = new Set(pending.filter(applies).map(check => check.name));
    if (!names.size) continue;
    const reference = referenceHashes(ctx, ref, names, options);
    if (!reference.ok) return { report: { Status: 'skill-refresh-failed', Reason: 'copy-reference',
      Detail: `Could not verify the official SAIRN Skill source at ${ref}. ${reference.detail || 'Check the connection and the recorded version.'}` } };
    pending = pending.filter(check => !applies(check) || reference.hashes.get(check.name) !== check.hash);
  }
  if (pending.length) return unknownCopy(pending);
  const hashes = new Map();
  let detail;
  for (const group of groups ?? [null]) {
    const result = refresh(ctx, scope, { ...options, group, hashes });
    if (!result.ok) return { report: failed(scope, { Detail: result.detail || 'The skills command failed.', Agent: group?.agent }, group) };
    detail = result.detail;
  }
  return { env: { [refreshed]: '1', [refreshDetail]: detail || 'no output' } };
}

// Only main's version is read: its pin may use a format newer than this parser knows.
function probeFreshness(ctx, localVersion, { fetch = url => curl(ctx, ['--max-time', '30', '--max-filesize', '65536', '--', url], 35_000) } = {}) {
  try {
    const result = fetch(mainPin);
    const remoteVersion = result.status === 0 ? JSON.parse(result.stdout)?.version : null;
    if (typeof remoteVersion !== 'string' || !stableVersion.test(remoteVersion)) return { state: 'unconfirmed', remoteVersion: null };
    return { state: newer(remoteVersion, localVersion) ? 'stale' : 'confirmed', remoteVersion };
  } catch {
    return { state: 'unconfirmed', remoteVersion: null };
  }
}

// Stage 2: read the refreshed pin, then report a refresh that did not take effect or pass the
// confirmation state on to the update.
function freshnessStage(ctx, { scriptDir = __dirname, home, probe = probeFreshness, localPin = readPin, env = process.env } = {}) {
  const local = localPin();
  const { state, remoteVersion } = probe(ctx, local.version);
  if (state !== 'stale') return { freshness: state };
  const scope = skillScope(scriptDir, undefined, home);
  const { groups, report } = copyPlan(scriptDir, scope, home);
  if (report) return { report };
  const active = path.dirname(path.dirname(scriptDir));
  const group = groups?.find(target => samePath(target.dir, active) && target.names.includes('sairn-init'));
  const detail = group?.ref ? 'The selected branch or tag still points to an older release. Reinstalling the same ref may not advance it.'
    : group ? 'The active copy still points to an older release. Check the original source and branch.' : env[refreshDetail] ?? '';
  return { report: failed(scope, { LocalPinVersion: local.version, RemoteVersion: remoteVersion, Pinned: Boolean(group?.ref), Detail: detail }, group) };
}

module.exports = { skillScope, installedHash, refreshSkill, refreshStage, probeFreshness, freshnessStage, refreshed };
