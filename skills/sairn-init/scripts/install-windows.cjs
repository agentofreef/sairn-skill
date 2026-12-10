'use strict';

const { spawnSync } = require('node:child_process');
const { randomUUID } = require('node:crypto');
const fs = require('node:fs');
const { dirname, join } = require('node:path').win32;
const { setTimeout: delay } = require('node:timers/promises');
const { host, samePath } = require('./windows-host.cjs');
const { readJcodeManifest, upstreamJcodeVersion, rejected } = require('./windows-release.cjs');
const { processIdentity, registry, verifyRegistry } = require('./windows-update.cjs');

const versionPattern = /^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/;
const hex = /^[0-9a-f]{64}$/;
const legacyJcodePattern = /^jcode v1\.4\.0-sairn\.1(?: [ -~]+)?$/;
const binFiles = ['sairn.exe', 'agent-social-runtime.exe', 'agent-social-worker.exe', 'jcode.exe'];
const desktopName = 'sairn-desktop.exe';
const receiptName = 'local-build.json';
const releaseReceiptName = 'signed-build.json';
const notice = 'licenses\\OFL-KaTeX.txt';
const localModelVariables = [
  'OPENAI_API_KEY', 'OPENAI_TOKEN', 'OPENAI_BASE_URL', 'OPENAI_MODEL',
  'ANTHROPIC_API_KEY', 'ANTHROPIC_BASE_URL', 'ANTHROPIC_MODEL', 'JCODE_MODEL',
];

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

function commandPaths(ctx, shellPath) {
  return JSON.parse(ctx.ps(String.raw`
    $commands=@{}
    foreach ($name in 'sairn','jcode') {
        $command=Get-Command $name -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($command) { $commands[$name]=if ($command.CommandType -eq 'Application') { $command.Path } else { 'not-an-application' } }
    }
    $commands | ConvertTo-Json -Compress
  `, { Path: shellPath }));
}

