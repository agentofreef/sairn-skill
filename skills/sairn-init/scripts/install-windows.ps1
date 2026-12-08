#Requires -Version 5.1
[CmdletBinding(DefaultParameterSetName = 'Setup')]
param(
    [Parameter(ParameterSetName = 'Setup')][Parameter(Mandatory, ParameterSetName = 'LocalInstall')][switch] $Install,
    [Parameter(Mandatory, ParameterSetName = 'Build')][switch] $BuildOnly,
    [Parameter(ParameterSetName = 'Build')][Parameter(Mandatory, ParameterSetName = 'LocalInstall')][string] $SourceRoot,
    [Parameter(ParameterSetName = 'Build')][Parameter(ParameterSetName = 'LocalInstall')][ValidateSet('arm64', 'x64')][string] $TargetPlatform,
    [Parameter(ParameterSetName = 'Build')][Parameter(ParameterSetName = 'LocalInstall')][string] $ClangCl
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

function Test-StableVersion($Version) {
    $Version -is [string] -and $Version -cmatch '\A(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\z'
}

function Assert-ReleasePins([hashtable] $Pins) {
    if ($Pins['Status'] -isnot [string]) { throw 'The Windows release contract has no valid status.' }
    if ($Pins['Status'] -ceq 'unavailable') { throw ([string] $Pins['Reason']) }
    if ($Pins['Status'] -cne 'ready' -or !(Test-StableVersion $Pins['Version'])) {
        throw 'The Windows release contract does not pin a stable version.'
    }
    foreach ($component in 'Runtime', 'Jcode', 'Desktop') {
        $asset = $Pins[$component]
        $extension = if ($component -eq 'Runtime') { 'zip' } else { 'exe' }
        if ($asset -isnot [hashtable] -or $asset['Name'] -isnot [string] -or
            $asset['Name'] -cnotmatch "\A[A-Za-z0-9][A-Za-z0-9._-]*\.$extension\z") {
            throw "Missing release filename, digest, or signer pin for $component."
        }
        foreach ($field in 'Sha256', 'SignerSha256') {
            if ($asset[$field] -isnot [string] -or $asset[$field] -notmatch '\A[0-9a-f]{64}\z') { throw "Missing ${component} pin: $field." }
        }
    }
    if ($Pins.Jcode.Name -ieq $Pins.Desktop.Name) { throw 'Jcode and Desktop must be separate release assets.' }
    if ($Pins.Jcode['VersionOutput'] -isnot [string] -or $Pins.Jcode['VersionOutput'] -cnotmatch '\Ajcode v[0-9][ -~]+\z') {
        throw 'Missing exact Jcode version output.'
    }
    if ($Pins.Desktop['UninstallKey'] -isnot [string] -or $Pins.Desktop['UninstallKey'] -notmatch '\A[A-Za-z0-9][A-Za-z0-9 ._{}-]*\z') {
        throw 'Missing the pinned Desktop receipt key.'
    }
    foreach ($field in 'AppSha256', 'AppSignerSha256', 'UninstallerSha256', 'UninstallerSignerSha256') {
        if ($Pins.Desktop[$field] -isnot [string] -or $Pins.Desktop[$field] -notmatch '\A[0-9a-f]{64}\z') { throw "Missing Desktop pin: $field." }
    }
}

function Get-LocalPath([string] $Path) {
    if ($Path -notmatch '^[A-Z]:\\[^\\]' -or $Path.Substring(2) -match '[:/*?"<>|\x00-\x1f]') {
        throw "Expected an absolute local Windows path: $Path"
    }
    $Path = $Path.TrimEnd('\')
    foreach ($part in ($Path.Substring(3) -split '\\')) {
        if (!$part -or $part -match '[ .]$|^(CON|PRN|AUX|NUL|COM[0-9\u00b9\u00b2\u00b3]|LPT[0-9\u00b9\u00b2\u00b3]|CONIN\$|CONOUT\$)(\.|$)') {
            throw "Unsafe Windows path: $Path"
        }
    }
    $full = [IO.Path]::GetFullPath($Path)
    $drive = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($full))
    if ($drive.DriveType -ne 'Fixed' -or $drive.DriveFormat -ne 'NTFS') {
        throw "Expected a fixed local NTFS drive: $Path"
    }
    $full
}

function Get-PlainAttributes([string] $Path) {
    try { $attributes = [IO.File]::GetAttributes($Path) }
    catch [IO.FileNotFoundException] { return $null }
    catch [IO.DirectoryNotFoundException] { return $null }
    if ($attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Reparse points are not supported: $Path"
    }
    $attributes
}

function Assert-InstallAcl([string] $Path, [switch] $OwnerOnly, [switch] $TrustedWrites) {
    $security = if ((Get-PlainAttributes $Path) -band [IO.FileAttributes]::Directory) {
        [IO.Directory]::GetAccessControl($Path, 'Owner, Access')
    } else {
        [IO.File]::GetAccessControl($Path, 'Owner, Access')
    }
    $descriptor = [Security.AccessControl.RawSecurityDescriptor]::new($security.GetSecurityDescriptorBinaryForm(), 0)
    if ($null -eq $descriptor.DiscretionaryAcl -or $null -eq $descriptor.Owner -or $descriptor.Owner.Value -notin $trustedSids) {
        throw "Unexpected owner or DACL on $Path. Use an approved install path; do not relax its permissions."
    }
    if ($OwnerOnly) {
        $ace = if ($descriptor.DiscretionaryAcl.Count -eq 1) { $descriptor.DiscretionaryAcl[0] }
        if ($descriptor.Owner.Value -ne $userSid.Value -or !$security.AreAccessRulesProtected -or
            $ace -isnot [Security.AccessControl.CommonAce] -or $ace.AceQualifier -ne 'AccessAllowed' -or
            $ace.SecurityIdentifier.Value -ne $userSid.Value -or
            $ace.AceFlags -ne 'ContainerInherit, ObjectInherit' -or
            $ace.AccessMask -ne [int][Security.AccessControl.FileSystemRights]::FullControl) {
            throw "Expected an owner-only install directory: $Path"
        }
        return
    }
    $inProfile = $Path.Equals($profileDir, [StringComparison]::OrdinalIgnoreCase) -or
        $Path.StartsWith($profilePrefix, [StringComparison]::OrdinalIgnoreCase)
    $rights = if ($inProfile -or $TrustedWrites) { $writeRights } else { $replaceRights }
    foreach ($ace in $descriptor.DiscretionaryAcl) {
        if ($ace -isnot [Security.AccessControl.CommonAce]) { throw "Unsupported DACL on $Path" }
        $sid = $ace.SecurityIdentifier.Value
        if ($ace.AceFlags.HasFlag([Security.AccessControl.AceFlags]::InheritOnly) -and
            (!$inProfile -or $sid -eq 'S-1-3-0')) { continue }
        if ($ace.AceQualifier -eq 'AccessAllowed' -and $sid -notin $trustedSids -and ($ace.AccessMask -band $rights)) {
            throw "Another account can modify or replace $Path. Use a private install path."
        }
    }
}

function Test-InstallDirectories([string] $Path, [switch] $Create) {
    $current = [IO.Path]::GetPathRoot($Path)
    $parts = $Path.Substring($current.Length) -split '\\'
    Assert-InstallAcl $current
    foreach ($part in $parts) {
        if (!$part) { continue }
        $current = [IO.Path]::Combine($current, $part)
        $attributes = Get-PlainAttributes $current
        if ($null -eq $attributes) {
            if (!$Create) { return $false }
            [void] [IO.Directory]::CreateDirectory($current, $privateAcl)
            $attributes = Get-PlainAttributes $current
        }
        if (!($attributes -band [IO.FileAttributes]::Directory)) { throw "Expected a directory: $current" }
        Assert-InstallAcl $current
    }
    $true
}

function New-PrivateDirectory([string] $Path) {
    if ($null -ne (Get-PlainAttributes $Path)) { throw "Directory already exists: $Path" }
    [void] [IO.Directory]::CreateDirectory($Path, $privateAcl)
    [void] (Get-PlainAttributes $Path)
    Assert-InstallAcl $Path -OwnerOnly
}

function Get-AssetUrl([string] $Tag, [string] $Name) {
    "https://github.com/agentofreef/sairn-skill/releases/download/$Tag/$Name"
}

function Assert-PublishedAsset($Release, [string] $Tag, [string] $Name, [string] $Sha256) {
    if ($Release.tag_name -isnot [string] -or $Release.tag_name -cne $Tag -or $Release.draft -isnot [bool] -or $Release.draft -or
        $Release.prerelease -isnot [bool] -or $Release.prerelease -or !$Release.published_at) {
        throw "Not a published production SAIRN release: $Tag"
    }
    $assets = @($Release.assets | Where-Object { $_.name -is [string] -and $_.name -ceq $Name })
    if ($assets.Count -ne 1 -or $assets[0].state -isnot [string] -or $assets[0].state -cne 'uploaded' -or
        $assets[0].digest -isnot [string] -or $assets[0].digest -ine "sha256:$Sha256" -or $assets[0].browser_download_url -isnot [string] -or
        $assets[0].browser_download_url -cne (Get-AssetUrl $Tag $Name)) {
        throw "No matching public release asset and SHA-256 for $Name on $Tag."
    }
}

function Assert-Hash([string] $Path, [string] $Sha256) {
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ine $Sha256) {
        throw "SHA-256 mismatch: $([IO.Path]::GetFileName($Path))"
    }
}

