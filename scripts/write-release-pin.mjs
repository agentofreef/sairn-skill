// Build the Skill's release pin from packaged files, then write it only after every
// download location serves the same bytes.
// Usage: node scripts/write-release-pin.mjs <version> <dir>
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const { parsePin, releaseBases, expectedAssetNames } = require('../skills/sairn-init/scripts/release-pin.cjs');

const targets = ['windows-arm64', 'windows-x64', 'macos-arm64', 'macos-x64'];
const pinFile = join(dirname(fileURLToPath(import.meta.url)), '..', 'skills', 'sairn-init', 'scripts', 'release-pin.json');
const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');
const lower = value => (typeof value === 'string' ? value.toLowerCase() : value);

function localAsset(dir, name) {
  const file = join(dir, name);
  if (!fs.existsSync(file)) throw new Error(`Missing release asset: ${name}`);
  const bytes = fs.readFileSync(file);
  return { name, size: bytes.length, sha256: sha256(bytes) };
}

function optional(target, key, value) {
  if (value !== undefined && value !== null) target[key] = lower(value);
}

function addWindowsPins(runtime, desktop, entry = {}) {
  const pins = entry.Desktop ?? {};
  Object.assign(desktop, {
    uninstallKey: pins.UninstallKey, appSha256: lower(pins.AppSha256),
    uninstallerSha256: lower(pins.UninstallerSha256), noticeSha256: lower(pins.NoticeSha256),
  });
  optional(desktop, 'signerSha256', pins.SignerSha256);
  optional(desktop, 'appSignerSha256', pins.AppSignerSha256);
  optional(desktop, 'uninstallerSignerSha256', pins.UninstallerSignerSha256);
  optional(runtime, 'signerSha256', entry.Runtime?.SignerSha256);
}

export async function buildPin({ version, dir, previous = null, fetchBytes }) {
  const manifest = JSON.parse(fs.readFileSync(join(dir, 'sairn-release.json'), 'utf8'));
  if (manifest.version !== version) throw new Error(`sairn-release.json describes ${manifest.version}, not ${version}.`);
  const draft = { schema: 1, version, bases: releaseBases(version), macosTeamId: manifest.macos_team_id ?? null, targets: {} };
  for (const target of targets) {
    const names = expectedAssetNames(target);
    const runtime = localAsset(dir, names.runtime);
    const desktop = localAsset(dir, names.desktop);
    if (target.startsWith('windows-')) addWindowsPins(runtime, desktop, manifest.windows?.[target.slice('windows-'.length)]);
    draft.targets[target] = { fresh: previous?.targets?.[target]?.fresh === true, runtime, desktop };
  }
  const pin = parsePin(draft);
  const mismatches = [];
  for (const { runtime, desktop } of Object.values(pin.targets)) {
    for (const asset of [runtime, desktop]) {
      for (const url of pin.bases.map(base => base + asset.name)) {
        try {
          const bytes = await fetchBytes(url);
          if (bytes.length !== asset.size || sha256(bytes) !== asset.sha256) mismatches.push(`${url}: different bytes`);
        } catch (error) {
          mismatches.push(`${url}: ${error.message}`);
        }
      }
    }
  }
  if (mismatches.length) throw new Error(`Release locations do not serve the packaged bytes:\n${mismatches.join('\n')}`);
  return pin;
}

async function fetchBytes(url) {
  const response = await fetch(url, { redirect: 'follow' });
  if (!response.ok) throw new Error(`HTTP ${response.status}`);
  return Buffer.from(await response.arrayBuffer());
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [version, dir] = process.argv.slice(2);
  try {
    if (!version || !dir) throw new Error('usage: node scripts/write-release-pin.mjs <version> <dir>');
    let previous = null;
    try { previous = JSON.parse(fs.readFileSync(pinFile, 'utf8')); } catch (error) { if (error.code !== 'ENOENT') throw error; }
    const pin = await buildPin({ version, dir, previous, fetchBytes });
    fs.writeFileSync(pinFile, `${JSON.stringify(pin, null, 2)}\n`);
    console.log(`Wrote ${pinFile} for ${version}.`);
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
