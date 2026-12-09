'use strict';

const fs = require('node:fs');
const { basename, dirname, isAbsolute, join, parse, sep } = require('node:path');
const { download, confirmDownloadedFile, sourceJcodeAsset, stageSourceJcode } = require('./windows-release.cjs');

const LONG = 3_600_000;
const RUST = '1.100.1';
const LLVM = 'clang+llvm-23.1.7-aarch64-pc-windows-msvc';
const LLVM_DRIVERS = ['clang-cl.exe', 'clang.exe'];
const LLVM_ASSET = {
  name: `${LLVM}.tar.xz`,
  url: `https://github.com/llvm/llvm-project/releases/download/llvmorg-23.1.7/${encodeURIComponent(LLVM)}.tar.xz`,
  sha256: '68c706884a3f12f1946affcb70f1b35563324a35c0a1c4b8daf1d50f2cb8fd9c',
};
const KIT = 'https://github.com/agentofreef/sairn-skill.git';
const JCODE = {
  repository: 'https://github.com/1jehuang/jcode.git', tag: 'v1.4.0',
  commit: 'bd3c2a49736bae1c603835f88a82d952dcf20bb1', version: '1.4.0-sairn.1',
};
const PATCHES = [
  ['jcode-v1.4.0-stdin.patch', '89c9e57b1ca327c2b203e7be1a93d63bf83d0d6feb72bcf2d0768b9c10b478a8'],
  ['jcode-v1.4.0-stdin-no-logs.patch', 'be298d95a6a8aa3ceaffa0786f34faa5cedcb9c25442ec51900a7b5cf18a8cc8'],
];
const RUNTIME = ['sairn.exe', 'agent-social-runtime.exe', 'agent-social-worker.exe'];
const GIT_FLAGS = ['-c', 'protocol.allow=never', '-c', 'protocol.https.allow=always',
  '-c', 'http.sslVerify=true', '-c', 'http.followRedirects=false', '-c', 'credential.helper=',
  '-c', 'core.autocrlf=false', '-c', 'core.symlinks=false'];

const KNOWN_FOLDERS = `ConvertTo-Json -Compress @{
  profile = [Environment]::GetFolderPath('UserProfile')
  roaming = [Environment]::GetFolderPath('ApplicationData')
  programData = [Environment]::GetFolderPath('CommonApplicationData')
}`;
const OFFICIAL_WINGET = String.raw`
$packages = @(Get-AppxPackage -Name Microsoft.DesktopAppInstaller | Where-Object {
  $_.PackageFamilyName -ceq 'Microsoft.DesktopAppInstaller_8wekyb3d8bbwe' -and
  $_.SignatureKind -in 'Store','System' -and $_.InstallLocation -and -not $_.IsResourcePackage
})
if ($packages.Count -eq 1) {
  $app = [IO.Path]::Combine($packages[0].InstallLocation, 'winget.exe')
  if ([IO.File]::Exists($app) -and -not ([IO.File]::GetAttributes($app) -band [IO.FileAttributes]::ReparsePoint)) { $app }
}`;
const SIGNED_GIT = `
$file = Get-Item -LiteralPath $env:SAIRN_BUILD_FILE
$sig = Get-AuthenticodeSignature -LiteralPath $env:SAIRN_BUILD_FILE
if (-not $file.LinkType -and $file.VersionInfo.FileDescription -ceq 'Git for Windows' -and
    $sig.Status -eq 'Valid' -and $sig.SignatureType -eq 'Authenticode' -and
    $sig.SignerCertificate.GetNameInfo('SimpleName',$false) -ceq 'Johannes Schindelin') { 'yes' }
`;
const WEBVIEW2 = String.raw`
foreach ($hive in 'CurrentUser','LocalMachine') {
  $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey($hive, 'Registry32')
  try {
    $client = $base.OpenSubKey('Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}')
    if ($null -ne $client) {
      try {
        $version = [version]'0.0'
        if ([version]::TryParse($client.GetValue('pv'), [ref]$version) -and $version.Major -gt 0) { 'yes'; break }
      } finally { $client.Dispose() }
    }
  } finally { $base.Dispose() }
}`;
const PRODUCT_VERSION = '[Diagnostics.FileVersionInfo]::GetVersionInfo($env:SAIRN_BUILD_FILE).ProductVersion';

