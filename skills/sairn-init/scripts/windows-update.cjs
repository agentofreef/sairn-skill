'use strict';

const { join } = require('node:path').win32;
const { samePath } = require('./windows-host.cjs');

const inspect = String.raw`
$targetId = [int]$env:SAIRN_UPDATE_PID
$target = Get-Process -Id $targetId -ErrorAction SilentlyContinue
if (!$target) { 'null'; return }
try {
    $handle = $target.Handle
    $born = [string]$target.StartTime.ToFileTimeUtc()
    $identity = Get-CimInstance Win32_Process -Filter "ProcessId=$targetId"
    $owner = if ($identity) { Invoke-CimMethod -InputObject $identity -MethodName GetOwnerSid }
    $expected = $env:SAIRN_UPDATE_FILE
    if ($target.HasExited -or $target.SessionId -ne [int]$env:SAIRN_UPDATE_SESSION -or !$owner -or
        $owner.ReturnValue -ne 0 -or $owner.Sid -cne $env:SAIRN_UPDATE_USER -or
        $target.Path -ine $expected -or $identity.ExecutablePath -ine $expected -or
        ($env:SAIRN_UPDATE_BORN -and $born -cne $env:SAIRN_UPDATE_BORN)) {
        throw 'Could not confirm the SAIRN process identity. No signal was sent.'
    }
    if ($env:SAIRN_UPDATE_RUNTIME -eq '1') {
        $commandLine = ([string]$identity.CommandLine).Trim()
        if ($commandLine -ine ('"{0}" serve' -f $expected) -and $commandLine -ine "$expected serve") {
            throw 'The Daemon was not launched with the standard serve command.'
        }
    }
    $outcome = 'verified'
    if ($env:SAIRN_UPDATE_ACTION -in @('probe-console','stop-daemon')) {
            Add-Type -Namespace SairnSetup -Name UpdateConsole -MemberDefinition @'
[DllImport("kernel32.dll", SetLastError = true)] public static extern bool FreeConsole();
[DllImport("kernel32.dll", SetLastError = true)] public static extern bool AttachConsole(uint processId);
[DllImport("kernel32.dll", SetLastError = true)] public static extern uint GetConsoleProcessList([Out] uint[] processes, uint count);
[DllImport("kernel32.dll", SetLastError = true)] public static extern bool SetConsoleCtrlHandler(IntPtr handler, bool add);
[DllImport("kernel32.dll", SetLastError = true)] public static extern bool GenerateConsoleCtrlEvent(uint evt, uint group);
'@
            [void][SairnSetup.UpdateConsole]::FreeConsole()
            $outcome = 'not-sent'
            if ([SairnSetup.UpdateConsole]::AttachConsole($targetId)) {
                try {
                    $members = [uint32[]]::new(2)
                    if ([SairnSetup.UpdateConsole]::SetConsoleCtrlHandler([IntPtr]::Zero,$true) -and
                        [SairnSetup.UpdateConsole]::GetConsoleProcessList($members,$members.Length) -eq 2 -and
                        $targetId -in $members -and $PID -in $members -and !$target.HasExited) {
                        if ($env:SAIRN_UPDATE_ACTION -eq 'probe-console') { $outcome = 'verified' }
                        elseif ([SairnSetup.UpdateConsole]::GenerateConsoleCtrlEvent(0,0) -and $target.WaitForExit(20000) -and $target.ExitCode -eq 0) {
                            $outcome = 'clean'
                        } else { $outcome = 'unconfirmed' }
                    }
                } finally { [void][SairnSetup.UpdateConsole]::FreeConsole() }
            }
    } elseif ($env:SAIRN_UPDATE_ACTION -eq 'cleanup-desktop') {
        if (!($target.CloseMainWindow() -and $target.WaitForExit(3000)) -and !$target.HasExited) {
            Add-Type -Namespace SairnSetup -Name CandidateDesktop -MemberDefinition @'
[DllImport("kernel32.dll", SetLastError = true)] public static extern bool TerminateProcess(IntPtr process, uint exitCode);
'@
            if (![SairnSetup.CandidateDesktop]::TerminateProcess($handle,1) -and !$target.HasExited) {
                throw 'The exact updater-launched Desktop could not be stopped.'
            }
            if (!$target.WaitForExit(5000)) { throw 'The updater-launched Desktop did not exit.' }
        }
    }
    ConvertTo-Json -Compress -InputObject @{pid=$targetId; born=$born; parent=$identity.ParentProcessId; outcome=$outcome}
} finally { $target.Dispose() }
`;

function processIdentity(ctx, file, pid, { born, stop = false, runtime = false, probeConsole = false } = {}) {
  if (!Number.isInteger(pid) || pid < 1 || pid > 0x7fffffff || ((stop || probeConsole) && !/^\d+$/.test(born || ''))) {
    throw new Error('Expected a verified process ID and creation time.');
  }
  if (stop && !samePath(file, runtime ? ctx.runtimeExe : ctx.desktopExe)) throw new Error('Unsupported update process target.');
  const result = JSON.parse(ctx.ps(inspect, {
    SAIRN_UPDATE_FILE: file, SAIRN_UPDATE_PID: String(pid), SAIRN_UPDATE_USER: ctx.windows.userSid,
    SAIRN_UPDATE_SESSION: String(ctx.windows.sessionId), SAIRN_UPDATE_BORN: born || '',
    SAIRN_UPDATE_ACTION: stop ? (runtime ? 'stop-daemon' : 'cleanup-desktop') : probeConsole ? 'probe-console' : 'inspect',
    SAIRN_UPDATE_RUNTIME: runtime ? '1' : '0',
  }, { timeout: 45_000 }));
  const outcomes = stop && runtime ? ['clean', 'not-sent', 'unconfirmed'] : probeConsole ? ['verified', 'not-sent'] : ['verified'];
  if (result !== null && (result.pid !== pid || typeof result.born !== 'string' || !/^\d+$/.test(result.born) ||
      (born && result.born !== born) || !outcomes.includes(result.outcome))) {
    throw new Error('Could not confirm the SAIRN process creation time.');
  }
  return result;
}