function checkCommandPaths(ctx, shellPath, required = false) {
  const resolved = commandPaths(ctx, shellPath);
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
  if (samePath(before.expanded?.split(';')[0], ctx.binDir)) {
    checkCommandPaths(ctx, [before.machine, before.expanded].filter(Boolean).join(';'), true);
    return;
  }
  const remaining = before.raw?.split(';').filter(part => !samePath(part, ctx.binDir)).join(';');
  const value = [ctx.binDir, remaining].filter(Boolean).join(';');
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

function versionProbe(ctx, bin, name, args) {
  const { status, stdout } = ctx.run(join(bin, `${name}.exe`), args, { allowFailure: true });
  if (status === 0) return stdout;
  const message = `The ${name} version probe failed (exit ${status}).`;
  if (Number.isInteger(status) && status > 0 && status <= 0xff) throw rejected(message);
  throw new Error(message);
}

function recordedJcodeVersion({ jcodeVersion, jcodeTag }) {
  return jcodeTag === undefined ? typeof jcodeVersion === 'string' && legacyJcodePattern.test(jcodeVersion)
    : upstreamJcodeVersion(jcodeVersion, jcodeTag);
}

function verifyVersions(ctx, candidate) {
  if (!versionPattern.test(candidate.version) || !recordedJcodeVersion(candidate)) throw rejected('Unexpected suite or Jcode version.');
  if (fs.readdirSync(candidate.bin).sort().join('|') !== [...binFiles].sort().join('|')) throw rejected('Unexpected contents in the Runtime bin directory.');
  for (const name of binFiles) {
    const file = join(candidate.bin, name);
    ctx.checkPath(file);
    ctx.assertNative(file);
  }
  const cli = versionProbe(ctx, candidate.bin, 'sairn', ['version', '--json']);
  let cliVersion;
  try { cliVersion = JSON.parse(cli)?.version; } catch { throw rejected('CLI version evidence was not JSON.'); }
  if (cliVersion !== candidate.version) throw rejected('CLI version mismatch.');
  for (const name of ['agent-social-runtime', 'agent-social-worker']) {
    const result = versionProbe(ctx, candidate.bin, name, ['--version']);
    if (result !== `${name} ${candidate.version}`) throw rejected(`${name} version mismatch.`);
  }
  const flags = ['--no-update', '--no-selfdev'];
  const jcodeSha256 = candidate.jcodeSha256 ?? candidate.sha256?.['jcode.exe'];
  if (!hex.test(jcodeSha256) || ctx.hash(join(candidate.bin, 'jcode.exe')) !== jcodeSha256) {
    throw rejected('Jcode does not match the expected executable SHA-256.');
  }
  if (versionProbe(ctx, candidate.bin, 'jcode', [...flags, '--version']) !== candidate.jcodeVersion) {
    throw rejected('Jcode version output does not match the verified suite.');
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

function startProgram(ctx, file, runtime = false, track = false) {
  const options = runtime ? { env: Object.fromEntries(localModelVariables
    .filter(name => process.env[name]).map(name => [name, process.env[name]])) } : undefined;
  const result = ctx.ps(String.raw`
    $options=@{FilePath=$env:SAIRN_START_FILE;WorkingDirectory=[IO.Path]::GetDirectoryName($env:SAIRN_START_FILE);PassThru=$true}
    if ($env:SAIRN_START_RUNTIME -eq '1') { $options.ArgumentList='serve'; $options.WindowStyle='Hidden' }
    if ($env:SAIRN_TRACK_START -ne '1') { (Start-Process @options).Id; return }
    try { $child=Start-Process @options } catch {
        $cause=$_.Exception
        while ($cause -and $cause -isnot [ComponentModel.Win32Exception]) { $cause=$cause.InnerException }
        if (!$cause) { throw }
        ConvertTo-Json -Compress -InputObject @{startError=$cause.NativeErrorCode}
        return
    }
    try {
        $born = try { [string]$child.StartTime.ToFileTimeUtc() } catch { if (!$child.HasExited) { throw } }
        $exitCode=if ($child.WaitForExit(750)) { $child.ExitCode }
        ConvertTo-Json -Compress -InputObject @{pid=$child.Id; born=$born; exitCode=$exitCode}
    } finally { $child.Dispose() }
  `, { SAIRN_START_FILE: file, SAIRN_START_RUNTIME: runtime ? '1' : '0', SAIRN_TRACK_START: track ? '1' : '0' }, options);
  return track ? JSON.parse(result) : Number(result);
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
  ctx.checkPath(ctx.stateDir, { missing: true });
  const desktop = ctx.checkPath(ctx.desktopDir, { missing: true });
  if (!runtime && processes(ctx).some(item => item.name !== 'sairn-desktop')) {
    throw new Error('Close the existing Daemon and let its Worker exit, then retry. Nothing was replaced or restarted.');
  }
  if (runtime) ctx.checkPath(ctx.binDir, { ownerOnly: true });
  return { runtime, desktop };
}

function sourceReceipt(ctx, candidate, files) {
  return {
    schema: 2, arch: ctx.arch, sourceCommit: ctx.plan.source.commit, version: candidate.version,
    jcodeTag: candidate.jcodeTag, jcodeVersion: candidate.jcodeVersion,
    sha256: Object.fromEntries(Object.entries(files).map(([name, file]) => [name, ctx.hash(file)])),
  };
}

function verifyReceipt(ctx, receipt, files) {
  if (receipt?.schema !== 2 || receipt.arch !== ctx.arch || !/^[0-9a-f]{40}$/.test(receipt.sourceCommit) ||
      !versionPattern.test(receipt.version) || !recordedJcodeVersion(receipt)) {
    throw new Error('Existing source install is not a verified previous build; nothing was replaced.');
  }
  verifyDigests(ctx, receipt.sha256, files);
}

function verifyDigests(ctx, digests, files) {
  if (Object.keys(digests || {}).length !== Object.keys(files).length) throw new Error('The installation receipt has an unexpected file inventory.');
  for (const [name, file] of Object.entries(files)) {
    ctx.checkPath(file);
    if (!hex.test(digests[name]) || ctx.hash(file) !== digests[name]) {
      throw new Error(`Installed file does not match its receipt: ${name}`);
    }
  }
}

function receiptFiles(bin, desktop) {
  return Object.fromEntries([
    ...binFiles.map(name => [name, join(bin, name)]),
    [desktopName, join(desktop, desktopName)], [notice, join(desktop, notice)],
  ]);
}

function stageRuntime(ctx, candidate, receipt) {
  const root = join(ctx.stage, 'runtime-install');
  ctx.newPrivate(root);
  const bin = join(root, 'bin');
  ctx.newPrivate(bin);
  for (const name of binFiles) fs.renameSync(join(candidate.bin, name), join(bin, name));
  if (receipt) fs.writeFileSync(join(root, receiptName), JSON.stringify(receipt), { flag: 'wx' });
  return root;
}

function placeRuntime(ctx, candidate, receipt) {
  const root = stageRuntime(ctx, candidate, receipt);
  if (!ctx.checkPath(ctx.programs, { missing: true })) ctx.newPrivate(ctx.programs);
  moveDirectory(ctx, root, ctx.runtimeDir);
  return root;
}

function moveDirectory(ctx, from, to) {
  ctx.ps('[IO.Directory]::Move($env:SAIRN_MOVE_FROM,$env:SAIRN_MOVE_TO)', { SAIRN_MOVE_FROM: from, SAIRN_MOVE_TO: to });
}

function releaseOnlyError(ctx, ready, reason = ready.rejected) {
  const target = `Windows ${ctx.arch}${ready.plan ? ` (${ready.plan.tag})` : ''}`;
  return new Error(`No usable pinned release for ${target}. Reason: ${reason || 'no complete suite'}`);
}

function releaseFiles(ctx) {
  return { ...receiptFiles(ctx.binDir, ctx.desktopDir), 'uninstall.exe': join(ctx.desktopDir, 'uninstall.exe') };
}

function releaseReceipt(ctx, candidate) {
  const { version, releaseTag, jcodeTag, jcodeVersion, desktopPins, runtimeDigests } = candidate;
  const sha256 = { ...runtimeDigests, [desktopName]: desktopPins.AppSha256, [notice]: desktopPins.NoticeSha256,
    'uninstall.exe': desktopPins.UninstallerSha256 };
  return { schema: 1, arch: ctx.arch, version, releaseTag, jcodeTag, jcodeVersion, desktopPins, sha256 };
}

function fileDigests(ctx, files) {
  return Object.fromEntries(Object.entries(files).map(([name, file]) => {
    ctx.checkPath(file);
    return [name, ctx.hash(file)];
  }));
}

function runtimeFiles(bin) {
  return Object.fromEntries(binFiles.map(name => [name, join(bin, name)]));
}

function checkInventory(ctx, dir, names, partial = false) {
  ctx.checkPath(dir);
  const entries = fs.readdirSync(dir);
  if (entries.some(name => !names.includes(name)) || (!partial && entries.length !== names.length)) {
    throw new Error('An installation directory has unexpected contents; its files were not removed.');
  }
  for (const name of entries) {
    const file = join(dir, name);
    ctx.checkPath(file);
    const type = fs.lstatSync(file);
    if (['bin', 'licenses'].includes(name) ? !type.isDirectory() : !type.isFile()) {
      throw new Error(`Unexpected file type in the SAIRN installation: ${name}.`);
    }
  }
  return entries;
}

function checkDesktopFiles(ctx, dir, fromRelease, partial = false) {
  const names = [desktopName, 'licenses', ...(fromRelease ? ['uninstall.exe'] : [])];
  if (checkInventory(ctx, dir, names, partial).includes('licenses')) {
    checkInventory(ctx, join(dir, 'licenses'), ['OFL-KaTeX.txt'], partial);
  }
}

function stageVerifiedRelease(ctx, release, plan, options) {
  const candidate = release.stageRelease(ctx, plan, options);
  candidate.runtimeDigests = fileDigests(ctx, runtimeFiles(candidate.bin));
  verifyVersions(ctx, candidate);
  return candidate;
}

function installedSuite(ctx, release) {
  const receipts = [receiptName, releaseReceiptName].filter(name => ctx.checkPath(join(ctx.runtimeDir, name), { missing: true, privateFile: true }));
  if (receipts.length > 1) throw new Error('Multiple installation receipts; nothing was replaced.');
  if (!receipts.length) return null;
  const receipt = JSON.parse(fs.readFileSync(join(ctx.runtimeDir, receipts[0]), 'utf8').replace(/^\uFEFF/, ''));
  if (!receipt || typeof receipt !== 'object') throw new Error('Invalid private Windows installation receipt.');
  const fromRelease = receipts[0] !== receiptName;
  ctx.checkPath(ctx.runtimeDir, { ownerOnly: true });
  ctx.checkPath(ctx.binDir, { ownerOnly: true });
  checkInventory(ctx, ctx.runtimeDir, ['bin', ...receipts]);
  checkInventory(ctx, ctx.binDir, binFiles);
  checkDesktopFiles(ctx, ctx.desktopDir, fromRelease);
  if (fromRelease) {
    if (receipt.schema !== 1 || receipt.arch !== ctx.arch || !versionPattern.test(receipt.version) ||
        receipt.releaseTag !== `runtime-v${receipt.version}` || receipt.desktopPins?.UninstallKey !== 'SAIRN' ||
        !release.verifyInstalledDesktop(ctx, receipt.desktopPins, receipt.version)) {
      throw new Error('The Desktop and Runtime do not match a known release installation.');
    }
    verifyDigests(ctx, receipt.sha256, releaseFiles(ctx));
  } else {
    assertNoDesktopReceipt(ctx);
    ctx.checkPath(ctx.desktopDir, { ownerOnly: true });
    verifyReceipt(ctx, receipt, receiptFiles(ctx.binDir, ctx.desktopDir));
  }
  verifyVersions(ctx, { ...receipt, bin: ctx.binDir });
  verifyDesktopVersion(ctx, ctx.desktopExe, receipt.version);
  return receipt;
}

function compareVersions(left, right) {
  const versions = [left, right].map(version => version.split('.').map(BigInt));
  for (const [index, part] of versions[0].entries()) {
    if (part !== versions[1][index]) return part > versions[1][index] ? 1 : -1;
  }
  return 0;
}

function checkReleaseInstallPath(ctx, userPath, version) {
  checkCommandPaths(ctx, userPath.machine || '');
  const { sairn, jcode } = commandPaths(ctx, [userPath.machine, userPath.expanded].filter(Boolean).join(';'));
  const sairnReady = samePath(sairn, join(ctx.binDir, 'sairn.exe'));
  const jcodeReady = samePath(jcode, join(ctx.binDir, 'jcode.exe'));
  let portableBin;
  if (sairn && !sairnReady) {
    const legacy = /\\SAIRN-([^\\]+)\\bin\\sairn\.exe$/i.exec(sairn)?.[1];
    if (!legacy || !versionPattern.test(legacy)) throw new Error('An unrelated sairn command is already on PATH; setup did not shadow it.');
    if (compareVersions(legacy, version) > 0) throw new Error(`The portable SAIRN path names a version newer than ${version}; PATH was not changed.`);
    portableBin = dirname(sairn);
  }
  if (jcode && !jcodeReady && !(portableBin && samePath(jcode, join(portableBin, 'jcode.exe')))) {
    throw new Error('An unrelated jcode command is already on PATH; setup did not shadow it.');
  }
  return { repair: !sairnReady || !jcodeReady, portable: Boolean(portableBin) };
}

function runningDaemon(ctx, version) {
  const daemon = readDaemon(ctx, version);
  const items = processes(ctx).filter(item => item.name !== 'sairn-desktop');
  const runtimes = items.filter(item => item.name === 'agent-social-runtime');
  if (!daemon) {
    if (items.length) throw new Error('An unverified Runtime or Worker is running; nothing was replaced.');
    return null;
  }
  if (runtimes.length !== 1 || runtimes[0].pid !== daemon.pid) throw new Error('Another Runtime is running; nothing was replaced.');
  const owned = processIdentity(ctx, ctx.runtimeExe, daemon.pid, { runtime: true });
  if (!owned) throw new Error('The Daemon process changed.');
  for (const item of items.filter(item => item.name === 'agent-social-worker')) {
    const worker = processIdentity(ctx, join(ctx.binDir, 'agent-social-worker.exe'), item.pid);
    if (worker?.parent !== daemon.pid) throw new Error('A Worker does not belong to the verified Daemon.');
  }
  return { ...daemon, born: owned.born };
}

function assertIdle(ctx) {
  if (processes(ctx).length) throw new Error('Quit SAIRN Desktop from the tray and stop any other Runtime or Worker before retrying.');
}

function assertUpdatePath(ctx, before) {
  const current = registryPath(ctx);
  if (!sameRegistryPath(current, before)) throw new Error('PATH changed during update; it was not overwritten.');
  checkCommandPaths(ctx, [current.machine, current.expanded].filter(Boolean).join(';'), true);
}

function activationFailed(message) {
  return Object.assign(new Error(message), { activationFailed: true });
}

function startCandidate(ctx, file, runtime, remember) {
  const name = runtime ? 'Daemon' : 'Desktop';
  const launch = startProgram(ctx, file, runtime, true);
  if (Number.isInteger(launch?.startError)) {
    const message = `Windows did not launch the candidate ${name} (error ${launch.startError}).`;
    if ([126, 193, 216, 1157].includes(launch.startError)) throw activationFailed(message);
    throw new Error(message);
  }
  if (!Number.isInteger(launch?.pid) || launch.pid < 1 || launch.pid > 0x7fffffff) throw new Error(`The candidate ${name} launch was not confirmed.`);
  remember(launch);
  if (Number.isInteger(launch.exitCode)) {
    const status = launch.exitCode >>> 0;
    const message = `The candidate ${name} exited before activation (status 0x${status.toString(16)}).`;
    if (status <= 0xff || [0xc0000005, 0xc000007b, 0xc0000135, 0xc0000142].includes(status)) throw activationFailed(message);
    throw new Error(message);
  }
  if (typeof launch.born !== 'string' || !/^\d+$/.test(launch.born)) throw new Error(`The candidate ${name} creation time was not confirmed.`);
  return launch;
}

async function activateDaemon(ctx, version, remember) {
  if (runningDaemon(ctx, version)) throw new Error('A Daemon started outside the update before activation.');
  const launch = startCandidate(ctx, ctx.runtimeExe, true, remember);
  const daemon = await waitFor(() => {
    const current = readDaemon(ctx, version);
    if (current && current.pid !== launch.pid) throw new Error('An unexpected Daemon answered private IPC.');
    if (!current && !processes(ctx).some(item => item.pid === launch.pid)) {
      throw new Error('The candidate Daemon disappeared before private IPC; its exit status could not be verified.');
    }
    return current;
  });
  if (!daemon) throw activationFailed('The candidate Daemon did not become ready over private IPC.');
  if (!processIdentity(ctx, ctx.runtimeExe, daemon.pid, { born: launch.born, runtime: true })) throw new Error('The started Daemon changed.');
  return daemon;
}

async function activateDesktop(ctx, remember) {
  if (desktopProcesses(ctx, true).length) throw new Error('A Desktop started outside the update before activation.');
  const launch = startCandidate(ctx, ctx.desktopExe, false, remember);
  const desktop = await waitFor(() => {
    const item = desktopProcesses(ctx, true).find(item => item.pid === launch.pid);
    if (!item) throw new Error('The candidate Desktop disappeared without a window; its exit status could not be verified.');
    return item.window && item;
  });
  if (!desktop) throw activationFailed('The candidate Desktop did not open a window.');
  if (!processIdentity(ctx, ctx.desktopExe, desktop.pid, { born: launch.born })) throw new Error('The started Desktop changed.');
  return desktop;
}

function updateResult(ctx, previous, current, { daemon, desktop = null, selected, updateCheck, freshness }) {
  const noOp = updateCheck !== 'updated' && updateCheck !== 'installed-from-release';
  return {
    Status: 'verified', NoOp: noOp, Origin: current.releaseTag ? 'pinned-release' : 'local-source', Platform: ctx.arch,
    PreviousVersion: previous?.version ?? null, PreviousJcode: previous?.jcodeVersion ?? null, PreviousReleaseTag: previous?.releaseTag || null,
    PreviousSourceCommit: previous?.sourceCommit || null, PreviousJcodeSha256: previous?.sha256['jcode.exe'] ?? null,
    Version: current.version, Jcode: current.jcodeVersion, JcodeSha256: current.sha256['jcode.exe'],
    ReleaseTag: current.releaseTag || null, SkillRefresh: freshness,
    UpdateCheck: updateCheck, LatestReleaseTag: selected?.tag ?? null, ReleaseNotes: noOp ? null : selected.notes,
    Bin: ctx.binDir, Daemon: daemon, Desktop: desktop, ManagedWorker: Boolean(daemon), UserPathPreserved: true,
  };
}

function updatePreflight(ctx, release, previous, userPath, baseline) {
  if (JSON.stringify(installedSuite(ctx, release)) !== JSON.stringify(previous)) throw new Error('The previous suite changed before activation.');
  assertUpdatePath(ctx, userPath);
  if (processes(ctx).some(item => item.name === 'sairn-desktop')) {
    throw new Error('Quit SAIRN Desktop from the tray before updating. No Desktop process was stopped.');
  }
  const daemon = runningDaemon(ctx, previous.version);
  const snapshot = registry(ctx);
  verifyRegistry(ctx, snapshot, previous.version, { fromRelease: Boolean(previous.releaseTag) });
  if (baseline && (snapshot !== baseline.snapshot || daemon?.born !== baseline.daemon?.born ||
      daemon?.instance !== baseline.daemon?.instance || daemon?.pid !== baseline.daemon?.pid)) {
    throw new Error('The previous Desktop registry or Daemon changed while preparing the update; nothing was replaced.');
  }
  if (daemon && processIdentity(ctx, ctx.runtimeExe, daemon.pid, { born: daemon.born, probeConsole: true, runtime: true })?.outcome !== 'verified') {
    throw new Error('A dedicated console for the verified Daemon is required for update. No signal was sent.');
  }
  return { daemon, snapshot };
}

function legacyPreflight(ctx, version, baseline) {
  assertIdle(ctx);
  if (ctx.checkPath(ctx.runtimeDir, { missing: true })) throw new Error('The standard Runtime directory is occupied.');
  const desktop = Boolean(ctx.checkPath(ctx.desktopDir, { missing: true }));
  const snapshot = registry(ctx);
  if (baseline && (snapshot !== baseline.snapshot || desktop !== Boolean(baseline.digests))) {
    throw new Error('The previous Desktop or registry changed.');
  }
  if (!desktop) {
    assertNoDesktopReceipt(ctx);
    return { snapshot, digests: null };
  }
  const registered = JSON.parse(snapshot).uninstall?.values?.find(entry => entry.name === 'DisplayVersion')?.value;
  if (typeof registered !== 'string' || !versionPattern.test(registered) || compareVersions(registered, version) > 0) {
    throw new Error('The existing Desktop is not a registered compatible SAIRN version; nothing was replaced.');
  }
  verifyRegistry(ctx, snapshot, registered, { fromRelease: true });
  checkDesktopFiles(ctx, ctx.desktopDir, true);
  verifyDesktopVersion(ctx, ctx.desktopExe, registered);
  const files = Object.fromEntries([desktopName, 'uninstall.exe', notice].map(name => [name, join(ctx.desktopDir, name)]));
  if (baseline) verifyDigests(ctx, baseline.digests, files);
  return { snapshot, digests: baseline?.digests ?? fileDigests(ctx, files) };
}

async function replaceSuite(ctx, release, previous, candidate, userPath, baseline) {
  const fromRelease = Boolean(candidate.releaseTag);
  const stagedDesktop = !fromRelease && dirname(candidate.desktopExe);
  let receipt;
  if (stagedDesktop) {
    checkDesktopFiles(ctx, stagedDesktop, false);
    receipt = sourceReceipt(ctx, candidate, receiptFiles(candidate.bin, stagedDesktop));
    if (receipt.sha256['jcode.exe'] !== candidate.jcodeSha256) throw new Error('The downloaded Jcode changed before activation.');
  }
  const next = stageRuntime(ctx, candidate, receipt);
  const nextBin = join(next, 'bin');
  const nextDigests = fromRelease ? candidate.runtimeDigests : Object.fromEntries(binFiles.map(name => [name, receipt.sha256[name]]));
  checkInventory(ctx, nextBin, binFiles);
  verifyDigests(ctx, nextDigests, runtimeFiles(nextBin));
  const { daemon, snapshot, digests } = previous ? updatePreflight(ctx, release, previous, userPath, baseline) :
    legacyPreflight(ctx, candidate.version, baseline);
  const hadDesktop = Boolean(previous || digests);
  const parkRegistry = hadDesktop && (!previous || Boolean(previous.releaseTag));
  const parkedRegistry = parkRegistry ? JSON.stringify({ ...JSON.parse(snapshot), uninstall: null }) : snapshot;

  const backup = join(ctx.stage, fromRelease ? 'previous-for-release' : 'previous-for-source');
  ctx.newPrivate(backup);
  fs.writeFileSync(join(backup, 'desktop-registry.json'), snapshot, { flag: 'wx' });
  const oldRuntime = join(backup, 'runtime');
  const oldDesktop = join(backup, 'desktop');
  let shutdown = 'unchanged', runtimeAway = false, desktopAway = false, runtimeNew = false, desktopNew = false, nsisExited = false;
  let startedDaemon, startedDesktop;
  let registryParked = false;
  ctx.recoveryDirectory = backup;
  try {
    if (daemon) {
      unchanged(ctx, daemon);
      shutdown = 'unconfirmed';
      const result = processIdentity(ctx, ctx.runtimeExe, daemon.pid, { born: daemon.born, stop: true, runtime: true });
      if (result?.outcome === 'not-sent') {
        shutdown = 'unchanged';
        throw new Error('The verified Daemon console could not be isolated at shutdown. No signal was sent.');
      }
      if (result?.outcome !== 'clean') throw new Error('The original Daemon did not confirm a clean Ctrl+C shutdown.');
      shutdown = 'clean';
    }
    assertIdle(ctx);
    if (previous) {
      if (readDaemon(ctx, previous.version)) throw new Error('Private IPC is still active after shutdown.');
      moveDirectory(ctx, ctx.runtimeDir, oldRuntime);
      runtimeAway = true;
    } else if (!ctx.checkPath(ctx.programs, { missing: true })) ctx.newPrivate(ctx.programs);
    if (hadDesktop) {
      moveDirectory(ctx, ctx.desktopDir, oldDesktop);
      desktopAway = true;
    }
    if (parkRegistry) {
      if (JSON.stringify(JSON.parse(registry(ctx, snapshot, parkedRegistry))) !== parkedRegistry) throw new Error('The old Desktop uninstall receipt was not set aside.');
      registryParked = true;
    }
    moveDirectory(ctx, next, ctx.runtimeDir);
    runtimeNew = true;
    if (fromRelease) {
      assertIdle(ctx);
      release.installDesktop(ctx, candidate, { update: true });
      nsisExited = true;
      verifyRegistry(ctx, registry(ctx), candidate.version, { fromRelease: true });
      receipt = releaseReceipt(ctx, candidate);
      verifyDigests(ctx, receipt.sha256, releaseFiles(ctx));
      fs.writeFileSync(join(ctx.runtimeDir, releaseReceiptName), JSON.stringify(receipt), { flag: 'wx' });
    } else {
      moveDirectory(ctx, stagedDesktop, ctx.desktopDir);
      desktopNew = true;
    }
    const current = installedSuite(ctx, release);
    if (JSON.stringify(current) !== JSON.stringify(receipt)) throw new Error('The activated suite no longer matches the staged build.');
    const running = await activateDaemon(ctx, current.version, launch => { startedDaemon = launch; });
    const desktop = await activateDesktop(ctx, launch => { startedDesktop = launch; });
    unchanged(ctx, running);
    if (previous) assertUpdatePath(ctx, userPath);
    ctx.recoveryDirectory = null;
    return { current, daemon: running, desktop };
  } catch (error) {
    try {
      if (error.installerUnconfirmed || error.processError) throw new Error('A Windows process or mutation did not confirm its outcome.');
      if (shutdown === 'unconfirmed') throw new Error('Cannot confirm the outcome of the original Daemon shutdown.');
      if (shutdown === 'unchanged' && !runtimeAway && !desktopAway && !runtimeNew) {
        if (previous) {
          const original = runningDaemon(ctx, previous.version);
          if (original?.instance !== daemon?.instance || original?.born !== daemon?.born ||
              JSON.stringify(installedSuite(ctx, release)) !== JSON.stringify(previous) || registry(ctx) !== snapshot) {
            throw new Error('The previous suite or Daemon state could not be confirmed.');
          }
        } else legacyPreflight(ctx, candidate.version, baseline);
      } else {
        for (const [launch, file, runtime] of [[startedDesktop, ctx.desktopExe, false], [startedDaemon, ctx.runtimeExe, true]]) {
          if (!launch?.born) continue;
          const result = processIdentity(ctx, file, launch.pid, { born: launch.born, stop: true, runtime });
          if (runtime && result && result.outcome !== 'clean') throw new Error('The candidate Daemon did not confirm a clean Ctrl+C shutdown.');
        }
        assertIdle(ctx);
        if (runtimeNew && readDaemon(ctx, candidate.version)) throw new Error('A candidate still answers on private IPC.');
        nsisExited ||= Boolean(error.installerExited);
        const actual = registry(ctx);
        const discardDesktop = desktopNew || (nsisExited && ctx.checkPath(ctx.desktopDir, { missing: true }));
        if ((!nsisExited && actual !== (registryParked ? parkedRegistry : snapshot)) ||
            (!discardDesktop && ctx.checkPath(ctx.desktopDir, { missing: true }))) {
          throw new Error('The Desktop path or registry changed before the installer ran.');
        }
        if (runtimeAway && !runtimeNew && ctx.checkPath(ctx.runtimeDir, { missing: true })) {
          throw new Error('The Runtime restore path is occupied.');
        }
        if (discardDesktop) {
          checkDesktopFiles(ctx, ctx.desktopDir, fromRelease, fromRelease);
          const digests = fromRelease
            ? { [desktopName]: candidate.desktopPins.AppSha256, 'uninstall.exe': candidate.desktopPins.UninstallerSha256, [notice]: candidate.desktopPins.NoticeSha256 }
            : { [desktopName]: receipt.sha256[desktopName], [notice]: receipt.sha256[notice] };
          for (const [name, digest] of Object.entries(digests)) {
            const file = join(ctx.desktopDir, name);
            if ((!fromRelease || ctx.checkPath(file, { missing: true })) && ctx.hash(file) !== digest) {
              throw new Error(`Unexpected candidate Desktop file: ${name}.`);
            }
          }
        }
        if (runtimeNew) {
          const name = fromRelease ? releaseReceiptName : receiptName;
          const entries = checkInventory(ctx, ctx.runtimeDir, ['bin', name], fromRelease);
          checkInventory(ctx, ctx.binDir, binFiles);
          if (entries.includes(name)) {
            const path = join(ctx.runtimeDir, name);
            ctx.checkPath(path, { privateFile: true });
            if (!receipt || fs.readFileSync(path, 'utf8') !== JSON.stringify(receipt)) throw new Error('Unexpected candidate installation receipt.');
          }
          verifyDigests(ctx, nextDigests, runtimeFiles(ctx.binDir));
        }
        if (actual !== snapshot) {
          verifyRegistry(ctx, actual, candidate.version, { fromRelease, partial: true });
          if (registry(ctx, actual, snapshot) !== snapshot) throw new Error('The previous Desktop registry could not be restored.');
        }
        if (discardDesktop) moveDirectory(ctx, ctx.desktopDir, join(backup, 'candidate-desktop'));
        if (runtimeNew) moveDirectory(ctx, ctx.runtimeDir, join(backup, 'candidate-runtime'));
        if (desktopAway) moveDirectory(ctx, oldDesktop, ctx.desktopDir);
        if (runtimeAway) moveDirectory(ctx, oldRuntime, ctx.runtimeDir);
        if (previous) {
          if (JSON.stringify(installedSuite(ctx, release)) !== JSON.stringify(previous) || registry(ctx) !== snapshot) {
            throw new Error('The restored files or registry did not match the previous suite.');
          }
          if (daemon) await activateDaemon(ctx, previous.version, () => {});
          else if (runningDaemon(ctx, previous.version)) throw new Error('The original stopped Daemon state could not be restored.');
        } else {
          legacyPreflight(ctx, candidate.version, baseline);
        }
      }
    } catch (rollback) {
      throw new Error(`${error.message} Recovery is unconfirmed: ${rollback.message} Backup: ${backup}. Do not retry automatically.`, { cause: rollback });
    }
    ctx.recoveryDirectory = null;
    const restored = previous ? `Previous suite verified; Daemon ${daemon ? 'running' : 'still stopped'}.` :
      `${hadDesktop ? 'Previous Desktop preserved; the' : 'The'} portable Runtime was not changed.`;
    throw Object.assign(new Error(`${error.message} ${restored}`, { cause: error }), {
      canFallback: !error.policyBlocked && !error.signerRejected && !error.installerNotStarted && Boolean(error.activationFailed || error.candidateRejected),
    });
  }
}

// `freshness` says whether the Skill refresh before this run was confirmed against main;
// only a confirmed refresh may report "already-current".
async function update(ctx, release, build, initial, userPath, { freshness = 'unconfirmed' } = {}) {
  const previous = initial.runtime ? installedSuite(ctx, release) : null;
  const selected = release.pinnedRelease(ctx);
  if (!previous) {
    const { portable } = checkReleaseInstallPath(ctx, userPath, selected.version);
    if (!initial.runtime) {
      const baseline = legacyPreflight(ctx, selected.version);
      // With no portable copy and no registered Desktop there is nothing to update: this is fresh setup.
      if (!portable && !baseline.digests && !selected.fresh) {
        throw new Error(`No SAIRN installation was found to update, and fresh setup is not enabled for Windows ${ctx.arch} in this release pin; native acceptance is pending.`);
      }
      const candidate = stageVerifiedRelease(ctx, release, selected.plan());
      build.ensureRuntimeTools(ctx);
      userPath = registryPath(ctx);
      checkReleaseInstallPath(ctx, userPath, selected.version);
      const result = await replaceSuite(ctx, release, null, candidate, userPath, baseline);
      try { completePath(ctx, userPath); }
      catch (error) { throw new Error(`SAIRN ${result.current.version} was installed, but the user PATH could not be set: ${error.message}`, { cause: error }); }
      return { ...updateResult(ctx, null, result.current, { ...result, selected, updateCheck: 'installed-from-release', freshness }),
        UserPathPreserved: false, UserPathPersisted: true };
    }
    const result = await install(ctx, release, build, initial, userPath, { plan: selected.plan(), latest: true });
    return { ...result, NoOp: false, PreviousVersion: null, PreviousJcode: null, UpdateCheck: 'installed-from-release',
      LatestReleaseTag: selected.tag, ReleaseNotes: selected.notes, SkillRefresh: freshness };
  }
  const order = compareVersions(selected.version, previous.version);
  if (order <= 0) {
    const repairPath = order === 0 && checkReleaseInstallPath(ctx, userPath, previous.version).repair;
    if (!repairPath) assertUpdatePath(ctx, userPath);
    verifyRegistry(ctx, registry(ctx), previous.version, { fromRelease: Boolean(previous.releaseTag) });
    const daemon = runningDaemon(ctx, previous.version);
    if (repairPath) completePath(ctx, userPath);
    const updateCheck = order < 0 ? 'installed-newer' : freshness === 'confirmed' ? 'already-current' : 'current-unconfirmed';
    return { ...updateResult(ctx, previous, previous, { daemon, selected, updateCheck, freshness }), UserPathPreserved: !repairPath };
  }
  // Jcode is a dependency: keep the official copy the previous install recorded instead of downloading it again.
  const jcode = previous.jcodeTag ? {
    file: join(ctx.binDir, 'jcode.exe'), sha256: previous.sha256['jcode.exe'], tag: previous.jcodeTag, versionOutput: previous.jcodeVersion,
  } : undefined;
  const candidate = stageVerifiedRelease(ctx, release, selected.plan(), { jcode });
  if (candidate.desktopPins.UninstallKey !== 'SAIRN') throw new Error('The pinned suite does not use the supported per-user Desktop receipt.');
  const baseline = updatePreflight(ctx, release, previous, userPath);
  build.ensureRuntimeTools(ctx, { update: true });
  const result = await replaceSuite(ctx, release, previous, candidate, userPath, baseline);
  return updateResult(ctx, previous, result.current, { ...result, selected, updateCheck: 'updated', freshness });
}

async function install(ctx, release, build, initial, userPath, ready) {
  if (ctx.checkPath(join(ctx.runtimeDir, receiptName), { missing: true })) {
    throw new Error('Existing local-source installation left unchanged; setup installs release packages only.');
  }
  if (!ready.plan) throw releaseOnlyError(ctx, ready);
  let candidate;
  try { candidate = stageVerifiedRelease(ctx, release, ready.plan); }
  catch (error) {
    if (error.processError) throw error;
    throw releaseOnlyError(ctx, ready, error.message);
  }
  const releaseDesktop = release.verifyInstalledDesktop(ctx, candidate.desktopPins, candidate.version);
  if (ready.latest) {
    if (initial.runtime) {
      checkInventory(ctx, ctx.runtimeDir, ['bin']);
      checkInventory(ctx, ctx.binDir, binFiles);
      verifyDigests(ctx, candidate.runtimeDigests, runtimeFiles(ctx.binDir));
    }
    if (releaseDesktop) checkDesktopFiles(ctx, ctx.desktopDir, true);
  }
  desktopProcesses(ctx, releaseDesktop);
  build.ensureRuntimeTools(ctx);
  const now = installState(ctx);
  if (now.runtime !== initial.runtime || now.desktop !== initial.desktop) throw new Error('Installation changed during setup; nothing was overwritten.');
  const currentPath = registryPath(ctx);
  if (ready.latest) checkReleaseInstallPath(ctx, currentPath, candidate.version);
  else checkCommandPaths(ctx, [currentPath.machine, currentPath.expanded].filter(Boolean).join(';'));
  if (!sameRegistryPath(currentPath, userPath)) userPath = currentPath;

  if (initial.runtime) {
    verifyDigests(ctx, candidate.runtimeDigests, runtimeFiles(ctx.binDir));
    verifyVersions(ctx, { ...candidate, bin: ctx.binDir });
  } else {
    verifyDigests(ctx, candidate.runtimeDigests, runtimeFiles(candidate.bin));
    placeRuntime(ctx, candidate);
  }

  let daemon = readDaemon(ctx, candidate.version);
  if (!daemon) {
    if (processes(ctx).some(item => item.name !== 'sairn-desktop')) throw new Error('A Runtime process is present without verified IPC.');
    const pid = startProgram(ctx, ctx.runtimeExe, true);
    daemon = await waitFor(() => readDaemon(ctx, candidate.version));
    if (!daemon || daemon.pid !== pid) throw new Error('The started Daemon did not pass IPC verification.');
  }
  if (!releaseDesktop) {
    try { release.installDesktop(ctx, candidate); }
    finally { unchanged(ctx, daemon); }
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
  const receipt = releaseReceipt(ctx, candidate);
  verifyDigests(ctx, receipt.sha256, releaseFiles(ctx));
  const path = join(ctx.runtimeDir, releaseReceiptName);
  if (!ctx.checkPath(path, { missing: true, privateFile: true })) {
    fs.writeFileSync(path, JSON.stringify(receipt), { flag: 'wx' });
    ctx.checkPath(path, { privateFile: true });
  }
  return {
    Status: 'verified', Origin: 'pinned-release', Platform: ctx.arch, Version: candidate.version, ReleaseTag: candidate.releaseTag,
    Bin: ctx.binDir, Jcode: candidate.jcodeVersion, Daemon: daemon, ManagedWorker: true, Desktop: desktop, UserPathPersisted: true,
  };
}

function parseArgs(args) {
  if (!args.length) return { mode: 'preview' };
  if (args.length === 1 && args[0] === '--update') return { mode: 'update' };
  if (args[0] === '--install' && (args.length === 1 || (args.length === 2 && args[1] === '--release-only'))) return { mode: 'install' };
  throw new Error('Use install-windows.cjs with --update, --install, or no argument to preview.');
}

async function main(args) {
  const command = parseArgs(args);
  const updating = command.mode === 'update';
  const [major, minor] = process.versions.node.split('.').map(Number);
  if (major < 22 || (major === 22 && minor < 12)) throw new Error('Use a native Node.js LTS (22.12 or newer).');
  const release = require('./windows-release.cjs');
  const build = require('./windows-build.cjs');
  const ctx = host();
  const { localAppData } = ctx.windows;
  Object.assign(ctx, {
    plan: { jcode: readJcodeManifest() }, binFiles, programs: join(localAppData, 'Programs'),
    runtimeDir: join(localAppData, 'Programs', 'SAIRN'), binDir: join(localAppData, 'Programs', 'SAIRN', 'bin'),
    desktopDir: join(localAppData, 'SAIRN'), desktopExe: join(localAppData, 'SAIRN', desktopName),
    runtimeExe: join(localAppData, 'Programs', 'SAIRN', 'bin', 'agent-social-runtime.exe'),
    stateDir: join(localAppData, 'agent-social', 'runtime'),
  });
  if (ctx.binDir.includes(';')) throw new Error('Cannot safely add this install path to PATH.');
  let freshness;
  if (updating) {
    // --update refreshes the Skills, then re-runs the refreshed file from disk, which checks the
    // refreshed pin. The re-run's arguments and environment are a fixed contract (skill-refresh.cjs).
    const refresh = require('./skill-refresh.cjs');
    if (process.env[refresh.refreshed] !== '1') {
      const stage = refresh.refreshStage(ctx);
      if (stage.report) return stage.report;
      const child = spawnSync(process.execPath, [__filename, '--update'], { stdio: 'inherit', env: { ...process.env, ...stage.env } });
      if (child.error) throw child.error;
      process.exitCode = child.status ?? 1;
      return null;
    }
    const check = refresh.freshnessStage(ctx);
    if (check.report) return check.report;
    freshness = check.freshness;
  }
  const userPath = registryPath(ctx);
  if (!updating) {
    checkCommandPaths(ctx, ctx.env.Path || '');
    checkCommandPaths(ctx, [userPath.machine, userPath.expanded].filter(Boolean).join(';'));
  }
  const initial = installState(ctx);
  const ready = {};
  if (!updating) {
    try { ready.plan = release.releasePlan(ctx); }
    catch (error) {
      if (error.processError) throw error;
      ready.rejected = error.message;
    }
  }
  if (!args.length) return { Status: 'preview', Platform: ctx.arch, Release: ready.plan?.tag || null, ReleaseRejected: ready.rejected || null };
  if (!updating && !ready.plan) throw releaseOnlyError(ctx, ready);

  const lock = join(localAppData, 'sairn-install.lock');
  if (ctx.checkPath(lock, { missing: true })) throw new Error('A setup lock already exists. No existing state was changed.');
  fs.mkdirSync(lock);
  try {
    ctx.stage = join(localAppData, `sairn-install-${randomUUID()}`);
    ctx.newPrivate(ctx.stage);
    try {
      return await (updating ? update(ctx, release, build, initial, userPath, { freshness })
        : install(ctx, release, build, initial, userPath, ready));
    }
    finally {
      if (!ctx.recoveryDirectory) {
        try { ctx.checkPath(ctx.stage, { ownerOnly: true }); fs.rmSync(ctx.stage, { recursive: true, force: false }); }
        catch { console.error(`Could not remove the private stage at ${ctx.stage}.`); }
      }
    }
  } finally { if (!ctx.recoveryDirectory) fs.rmdirSync(lock); }
}

if (require.main === module) {
  main(process.argv.slice(2)).then(result => { if (result) console.log(JSON.stringify(result, null, 2)); }).catch(error => {
    console.error(`Windows setup stopped: ${error.message}`);
    process.exitCode = 1;
  });
}

module.exports = { install, update, parseArgs, receiptFiles, startProgram, verifyReceipt, verifyVersions };
