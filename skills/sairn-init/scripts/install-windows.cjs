'use strict';

const { randomUUID } = require('node:crypto');
const fs = require('node:fs');
const { dirname, join } = require('node:path').win32;
const { setTimeout: delay } = require('node:timers/promises');
const { host, samePath } = require('./windows-host.cjs');

const versionPattern = /^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/;
const hex = /^[0-9a-f]{64}$/;
const jcodePattern = /^jcode v1\.4\.0-sairn\.1(?: [ -~]+)?$/;
const binFiles = ['sairn.exe', 'agent-social-runtime.exe', 'agent-social-worker.exe', 'jcode.exe'];
const desktopName = 'sairn-desktop.exe';
const notice = 'licenses\\OFL-KaTeX.txt';

function registryPath(ctx) {
  return JSON.parse(ctx.ps(String.raw`
    $key=[Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    $raw=if ($key) { $key.GetValue('Path',$null,'DoNotExpandEnvironmentNames') }
    $kind=if ($null -eq $raw) { 'String' } else { [string]$key.GetValueKind('Path') }
    if ($kind -notin @('String','ExpandString')) { throw 'User PATH is not a registry string.' }
    $expanded=if ($kind -eq 'ExpandString') { [Environment]::ExpandEnvironmentVariables($raw) } else { $raw }
    @{raw=$raw; kind=$kind; expanded=$expanded; machine=[Environment]::GetEnvironmentVariable('Path','Machine')} | ConvertTo-Json -Compress
  `));
}

function checkCommandPaths(ctx, shellPath, required = false) {
  const resolved = JSON.parse(ctx.ps(String.raw`
    $commands=@{}
    foreach ($name in 'sairn','jcode') {
        $command=Get-Command $name -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($command) { $commands[$name]=if ($command.CommandType -eq 'Application') { $command.Path } else { 'not-an-application' } }
    }
    $commands | ConvertTo-Json -Compress
  `, { Path: shellPath }));
  for (const name of ['sairn', 'jcode']) {
    if ((required || resolved[name]) && !samePath(resolved[name], join(ctx.binDir, `${name}.exe`))) {
      throw new Error(`PATH does not resolve the expected ${name}; setup will not shadow another command.`);
    }
  }
}

function sameRegistryPath(actual, before) {
  return actual.kind === before.kind && actual.raw === before.raw && actual.machine === before.machine;
}

function completePath(ctx, before) {
  if (!sameRegistryPath(registryPath(ctx), before)) throw new Error('PATH changed during setup; it was not overwritten.');
  if (before.expanded?.split(';').some(part => samePath(part, ctx.binDir))) {
    checkCommandPaths(ctx, [before.machine, before.expanded].filter(Boolean).join(';'), true);
    return;
  }
  const value = [ctx.binDir, before.raw].filter(Boolean).join(';');
  checkCommandPaths(ctx, [before.machine, ctx.binDir, before.expanded].filter(Boolean).join(';'), true);
  ctx.ps(String.raw`
    $key=[Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    try {
        $old=$key.GetValue('Path',$null,'DoNotExpandEnvironmentNames')
        $kind=if ($null -eq $old) { 'String' } else { [string]$key.GetValueKind('Path') }
        $expected=[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($env:SAIRN_PATH_OLD)) | ConvertFrom-Json
        if ($old -cne $expected.value -or $kind -cne $env:SAIRN_PATH_KIND -or
            [Environment]::GetEnvironmentVariable('Path','Machine') -cne $expected.machine) { throw 'PATH changed; no replacement made.' }
        if ($kind -eq 'String') { [Environment]::SetEnvironmentVariable('Path',$env:SAIRN_PATH_NEW,'User') }
        else {
            Add-Type -Name EnvironmentNotify -Namespace SairnSetup -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern IntPtr SendMessageTimeout(IntPtr hwnd,uint msg,IntPtr wp,string lp,uint flags,uint timeout,out UIntPtr result);
'@
            $key.SetValue('Path',$env:SAIRN_PATH_NEW,'ExpandString')
            $result=[UIntPtr]::Zero
            [void][SairnSetup.EnvironmentNotify]::SendMessageTimeout([IntPtr]0xffff,0x1a,[IntPtr]::Zero,'Environment',2,1000,[ref]$result)
        }
    } finally { $key.Dispose() }
  `, {
    SAIRN_PATH_OLD: Buffer.from(JSON.stringify({ value: before.raw, machine: before.machine })).toString('base64'),
    SAIRN_PATH_KIND: before.kind, SAIRN_PATH_NEW: value,
  });
  const stored = registryPath(ctx);
  if (stored.raw !== value || stored.kind !== before.kind) throw new Error('The saved user PATH did not match setup.');
  checkCommandPaths(ctx, [stored.machine, stored.expanded].filter(Boolean).join(';'), true);
}

