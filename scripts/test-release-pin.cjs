'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const { tmpdir } = require('node:os');
const { join } = require('node:path');
const { test } = require('node:test');
const { parsePin, readPin, releaseBases, assetUrls, expectedAssetNames } = require('../skills/sairn-init/scripts/release-pin.cjs');

const version = '0.2.52';
const hash = digit => digit.repeat(64);

function validPin() {
  const targets = {};
  for (const target of ['windows-arm64', 'windows-x64', 'macos-arm64', 'macos-x64']) {
    const names = expectedAssetNames(target);
    targets[target] = {
      runtime: { name: names.runtime, size: 1024, sha256: hash('1') },
      desktop: { name: names.desktop, size: 2048, sha256: hash('2') },
    };
    if (target.startsWith('windows-')) {
      Object.assign(targets[target].desktop, {
        uninstallKey: 'SAIRN', appSha256: hash('3'), uninstallerSha256: hash('4'), noticeSha256: hash('5'),
      });
    }
  }
  return { schema: 1, version, bases: releaseBases(version), macosTeamId: null, targets };
}

test('accepts a complete pin and builds asset URLs', () => {
  const pin = parsePin(validPin());
  assert.deepEqual(assetUrls(pin, 'sairn-runtime-windows-arm64.zip'), [
    'https://social.foundry-router.online/release/0.2.52/sairn-runtime-windows-arm64.zip',
    'https://github.com/agentofreef/sairn-skill/releases/download/runtime-v0.2.52/sairn-runtime-windows-arm64.zip',
  ]);
  assert.ok(Object.isFrozen(pin.targets));
  assert.ok(Object.isFrozen(pin.targets['windows-arm64'].desktop));
});

test('reads a pin file and rejects the retired signer pins', () => {
  const file = join(fs.mkdtempSync(join(tmpdir(), 'sairn-pin-')), 'release-pin.json');
  fs.writeFileSync(file, JSON.stringify(validPin()));
  assert.equal(readPin(file).targets['windows-arm64'].desktop.appSha256, hash('3'));
  for (const [asset, key] of [['runtime', 'signerSha256'], ['desktop', 'signerSha256'], ['desktop', 'appSignerSha256'], ['desktop', 'uninstallerSignerSha256']]) {
    const pin = validPin();
    pin.targets['windows-arm64'][asset][key] = hash('6');
    assert.throws(() => parsePin(pin), new RegExp(`unknown windows-arm64\\.${asset} field ${key}`));
  }
});

test('rejects anything but the two fixed bases', () => {
  const [cloudflare, github] = releaseBases(version);
  for (const bases of [
    [github, cloudflare],
    [cloudflare],
    ['https://social.foundry-router.online/release/latest/', github],
    [cloudflare.replace('https:', 'http:'), github],
  ]) {
    assert.throws(() => parsePin({ ...validPin(), bases }), /Invalid release pin/);
  }
});

test('rejects unstable versions and other schemas', () => {
  assert.throws(() => parsePin({ ...validPin(), version: '0.2.52-rc.1' }), /Invalid release pin/);
  assert.throws(() => parsePin({ ...validPin(), schema: 2 }), /Invalid release pin/);
});

test('rejects unsafe or mismatched asset names', () => {
  for (const name of ['../x.zip', 'sairn-runtime-windows-x64.zip']) {
    const pin = validPin();
    pin.targets['windows-arm64'].runtime.name = name;
    assert.throws(() => parsePin(pin), /Invalid release pin/);
  }
});

test('rejects bad sizes, digests and the retired fresh flag', () => {
  for (const change of [
    pin => { pin.targets['windows-arm64'].runtime.size = 0; },
    pin => { pin.targets['windows-arm64'].runtime.size = 268435457; },
    pin => { pin.targets['windows-arm64'].runtime.sha256 = 'A'.repeat(64); },
    pin => { pin.targets['windows-arm64'].runtime.sha256 = '1'.repeat(63); },
    pin => { pin.targets['windows-arm64'].fresh = true; },
  ]) {
    const pin = validPin();
    change(pin);
    assert.throws(() => parsePin(pin), /Invalid release pin/);
  }
});

test('requires the Windows Desktop receipt hashes', () => {
  const missing = validPin();
  delete missing.targets['windows-x64'].desktop.appSha256;
  assert.throws(() => parsePin(missing), /Invalid release pin/);
  const otherKey = validPin();
  otherKey.targets['windows-x64'].desktop.uninstallKey = 'Other';
  assert.throws(() => parsePin(otherKey), /Invalid release pin/);
});

test('rejects unknown targets and fields', () => {
  const unknownTarget = validPin();
  unknownTarget.targets['linux-x64'] = unknownTarget.targets['macos-x64'];
  assert.throws(() => parsePin(unknownTarget), /Invalid release pin/);
  assert.throws(() => parsePin({ ...validPin(), latest: '0.2.52' }), /Invalid release pin/);
});
