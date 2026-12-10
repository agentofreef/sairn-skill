'use strict';

const fs = require('node:fs');
const { basename, dirname, isAbsolute, join, parse } = require('node:path');

const LONG = 3_600_000;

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

module.exports = { ensureRuntimeTools };
