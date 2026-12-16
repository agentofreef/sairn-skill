'use strict';

const { execFile, spawnSync } = require('node:child_process');
const { createHash } = require('node:crypto');
const { closeSync, fstatSync, lstatSync, openSync, readSync, realpathSync } = require('node:fs');
const { basename, dirname, join } = require('node:path').win32;

const machines = { arm64: 0xaa64, x64: 0x8664 };
const maxBuffer = 16 * 1024 * 1024;
const samePath = (actual, expected) => typeof actual === 'string' && actual.toLowerCase() === expected.toLowerCase();
const powerShellSeconds = new Map([
  ['host-probe', 60], ['read-path', 60], ['resolve-commands', 60], ['write-path', 90],
  ['list-processes', 60], ['start-daemon', 60], ['start-desktop', 60], ['move-directory', 60],
  ['desktop-owner', 60], ['lock-owner', 60], ['inspect-process', 60], ['probe-console', 60],
  ['stop-daemon', 90], ['cleanup-desktop', 90], ['move-file', 60], ['read-registry', 60], ['restore-registry', 60],
  ['create-stage', 60], ['extract-runtime', 300], ['desktop-receipt', 60], ['desktop-version', 60], ['install-desktop', 300],
  ['known-folders', 60], ['find-winget', 60], ['check-webview2', 60],
]);

function hash(file) {
  const handle = openSync(file, 'r');
  try {
    const digest = createHash('sha256');
    const buffer = Buffer.alloc(1024 * 1024);
    let count;
    while ((count = readSync(handle, buffer, 0, buffer.length, null)) !== 0) digest.update(buffer.subarray(0, count));
    return digest.digest('hex');
  } finally { closeSync(handle); }
}

