function Get-WindowsSourcePlan([ValidateSet('arm64', 'x64')][string] $Platform, [ValidateSet('arm64', 'x64')][string] $HostPlatform) {
    $cross = $Platform -cne $HostPlatform
    if ($cross -and !($HostPlatform -ceq 'arm64' -and $Platform -ceq 'x64')) { throw 'Unsupported Windows source build target.' }
    $target = if ($Platform -eq 'arm64') { 'aarch64-pc-windows-msvc' } else { 'x86_64-pc-windows-msvc' }
    $hostTarget = if ($HostPlatform -eq 'arm64') { 'aarch64-pc-windows-msvc' } else { 'x86_64-pc-windows-msvc' }
    $hostVcvars = if ($HostPlatform -eq 'arm64') { 'vcvarsarm64.bat' } else { 'vcvars64.bat' }
    $machine = if ($Platform -eq 'arm64') { 0xaa64 } else { 0x8664 }
    $vcvars = if ($cross) { 'vcvarsarm64_amd64.bat' } else { $hostVcvars }
    $components = @()
    if ($HostPlatform -eq 'arm64') { $components += 'Microsoft.VisualStudio.Component.VC.Tools.ARM64' }
    if ($Platform -eq 'x64') { $components += 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64' }
    $prerequisites = @('Git.Git', 'Rustlang.Rustup', 'OpenJS.NodeJS.24', 'Microsoft.VisualStudio.BuildTools', 'Microsoft.EdgeWebView2Runtime')
    if ($HostPlatform -eq 'arm64') { $prerequisites += 'LLVM.LLVM' }
    [pscustomobject]@{
        Origin = 'local-source'; Platform = $Platform; HostPlatform = $HostPlatform; Cross = $cross
        Target = $target; HostTarget = $hostTarget; Machine = $machine
        HostVcvars = $hostVcvars; Vcvars = $vcvars; MsvcComponents = $components
        Repository = 'https://github.com/agentofreef/sairn-skill.git'; Rust = '1.100.1'
        SourceTag = 'source-v0.2.63'; SourceCommit = 'e15abc30ebde7127e8dd6cc41a010d15da5835a2'
        Prerequisites = $prerequisites
    }
}

function Get-WindowsPinnedSourceVersion($Plan) {
    if ($Plan.SourceTag -cnotmatch '\Asource-v(.+)\z' -or !(Test-StableVersion $Matches[1]) -or
        $Plan.SourceCommit -isnot [string] -or $Plan.SourceCommit -cnotmatch '\A[0-9a-f]{40}\z') {
        throw 'No approved public Windows source pin. Supply -SourceRoot with a trusted local Kit checkout.'
    }
    $Plan.SourceTag.Substring(8)
}

function Invoke-WindowsBuildCommand([string] $Exe, [string[]] $Arguments, [string] $Directory, [hashtable] $Environment, [int] $TimeoutMs = 3600000) {
    $command = ($Arguments | ForEach-Object {
        if ($_ -match '["\r\n]|\\$') { throw 'Invalid native build command argument.' }
        '"{0}"' -f $_
    }) -join ' '
    $result = Read-Command $Exe $command -WorkingDirectory $Directory -ChildEnvironment $Environment -TimeoutMs $TimeoutMs
    if ($result.ExitCode -ne 0) {
        $detail = ((($result.Out + "`n" + $result.Error).Trim() -split '\r?\n') | Select-Object -Last 14) -join "`n"
        throw "$([IO.Path]::GetFileName($Exe)) exited $($result.ExitCode). $detail"
    }
    $result.Out
}

function Get-WindowsPinnedCheckout([string] $Git, [string[]] $Flags, [string] $Repository, [string] $Tag, [string] $Commit,
                                    [string] $Destination, [string] $Work, [hashtable] $Environment) {
    [void] (Invoke-WindowsBuildCommand $Git ($Flags + @('init', '--quiet', '--template=', '--', $Destination)) $Work $Environment)
    [void] (Invoke-WindowsBuildCommand $Git ($Flags + @('-C', $Destination, 'fetch', '--depth=1', '--no-tags', '--no-recurse-submodules', '--', $Repository, "refs/tags/$Tag")) $Work $Environment)
    $actual = Invoke-WindowsBuildCommand $Git ($Flags + @('-C', $Destination, 'rev-parse', '--verify', 'FETCH_HEAD^{commit}')) $Work $Environment
    if ($actual -cne $Commit) { throw "The official tag $Tag does not match its approved source commit." }
    [void] (Invoke-WindowsBuildCommand $Git ($Flags + @('-C', $Destination, 'checkout', '--detach', '--no-recurse-submodules', $Commit)) $Work $Environment)
}

function New-WindowsBuildEnvironment([string] $Work) {
    New-PrivateDirectory "$Work\temp"
    New-PrivateDirectory "$Work\cargo"
    [IO.File]::WriteAllText("$Work\empty.config", '')
    [IO.File]::WriteAllText("$Work\user.npmrc", '')
    [IO.File]::WriteAllText("$Work\global.npmrc", '')
    $system = [Environment]::SystemDirectory
    $environment = @{
        Path = "$system;$([Environment]::GetFolderPath('Windows'))"
        ComSpec = "$system\cmd.exe"
        PATHEXT = '.COM;.EXE;.BAT;.CMD'
        TEMP = "$Work\temp"; TMP = "$Work\temp"
        CARGO_HOME = "$Work\cargo"; CARGO_TARGET_DIR = "$Work\target"; RUSTUP_HOME = "$profileDir\.rustup"
        GIT_CONFIG_NOSYSTEM = '1'; GIT_CONFIG_GLOBAL = "$Work\empty.config"; GIT_TERMINAL_PROMPT = '0'; GCM_INTERACTIVE = 'Never'
        NPM_CONFIG_USERCONFIG = "$Work\user.npmrc"; NPM_CONFIG_GLOBALCONFIG = "$Work\global.npmrc"
        NPM_CONFIG_CACHE = "$Work\npm-cache"; NPM_CONFIG_REGISTRY = 'https://registry.npmjs.org/'
    }
    foreach ($name in 'SystemRoot', 'SystemDrive', 'ProgramData', 'ProgramFiles', 'ProgramFiles(x86)', 'ProgramW6432',
        'CommonProgramFiles', 'CommonProgramFiles(x86)', 'CommonProgramW6432', 'APPDATA', 'LOCALAPPDATA', 'USERPROFILE',
        'HOMEDRIVE', 'HOMEPATH', 'USERNAME', 'USERDOMAIN', 'OS', 'PROCESSOR_ARCHITECTURE', 'NUMBER_OF_PROCESSORS') {
        $value = [Environment]::GetEnvironmentVariable($name)
        if ($value) { $environment[$name] = $value }
    }
    $environment
}

function Get-WindowsTool([string[]] $Candidates, [switch] $Native) {
    foreach ($candidate in $Candidates) {
        $path = Get-LocalPath $candidate
        if ($path.Contains(';')) { throw "Unsafe tool path: $path" }
        if (!(Test-InstallDirectories ([IO.Path]::GetDirectoryName($path)))) { continue }
        $attributes = Get-PlainAttributes $path
        if ($null -eq $attributes -or ($attributes -band [IO.FileAttributes]::Directory)) { continue }
        Assert-InstallAcl $path -TrustedWrites
        if ($Native -and (Get-PEMachine $path) -ne $nativeMachine) { continue }
        return $path
    }
}

function Install-WindowsPrerequisite(
    [ValidateSet('Git.Git', 'Rustlang.Rustup', 'OpenJS.NodeJS.24', 'Microsoft.VisualStudio.BuildTools', 'Microsoft.EdgeWebView2Runtime', 'LLVM.LLVM')][string] $Id,
    [string] $Platform, [string] $Overrides
) {
    Write-Host "Recovering $Id using official WinGet metadata. Windows may ask for administrator approval."
    $package = @(Get-AppxPackage -Name Microsoft.DesktopAppInstaller | Where-Object {
        $_.PackageFamilyName -ceq 'Microsoft.DesktopAppInstaller_8wekyb3d8bbwe' -and $_.SignatureKind -in 'Store', 'System' -and $_.InstallLocation
    })
    if ($package.Count -ne 1) { throw "Install $Id through your organization or enable Microsoft's official App Installer (WinGet) and retry." }
    $winget = Join-Path $package[0].InstallLocation 'winget.exe'
    $arguments = 'install --id "{0}" --exact --source winget --accept-package-agreements --accept-source-agreements --disable-interactivity' -f $Id
    if ($Platform) { $arguments += ' --architecture "{0}"' -f $Platform }
    if ($Id -ceq 'Git.Git') { $arguments += ' --scope user --custom "/o:PathOption=BashOnly"' }
    if ($Id -ceq 'Microsoft.EdgeWebView2Runtime') { $arguments += ' --scope user' }
    if ($Id -ceq 'OpenJS.NodeJS.24') { $arguments += ' --scope machine' }
    if ($Overrides) { $arguments += ' --override "{0}"' -f $Overrides }
    $result = Read-Command $winget $arguments -WorkingDirectory $localAppData -TimeoutMs 3600000
    if ($result.ExitCode -ne 0) { throw "WinGet could not install $Id (exit $($result.ExitCode)). $($result.Out) $($result.Error)" }
}

function Get-WindowsWorkerGit {
    $programFiles = [Environment]::GetFolderPath('ProgramFiles')
    foreach ($name in 'ProgramW6432', 'ProgramFiles', 'LOCALAPPDATA') {
        $root = [Environment]::GetEnvironmentVariable($name)
        if (!$root) { continue }
        $perUser = $name -ceq 'LOCALAPPDATA'
        $expected = if ($perUser) { $localAppData } else { $programFiles }
        if ($root -ine $expected) { throw "Unexpected $name for the managed Worker Git lookup." }
        $gitRoot = if ($perUser) { "$root\Programs\Git" } else { "$root\Git" }
        $path = Get-LocalPath "$gitRoot\bin\git.exe"
        if ($path.Contains(';')) { throw "Unsafe Git path: $path" }
        $bin = [IO.Path]::GetDirectoryName($path)
        if (!(Test-InstallDirectories $bin)) { continue }
        $attributes = Get-PlainAttributes $path
        if ($null -eq $attributes) { continue }
        if ($attributes -band [IO.FileAttributes]::Directory) { throw "Expected a Git executable: $path" }
        foreach ($entry in $gitRoot, $bin, $path) { Assert-InstallAcl $entry -TrustedWrites }
        $file = Get-Item -LiteralPath $path -Force
        $signature = Get-AuthenticodeSignature -LiteralPath $path
        if ($file.LinkType -or $file.VersionInfo.FileDescription -cne 'Git for Windows' -or
            $signature.Status -ne 'Valid' -or $signature.SignatureType -ne 'Authenticode') {
            throw "Expected a regular, validly signed Git for Windows executable: $path"
        }
        $system = [Environment]::SystemDirectory
        $windows = [IO.Path]::GetDirectoryName($system)
        $probe = Read-Command $path '--version' -WorkingDirectory $system -ChildEnvironment @{
            PATH = $system; SystemRoot = $windows; WINDIR = $windows; NoDefaultCurrentDirectoryInExePath = '1'
        }
        if ($probe.ExitCode -ne 0 -or $probe.Out -cnotmatch '\Agit version [0-9]+\.[0-9]+\.[0-9]+\.windows\.[0-9]+\z') {
            throw "The managed Worker could not verify Git for Windows at $path. Repair the official installation and retry."
        }
        return $path
    }
}

function Restore-WindowsGit([string] $Platform) {
    $git = Get-WindowsWorkerGit
    if ($git) { return $git }
    Install-WindowsPrerequisite 'Git.Git' $Platform
    $git = Get-WindowsWorkerGit
    if (!$git) { throw 'Git for Windows was not found in a standard Git\bin\git.exe install path after WinGet recovery.' }
    $git
}

function Get-WindowsNode([string[]] $Candidates) {
    $node = Get-WindowsTool $Candidates -Native
    if (!$node) { return }
    $root = [IO.Path]::GetDirectoryName($node)
    $npm = "$root\node_modules\npm\bin"
    if (!(Test-InstallDirectories $npm) -or $null -eq (Get-PlainAttributes "$npm\npm-cli.js") -or
        $null -eq (Get-PlainAttributes "$root\npm.cmd")) { return }
    Assert-InstallAcl "$npm\npm-cli.js"
    Assert-InstallAcl "$root\npm.cmd"
    $result = Read-Command $node '--version'
    if ($result.ExitCode -eq 0 -and $result.Out -match '\Av([0-9]+)\.[0-9]+\.[0-9]+\z' -and [int] $Matches[1] -ge 24) { $node }
}

function Read-WindowsVcvars([string] $Root, [string] $Entry, [string] $Work, [hashtable] $Environment) {
    $vcvars = Get-WindowsTool @("$Root\VC\Auxiliary\Build\$Entry")
    if (!$vcvars -or $vcvars.Contains('%')) { return }
    $child = $Environment.Clone()
    $child.SAIRN_VCVARS = $vcvars
    $setup = Read-Command $Environment.ComSpec '/d /u /v:off /s /c "call "%SAIRN_VCVARS%" >nul && set"' `
        -WorkingDirectory $Work -ChildEnvironment $child -OutputEncoding ([Text.Encoding]::Unicode) -TimeoutMs 120000
    if ($setup.ExitCode -ne 0) { return }
    $values = @{}
    foreach ($line in $setup.Out -split '\r?\n') {
        if ($line -match '\A([^=]+)=(.*)\z') { $values[$Matches[1]] = $Matches[2] }
    }
    if ($values.VCToolsInstallDir -and $values.WindowsSdkDir -and $values.WindowsSDKVersion -and
        $values.LIB -and $values.INCLUDE -and $values.Path) { $values }
}

function Get-WindowsMSVC($Plan, [string] $Work, [hashtable] $Environment) {
    $vswhere = Get-WindowsTool @("$([Environment]::GetFolderPath('ProgramFilesX86'))\Microsoft Visual Studio\Installer\vswhere.exe")
    if (!$vswhere) { return }
    $installed = Read-Command $vswhere ('-latest -products * -requires {0} -utf8 -property installationPath' -f ($Plan.MsvcComponents -join ' ')) `
        -WorkingDirectory $Work -ChildEnvironment $Environment -OutputEncoding ([Text.Encoding]::UTF8)
    if ($installed.ExitCode -ne 0 -or !$installed.Out) { return }
    $root = Get-LocalPath $installed.Out
    $native = Read-WindowsVcvars $root $Plan.HostVcvars $Work $Environment
    if (!$native) { return }
    $target = if ($Plan.Cross) { Read-WindowsVcvars $root $Plan.Vcvars $Work $Environment } else { $native }
    if (!$target) { return }
    foreach ($arch in @($Plan.HostPlatform, $Plan.Platform) | Select-Object -Unique) {
        $selected = if ($arch -ceq $Plan.HostPlatform) { $native } else { $target }
        $sdk = Join-Path $selected.WindowsSdkDir ('Lib\' + $selected.WindowsSDKVersion.TrimEnd('\'))
        foreach ($lib in "um\$arch\kernel32.lib", "ucrt\$arch\ucrt.lib") {
            if (!(Get-WindowsTool @("$sdk\$lib"))) { return }
        }
    }
    $nativeBin = "$($native.VCToolsInstallDir.TrimEnd('\'))\bin\Host$($Plan.HostPlatform)\$($Plan.HostPlatform)"
    $targetBin = "$($target.VCToolsInstallDir.TrimEnd('\'))\bin\Host$($Plan.HostPlatform)\$($Plan.Platform)"
    $link = Get-WindowsTool @("$targetBin\link.exe") -Native
    $cl = Get-WindowsTool @("$targetBin\cl.exe") -Native
    $lib = Get-WindowsTool @("$targetBin\lib.exe") -Native
    if (!$link -or !$cl -or !$lib -or !(Get-WindowsTool @("$nativeBin\link.exe") -Native)) { return }
    [pscustomobject]@{ Root = $root; Native = $native; Target = $target; Link = $link; Cl = $cl; Lib = $lib }
}

function Test-WindowsWebView2 {
    foreach ($hive in 'CurrentUser', 'LocalMachine') {
        $registry = [Microsoft.Win32.RegistryKey]::OpenBaseKey($hive, 'Registry32')
        try {
            $client = $registry.OpenSubKey('Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}')
            if ($null -ne $client) {
                try {
                    $version = [version] '0.0'
                    if ([version]::TryParse($client.GetValue('pv'), [ref] $version) -and $version.Major -gt 0) { return $true }
                } finally { $client.Dispose() }
            }
        } finally { $registry.Dispose() }
    }
    $false
}

function Restore-WindowsWebView2([string] $Platform) {
    if (Test-WindowsWebView2) { return }
    Install-WindowsPrerequisite 'Microsoft.EdgeWebView2Runtime' $Platform
    if (!(Test-WindowsWebView2)) { throw 'The official WebView2 Runtime is not registered after installation.' }
}

function Get-WindowsCompilerTools($Plan, [string] $Work, [hashtable] $Environment, [string] $ClangCl) {
    $programFiles = [Environment]::GetFolderPath('ProgramFiles')
    $nodeCandidates = @("$programFiles\nodejs\node.exe", "$localAppData\Programs\nodejs\node.exe")
    $rustCandidates = @("$profileDir\.cargo\bin\rustup.exe")
    $node = Get-WindowsNode $nodeCandidates
    if (!$node) {
        Install-WindowsPrerequisite 'OpenJS.NodeJS.24' $Plan.HostPlatform
        $node = Get-WindowsNode $nodeCandidates
        if (!$node) { throw 'A native Node.js 24 or newer with npm is required in a standard install path.' }
    }
    $rustup = Get-WindowsTool $rustCandidates -Native
    if (!$rustup) {
        Install-WindowsPrerequisite 'Rustlang.Rustup' $Plan.HostPlatform
        $rustup = Get-WindowsTool $rustCandidates -Native
        if (!$rustup) { throw 'Native Rustup was not found in the standard per-user .cargo\bin directory.' }
    }
    $msvc = Get-WindowsMSVC $Plan $Work $Environment
    if (!$msvc) {
        $components = $Plan.MsvcComponents -join ' --add '
        Install-WindowsPrerequisite 'Microsoft.VisualStudio.BuildTools' -Overrides "--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --add $components --add Microsoft.VisualStudio.Component.Windows11SDK.26100"
        $msvc = Get-WindowsMSVC $Plan $Work $Environment
        if (!$msvc) { throw "Use Visual Studio Installer to add $($Plan.MsvcComponents -join ', ') and a Windows 11 SDK, then retry." }
    }
    $clang = $null
    if ($Plan.HostPlatform -ceq 'arm64') {
        if ($ClangCl) {
            if ([IO.Path]::GetFileName($ClangCl) -ine 'clang-cl.exe') { throw '-ClangCl must point to the reviewed clang-cl.exe.' }
            $clang = Get-WindowsTool @($ClangCl) -Native
            if (!$clang) { throw '-ClangCl must be a native ARM64 clang-cl.exe in a trusted directory.' }
        } else {
            $clangPaths = @("$programFiles\LLVM\bin\clang-cl.exe", "$($msvc.Root)\VC\Tools\Llvm\ARM64\bin\clang-cl.exe",
                "$($msvc.Root)\VC\Tools\Llvm\bin\clang-cl.exe")
            $clang = Get-WindowsTool $clangPaths -Native
            if (!$clang) {
                Install-WindowsPrerequisite 'LLVM.LLVM' 'arm64'
                $clang = Get-WindowsTool $clangPaths -Native
                if (!$clang) { throw 'A native ARM64 clang-cl.exe is required. Install LLVM or supply its reviewed path with -ClangCl.' }
            }
        }
    }
    [pscustomobject]@{ Node = $node; Rustup = $rustup; MSVC = $msvc; Clang = $clang }
}

function Set-WindowsCompilerEnvironment($Plan, $Tools, [hashtable] $Environment) {
    foreach ($key in 'Path', 'INCLUDE', 'LIB', 'LIBPATH', 'VCINSTALLDIR', 'VSINSTALLDIR', 'VCToolsInstallDir', 'VCToolsVersion',
        'WindowsSdkDir', 'WindowsSDKVersion', 'WindowsSdkBinPath', 'WindowsSdkVerBinPath', 'UniversalCRTSdkDir', 'UCRTVersion',
        'VSCMD_ARG_HOST_ARCH', 'VSCMD_ARG_TGT_ARCH') {
        if ($Tools.MSVC.Native[$key]) { $Environment[$key] = $Tools.MSVC.Native[$key] }
    }
    if ($Tools.Clang) {
        $Environment.Path = "$([IO.Path]::GetDirectoryName($Tools.Clang));$($Environment.Path)"
        $Environment.CC_aarch64_pc_windows_msvc = 'clang-cl'
        $Environment.AWS_LC_SYS_HOST_CC = 'clang-cl'
    }
    if ($Plan.Platform -ceq 'x64') { $Environment.AWS_LC_SYS_PREBUILT_NASM = '1' }
    if ($Plan.Cross) {
        $Environment.CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = $Tools.MSVC.Link
        $Environment.CARGO_ENCODED_RUSTFLAGS = ($Tools.MSVC.Target.LIB -split ';' | Where-Object { $_ } | ForEach-Object {
            "-Clink-arg=/LIBPATH:$_"
        }) -join [char] 31
        $Environment.CC_x86_64_pc_windows_msvc = $Tools.MSVC.Cl
        $Environment.CXX_x86_64_pc_windows_msvc = $Tools.MSVC.Cl
        $Environment.AR_x86_64_pc_windows_msvc = $Tools.MSVC.Lib
        $Environment.AWS_LC_SYS_TARGET_CC = $Tools.MSVC.Cl
    }
}

function Copy-WindowsBuildSource([string] $Source, [string] $Destination) {
    $attributes = Get-PlainAttributes $Source
    if ($null -eq $attributes) { throw "Missing source input: $Source" }
    Assert-InstallAcl $Source -TrustedWrites
    if ($attributes -band [IO.FileAttributes]::Directory) {
        [void] [IO.Directory]::CreateDirectory($Destination)
        foreach ($entry in [IO.Directory]::EnumerateFileSystemEntries($Source)) {
            $name = [IO.Path]::GetFileName($entry)
            if ($name -in '.git', 'target', 'node_modules', 'dist') { continue }
            Copy-WindowsBuildSource $entry "$Destination\$name"
        }
    } else { [IO.File]::Copy($Source, $Destination) }
}

function Get-WindowsSourceFingerprint([string] $Kit) {
    [string[]] $inputs = @(Get-ChildItem -LiteralPath $Kit -File -Recurse -Force | ForEach-Object { $_.FullName })
    [Array]::Sort($inputs, [StringComparer]::Ordinal)
    $contents = foreach ($path in $inputs) {
        '{0} {1}' -f (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash, $path.Substring($Kit.Length + 1)
    }
    $sha = [Security.Cryptography.SHA256]::Create()
    try { [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes(($contents -join "`n")))).Replace('-', '').ToLowerInvariant() }
    finally { $sha.Dispose() }
}

function Assert-WindowsSourceJcodeFile([string] $Path, [string] $Sha256) {
    Assert-Hash $Path $Sha256
    $zone = Get-Content -LiteralPath $Path -Stream Zone.Identifier -Raw -ErrorAction SilentlyContinue
    if ($zone -isnot [string] -or $zone -notmatch '(?m)^[ \t]*ZoneId[ \t]*=[ \t]*[34][ \t]*\r?$') {
        throw 'The staged Jcode lost its Internet download zone.'
    }
}

function New-WindowsSourceReceipt($Candidate) {
    $jcode = Get-WindowsJcodePin $Candidate.Platform (Join-Path $PSScriptRoot 'jcode-release.json')
    if ($Candidate.JcodeTag -cne $jcode.Tag -or $Candidate.JcodeSha256 -cne $jcode.Sha256) {
        throw 'The staged candidate does not match the official Jcode pin.'
    }
    Assert-WindowsSourceJcodeFile "$($Candidate.PackageRoot)\SAIRN\bin\jcode.exe" $jcode.Sha256
    $files = [ordered]@{}
    foreach ($file in @($binFiles | ForEach-Object { "SAIRN\bin\$_" }) + @('desktop\sairn-desktop.exe', 'desktop\licenses\OFL-KaTeX.txt')) {
        $files[$file] = (Get-FileHash -LiteralPath "$($Candidate.PackageRoot)\$file" -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    [pscustomobject]@{
        Schema = 1; Origin = $Candidate.Origin; Platform = $Candidate.Platform; Target = $Candidate.Target
        Version = $Candidate.Version; SourceCommit = $Candidate.SourceCommit; SourceKind = $Candidate.SourceKind
        SourceFingerprint = $Candidate.SourceFingerprint; JcodeTag = $Candidate.JcodeTag
        JcodeVersion = $Candidate.JcodeVersion; HostPlatform = $Candidate.HostPlatform; RuntimeProbed = $Candidate.RuntimeProbed; Sha256 = $files
    }
}

function Assert-WindowsSourceReceiptFiles($Receipt) {
    if (!(Get-ExistingRuntime) -or !(Test-InstallDirectories "$desktopDir\licenses")) { throw 'The local build is incomplete; nothing was replaced.' }
    Assert-InstallAcl $desktopDir -OwnerOnly
    Assert-NoDesktopReceipts
    $paths = [ordered]@{}
    foreach ($name in $binFiles) { $paths["SAIRN\bin\$name"] = "$installDir\$name" }
    $paths['desktop\sairn-desktop.exe'] = "$desktopDir\sairn-desktop.exe"
    $paths['desktop\licenses\OFL-KaTeX.txt'] = "$desktopDir\licenses\OFL-KaTeX.txt"
    foreach ($file in $paths.Keys) {
        $digest = $Receipt.Sha256.PSObject.Properties[$file].Value
        if ($digest -isnot [string] -or $digest -cnotmatch '\A[0-9a-f]{64}\z') { throw "The local build receipt has no valid hash for $file." }
        Assert-InstallAcl $paths[$file] -TrustedWrites
        Assert-Hash $paths[$file] $digest
    }
}

function Get-ReusableWindowsSource($Plan, [string] $Version, [string] $SourceKind, $SourceCommit, $SourceFingerprint) {
    $path = "$installRoot\local-build.json"
    Assert-InstallAcl $path -TrustedWrites
    $receipt = Get-Content -LiteralPath $path -Raw | ConvertFrom-Json
    if ($receipt.Schema -ne 1 -or $receipt.Origin -cne 'local-source' -or $receipt.Platform -cne $Plan.Platform -or
        $receipt.Target -cne $Plan.Target -or $receipt.Version -cne $Version -or $receipt.RuntimeProbed -ne $true -or
        $receipt.SourceKind -cne $SourceKind -or $receipt.SourceCommit -cne $SourceCommit -or $receipt.SourceFingerprint -cne $SourceFingerprint) {
        throw 'The existing local build does not match the selected source and platform; nothing was replaced.'
    }
    if ($null -ne $receipt.PSObject.Properties['JcodeTag']) {
        $pin = Get-WindowsJcodePin $Plan.Platform (Join-Path $PSScriptRoot 'jcode-release.json')
        if ($receipt.JcodeTag -cne $pin.Tag -or !(Test-UpstreamJcodeVersion $receipt.JcodeVersion $pin.Tag) -or
            (Get-ManifestField $receipt.Sha256 'SAIRN\bin\jcode.exe') -cne $pin.Sha256) {
            throw 'The existing local build does not match the official Jcode pin; nothing was replaced.'
        }
    } elseif ((Get-ManifestField $receipt 'JcodeCommit') -cne 'bd3c2a49736bae1c603835f88a82d952dcf20bb1' -or
              $receipt.JcodeVersion -cnotmatch '\Ajcode v1\.4\.0-sairn\.1(?: [ -~]+)?\z') {
        throw 'The existing local build has no recognized Jcode evidence; nothing was replaced.'
    }
    Assert-WindowsSourceReceiptFiles $receipt
    foreach ($name in $binFiles) { Assert-NativeExecutable "$installDir\$name" }
    Assert-RuntimeVersions $installDir $Version $receipt.JcodeVersion
    Assert-DesktopProductVersion "$desktopDir\sairn-desktop.exe" $Version
    [pscustomobject]@{
        Origin = 'local-source'; SourceKind = $SourceKind; SourceCommit = $SourceCommit; ReleaseTag = $null; ReleaseRejected = $null
        Version = $Version; JcodeVersion = $receipt.JcodeVersion; ReuseInstalled = $true
    }
}

function New-WindowsSourcePayload([ValidateSet('arm64', 'x64')][string] $Platform, [string] $Stage, [string] $SourceRoot, [string] $ClangCl, [switch] $ReuseInstalled) {
    $plan = Get-WindowsSourcePlan $Platform (Get-WindowsPlatform $nativeMachine)
    $pinnedVersion = if (!$SourceRoot) { Get-WindowsPinnedSourceVersion $plan }
    if ($ReuseInstalled -and !$SourceRoot) {
        return (Get-ReusableWindowsSource $plan $pinnedVersion 'official-checkout' $plan.SourceCommit $null)
    }
    $Stage = Get-LocalPath $Stage
    if (!(Test-InstallDirectories ([IO.Path]::GetDirectoryName($Stage)))) { throw 'The staging parent must already exist.' }
    New-PrivateDirectory $Stage
    $work = "$Stage\work"
    $package = "$Stage\package"
    $kit = "$work\kit"
    foreach ($directory in $work, $package) { New-PrivateDirectory $directory }
    $environment = New-WindowsBuildEnvironment $work
    $inputs = @('native-cli', 'native-daemon', 'local-ipc', 'desktop-tauri', 'third_party', 'release-versions.json')
    $vendorManifest = 'skills\sairn-init\scripts\jcode-release.json'
    $fingerprint = $null
    $sourceKind = 'official-checkout'
    if ($SourceRoot) {
        $SourceRoot = Get-LocalPath ($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($SourceRoot))
        if (!(Test-InstallDirectories $SourceRoot)) { throw 'The reviewed local source directory does not exist.' }
        New-PrivateDirectory $kit
        foreach ($name in $inputs) { Copy-WindowsBuildSource "$SourceRoot\$name" "$kit\$name" }
        [void] [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName("$kit\$vendorManifest"))
        Copy-WindowsBuildSource "$SourceRoot\$vendorManifest" "$kit\$vendorManifest"
        $fingerprint = Get-WindowsSourceFingerprint $kit
        $sourceKind = 'trusted-local-checkout'
    }

    if (!$SourceRoot -or !$ReuseInstalled) { $git = Restore-WindowsGit $plan.HostPlatform }
    $gitFlags = @('-c', 'protocol.allow=never', '-c', 'protocol.https.allow=always', '-c', 'http.sslVerify=true', '-c', 'http.followRedirects=false',
        '-c', 'credential.helper=', '-c', 'core.autocrlf=false', '-c', 'core.symlinks=false')
    $commit = $null
    if (!$SourceRoot) {
        Write-Host "Fetching reviewed SAIRN Kit source $($plan.SourceTag)."
        Get-WindowsPinnedCheckout $git $gitFlags $plan.Repository $plan.SourceTag $plan.SourceCommit $kit $work $environment
        $commit = $plan.SourceCommit
        foreach ($name in $inputs) {
            if ($null -eq (Get-PlainAttributes "$kit\$name")) { throw "Official SAIRN source $commit does not contain $name." }
        }
    }

    $suite = Get-Content -LiteralPath "$kit\release-versions.json" -Raw | ConvertFrom-Json
    if (!(Test-StableVersion $suite.desktop)) { throw 'Official source does not declare a stable Desktop suite version.' }
    if ($pinnedVersion -and $pinnedVersion -cne $suite.desktop) { throw 'Source version does not match the pinned tag.' }
    foreach ($manifest in 'native-cli\Cargo.toml', 'native-daemon\Cargo.toml', 'desktop-tauri\src-tauri\Cargo.toml') {
        $packageTable = [regex]::Match((Get-Content -LiteralPath "$kit\$manifest" -Raw), '(?ms)^\[package\]\s*(.*?)(?=^\[|\z)').Groups[1].Value
        if ($packageTable -cnotmatch ('(?m)^version\s*=\s*"{0}"\r?$' -f [regex]::Escape($suite.desktop))) {
            throw "The source version in $manifest does not match release-versions.json."
        }
    }
    $jcode = Get-WindowsJcodePin $Platform (Join-Path $PSScriptRoot 'jcode-release.json')
    if ($null -eq (Get-PlainAttributes "$kit\$vendorManifest")) {
        throw 'The source checkout does not pin this official Jcode executable.'
    }
    $sourceJcode = Get-WindowsJcodePin $Platform "$kit\$vendorManifest"
    if ($sourceJcode.Tag -cne $jcode.Tag -or $sourceJcode.Sha256 -cne $jcode.Sha256) {
        throw 'The source checkout does not pin this official Jcode executable.'
    }
    if ($ReuseInstalled) { return (Get-ReusableWindowsSource $plan $suite.desktop $sourceKind $commit $fingerprint) }
    $stockJcode = Get-PublishedWindowsJcode $jcode
    $payload = "$package\SAIRN"
    $bin = "$payload\bin"
    $desktop = "$package\desktop"
    foreach ($directory in $payload, $bin, $desktop, "$desktop\licenses") { New-PrivateDirectory $directory }
    $jcodeExe = "$bin\jcode.exe"
    Save-WindowsUpstreamJcode $stockJcode $jcodeExe $plan.Machine
    Confirm-WindowsUpstreamJcode $stockJcode $jcodeExe
    $jcodeVersion = "jcode $($jcode.Tag)"
    if (!$plan.Cross) {
        $jcodeVersion = Read-WindowsJcodeVersion $jcodeExe
        if (!(Test-UpstreamJcodeVersion $jcodeVersion $jcode.Tag)) { throw 'The staged Jcode does not report the pinned upstream version.' }
    }

    $tools = Get-WindowsCompilerTools $plan $work $environment $ClangCl
    $nodeDir = [IO.Path]::GetDirectoryName($tools.Node)
    Set-WindowsCompilerEnvironment $plan $tools $environment
    $environment.Path = "$nodeDir;$([IO.Path]::GetDirectoryName($tools.Rustup));$([IO.Path]::GetDirectoryName($git));$($environment.Path)"
    $toolchain = "$($plan.Rust)-$($plan.HostTarget)"
    $environment.RUSTUP_TOOLCHAIN = $toolchain
    [void] (Invoke-WindowsBuildCommand $tools.Rustup @('toolchain', 'install', $toolchain, '--profile', 'minimal', '--no-self-update') $work $environment)
    $rustVersion = Invoke-WindowsBuildCommand $tools.Rustup @('run', $toolchain, 'rustc', '-vV') $work $environment
    if ($rustVersion -cnotmatch ('(?m)^host: {0}\r?$' -f [regex]::Escape($plan.HostTarget))) { throw 'Rustup did not provide the selected native MSVC toolchain.' }
    if ($plan.Cross) {
        [void] (Invoke-WindowsBuildCommand $tools.Rustup @('target', 'add', '--toolchain', $toolchain, $plan.Target) $work $environment)
    }

    $cargo = @('run', $toolchain, 'cargo', 'build', '--locked', '--release', '--target', $plan.Target)
    $built = "$($environment.CARGO_TARGET_DIR)\$($plan.Target)\release"
    Write-Host "Building SAIRN Runtime for $Platform with official Jcode $($jcode.Tag)."
    Assert-Hash $jcodeExe $jcode.Sha256
    $environment.SAIRN_WINDOWS_JCODE_SHA256 = $jcode.Sha256
    [void] (Invoke-WindowsBuildCommand $tools.Rustup ($cargo + @('--features', 'native-worker', '--bin', 'agent-social-runtime', '--bin', 'agent-social-worker')) "$kit\native-daemon" $environment)
    [void] (Invoke-WindowsBuildCommand $tools.Rustup ($cargo + @('--bin', 'sairn')) "$kit\native-cli" $environment)
    foreach ($name in $runtimeFiles) {
        [IO.File]::Copy("$built\$name", "$bin\$name")
        Assert-NativeExecutable "$bin\$name" $plan.Machine
    }
    if (!$plan.Cross) { Assert-RuntimeVersions $bin $suite.desktop $jcodeVersion }

    Write-Host "Building native Tauri Desktop for $Platform without a distributed installer."
    $desktopSource = "$kit\desktop-tauri"
    $npm = "$nodeDir\node_modules\npm\bin\npm-cli.js"
    [void] (Invoke-WindowsBuildCommand $tools.Node @($npm, 'ci', '--no-audit', '--no-fund') $desktopSource $environment)
    [void] (Invoke-WindowsBuildCommand $tools.Node @($npm, 'run', 'tauri', '--', 'build', '--no-bundle', '--ci', '--target', $plan.Target, '--', '--locked') $desktopSource $environment)
    [void] (Invoke-WindowsBuildCommand $tools.Node @($npm, 'exec', '--offline', '--no', '--', 'astryx', 'doctor', '--built', 'dist') $desktopSource $environment)
    $desktopExe = "$desktop\sairn-desktop.exe"
    [IO.File]::Copy("$built\sairn-desktop.exe", $desktopExe)
    [IO.File]::Copy("$desktopSource\src-tauri\licenses\OFL-KaTeX.txt", "$desktop\licenses\OFL-KaTeX.txt")
    Assert-DesktopProductVersion $desktopExe $suite.desktop $plan.Machine

    [pscustomobject]@{
        Origin = 'local-source'; Platform = $Platform; Target = $plan.Target; SourceCommit = $commit
        SourceKind = $sourceKind; HostPlatform = $plan.HostPlatform; SourceFingerprint = $fingerprint; ReuseInstalled = $false
        JcodeTag = $jcode.Tag; JcodeSha256 = $jcode.Sha256; Version = $suite.desktop; JcodeVersion = $jcodeVersion; RuntimeProbed = !$plan.Cross; ReleaseTag = $null
        RuntimeRoot = $payload; Bin = $bin; DesktopExe = $desktopExe; PackageRoot = $package
        DesktopSha256 = (Get-FileHash -LiteralPath $desktopExe -Algorithm SHA256).Hash; ReleaseRejected = $null
    }
}

function Save-WindowsSourcePackage($Candidate) {
    $packageDir = "$localAppData\sairn-local-build-$([Guid]::NewGuid().ToString('N'))"
    $receipt = New-WindowsSourceReceipt $Candidate
    $receipt | Add-Member -NotePropertyMembers @{ Status = 'locally_built_not_installed'; Package = $packageDir }
    $receipt | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath "$($Candidate.PackageRoot)\build.json" -Encoding UTF8
    [IO.Directory]::Move($Candidate.PackageRoot, $packageDir)
    Assert-InstallAcl $packageDir -OwnerOnly
    $receipt
}

function Remove-WindowsStage([string] $Path) {
    $attributes = Get-PlainAttributes $Path
    if ($null -eq $attributes) { return }
    if ($attributes -band [IO.FileAttributes]::ReadOnly) {
        [IO.File]::SetAttributes($Path, [IO.FileAttributes] ($attributes -band (-bnot [int] [IO.FileAttributes]::ReadOnly)))
    }
    if ($attributes -band [IO.FileAttributes]::Directory) {
        foreach ($entry in [IO.Directory]::GetFileSystemEntries($Path)) { Remove-WindowsStage $entry }
        [IO.Directory]::Delete($Path)
    } else {
        [IO.File]::Delete($Path)
    }
}
