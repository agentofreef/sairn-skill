$desktopUninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall'

function Assert-NoOtherDesktopReceipt($UninstallRoot, [string] $PinnedKey, [switch] $CurrentUser) {
    if ($null -eq $UninstallRoot) { return }
    foreach ($name in $UninstallRoot.GetSubKeyNames()) {
        if ($CurrentUser -and $name -ieq $PinnedKey) { continue }
        if ($name -in @($PinnedKey, 'SAIRN', 'Agent Social')) {
            throw 'Another SAIRN Desktop installation is registered. Nothing will be overwritten.'
        }
        $key = $UninstallRoot.OpenSubKey($name)
        if ($null -eq $key) { continue }
        try {
            if ($key.GetValue('DisplayName') -match 'SAIRN|Agent Social') {
                throw 'Another SAIRN Desktop installation is registered. Nothing will be overwritten.'
            }
        } finally { $key.Dispose() }
    }
}

function Assert-NoDesktopReceipts([string] $PinnedKey, [switch] $AllowPinnedCurrentUser) {
    foreach ($hive in 'LocalMachine', 'CurrentUser') {
        foreach ($view in 'Registry64', 'Registry32') {
            $key = [Microsoft.Win32.RegistryKey]::OpenBaseKey($hive, $view)
            try {
                $root = $key.OpenSubKey($desktopUninstallKey)
                try { Assert-NoOtherDesktopReceipt $root $PinnedKey -CurrentUser:($hive -eq 'CurrentUser' -and $AllowPinnedCurrentUser) }
                finally { if ($null -ne $root) { $root.Dispose() } }
            } finally { $key.Dispose() }
        }
    }
}

function Assert-FreshDesktop([string] $DesktopDir) {
    Assert-NoDesktopReceipts
    if (Test-InstallDirectories $DesktopDir) { throw 'A local source install will not replace an existing Desktop.' }
    [void] (Get-VerifiedDesktopProcesses $sessionId "$DesktopDir\sairn-desktop.exe" $false)
}

function Assert-DesktopProductVersion([string] $App, [string] $Version, [uint16] $Machine = $nativeMachine) {
    Assert-NativeExecutable $App $Machine
    if ([Diagnostics.FileVersionInfo]::GetVersionInfo($App).ProductVersion -cnotin @($Version, "$Version.0")) {
        throw 'The Desktop application product version does not match the staged suite.'
    }
}

function Assert-DesktopNotice([string] $DesktopDir, [string] $Sha256) {
    $licenses = [IO.Path]::Combine($DesktopDir, 'licenses')
    $notice = [IO.Path]::Combine($licenses, 'OFL-KaTeX.txt')
    $attributes = if (Test-InstallDirectories $licenses) { Get-PlainAttributes $notice }
    if ($null -eq $attributes -or ($attributes -band [IO.FileAttributes]::Directory)) {
        throw 'The existing Desktop install is missing its license notice.'
    }
    Assert-InstallAcl $notice
    Assert-Hash $notice $Sha256
}