function verifyVersions(ctx, candidate) {
  if (!versionPattern.test(candidate.version) || !jcodePattern.test(candidate.jcodeVersion)) throw new Error('Unexpected suite or Jcode version.');
  if (fs.readdirSync(candidate.bin).sort().join('|') !== [...binFiles].sort().join('|')) throw new Error('Unexpected contents in the Runtime bin directory.');
  for (const name of binFiles) {
    const file = join(candidate.bin, name);
    ctx.checkPath(file);
    ctx.assertNative(file);
  }
  const cli = ctx.run(join(candidate.bin, 'sairn.exe'), ['version', '--json']);
  if (JSON.parse(cli.stdout).version !== candidate.version) throw new Error('CLI version mismatch.');
  for (const name of ['agent-social-runtime', 'agent-social-worker']) {
    const result = ctx.run(join(candidate.bin, `${name}.exe`), ['--version']);
    if (result.stdout !== `${name} ${candidate.version}`) throw new Error(`${name} version mismatch.`);
  }
  const jcode = join(candidate.bin, 'jcode.exe');
  if (ctx.run(jcode, ['--no-update', '--no-selfdev', '--version']).stdout !== candidate.jcodeVersion ||
      !/^\s+--stdin(?:\s|$)/m.test(ctx.run(jcode, ['--no-update', '--no-selfdev', 'run', '--help']).stdout)) {
    throw new Error('The pinned Jcode version with stdin prompt support is required.');
  }
}

function verifyDesktopVersion(ctx, file, version) {
  ctx.checkPath(file);
  ctx.assertNative(file);
  const actual = ctx.ps('[Diagnostics.FileVersionInfo]::GetVersionInfo($env:SAIRN_DESKTOP_VERSION_FILE).ProductVersion', {
    SAIRN_DESKTOP_VERSION_FILE: file,
  });
  if (actual !== version && actual !== `${version}.0`) throw new Error('The Desktop version does not match the suite.');
}

function processes(ctx) {
  return JSON.parse(ctx.ps(String.raw`
    $items=@(Get-Process -Name 'agent-social-runtime','agent-social-worker','sairn-desktop' -ErrorAction SilentlyContinue | ForEach-Object {
        @{name=$_.ProcessName; pid=$_.Id; session=$_.SessionId; path=$_.Path; window=$_.MainWindowHandle -ne [IntPtr]::Zero}
    })
    ConvertTo-Json -InputObject $items -Compress
  `));
}

function readDaemon(ctx, version) {
  const result = ctx.run(join(ctx.binDir, 'sairn.exe'), ['runtime', 'info', '--json'], { allowFailure: true });
  if (result.status !== 0) {
    if (result.stderr && JSON.parse(result.stderr).error?.code === 'daemon_unavailable') return null;
    throw new Error('The CLI could not confirm the Daemon over private IPC.');
  }
  const info = JSON.parse(result.stdout);
  if (info.protocol !== 1 || info.version !== version || info.managed_enrollment !== true ||
      !Number.isInteger(info.pid) || info.pid <= 0 || info.pid > 0x7fffffff ||
      !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(info.instance)) {
    throw new Error('The Daemon did not confirm IPC v1, the expected version, and managed Worker support.');
  }
  if (!processes(ctx).some(item => item.pid === info.pid && item.session === ctx.windows.sessionId && samePath(item.path, ctx.runtimeExe))) {
    throw new Error('The Daemon is not the verified program in this Windows session.');
  }
  return info;
}

