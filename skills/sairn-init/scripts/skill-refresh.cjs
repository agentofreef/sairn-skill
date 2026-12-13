'use strict';

// --update runs in two stages. Stage 1 (the installed code) refreshes the Skills, then re-runs
// install-windows.cjs from disk as `--update` with SAIRN_SKILL_REFRESHED=1. Stage 2 (the refreshed
// code, possibly a newer version) reads the refreshed pin with its own parser and checks it
// against main's. That argument and those two variables are a contract with every later
// version: never change them. The skills CLI's exit code and message are not trusted: skills
// 1.10.1 says "up to date" after a failed global check.
const fs = require('node:fs');
const os = require('node:os');
const { dirname, join } = require('node:path').win32;
const { readPin } = require('./release-pin.cjs');
const { curl, pick, proxyVariables } = require('./windows-release.cjs');

const skillsCli = 'skills@1.10.1';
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

function listsInit(read, file) {
  try { return Object.hasOwn(JSON.parse(read(file))?.skills ?? {}, 'sairn-init'); }
  catch { return false; }
}

// A project install has a skills-lock.json listing sairn-init in an ancestor directory. A lock
// for other Skills (for example one in the home folder above ~/.agents) does not count.
function skillScope(scriptDir, read = file => fs.readFileSync(file, 'utf8'), home = os.homedir()) {
  for (let dir = scriptDir; ; dir = dirname(dir)) {
    if (listsInit(read, join(dir, 'skills-lock.json'))) return { flag: '--project', cwd: dir };
    if (dirname(dir) === dir) return { flag: '--global', cwd: home };
  }
}

function failed(scope, fields) {
  return { Status: 'skill-refresh-failed', ...fields, Command: `npx.cmd skills update ${skillNames.join(' ')} ${scope.flag} -y`, Directory: scope.cwd };
}

function refreshSkill(ctx, scope, { execPath = process.execPath, exists = fs.existsSync, env = process.env } = {}) {
  const npx = join(dirname(execPath), 'node_modules', 'npm', 'bin', 'npx-cli.js');
  if (!exists(npx)) return { ok: false, detail: 'npm npx-cli.js not found' };
  try {
    const result = ctx.run(execPath, [npx, '--yes', skillsCli, 'update', ...skillNames, scope.flag, '-y'], {
      cwd: scope.cwd, timeout: 180_000, allowFailure: true,
      env: { ...ctx.env, ...pick([...proxyVariables, 'DO_NOT_TRACK', 'DISABLE_TELEMETRY'], env) },
    });
    return { ok: result.status === 0, detail: (result.stderr || result.stdout || '').slice(-500) };
  } catch (error) {
    if (error.code !== 'ETIMEDOUT') throw error;
    // Only the direct child was stopped; the skills CLI may still be rewriting the Skill.
    return { ok: false, timedOut: true, detail: 'The Skill refresh did not finish within 180 seconds and may still be changing the Skill files. Wait a minute, then run the update again.' };
  }
}

// Stage 1: refresh, then hand over to the refreshed file without reading any of it.
function refreshStage(ctx, { scriptDir = __dirname, refresh = refreshSkill } = {}) {
  const scope = skillScope(scriptDir);
  const result = refresh(ctx, scope);
  if (!result.ok) return { report: failed(scope, { Detail: result.detail || 'The skills command failed.' }) };
  return { env: { [refreshed]: '1', [refreshDetail]: result.detail || 'no output' } };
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
function freshnessStage(ctx, { scriptDir = __dirname, probe = probeFreshness, localPin = readPin, env = process.env } = {}) {
  const local = localPin();
  const { state, remoteVersion } = probe(ctx, local.version);
  if (state !== 'stale') return { freshness: state };
  return { report: failed(skillScope(scriptDir), { LocalPinVersion: local.version, RemoteVersion: remoteVersion, Detail: env[refreshDetail] ?? '' }) };
}

module.exports = { skillScope, refreshSkill, refreshStage, probeFreshness, freshnessStage, refreshed };
