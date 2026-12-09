#Requires -Version 5.1
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0

function Assert-Equal($Actual, $Expected) {
    if ($Actual -cne $Expected) { throw "Expected '$Expected', got '$Actual'." }
}

function Assert-Throws([scriptblock] $Action, [string] $Expected) {
    try { . $Action | Out-Null }
    catch {
        if ($_.Exception.Message -notlike "*$Expected*") { throw }
        return
    }
    throw "Expected rejection: $Expected"
}

$root = Join-Path $PSScriptRoot '..'
$setup = Join-Path $root 'skills\sairn-init\scripts'
$scripts = @{}
foreach ($file in (Get-ChildItem $setup, $PSScriptRoot -File | Where-Object Extension -in '.ps1', '.psd1')) {
    $issues = $null
    $scripts[$file.Name] = [Management.Automation.Language.Parser]::ParseFile($file.FullName, [ref] $null, [ref] $issues)
    if ($issues) {
        $details = $issues | ForEach-Object { '{0}:{1}:{2}: {3} ({4})' -f $file.Name, $_.Extent.StartLineNumber, $_.Extent.StartColumnNumber, $_.Message, $_.ErrorId }
        throw ($details -join "`n")
    }
}
foreach ($required in 'build-windows.ps1', 'install-windows.ps1') {
    if (!$scripts.ContainsKey($required)) { throw "Required setup test input is missing: $required" }
}
$installer = $scripts['install-windows.ps1']
$wrapper = $scripts['build-windows.ps1']
$installStub = [scriptblock]::Create($installer.ParamBlock.Extent.Text + "`n`$PSCmdlet.ParameterSetName")
$route = [scriptblock]::Create($wrapper.Extent.Text.Substring(0, $wrapper.EndBlock.Statements[-1].Extent.StartOffset) + '. $installStub @options')
Assert-Equal (. $route -Platform x64) 'Build'
Assert-Equal (. $route -SourceRoot 'C:\reviewed source' -Platform arm64 -ClangCl 'C:\LLVM\bin\clang-cl.exe') 'Build'
Assert-Equal (. $route -Install -SourceRoot 'C:\reviewed source' -Platform arm64) 'LocalInstall'

$functions = @('Test-StableVersion', 'Get-PlainAttributes', 'Assert-ReleasePins', 'Get-AssetUrl', 'Assert-PublishedAsset', 'Assert-Hash', 'Get-WindowsPlatform', 'New-WindowsInstallPayload', 'Complete-UserPath')
foreach ($definition in $installer.EndBlock.Statements) {
    if ($definition -is [Management.Automation.Language.FunctionDefinitionAst] -and $definition.Name -in $functions) {
        . ([scriptblock]::Create($definition.Extent.Text))
    }
}
. (Join-Path $setup 'windows-source.ps1')
. (Join-Path $setup 'windows-desktop.ps1')