function Get-PEMachine([string] $Path) {
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Path))
    try {
        if ($reader.BaseStream.Length -lt 70 -or $reader.ReadUInt16() -ne 0x5a4d) { throw "Not a Windows executable: $Path" }
        $reader.BaseStream.Position = 60
        $offset = $reader.ReadInt32()
        if ($offset -lt 64 -or $offset -gt ($reader.BaseStream.Length - 6)) { throw "Invalid PE header: $Path" }
        $reader.BaseStream.Position = $offset
        if ($reader.ReadUInt32() -ne 0x4550) { throw "Invalid PE signature: $Path" }
        $reader.ReadUInt16()
    } finally { $reader.Dispose() }
}

function Get-WindowsPlatform([uint16] $Machine) {
    switch ($Machine) {
        0xaa64 { 'arm64' }
        0x8664 { 'x64' }
        default { throw 'SAIRN setup supports native Windows 11 ARM64 and x64 only.' }
    }
}

function Assert-NativeExecutable([string] $Path, [uint16] $Machine = $nativeMachine) {
    if ((Get-PEMachine $Path) -ne $Machine) { throw "Not a native $(Get-WindowsPlatform $Machine) executable: $Path" }
}

function Assert-Signer([string] $Path, [string] $SignerSha256) {
    $signature = Get-AuthenticodeSignature -LiteralPath $Path
    if ($signature.Status -ne 'Valid' -or $signature.SignatureType -ne 'Authenticode' -or
        $null -eq $signature.SignerCertificate -or $null -eq $signature.TimeStamperCertificate) {
        throw "A valid timestamped embedded Authenticode signature is required: $Path"
    }
    $hash = [Security.Cryptography.SHA256]::Create()
    try {
        $actual = [BitConverter]::ToString($hash.ComputeHash($signature.SignerCertificate.RawData)).Replace('-', '')
        if ($actual -ine $SignerSha256) { throw "Unexpected signing certificate: $Path" }
    } finally { $hash.Dispose() }
}

