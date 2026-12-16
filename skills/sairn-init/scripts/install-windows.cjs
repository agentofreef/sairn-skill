'use strict';

const { spawnSync } = require('node:child_process');
const { randomUUID } = require('node:crypto');
const fs = require('node:fs');
const { basename, dirname, join } = require('node:path').win32;
const { setTimeout: delay } = require('node:timers/promises');
const { host, samePath } = require('./windows-host.cjs');
const { readJcodeManifest, upstreamJcodeVersion } = require('./windows-release.cjs');
const { moveFile, processIdentity, registry, retireCli, updateCaller, verifyRegistry } = require('./windows-update.cjs');

const versionPattern = /^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/;
const legacyJcodePattern = /^jcode v1\.4\.0-sairn\.1(?: [ -~]+)?$/;
const binFiles = ['sairn.exe', 'agent-social-runtime.exe', 'agent-social-worker.exe', 'jcode.exe'];
const desktopName = 'sairn-desktop.exe';
const releaseReceiptName = 'signed-build.json';
const localModelVariables = [
  'OPENAI_API_KEY', 'OPENAI_TOKEN', 'OPENAI_BASE_URL', 'OPENAI_MODEL',
  'ANTHROPIC_API_KEY', 'ANTHROPIC_BASE_URL', 'ANTHROPIC_MODEL', 'JCODE_MODEL',
];

function progress(stage) {
  if (process.env.SAIRN_CLI_UPDATE === '1') console.error(`SAIRN_UPDATE stage=${stage}`);
}

function registryPath(ctx) {
  return JSON.parse(ctx.ps(String.raw`
    $key=[Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    $raw=if ($key) { $key.GetValue('Path',$null,'DoNotExpandEnvironmentNames') }
    $kind=if ($null -eq $raw) { 'String' } else { [string]$key.GetValueKind('Path') }
    if ($kind -notin @('String','ExpandString')) { throw 'User PATH is not a registry string.' }
    $expanded=if ($kind -eq 'ExpandString') { [Environment]::ExpandEnvironmentVariables($raw) } else { $raw }
    @{raw=$raw; kind=$kind; expanded=$expanded; machine=[Environment]::GetEnvironmentVariable('Path','Machine')} | ConvertTo-Json -Compress
  `, {}, { operation: 'read-path' }));
}

// The sairn and jcode a new terminal finds: Machine PATH first, then the user PATH.
function pathCommands(ctx, { machine, expanded } = registryPath(ctx)) {
  const { sairn = null, jcode = null } = JSON.parse(ctx.ps(String.raw`
    $commands=@{}
    foreach ($name in 'sairn','jcode') {
        $command=Get-Command $name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($command) { $commands[$name]=$command.Path }
    }
    $commands | ConvertTo-Json -Compress
  `, { Path: [machine, expanded].filter(Boolean).join(';') }, { operation: 'resolve-commands' }));
  return { sairn, jcode };
}

// Local jcode.exe files that staging copies instead of downloading, when one of them runs.
function localJcode(ctx) {
  const installed = join(ctx.binDir, 'jcode.exe');
  const onPath = pathCommands(ctx).jcode;
  return onPath && !samePath(onPath, installed) ? [installed, onPath] : [installed];
}

// Put the SAIRN bin first on the user PATH. The value is read again in the same PowerShell call
// that writes it, so entries added while setup ran are kept, and it keeps its registry value kind.
// Returns what a new terminal then finds (pathCommands); another command may still come first there.
function completePath(ctx) {
  const before = registryPath(ctx);
  if (samePath(before.expanded?.split(';')[0], ctx.binDir)) return pathCommands(ctx, before);
  ctx.ps(String.raw`
    $key=[Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    try {
        $old=$key.GetValue('Path',$null,'DoNotExpandEnvironmentNames')
        $kind=if ($null -eq $old) { 'String' } else { [string]$key.GetValueKind('Path') }
        if ($kind -notin @('String','ExpandString')) { throw 'User PATH is not a registry string.' }
        $rest=@(([string]$old -split ';') | Where-Object { $_ -ine $env:SAIRN_PATH_BIN }) -join ';'
        $new=if ($rest) { $env:SAIRN_PATH_BIN + ';' + $rest } else { $env:SAIRN_PATH_BIN }
        if ($kind -eq 'String') { [Environment]::SetEnvironmentVariable('Path',$new,'User') }
        else {
            Add-Type -Name EnvironmentNotify -Namespace SairnSetup -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern IntPtr SendMessageTimeout(IntPtr hwnd,uint msg,IntPtr wp,string lp,uint flags,uint timeout,out UIntPtr result);
'@
            $key.SetValue('Path',$new,'ExpandString')
            $result=[UIntPtr]::Zero
            [void][SairnSetup.EnvironmentNotify]::SendMessageTimeout([IntPtr]0xffff,0x1a,[IntPtr]::Zero,'Environment',2,1000,[ref]$result)
        }
    } finally { $key.Dispose() }
  `, { SAIRN_PATH_BIN: ctx.binDir }, { operation: 'write-path' });
  const stored = registryPath(ctx);
  if (!samePath(stored.expanded?.split(';')[0], ctx.binDir)) throw new Error('The saved user PATH does not start with the SAIRN bin.');
  return pathCommands(ctx, stored);
}