function unchanged(ctx, daemon) {
  const current = readDaemon(ctx, daemon.version);
  if (current?.pid !== daemon.pid || current.instance !== daemon.instance) throw new Error('The Daemon changed; setup did not restart it.');
}

function startProgram(ctx, file, runtime = false) {
  return Number(ctx.ps(String.raw`
    $options=@{FilePath=$env:SAIRN_START_FILE;WorkingDirectory=[IO.Path]::GetDirectoryName($env:SAIRN_START_FILE);PassThru=$true}
    if ($env:SAIRN_START_RUNTIME -eq '1') { $options.ArgumentList='serve'; $options.WindowStyle='Hidden' }
    (Start-Process @options).Id
  `, { SAIRN_START_FILE: file, SAIRN_START_RUNTIME: runtime ? '1' : '0' }));
}

async function waitFor(check, maxMs = 30_000) {
  const deadline = Date.now() + maxMs;
  do {
    const result = check();
    if (result) return result;
    await delay(350);
  } while (Date.now() < deadline);
  return null;
}

function desktopProcesses(ctx, installed) {
  return processes(ctx).filter(item => {
    if (item.name !== 'sairn-desktop' || item.session !== ctx.windows.sessionId) return false;
    if (!installed || !samePath(item.path, ctx.desktopExe)) throw new Error('An unrelated Desktop is running; nothing was replaced.');
    return true;
  });
}

function assertNoDesktopReceipt(ctx) {
  ctx.ps(String.raw`
    foreach ($hive in 'LocalMachine','CurrentUser') {
        foreach ($view in 'Registry64','Registry32') {
            $base=[Microsoft.Win32.RegistryKey]::OpenBaseKey($hive,$view)
            $root=$base.OpenSubKey('Software\Microsoft\Windows\CurrentVersion\Uninstall')
            try {
                if ($root) { foreach ($name in $root.GetSubKeyNames()) {
                    $entry=$root.OpenSubKey($name)
                    try {
                        if ($name -in @('SAIRN','Agent Social') -or ($entry -and $entry.GetValue('DisplayName') -match 'SAIRN|Agent Social')) {
                            throw 'An existing Desktop is registered; it was not overwritten.'
                        }
                    } finally { if ($entry) { $entry.Dispose() } }
                } }
            } finally { if ($root) { $root.Dispose() }; $base.Dispose() }
        }
    }
  `);
}

function installState(ctx) {
  const runtime = ctx.checkPath(ctx.runtimeDir, { missing: true, ownerOnly: true });
  const state = ctx.checkPath(ctx.stateDir, { missing: true });
  const desktop = ctx.checkPath(ctx.desktopDir, { missing: true });
  if (!runtime && (state || processes(ctx).some(item => item.name !== 'sairn-desktop'))) {
    throw new Error('Existing Runtime or state outside this installation; nothing was replaced or restarted.');
  }
  if (runtime) ctx.checkPath(ctx.binDir, { ownerOnly: true });
  return { runtime, desktop };
}

function sourceReceipt(ctx, version, files) {
  return {
    schema: 2, arch: ctx.arch, sourceCommit: ctx.plan.source.commit, version: version.version,
    jcodeVersion: version.jcodeVersion, sha256: Object.fromEntries(Object.entries(files).map(([name, file]) => [name, ctx.hash(file)])),
  };
}

