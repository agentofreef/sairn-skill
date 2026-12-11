'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const { tmpdir } = require('node:os');
const { dirname, join } = require('node:path');
const { test } = require('node:test');
const { ensureRuntimeTools } = require('../skills/sairn-init/scripts/windows-build.cjs');

function fixture(t, { arch = 'x64', clean = false, untrustedSource = false, unsignedGit = false } = {}) {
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
    'Git.Git': () => file(git),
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
    ps(inline, env = {}) {
      assert.doesNotMatch(inline, /\.ps1|ExecutionPolicy|Unblock-File/i);
      assert.ok(!inline.includes(root));
      if (inline.includes('GetFolderPath')) return JSON.stringify({ profile, roaming, programData });
      if (inline.includes('DesktopAppInstaller')) return winget;
      if (inline.includes('Get-AuthenticodeSignature')) {
        assert.match(inline, /GetNameInfo\('SimpleName',\$false\) -ceq 'Johannes Schindelin'/);
        assert.equal(env.SAIRN_BUILD_FILE, git);
        return unsignedGit ? '' : 'yes';
      }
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
        if (args[0] === 'source') return ok(JSON.stringify({ Name: 'winget', Type: 'Microsoft.PreIndexed.Package',
          Arg: untrustedSource ? 'https://example.invalid/' : 'https://cdn.winget.microsoft.com/cache' }));
        assert.deepEqual(args.slice(0, 7), ['install', '--id', args[2], '--exact', '--source', 'winget', '--no-upgrade']);
        addTools[args[2]]();
        return ok();
      }
      if (exe === git) return ok('git version 2.56.1.windows.2');
      assert.fail(`unexpected executable: ${exe}`);
    },
  };
  return { ctx, runs, git };
}

test('does not recover from an unsigned Git binary or a substituted WinGet source', async t => {
  await t.test('unsigned Git is never run', t => {
    const { ctx, runs } = fixture(t, { unsignedGit: true });
    assert.throws(() => ensureRuntimeTools(ctx), /validly signed Git/);
    assert.equal(runs.length, 0);
  });
  await t.test('substituted WinGet source cannot install anything', t => {
    const { ctx, runs } = fixture(t, { clean: true, untrustedSource: true });
    assert.throws(() => ensureRuntimeTools(ctx), /not the official Microsoft community source/);
    assert.ok(!runs.some(({ args }) => args[0] === 'install'));
  });
});
