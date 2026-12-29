'use strict';

const fs = require('node:fs');
const { dirname, join } = require('node:path').win32;
const { isDeepStrictEqual } = require('node:util');
const windows = require('../../skills/sairn-init/scripts/windows-host.cjs');
const refresh = require('../../skills/sairn-init/scripts/skill-refresh.cjs');
const { readPin } = require('../../skills/sairn-init/scripts/release-pin.cjs');

const processProbe = String.raw`
  $groups = & ([IO.Path]::Combine([Environment]::SystemDirectory, 'whoami.exe')) /groups /fo csv /nh
  if ($LASTEXITCODE -ne 0 -or !($groups -match '"S-1-1-0"')) { throw 'account_unknown' }
  $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
  $command = Get-Command sairn -CommandType Application | Select-Object -First 1
  Add-Type -Namespace SairnTest -Name Window -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
[DllImport("user32.dll")] public static extern bool IsIconic(IntPtr window);
'@
  $processes = @(Get-CimInstance Win32_Process | Where-Object {
    $_.ProcessId -ne $PID -and (
      $_.Name -match '^(?:sairn.*|agent-social.*|jcode|codex|claude|msiexec|setup|uninstall)\.exe$' -or
      ($_.Name -in 'node.exe','cmd.exe','powershell.exe','pwsh.exe' -and
       $_.CommandLine -match 'install-windows(?:-arm64)?\.(?:ps1|cjs)\b')
    )
  } | ForEach-Object {
    if ($_.Name -notin 'agent-social-runtime.exe','sairn-desktop.exe') {
      @{ name = $_.Name }
    } else {
      $process = Get-Process -Id $_.ProcessId
      $owner = Invoke-CimMethod -InputObject $_ -MethodName GetOwnerSid
      if ($owner.ReturnValue -ne 0 -or $process.Path -ine $_.ExecutablePath) { throw 'process_unknown' }
      @{
        name = $_.Name; pid = $process.Id; session = $process.SessionId; owner = $owner.Sid
        path = $process.Path; born = [string]$process.StartTime.ToFileTimeUtc()
        visible = [SairnTest.Window]::IsWindowVisible($process.MainWindowHandle)
        minimized = [SairnTest.Window]::IsIconic($process.MainWindowHandle)
        version = $process.MainModule.FileVersionInfo.ProductVersion
      }
    }
  })
  @{
    standardUser = !($groups -match '"S-1-5-32-544"')
    workstation = (Get-CimInstance Win32_OperatingSystem).ProductType -eq 1
    command = $command.Path; userBin = ($userPath -split ';')[0]; processes = $processes
  } | ConvertTo-Json -Compress -Depth 4
`;

function validVersion(version) {
  return typeof version === 'string' && /^(?:0|[1-9]\d{0,9})(?:\.(?:0|[1-9]\d{0,9})){2}$/.test(version)
    && version.split('.').every(part => Number(part) <= 0xffffffff);
}

function requireEvidence(condition, code) {
  if (!condition) throw new Error(code);
}

function nativeHost(arch) {
  try {
    const host = windows.host();
    if (host.arch === arch && host.windows.nativeMachine === (arch === 'arm64' ? 0xaa64 : 0x8664)
      && windows.samePath(host.env.USERPROFILE, host.windows.profile)) return host;
  } catch {}
  throw new Error('upgrade_host');
}

function owned(processInfo, account, name, file) {
  return processInfo?.name?.toLowerCase() === name && windows.samePath(processInfo.path, file)
    && processInfo.owner === account.userSid && processInfo.session === account.sessionId
    && Number.isInteger(processInfo.pid) && processInfo.pid > 0
    && typeof processInfo.born === 'string' && /^[1-9]\d*$/.test(processInfo.born);
}

function inspectWindows(host, info, installed) {
  const { localAppData } = host.windows;
  const bin = join(localAppData, 'Programs', 'SAIRN', 'bin');
  const desktop = join(localAppData, 'SAIRN', 'sairn-desktop.exe');
  try {
    for (const suffix of ['', '.reclaim']) {
      requireEvidence(!host.checkPath(join(localAppData, 'sairn-install.lock' + suffix), { missing: true }), 'upgrade_windows');
    }
    for (const file of ['sairn.exe', 'agent-social-runtime.exe', 'agent-social-worker.exe', 'jcode.exe']) {
      windows.assertNative(join(bin, file), host.arch);
    }
    windows.assertNative(desktop, host.arch);
    const result = JSON.parse(host.ps(processProbe, {}, { operation: 'list-processes' }));
    const { processes } = result;
    requireEvidence(result.standardUser === true && result.workstation === true && windows.samePath(result.userBin, bin)
      && windows.samePath(result.command, join(bin, 'sairn.exe'))
      && Array.isArray(processes) && processes.length === (installed ? 2 : 1), 'upgrade_windows');
    const daemon = processes.find(item => item.pid === info.pid);
    requireEvidence(owned(daemon, host.windows, 'agent-social-runtime.exe', join(bin, 'agent-social-runtime.exe')), 'upgrade_windows');
    if (!installed) return { born: daemon.born };
    const app = processes.find(item => item.pid !== info.pid);
    if (owned(app, host.windows, 'sairn-desktop.exe', desktop) && app.visible === true && app.minimized === false
      && [info.version, info.version + '.0'].includes(app.version)) {
      return { born: daemon.born, desktopPid: app.pid, desktopBorn: app.born };
    }
  } catch {}
  throw new Error('upgrade_windows');
}

