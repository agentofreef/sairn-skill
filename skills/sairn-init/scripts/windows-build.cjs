'use strict';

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

function local(file) {
  if (typeof file !== 'string' || !isAbsolute(file) || /[";%!&|^<>\x00-\x1f]/.test(file) ||
      (process.platform === 'win32' && !/^[a-z]:\\[^\\]/i.test(file))) {
    throw new Error('An absolute local path without shell or PATH metacharacters is required for the Windows build.');
  }
  file = process.platform === 'win32' ? file.replace(/[\\/]+/g, '\\') : file.replace(/\/{2,}/g, '/');
  return file === parse(file).root ? file : file.replace(/[\\/]+$/, '');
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
  const { profile, roaming, programData } = JSON.parse(ctx.ps(KNOWN_FOLDERS, {}, { operation: 'known-folders' }));
  return { profile: local(profile), roaming: local(roaming), programData: local(programData) };
}

function wingetInstall(ctx, id, flags) {
  const app = ctx.ps(OFFICIAL_WINGET, {}, { operation: 'find-winget' });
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
  command(ctx, winget, ['install', '--id', id, '--exact', '--source', 'winget', '--no-upgrade',
    '--accept-package-agreements', '--accept-source-agreements', '--disable-interactivity', ...flags],
  { cwd, env, timeout: LONG, io: 'inherit' }, `WinGet could not install ${id}`);
}

// The 0.2.52 Worker looks for Git for Windows only in these two standard locations.
function workerGit(ctx) {
  const roots = [ctx.windows.programFiles, join(local(ctx.windows.localAppData), 'Programs')];
  for (const root of roots) {
    const git = join(local(root), 'Git', 'bin', 'git.exe');
    if (!ctx.checkPath(git, { missing: true })) continue;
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
  let git = workerGit(ctx);
  if (!git) {
    if (update) throw new Error('Verify or repair the standard Git for Windows installation before updating.');
    wingetInstall(ctx, 'Git.Git', ['--architecture', ctx.arch, '--scope', 'user', '--custom', '/o:PathOption=BashOnly']);
    git = workerGit(ctx);
    if (!git) throw new Error('Git for Windows was not found in a standard install location after WinGet recovery.');
  }
  if (ctx.ps(WEBVIEW2, {}, { operation: 'check-webview2' }) !== 'yes') {
    if (update) throw new Error('Verify or repair the official WebView2 Runtime before updating.');
    wingetInstall(ctx, 'Microsoft.EdgeWebView2Runtime', ['--architecture', ctx.arch, '--scope', 'user']);
    if (ctx.ps(WEBVIEW2, {}, { operation: 'check-webview2' }) !== 'yes') throw new Error('The official WebView2 Runtime is not registered after installation.');
  }
  return { git };
}

module.exports = { ensureRuntimeTools };