function Set-PublicZone([string] $Path) {
    Set-Content -LiteralPath $Path -Stream Zone.Identifier -Encoding Ascii -Value "[ZoneTransfer]`r`nZoneId=3"
}

function Save-VerifiedAsset([string] $Destination, [string] $Tag, [hashtable] $Asset) {
    $url = Get-AssetUrl $Tag $Asset.Name
    $arguments = '-q --fail --silent --show-error --location --max-redirs 4 --proto =https --proto-redir =https --connect-timeout 15 --max-time 300 --output "{0}" -- "{1}"' -f $Destination, $url
    $result = Read-Command $curlExe $arguments -TimeoutMs 305000
    if ($result.ExitCode -ne 0) { throw "Could not download $($Asset.Name) (curl exit $($result.ExitCode))." }
    Set-PublicZone $Destination
    Assert-Hash $Destination $Asset.Sha256
}

function Get-RuntimeEntry($Zip, [string] $Name) {
    $entries = @($Zip.Entries | Where-Object { [string]::Equals($_.FullName, $Name, [StringComparison]::OrdinalIgnoreCase) })
    if ($entries.Count -ne 1 -or ![string]::Equals($entries[0].FullName, $Name, [StringComparison]::Ordinal)) {
        throw "ZIP must contain exactly one root-level $Name."
    }
    $entries[0]
}

function Read-Command([string] $FilePath, [string] $Arguments, [string] $ShellPath, [int] $TimeoutMs = 15000,
                      [string] $WorkingDirectory, [hashtable] $ChildEnvironment, [Text.Encoding] $OutputEncoding) {
    $settings = [Diagnostics.ProcessStartInfo]::new($FilePath, $Arguments)
    $settings.UseShellExecute = $false
    $settings.CreateNoWindow = $true
    $settings.RedirectStandardOutput = $true
    $settings.RedirectStandardError = $true
    if ($OutputEncoding) { $settings.StandardOutputEncoding = $OutputEncoding }
    $settings.WorkingDirectory = if ($WorkingDirectory) { $WorkingDirectory } else { [IO.Path]::GetDirectoryName($FilePath) }
    if ($null -ne $ChildEnvironment) {
        $settings.EnvironmentVariables.Clear()
        foreach ($key in $ChildEnvironment.Keys) { $settings.EnvironmentVariables[$key] = $ChildEnvironment[$key] }
    }
    if ($PSBoundParameters.ContainsKey('ShellPath')) { $settings.EnvironmentVariables['PATH'] = $ShellPath }
    $child = [Diagnostics.Process]::Start($settings)
    try {
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        if (!$child.WaitForExit($TimeoutMs)) {
            if (!$child.HasExited) { $child.Kill() }
            throw "Timed out checking $([IO.Path]::GetFileName($FilePath))."
        }
        [pscustomobject]@{ ExitCode = $child.ExitCode; Out = $stdout.Result.Trim(); Error = $stderr.Result.Trim() }
    } finally { $child.Dispose() }
}

function Assert-RuntimeVersions([string] $Bin, [string] $Version, [string] $JcodeVersion) {
    $cli = Read-Command "$Bin\sairn.exe" 'version --json'
    if ($cli.ExitCode -ne 0 -or ($cli.Out | ConvertFrom-Json).version -cne $Version) {
        throw 'The CLI version does not match the staged suite.'
    }
    foreach ($program in 'agent-social-runtime', 'agent-social-worker') {
        $result = Read-Command "$Bin\$program.exe" '--version'
        if ($result.ExitCode -ne 0 -or $result.Out -cne "$program $Version") {
            throw "The $program version does not match the staged suite."
        }
    }
    $jcode = Read-Command "$Bin\jcode.exe" '--no-update --no-selfdev --version'
    if ($jcode.ExitCode -ne 0 -or $jcode.Out -cne $JcodeVersion) {
        throw 'The Jcode version does not match the staged suite.'
    }
    $jcodeHelp = Read-Command "$Bin\jcode.exe" '--no-update --no-selfdev run --help'
    if ($jcodeHelp.ExitCode -ne 0 -or $jcodeHelp.Out -notmatch '(?m)^\s+--stdin(?:\s|$)') {
        throw 'The Jcode build does not support stdin prompts.'
    }
}