function versionProbe(ctx, bin, name, args) {
  const { status, stdout } = ctx.run(join(bin, `${name}.exe`), args, { allowFailure: true });
  if (status !== 0) throw new Error(`The ${name} version probe failed (exit ${status}).`);
  return stdout;
}

function recordedJcodeVersion({ jcodeVersion, jcodeTag }) {
  return jcodeTag === undefined ? typeof jcodeVersion === 'string' && legacyJcodePattern.test(jcodeVersion)
    : upstreamJcodeVersion(jcodeVersion, jcodeTag);
}

// `jcode: false` skips the Jcode probe; an update installs a Jcode only when it is missing or broken.
function verifyVersions(ctx, candidate, { jcode = true } = {}) {
  if (!versionPattern.test(candidate.version) || !recordedJcodeVersion(candidate)) throw new Error('Unexpected suite or Jcode version.');
  const cli = versionProbe(ctx, candidate.bin, 'sairn', ['version', '--json']);
  let cliVersion;
  try { cliVersion = JSON.parse(cli)?.version; } catch { throw new Error('CLI version evidence was not JSON.'); }
  if (cliVersion !== candidate.version) throw new Error('CLI version mismatch.');
  for (const name of ['agent-social-runtime', 'agent-social-worker']) {
    const result = versionProbe(ctx, candidate.bin, name, ['--version']);
    if (result !== `${name} ${candidate.version}`) throw new Error(`${name} version mismatch.`);
  }
  if (jcode && versionProbe(ctx, candidate.bin, 'jcode', ['--no-update', '--no-selfdev', '--version']) !== candidate.jcodeVersion) {
    throw new Error('Jcode version output does not match the verified suite.');
  }
}