function verifyReceipt(ctx, receipt, files) {
  if (receipt.schema !== 2 || receipt.arch !== ctx.arch || receipt.sourceCommit !== ctx.plan.source.commit ||
      receipt.version !== ctx.plan.source.tag.slice('source-v'.length) || !jcodePattern.test(receipt.jcodeVersion) ||
      Object.keys(receipt.sha256 || {}).length !== Object.keys(files).length) throw new Error('Existing source install does not match this Skill pin; nothing was replaced.');
  for (const [name, file] of Object.entries(files)) {
    ctx.checkPath(file);
    if (!hex.test(receipt.sha256[name]) || ctx.hash(file) !== receipt.sha256[name]) {
      throw new Error(`Installed source file does not match its receipt: ${name}`);
    }
  }
}

function receiptFiles(bin, desktop) {
  return Object.fromEntries([
    ...binFiles.map(name => [name, join(bin, name)]),
    [desktopName, join(desktop, desktopName)], [notice, join(desktop, notice)],
  ]);
}

function placeRuntime(ctx, candidate, receipt) {
  const root = join(ctx.stage, 'runtime-install');
  ctx.newPrivate(root);
  const bin = join(root, 'bin');
  ctx.newPrivate(bin);
  for (const name of binFiles) fs.renameSync(join(candidate.bin, name), join(bin, name));
  if (receipt) fs.writeFileSync(join(root, 'local-build.json'), JSON.stringify(receipt), { flag: 'wx' });
  if (!ctx.checkPath(ctx.programs, { missing: true })) ctx.newPrivate(ctx.programs);
  moveDirectory(ctx, root, ctx.runtimeDir);
  return root;
}

function moveDirectory(ctx, from, to) {
  ctx.ps('[IO.Directory]::Move($env:SAIRN_MOVE_FROM,$env:SAIRN_MOVE_TO)', { SAIRN_MOVE_FROM: from, SAIRN_MOVE_TO: to });
}