function Get-VerifiedDaemon {
    $result = Read-Command "$installDir\sairn.exe" 'runtime info --json'
    if ($result.ExitCode -ne 0) {
        if ($result.Error -and ($result.Error | ConvertFrom-Json).error.code -ceq 'daemon_unavailable') { return $null }
        throw 'The verified CLI could not confirm the Daemon over private IPC.'
    }
    $info = $result.Out | ConvertFrom-Json
    $instance = [Guid]::Empty
    if ($info.protocol -ne 1 -or $info.version -cne $version -or ($info.pid -isnot [int] -and $info.pid -isnot [long]) -or
        $info.pid -le 0 -or $info.pid -gt [int]::MaxValue -or ![Guid]::TryParseExact($info.instance, 'D', [ref] $instance) -or
        $info.managed_enrollment -isnot [bool] -or !$info.managed_enrollment) {
        throw 'The Daemon did not confirm IPC v1, the pinned version, and managed Worker capability.'
    }
    $process = Get-Process -Id $info.pid
    if ($process.SessionId -ne $sessionId -or $process.Path -ine $runtimeExe) {
        throw 'The Daemon is not the verified executable in the current Windows session.'
    }
    [pscustomobject]@{ Pid = $info.pid; Instance = $info.instance; Version = $info.version; Path = $process.Path; Protocol = $info.protocol }
}

function Assert-DaemonUnchanged($Baseline) {
    $current = Get-VerifiedDaemon
    if ($null -eq $current -or $current.Pid -ne $Baseline.Pid -or $current.Instance -cne $Baseline.Instance -or
        $current.Version -cne $Baseline.Version -or $current.Path -ine $Baseline.Path) {
        throw 'The Daemon changed during setup; it was not restarted or repaired.'
    }
}

function Get-UserPath {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    try {
        $value = if ($null -ne $key) { $key.GetValue('Path', $null, 'DoNotExpandEnvironmentNames') }
        $kind = if ($null -eq $value) { 'String' } else { $key.GetValueKind('Path') }
        if ($kind -notin 'String', 'ExpandString') { throw 'The existing user PATH is not a registry string.' }
        [pscustomobject]@{ Value = $value; Kind = $kind }
    } finally { if ($null -ne $key) { $key.Dispose() } }
}

function Get-LoginPath([string] $Value, $Kind) {
    if ($Kind -eq 'ExpandString') { $Value = [Environment]::ExpandEnvironmentVariables($Value) }
    (@([Environment]::GetEnvironmentVariable('Path', 'Machine'), $Value) | Where-Object { $_ }) -join ';'
}

function Assert-NoCommandConflict([string] $Path) {
    $previousPath = $env:Path
    try {
        $env:Path = $Path
        foreach ($name in 'sairn', 'jcode') {
            $command = Get-Command $name -ErrorAction SilentlyContinue
            if ($null -ne $command -and ($command.CommandType -ne 'Application' -or $command.Path -ine "$installDir\$name.exe")) {
                throw "A different $name command is already on PATH; setup will not replace or shadow it."
            }
        }
    } finally { $env:Path = $previousPath }
}

function Complete-UserPath($Original) {
    $current = Get-UserPath
    if ($current.Value -cne $Original.Value -or $current.Kind -ne $Original.Kind) {
        throw 'The user PATH changed during setup; it was not overwritten.'
    }
    $expanded = if ($current.Kind -eq 'ExpandString') { [Environment]::ExpandEnvironmentVariables([string] $current.Value) } else { $current.Value }
    $value = $current.Value
    if (($expanded -split ';') -notcontains $installDir) {
        $value = (@($installDir, $current.Value) | Where-Object { $_ }) -join ';'
    }
    $arguments = '-NoProfile -NonInteractive -Command "if ((Get-Command sairn -ErrorAction Stop).Path -ine (Join-Path $env:LOCALAPPDATA ''Programs\SAIRN\bin\sairn.exe'') -or (Get-Command jcode -ErrorAction Stop).Path -ine (Join-Path $env:LOCALAPPDATA ''Programs\SAIRN\bin\jcode.exe'')) { exit 1 }"'
    if ($value -cne $current.Value) {
        $probe = Read-Command $powerShellExe $arguments -ShellPath (Get-LoginPath $value $current.Kind)
        if ($probe.ExitCode -ne 0 -or $probe.Error) { throw 'The proposed user PATH does not resolve the verified CLI and Jcode.' }
        if ($current.Kind -eq 'String') {
            [Environment]::SetEnvironmentVariable('Path', $value, 'User')
        } else {
            $notify = Add-Type -PassThru -Name UserEnvironment -Namespace SairnSetup -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)]
public static extern IntPtr SendMessageTimeout(IntPtr window, uint message, UIntPtr parameter,
    string area, uint flags, uint timeout, out UIntPtr result);
'@
            $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
            try { $key.SetValue('Path', $value, $current.Kind) } finally { $key.Dispose() }
            $result = [UIntPtr]::Zero
            if ($notify::SendMessageTimeout([IntPtr] 0xffff, 0x1a, [UIntPtr]::Zero, 'Environment', 2, 100, [ref] $result) -eq [IntPtr]::Zero) {
                Write-Warning 'User PATH was saved but Windows did not confirm refreshing the desktop shell.'
            }
        }
    }
    $stored = Get-UserPath
    if ($stored.Value -cne $value -or $stored.Kind -ne $current.Kind) { throw 'The user PATH change could not be verified.' }
    $probe = Read-Command $powerShellExe $arguments -ShellPath (Get-LoginPath $stored.Value $stored.Kind)
    if ($probe.ExitCode -ne 0 -or $probe.Error) { throw 'A fresh PowerShell process using persisted PATH did not resolve the verified CLI and Jcode.' }
}