function Get-ExistingDesktop([string] $DesktopDir, [string] $Version, [hashtable] $DesktopPins) {
    $expectedDir = "$([Environment]::GetFolderPath('LocalApplicationData'))\SAIRN"
    if (![string]::Equals($DesktopDir, $expectedDir, [StringComparison]::OrdinalIgnoreCase) -or
        ![string]::Equals($DesktopDir, (Get-LocalPath $DesktopDir), [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Desktop must use the fixed local per-user SAIRN directory.'
    }
    $pinnedKey = $DesktopPins['UninstallKey']
    if ($pinnedKey -isnot [string] -or $pinnedKey -notmatch '\A[A-Za-z0-9][A-Za-z0-9 ._{}-]*\z') {
        throw 'Expected a single pinned Desktop uninstall subkey.'
    }
    Assert-NoDesktopReceipts $pinnedKey -AllowPinnedCurrentUser
    $exists = Test-InstallDirectories $DesktopDir
    $root = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($desktopUninstallKey)
    $receipt = $null
    $uninstaller = "$DesktopDir\uninstall.exe"
    try {
        Assert-NoOtherDesktopReceipt $root $pinnedKey -CurrentUser
        if ($null -ne $root) { $receipt = $root.OpenSubKey($pinnedKey) }
        if (!$exists -and $null -eq $receipt) { return $false }
        if (!$exists -or $null -eq $receipt) {
            throw 'The existing Desktop path or per-user receipt is incomplete or differs from the release.'
        }
        $receiptVersion = $receipt.GetValue('DisplayVersion', $null, 'DoNotExpandEnvironmentNames')
        $receiptCommand = $receipt.GetValue('UninstallString', $null, 'DoNotExpandEnvironmentNames')
        if ($receiptVersion -isnot [string] -or $receiptCommand -isnot [string] -or
            ![string]::Equals($receiptVersion, $Version, [StringComparison]::Ordinal) -or
            ![string]::Equals($receiptCommand, ('"{0}"' -f $uninstaller), [StringComparison]::OrdinalIgnoreCase)) {
            throw 'The existing Desktop receipt does not match the exact release version and uninstaller path.'
        }
    } finally {
        if ($null -ne $receipt) { $receipt.Dispose() }
        if ($null -ne $root) { $root.Dispose() }
    }

    $app = "$DesktopDir\sairn-desktop.exe"
    foreach ($path in $app, $uninstaller) {
        $attributes = Get-PlainAttributes $path
        if ($null -eq $attributes -or ($attributes -band [IO.FileAttributes]::Directory)) {
            throw 'The existing Desktop install is missing its app or uninstaller.'
        }
        Assert-InstallAcl $path
    }
    Assert-Hash $app $DesktopPins['AppSha256']
    Assert-Hash $uninstaller $DesktopPins['UninstallerSha256']
    Assert-Signer $app $DesktopPins 'AppSignerSha256'
    Assert-Signer $uninstaller $DesktopPins 'UninstallerSignerSha256'
    Assert-DesktopNotice $DesktopDir $DesktopPins['NoticeSha256']
    Assert-DesktopProductVersion $app $Version
    $true
}

function Get-VerifiedDesktopProcesses([int] $Session, [string] $App, [bool] $Installed) {
    $processes = @(Get-Process -ErrorAction Stop | Where-Object {
        if ($_.ProcessName -ine 'sairn-desktop') { return $false }
        $candidateSession = $_.SessionId
        if ($null -eq $candidateSession) { throw 'Cannot verify the Windows session of a running Desktop process.' }
        $candidateSession -eq $Session
    })
    if (!$Installed -and $processes.Count) {
        throw 'SAIRN Desktop is already running in this Windows session. Close it before installing.'
    }
    foreach ($process in $processes) {
        if (![string]::Equals($process.Path, $App, [StringComparison]::OrdinalIgnoreCase)) {
            throw 'A running SAIRN Desktop process in this Windows session is not verified at the expected path.'
        }
    }
    $processes
}

function Complete-VerifiedDesktop([string] $DesktopDir, [string] $Version, [hashtable] $DesktopPins, $Installer, $DaemonBaseline) {
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    if ($session -eq 0 -or ![Environment]::UserInteractive) {
        throw 'Desktop requires the installing user''s interactive Windows session.'
    }

    Assert-DaemonUnchanged $DaemonBaseline
    $exists = Get-ExistingDesktop $DesktopDir $Version $DesktopPins
    if ($exists -ne ($null -eq $Installer)) {
        throw 'Desktop installation changed after preflight. No installer was run.'
    }

    $app = "$DesktopDir\sairn-desktop.exe"
    $processes = @(Get-VerifiedDesktopProcesses $session $app $exists)
    if (!$exists) {
        Assert-Hash $Installer $DesktopPins['Sha256']
        Assert-Signer $Installer $DesktopPins
        try {
            $setup = Start-Process -FilePath $Installer -WorkingDirectory ([IO.Path]::GetDirectoryName($Installer)) `
                -ArgumentList "/S /D=$DesktopDir" -Wait -PassThru -ErrorAction Stop
            if ($setup.ExitCode -ne 0) { throw "Desktop installer exited $($setup.ExitCode)." }
        } finally { Assert-DaemonUnchanged $DaemonBaseline }
        if (!(Get-ExistingDesktop $DesktopDir $Version $DesktopPins)) {
            throw 'Desktop installer did not produce a verified installation.'
        }
    }

    Open-VerifiedDesktop $app $processes $DaemonBaseline
}

function Complete-LocalDesktop([string] $DesktopDir, [string] $StagedApp, [string] $Version, [string] $Sha256, $DaemonBaseline) {
    Assert-DaemonUnchanged $DaemonBaseline
    Assert-FreshDesktop $DesktopDir
    $stage = [IO.Path]::GetDirectoryName($StagedApp)
    Assert-InstallAcl $stage -OwnerOnly
    Assert-Hash $StagedApp $Sha256
    try {
        [IO.Directory]::Move($stage, $DesktopDir)
        Assert-InstallAcl $DesktopDir -OwnerOnly
        $app = "$DesktopDir\sairn-desktop.exe"
        Assert-InstallAcl $app
        Assert-Hash $app $Sha256
        Assert-DesktopProductVersion $app $Version
    } finally { Assert-DaemonUnchanged $DaemonBaseline }
    Open-VerifiedDesktop $app @() $DaemonBaseline
}

function Open-VerifiedDesktop([string] $App, [array] $Processes, $DaemonBaseline) {
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    if (!$session -or ![Environment]::UserInteractive) {
        throw 'Desktop requires the installing user''s interactive Windows session.'
    }
    Assert-DaemonUnchanged $DaemonBaseline
    try {
        if (!$Processes.Count) {
            $Processes = @(Start-Process -FilePath $App -WorkingDirectory ([IO.Path]::GetDirectoryName($App)) -PassThru -ErrorAction Stop)
        }
        $timer = [Diagnostics.Stopwatch]::StartNew()
        :window do {
            $running = $false
            foreach ($process in $Processes) {
                $process.Refresh()
                if ($process.HasExited) { continue }
                $running = $true
                if ($process.MainWindowHandle -ne [IntPtr]::Zero -and $process.SessionId -eq $session -and
                    [string]::Equals($process.Path, $app, [StringComparison]::OrdinalIgnoreCase)) {
                    $desktopPid = $process.Id
                    break window
                }
            }
            if (!$running) { throw 'Desktop exited without opening a window.' }
            if ($timer.Elapsed.TotalSeconds -ge 30) {
                throw 'Desktop did not open a window in the current Windows session within 30 seconds.'
            }
            Start-Sleep -Milliseconds 250
        } while ($true)
    } finally { Assert-DaemonUnchanged $DaemonBaseline }
    [pscustomobject]@{ Path = $app; Pid = $desktopPid }
}
