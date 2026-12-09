'use strict';

const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const fs = require('node:fs');
const { tmpdir } = require('node:os');
const { basename, dirname, join, sep, win32 } = require('node:path');
const { test } = require('node:test');
const { buildSource, ensureRuntimeTools } = require('../skills/sairn-init/scripts/windows-build.cjs');

const version = '0.2.43';
const sourceCommit = 'a'.repeat(40);
const jcodeCommit = 'bd3c2a49736bae1c603835f88a82d952dcf20bb1';
const jcodeVersion = 'jcode v1.4.0-sairn.1';
const binFiles = ['agent-social-runtime.exe', 'agent-social-worker.exe', 'sairn.exe', 'jcode.exe'];
const llvmFolder = 'clang+llvm-23.1.7-aarch64-pc-windows-msvc';
const llvmDrivers = ['clang-cl.exe', 'clang.exe'];
const llvmHash = '68c706884a3f12f1946affcb70f1b35563324a35c0a1c4b8daf1d50f2cb8fd9c';
const pinnedJcode = 'fixture for the prebuilt stdin contract';
const pinnedJcodeHash = createHash('sha256').update(pinnedJcode).digest('hex');
const pinnedJcodeSigner = '8'.repeat(64);
const hash = file => createHash('sha256').update(fs.readFileSync(file)).digest('hex');