function Get-WindowsReleasePlan([string] $Platform) {
    $pins = Import-PowerShellDataFile -LiteralPath (Join-Path $PSScriptRoot "windows-$Platform-release.psd1")
    Assert-ReleasePins $pins
    $tag = "runtime-v$($pins.Version)"
    $apiUrl = "https://api.github.com/repos/agentofreef/sairn-skill/releases/tags/$tag"
    $response = Read-Command $curlExe ('-q --fail --silent --proto =https --connect-timeout 15 --max-time 30 -H "Accept: application/vnd.github+json" -- "{0}"' -f $apiUrl) -TimeoutMs 35000
    if ($response.ExitCode -ne 0) { throw "The public release metadata for $tag could not be verified." }
    $release = $response.Out | ConvertFrom-Json
    $assets = @($pins.Runtime, $pins.Jcode, $pins.Desktop)
    foreach ($asset in $assets) { Assert-PublishedAsset $release $tag $asset.Name $asset.Sha256 }
    [pscustomobject]@{ Pins = $pins; Tag = $tag; Assets = $assets }
}

function New-WindowsReleasePayload($Plan, [string] $Stage) {
    $pins = $Plan.Pins
    $tag = $Plan.Tag
    $payload = "$Stage\SAIRN"
    $bin = "$payload\bin"
    $runtimeBundle = Get-LocalPath "$Stage\$($pins.Runtime.Name)"
    $stagedJcode = "$bin\jcode.exe"
    $desktopInstaller = Get-LocalPath "$Stage\$($pins.Desktop.Name)"
    New-PrivateDirectory $Stage
    New-PrivateDirectory $payload
    New-PrivateDirectory $bin
    Save-VerifiedAsset $runtimeBundle $tag $pins.Runtime
    Save-VerifiedAsset $desktopInstaller $tag $pins.Desktop
    Assert-Signer $desktopInstaller $pins.Desktop.SignerSha256
    Save-VerifiedAsset $stagedJcode $tag $pins.Jcode
    Assert-NativeExecutable $stagedJcode
    Assert-Signer $stagedJcode $pins.Jcode.SignerSha256

    Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($runtimeBundle)
    try {
        if ($zip.Entries.Count -ne $runtimeFiles.Count) { throw 'Unexpected entries in the Runtime ZIP.' }
        foreach ($name in $runtimeFiles) {
            $path = "$bin\$name"
            [IO.Compression.ZipFileExtensions]::ExtractToFile((Get-RuntimeEntry $zip $name), $path, $false)
            Assert-NativeExecutable $path
            Assert-Signer $path $pins.Runtime.SignerSha256
            Set-PublicZone $path
        }
    } finally { $zip.Dispose() }

    if ([IO.Directory]::GetFileSystemEntries($bin).Length -ne $binFiles.Count) {
        throw 'Unexpected contents in the staged bin directory.'
    }
    [pscustomobject]@{
        Origin = 'signed-release'; ReleaseTag = $tag; Version = $pins.Version; RuntimeRoot = $payload; Bin = $bin
        DesktopExe = $null; DesktopInstaller = $desktopInstaller; JcodeVersion = $pins.Jcode.VersionOutput
        SourceCommit = $null; ReleaseRejected = $null
    }
}

function Confirm-WindowsReleaseAttachments($Plan, $Payload) {
    . (Join-Path $PSScriptRoot 'windows-attachment.ps1')
    $pins = $Plan.Pins
    Confirm-WindowsAttachment $Payload.DesktopInstaller (Get-AssetUrl $Plan.Tag $pins.Desktop.Name)
    Assert-Hash $Payload.DesktopInstaller $pins.Desktop.Sha256
    $jcode = "$($Payload.Bin)\jcode.exe"
    Confirm-WindowsAttachment $jcode (Get-AssetUrl $Plan.Tag $pins.Jcode.Name)
    Assert-Hash $jcode $pins.Jcode.Sha256
    foreach ($name in $runtimeFiles) {
        $path = "$($Payload.Bin)\$name"
        $digest = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
        Confirm-WindowsAttachment $path (Get-AssetUrl $Plan.Tag $pins.Runtime.Name)
        Assert-Hash $path $digest
    }
}