const readRegistry = String.raw`
$base = [Microsoft.Win32.RegistryKey]::OpenBaseKey('CurrentUser','Registry64')
$paths = [ordered]@{
    uninstall='Software\Microsoft\Windows\CurrentVersion\Uninstall\SAIRN'
    product='Software\agentofreef\SAIRN'
}
function Snapshot {
    $data = [ordered]@{}
    foreach ($name in $paths.Keys) {
        $key = $base.OpenSubKey($paths[$name])
        if (!$key) { $data[$name]=$null; continue }
        try {
            $acl = $key.GetAccessControl('Owner,Group,Access')
            if ($key.SubKeyCount -or $acl.AreAccessRulesProtected -or @($acl.GetAccessRules($true,$false,[Security.Principal.SecurityIdentifier])).Count) {
                throw 'Unexpected nested keys or custom ACL in the SAIRN Desktop registry.'
            }
            $data[$name] = [ordered]@{
                acl=$acl.GetSecurityDescriptorSddlForm('Owner,Group,Access')
                values=@($key.GetValueNames() | Sort-Object | ForEach-Object {
                    [ordered]@{name=$_; kind=[string]$key.GetValueKind($_); value=$key.GetValue($_,$null,'DoNotExpandEnvironmentNames')}
                })
            }
        } finally { $key.Dispose() }
    }
    $data
}
function Decode([string]$text) { [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($text)) }
try {
    $current = Snapshot
    if ($env:SAIRN_REGISTRY_BEFORE) {
        if ((ConvertTo-Json -InputObject $current -Compress -Depth 5) -cne (Decode $env:SAIRN_REGISTRY_BEFORE)) {
            throw 'The SAIRN Desktop registry changed during update; it was not overwritten.'
        }
        $restore = (Decode $env:SAIRN_REGISTRY_AFTER) | ConvertFrom-Json
        foreach ($name in $paths.Keys) {
            $entry = $restore.$name
            if ((ConvertTo-Json -InputObject $entry -Compress -Depth 5) -ceq
                (ConvertTo-Json -InputObject $current[$name] -Compress -Depth 5)) { continue }
            if ($null -eq $entry) { $base.DeleteSubKey($paths[$name],$false); continue }
            $key = $base.CreateSubKey($paths[$name])
            try {
                $names = @($entry.values | ForEach-Object { $_.name })
                foreach ($value in $key.GetValueNames()) { if ($value -notin $names) { $key.DeleteValue($value) } }
                foreach ($datum in $entry.values) { $key.SetValue($datum.name,$datum.value,$datum.kind) }
            } finally { $key.Dispose() }
        }
        $current = Snapshot
    }
    ConvertTo-Json -InputObject $current -Compress -Depth 5
} finally { $base.Dispose() }
`;

function registry(ctx, before, after) {
  const encode = text => Buffer.from(text, 'utf8').toString('base64');
  return ctx.ps(readRegistry, before === undefined ? {} : {
    SAIRN_REGISTRY_BEFORE: encode(before), SAIRN_REGISTRY_AFTER: encode(after),
  });
}

function verifyRegistry(ctx, snapshot, version, { fromRelease = false, partial = false } = {}) {
  const { uninstall, product } = JSON.parse(snapshot);
  const quoted = file => `"${file}"`;
  const exact = {
    DisplayName: 'SAIRN', DisplayVersion: version, InstallLocation: quoted(ctx.desktopDir),
    UninstallString: quoted(join(ctx.desktopDir, 'uninstall.exe')), DisplayIcon: quoted(ctx.desktopExe),
    Publisher: 'agentofreef', MainBinaryName: 'sairn-desktop.exe',
  };
  if ((fromRelease && !partial && (!Array.isArray(uninstall?.values) || !Array.isArray(product?.values))) || (!fromRelease && uninstall !== null)) {
    throw new Error('The existing Desktop registry is not the supported per-user SAIRN installation.');
  }
  for (const { name, kind, value } of uninstall?.values ?? []) {
    const known = Object.hasOwn(exact, name) ? kind === 'String' && samePath(value, exact[name]) :
      ['NoModify', 'NoRepair', 'EstimatedSize'].includes(name) && kind === 'DWord' && Number.isInteger(value);
    if (!known) throw new Error('Unexpected value in the SAIRN Desktop uninstall receipt.');
  }
  if (fromRelease && !partial && !Object.keys(exact).every(name => uninstall.values.some(entry => entry.name === name))) {
    throw new Error('The SAIRN Desktop uninstall receipt is incomplete.');
  }
  for (const { name, kind, value } of product?.values ?? []) {
    if (!(name === '' && kind === 'String' && samePath(value, ctx.desktopDir)) &&
        !(name === 'Installer Language' && kind === 'String' && /^\d+$/.test(value))) {
      throw new Error('The SAIRN Desktop product registry is not the fixed per-user installation.');
    }
  }
  if (fromRelease && !partial && !product.values.some(entry => entry.name === '')) throw new Error('The SAIRN Desktop product registry is incomplete.');
}

module.exports = { processIdentity, registry, verifyRegistry };