function regular(file) {
  windows.assertLocalPath(file);
  const stat = fs.lstatSync(file);
  requireEvidence(stat.isFile() && stat.nlink === 1 && stat.size > 0 && stat.size <= 1024 * 1024
    && windows.samePath(fs.realpathSync.native(file), file), 'upgrade_source');
  return file;
}

function readJson(file) {
  return JSON.parse(fs.readFileSync(regular(file), 'utf8'));
}

function official(entry, name) {
  const repository = 'agentofreef/sairn-skill';
  const url = 'https://github.com/' + repository;
  return entry?.source === repository && entry.sourceType === 'github' && entry.skillPath === 'skills/' + name + '/SKILL.md'
    && (entry.sourceUrl == null || entry.sourceUrl === url || entry.sourceUrl === url + '.git')
    && (entry.ref == null || entry.ref === 'main') && (entry.installMode == null || entry.installMode === 'copy')
    && !entry.skillName && !entry.via && !entry.subagents;
}

function verifyLock(host, root, directory) {
  const names = ['sairn-init', 'sairn', 'sairn-artifact', 'sairn-update'];
  const { profile } = host.windows;
  const scope = refresh.skillScope(join(directory, 'scripts'), fs.readFileSync, profile);
  const global = scope.flag === '--global';
  const projectLock = join(root, 'skills-lock.json');
  const globalLock = join(root, '.agents', '.skill-lock.json');
  const other = global ? projectLock : globalLock;
  requireEvidence((global || scope.flag === '--project') && windows.samePath(scope.cwd, root), 'upgrade_source');
  if (windows.samePath(root, profile) && host.checkPath(other, { missing: true })) {
    const entries = readJson(other).skills;
    requireEvidence(!names.some(name => Object.hasOwn(entries, name)), 'upgrade_source');
  }
  const entries = readJson(global ? globalLock : projectLock).skills;
  requireEvidence(names.every(name => !Object.hasOwn(entries, name) || official(entries[name], name)), 'upgrade_source');
  const entry = entries['sairn-init'];
  const expected = global ? entry.skillFolderHash : entry.computedHash;
  const tree = global && typeof expected === 'string' && /^[a-f0-9]{40}$/.test(expected);
  if (tree) requireEvidence(typeof entry.commit === 'string' && /^[a-f0-9]{40}$/.test(entry.commit), 'upgrade_source');
  const hash = refresh.installedHash(directory, tree ? expected : undefined);
  requireEvidence(typeof hash === 'string' && /^[a-f0-9]{64}$/.test(hash) && (tree || hash === expected), 'upgrade_source');
  return scope.flag;
}

function verifySource(host, version) {
  try {
    const receipt = readJson(join(host.windows.localAppData, 'Programs', 'SAIRN', 'signed-build.json'));
    const directory = receipt.initSkillDir;
    windows.assertLocalPath(directory);
    const root = dirname(dirname(dirname(directory)));
    requireEvidence(receipt.schema === 1 && receipt.arch === host.arch && receipt.version === version
      && receipt.releaseTag === 'runtime-v' + version && receipt.desktopPins?.UninstallKey === 'SAIRN'
      && ['.agents', '.claude', '.codex', '.cursor'].some(folder =>
        windows.samePath(directory, join(root, folder, 'skills', 'sairn-init'))), 'upgrade_source');
    regular(join(directory, 'SKILL.md'));
    regular(join(directory, 'scripts', 'install-windows.cjs'));
    const scope = verifyLock(host, root, directory);
    const pin = readPin(regular(join(directory, 'scripts', 'release-pin.json')));
    const desktop = pin.targets['windows-' + host.arch]?.desktop;
    requireEvidence(pin.version === version && desktop && desktop.appSha256 === receipt.desktopPins.AppSha256, 'upgrade_source');
    return { directory: directory.toLowerCase(), scope };
  } catch {
    throw new Error('upgrade_source');
  }
}