Assert-Equal (Get-WindowsPlatform 0xaa64) 'arm64'
Assert-Equal (Get-WindowsPlatform 0x8664) 'x64'
Assert-Throws { Get-WindowsPlatform 0x014c } 'native Windows'
Assert-Throws { Get-WindowsSourcePlan arm64 x64 } 'Unsupported Windows source build target'
Assert-Equal (Get-WindowsSourcePlan arm64 arm64).Vcvars 'vcvarsarm64.bat'
Assert-Equal (Get-WindowsSourcePlan x64 x64).Vcvars 'vcvars64.bat'
$cross = Get-WindowsSourcePlan x64 arm64
Assert-Equal $cross.Vcvars 'vcvarsarm64_amd64.bat'
Assert-Equal $cross.HostTarget 'aarch64-pc-windows-msvc'
Assert-Equal $cross.Target 'x86_64-pc-windows-msvc'
Assert-Equal ($cross.Prerequisites -contains 'OpenJS.NodeJS.24') $true
Assert-Throws { Get-WindowsPinnedSourceVersion ([pscustomobject]@{ SourceTag = 'source-v0.2.40'; SourceCommit = $null }) } 'No approved public Windows source pin'
Assert-Equal (Get-WindowsPinnedSourceVersion ([pscustomobject]@{ SourceTag = 'source-v0.2.40'; SourceCommit = '9' * 40 })) '0.2.40'
$environment = @{}
$tools = [pscustomobject]@{
    Clang = Join-Path $PSScriptRoot 'clang-cl.exe'
    MSVC = [pscustomobject]@{
        Native = @{ Path = 'C:\native-tools'; LIB = 'C:\arm64\lib' }
        Target = @{ LIB = 'C:\x64\lib;C:\x64\sdk' }
        Cl = 'C:\x64\cl.exe'; Link = 'C:\x64\link.exe'; Lib = 'C:\x64\lib.exe'
    }
}
Set-WindowsCompilerEnvironment $cross $tools $environment
Assert-Equal $environment.LIB 'C:\arm64\lib'
Assert-Equal $environment.CC_aarch64_pc_windows_msvc 'clang-cl'
Assert-Equal $environment.CC_x86_64_pc_windows_msvc 'C:\x64\cl.exe'
Assert-Equal $environment.AWS_LC_SYS_TARGET_CC 'C:\x64\cl.exe'
Assert-Equal $environment.CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER 'C:\x64\link.exe'
Assert-Equal $environment.CARGO_ENCODED_RUSTFLAGS ('-Clink-arg=/LIBPATH:C:\x64\lib' + [char] 31 + '-Clink-arg=/LIBPATH:C:\x64\sdk')

foreach ($platform in 'arm64', 'x64') {
    $actual = Import-PowerShellDataFile -LiteralPath (Join-Path $setup "windows-$platform-release.psd1")
    if ($actual.Status -ceq 'unavailable') { Assert-Throws { Assert-ReleasePins $actual } $actual.Reason }
    else { Assert-ReleasePins $actual }
}
$sha = 'a' * 64
$pins = @{
    Status = 'ready'; Version = '0.2.40'
    Runtime = @{ Name = 'runtime.zip'; Sha256 = $sha; SignerSha256 = $sha }
    Jcode = @{ Name = 'jcode.exe'; VersionOutput = 'jcode v1.4.0-sairn.1'; Sha256 = $sha; SignerSha256 = $sha }
    Desktop = @{ Name = 'desktop.exe'; Sha256 = $sha; SignerSha256 = $sha; UninstallKey = 'SAIRN'
        AppSha256 = $sha; AppSignerSha256 = $sha; UninstallerSha256 = $sha; UninstallerSignerSha256 = $sha; NoticeSha256 = $sha }
}
Assert-ReleasePins $pins
$pins.Desktop.Remove('NoticeSha256')
Assert-Throws { Assert-ReleasePins $pins } 'NoticeSha256'
$pins.Desktop.NoticeSha256 = 'g' * 64
Assert-Throws { Assert-ReleasePins $pins } 'NoticeSha256'
$pins.Desktop.NoticeSha256 = $sha
$tag = "runtime-v$($pins.Version)"
$metadata = [pscustomobject]@{ tag_name = $tag; draft = $false; prerelease = $false; published_at = '2026-12-08T00:00:00Z'; assets = @([pscustomobject]@{
        name = 'runtime.zip'; state = 'uploaded'; digest = "sha256:$sha"; browser_download_url = Get-AssetUrl $tag 'runtime.zip'
    }) }
Assert-PublishedAsset $metadata $tag 'runtime.zip' $sha
Assert-Throws { Assert-PublishedAsset $metadata $tag 'runtime.zip' ('b' * 64) } 'No matching public release asset'
$metadata.prerelease = $true
Assert-Throws { Assert-PublishedAsset $metadata $tag 'runtime.zip' $sha } 'Not a published production SAIRN release'
$pins.Desktop.AppSignerSha256 = ''
Assert-Throws { Assert-ReleasePins $pins } 'AppSignerSha256'

