'use strict';

// The Skill's release pin: the only input for installing or updating the Agent Kit.
// Fresh setup and updates read it; nothing asks a server which version is "latest".
const fs = require('node:fs');
const { join } = require('node:path');

const cloudflareRelease = 'https://social.foundry-router.online/release/';
const githubRelease = 'https://github.com/agentofreef/sairn-skill/releases/download/';
const stableVersion = /^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$/;
const sha256 = /^[0-9a-f]{64}$/;
const maxSize = 256 * 1024 * 1024;
const targets = ['windows-arm64', 'windows-x64', 'macos-arm64', 'macos-x64'];

function fail(reason) {
  throw new Error(`Invalid release pin: ${reason}.`);
}

function releaseBases(version) {
  return [`${cloudflareRelease}${version}/`, `${githubRelease}runtime-v${version}/`];
}

function expectedAssetNames(target) {
  const [os, arch] = target.split('-');
  return os === 'windows'
    ? { runtime: `sairn-runtime-windows-${arch}.zip`, desktop: `sairn-desktop-windows-${arch}.exe` }
    : { runtime: `sairn-runtime-macos-${arch}.tar.gz`, desktop: `sairn-desktop-macos-${arch}.zip` };
}

function assetUrls(pin, name) {
  return pin.bases.map(base => base + name);
}

function object(value, label) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) fail(`${label} must be an object`);
  const extra = Object.keys(value).filter(key => !object.allowed.includes(key));
  if (extra.length) fail(`unknown ${label} field ${extra[0]}`);
}

function only(value, label, allowed) {
  object.allowed = allowed;
  object(value, label);
}

function digest(value, label) {
  if (typeof value !== 'string' || !sha256.test(value)) fail(`${label} must be a lowercase SHA-256`);
}

function asset(value, name, label, { windows, receipt }) {
  const signers = windows ? ['signerSha256', ...(receipt ? ['appSignerSha256', 'uninstallerSignerSha256'] : [])] : [];
  const hashes = receipt ? ['appSha256', 'uninstallerSha256', 'noticeSha256'] : [];
  only(value, label, ['name', 'size', 'sha256', ...(receipt ? ['uninstallKey'] : []), ...hashes, ...signers]);
  if (value.name !== name) fail(`${label}.name must be ${name}`);
  if (!Number.isSafeInteger(value.size) || value.size < 1 || value.size > maxSize) fail(`${label}.size is out of range`);
  digest(value.sha256, `${label}.sha256`);
  for (const key of hashes) digest(value[key], `${label}.${key}`);
  for (const key of signers) if (Object.hasOwn(value, key)) digest(value[key], `${label}.${key}`);
  if (receipt && value.uninstallKey !== 'SAIRN') fail(`${label}.uninstallKey must be SAIRN`);
}

function freeze(value) {
  if (value && typeof value === 'object') {
    for (const child of Object.values(value)) freeze(child);
    Object.freeze(value);
  }
  return value;
}

function parsePin(value) {
  only(value, 'pin', ['schema', 'version', 'bases', 'macosTeamId', 'targets']);
  const pin = structuredClone(value);
  if (pin.schema !== 1) fail('schema must be 1');
  if (typeof pin.version !== 'string' || !stableVersion.test(pin.version)) fail('version must be a stable SemVer');
  const bases = releaseBases(pin.version);
  if (!Array.isArray(pin.bases) || pin.bases.length !== bases.length || pin.bases.some((base, index) => base !== bases[index])) {
    fail('bases must be the SAIRN release site, then GitHub, for this version');
  }
  if (pin.macosTeamId != null && !/^[A-Z0-9]{10}$/.test(pin.macosTeamId)) fail('macosTeamId must be an Apple team ID or null');
  only(pin.targets, 'targets', targets);
  if (!Object.keys(pin.targets).length) fail('targets must not be empty');
  for (const [target, entry] of Object.entries(pin.targets)) {
    only(entry, target, ['fresh', 'runtime', 'desktop']);
    if (typeof entry.fresh !== 'boolean') fail(`${target}.fresh must be true or false`);
    const names = expectedAssetNames(target);
    const windows = target.startsWith('windows-');
    asset(entry.runtime, names.runtime, `${target}.runtime`, { windows, receipt: false });
    asset(entry.desktop, names.desktop, `${target}.desktop`, { windows, receipt: windows });
  }
  return freeze(pin);
}

function readPin(file = join(__dirname, 'release-pin.json')) {
  return parsePin(JSON.parse(fs.readFileSync(file, 'utf8')));
}

module.exports = { parsePin, readPin, releaseBases, assetUrls, expectedAssetNames };