async function install(ctx, release, build, initial, userPath, ready) {
  const receiptFile = join(ctx.runtimeDir, 'local-build.json');
  const existingReceipt = ctx.checkPath(receiptFile, { missing: true });
  let candidate;
  let releaseRejected = ready.rejected;
  if (existingReceipt) {
    assertNoDesktopReceipt(ctx);
    ctx.checkPath(ctx.desktopDir, { ownerOnly: true });
    const receipt = JSON.parse(fs.readFileSync(receiptFile, 'utf8').replace(/^\uFEFF/, ''));
    verifyReceipt(ctx, receipt, receiptFiles(ctx.binDir, ctx.desktopDir));
    candidate = { ...receipt, bin: ctx.binDir, desktopExe: ctx.desktopExe, reusedSource: true };
  } else if (ready.plan) {
    try {
      candidate = release.stageRelease(ctx, ready.plan);
      verifyVersions(ctx, candidate);
    } catch (error) {
      if (error.processError || error.policyBlocked) throw error;
      candidate = null;
      releaseRejected = error.message;
    }
  }
  const signed = Boolean(candidate?.releaseTag);
  if (!candidate) {
    if (initial.runtime || initial.desktop) throw new Error('Source fallback will not replace an existing Runtime or Desktop.');
    assertNoDesktopReceipt(ctx);
    desktopProcesses(ctx, false);
    console.error(`Signed release not usable: ${releaseRejected || 'no complete suite'}. Building reviewed source.`);
  }
  let signedDesktop = false;
  if (signed) signedDesktop = release.verifyInstalledDesktop(ctx, candidate.desktopPins, candidate.version);
  const signedDigests = signed && Object.fromEntries(binFiles.map(name => [name, ctx.hash(join(candidate.bin, name))]));
  desktopProcesses(ctx, signedDesktop || Boolean(candidate?.reusedSource));
  build.ensureRuntimeTools(ctx);
  if (!candidate) candidate = build.buildSource(ctx);
  if (!signed && (candidate.version !== ctx.plan.source.tag.slice('source-v'.length) || candidate.sourceCommit !== ctx.plan.source.commit)) {
    throw new Error('The Windows build does not match the approved source commit and release version.');
  }
  const now = installState(ctx);
  if (now.runtime !== initial.runtime || now.desktop !== initial.desktop) throw new Error('Installation changed during setup; nothing was overwritten.');
  const currentPath = registryPath(ctx);
  checkCommandPaths(ctx, [currentPath.machine, currentPath.expanded].filter(Boolean).join(';'));
  if (!sameRegistryPath(currentPath, userPath)) userPath = currentPath;

  if (candidate.reusedSource) {
    verifyVersions(ctx, candidate);
  } else if (signed && initial.runtime) {
    for (const name of binFiles) {
      const file = join(ctx.binDir, name);
      ctx.checkPath(file);
      if (ctx.hash(file) !== ctx.hash(join(candidate.bin, name))) throw new Error('The existing Runtime does not match the verified release.');
    }
    verifyVersions(ctx, { ...candidate, bin: ctx.binDir });
  } else if (signed) {
    placeRuntime(ctx, candidate);
  } else {
    verifyVersions(ctx, candidate);
    verifyDesktopVersion(ctx, candidate.desktopExe, candidate.version);
    const desktopStage = join(ctx.stage, 'desktop-install');
    ctx.newPrivate(desktopStage);
    fs.mkdirSync(join(desktopStage, 'licenses'));
    const stockNotice = join(dirname(candidate.desktopExe), notice);
    ctx.checkPath(stockNotice);
    fs.renameSync(stockNotice, join(desktopStage, notice));
    fs.renameSync(candidate.desktopExe, join(desktopStage, desktopName));
    const receipt = sourceReceipt(ctx, candidate, receiptFiles(candidate.bin, desktopStage));
    const runtimeStage = placeRuntime(ctx, candidate, receipt);
    try { moveDirectory(ctx, desktopStage, ctx.desktopDir); }
    catch (error) { moveDirectory(ctx, ctx.runtimeDir, runtimeStage); throw error; }
    verifyReceipt(ctx, receipt, receiptFiles(ctx.binDir, ctx.desktopDir));
  }

  let daemon = readDaemon(ctx, candidate.version);
  if (!daemon) {
    if (processes(ctx).some(item => item.name !== 'sairn-desktop')) throw new Error('A Runtime process is present without verified IPC.');
    const pid = startProgram(ctx, ctx.runtimeExe, true);
    daemon = await waitFor(() => readDaemon(ctx, candidate.version));
    if (!daemon || daemon.pid !== pid) throw new Error('The started Daemon did not pass IPC verification.');
  }
  if (signed && !signedDesktop) {
    try { release.installDesktop(ctx, candidate); }
    finally { unchanged(ctx, daemon); }
  }
  if (signed) {
    for (const name of binFiles) {
      const file = join(ctx.binDir, name);
      ctx.checkPath(file);
      if (ctx.hash(file) !== signedDigests[name]) throw new Error('An installed Runtime file changed during Desktop setup.');
    }
  }
  verifyDesktopVersion(ctx, ctx.desktopExe, candidate.version);
  const desktopDigest = ctx.hash(ctx.desktopExe);
  const existing = desktopProcesses(ctx, true);
  const desktopPids = existing.length ? existing.map(item => item.pid) : [startProgram(ctx, ctx.desktopExe)];
  if (desktopPids.some(pid => !Number.isInteger(pid) || pid < 1 || pid > 0x7fffffff)) throw new Error('Could not identify the verified Desktop process.');
  const desktop = await waitFor(() => desktopProcesses(ctx, true).find(item => desktopPids.includes(item.pid) && item.window));
  if (!desktop) throw new Error('The verified Desktop did not open a window in this session.');
  const owner = ctx.ps(String.raw`
    $instance=Get-CimInstance Win32_Process -Filter ('ProcessId=' + [int]$env:SAIRN_DESKTOP_PID)
    if ($instance) {
        $result=Invoke-CimMethod -InputObject $instance -MethodName GetOwnerSid
        if (!$result.ReturnValue) { $result.Sid }
    }
  `, { SAIRN_DESKTOP_PID: String(desktop.pid) });
  ctx.checkPath(ctx.desktopExe);
  if (owner !== ctx.windows.userSid || ctx.hash(ctx.desktopExe) !== desktopDigest) throw new Error('The Desktop window did not match the verified user and executable.');
  unchanged(ctx, daemon);
  completePath(ctx, userPath);
  unchanged(ctx, daemon);
  return {
    Status: 'verified', Origin: signed ? 'signed-release' : 'local-source', Platform: ctx.arch,
    SourceCommit: candidate.sourceCommit || null, Version: candidate.version, ReleaseTag: candidate.releaseTag || null,
    ReleaseRejected: releaseRejected || null, ReusedLocalBuild: Boolean(candidate.reusedSource), Bin: ctx.binDir,
    Jcode: candidate.jcodeVersion, Daemon: daemon, ManagedWorker: true, Desktop: desktop, UserPathPersisted: true,
  };
}