$scenario = 'valid'
$WarningPreference = 'SilentlyContinue'
function New-WindowsReleasePayload($Plan, $Stage) {
    if ($scenario -in 'bad-digest', 'existing') { throw 'Signed payload failed its digest.' }
    [pscustomobject]@{ Origin = 'signed-release'; Bin = 'bin'; Version = '0.2.40'; JcodeVersion = 'jcode v1.4.0-sairn.1' }
}
function Confirm-WindowsReleaseAttachments($Plan, $Payload) { if ($scenario -ceq 'attachment') { throw 'Policy blocked attachment.' } }
function Assert-RuntimeVersions($Bin, $Version, $JcodeVersion) {
    if ($scenario -ceq 'blocked-start') { throw [ComponentModel.Win32Exception]::new(1260) }
}
function Assert-FreshSourceInstall { if ($scenario -ceq 'existing') { throw 'Won''t replace existing Runtime.' } }
function New-WindowsSourcePayload($Platform, $Stage, [switch] $ReuseInstalled) {
    [pscustomobject]@{ Origin = 'local-source'; Version = '0.2.40'; ReleaseRejected = $null; ReuseInstalled = [bool] $ReuseInstalled }
}
$platform = 'arm64'
Assert-Equal (New-WindowsInstallPayload $pins 'C:\stage' $null).Origin 'signed-release'
$scenario = 'bad-digest'
$fallback = New-WindowsInstallPayload $pins 'C:\stage' $null -ReuseSource
Assert-Equal $fallback.Origin 'local-source'
Assert-Equal $fallback.ReuseInstalled $true
Assert-Equal $fallback.ReleaseRejected 'Signed payload failed its digest.'
Assert-Equal (New-WindowsInstallPayload $null 'C:\stage' 'No approved release.').Origin 'local-source'
$scenario = 'attachment'
Assert-Throws { New-WindowsInstallPayload $pins 'C:\stage' $null } 'Policy blocked attachment'
$scenario = 'blocked-start'
try { New-WindowsInstallPayload $pins 'C:\stage' $null; throw 'Expected Win32 execution denial.' }
catch { if ($_.Exception.GetBaseException() -isnot [ComponentModel.Win32Exception]) { throw } }
$scenario = 'existing'
Assert-Throws { New-WindowsInstallPayload $pins 'C:\stage' $null } 'Won''t replace existing Runtime'