function older(current, target) {
  if (!validVersion(current)) return false;
  const next = target.split('.').map(Number);
  const parts = current.split('.').map(Number);
  const difference = parts.findIndex((part, index) => part !== next[index]);
  return difference >= 0 && parts[difference] < next[difference];
}

async function query(cli, ...args) {
  try {
    return await cli(...args);
  } catch {
    throw new Error('upgrade_probe');
  }
}

function empty(items) {
  return Array.isArray(items) && items.length === 0;
}

async function requireIdle(cli) {
  const grants = await query(cli, 'agent', 'connections');
  requireEvidence(empty(grants?.items) && grants.has_more === false
    && (grants.next_cursor == null || grants.next_cursor === ''), 'upgrade_busy');
  requireEvidence(empty(await query(cli, 'runtime', 'bindings')), 'upgrade_busy');
  const status = await query(cli, 'runtime', 'status');
  const fields = ['updatedAt', 'serving', 'managedInboxReadiness', 'managedWorkspaceRead', 'connections', 'sessions', 'agents'];
  requireEvidence(status?.serving === true && status.managedInboxReadiness === true
    && empty(status.connections) && empty(status.sessions)
    && (!Object.hasOwn(status, 'agents') || empty(status.agents))
    && Object.keys(status).every(key => fields.includes(key)), 'upgrade_busy');
}

async function daemonInfo(cli, version) {
  const info = await query(cli, 'runtime', 'info');
  const instance = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
  requireEvidence(info?.protocol === 1 && info.version === version && info.managed_enrollment === true
    && Number.isInteger(info.pid) && info.pid > 0 && info.pid <= 0x7fffffff
    && typeof info.instance === 'string' && instance.test(info.instance), 'upgrade_ipc');
  return info;
}

async function inspect(host, cli, target, installed) {
  const version = (await query(cli, '--version'))?.version;
  requireEvidence(installed ? version === target : older(version, target), 'upgrade_version');
  const check = await query(cli, 'update', '--check');
  const status = installed ? 'already-current' : 'update-available';
  requireEvidence(isDeepStrictEqual(check, { status, version, pinned_version: target }), 'upgrade_pin');
  const initial = await daemonInfo(cli, version);
  await requireIdle(cli);
  const info = await daemonInfo(cli, version);
  requireEvidence(initial.pid === info.pid && initial.instance === info.instance, 'upgrade_ipc');
  const processes = inspectWindows(host, info, installed);
  const origin = verifySource(host, version);
  return { version, pid: info.pid, instance: info.instance, origin, ...processes };
}

function log(record, event) {
  try {
    const result = record(event);
    if (typeof result?.then !== 'function') return;
    Promise.resolve(result).catch(() => {});
  } catch {}
  throw new Error('upgrade_ledger');
}

async function updateOnce(cli, status, previousVersion, version) {
  try {
    const receipt = await cli('update');
    if (isDeepStrictEqual(receipt, { status, previous_version: previousVersion, version, skill_refresh: 'confirmed' })) return;
  } catch {}
  throw new Error('upgrade_unconfirmed');
}

async function upgrade(options) {
  const { version, arch, cli, record } = options ?? {};
  requireEvidence(validVersion(version) && ['arm64', 'x64'].includes(arch)
    && typeof cli === 'function' && typeof record === 'function', 'upgrade_input');
  const host = nativeHost(arch);
  const before = await inspect(host, cli, version, false);
  const release = { source: 'main', previousVersion: before.version, version, arch };
  log(record, { step: 'upgrade_apply_started', ...release });
  await updateOnce(cli, 'updated', before.version, version);
  const installed = await inspect(host, cli, version, true);
  requireEvidence(isDeepStrictEqual(installed.origin, before.origin), 'upgrade_source');
  requireEvidence(installed.instance !== before.instance && installed.pid !== before.pid, 'upgrade_restart');
  log(record, { step: 'upgrade_verified', ...release, status: 'updated' });

  log(record, { step: 'upgrade_noop_started', version });
  await updateOnce(cli, 'already-current', version, version);
  const after = await inspect(host, cli, version, true);
  requireEvidence(isDeepStrictEqual(after.origin, installed.origin), 'upgrade_source');
  requireEvidence(after.pid === installed.pid && after.instance === installed.instance && after.born === installed.born
    && after.desktopPid === installed.desktopPid && after.desktopBorn === installed.desktopBorn, 'upgrade_restart');
  const result = { ...release, status: 'updated', noop: 'already-current', protocol: 1, desktopVisible: true, noopRestarted: false };
  log(record, { step: 'upgrade_noop_verified', ...result });
  return result;
}

module.exports = { upgrade };