function New-WindowsInstallPayload($ReleasePlan, [string] $Stage, [string] $ReleaseRejection, [switch] $ReuseSource) {
    if ($null -ne $ReleasePlan) {
        $releasePayload = $null
        try { $releasePayload = New-WindowsReleasePayload $ReleasePlan "$Stage\release" }
        catch { $ReleaseRejection = $_.Exception.Message }
        if ($null -ne $releasePayload) {
            Confirm-WindowsReleaseAttachments $ReleasePlan $releasePayload
            try {
                Assert-RuntimeVersions $releasePayload.Bin $releasePayload.Version $releasePayload.JcodeVersion
                return $releasePayload
            } catch {
                if ($_.Exception.GetBaseException() -is [ComponentModel.Win32Exception]) { throw }
                $ReleaseRejection = $_.Exception.Message
            }
        }
    }
    Write-Warning "Signed release not usable: $ReleaseRejection"
    if (!$ReuseSource) { Assert-FreshSourceInstall }
    $source = New-WindowsSourcePayload -Platform $platform -Stage "$Stage\source" -ReuseInstalled:$ReuseSource
    $source.ReleaseRejected = $ReleaseRejection
    $source
}

function Get-ExistingRuntime {
    [void] (Test-InstallDirectories $programs)
    [void] (Test-InstallDirectories $stateDir)
    if ($null -eq (Get-PlainAttributes $installRoot)) {
        if ($null -ne (Get-PlainAttributes $stateDir) -or (Get-Process agent-social-runtime, agent-social-worker -ErrorAction SilentlyContinue)) {
            throw 'An existing Runtime or state was found outside this setup; nothing was overwritten or restarted.'
        }
        return $false
    }
    if (!(Test-InstallDirectories $installDir)) { throw 'An incomplete Runtime install exists; no files were replaced.' }
    Assert-InstallAcl $installRoot -OwnerOnly
    Assert-InstallAcl $installDir -OwnerOnly
    if ([IO.Directory]::GetFileSystemEntries($installDir).Length -ne $binFiles.Count) {
        throw 'Unexpected contents in the existing Runtime directory; no files were replaced.'
    }
    foreach ($name in $binFiles) {
        $path = "$installDir\$name"
        $attributes = Get-PlainAttributes $path
        if ($null -eq $attributes -or ($attributes -band [IO.FileAttributes]::Directory)) { throw "Missing Runtime executable: $path" }
        Assert-InstallAcl $path
    }
    $true
}

function Assert-FreshSourceInstall {
    if (Get-ExistingRuntime) { throw 'A local source install will not replace or adopt an existing Runtime.' }
    Assert-FreshDesktop $desktopDir
}