& {
    $body = $installer.EndBlock.Statements[-1].Body.Extent.Text
    $end = $body.IndexOf('    if ($reuseLocal) { $desktopExists = $true }')
    Assert-Equal ($end -gt 0) $true
    $fullPreflight = [scriptblock]::Create($body.Substring(1, $end - 1))
    $localAppData = $env:LOCALAPPDATA
    $machineGit = "$([Environment]::GetFolderPath('ProgramFiles'))\Git\bin\git.exe"
    $userGit = "$localAppData\Programs\Git\bin\git.exe"
    $winget = 'C:\mock-app-installer\winget.exe'
    $gitState = @{ Available = $false; Recover = $true; UnsafeMachine = $false; Installs = 0; Probes = 0; WebView = 0 }
    $registry = @{ Value = 'C:\existing'; Kind = 'String'; Checked = $null }
    function Get-UserPath { [pscustomobject]@{ Value = $registry.Value; Kind = $registry.Kind } }
    function Get-LoginPath($Value, $Kind) { "${Kind}:$Value" }
    function Assert-NoCommandConflict($Path) { $registry.Checked = $Path }
    function Get-LocalPath($Path) {
        Assert-Equal ($Path -in $machineGit, $userGit) $true
        $Path
    }
    function Test-InstallDirectories($Path) { $true }
    function Get-PlainAttributes($Path) {
        if (($Path -ieq $machineGit -and $gitState.UnsafeMachine) -or ($Path -ieq $userGit -and $gitState.Available)) {
            [IO.FileAttributes]::Archive
        }
    }
    function Assert-InstallAcl($Path, [switch] $TrustedWrites) { Assert-Equal $TrustedWrites.IsPresent $true }
    function Get-Item($LiteralPath, [switch] $Force) { @{ LinkType = $null; VersionInfo = @{ FileDescription = 'Git for Windows' } } }
    function Get-AuthenticodeSignature($LiteralPath) {
        @{ Status = if ($LiteralPath -ieq $machineGit) { 'NotSigned' } else { 'Valid' }; SignatureType = 'Authenticode' }
    }
    function Get-AppxPackage($Name) {
        Assert-Equal $Name 'Microsoft.DesktopAppInstaller'
        @{ PackageFamilyName = 'Microsoft.DesktopAppInstaller_8wekyb3d8bbwe'; SignatureKind = 'Store'; InstallLocation = 'C:\mock-app-installer' }
    }
    function Read-Command($FilePath, $Arguments, $WorkingDirectory, $ChildEnvironment, $TimeoutMs) {
        if ($FilePath -ceq $winget) {
            Assert-Equal ($Arguments -clike 'install --id "Git.Git" --exact --source winget *') $true
            Assert-Equal ($Arguments -clike '*--architecture "arm64" --scope user --custom "/o:PathOption=BashOnly"') $true
            $gitState.Installs++
            $gitState.Available = $gitState.Recover
            if ($gitState.Available) { $registry.Kind = 'ExpandString' }
            return @{ ExitCode = 0 }
        }
        Assert-Equal $FilePath $userGit
        Assert-Equal $Arguments '--version'
        Assert-Equal $WorkingDirectory ([Environment]::SystemDirectory)
        Assert-Equal $ChildEnvironment.PATH $WorkingDirectory
        $gitState.Probes++
        @{ ExitCode = 0; Out = 'git version 2.56.1.windows.2' }
    }
    function Restore-WindowsWebView2($Platform) {
        $gitState.WebView++
        if ($gitState.WebView -eq 2) { $registry.Value += ';C:\after-recovery' }
    }

    $BuildOnly = $false
    $SourceRoot = $null
    $scratch = 'C:\stage'
    $releasePlan = $pins
    $releaseRejection = $null
    $reuseSource = $false
    $scenario = 'valid'
    $userPath = Get-UserPath
    . $fullPreflight
    Assert-Equal $candidate.Origin 'signed-release'
    Assert-Equal $userPath.Kind 'ExpandString'
    Assert-Equal $userPath.Value 'C:\existing'
    Assert-Equal $registry.Checked 'ExpandString:C:\existing'
    Assert-Equal $gitState.Installs 1
    Assert-Equal $gitState.Probes 1
    Assert-Equal $gitState.WebView 1

    $reuseSource = $true
    $scenario = 'bad-digest'
    . $fullPreflight
    Assert-Equal $candidate.ReuseInstalled $true
    Assert-Equal $userPath.Kind 'ExpandString'
    Assert-Equal $userPath.Value 'C:\existing;C:\after-recovery'
    Assert-Equal $registry.Checked 'ExpandString:C:\existing;C:\after-recovery'
    Assert-Equal $gitState.Installs 1
    Assert-Equal $gitState.Probes 2
    Assert-Equal $gitState.WebView 2

    $registry.Value += ';C:\added-by-another-process'
    Assert-Throws { Complete-UserPath $userPath } 'The user PATH changed during setup'

    $gitState.Recover = $gitState.Available = $false
    Assert-Throws { . $fullPreflight } 'after WinGet recovery'
    Assert-Equal $gitState.Installs 2
    Assert-Equal $gitState.Probes 2
    Assert-Equal $gitState.WebView 2

    $gitState.Available = $gitState.UnsafeMachine = $true
    Assert-Throws { Restore-WindowsGit arm64 } 'validly signed Git for Windows'
    Assert-Equal $gitState.Installs 2
    Assert-Equal $gitState.Probes 2
}

