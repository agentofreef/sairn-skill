import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { buildPin } from './write-release-pin.mjs';

const require = createRequire(import.meta.url);
const { releaseBases, expectedAssetNames } = require('../skills/sairn-init/scripts/release-pin.cjs');

const version = '9.9.9';
const targets = ['windows-arm64', 'windows-x64', 'macos-arm64', 'macos-x64'];
const hex = digit => digit.repeat(64);

function releaseDir() {
  const dir = fs.mkdtempSync(join(tmpdir(), 'sairn-pin-writer-'));
  const files = new Map();
  for (const target of targets) {
    for (const name of Object.values(expectedAssetNames(target))) {
      const bytes = Buffer.from(name);
      fs.writeFileSync(join(dir, name), bytes);
      files.set(name, bytes);
    }
  }
  const desktop = { UninstallKey: 'SAIRN', AppSha256: hex('a'), UninstallerSha256: hex('b'), NoticeSha256: hex('c') };
  fs.writeFileSync(join(dir, 'sairn-release.json'), JSON.stringify({
    version, macos_team_id: null,
    windows: { arm64: { Desktop: desktop }, x64: { Desktop: { ...desktop, AppSha256: hex('d') } } },
  }));
  return { dir, files };
}

function served(files, overrides = {}) {
  return async url => {
    if (Object.hasOwn(overrides, url)) return overrides[url];
    const name = url.slice(url.lastIndexOf('/') + 1);
    if (!files.has(name) || !releaseBases(version).some(base => url === base + name)) throw new Error(`unexpected URL ${url}`);
    return files.get(name);
  };
}

test('writes sizes, digests, bases and receipt hashes', async () => {
  const { dir, files } = releaseDir();
  const pin = await buildPin({ version, dir, fetchBytes: served(files) });
  assert.deepEqual(pin.bases, releaseBases(version));
  assert.equal(pin.targets['windows-arm64'].desktop.appSha256, hex('a'));
  assert.equal(pin.targets['windows-x64'].desktop.appSha256, hex('d'));
  const runtime = pin.targets['macos-x64'].runtime;
  assert.equal(runtime.size, files.get(runtime.name).length);
  assert.equal(runtime.sha256, createHash('sha256').update(files.get(runtime.name)).digest('hex'));
  assert.equal(pin.macosTeamId, null);
});

test('keeps fresh flags from the previous pin', async () => {
  const { dir, files } = releaseDir();
  const previous = structuredClone(await buildPin({ version, dir, fetchBytes: served(files) }));
  previous.targets['windows-arm64'].fresh = true;
  const pin = await buildPin({ version, dir, previous, fetchBytes: served(files) });
  assert.equal(pin.targets['windows-arm64'].fresh, true);
  for (const target of targets.slice(1)) assert.equal(pin.targets[target].fresh, false);
});

test('refuses when a base serves different bytes', async () => {
  const { dir, files } = releaseDir();
  const githubUrl = releaseBases(version)[1] + expectedAssetNames('windows-arm64').runtime;
  await assert.rejects(
    buildPin({ version, dir, fetchBytes: served(files, { [githubUrl]: Buffer.from('tampered') }) }),
    error => error.message.includes(githubUrl),
  );
});

test('refuses when an asset is missing from the directory', async () => {
  const { dir, files } = releaseDir();
  fs.rmSync(join(dir, expectedAssetNames('macos-arm64').desktop));
  await assert.rejects(buildPin({ version, dir, fetchBytes: served(files) }), /sairn-desktop-macos-arm64\.zip/);
});