function assertLocalPath(file) {
  if (typeof file !== 'string' || !/^[a-z]:\\[^\\]/i.test(file) || /[:/*?"<>|\x00-\x1f]/.test(file.slice(2)) ||
      file.slice(3).split('\\').some(part => !part || /[ .]$|^(CON|PRN|AUX|NUL|COM[0-9¹²³]|LPT[0-9¹²³]|CONIN\$|CONOUT\$)(\.|$)/i.test(part))) {
    throw new Error(`Expected an unambiguous local Windows path: ${file}`);
  }
}

function processFailure(file, code) {
  return Object.assign(new Error(`Could not run ${basename(file)} (${code || 'Windows process error'}).`), { processError: true, code });
}

function runDownload(file, args, { cwd, env, timeout }) {
  assertLocalPath(file);
  return new Promise((resolve, reject) => {
    const child = execFile(file, args, { cwd, env, timeout, windowsHide: true, maxBuffer }, (error, stdout) => {
      if (error?.killed) return reject(processFailure(file, 'ETIMEDOUT'));
      if (error && !Number.isInteger(error.code)) return reject(processFailure(file, error.code));
      resolve({ status: error?.code ?? 0, stdout: stdout.trim() });
    });
    child.stdin?.end();
  });
}

function assertNative(file, arch) {
  const handle = openSync(file, 'r');
  try {
    const header = Buffer.alloc(64);
    if (readSync(handle, header, 0, 64, 0) !== 64 || header.readUInt16LE(0) !== 0x5a4d) {
      throw new Error(`Not a Windows executable: ${file}`);
    }
    const offset = header.readUInt32LE(60);
    if (offset < 64 || offset > fstatSync(handle).size - 6 ||
        readSync(handle, header, 0, 6, offset) !== 6 ||
        header.readUInt32LE(0) !== 0x4550 || header.readUInt16LE(4) !== machines[arch]) {
      throw new Error(`Not a native Windows ${arch} executable: ${file}`);
    }
  } finally { closeSync(handle); }
}

function host() {
  if (process.platform !== 'win32' || !Object.hasOwn(machines, process.arch) ||
      ['SSH_CLIENT', 'SSH_CONNECTION', 'SSH_TTY', 'WSL_DISTRO_NAME'].some(name => process.env[name])) {
    throw new Error('Run setup as the signed-in user on native Windows 11 ARM64 or x64, not over SSH or WSL.');
  }
  const arch = process.arch;
  const nativeModules = process.report.getReport().sharedObjects.filter(file => /\\System32\\ntdll\.dll$/i.test(file));
  if (nativeModules.length !== 1) throw new Error('Could not identify the native Windows system directory.');
  const systemDir = dirname(nativeModules[0]);
  assertLocalPath(systemDir);
  const powershell = join(systemDir, 'WindowsPowerShell', 'v1.0', 'powershell.exe');
  if (!samePath(realpathSync.native(powershell), powershell)) throw new Error('The Windows system PowerShell path is redirected.');
  assertNative(powershell, arch);
  const env = Object.fromEntries([
    'SystemRoot', 'SystemDrive', 'windir', 'ComSpec', 'OS', 'USERPROFILE', 'USERNAME',
    'USERDOMAIN', 'HOMEDRIVE', 'HOMEPATH', 'LOCALAPPDATA', 'APPDATA', 'ProgramData',
    'ProgramFiles', 'ProgramFiles(x86)', 'ProgramW6432', 'CommonProgramFiles', 'PUBLIC',
    'TEMP', 'TMP', 'Path', 'PATHEXT', 'PROCESSOR_ARCHITECTURE', 'NUMBER_OF_PROCESSORS',
  ].filter(key => process.env[key] !== undefined).map(key => [key, process.env[key]]));
  Object.assign(env, {
    SystemRoot: dirname(systemDir), SystemDrive: systemDir.slice(0, 2), windir: dirname(systemDir), ComSpec: join(systemDir, 'cmd.exe'),
  });
  function run(file, args, { cwd = systemDir, env: childEnv = env, timeout = 15_000, io, allowFailure = false, encoding = 'utf8' } = {}) {
    assertLocalPath(file);
    const result = spawnSync(file, args, {
      cwd, env: childEnv, timeout, windowsHide: true, encoding, maxBuffer,
      stdio: io === 'inherit' ? 'inherit' : ['ignore', 'pipe', 'pipe'],
    });
    if (result.error || result.status === null) throw processFailure(file, result.error?.code);
    const stdout = result.stdout?.trim() || '';
    const stderr = result.stderr?.trim() || '';
    if (result.status !== 0 && !allowFailure) throw new Error(`${basename(file)} exited ${result.status}${stderr ? `: ${stderr}` : '.'}`);
    return { status: result.status, stdout, stderr };
  }

  function ps(command, params = {}, { operation, env: extraEnv } = {}) {
    const seconds = powerShellSeconds.get(operation);
    if (!seconds) throw new Error('Unsupported PowerShell operation.');
    const report = outcome => console.error(`SAIRN_POWERSHELL operation=${operation} result=${outcome} timeout_seconds=${seconds}`);
    const prefix = "$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); ";
    let result;
    try {
      result = run(powershell, ['-NoLogo', '-NoProfile', '-NonInteractive', '-Command', prefix + command], {
        timeout: seconds * 1000, allowFailure: true,
        env: { ...env, PSModulePath: join(dirname(powershell), 'Modules'), ...extraEnv, ...params },
      });
    } catch (error) {
      report(error.code === 'ETIMEDOUT' ? 'timeout' : 'failed');
      if (error.processError) throw error;
      throw Object.assign(new Error('Could not run powershell.exe (Windows process error).'), { processError: true, code: error.code });
    }
    if (result.status !== 0) {
      report('failed');
      const [message] = result.stderr.split(/\r?\n/, 1);
      const known = (message && !message.includes("'") && command.includes(`throw '${message}'`)) ||
        /^Existing AGENT_SOCIAL_(DAEMON_STATE_DIR|CONFIG_DIR|API_URL) override; setup did not change it\.$/.test(message);
      throw new Error(`powershell.exe exited ${result.status}${known ? `: ${message}` : '.'}`);
    }
    return result.stdout;
  }

  const windows = JSON.parse(ps(String.raw`
    if ($ExecutionContext.SessionState.LanguageMode -ne 'FullLanguage' -or
        (Get-ExecutionPolicy -Scope MachinePolicy) -in @('Restricted','AllSigned') -or
        (Get-ExecutionPolicy -Scope UserPolicy) -in @('Restricted','AllSigned')) {
        throw 'Managed Windows policy restricts setup; use your approved deployment route.'
    }
    if ([Environment]::OSVersion.Version.Build -lt 22000 -or $PSVersionTable.PSEdition -ne 'Desktop') {
        throw 'Windows 11 is required.'
    }
    $me = [Diagnostics.Process]::GetCurrentProcess()
    if (!$me.SessionId -or ![Environment]::UserInteractive) { throw 'An interactive Windows desktop is required.' }
    Add-Type -Name SystemProbe -Namespace SairnSetup -MemberDefinition @'
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool IsWow64Process2(IntPtr process, out ushort processMachine, out ushort nativeMachine);
'@
    [uint16] $machine = 0; [uint16] $native = 0
    if (![SairnSetup.SystemProbe]::IsWow64Process2($me.Handle, [ref] $machine, [ref] $native) -or $machine) {
        throw 'Use native Windows, not an emulated shell.'
    }
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    if ([Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Run setup as the signed-in user without elevation.'
    }
    foreach ($name in 'AGENT_SOCIAL_DAEMON_STATE_DIR','AGENT_SOCIAL_CONFIG_DIR','AGENT_SOCIAL_API_URL') {
        foreach ($scope in 'User','Machine') {
            if ([Environment]::GetEnvironmentVariable($name, $scope)) { throw "Existing $name override; setup did not change it." }
        }
    }
    @{
        nativeMachine = $native; sessionId = $me.SessionId; userSid = $identity.User.Value
        systemDir = [Environment]::SystemDirectory
        localAppData = [Environment]::GetFolderPath('LocalApplicationData')
        profile = [Environment]::GetFolderPath('UserProfile')
        programFiles = [Environment]::GetFolderPath('ProgramFiles')
        programFilesX86 = [Environment]::GetFolderPath('ProgramFilesX86')
    } | ConvertTo-Json -Compress
  `, {}, { operation: 'host-probe' }));
  if (windows.nativeMachine !== machines[arch] || !samePath(windows.systemDir, systemDir) ||
      !samePath(windows.localAppData, process.env.LOCALAPPDATA || '') ||
      !windows.localAppData.toLowerCase().startsWith(`${windows.profile.toLowerCase()}\\`)) {
    throw new Error('Use native Node and local program and profile directories.');
  }
  for (const name of ['AGENT_SOCIAL_DAEMON_STATE_DIR', 'AGENT_SOCIAL_CONFIG_DIR', 'AGENT_SOCIAL_API_URL']) {
    if (process.env[name]) throw new Error(`Existing ${name} override; setup did not change it.`);
  }

  // Does a local path exist? Without `missing`, it must.
  function checkPath(file, { missing = false } = {}) {
    assertLocalPath(file);
    if (lstatSync(file, { throwIfNoEntry: false })) return true;
    if (missing) return false;
    throw new Error(`Expected a file or directory: ${file}`);
  }

  assertNative(process.execPath, arch);
  return { arch, windows, run, runDownload, ps, env, checkPath, hash };
}

module.exports = { host, hash, samePath, assertLocalPath, assertNative };