$temp = Join-Path ([IO.Path]::GetTempPath()) ('sairn-setup-tests-' + [Guid]::NewGuid().ToString('N'))
[void] [IO.Directory]::CreateDirectory($temp)
try {
    $profileDir = [Environment]::GetFolderPath('UserProfile')
    function New-PrivateDirectory([string] $Path) { [void] [IO.Directory]::CreateDirectory($Path) }
    $buildEnvironment = New-WindowsBuildEnvironment $temp
    Assert-Equal ($buildEnvironment.NPM_CONFIG_USERCONFIG -ine $buildEnvironment.NPM_CONFIG_GLOBALCONFIG) $true
    foreach ($name in 'NPM_CONFIG_USERCONFIG', 'NPM_CONFIG_GLOBALCONFIG') {
        Assert-Equal ([IO.File]::ReadAllText($buildEnvironment[$name])) ''
    }
    $stage = Join-Path $temp 'stage[1]'
    [void] [IO.Directory]::CreateDirectory("$stage\nested")
    $nestedFile = "$stage\nested\build.log"
    [IO.File]::WriteAllText($nestedFile, 'test')
    [IO.File]::SetAttributes($nestedFile, 'ReadOnly, Hidden')
    Remove-WindowsStage $stage
    Assert-Equal ([IO.Directory]::Exists($stage)) $false

    Set-Content -LiteralPath (Join-Path $temp 'input') -Value 'first snapshot' -Encoding UTF8
    $fingerprint = Get-WindowsSourceFingerprint $temp
    Assert-Equal (Get-WindowsSourceFingerprint $temp) $fingerprint
    Set-Content -LiteralPath (Join-Path $temp 'input') -Value 'changed snapshot' -Encoding UTF8
    Assert-Equal ((Get-WindowsSourceFingerprint $temp) -cne $fingerprint) $true

    $installRoot = $temp
    $installDir = Join-Path $temp 'bin'
    $desktopDir = Join-Path $temp 'desktop'
    $binFiles = @('sairn.exe')
    $localPlan = Get-WindowsSourcePlan arm64 arm64
    $receipt = @{
        Schema = 1; Origin = 'local-source'; Platform = 'arm64'; Target = $localPlan.Target; Version = '0.2.40'; RuntimeProbed = $true
        SourceKind = 'trusted-local-checkout'; SourceCommit = $null; SourceFingerprint = $fingerprint
        JcodeCommit = $localPlan.JcodeCommit; JcodeVersion = 'jcode v1.4.0-sairn.1'
    }
    $receipt | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $temp 'local-build.json') -Encoding UTF8
    function Assert-InstallAcl($Path, [switch] $TrustedWrites) {}
    function Assert-WindowsSourceReceiptFiles($Receipt) {
        if ($scenario -ceq 'tampered') { throw 'The installed file hash does not match.' }
    }
    function Assert-NativeExecutable($Path) {}
    function Assert-DesktopProductVersion($Path, $Version) {}
    $scenario = 'valid'
    Assert-Equal (Get-ReusableWindowsSource $localPlan '0.2.40' 'trusted-local-checkout' $null $fingerprint).ReuseInstalled $true
    Assert-Throws { Get-ReusableWindowsSource $localPlan '0.2.40' 'trusted-local-checkout' $null ('2' * 64) } 'does not match the selected source'
    $scenario = 'tampered'
    Assert-Throws { Get-ReusableWindowsSource $localPlan '0.2.40' 'trusted-local-checkout' $null $fingerprint } 'file hash does not match'

    function Test-InstallDirectories($Path) { [IO.Directory]::Exists($Path) }
    $licenses = Join-Path $desktopDir 'licenses'
    $notice = Join-Path $licenses 'OFL-KaTeX.txt'
    [void] [IO.Directory]::CreateDirectory($licenses)
    [IO.File]::WriteAllText($notice, 'pinned notice')
    $noticeSha256 = (Get-FileHash -LiteralPath $notice -Algorithm SHA256).Hash
    Assert-DesktopNotice $desktopDir $noticeSha256
    [IO.File]::WriteAllText($notice, 'changed notice')
    Assert-Throws { Assert-DesktopNotice $desktopDir $noticeSha256 } 'SHA-256 mismatch: OFL-KaTeX.txt'
    [IO.File]::Delete($notice)
    Assert-Throws { Assert-DesktopNotice $desktopDir $noticeSha256 } 'missing its license notice'
} finally {
    Remove-WindowsStage $temp
}

Write-Output 'Windows setup tests passed.'
