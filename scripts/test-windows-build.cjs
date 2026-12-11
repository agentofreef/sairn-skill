'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const { tmpdir } = require('node:os');
const { dirname, join } = require('node:path');
const { test } = require('node:test');
const { ensureRuntimeTools } = require('../skills/sairn-init/scripts/windows-build.cjs');

function fixture(t, { arch = 'x64', clean = false, nonStandardGit = false, gitVersion = 'git version 2.56.1.windows.2' } = {}) {
  const root = fs.mkdtempSync(join(fs.realpathSync(tmpdir()), 'sairn build 漢 '));
  const install = join(root, 'Program Files');
  const system = join(root, 'Windows', 'System32');
  const profile = join(root, 'Profile');
  const localAppData = join(profile, 'AppData', 'Local');
  const roaming = join(profile, 'AppData', 'Roaming');
  const programData = join(root, 'ProgramData');
  const git = join(localAppData, 'Programs', 'Git', 'bin', 'git.exe');
  const winget = join(install, 'WindowsApps', 'AppInstaller', 'winget.exe');
  const hasWebview = { value: !clean };
  const runs = [];
  const file = (path, data = '') => {
    fs.mkdirSync(dirname(path), { recursive: true });
    fs.writeFileSync(path, data);
  };
  const addTools = {
    'Git.Git': () => file(nonStandardGit ? join(root, 'Tools', 'Git', 'bin', 'git.exe') : git),
    'Microsoft.EdgeWebView2Runtime': () => { hasWebview.value = true; },
  };
  for (const dir of [roaming, programData]) fs.mkdirSync(dir, { recursive: true });
  file(winget);
  if (!clean) for (const add of Object.values(addTools)) add();
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));

  const ctx = {
    arch,
    windows: { programFiles: install, programFilesX86: join(root, 'Program Files (x86)'), localAppData, systemDir: system },
    checkPath(path, { missing = false } = {}) {
      const info = fs.lstatSync(path, { throwIfNoEntry: false });
      if (!info && missing) return false;
      assert.ok(info && !info.isSymbolicLink(), `unsafe fixture path: ${path}`);
      return true;
    },
    ps(inline) {
      assert.doesNotMatch(inline, /\.ps1|ExecutionPolicy|Unblock-File|Get-AuthenticodeSignature/i);
      assert.ok(!inline.includes(root));
      if (inline.includes('GetFolderPath')) return JSON.stringify({ profile, roaming, programData });
      if (inline.includes('DesktopAppInstaller')) return winget;
      if (inline.includes('Registry32')) return hasWebview.value ? 'yes' : '';
      assert.fail('unexpected inline PowerShell query');
    },
    run(exe, args, { env }) {
      assert.ok(!args.some(arg => /\.ps1(?:\s|$)/i.test(arg)));
      for (const name of ['PATH', 'ComSpec', 'SystemRoot']) assert.ok(env[name]);
      for (const name of ['NODE_OPTIONS', 'GITHUB_TOKEN', 'OPENAI_API_KEY']) assert.equal(env[name], undefined);
      runs.push({ exe, args });
      const ok = (stdout = '') => ({ status: 0, stdout, stderr: '' });
      if (exe === winget) {
        assert.deepEqual(args.slice(0, 7), ['install', '--id', args[2], '--exact', '--source', 'winget', '--no-upgrade']);
        addTools[args[2]]();
        return ok();
      }
      if (exe === git) return ok(gitVersion);
      assert.fail(`unexpected executable: ${exe}`);
    },
  };
  return { ctx, runs, git };
}

test('uses Git for Windows from a standard location without a signature check', t => {
  const { ctx, runs, git } = fixture(t);
  assert.deepEqual(ensureRuntimeTools(ctx), { git });
  assert.deepEqual(runs.map(({ exe, args }) => [exe, ...args]), [[git, '--version']]);
});

test('installs missing prerequisites with --source winget without inspecting that source, so a mirror works', t => {
  const { ctx, runs, git } = fixture(t, { clean: true });
  assert.deepEqual(ensureRuntimeTools(ctx), { git });
  assert.deepEqual(runs.filter(({ args }) => args[0] === 'install').map(({ args }) => args[2]), ['Git.Git', 'Microsoft.EdgeWebView2Runtime']);
  assert.ok(!runs.some(({ args }) => args[0] === 'source'));
});

test('Git for Windows must be in a standard location and report a Git for Windows version', async t => {
  await t.test('a Git installed elsewhere is not used', t => {
    const { ctx } = fixture(t, { clean: true, nonStandardGit: true });
    assert.throws(() => ensureRuntimeTools(ctx), /not found in a standard install location/);
  });
  await t.test('a Git that does not report a Git for Windows version is refused', t => {
    const { ctx } = fixture(t, { gitVersion: 'git version 2.45.0' });
    assert.throws(() => ensureRuntimeTools(ctx), /could not verify the Git for Windows version/);
  });
  await t.test('an update does not install a missing Git', t => {
    const { ctx, runs } = fixture(t, { clean: true });
    assert.throws(() => ensureRuntimeTools(ctx, { update: true }), /repair the standard Git for Windows/);
    assert.equal(runs.length, 0);
  });
});