function target(ctx) {
  if (ctx.arch === 'arm64') return 'aarch64-pc-windows-msvc';
  if (ctx.arch === 'x64') return 'x86_64-pc-windows-msvc';
  throw new Error('A native Windows ARM64 or x64 target is required.');
}

function local(file) {
  if (typeof file !== 'string' || !isAbsolute(file) || /[";%!&|^<>\x00-\x1f]/.test(file) ||
      (process.platform === 'win32' && !/^[a-z]:\\[^\\]/i.test(file))) {
    throw new Error('An absolute local path without shell or PATH metacharacters is required for the Windows build.');
  }
  file = process.platform === 'win32' ? file.replace(/[\\/]+/g, '\\') : file.replace(/\/{2,}/g, '/');
  return file === parse(file).root ? file : file.replace(/[\\/]+$/, '');
}

function checked(ctx, file, { missing = false, directory = false } = {}) {
  file = local(file);
  if (ctx.checkPath(file, { missing }) === false) {
    if (missing) return false;
    throw new Error(`Missing Windows build input: ${basename(file)}.`);
  }
  const info = fs.lstatSync(file);
  if (directory ? !info.isDirectory() : !info.isFile()) {
    throw new Error(`Unexpected Windows build input type: ${basename(file)}.`);
  }
  return true;
}

function command(ctx, file, args, options, error) {
  const result = ctx.run(file, args, { timeout: 30_000, ...options, allowFailure: true });
  if (result.status !== 0) throw new Error(`${error ?? `${basename(file)} failed`} (exit ${result.status}).`);
  return result.stdout?.trim() ?? '';
}

function systemEnv(ctx) {
  const system = local(ctx.windows.systemDir);
  const root = dirname(system);
  return {
    PATH: `${system};${root}`, SystemRoot: root, WINDIR: root, SystemDrive: parse(system).root.slice(0, -1),
    ComSpec: join(system, 'cmd.exe'), PATHEXT: '.COM;.EXE;.BAT;.CMD', NoDefaultCurrentDirectoryInExePath: '1',
    ProgramFiles: local(ctx.windows.programFiles), ProgramW6432: local(ctx.windows.programFiles),
    'ProgramFiles(x86)': local(ctx.windows.programFilesX86), OS: 'Windows_NT',
    PROCESSOR_ARCHITECTURE: ctx.arch === 'arm64' ? 'ARM64' : 'AMD64',
  };
}

function folders(ctx) {
  const { profile, roaming, programData } = JSON.parse(ctx.ps(KNOWN_FOLDERS));
  return { profile: local(profile), roaming: local(roaming), programData: local(programData) };
}

function wingetInstall(ctx, id, flags) {
  const app = ctx.ps(OFFICIAL_WINGET);
  if (!app) throw new Error(`Install ${id} through your organization or enable Microsoft's official App Installer (WinGet) and retry.`);
  const winget = local(app);
  const known = folders(ctx);
  const appData = local(ctx.windows.localAppData);
  const temp = join(appData, 'Temp');
  const env = {
    ...systemEnv(ctx), USERPROFILE: known.profile, APPDATA: known.roaming, LOCALAPPDATA: appData,
    ProgramData: known.programData, TEMP: temp, TMP: temp,
  };
  const cwd = ctx.windows.systemDir;
  const exported = command(ctx, winget, ['source', 'export', '--name', 'winget'], { cwd, env },
    'Could not verify the official WinGet source');
  let source;
  try { source = JSON.parse(exported); } catch { throw new Error('Could not verify the official WinGet source.'); }
  if (source?.Name !== 'winget' || source.Arg !== 'https://cdn.winget.microsoft.com/cache' ||
      source.Type !== 'Microsoft.PreIndexed.Package') {
    throw new Error('The configured WinGet source is not the official Microsoft community source; setup did not change it.');
  }
  command(ctx, winget, ['install', '--id', id, '--exact', '--source', 'winget', '--no-upgrade',
    '--accept-package-agreements', '--accept-source-agreements', '--disable-interactivity', ...flags],
  { cwd, env, timeout: LONG, io: 'inherit' }, `WinGet could not install ${id}`);
}

function workerGit(ctx) {
  const roots = [ctx.windows.programFiles, join(local(ctx.windows.localAppData), 'Programs')];
  for (const root of roots) {
    const git = join(local(root), 'Git', 'bin', 'git.exe');
    if (!checked(ctx, git, { missing: true })) continue;
    if (ctx.ps(SIGNED_GIT, { SAIRN_BUILD_FILE: git }) !== 'yes') {
      throw new Error('Expected a regular, validly signed Git for Windows in the standard install location.');
    }
    const env = systemEnv(ctx);
    const output = command(ctx, git, ['--version'], { cwd: ctx.windows.systemDir, env }, 'Git for Windows could not run');
    if (!/^git version \d+\.\d+\.\d+\.windows\.\d+$/.test(output)) {
      throw new Error('The managed Worker could not verify the Git for Windows version.');
    }
    return git;
  }
  return null;
}

function ensureRuntimeTools(ctx, { update = false } = {}) {
  target(ctx);
  let git = workerGit(ctx);
  if (!git) {
    if (update) throw new Error('Verify or repair the standard Git for Windows installation before updating.');
    wingetInstall(ctx, 'Git.Git', ['--architecture', ctx.arch, '--scope', 'user', '--custom', '/o:PathOption=BashOnly']);
    git = workerGit(ctx);
    if (!git) throw new Error('Git for Windows was not found in a standard install location after WinGet recovery.');
  }
  if (ctx.ps(WEBVIEW2) !== 'yes') {
    if (update) throw new Error('Verify or repair the official WebView2 Runtime before updating.');
    wingetInstall(ctx, 'Microsoft.EdgeWebView2Runtime', ['--architecture', ctx.arch, '--scope', 'user']);
    if (ctx.ps(WEBVIEW2) !== 'yes') throw new Error('The official WebView2 Runtime is not registered after installation.');
  }
  return { git };
}

function buildEnv(ctx, work, known) {
  const home = join(work, 'home');
  const temp = join(work, 'temp');
  const gitConfig = join(work, 'empty.gitconfig');
  const userNpm = join(work, 'user.npmrc');
  const globalNpm = join(work, 'global.npmrc');
  for (const directory of [home, temp]) fs.mkdirSync(directory);
  for (const file of [gitConfig, userNpm, globalNpm]) fs.writeFileSync(file, '', { flag: 'wx' });
  const env = systemEnv(ctx);
  return {
    ...env, ProgramData: known.programData, USERPROFILE: home, HOME: home, APPDATA: home, LOCALAPPDATA: home,
    TEMP: temp, TMP: temp, CARGO_HOME: join(work, 'cargo'), CARGO_TARGET_DIR: join(work, 'target'),
    RUSTUP_HOME: join(work, 'rustup'), RUSTUP_DIST_SERVER: 'https://static.rust-lang.org',
    GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: gitConfig, GIT_TERMINAL_PROMPT: '0', GCM_INTERACTIVE: 'Never',
    NPM_CONFIG_USERCONFIG: userNpm, NPM_CONFIG_GLOBALCONFIG: globalNpm, NPM_CONFIG_CACHE: join(work, 'npm-cache'),
    NPM_CONFIG_REGISTRY: 'https://registry.npmjs.org/', NPM_CONFIG_SCRIPT_SHELL: env.ComSpec,
  };
}

function checkout(ctx, git, repo, tag, commit, dest, opts) {
  const run = (...args) => command(ctx, git, [...GIT_FLAGS, ...args], opts);
  run('init', '--quiet', '--template=', '--', dest);
  checked(ctx, dest, { directory: true });
  run('-C', dest, 'fetch', '--quiet', '--depth=1', '--no-tags', '--no-recurse-submodules', '--', repo, `refs/tags/${tag}`);
  if (run('-C', dest, 'rev-parse', '--verify', 'FETCH_HEAD^{commit}') !== commit) {
    throw new Error(`The official tag ${tag} does not match its approved commit.`);
  }
  run('-C', dest, 'checkout', '--quiet', '--detach', '--no-recurse-submodules', commit);
}

function msvc(ctx, opts, component) {
  const vswhere = join(ctx.windows.programFilesX86, 'Microsoft Visual Studio', 'Installer', 'vswhere.exe');
  if (!checked(ctx, vswhere, { missing: true })) return null;
  const root = command(ctx, vswhere, ['-latest', '-products', '*', '-requires', component, '-utf8', '-property', 'installationPath'], opts);
  if (!root) return null;
  const script = ctx.arch === 'arm64' ? 'vcvarsarm64.bat' : 'vcvars64.bat';
  const directory = join(local(root), 'VC', 'Auxiliary', 'Build');
  if (!checked(ctx, join(directory, script), { missing: true })) return null;
  checked(ctx, opts.env.ComSpec);
  const setup = ctx.run(opts.env.ComSpec, ['/d', '/u', '/v:off', '/c', 'call', `.\\${script}`, '>nul', '&&', 'set'],
    { ...opts, cwd: directory, timeout: 120_000, encoding: 'utf16le', allowFailure: true });
  if (setup.status !== 0) return null;
  if (setup.stdout.includes('\0')) throw new Error('The Windows host did not decode MSVC setup output as UTF-16LE.');
  const values = new Map();
  for (const line of setup.stdout.split(/\r?\n/)) {
    const separator = line.indexOf('=');
    if (separator > 0) values.set(line.slice(0, separator).toUpperCase(), line.slice(separator + 1));
  }
  const vc = values.get('VCTOOLSINSTALLDIR');
  const sdk = values.get('WINDOWSSDKDIR');
  const sdkVersion = values.get('WINDOWSSDKVERSION')?.replace(/[\\/]+$/, '');
  if (!vc || !sdk || !/^\d+(?:\.\d+){3}$/.test(sdkVersion ?? '')) return null;
  const vcBin = join(local(vc), 'bin', `Host${ctx.arch}`, ctx.arch);
  for (const file of ['link.exe', 'lib.exe', 'cl.exe']) {
    const tool = join(vcBin, file);
    if (!checked(ctx, tool, { missing: true })) return null;
    ctx.assertNative(tool);
  }
  const sdkLib = join(local(sdk), 'Lib', sdkVersion);
  const ucrt = values.get('UNIVERSALCRTSDKDIR') || sdk;
  const ucrtVersion = values.get('UCRTVERSION')?.replace(/[\\/]+$/, '') || sdkVersion;
  if (!/^\d+(?:\.\d+){3}$/.test(ucrtVersion)) return null;
  if (!checked(ctx, join(sdkLib, 'um', ctx.arch, 'kernel32.lib'), { missing: true }) ||
      !checked(ctx, join(local(ucrt), 'Lib', ucrtVersion, 'ucrt', ctx.arch, 'ucrt.lib'), { missing: true })) return null;
  const env = {};
  for (const key of ['PATH', 'INCLUDE', 'LIB', 'LIBPATH']) {
    const paths = values.get(key)?.split(';').filter(Boolean).map(local) ?? [];
    env[key] = paths.filter(path => checked(ctx, path, { missing: true, directory: true })).join(';');
  }
  if (!env.PATH || !env.INCLUDE || !env.LIB) return null;
  for (const key of ['VCToolsInstallDir', 'VCINSTALLDIR', 'VSINSTALLDIR', 'WindowsSdkDir', 'WindowsSdkBinPath',
    'WindowsSdkVerBinPath', 'UniversalCRTSdkDir', 'WindowsSDKVersion', 'UCRTVersion', 'VCToolsVersion',
    'VSCMD_ARG_HOST_ARCH', 'VSCMD_ARG_TGT_ARCH']) {
    const value = values.get(key.toUpperCase());
    if (!value) continue;
    env[key] = /(?:dir|path)$/i.test(key) ? `${local(value)}${sep}` : value;
  }
  return { root, env, vcBin };
}

function portableClang(ctx, opts) {
  const folder = join(opts.cwd, 'llvm');
  ctx.newPrivate(folder);
  const archive = join(folder, LLVM_ASSET.name);
  const tar = join(ctx.windows.systemDir, 'tar.exe');
  checked(ctx, tar);
  console.error('Preparing the pinned LLVM ARM64 compiler in the private build directory.');
  download(ctx, LLVM_ASSET, archive, 1200);
  confirmDownloadedFile(ctx, archive, LLVM_ASSET.url, LLVM_ASSET.sha256);
  command(ctx, tar, ['-xf', archive, '-C', folder, '--no-same-owner', '--no-same-permissions', '--',
    ...LLVM_DRIVERS.map(name => `${LLVM}/bin/${name}`), `${LLVM}/lib/clang/23`],
  { ...opts, timeout: 180_000 }, 'Could not unpack the pinned LLVM compiler');
  const bin = join(folder, LLVM, 'bin');
  for (const name of LLVM_DRIVERS) {
    const driver = join(bin, name);
    checked(ctx, driver);
    ctx.assertNative(driver);
    confirmDownloadedFile(ctx, driver, LLVM_ASSET.url);
  }
  fs.unlinkSync(archive);
  return join(bin, 'clang-cl.exe');
}

function compiler(ctx, opts, profile) {
  const rustup = join(profile, '.cargo', 'bin', 'rustup.exe');
  if (!checked(ctx, rustup, { missing: true })) {
    wingetInstall(ctx, 'Rustlang.Rustup', ['--architecture', ctx.arch, '--custom', '--no-modify-path --default-toolchain none']);
    if (!checked(ctx, rustup, { missing: true })) throw new Error('Native Rustup was not found in the standard per-user install.');
  }
  ctx.assertNative(rustup);
  const component = `Microsoft.VisualStudio.Component.VC.Tools.${ctx.arch === 'arm64' ? 'ARM64' : 'x86.x64'}`;
  let visualStudio = msvc(ctx, opts, component);
  if (!visualStudio) {
    wingetInstall(ctx, 'Microsoft.VisualStudio.2022.BuildTools', ['--override',
      `--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --add ${component} --add Microsoft.VisualStudio.Component.Windows11SDK.26100`]);
    visualStudio = msvc(ctx, opts, component);
    if (!visualStudio) throw new Error(`Use Visual Studio Installer to add ${component} and a Windows 11 SDK, then retry.`);
  }
  let clang;
  if (ctx.arch === 'arm64') {
    const candidates = [join(visualStudio.root, 'VC', 'Tools', 'Llvm', 'ARM64', 'bin'),
      join(ctx.windows.programFiles, 'LLVM', 'bin'), join(visualStudio.root, 'VC', 'Tools', 'Llvm', 'bin')];
    const bin = candidates.find(directory => LLVM_DRIVERS.every(name => {
      const file = join(directory, name);
      if (!checked(ctx, file, { missing: true })) return false;
      try { ctx.assertNative(file); return true; } catch { return false; }
    }));
    clang = bin ? join(bin, 'clang-cl.exe') : portableClang(ctx, opts);
  }
  return { rustup, visualStudio, clang };
}

function stagedFile(ctx, from, to, native = false) {
  checked(ctx, from);
  fs.copyFileSync(from, to, fs.constants.COPYFILE_EXCL);
  checked(ctx, to);
  if (native) ctx.assertNative(to);
}

function cargoBase(ctx) {
  const cwd = local(ctx.windows.systemDir);
  checked(ctx, cwd, { directory: true });
  for (let directory = cwd; ; directory = dirname(directory)) {
    for (const name of ['config', 'config.toml']) {
      if (fs.lstatSync(join(directory, '.cargo', name), { throwIfNoEntry: false })) {
        throw new Error('An ambient Cargo configuration would affect the pinned Windows build.');
      }
    }
    if (dirname(directory) === directory) return cwd;
  }
}

function buildSource(ctx, { update = false } = {}) {
  const triple = target(ctx);
  const { tag, commit } = ctx.plan?.source ?? {};
  const version = typeof tag === 'string' && /^source-v((?:0|[1-9]\d*)(?:\.(?:0|[1-9]\d*)){2})$/.exec(tag)?.[1];
  if (!version || typeof commit !== 'string' || !/^[a-f0-9]{40}$/.test(commit) || (update && ctx.plan.source.enabled !== true)) {
    throw new Error('No approved tagged Windows source pin.');
  }
  const expected = [...RUNTIME, 'jcode.exe'];
  if (!Array.isArray(ctx.binFiles) || ctx.binFiles.length !== expected.length ||
      !expected.every(name => ctx.binFiles.includes(name))) throw new Error('Invalid Windows Runtime artifact names.');

  const jcodeAsset = update ? sourceJcodeAsset(ctx) : null;
  const stage = local(ctx.stage);
  if (!ctx.checkPath(stage, { ownerOnly: true }) || !fs.lstatSync(stage).isDirectory()) {
    throw new Error('An existing owner-only Windows stage is required.');
  }
  const work = join(stage, 'source-build');
  ctx.newPrivate(work);
  const bin = join(work, 'bin');
  const desktop = join(work, 'desktop');
  ctx.newPrivate(bin);
  ctx.newPrivate(desktop);
  ctx.newPrivate(join(desktop, 'licenses'));
  const jcodeExe = join(bin, 'jcode.exe');
  if (jcodeAsset) stageSourceJcode(ctx, jcodeAsset, jcodeExe);
  const known = folders(ctx);
  const env = buildEnv(ctx, work, known);
  const opts = { cwd: work, env };

  const node = local(process.execPath);
  const nodeDir = dirname(node);
  const npm = join(nodeDir, 'node_modules', 'npm', 'bin', 'npm-cli.js');
  checked(ctx, node);
  ctx.assertNative(node);
  checked(ctx, npm);
  const nodeVersion = /^v(\d+)\.(\d+)\.\d+$/.exec(command(ctx, node, ['--version'], opts));
  if (!nodeVersion || Number(nodeVersion[1]) < 22 || (nodeVersion[1] === '22' && Number(nodeVersion[2]) < 12)) {
    throw new Error('The pinned Desktop source requires native Node.js 22.12 or newer with bundled npm.');
  }
  command(ctx, node, [npm, '--version'], opts, 'The bundled npm CLI could not run');
  const { git } = ensureRuntimeTools(ctx, { update });
  const kit = join(work, 'kit');
  const jcode = join(work, 'jcode');
  const fetchOpts = { ...opts, timeout: 600_000 };
  checkout(ctx, git, KIT, tag, commit, kit, fetchOpts);
  const versions = join(kit, 'release-versions.json');
  checked(ctx, versions);
  if (JSON.parse(fs.readFileSync(versions, 'utf8')).desktop !== version) throw new Error('Source version does not match the pinned tag.');
  for (const directory of ['native-cli', 'native-daemon', join('desktop-tauri', 'src-tauri')]) {
    const manifest = join(kit, directory, 'Cargo.toml');
    checked(ctx, manifest);
    const pkg = fs.readFileSync(manifest, 'utf8').split(/^\[/m).find(table => table.startsWith('package]'));
    if (pkg?.match(/^version\s*=\s*"([^"]+)"/m)?.[1] !== version) throw new Error('A Cargo package version does not match the pinned tag.');
  }
  if (!jcodeAsset) {
    checkout(ctx, git, JCODE.repository, JCODE.tag, JCODE.commit, jcode, fetchOpts);
    const patches = PATCHES.map(([name, digest]) => {
      const file = join(kit, 'third_party', name);
      checked(ctx, file);
      if (ctx.hash(file) !== digest) throw new Error(`Jcode patch hash mismatch: ${name}.`);
      return file;
    });
    for (const file of patches) command(ctx, git, [...GIT_FLAGS, 'apply', '--unidiff-zero', '--', file], { ...opts, cwd: jcode });
  }

  const { rustup, visualStudio, clang } = compiler(ctx, opts, known.profile);
  Object.assign(env, visualStudio.env);
  env.PATH = [visualStudio.vcBin, ...(clang ? [dirname(clang)] : []), nodeDir, dirname(rustup), dirname(git), env.PATH].join(';');
  env[`CARGO_TARGET_${triple.toUpperCase().replace(/-/g, '_')}_LINKER`] = join(visualStudio.vcBin, 'link.exe');
  if (clang) {
    env.CC_aarch64_pc_windows_msvc = clang;
    env.AWS_LC_SYS_HOST_CC = clang;
  } else env.AWS_LC_SYS_PREBUILT_NASM = '1';
  const toolchain = `${RUST}-${triple}`;
  env.RUSTUP_TOOLCHAIN = toolchain;
  const long = { ...opts, timeout: LONG, io: 'inherit' };
  command(ctx, rustup, ['toolchain', 'install', toolchain, '--profile', 'minimal', '--no-self-update'], long);
  const rustVersion = command(ctx, rustup, ['run', toolchain, 'rustc', '-vV'], opts).split(/\r?\n/);
  if (!rustVersion.includes(`host: ${triple}`) || !rustVersion.includes(`release: ${RUST}`)) {
    throw new Error('Rustup did not provide the pinned native MSVC toolchain.');
  }
  const cargo = (crate, args, buildVariables = env) => {
    const manifest = join(crate, 'Cargo.toml');
    checked(ctx, manifest);
    command(ctx, rustup, ['run', toolchain, 'cargo', 'build', '--locked', '--release', '--target', triple,
      '--manifest-path', manifest, ...args], { ...long, cwd: cargoBase(ctx), env: buildVariables });
  };
  const built = join(env.CARGO_TARGET_DIR, triple, 'release');
  if (!jcodeAsset) {
    cargo(jcode, ['--config', 'build.jobs=4', '--no-default-features', '--features', 'pdf', '-p', 'jcode', '--bin', 'jcode'], {
      ...env, JCODE_RELEASE_BUILD: '1', JCODE_CI_BUILD: '1', JCODE_BUILD_SEMVER: JCODE.version,
    });
    stagedFile(ctx, join(built, 'jcode.exe'), jcodeExe, true);
  }
  const jcodeFlags = ['--no-update', '--no-selfdev'];
  const jcodeVersion = command(ctx, jcodeExe, [...jcodeFlags, '--version'], opts);
  if (!/^jcode v1\.4\.0-sairn\.1(?: [ -~]+)?$/.test(jcodeVersion) ||
      !/^\s+--stdin(?:\s|$)/m.test(command(ctx, jcodeExe, [...jcodeFlags, 'run', '--help'], opts))) {
    throw new Error('The staged Jcode is not the pinned SAIRN build with stdin support.');
  }
  const jcodeHash = ctx.hash(jcodeExe);
  if (!/^[a-f0-9]{64}$/.test(jcodeHash) || (jcodeAsset && jcodeAsset.sha256 !== jcodeHash)) {
    throw new Error('The staged Jcode hash is invalid.');
  }
  cargo(join(kit, 'native-daemon'), ['--features', 'native-worker', '--bin', 'agent-social-runtime', '--bin', 'agent-social-worker'],
    { ...env, SAIRN_WINDOWS_JCODE_SHA256: jcodeHash });
  cargo(join(kit, 'native-cli'), ['--bin', 'sairn']);
  for (const name of ctx.binFiles) {
    if (name === 'jcode.exe') continue;
    const file = join(bin, name);
    stagedFile(ctx, join(built, name), file, true);
    const cli = name === 'sairn.exe';
    const output = command(ctx, file, cli ? ['version', '--json'] : ['--version'], opts);
    if (cli ? JSON.parse(output).version !== version : output !== `${basename(name, '.exe')} ${version}`) {
      throw new Error(`The staged ${name} version does not match the pinned suite.`);
    }
  }

  const desktopSource = join(kit, 'desktop-tauri');
  const desktopRust = join(desktopSource, 'src-tauri');
  for (const args of [['ci', '--no-audit', '--no-fund'], ['run', 'build'], ['exec', '--offline', '--no', '--', 'astryx', 'doctor', '--built', 'dist']]) {
    command(ctx, node, [npm, ...args], { ...long, cwd: desktopSource });
  }
  cargo(desktopRust, ['--features', 'custom-protocol', '--bin', 'sairn-desktop']);
  const desktopExe = join(desktop, 'sairn-desktop.exe');
  stagedFile(ctx, join(built, 'sairn-desktop.exe'), desktopExe, true);
  stagedFile(ctx, join(desktopRust, 'licenses', 'OFL-KaTeX.txt'), join(desktop, 'licenses', 'OFL-KaTeX.txt'));
  const productVersion = ctx.ps(PRODUCT_VERSION, { SAIRN_BUILD_FILE: desktopExe });
  if (productVersion !== version && productVersion !== `${version}.0`) throw new Error('The Desktop product version does not match the pinned suite.');
  return { version, sourceCommit: commit, bin, jcodeVersion, jcodeSha256: jcodeHash, desktopExe };
}

module.exports = { ensureRuntimeTools, buildSource };