async function main(args) {
  if (args.length && (args.length !== 1 || args[0] !== '--install')) throw new Error('Use install-windows.cjs with --install, or with no argument to preview.');
  const [major, minor] = process.versions.node.split('.').map(Number);
  if (major < 22 || (major === 22 && minor < 12)) throw new Error('Use a native Node.js LTS (22.12 or newer).');
  const release = require('./windows-release.cjs');
  const build = require('./windows-build.cjs');
  const ctx = host();
  const { localAppData } = ctx.windows;
  const source = require('./macos-release.json').source;
  if (source?.enabled !== true || typeof source.tag !== 'string' || !source.tag.startsWith('source-v') ||
      !versionPattern.test(source.tag.slice(8)) || !/^[0-9a-f]{40}$/.test(source.commit)) {
    throw new Error('No exact public source version is enabled for Windows setup.');
  }
  Object.assign(ctx, {
    plan: { source }, binFiles, programs: join(localAppData, 'Programs'),
    runtimeDir: join(localAppData, 'Programs', 'SAIRN'), binDir: join(localAppData, 'Programs', 'SAIRN', 'bin'),
    desktopDir: join(localAppData, 'SAIRN'), desktopExe: join(localAppData, 'SAIRN', desktopName),
    runtimeExe: join(localAppData, 'Programs', 'SAIRN', 'bin', 'agent-social-runtime.exe'),
    stateDir: join(localAppData, 'agent-social', 'runtime'),
  });
  if (ctx.binDir.includes(';')) throw new Error('Cannot safely add this install path to PATH.');
  const userPath = registryPath(ctx);
  checkCommandPaths(ctx, ctx.env.Path || '');
  checkCommandPaths(ctx, [userPath.machine, userPath.expanded].filter(Boolean).join(';'));
  const initial = installState(ctx);
  const ready = {};
  try { ready.plan = release.releasePlan(ctx); }
  catch (error) {
    if (error.processError || error.policyBlocked) throw error;
    ready.rejected = error.message;
  }
  if (!args.length) return { Status: 'preview', Platform: ctx.arch, Release: ready.plan?.tag || null, ReleaseRejected: ready.rejected, Source: source.tag, SourceCommit: source.commit };

  const lock = join(localAppData, 'sairn-install.lock');
  if (ctx.checkPath(lock, { missing: true })) throw new Error('A setup lock already exists. No existing state was changed.');
  fs.mkdirSync(lock);
  try {
    ctx.stage = join(localAppData, `sairn-install-${randomUUID()}`);
    ctx.newPrivate(ctx.stage);
    try { return await install(ctx, release, build, initial, userPath, ready); }
    finally {
      try { ctx.checkPath(ctx.stage, { ownerOnly: true }); fs.rmSync(ctx.stage, { recursive: true, force: false }); }
      catch { console.error(`Could not remove the private stage at ${ctx.stage}.`); }
    }
  } finally { fs.rmdirSync(lock); }
}

if (require.main === module) {
  main(process.argv.slice(2)).then(result => console.log(JSON.stringify(result, null, 2))).catch(error => {
    console.error(`Windows setup stopped: ${error.message}`);
    process.exitCode = 1;
  });
}

module.exports = { receiptFiles, verifyReceipt, verifyVersions };
