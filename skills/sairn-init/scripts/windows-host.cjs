'use strict';

const { spawnSync } = require('node:child_process');
const { createHash } = require('node:crypto');
const { closeSync, fstatSync, openSync, readSync, realpathSync } = require('node:fs');
const { basename, dirname, join } = require('node:path').win32;

const machines = { arm64: 0xaa64, x64: 0x8664 };
const samePath = (actual, expected) => typeof actual === 'string' && actual.toLowerCase() === expected.toLowerCase();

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

function assertNative(file, arch) {
  const handle = openSync(file, 'r');
  try {
    const header = Buffer.alloc(64);
    if (readSync(handle, header, 0, 64, 0) !== 64 || header.readUInt16LE(0) !== 0x5a4d) {
      throw Object.assign(new Error(`Not a Windows executable: ${file}`), { candidateRejected: true });
    }
    const offset = header.readUInt32LE(60);
    if (offset < 64 || offset > fstatSync(handle).size - 6 ||
        readSync(handle, header, 0, 6, offset) !== 6 ||
        header.readUInt32LE(0) !== 0x4550 || header.readUInt16LE(4) !== machines[arch]) {
      throw Object.assign(new Error(`Not a native Windows ${arch} executable: ${file}`), { candidateRejected: true });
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
      cwd, env: childEnv, timeout, windowsHide: true, encoding, maxBuffer: 16 * 1024 * 1024,
      stdio: io === 'inherit' ? 'inherit' : ['ignore', 'pipe', 'pipe'],
    });
    if (result.error || result.status === null) {
      throw Object.assign(new Error(`Could not run ${basename(file)} (${result.error?.code || 'Windows process error'}).`), { processError: true, code: result.error?.code });
    }
    const stdout = result.stdout?.trim() || '';
    const stderr = result.stderr?.trim() || '';
    if (result.status !== 0 && !allowFailure) throw new Error(`${basename(file)} exited ${result.status}${stderr ? `: ${stderr}` : '.'}`);
    return { status: result.status, stdout, stderr };
  }

  function ps(command, params = {}, options = {}) {
    const prefix = "$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); ";
    const result = run(powershell, ['-NoLogo', '-NoProfile', '-NonInteractive', '-Command', prefix + command], {
      ...options, env: { ...env, PSModulePath: join(dirname(powershell), 'Modules'), ...options.env, ...params },
    });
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
  `));
  if (windows.nativeMachine !== machines[arch] || !samePath(windows.systemDir, systemDir) ||
      !samePath(windows.localAppData, process.env.LOCALAPPDATA || '') ||
      !windows.localAppData.toLowerCase().startsWith(`${windows.profile.toLowerCase()}\\`)) {
    throw new Error('Use native Node and local program and profile directories.');
  }
  for (const name of ['AGENT_SOCIAL_DAEMON_STATE_DIR', 'AGENT_SOCIAL_CONFIG_DIR', 'AGENT_SOCIAL_API_URL']) {
    if (process.env[name]) throw new Error(`Existing ${name} override; setup did not change it.`);
  }

  function checkPath(file, { missing = false, ownerOnly = false, privateFile = false } = {}) {
    assertLocalPath(file);
    const result = ps(String.raw`
      $path = $env:SAIRN_CHECK_PATH
      $root = [IO.Path]::GetPathRoot($path)
      $drive = [IO.DriveInfo]::new($root)
      if ($drive.DriveType -ne 'Fixed' -or $drive.DriveFormat -ne 'NTFS') { throw 'A fixed local NTFS drive is required.' }
      $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
      $profile = [Environment]::GetFolderPath('UserProfile')
      $trusted = @($sid,'S-1-5-18','S-1-5-32-544','S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')
      $replace = 0x10000000 -bor [int][Security.AccessControl.FileSystemRights]'Delete, DeleteSubdirectoriesAndFiles, ChangePermissions, TakeOwnership'
      $parts = ,$root + ($path.Substring($root.Length) -split '\\')
      $current = ''
      foreach ($part in $parts) {
          $current = [IO.Path]::Combine($current, $part)
          try { $attributes = [IO.File]::GetAttributes($current) }
          catch [IO.FileNotFoundException], [IO.DirectoryNotFoundException] { 'missing'; return }
          $dir = ($attributes -band [IO.FileAttributes]::Directory) -ne 0
          if (($attributes -band [IO.FileAttributes]::ReparsePoint) -or (!$dir -and $current -ine $path)) {
              throw "Unsupported linked path or non-directory ancestor: $current"
          }
          $security = if ($dir) { [IO.Directory]::GetAccessControl($current, 'Owner,Access') }
                      else { [IO.File]::GetAccessControl($current, 'Owner,Access') }
          $desc = [Security.AccessControl.RawSecurityDescriptor]::new($security.GetSecurityDescriptorBinaryForm(), 0)
          if ($null -eq $desc.DiscretionaryAcl -or $null -eq $desc.Owner -or $desc.Owner.Value -notin $trusted) {
              throw "Unexpected owner or ACL: $current"
          }
          if ($current -ieq $path -and $env:SAIRN_OWNER_ONLY -eq '1') {
              $ace = if ($desc.DiscretionaryAcl.Count -eq 1) { $desc.DiscretionaryAcl[0] }
              if (!$dir -or !$security.AreAccessRulesProtected -or $desc.Owner.Value -ne $sid -or
                  $ace -isnot [Security.AccessControl.CommonAce] -or $ace.AceQualifier -ne 'AccessAllowed' -or
                  $ace.SecurityIdentifier.Value -ne $sid -or [int]$ace.AceFlags -ne 3 -or
                  $ace.AccessMask -ne [int][Security.AccessControl.FileSystemRights]::FullControl) {
                  throw "Expected an owner-only directory: $current"
              }
          }
          if ($current -ieq $path -and $env:SAIRN_PRIVATE_FILE -eq '1') {
              $ace = if ($desc.DiscretionaryAcl.Count -eq 1) { $desc.DiscretionaryAcl[0] }
              if ($dir -or $desc.Owner.Value -ne $sid -or $ace -isnot [Security.AccessControl.CommonAce] -or
                  $ace.AceQualifier -ne 'AccessAllowed' -or $ace.SecurityIdentifier.Value -ne $sid -or
                  $ace.AceFlags.HasFlag([Security.AccessControl.AceFlags]::InheritOnly) -or
                  $ace.AccessMask -ne [int][Security.AccessControl.FileSystemRights]::FullControl) {
                  throw "Expected an owner-only receipt file: $current"
              }
          }
          $inProfile = $current -ieq $profile -or $current.StartsWith("$profile\", [StringComparison]::OrdinalIgnoreCase)
          $rights = if ($inProfile -or $current -ieq $path) { $replace -bor 0x40000000 -bor [int][Security.AccessControl.FileSystemRights]::Write } else { $replace }
          foreach ($ace in $desc.DiscretionaryAcl) {
              if ($ace -isnot [Security.AccessControl.CommonAce]) { throw "Unsupported ACL: $current" }
              if ($ace.AceFlags.HasFlag([Security.AccessControl.AceFlags]::InheritOnly) -and
                  (!$inProfile -or $ace.SecurityIdentifier.Value -eq 'S-1-3-0')) { continue }
              if ($ace.AceQualifier -eq 'AccessAllowed' -and $ace.SecurityIdentifier.Value -notin $trusted -and ($ace.AccessMask -band $rights)) {
                  throw "Another account can modify or replace $current"
              }
          }
      }
      'present'
    `, { SAIRN_CHECK_PATH: file, SAIRN_OWNER_ONLY: ownerOnly ? '1' : '0', SAIRN_PRIVATE_FILE: privateFile ? '1' : '0' });
    if (result === 'present') return true;
    if (missing && result === 'missing') return false;
    throw new Error(`Expected a verified file or directory: ${file}`);
  }

  function newPrivate(dir) {
    checkPath(dirname(dir));
    if (checkPath(dir, { missing: true })) throw new Error(`Directory already exists: ${dir}`);
    ps(String.raw`
      $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
      $acl = [Security.AccessControl.DirectorySecurity]::new()
      $acl.SetOwner($sid)
      $acl.SetAccessRuleProtection($true, $false)
      $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($sid,'FullControl','ContainerInherit,ObjectInherit','None','Allow'))
      [void][IO.Directory]::CreateDirectory($env:SAIRN_PRIVATE_DIR, $acl)
    `, { SAIRN_PRIVATE_DIR: dir });
    checkPath(dir, { ownerOnly: true });
  }

  checkPath(windows.localAppData);
  checkPath(process.execPath);
  assertNative(process.execPath, arch);
  return { arch, windows, run, ps, env, checkPath, newPrivate, hash, assertNative: (file, target = arch) => assertNative(file, target) };
}

module.exports = { host, hash, samePath, assertLocalPath, assertNative };