$hostProcess = [Diagnostics.Process]::GetCurrentProcess()
if ([Environment]::OSVersion.Platform -ne 'Win32NT' -or [Environment]::OSVersion.Version.Build -lt 22000 -or
    $PSVersionTable.PSEdition -cne 'Desktop') {
    throw 'Run native Windows PowerShell 5.1 on Windows 11 ARM64 or x64.'
}
if (!$BuildOnly -and (!$hostProcess.SessionId -or ![Environment]::UserInteractive)) {
    throw 'Run setup in the installing user''s interactive Windows desktop session.'
}
$sessionId = $hostProcess.SessionId
$powerShellExe = $hostProcess.MainModule.FileName
if (!('SairnSetup.NativeSystem' -as [type])) {
    Add-Type -Name NativeSystem -Namespace SairnSetup -MemberDefinition @'
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool IsWow64Process2(IntPtr process, out ushort processMachine, out ushort nativeMachine);
'@
}
[uint16] $processMachine = 0
[uint16] $nativeMachine = 0
if (![SairnSetup.NativeSystem]::IsWow64Process2($hostProcess.Handle, [ref] $processMachine, [ref] $nativeMachine) -or $processMachine) {
    throw 'Use native Windows PowerShell, not an emulated shell.'
}
$platform = Get-WindowsPlatform $nativeMachine
Assert-NativeExecutable $powerShellExe
if ($TargetPlatform) { $TargetPlatform = $TargetPlatform.ToLowerInvariant() } else { $TargetPlatform = $platform }
if ($TargetPlatform -cne $platform -and (!$BuildOnly -or $platform -cne 'arm64' -or $TargetPlatform -cne 'x64')) {
    throw 'Setup installs only the native platform. Cross-building is package-only, from ARM64 to x64.'
}
if ($ClangCl -and $platform -cne 'arm64') { throw '-ClangCl is only supported on a native ARM64 host.' }
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
if ([Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run as the installing user without elevation.'
}
if (!$BuildOnly) {
    foreach ($override in 'AGENT_SOCIAL_DAEMON_STATE_DIR', 'AGENT_SOCIAL_CONFIG_DIR', 'AGENT_SOCIAL_API_URL') {
        foreach ($scope in 'Process', 'User', 'Machine') {
            if ([Environment]::GetEnvironmentVariable($override, $scope)) { throw "Existing $override override; setup did not change it." }
        }
    }
}

$userSid = $identity.User
$trustedInstallerSid = 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464'
$trustedSids = @($userSid.Value, 'S-1-5-18', 'S-1-5-32-544', $trustedInstallerSid)
$privateAcl = [Security.AccessControl.DirectorySecurity]::new()
$privateAcl.SetOwner($userSid)
$privateAcl.SetAccessRuleProtection($true, $false)
$privateAcl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
    $userSid, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow'))
$replaceRights = 0x10000000 -bor [int][Security.AccessControl.FileSystemRights]'Delete, DeleteSubdirectoriesAndFiles, ChangePermissions, TakeOwnership'
$writeRights = $replaceRights -bor 0x40000000 -bor [int][Security.AccessControl.FileSystemRights]::Write
$profileDir = Get-LocalPath ([Environment]::GetFolderPath('UserProfile'))
$profilePrefix = "$profileDir\"
$localAppData = Get-LocalPath ([Environment]::GetFolderPath('LocalApplicationData'))
if ($env:LOCALAPPDATA -ine $localAppData -or !$localAppData.StartsWith($profilePrefix, [StringComparison]::OrdinalIgnoreCase) -or
    !(Test-InstallDirectories $localAppData)) {
    throw 'Installation and staging require local NTFS directories under the current user profile.'
}
$programs = "$localAppData\Programs"
$installRoot = "$programs\SAIRN"
$installDir = "$installRoot\bin"
$runtimeExe = "$installDir\agent-social-runtime.exe"
$desktopDir = "$localAppData\SAIRN"
$stateDir = "$localAppData\agent-social\runtime"
$runtimeFiles = @('agent-social-runtime.exe', 'agent-social-worker.exe', 'sairn.exe')
$binFiles = $runtimeFiles + @('jcode.exe')
$curlExe = Join-Path ([Environment]::SystemDirectory) 'curl.exe'
if ($installDir.Contains(';')) { throw 'The Runtime path cannot be safely added to user PATH.' }

. (Join-Path $PSScriptRoot 'windows-desktop.ps1')
. (Join-Path $PSScriptRoot 'windows-source.ps1')

$releasePlan = $null
$releaseRejection = $null
$desktopExists = $false
$reuseSource = $false
if (!$BuildOnly) {
    $runtimeExists = Get-ExistingRuntime
    $reuseSource = $runtimeExists -and $null -ne (Get-PlainAttributes "$installRoot\local-build.json")
    $userPath = Get-UserPath
    Assert-NoCommandConflict $env:Path
    Assert-NoCommandConflict (Get-LoginPath $userPath.Value $userPath.Kind)
    if (!$SourceRoot) {
        try { $releasePlan = Get-WindowsReleasePlan $platform }
        catch { $releaseRejection = $_.Exception.Message }
    }
    if ($null -ne $releasePlan -and !$reuseSource) {
        $desktopExists = Get-ExistingDesktop $desktopDir $releasePlan.Pins.Version $releasePlan.Pins.Desktop
        [void] (Get-VerifiedDesktopProcesses $sessionId "$desktopDir\sairn-desktop.exe" $desktopExists)
    } elseif (!$reuseSource) { Assert-FreshSourceInstall }

    if (!$Install) {
        $sourcePlan = Get-WindowsSourcePlan $platform $platform
        $sourcePinned = $false
        try { $sourcePinned = [bool] (Get-WindowsPinnedSourceVersion $sourcePlan) } catch { }
        $selected = if ($null -ne $releasePlan) { 'verified_release_metadata_only' }
            elseif ($sourcePinned) { 'source_build_planned' } else { 'source_pin_unavailable' }
        $releaseTag = $releaseVersion = $releaseJcode = $releaseAssets = $null
        if ($null -ne $releasePlan) {
            $releaseTag = $releasePlan.Tag
            $releaseVersion = $releasePlan.Pins.Version
            $releaseJcode = $releasePlan.Pins.Jcode.VersionOutput
            $releaseAssets = @($releasePlan.Assets | ForEach-Object {
                @{ Url = Get-AssetUrl $releaseTag $_.Name; SignerSha256 = $_.SignerSha256; Sha256 = $_.Sha256 }
            })
        }
        [pscustomobject]@{
            Status = $selected
            Platform = $platform
            Release = $releaseTag
            Version = $releaseVersion
            Jcode = $releaseJcode
            ReleaseRejected = $releaseRejection
            Assets = $releaseAssets
            SourceFallback = $sourcePlan
            SourcePinned = $sourcePinned
            RuntimeBin = $installDir
            DesktopDirectory = $desktopDir
            RuntimeExists = $runtimeExists
            DesktopExists = $desktopExists
            LocalBuildReceiptPresent = $reuseSource
            Changes = 'After approval, recover missing official prerequisites, start or reuse the per-user Daemon, open Desktop and add bin to user PATH; no login startup.'
        } | ConvertTo-Json -Depth 5
        return
    }
}

$scratch = "$localAppData\sairn-install-$([Guid]::NewGuid().ToString('N'))"
New-PrivateDirectory $scratch
$phase = 'Windows artifact preparation and verification'
try {
    if ($BuildOnly) {
        $candidate = New-WindowsSourcePayload -Platform $TargetPlatform -Stage "$scratch\source" -SourceRoot $SourceRoot -ClangCl $ClangCl
        $phase = 'private package'
        Save-WindowsSourcePackage $candidate | ConvertTo-Json -Depth 5
        return
    }
    $candidate = if ($SourceRoot) {
        New-WindowsSourcePayload -Platform $platform -Stage "$scratch\source" -SourceRoot $SourceRoot -ClangCl $ClangCl -ReuseInstalled:$reuseSource
    } else { New-WindowsInstallPayload $releasePlan $scratch $releaseRejection -ReuseSource:$reuseSource }
    if ($reuseSource -and $candidate.Origin -ceq 'signed-release') { throw 'The verified release will not replace an existing local build.' }
    $phase = 'Git for Windows preflight'
    [void] (Restore-WindowsGit $platform)
    $phase = 'WebView2 preflight'
    Restore-WindowsWebView2 $platform
    $localSource = $candidate.Origin -ceq 'local-source'
    $reuseLocal = $localSource -and $candidate.ReuseInstalled
    if ($localSource) { $userPath = $candidate.UserPath }

    $version = $candidate.Version
    $phase = 'installation preflight'
    $currentPath = Get-UserPath
    if ($currentPath.Value -cne $userPath.Value -or $currentPath.Kind -ne $userPath.Kind) {
        throw 'The user PATH changed after preflight; it was not overwritten.'
    }
    Assert-NoCommandConflict $env:Path
    Assert-NoCommandConflict (Get-LoginPath $currentPath.Value $currentPath.Kind)
    if ($reuseLocal) { $desktopExists = $true }
    elseif ($localSource) { Assert-FreshSourceInstall }
    elseif ((Get-ExistingRuntime) -ne $runtimeExists -or
        (Get-ExistingDesktop $desktopDir $version $releasePlan.Pins.Desktop) -ne $desktopExists) {
        throw 'The Runtime or Desktop install changed after preflight; nothing was overwritten.'
    }
    [void] (Get-VerifiedDesktopProcesses $sessionId "$desktopDir\sairn-desktop.exe" $desktopExists)

    if ($runtimeExists -and !$reuseLocal) {
        foreach ($name in $binFiles) {
            Assert-Hash "$installDir\$name" (Get-FileHash -LiteralPath "$($candidate.Bin)\$name" -Algorithm SHA256).Hash
            $signer = if ($name -ceq 'jcode.exe') { $releasePlan.Pins.Jcode.SignerSha256 } else { $releasePlan.Pins.Runtime.SignerSha256 }
            Assert-Signer "$installDir\$name" $signer
        }
    } elseif (!$runtimeExists) {
        $phase = 'Runtime installation'
        if ($localSource) {
            New-WindowsSourceReceipt $candidate | ConvertTo-Json -Depth 5 |
                Set-Content -LiteralPath "$($candidate.RuntimeRoot)\local-build.json" -Encoding UTF8
        }
        [void] (Test-InstallDirectories $programs -Create)
        [IO.Directory]::Move($candidate.RuntimeRoot, $installRoot)
    }

    $phase = 'Daemon and Worker verification'
    $daemon = Get-VerifiedDaemon
    if ($null -eq $daemon) {
        if (Get-Process agent-social-runtime, agent-social-worker -ErrorAction SilentlyContinue) {
            throw 'A Runtime process is already present without a verified IPC handshake.'
        }
        $started = Start-Process -FilePath $runtimeExe -ArgumentList 'serve' -WorkingDirectory $installDir -WindowStyle Hidden -PassThru
        $deadline = [DateTime]::UtcNow.AddSeconds(30)
        do {
            Start-Sleep -Milliseconds 250
            $started.Refresh()
            if ($started.HasExited) { throw "Daemon startup exited $($started.ExitCode)." }
            $daemon = Get-VerifiedDaemon
        } while ($null -eq $daemon -and [DateTime]::UtcNow -lt $deadline)
        if ($null -eq $daemon -or $daemon.Pid -ne $started.Id) { throw 'The started Daemon did not pass IPC verification.' }
    }

    $phase = 'Desktop installation and launch'
    $desktop = if ($reuseLocal) {
        $processes = @(Get-VerifiedDesktopProcesses $sessionId "$desktopDir\sairn-desktop.exe" $true)
        Open-VerifiedDesktop "$desktopDir\sairn-desktop.exe" $processes $daemon
    } elseif ($localSource) {
        Complete-LocalDesktop $desktopDir $candidate.DesktopExe $version $candidate.DesktopSha256 $daemon
    } else {
        $installer = if (!$desktopExists) { $candidate.DesktopInstaller }
        Complete-VerifiedDesktop $desktopDir $version $releasePlan.Pins.Desktop $installer $daemon
    }
    $phase = 'user PATH verification'
    Complete-UserPath $userPath
    Assert-DaemonUnchanged $daemon

    [pscustomobject]@{
        Status = 'verified'
        Origin = $candidate.Origin
        Platform = $platform
        ReusedLocalBuild = $reuseLocal
        ReleaseTag = $candidate.ReleaseTag
        ReleaseRejected = $candidate.ReleaseRejected
        SourceCommit = $candidate.SourceCommit
        RuntimeVersion = $version
        Bin = $installDir
        Daemon = $daemon
        ManagedWorker = $true
        Jcode = $candidate.JcodeVersion
        Desktop = $desktop
        UserPathPersisted = $true
        ShellResolutionWithPersistedPath = $true
    } | ConvertTo-Json -Depth 3
} catch {
    throw "Windows setup stopped during ${phase}: $($_.Exception.Message) No existing state was removed. Setup may have installed prerequisites or left a partial new install."
} finally {
    try {
        Assert-InstallAcl $scratch -OwnerOnly
        Remove-WindowsStage $scratch
    } catch { Write-Warning "Could not remove the private staging directory: $scratch" }
}
