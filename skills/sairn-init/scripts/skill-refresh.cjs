'use strict';

// Before an update, refresh the Skills so the updater and its release pin are the newest
// published ones, then confirm that against main's pin. The skills CLI's own exit code and
// message are not trusted: skills 1.10.1 says "up to date" after a failed global check.
const fs = require('node:fs');
const os = require('node:os');
const { dirname, join } = require('node:path').win32;
const { parsePin, readPin } = require('./release-pin.cjs');
const { curl } = require('./windows-release.cjs');

const skillsCli = 'skills@1.10.1';
const mainPin = 'https://raw.githubusercontent.com/agentofreef/sairn-skill/main/skills/sairn-init/scripts/release-pin.json';
const proxyVariables = ['HTTPS_PROXY', 'HTTP_PROXY', 'NO_PROXY', 'https_proxy', 'http_proxy', 'no_proxy'];

function newer(left, right) {
  const [a, b] = [left, right].map(version => version.split('.').map(Number));
  const index = a.findIndex((part, i) => part !== b[i]);
  return index !== -1 && a[index] > b[index];
}

// A project install has skills-lock.json in an ancestor directory; anything else is global.
function skillScope(scriptDir, exists = fs.existsSync, home = os.homedir()) {
  for (let dir = scriptDir; ; dir = dirname(dir)) {
    if (exists(join(dir, 'skills-lock.json'))) return { flag: '--project', cwd: dir };
    if (dirname(dir) === dir) return { flag: '--global', cwd: home };
  }
}

function refreshSkill(ctx, scope, { execPath = process.execPath, exists = fs.existsSync, env = process.env } = {}) {
  const npx = join(dirname(execPath), 'node_modules', 'npm', 'bin', 'npx-cli.js');
  if (!exists(npx)) return { ok: false, detail: 'npm npx-cli.js not found' };
  const proxies = Object.fromEntries(proxyVariables.filter(name => env[name]).map(name => [name, env[name]]));
  const result = ctx.run(execPath, [npx, '--yes', skillsCli, 'update', 'sairn', 'sairn-init', scope.flag, '-y'],
    { cwd: scope.cwd, timeout: 180_000, allowFailure: true, env: { ...ctx.env, ...proxies } });
  return { ok: result.status === 0, detail: (result.stderr || result.stdout || '').slice(-500) };
}

function probeFreshness(ctx, localVersion, { fetch = url => curl(ctx, ['--max-time', '30', '--max-filesize', '65536', '--', url], 35_000) } = {}) {
  try {
    const result = fetch(mainPin);
    if (result.status !== 0) return { state: 'unconfirmed', remoteVersion: null };
    const remoteVersion = parsePin(JSON.parse(result.stdout)).version;
    return { state: newer(remoteVersion, localVersion) ? 'stale' : 'confirmed', remoteVersion };
  } catch {
    return { state: 'unconfirmed', remoteVersion: null };
  }
}

// Stage 1 of --update: refresh, re-read the pin from disk, then either report a refresh that did
// not take effect or ask main() to re-run the refreshed updater with the confirmation state.
function updateStage1(ctx, { scriptDir = __dirname, refresh = refreshSkill, probe = probeFreshness, localPin = readPin } = {}) {
  const scope = skillScope(scriptDir);
  const refreshed = refresh(ctx, scope);
  const local = localPin();
  const { state, remoteVersion } = probe(ctx, local.version);
  if (state !== 'stale') return { reexec: state };
  return { report: {
    Status: 'skill-refresh-failed', LocalPinVersion: local.version, RemoteVersion: remoteVersion,
    Command: `npx.cmd skills update sairn sairn-init ${scope.flag} -y`, Detail: refreshed.detail,
  } };
}

module.exports = { skillScope, refreshSkill, probeFreshness, updateStage1 };
