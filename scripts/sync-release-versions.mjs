import { readFileSync, writeFileSync } from 'node:fs';

const root = new URL('../', import.meta.url);
const { desktop: version } = JSON.parse(readFileSync(new URL('release-versions.json', root), 'utf8'));
if (!/^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/.test(version)) throw new Error('Invalid Agent Kit release version');
const args = process.argv.slice(2);
const write = args.length === 1 && args[0] === '--write';
if (args.length && !write) throw new Error('Expected no arguments (check), or --write');

const jsonVersion = /^(  "version": ")[^"]+("[ ,]*\r?$)/m;
const npmRootVersion = /(^  "packages": \{\r?\n    "": \{\r?\n      "name": "[^"]+",\r?\n      "version": ")[^"]+("[ ,]*\r?$)/m;
const cargoVersion = /(^\[package\]\r?\nname = "[^"]+"\r?\nversion = ")[^"]+("\r?$)/m;
const lockVersion = (name) => new RegExp(`(^\\[\\[package\\]\\]\\r?\\nname = "${name}"\\r?\\nversion = ")[^"]+("\\r?$)`, 'm');
const targets = [
  ['desktop-tauri/package.json', jsonVersion],
  ['desktop-tauri/package-lock.json', jsonVersion, npmRootVersion],
  ['desktop-tauri/src-tauri/tauri.conf.json', jsonVersion],
  ['desktop-tauri/src-tauri/Cargo.toml', cargoVersion],
  ['desktop-tauri/src-tauri/Cargo.lock', lockVersion('sairn-desktop')],
  ['native-daemon/Cargo.toml', cargoVersion],
  ['native-daemon/Cargo.lock', lockVersion('agent-social-runtime')],
  ['native-cli/Cargo.toml', cargoVersion],
  ['native-cli/Cargo.lock', lockVersion('sairn')],
];

for (const [file, ...fields] of targets) {
  const location = new URL(file, root);
  const original = readFileSync(location, 'utf8');
  let updated = original;
  for (const field of fields) {
    if (!field.test(updated)) throw new Error(`Cannot find release version in ${file}`);
    updated = updated.replace(field, (_match, prefix, suffix) => `${prefix}${version}${suffix}`);
  }
  if (updated === original) continue;
  if (write) writeFileSync(location, updated);
  else {
    console.error(`Version drift in ${file}; run node scripts/sync-release-versions.mjs --write`);
    process.exitCode = 1;
  }
}