function processes(ctx, includeCli = false) {
  const items = JSON.parse(ctx.ps(String.raw`
    $items=@(Get-Process -Name 'agent-social-runtime','agent-social-worker','sairn-desktop'${includeCli ? ",'sairn'" : ''} -ErrorAction SilentlyContinue | ForEach-Object {
        @{name=$_.ProcessName; pid=$_.Id; session=$_.SessionId; path=$_.Path; window=$_.MainWindowHandle -ne [IntPtr]::Zero}
    })
    ConvertTo-Json -InputObject $items -Compress
  `, {}, { operation: 'list-processes' }));
  return items.filter(item => item.name !== 'sairn' || (includeCli && samePath(item.path, join(ctx.binDir, 'sairn.exe'))));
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

function startProgram(ctx, file, runtime = false, track = false) {
  const env = runtime ? Object.fromEntries(localModelVariables
    .filter(name => process.env[name]).map(name => [name, process.env[name]])) : undefined;
  const result = ctx.ps(String.raw`
    Add-Type -Namespace SairnSetup -Name LaunchPipes -MemberDefinition @'
[DllImport("kernel32.dll")] public static extern IntPtr GetStdHandle(int device);
[DllImport("kernel32.dll")] public static extern bool SetHandleInformation(IntPtr handle, uint mask, uint flags);
'@
    foreach ($device in -11,-12) {
        $handle = [SairnSetup.LaunchPipes]::GetStdHandle($device)
        if (![SairnSetup.LaunchPipes]::SetHandleInformation($handle,1,0)) { throw 'Could not isolate the setup output pipes.' }
    }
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
  `, { SAIRN_START_FILE: file, SAIRN_START_RUNTIME: runtime ? '1' : '0', SAIRN_TRACK_START: track ? '1' : '0' },
  { operation: runtime ? 'start-daemon' : 'start-desktop', env });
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

function installState(ctx) {
  const runtime = ctx.checkPath(ctx.runtimeDir, { missing: true });
  if (!runtime && processes(ctx).some(item => item.name !== 'sairn-desktop')) {
    throw new Error('Close the existing Daemon and let its Worker exit, then retry. Nothing was replaced or restarted.');
  }
  return { runtime };
}

function verifyDigests(ctx, digests, files, source = 'installed') {
  for (const [name, file] of Object.entries(files)) {
    if (!ctx.checkPath(file, { missing: true }) || ctx.hash(file) !== digests?.[name]) {
      throw new Error(`The ${source} ${name} does not match this release; nothing was replaced.`);
    }
  }
}

// The staged payload directory becomes the Runtime directory as it is, keeping the owner-only ACL
// stageRelease gave it: the Daemon starts the Worker only from an owner-only bin directory.
function placeRuntime(ctx, candidate) {
  fs.mkdirSync(ctx.programs, { recursive: true });
  moveDirectory(ctx, dirname(candidate.bin), ctx.runtimeDir);
}

function moveDirectory(ctx, from, to) {
  ctx.ps('[IO.Directory]::Move($env:SAIRN_MOVE_FROM,$env:SAIRN_MOVE_TO)', { SAIRN_MOVE_FROM: from, SAIRN_MOVE_TO: to }, { operation: 'move-directory' });
}

function releaseOnlyError(ctx, ready, reason = ready.rejected) {
  const target = `Windows ${ctx.arch}${ready.plan ? ` (${ready.plan.tag})` : ''}`;
  return new Error(`No usable pinned release for ${target}. Reason: ${reason || 'no complete suite'}`);
}

function releaseReceipt(ctx, candidate) {
  const { version, releaseTag, jcodeTag, jcodeVersion, desktopPins, runtimeDigests } = candidate;
  const sha256 = { ...runtimeDigests, [desktopName]: desktopPins.AppSha256, 'licenses\\OFL-KaTeX.txt': desktopPins.NoticeSha256,
    'uninstall.exe': desktopPins.UninstallerSha256 };
  return { schema: 1, arch: ctx.arch, version, releaseTag, jcodeTag, jcodeVersion, desktopPins, sha256, initSkillDir: dirname(__dirname) };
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

async function stageVerifiedRelease(ctx, release, plan, options) {
  const candidate = await release.stageRelease(ctx, plan, options);
  candidate.runtimeDigests = fileDigests(ctx, runtimeFiles(candidate.bin));
  verifyVersions(ctx, candidate);
  return candidate;
}

// The Jcode in the SAIRN bin when it runs, else null. Any build is kept; a missing or broken one is installed again.
function usableJcode(ctx, release) {
  const file = join(ctx.binDir, 'jcode.exe');
  try { return { ...release.jcodeVersionOutput(ctx, file), sha256: ctx.hash(file) }; }
  catch { return null; }
}

function readReceipt(ctx, directory) {
  const file = join(directory, releaseReceiptName);
  if (!ctx.checkPath(file, { missing: true })) return null;
  const receipt = JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
  if (receipt?.schema !== 1 || receipt.arch !== ctx.arch || !versionPattern.test(receipt.version) ||
      receipt.releaseTag !== `runtime-v${receipt.version}` || receipt.desktopPins?.UninstallKey !== 'SAIRN') {
    throw new Error('The Desktop and Runtime do not match a known release installation.');
  }
  return receipt;
}

function installedSuite(ctx, release, { recovering = false } = {}) {
  const receipt = readReceipt(ctx, ctx.runtimeDir);
  if (!receipt) return null;
  if (!release.verifyInstalledDesktop(ctx, receipt.desktopPins, receipt.version)) {
    throw new Error('The Desktop and Runtime do not match a known release installation.');
  }
  if (recovering) {
    const files = runtimeFiles(ctx.binDir);
    delete files['jcode.exe'];
    verifyDigests(ctx, receipt.sha256, files);
  }
  verifyVersions(ctx, { ...receipt, bin: ctx.binDir }, { jcode: false });
  return receipt;
}

function compareVersions(left, right) {
  const versions = [left, right].map(version => version.split('.').map(BigInt));
  for (const [index, part] of versions[0].entries()) {
    if (part !== versions[1][index]) return part > versions[1][index] ? 1 : -1;
  }
  return 0;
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

function assertIdle(ctx, caller) {
  const active = processes(ctx, true);
  if (active.some(item => item.name === 'sairn' && item.pid !== caller?.pid)) throw new Error('Close other SAIRN CLI processes before updating.');
  if (active.some(item => item.name !== 'sairn')) throw new Error('Quit SAIRN Desktop from the tray and stop any other Runtime or Worker before retrying.');
}

function startCandidate(ctx, file, runtime, remember) {
  const name = runtime ? 'Daemon' : 'Desktop';
  const launch = startProgram(ctx, file, runtime, true);
  if (Number.isInteger(launch?.startError)) throw new Error(`Windows did not launch the candidate ${name} (error ${launch.startError}).`);
  if (!Number.isInteger(launch?.pid) || launch.pid < 1 || launch.pid > 0x7fffffff) throw new Error(`The candidate ${name} launch was not confirmed.`);
  remember(launch);
  if (Number.isInteger(launch.exitCode)) {
    throw new Error(`The candidate ${name} exited before activation (status 0x${(launch.exitCode >>> 0).toString(16)}).`);
  }
  if (typeof launch.born !== 'string' || !/^\d+$/.test(launch.born)) throw new Error(`The candidate ${name} creation time was not confirmed.`);
  return launch;
}

async function activateDaemon(ctx, version, remember) {
  const launch = startCandidate(ctx, ctx.runtimeExe, true, remember);
  const daemon = await waitFor(() => {
    const current = readDaemon(ctx, version);
    if (current && current.pid !== launch.pid) throw new Error('An unexpected Daemon answered private IPC.');
    if (!current && !processes(ctx).some(item => item.pid === launch.pid)) {
      throw new Error('The candidate Daemon disappeared before private IPC; its exit status could not be verified.');
    }
    return current;
  });
  if (!daemon) throw new Error('The candidate Daemon did not become ready over private IPC.');
  if (!processIdentity(ctx, ctx.runtimeExe, daemon.pid, { born: launch.born, runtime: true })) throw new Error('The started Daemon changed.');
  return daemon;
}

async function activateDesktop(ctx, remember) {
  const launch = startCandidate(ctx, ctx.desktopExe, false, remember);
  const desktop = await waitFor(() => {
    const item = desktopProcesses(ctx, true).find(item => item.pid === launch.pid);
    if (!item) throw new Error('The candidate Desktop disappeared without a window; its exit status could not be verified.');
    return item.window && item;
  });
  if (!desktop) throw new Error('The candidate Desktop did not open a window.');
  if (!processIdentity(ctx, ctx.desktopExe, desktop.pid, { born: launch.born })) throw new Error('The started Desktop changed.');
  return desktop;
}

function checkUpdatePath(ctx, commands) {
  if (process.env.SAIRN_CLI_UPDATE === '1' && !samePath(commands.sairn, join(ctx.binDir, 'sairn.exe'))) {
    throw new Error('A new terminal cannot find the installed CLI or finds a different sairn on PATH. Check where.exe sairn.');
  }
}

function updateResult(ctx, previous, current, { daemon, desktop = null, selected, updateCheck, freshness }) {
  const noOp = !['updated', 'repaired'].includes(updateCheck);
  const commands = completePath(ctx);
  checkUpdatePath(ctx, commands);
  return {
    Status: 'verified', NoOp: noOp, Origin: 'pinned-release', Platform: ctx.arch, PathCommands: commands,
    ...(ctx.recoveryVerified && { Recovery: 'verified-existing' }),
    PreviousVersion: previous?.version ?? null, PreviousJcode: previous?.jcodeVersion ?? null, PreviousReleaseTag: previous?.releaseTag || null,
    PreviousJcodeSha256: previous?.sha256['jcode.exe'] ?? null,
    Version: current.version, Jcode: current.jcodeVersion, JcodeSha256: current.sha256['jcode.exe'],
    ReleaseTag: current.releaseTag, SkillRefresh: freshness,
    UpdateCheck: updateCheck, LatestReleaseTag: selected?.tag ?? null, ReleaseNotes: noOp ? null : selected.notes,
    Bin: ctx.binDir, Daemon: daemon, Desktop: desktop, ManagedWorker: Boolean(daemon),
  };
}

function updatePreflight(ctx, previous) {
  const active = processes(ctx, true);
  if (active.some(item => item.name === 'sairn-desktop')) {
    throw new Error('Quit SAIRN Desktop from the tray before updating. No Desktop process was stopped.');
  }
  const caller = updateCaller(ctx, active.filter(item => item.name === 'sairn'));
  const daemon = runningDaemon(ctx, previous.version);
  const snapshot = registry(ctx);
  verifyRegistry(ctx, snapshot, previous.version);
  if (daemon && processIdentity(ctx, ctx.runtimeExe, daemon.pid, { born: daemon.born, probeConsole: true, runtime: true })?.outcome !== 'verified') {
    throw new Error('A dedicated console for the verified Daemon is required for update. No signal was sent.');
  }
  return { daemon, snapshot, caller };
}

// `daemon` and `snapshot` come from updatePreflight; rollback restores them.
async function replaceSuite(ctx, release, previous, candidate, { daemon, snapshot, caller }) {
  const next = dirname(candidate.bin);
  const parkedRegistry = JSON.stringify({ ...JSON.parse(snapshot), uninstall: null });

  const backup = join(ctx.stage, 'previous-for-release');
  fs.mkdirSync(backup);
  fs.writeFileSync(join(backup, 'desktop-registry.json'), snapshot, { flag: 'wx' });
  const oldRuntime = join(backup, 'runtime');
  const oldDesktop = join(backup, 'desktop');
  let shutdown = 'unchanged', runtimeAway = false, desktopAway = false, runtimeNew = false, nsisExited = false;
  let startedDaemon, startedDesktop, parkedCli;
  markRecovery(ctx, backup);
  try {
    if (daemon) {
      progress('stop-daemon');
      shutdown = 'unconfirmed';
      const result = processIdentity(ctx, ctx.runtimeExe, daemon.pid, { born: daemon.born, stop: true, runtime: true });
      if (result?.outcome === 'not-sent') {
        shutdown = 'unchanged';
        throw new Error('The verified Daemon console could not be isolated at shutdown. No signal was sent.');
      }
      if (result?.outcome !== 'clean') throw new Error('The original Daemon did not confirm a clean Ctrl+C shutdown.');
      shutdown = 'clean';
    }
    progress('switch-files');
    assertIdle(ctx, caller);
    if (readDaemon(ctx, previous.version)) throw new Error('Private IPC is still active after shutdown.');
    if (caller) {
      if (!processIdentity(ctx, caller.file, caller.pid, { born: caller.born })) throw new Error('The waiting SAIRN CLI exited.');
      const target = join(backup, 'sairn.exe');
      moveFile(ctx, caller.file, target);
      parkedCli = target;
    }
    moveDirectory(ctx, ctx.runtimeDir, oldRuntime);
    runtimeAway = true;
    moveDirectory(ctx, ctx.desktopDir, oldDesktop);
    desktopAway = true;
    if (JSON.stringify(JSON.parse(registry(ctx, parkedRegistry))) !== parkedRegistry) throw new Error('The old Desktop uninstall receipt was not set aside.');
    moveDirectory(ctx, next, ctx.runtimeDir);
    runtimeNew = true;
    progress('install-desktop');
    release.installDesktop(ctx, candidate, { update: true });
    nsisExited = true;
    verifyRegistry(ctx, registry(ctx), candidate.version);
    const receipt = releaseReceipt(ctx, candidate);
    fs.writeFileSync(join(ctx.runtimeDir, releaseReceiptName), JSON.stringify(receipt), { flag: 'wx' });
    progress('start-daemon');
    const running = await activateDaemon(ctx, receipt.version, launch => { startedDaemon = launch; });
    progress('start-desktop');
    const desktop = await activateDesktop(ctx, launch => { startedDesktop = launch; });
    ctx.retiredCli = parkedCli;
    ctx.recoveryDirectory = null;
    return { current: receipt, daemon: running, desktop };
  } catch (error) {
    try {
      if (error.installerUnconfirmed || error.processError) throw new Error('A Windows process or mutation did not confirm its outcome.');
      if (shutdown === 'unconfirmed') throw new Error('Cannot confirm the outcome of the original Daemon shutdown.');
      if (shutdown === 'unchanged' && !parkedCli && !runtimeAway && !desktopAway && !runtimeNew) {
        const original = runningDaemon(ctx, previous.version);
        if (original?.instance !== daemon?.instance || original?.born !== daemon?.born ||
            JSON.stringify(installedSuite(ctx, release)) !== JSON.stringify(previous) || registry(ctx) !== snapshot) {
          throw new Error('The previous suite or Daemon state could not be confirmed.');
        }
      } else {
        for (const [launch, file, runtime] of [[startedDesktop, ctx.desktopExe, false], [startedDaemon, ctx.runtimeExe, true]]) {
          if (!launch?.born) continue;
          const result = processIdentity(ctx, file, launch.pid, { born: launch.born, stop: true, runtime });
          if (runtime && result && result.outcome !== 'clean') throw new Error('The candidate Daemon did not confirm a clean Ctrl+C shutdown.');
        }
        assertIdle(ctx, caller);
        if (runtimeNew && readDaemon(ctx, candidate.version)) throw new Error('A candidate still answers on private IPC.');
        nsisExited ||= Boolean(error.installerExited);
        const actual = registry(ctx);
        const discardDesktop = nsisExited && ctx.checkPath(ctx.desktopDir, { missing: true });
        if (runtimeAway && !runtimeNew && ctx.checkPath(ctx.runtimeDir, { missing: true })) {
          throw new Error('The Runtime restore path is occupied.');
        }
        if (actual !== snapshot) {
          verifyRegistry(ctx, actual, candidate.version, { partial: true });
          if (registry(ctx, snapshot) !== snapshot) throw new Error('The previous Desktop registry could not be restored.');
        }
        if (discardDesktop) moveDirectory(ctx, ctx.desktopDir, join(backup, 'candidate-desktop'));
        if (runtimeNew) moveDirectory(ctx, ctx.runtimeDir, join(backup, 'candidate-runtime'));
        if (desktopAway) moveDirectory(ctx, oldDesktop, ctx.desktopDir);
        if (runtimeAway) moveDirectory(ctx, oldRuntime, ctx.runtimeDir);
        if (parkedCli) moveFile(ctx, parkedCli, caller.file);
        if (JSON.stringify(installedSuite(ctx, release)) !== JSON.stringify(previous) || registry(ctx) !== snapshot) {
          throw new Error('The restored files or registry did not match the previous suite.');
        }
        if (daemon) await activateDaemon(ctx, previous.version, () => {});
        else if (runningDaemon(ctx, previous.version)) throw new Error('The original stopped Daemon state could not be restored.');
      }
    } catch (rollback) {
      throw new Error(`${error.message} Recovery is unconfirmed: ${rollback.message} Backup: ${backup}. Do not retry automatically.`, { cause: rollback });
    }
    ctx.recoveryDirectory = null;
    throw new Error(`${error.message} Previous suite verified; Daemon ${daemon ? 'running' : 'still stopped'}.`, { cause: error });
  }
}

// `freshness` says whether the Skill refresh before this run was confirmed against main;
// only a confirmed refresh may report "already-current".
async function update(ctx, release, build, initial, { freshness = 'unconfirmed' } = {}) {
  const previous = initial.runtime ? installedSuite(ctx, release) : null;
  const viaCli = process.env.SAIRN_CLI_UPDATE === '1';
  if (viaCli && !previous) throw new Error('No SAIRN installation receipt was found. A CLI update cannot perform fresh setup.');
  if (viaCli) checkUpdatePath(ctx, pathCommands(ctx));
  const selected = release.pinnedRelease(ctx);
  if (!previous) {
    // Without a SAIRN receipt there is nothing to update: this is the same setup as --install.
    const result = await install(ctx, release, build, initial, { plan: selected.plan() });
    return { ...result, NoOp: false, PreviousVersion: null, PreviousJcode: null, UpdateCheck: 'installed-from-release',
      LatestReleaseTag: selected.tag, ReleaseNotes: selected.notes, SkillRefresh: freshness };
  }
  const order = compareVersions(selected.version, previous.version);
  // The current release is installed again ('repaired') only when its Jcode is missing or does not run.
  const jcode = usableJcode(ctx, release);
  if (order < 0 || (order === 0 && jcode)) {
    if (viaCli) updateCaller(ctx, processes(ctx, true).filter(item => item.name === 'sairn'));
    verifyRegistry(ctx, registry(ctx), previous.version);
    const daemon = runningDaemon(ctx, previous.version);
    const updateCheck = order < 0 ? 'installed-newer' : freshness === 'confirmed' ? 'already-current' : 'current-unconfirmed';
    // Report the Jcode that runs now, which may have updated itself since the receipt was written.
    const current = jcode ? { ...previous, jcodeVersion: jcode.jcodeVersion, sha256: { ...previous.sha256, 'jcode.exe': jcode.sha256 } } : previous;
    return updateResult(ctx, previous, current, { daemon, selected, updateCheck, freshness });
  }
  // Jcode is a dependency: the installed one, or the jcode on PATH, is kept whatever its build.
  progress('download');
  const candidate = await stageVerifiedRelease(ctx, release, selected.plan(), { jcode: localJcode(ctx) });
  if (candidate.desktopPins.UninstallKey !== 'SAIRN') throw new Error('The pinned suite does not use the supported per-user Desktop receipt.');
  progress('preflight');
  const preflight = updatePreflight(ctx, previous);
  build.ensureRuntimeTools(ctx, { update: true });
  const result = await replaceSuite(ctx, release, previous, candidate, preflight);
  const updateCheck = order === 0 ? 'repaired' : 'updated';
  return updateResult(ctx, previous, result.current, { ...result, selected, updateCheck, freshness });
}

async function install(ctx, release, build, initial, ready) {
  if (!ready.plan) throw releaseOnlyError(ctx, ready);
  const jcode = localJcode(ctx);
  let candidate;
  try { candidate = await stageVerifiedRelease(ctx, release, ready.plan, { jcode }); }
  catch (error) {
    if (error.processError) throw error;
    throw releaseOnlyError(ctx, ready, error.message);
  }
  const releaseDesktop = release.verifyInstalledDesktop(ctx, candidate.desktopPins, candidate.version);
  // An existing Runtime is reused only if it is exactly this release.
  if (initial.runtime) {
    verifyDigests(ctx, candidate.runtimeDigests, runtimeFiles(ctx.binDir));
    verifyVersions(ctx, { ...candidate, bin: ctx.binDir });
  }
  desktopProcesses(ctx, releaseDesktop);
  build.ensureRuntimeTools(ctx);

  if (!initial.runtime) placeRuntime(ctx, candidate);

  let daemon = readDaemon(ctx, candidate.version);
  if (!daemon) {
    if (processes(ctx).some(item => item.name !== 'sairn-desktop')) throw new Error('A Runtime process is present without verified IPC.');
    const pid = startProgram(ctx, ctx.runtimeExe, true);
    daemon = await waitFor(() => readDaemon(ctx, candidate.version));
    if (!daemon || daemon.pid !== pid) throw new Error('The started Daemon did not pass IPC verification.');
  }
  if (!releaseDesktop) release.installDesktop(ctx, candidate);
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
  `, { SAIRN_DESKTOP_PID: String(desktop.pid) }, { operation: 'desktop-owner' });
  if (owner !== ctx.windows.userSid) throw new Error('The Desktop window does not belong to this Windows user.');
  const pathFound = completePath(ctx);
  const receipt = releaseReceipt(ctx, candidate);
  const path = join(ctx.runtimeDir, releaseReceiptName);
  if (!ctx.checkPath(path, { missing: true })) fs.writeFileSync(path, JSON.stringify(receipt), { flag: 'wx' });
  return {
    Status: 'verified', Origin: 'pinned-release', Platform: ctx.arch, Version: candidate.version, ReleaseTag: candidate.releaseTag,
    Bin: ctx.binDir, Jcode: candidate.jcodeVersion, Daemon: daemon, ManagedWorker: true, Desktop: desktop, PathCommands: pathFound,
  };
}

function processStart(ctx, pid) {
  const born = ctx.ps(String.raw`
    try { $owner = [Diagnostics.Process]::GetProcessById([int]$env:SAIRN_LOCK_PID) }
    catch [ArgumentException] { 'missing'; return }
    try { [string]$owner.StartTime.ToFileTimeUtc() } finally { $owner.Dispose() }
  `, { SAIRN_LOCK_PID: String(pid) }, { operation: 'lock-owner' });
  if (born === 'missing' && pid !== process.pid) return null;
  if (typeof born !== 'string' || !/^[1-9]\d*$/.test(born)) throw new Error('Could not confirm the setup lock owner. No existing state was changed.');
  return born;
}

const lockRecord = (ctx, recovery) => JSON.stringify({ pid: process.pid, born: ctx.lock.born, ...(recovery && { recovery }) });

function verifyReplacement(ctx, release, backup, version, current) {
  const runtime = join(backup, 'runtime');
  const desktop = join(backup, 'desktop');
  const parked = join(backup, 'sairn.exe');
  const stat = file => fs.lstatSync(file, { throwIfNoEntry: false });
  const runtimeEntry = stat(runtime), desktopEntry = stat(desktop), cliEntry = stat(parked);
  if (!runtimeEntry && !desktopEntry && !cliEntry && current.version === version) return false;
  if (!runtimeEntry?.isDirectory() || !desktopEntry?.isDirectory() || (cliEntry && !cliEntry.isFile()) ||
      !stat(join(runtime, releaseReceiptName))?.isFile() || compareVersions(current.version, version) < 0) {
    throw new Error('The interrupted update backup is incomplete or inconsistent.');
  }
  const previous = readReceipt(ctx, runtime);
  if (previous?.version !== version) throw new Error('The backup receipt does not match the previous Desktop registry.');
  const files = runtimeFiles(join(runtime, 'bin'));
  delete files['jcode.exe'];
  if (cliEntry) files['sairn.exe'] = parked;
  verifyDigests(ctx, previous.sha256, {
    ...files, [desktopName]: join(desktop, desktopName), 'uninstall.exe': join(desktop, 'uninstall.exe'),
    'licenses\\OFL-KaTeX.txt': join(desktop, 'licenses', 'OFL-KaTeX.txt'),
  }, 'backup');
  const selected = release.pinnedRelease(ctx);
  if (compareVersions(current.version, selected.version) > 0 || (current.version === selected.version &&
      Object.entries(selected.plan().desktopPins).some(([key, value]) => current.desktopPins[key] !== value))) {
    throw new Error('The replacement does not match the pinned release.');
  }
  return true;
}

function verifyInterruptedUpdate(ctx, release, backup) {
  progress('verify-backup');
  if (typeof backup !== 'string' || !backup) throw new Error('Invalid interrupted update backup path.');
  const stage = dirname(backup);
  const snapshot = join(backup, 'desktop-registry.json');
  if (!samePath(dirname(stage), ctx.windows.localAppData) ||
      !/^sairn-install-[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i.test(basename(stage)) ||
      !samePath(backup, join(stage, 'previous-for-release')) ||
      !fs.lstatSync(stage, { throwIfNoEntry: false })?.isDirectory() ||
      !fs.lstatSync(backup, { throwIfNoEntry: false })?.isDirectory() ||
      !fs.lstatSync(snapshot, { throwIfNoEntry: false })?.isFile()) {
    throw new Error('The interrupted update backup is missing or unrecognized.');
  }
  const saved = fs.readFileSync(snapshot, 'utf8');
  const version = JSON.parse(saved)?.uninstall?.values?.find(item => item.name === 'DisplayVersion')?.value;
  if (!versionPattern.test(version)) throw new Error('Invalid Desktop registry backup.');
  verifyRegistry(ctx, saved, version);
  progress('verify-files');
  const current = installedSuite(ctx, release, { recovering: true });
  if (!current) throw new Error('The installation receipt is missing.');
  const replaced = verifyReplacement(ctx, release, backup, version, current);
  progress('verify-registry');
  const actual = registry(ctx);
  verifyRegistry(ctx, actual, current.version);
  if (!replaced && actual !== saved) throw new Error('The previous Desktop registry changed.');
  progress('verify-processes');
  const active = processes(ctx, true);
  updateCaller(ctx, active.filter(item => item.name === 'sairn'));
  for (const item of active.filter(item => item.name === 'sairn-desktop')) {
    if (item.session !== ctx.windows.sessionId || !samePath(item.path, ctx.desktopExe) ||
        !processIdentity(ctx, ctx.desktopExe, item.pid)) throw new Error('Unverified Desktop process.');
  }
  const daemon = runningDaemon(ctx, current.version);
  if (replaced && !daemon) throw new Error('The replacement Daemon has not confirmed activation over private IPC.');
}

function acquireLock(ctx, lock, updateRelease) {
  const busy = `Another SAIRN setup is running (${lock}). No existing state was changed.`;
  let previous;
  let recovering = false;
  if (fs.lstatSync(lock, { throwIfNoEntry: false })) {
    let held;
    try { previous = fs.readFileSync(lock, 'utf8'); held = JSON.parse(previous); } catch {}
    recovering = held != null && Object.hasOwn(held, 'recovery');
    if (recovering) progress('verify-owner');
    if (!Number.isInteger(held?.pid) || held.pid < 1 || held.pid > 0x7fffffff || typeof held.born !== 'string' || !/^[1-9]\d*$/.test(held.born)) {
      throw new Error(`A setup lock without a readable owner exists at ${lock}. Keep the setup lock and any backup. Do not retry automatically.`);
    }
    if (recovering && !updateRelease) {
      throw new Error(`A previous update stopped without confirming that the installed suite is intact. The previous suite may need to be restored from ${held.recovery}. Keep the setup lock. Do not retry automatically.`);
    }
    let active;
    try {
      active = processStart(ctx, held.pid) === held.born;
      if (!active && recovering) verifyInterruptedUpdate(ctx, updateRelease, held.recovery);
    } catch (error) {
      if (!recovering) throw error;
      throw new Error(`Recovery is unconfirmed: ${error.message} Keep the setup lock and backup. Do not retry automatically.`, { cause: error });
    }
    if (active) throw new Error(busy);
  }
  ctx.lock = { path: lock, born: processStart(ctx, process.pid) };
  if (previous !== undefined) {
    const claim = `${lock}.reclaim`;
    try { fs.writeFileSync(claim, lockRecord(ctx), { flag: 'wx' }); }
    catch (error) {
      if (error.code !== 'EEXIST') throw error;
      throw new Error('The setup lock is being reclaimed or a previous reclaim was interrupted. Do not retry automatically.');
    }
    try {
      if (fs.readFileSync(lock, 'utf8') !== previous) throw new Error('The setup lock changed while checking its owner. Do not retry automatically.');
      fs.rmSync(lock);
    } finally { fs.rmSync(claim); }
  }
  try { fs.writeFileSync(lock, lockRecord(ctx), { flag: 'wx' }); }
  catch (error) { throw error.code === 'EEXIST' ? new Error(busy) : error; }
  if (recovering) ctx.recoveryVerified = true;
}

function checkLockOwner(ctx) {
  if (fs.readFileSync(ctx.lock.path, 'utf8') !== lockRecord(ctx, ctx.lock.backup)) {
    throw new Error('The setup lock changed during the update. Do not retry automatically.');
  }
}

// Before the installed suite is changed, the lock names the backup to restore from, so even a killed
// run leaves it for the next one. Once the outcome is confirmed, releaseLock removes the lock.
function markRecovery(ctx, backup) {
  if (ctx.lock) {
    const pending = join(ctx.stage, 'recovery.lock');
    fs.writeFileSync(pending, lockRecord(ctx, backup), { flag: 'wx', flush: true });
    checkLockOwner(ctx);
    fs.renameSync(pending, ctx.lock.path);
    ctx.lock.backup = backup;
  }
  ctx.recoveryDirectory = backup;
}

function releaseLock(ctx) {
  if (ctx.recoveryDirectory) return;
  checkLockOwner(ctx);
  fs.rmSync(ctx.lock.path);
}

function cleanupStage(ctx) {
  if (ctx.recoveryDirectory) return;
  try {
    if (ctx.retiredCli) retireCli(ctx);
    fs.rmSync(ctx.stage, { recursive: true });
  } catch { console.error(`Could not remove the setup stage at ${ctx.stage}.`); }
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
    plan: { jcode: readJcodeManifest() }, programs: join(localAppData, 'Programs'),
    runtimeDir: join(localAppData, 'Programs', 'SAIRN'), binDir: join(localAppData, 'Programs', 'SAIRN', 'bin'),
    desktopDir: join(localAppData, 'SAIRN'), desktopExe: join(localAppData, 'SAIRN', desktopName),
    runtimeExe: join(localAppData, 'Programs', 'SAIRN', 'bin', 'agent-social-runtime.exe'),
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
  const initial = updating ? null : installState(ctx);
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

  acquireLock(ctx, join(localAppData, 'sairn-install.lock'), updating ? release : undefined);
  try {
    const stage = join(localAppData, `sairn-install-${randomUUID()}`);
    fs.mkdirSync(stage);
    ctx.stage = stage;
    if (updating) progress('check-suite');
    return await (updating ? update(ctx, release, build, installState(ctx), { freshness })
      : install(ctx, release, build, initial, ready));
  } finally {
    releaseLock(ctx);
    if (ctx.stage) cleanupStage(ctx);
  }
}

if (require.main === module) {
  main(process.argv.slice(2)).then(result => { if (result) console.log(JSON.stringify(result, null, 2)); }).catch(error => {
    console.error(`Windows setup stopped: ${error.message}`);
    process.exitCode = 1;
  });
}

module.exports = { install, update, parseArgs, startProgram, verifyVersions, acquireLock, releaseLock, cleanupStage };