function fixture(t, { arch = 'x64', clean = false, wrongTag = false, wrongPatch = false, wrongArchive = false,
  untrustedSource = false, unsignedGit = false, badEncoding = false, partialLlvm = false, update = false, badJcode } = {}) {
  const root = fs.mkdtempSync(join(fs.realpathSync(tmpdir()), 'sairn build 漢 '));
  const stage = join(root, 'stage');
  const install = join(root, 'Program Files');
  const installX86 = join(root, 'Program Files (x86)');
  const system = join(root, 'Windows', 'System32');
  const curl = win32.join(system, 'curl.exe');
  const tar = join(system, 'tar.exe');
  const profile = join(root, 'Profile');
  const localAppData = join(profile, 'AppData', 'Local');
  const roaming = join(profile, 'AppData', 'Roaming');
  const programData = join(root, 'ProgramData');
  const node = join(install, 'nodejs', 'node.exe');
  const npm = join(dirname(node), 'node_modules', 'npm', 'bin', 'npm-cli.js');
  const git = join(localAppData, 'Programs', 'Git', 'bin', 'git.exe');
  const winget = join(install, 'WindowsApps', 'AppInstaller', 'winget.exe');
  const rustup = join(profile, '.cargo', 'bin', 'rustup.exe');
  const vs = join(install, 'VS Build Tools');
  const vc = join(vs, 'VC', 'Tools', 'MSVC', '14.44');
  const vcbin = join(vc, 'bin', `Host${arch}`, arch);
  const sdk = join(installX86, 'Windows Kits', '10');
  const sdkVersion = '10.0.26100.0';
  const sdkBin = join(sdk, 'bin', sdkVersion, arch);
  const sdkVerbatim = `${dirname(sdkBin)}${sep}${sep}${arch}`;
  const ucrt = arch === 'arm64' ? join(installX86, 'UCRT kit') : sdk;
  const ucrtVersion = arch === 'arm64' ? '10.0.25398.0' : sdkVersion;
  const clang = join(install, 'LLVM', 'bin', 'clang-cl.exe');
  const triple = arch === 'arm64' ? 'aarch64-pc-windows-msvc' : 'x86_64-pc-windows-msvc';
  const hasWebview = { value: !clean };
  const runs = [];
  const native = [];
  const approvals = [];
  const sourceAsset = { tag: 'jcode-v1.4.0-sairn.1', name: `jcode-windows-${arch}.exe`, sha256: pinnedJcodeHash, signer_sha256: pinnedJcodeSigner };
  const sourceUrl = `https://github.com/agentofreef/sairn-skill/releases/download/${sourceAsset.tag}/${sourceAsset.name}`;
  const ownerOnly = new Set([stage]);
  const file = (path, data = '') => {
    fs.mkdirSync(dirname(path), { recursive: true });
    fs.writeFileSync(path, data);
  };
  const addTools = {
    'Git.Git': () => file(git),
    'Microsoft.EdgeWebView2Runtime': () => { hasWebview.value = true; },
    'Rustlang.Rustup': () => file(rustup),
    'Microsoft.VisualStudio.2022.BuildTools': () => {
      file(join(installX86, 'Microsoft Visual Studio', 'Installer', 'vswhere.exe'));
      file(join(vs, 'VC', 'Auxiliary', 'Build', arch === 'arm64' ? 'vcvarsarm64.bat' : 'vcvars64.bat'));
      for (const name of ['link.exe', 'lib.exe', 'cl.exe']) file(join(vcbin, name));
      file(join(sdk, 'Lib', sdkVersion, 'um', arch, 'kernel32.lib'));
      file(join(ucrt, 'Lib', ucrtVersion, 'ucrt', arch, 'ucrt.lib'));
    },
  };
  for (const dir of [stage, roaming, programData]) fs.mkdirSync(dir, { recursive: true });
  for (const exe of [node, npm, winget, join(system, 'cmd.exe'), join(system, 'curl.exe'), tar]) file(exe);
  fs.mkdirSync(sdkBin, { recursive: true });
  if (!clean) {
    for (const add of Object.values(addTools)) add();
    file(clang);
    if (!partialLlvm) file(join(dirname(clang), 'clang.exe'));
  }
  const previousNode = process.execPath;
  process.execPath = node;
  t.after(() => {
    process.execPath = previousNode;
    fs.rmSync(root, { recursive: true, force: true });
  });

  const ctx = {
    arch, stage, binFiles, plan: { source: { enabled: true, tag: `source-v${version}`, commit: sourceCommit,
      jcode: update ? { [`windows-${arch}`]: sourceAsset } : {} } },
    windows: { programFiles: install, programFilesX86: installX86, localAppData, systemDir: system, sessionId: 1, userSid: 'S-1-5-21-1' },
    hash: path => basename(path) === `${llvmFolder}.tar.xz` && !wrongArchive ? llvmHash : hash(path),
    checkPath(path, { missing = false, ownerOnly: privatePath = false } = {}) {
      if (path === curl) path = join(system, 'curl.exe');
      const info = fs.lstatSync(path, { throwIfNoEntry: false });
      if (!info && missing) return false;
      assert.ok(info && !info.isSymbolicLink(), `unsafe fixture path: ${path}`);
      if (privatePath) assert.ok(ownerOnly.has(path));
      return true;
    },
    newPrivate(dir) {
      fs.mkdirSync(dir);
      ownerOnly.add(dir);
    },
    assertNative(exe) {
      assert.equal(fs.statSync(exe).isFile(), true);
      if (badJcode === 'machine' && basename(exe) === 'jcode.exe') throw new Error('Wrong PE machine');
      native.push(basename(exe));
    },
    ps(inline, env = {}) {
      assert.doesNotMatch(inline, /\.ps1|ExecutionPolicy|Unblock-File/i);
      assert.ok(!inline.includes(root));
      if (env.SAIRN_RELEASE_SIGNER) {
        assert.equal(env.SAIRN_RELEASE_SIGNER, pinnedJcodeSigner);
        assert.equal(hash(env.SAIRN_RELEASE_FILE), pinnedJcodeHash);
        return badJcode === 'signature' ? 'mismatch' : 'valid';
      }
      if (inline.includes('Zone.Identifier') || inline.includes('SAIRN_RELEASE_URL')) {
        assert.ok(env.SAIRN_RELEASE_FILE.startsWith(stage));
        if (basename(env.SAIRN_RELEASE_FILE) === 'jcode.exe') assert.equal(env.SAIRN_RELEASE_URL, sourceUrl);
        else assert.match(env.SAIRN_RELEASE_URL, /^https:\/\/github\.com\/llvm\/llvm-project\//);
        if (inline.includes('::Confirm(')) {
          if (badJcode === 'policy' && basename(env.SAIRN_RELEASE_FILE) === 'jcode.exe') throw new Error('Windows blocked this attachment');
          approvals.push(basename(env.SAIRN_RELEASE_FILE));
        }
        return '';
      }
      if (inline.includes('GetFolderPath')) return JSON.stringify({ profile, roaming, programData });
      if (inline.includes('DesktopAppInstaller')) return winget;
      if (inline.includes('Get-AuthenticodeSignature')) {
        assert.match(inline, /GetNameInfo\('SimpleName',\$false\) -ceq 'Johannes Schindelin'/);
        assert.equal(env.SAIRN_BUILD_FILE, git);
        return unsignedGit ? '' : 'yes';
      }
      if (inline.includes('Registry32')) return hasWebview.value ? 'yes' : '';
      if (inline.includes('ProductVersion')) return `${version}.0`;
      assert.fail('unexpected inline PowerShell query');
    },
    run(exe, args, { env, cwd, encoding }) {
      assert.ok(!args.some(arg => /\.ps1(?:\s|$)/i.test(arg)));
      if (exe !== curl) {
        for (const name of ['PATH', 'ComSpec', 'SystemRoot']) assert.ok(env[name]);
        for (const name of ['NODE_OPTIONS', 'RUSTC_WRAPPER', 'GITHUB_TOKEN', 'OPENAI_API_KEY', 'npm_config_registry']) {
          assert.equal(env[name], undefined);
        }
      }
      runs.push({ exe, args, env: { ...env }, cwd });
      const ok = (stdout = '') => ({ status: 0, stdout, stderr: '' });
      if (exe === curl) {
        if (update && args.at(-1) === sourceUrl) {
          file(args[args.indexOf('--output') + 1], badJcode === 'digest' ? 'wrong Jcode' : pinnedJcode);
          return ok();
        }
        assert.deepEqual(args.slice(-2), ['--', `https://github.com/llvm/llvm-project/releases/download/llvmorg-23.1.7/${encodeURIComponent(llvmFolder)}.tar.xz`]);
        assert.ok(args.includes('=https'));
        file(args[args.indexOf('--output') + 1]);
        return ok();
      }
      if (exe === tar) {
        assert.deepEqual(args.slice(-4), ['--', ...llvmDrivers.map(name => `${llvmFolder}/bin/${name}`), `${llvmFolder}/lib/clang/23`]);
        for (const name of llvmDrivers) file(join(args[args.indexOf('-C') + 1], llvmFolder, 'bin', name));
        return ok();
      }
      if (exe === node) {
        if (args[0] === '--version') return ok('v22.12.0');
        assert.equal(args[0], npm);
        assert.notEqual(env.NPM_CONFIG_USERCONFIG, env.NPM_CONFIG_GLOBALCONFIG);
        assert.equal(env.NPM_CONFIG_REGISTRY, 'https://registry.npmjs.org/');
        return ok(args[1] === '--version' ? '11.1.0' : '');
      }
      if (exe === winget) {
        if (args[0] === 'source') return ok(JSON.stringify({ Name: 'winget', Type: 'Microsoft.PreIndexed.Package',
          Arg: untrustedSource ? 'https://example.invalid/' : 'https://cdn.winget.microsoft.com/cache' }));
        assert.deepEqual(args.slice(0, 7), ['install', '--id', args[2], '--exact', '--source', 'winget', '--no-upgrade']);
        addTools[args[2]]();
        return ok();
      }
      if (exe === git) {
        if (args[0] === '--version') return ok('git version 2.56.1.windows.2');
        assert.ok(args.includes('protocol.allow=never') && args.includes('credential.helper='));
        assert.equal(env.GIT_CONFIG_NOSYSTEM, '1');
        if (args.includes('init')) fs.mkdirSync(args.at(-1));
        const checkout = args[args.indexOf('-C') + 1];
        if (args.includes('fetch')) {
          assert.ok(args.includes('--no-recurse-submodules'));
          assert.equal(args.at(-1), basename(checkout) === 'kit' ? `refs/tags/source-v${version}` : 'refs/tags/v1.4.0');
        }
        if (args.includes('rev-parse')) return ok(basename(checkout) === 'jcode' ? jcodeCommit : wrongTag ? 'b'.repeat(40) : sourceCommit);
        if (args.includes('checkout') && basename(checkout) === 'kit') {
          file(join(checkout, 'release-versions.json'), JSON.stringify({ desktop: version }));
          for (const dir of ['native-cli', 'native-daemon', join('desktop-tauri', 'src-tauri')]) {
            file(join(checkout, dir, 'Cargo.toml'), `[package]\nversion = "${version}"\n\n[dependencies]\n`);
          }
          file(join(checkout, 'desktop-tauri', 'src-tauri', 'licenses', 'OFL-KaTeX.txt'), 'fixture license');
          for (const name of ['jcode-v1.4.0-stdin.patch', 'jcode-v1.4.0-stdin-no-logs.patch']) {
            file(join(checkout, 'third_party', name), wrongPatch && name.includes('no-logs') ? 'modified' :
              fs.readFileSync(join(__dirname, '..', 'third_party', name)));
          }
        }
        if (args.includes('checkout') && basename(checkout) === 'jcode') file(join(checkout, 'Cargo.toml'), '[workspace]\n');
        return ok();
      }
      if (basename(exe) === 'vswhere.exe') return ok(vs);
      if (basename(exe) === 'cmd.exe') {
        assert.equal(encoding, 'utf16le');
        assert.deepEqual(args, ['/d', '/u', '/v:off', '/c', 'call', `.\\${arch === 'arm64' ? 'vcvarsarm64.bat' : 'vcvars64.bat'}`, '>nul', '&&', 'set']);
        if (badEncoding) return ok('P\0a\0t\0h\0=\0');
        return ok([`Path=${vcbin};${sdkVerbatim};${system}`, `VCToolsInstallDir=${vc}`, `WindowsSdkDir=${sdk}`,
          `UniversalCRTSdkDir=${ucrt}`, `UCRTVersion=${ucrtVersion}`,
          `WindowsSdkVerBinPath=${sdkVerbatim}${sep}`,
          `WindowsSDKVersion=${sdkVersion}\\`, `INCLUDE=${sdk}`, `LIB=${sdk}`, 'NODE_OPTIONS=ignored'].join('\r\n'));
      }
      if (exe === rustup) {
        if (args[0] === 'toolchain') return ok();
        if (args.includes('rustc')) return ok(`release: 1.100.1\nhost: ${triple}`);
        assert.ok(args.includes('--locked') && args.includes(triple));
        assert.equal(cwd, system);
        assert.equal(env.PATH.split(';')[0], vcbin);
        assert.ok(env.PATH.split(';').includes(sdkBin));
        if (arch === 'arm64') {
          const llvmBin = env.PATH.split(';')[1];
          assert.equal(env.CC_aarch64_pc_windows_msvc, join(llvmBin, 'clang-cl.exe'));
          assert.ok(fs.existsSync(join(llvmBin, 'clang.exe')));
        }
        assert.equal(env[`CARGO_TARGET_${triple.toUpperCase().replace(/-/g, '_')}_LINKER`], join(vcbin, 'link.exe'));
        assert.equal(env.WindowsSdkVerBinPath, `${sdkBin}${sep}`);
        assert.ok(args[args.indexOf('--manifest-path') + 1].startsWith(stage));
        const apps = args.flatMap((arg, index) => arg === '--bin' ? [args[index + 1]] : []);
        for (const name of apps) file(join(env.CARGO_TARGET_DIR, triple, 'release', `${name}.exe`), name);
        if (apps.includes('jcode')) assert.equal(env.JCODE_BUILD_SEMVER, '1.4.0-sairn.1');
        if (apps.includes('agent-social-worker')) {
          assert.equal(env.SAIRN_WINDOWS_JCODE_SHA256, hash(join(stage, 'source-build', 'bin', 'jcode.exe')));
          assert.equal(env.JCODE_BUILD_SEMVER, undefined);
        }
        return ok();
      }
      if (basename(exe) === 'jcode.exe') return ok(args.includes('--help') ? (badJcode === 'stdin' ? 'Options:' : 'Options:\n    --stdin  Read stdin') : jcodeVersion);
      if (basename(exe) === 'sairn.exe') return ok(JSON.stringify({ version }));
      if (binFiles.includes(basename(exe))) return ok(`${basename(exe, '.exe')} ${version}`);
      assert.fail(`unexpected executable: ${basename(exe)}`);
    },
  };
  return { ctx, runs, native, git, approvals };
}

for (const arch of ['x64', 'arm64']) {
  test(`stages a pinned native ${arch} suite without loading PowerShell scripts`, t => {
    const { ctx, runs, native, git, approvals } = fixture(t, { arch, clean: arch === 'arm64' });
    const candidate = buildSource(ctx);
    assert.deepEqual([candidate.version, candidate.sourceCommit, candidate.jcodeVersion], [version, sourceCommit, jcodeVersion]);
    assert.deepEqual(fs.readdirSync(candidate.bin).sort(), [...binFiles].sort());
    assert.equal(fs.readFileSync(join(dirname(candidate.desktopExe), 'licenses', 'OFL-KaTeX.txt'), 'utf8'), 'fixture license');
    for (const name of [...binFiles, 'sairn-desktop.exe', 'node.exe']) assert.ok(native.includes(name));
    assert.equal(runs.filter(({ args }) => args.includes('apply')).length, 2);
    assert.deepEqual(runs.filter(({ args }) => args[0] === 'install').map(({ args }) => args[2]), arch === 'arm64' ?
      ['Git.Git', 'Microsoft.EdgeWebView2Runtime', 'Rustlang.Rustup', 'Microsoft.VisualStudio.2022.BuildTools'] : []);
    assert.deepEqual(approvals, arch === 'arm64' ? [`${llvmFolder}.tar.xz`, ...llvmDrivers] : []);
    assert.equal(runs.filter(({ args }) => args.includes('--no-same-permissions')).length, arch === 'arm64' ? 1 : 0);
    assert.ok(runs.some(({ exe, args }) => exe === git && args[0] === '--version'));
  });
  test(`updates from the exact ${arch} Kit tag using the patched prebuilt Jcode`, t => {
    const { ctx, runs, approvals } = fixture(t, { arch, update: true });
    const candidate = buildSource(ctx, { update: true });
    assert.deepEqual([candidate.version, candidate.sourceCommit, candidate.jcodeVersion, candidate.jcodeSha256],
      [version, sourceCommit, jcodeVersion, pinnedJcodeHash]);
    assert.equal(hash(join(candidate.bin, 'jcode.exe')), pinnedJcodeHash);
    assert(approvals.includes('jcode.exe'));
    assert.deepEqual(runs.filter(({ args }) => args.includes('fetch')).map(({ args }) => args.at(-1)), [`refs/tags/source-v${version}`]);
    assert(!runs.some(({ args }) => args.includes('apply') || (args.includes('cargo') && args.includes('jcode'))));
  });
}

test('an update without a current architecture Jcode pin never invokes a tool', t => {
  const { ctx, runs } = fixture(t);
  assert.throws(() => buildSource(ctx, { update: true }), /No pinned prebuilt/);
  assert.deepEqual(runs, []);
});

for (const [badJcode, expected] of [['digest', /SHA-256 mismatch/], ['machine', /PE machine/], ['signature', /signing certificate/],
  ['policy', /attachment approval failed/], ['stdin', /stdin support|stdin prompt support|stdin contract/]]) {
  test(`the prebuilt Jcode must pass the ${badJcode} check before Runtime Cargo`, t => {
    const { ctx, runs } = fixture(t, { update: true, badJcode });
    assert.throws(() => buildSource(ctx, { update: true }), expected);
    assert(!runs.some(({ args }) => args.includes('cargo')));
  });
}

test('stages both ARM64 drivers if installed LLVM has only clang-cl', t => {
  const { ctx, approvals } = fixture(t, { arch: 'arm64', partialLlvm: true });
  buildSource(ctx);
  assert.deepEqual(approvals, [`${llvmFolder}.tar.xz`, ...llvmDrivers]);
});

test('rejects a mismatched LLVM archive before extraction or Cargo', t => {
  const { ctx, runs } = fixture(t, { arch: 'arm64', clean: true, wrongArchive: true });
  assert.throws(() => buildSource(ctx), /SHA-256 mismatch: clang/);
  assert.ok(!runs.some(({ args }) => args.includes('--no-same-permissions') || args.includes('cargo')));
});

test('rejects unsafe pins and names before running a tool', t => {
  const { ctx, runs } = fixture(t);
  const pin = ctx.plan.source;
  assert.throws(() => buildSource({ ...ctx, plan: { source: { ...pin, tag: '--upload-pack=unexpected' } } }), /source pin/i);
  assert.throws(() => buildSource({ ...ctx, binFiles: ['..\\sairn.exe', ...binFiles.slice(1)] }), /artifact names/i);
  assert.equal(runs.length, 0);
});

test('does not mistake misdecoded MSVC output for missing prerequisites', t => {
  const { ctx, runs } = fixture(t, { badEncoding: true });
  assert.throws(() => buildSource(ctx), /did not decode MSVC setup output as UTF-16LE/);
  assert.ok(!runs.some(({ args }) => args[0] === 'install'));
});

for (const [option, error] of [['wrongTag', /does not match its approved commit/], ['wrongPatch', /patch hash mismatch/]]) {
  test(`fails closed on ${option} before applying a patch or invoking Cargo`, t => {
    const { ctx, runs } = fixture(t, { [option]: true });
    assert.throws(() => buildSource(ctx), error);
    assert.ok(!runs.some(({ args }) => args.includes('apply') || args.includes('cargo')));
  });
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
