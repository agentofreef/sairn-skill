'use strict';

const { join, win32 } = require('node:path');

const repository = 'agentofreef/sairn-skill';
const runtimeFiles = ['agent-social-runtime.exe', 'agent-social-worker.exe', 'sairn.exe'];
const binFiles = [...runtimeFiles, 'jcode.exe'];
const stableVersion = /^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$/;
const sha256 = /^[a-f0-9]{64}$/i;
const releasePlans = new WeakSet();
const stagedDesktops = new WeakMap();

const readPins = 'Import-PowerShellDataFile -LiteralPath $env:SAIRN_RELEASE_MANIFEST | ConvertTo-Json -Depth 5 -Compress';

const createStage = String.raw`
$user = [Security.Principal.WindowsIdentity]::GetCurrent().User
if ($user.Value -cne $env:SAIRN_RELEASE_USER) { throw 'Unexpected staging user.' }
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetOwner($user)
$acl.SetAccessRuleProtection($true, $false)
$acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
    $user, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow'))
foreach ($directory in $env:SAIRN_RELEASE_STAGE, $env:SAIRN_RELEASE_PAYLOAD, $env:SAIRN_RELEASE_BIN) {
    try {
        [void] [IO.File]::GetAttributes($directory)
        throw 'A signed release staging path already exists.'
    } catch [IO.FileNotFoundException] { } catch [IO.DirectoryNotFoundException] { }
    [void] [IO.Directory]::CreateDirectory($directory, $acl)
}`;

const plainFile = String.raw`
if ([IO.File]::GetAttributes($env:SAIRN_RELEASE_FILE) -band [IO.FileAttributes]'Directory, ReparsePoint') {
    throw 'Expected a plain release file.'
}`;

const markZone = plainFile + String.raw`
Set-Content -LiteralPath $env:SAIRN_RELEASE_FILE -Stream Zone.Identifier -Encoding Ascii -Value "[ZoneTransfer]$([char]13)$([char]10)ZoneId=3"
`;

const requireZone = String.raw`
$zone = Get-Content -LiteralPath $env:SAIRN_RELEASE_FILE -Stream Zone.Identifier -Raw
if ($zone -notmatch '(?m)^[ \t]*ZoneId[ \t]*=[ \t]*[34][ \t]*\r?$') {
    throw 'Windows did not preserve the Internet download zone.'
}`;

const verifySigner = plainFile + String.raw`
$signature = Get-AuthenticodeSignature -LiteralPath $env:SAIRN_RELEASE_FILE
if ($signature.Status -ne 'Valid' -or $signature.SignatureType -ne 'Authenticode' -or
    $null -eq $signature.SignerCertificate -or $null -eq $signature.TimeStamperCertificate) {
    throw 'A valid timestamped embedded Authenticode signature is required.'
}
$hash = [Security.Cryptography.SHA256]::Create()
try {
    $actual = [BitConverter]::ToString($hash.ComputeHash($signature.SignerCertificate.RawData)).Replace('-', '')
    if ($actual -ine $env:SAIRN_RELEASE_SIGNER) { throw 'Unexpected signing certificate.' }
} finally { $hash.Dispose() }
`;

const confirmAttachment = plainFile + String.raw`
Add-Type -Language CSharp -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

namespace SairnSetup {
    public static class ReleaseAttachment {
        [DllImport("user32.dll")]
        private static extern IntPtr GetShellWindow();

        [ComImport, Guid("4125dd96-e03a-4103-8f70-e0597d803b9c")]
        private class AttachmentServices { }

        [ComImport, Guid("73db1241-1e85-4581-8e4f-a81e1d0f8c57"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IAttachmentExecute {
            void SetClientTitle([MarshalAs(UnmanagedType.LPWStr)] string title);
            void SetClientGuid(ref Guid guid);
            void SetLocalPath([MarshalAs(UnmanagedType.LPWStr)] string path);
            void SetFileName([MarshalAs(UnmanagedType.LPWStr)] string name);
            void SetSource([MarshalAs(UnmanagedType.LPWStr)] string source);
            void SetReferrer([MarshalAs(UnmanagedType.LPWStr)] string referrer);
            [PreserveSig] int CheckPolicy();
            void Prompt(IntPtr parent, int prompt, out int action);
            void Save();
        }

        public static void Confirm(string path, string source, bool archive) {
            var attachment = (IAttachmentExecute)new AttachmentServices();
            var step = "SetClientTitle";
            try {
                attachment.SetClientTitle("SAIRN Setup");
                step = "SetLocalPath";
                attachment.SetLocalPath(path);
                step = "SetSource";
                attachment.SetSource(source);
                var policy = attachment.CheckPolicy();
                if (policy == 1) {
                    int action;
                    step = "Prompt";
                    var parent = GetShellWindow();
                    if (parent == IntPtr.Zero) throw new InvalidOperationException("Windows attachment approval requires the signed-in Desktop.");
                    var approvedAction = archive ? 1 : 2;
                    attachment.Prompt(parent, approvedAction, out action);
                    if (action != approvedAction) throw new InvalidOperationException("Windows attachment prompt was not accepted.");
                } else if (policy != 0) {
                    throw new InvalidOperationException("Windows blocked this attachment (CheckPolicy: 0x" + policy.ToString("X8") + ").");
                }
                step = "Save";
                attachment.Save();
            } catch (ArgumentException failure) {
                throw new InvalidOperationException("Windows attachment " + step + " rejected its input.", failure);
            } finally { Marshal.FinalReleaseComObject(attachment); }
        }
    }
}
'@
[SairnSetup.ReleaseAttachment]::Confirm($env:SAIRN_RELEASE_FILE, $env:SAIRN_RELEASE_URL, $env:SAIRN_RELEASE_FILE -match '\.(tar\.xz|zip)$')
` + requireZone;

const extractRuntime = plainFile + String.raw`
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$names = @('agent-social-runtime.exe', 'agent-social-worker.exe', 'sairn.exe')
$zip = [IO.Compression.ZipFile]::OpenRead($env:SAIRN_RELEASE_FILE)
try {
    if ($zip.Entries.Count -ne $names.Count) { throw 'Unexpected entries in the Runtime ZIP.' }
    $entries = foreach ($name in $names) {
        $matchingEntries = @($zip.Entries | Where-Object { [string]::Equals($_.FullName, $name, [StringComparison]::Ordinal) })
        if ($matchingEntries.Count -ne 1) { throw "ZIP must contain exactly one root-level $name." }
        $matchingEntries[0]
    }
    foreach ($entry in $entries) {
        $destination = [IO.Path]::Combine($env:SAIRN_RELEASE_BIN, $entry.FullName)
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $destination, $false)
    }
} finally { $zip.Dispose() }
`;

const verifyDesktopDir = String.raw`
$desktop = $env:SAIRN_RELEASE_DESKTOP
$expected = [IO.Path]::Combine([Environment]::GetFolderPath('LocalApplicationData'), 'SAIRN')
if (![string]::Equals($desktop, $expected, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Desktop must use the fixed local per-user SAIRN directory.'
}`;

const desktopReceipt = verifyDesktopDir + String.raw`
$uninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall'
$pinned = $env:SAIRN_RELEASE_RECEIPT
$command = '"{0}"' -f ([IO.Path]::Combine($desktop, 'uninstall.exe'))
$found = $false
foreach ($hive in 'LocalMachine', 'CurrentUser') {
    foreach ($view in 'Registry64', 'Registry32') {
        $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey($hive, $view)
        try {
            $root = $base.OpenSubKey($uninstallKey)
            if ($null -eq $root) { continue }
            try {
                foreach ($name in $root.GetSubKeyNames()) {
                    $key = $root.OpenSubKey($name)
                    if ($null -eq $key) { continue }
                    try {
                        if ($hive -eq 'CurrentUser' -and $name -ieq $pinned) {
                            $version = $key.GetValue('DisplayVersion', $null, 'DoNotExpandEnvironmentNames')
                            $uninstaller = $key.GetValue('UninstallString', $null, 'DoNotExpandEnvironmentNames')
                            if ($version -isnot [string] -or $version -cne $env:SAIRN_RELEASE_VERSION -or
                                $uninstaller -isnot [string] -or $uninstaller -ine $command) {
                                throw 'The Desktop receipt does not match the exact release version and uninstaller path.'
                            }
                            $found = $true
                        } elseif ($name -in @($pinned, 'SAIRN', 'Agent Social') -or $key.GetValue('DisplayName') -match 'SAIRN|Agent Social') {
                            throw 'Another SAIRN Desktop installation is registered. Nothing will be overwritten.'
                        }
                    } finally { $key.Dispose() }
                }
            } finally { $root.Dispose() }
        } finally { $base.Dispose() }
    }
}
if ($found) { 'present' } else { 'absent' }
`;

const installNsis = plainFile + requireZone + verifyDesktopDir + String.raw`
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$session = [Diagnostics.Process]::GetCurrentProcess().SessionId
if ($identity.User.Value -cne $env:SAIRN_RELEASE_USER -or !$session -or
    [string]$session -cne $env:SAIRN_RELEASE_SESSION -or ![Environment]::UserInteractive -or
    [Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Desktop requires the installing user in their interactive Windows session without elevation.'
}
$installer = $env:SAIRN_RELEASE_FILE
$setup = Start-Process -FilePath $installer -WorkingDirectory ([IO.Path]::GetDirectoryName($installer)) -ArgumentList ('/S /D=' + $desktop) -Wait -PassThru
if ($setup.ExitCode -ne 0) { throw "Desktop installer exited $($setup.ExitCode)." }
`;

function ps(ctx, command, env, options) {
  return ctx.ps("$ErrorActionPreference = 'Stop';\n" + command, env, options);
}

function digest(value, label) {
  if (typeof value !== 'string' || !sha256.test(value)) throw new Error(`Missing ${label} pin.`);
  return value.toLowerCase();
}

function pinnedAsset(value, component, extension, tag) {
  const name = value?.Name;
  if (typeof name !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(name) || !name.endsWith(extension) ||
      /^(?:CON|PRN|AUX|NUL|COM[0-9]|LPT[0-9])\./i.test(name)) {
    throw new Error(`Missing or unsafe release filename for ${component}.`);
  }
  return Object.freeze({
    name, url: `https://github.com/${repository}/releases/download/${tag}/${name}`,
    sha256: digest(value.Sha256, `${component}.Sha256`),
    signerSha256: digest(value.SignerSha256, `${component}.SignerSha256`),
  });
}

function desktopReceiptPins(pins) {
  const key = pins?.UninstallKey;
  if (typeof key !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9 ._{}-]*$/.test(key)) {
    throw new Error('Missing the pinned Desktop receipt key.');
  }
  return {
    UninstallKey: key,
    AppSha256: digest(pins.AppSha256, 'Desktop.AppSha256'),
    AppSignerSha256: digest(pins.AppSignerSha256, 'Desktop.AppSignerSha256'),
    UninstallerSha256: digest(pins.UninstallerSha256, 'Desktop.UninstallerSha256'),
    UninstallerSignerSha256: digest(pins.UninstallerSignerSha256, 'Desktop.UninstallerSignerSha256'),
  };
}

function requirePath(ctx, file, options) {
  if (!ctx.checkPath(file, options)) throw new Error(`Missing release path: ${win32.basename(file)}.`);
}

function curl(ctx, args, timeout) {
  const file = win32.join(ctx.windows.systemDir, 'curl.exe');
  requirePath(ctx, file);
  return ctx.run(file, ['-q', '--fail', '--silent', '--show-error', '--proto', '=https', '--connect-timeout', '15', ...args], {
    cwd: ctx.windows.systemDir, timeout, allowFailure: true,
  });
}

function releasePlan(ctx) {
  if (ctx.arch !== 'arm64' && ctx.arch !== 'x64') throw new Error('Windows release requires native ARM64 or x64.');
  const manifest = join(__dirname, `windows-${ctx.arch}-release.psd1`);
  const pins = JSON.parse(ps(ctx, readPins, { SAIRN_RELEASE_MANIFEST: manifest }));
  if (pins?.Status === 'unavailable') {
    throw new Error(typeof pins.Reason === 'string' && pins.Reason.trim() ? pins.Reason : 'No approved Windows release is available.');
  }
  const version = pins?.Version;
  if (pins?.Status !== 'ready' || typeof version !== 'string' || !stableVersion.test(version)) {
    throw new Error('The Windows release contract does not pin a stable version.');
  }
  const releaseTag = `runtime-v${version}`;
  const runtime = pinnedAsset(pins.Runtime, 'Runtime', '.zip', releaseTag);
  const jcode = pinnedAsset(pins.Jcode, 'Jcode', '.exe', releaseTag);
  const desktop = pinnedAsset(pins.Desktop, 'Desktop', '.exe', releaseTag);
  if (jcode.name.toLowerCase() === desktop.name.toLowerCase()) throw new Error('Jcode and Desktop must be separate release assets.');
  const jcodeVersion = pins.Jcode.VersionOutput;
  if (typeof jcodeVersion !== 'string' || !/^jcode v[0-9][ -~]+$/.test(jcodeVersion)) {
    throw new Error('Missing exact Jcode version output.');
  }
  const desktopPins = Object.freeze(desktopReceiptPins(pins.Desktop));
  const assets = Object.freeze([runtime, jcode, desktop]);

  const result = curl(ctx, ['--max-time', '30', '--header', 'Accept: application/vnd.github+json', '--',
    `https://api.github.com/repos/${repository}/releases/tags/${releaseTag}`], 35_000);
  if (result.status !== 0) throw new Error(`The public release metadata for ${releaseTag} could not be verified.`);
  const release = JSON.parse(result.stdout);
  if (release?.tag_name !== releaseTag || release.draft !== false || release.prerelease !== false ||
      typeof release.published_at !== 'string' || !Number.isFinite(Date.parse(release.published_at)) || !Array.isArray(release.assets)) {
    throw new Error(`Not a published production SAIRN release: ${releaseTag}.`);
  }
  for (const asset of assets) {
    const matches = release.assets.filter(entry => entry?.name === asset.name);
    if (matches.length !== 1 || matches[0].state !== 'uploaded' || matches[0].browser_download_url !== asset.url ||
        typeof matches[0].digest !== 'string' || matches[0].digest.toLowerCase() !== `sha256:${asset.sha256}`) {
      throw new Error(`No matching public release asset and SHA-256 for ${asset.name} on ${releaseTag}.`);
    }
  }
  const plan = Object.freeze({ arch: ctx.arch, version, tag: releaseTag, jcodeVersion, assets, desktopPins });
  releasePlans.add(plan);
  return plan;
}

function assertHash(ctx, file, expected) {
  requirePath(ctx, file);
  if (ctx.hash(file) !== expected) throw new Error(`SHA-256 mismatch: ${win32.basename(file)}.`);
}

function assertSigner(ctx, file, signer) {
  requirePath(ctx, file);
  ps(ctx, verifySigner, { SAIRN_RELEASE_FILE: file, SAIRN_RELEASE_SIGNER: signer });
}

function checkAttachment(ctx, command, file, url, expectedHash) {
  try {
    requirePath(ctx, file);
    ps(ctx, command, { SAIRN_RELEASE_FILE: file, SAIRN_RELEASE_URL: url }, { timeout: 300_000 });
    if (expectedHash !== undefined) assertHash(ctx, file, expectedHash);
  } catch (error) {
    throw Object.assign(new Error(`Windows attachment approval failed for ${win32.basename(file)}: ${error.message}`, { cause: error }), {
      policyBlocked: true,
    });
  }
}

function download(ctx, asset, destination, seconds = 300) {
  if (ctx.checkPath(destination, { missing: true })) throw new Error('A release download destination already exists.');
  const result = curl(ctx, ['--location', '--max-redirs', '4', '--proto-redir', '=https', '--max-time', String(seconds),
    '--output', destination, '--', asset.url], (seconds + 5) * 1000);
  if (result.status !== 0) throw new Error(`Could not download ${asset.name} (curl exit ${result.status}).`);
  checkAttachment(ctx, markZone, destination, asset.url);
  assertHash(ctx, destination, asset.sha256);
}

function confirmDownloadedFile(ctx, file, url, expected = ctx.hash(file)) {
  if (!/\.(?:tar\.xz|zip)$/i.test(file)) checkAttachment(ctx, markZone, file, url, expected);
  checkAttachment(ctx, confirmAttachment, file, url, expected);
}

function stageRelease(ctx, plan) {
  if (!releasePlans.has(plan) || plan.arch !== ctx.arch) throw new Error('Expected the validated release plan for this Windows architecture.');
  if (!Array.isArray(ctx.binFiles) || ctx.binFiles.length !== binFiles.length || !binFiles.every(name => ctx.binFiles.includes(name))) {
    throw new Error('Unexpected Runtime binary inventory.');
  }
  requirePath(ctx, ctx.stage, { ownerOnly: true });
  const root = win32.join(ctx.stage, 'release');
  const payload = win32.join(root, 'SAIRN');
  const bin = win32.join(payload, 'bin');
  if (ctx.checkPath(root, { missing: true })) throw new Error('A signed release staging directory already exists.');
  ps(ctx, createStage, {
    SAIRN_RELEASE_STAGE: root, SAIRN_RELEASE_PAYLOAD: payload, SAIRN_RELEASE_BIN: bin, SAIRN_RELEASE_USER: ctx.windows.userSid,
  });
  for (const directory of [root, payload, bin]) requirePath(ctx, directory, { ownerOnly: true });

  const [runtime, jcode, desktop] = plan.assets;
  const archive = win32.join(root, runtime.name);
  const desktopInstaller = win32.join(root, desktop.name);
  const stagedJcode = win32.join(bin, 'jcode.exe');
  download(ctx, runtime, archive);
  download(ctx, desktop, desktopInstaller);
  assertSigner(ctx, desktopInstaller, desktop.signerSha256);
  download(ctx, jcode, stagedJcode);
  ctx.assertNative(stagedJcode, ctx.arch);
  assertSigner(ctx, stagedJcode, jcode.signerSha256);

  assertHash(ctx, archive, runtime.sha256);
  ps(ctx, extractRuntime, { SAIRN_RELEASE_FILE: archive, SAIRN_RELEASE_BIN: bin }, { timeout: 300_000 });
  const attachments = [
    [desktopInstaller, desktop.url, desktop.sha256],
    [stagedJcode, jcode.url, jcode.sha256],
  ];
  for (const name of runtimeFiles) {
    const file = win32.join(bin, name);
    requirePath(ctx, file);
    const hash = ctx.hash(file);
    ctx.assertNative(file, ctx.arch);
    assertSigner(ctx, file, runtime.signerSha256);
    checkAttachment(ctx, markZone, file, runtime.url, hash);
    attachments.push([file, runtime.url, hash]);
  }
  const entries = JSON.parse(ps(ctx, 'ConvertTo-Json -Compress -InputObject @([IO.Directory]::GetFileSystemEntries($env:SAIRN_RELEASE_BIN) | ForEach-Object { [IO.Path]::GetFileName($_) })', {
    SAIRN_RELEASE_BIN: bin,
  }));
  if (!Array.isArray(entries) || entries.length !== binFiles.length || !binFiles.every(name => entries.includes(name))) {
    throw new Error('Unexpected contents in the staged bin directory.');
  }
  for (const [file, url, hash] of attachments) checkAttachment(ctx, confirmAttachment, file, url, hash);
  const { desktopPins, tag: releaseTag, version, jcodeVersion } = plan;
  stagedDesktops.set(desktopPins, { root, arch: ctx.arch, asset: desktop, desktopInstaller, version, releaseTag });
  return { version, releaseTag, bin, jcodeVersion, desktopInstaller, desktopPins };
}

function verifyInstalledDesktop(ctx, pins, version) {
  if (typeof version !== 'string' || !stableVersion.test(version)) throw new Error('Expected a stable Desktop version.');
  const expected = win32.join(ctx.windows.localAppData, 'SAIRN');
  if (ctx.desktopDir.toLowerCase() !== expected.toLowerCase()) throw new Error('Desktop must use the fixed local per-user SAIRN directory.');
  const receipt = desktopReceiptPins(pins);
  const exists = ctx.checkPath(ctx.desktopDir, { missing: true });
  const evidence = ps(ctx, desktopReceipt, {
    SAIRN_RELEASE_DESKTOP: ctx.desktopDir, SAIRN_RELEASE_VERSION: version, SAIRN_RELEASE_RECEIPT: receipt.UninstallKey,
  });
  if (!exists && evidence === 'absent') return false;
  if (!exists || evidence !== 'present') throw new Error('The existing Desktop path or per-user receipt is incomplete or differs from the release.');

  const app = win32.join(ctx.desktopDir, 'sairn-desktop.exe');
  const uninstaller = win32.join(ctx.desktopDir, 'uninstall.exe');
  assertHash(ctx, app, receipt.AppSha256);
  assertSigner(ctx, app, receipt.AppSignerSha256);
  ctx.assertNative(app, ctx.arch);
  assertHash(ctx, uninstaller, receipt.UninstallerSha256);
  assertSigner(ctx, uninstaller, receipt.UninstallerSignerSha256);
  const productVersion = JSON.parse(ps(ctx, 'ConvertTo-Json -Compress -InputObject ([Diagnostics.FileVersionInfo]::GetVersionInfo($env:SAIRN_RELEASE_FILE).ProductVersion)', {
    SAIRN_RELEASE_FILE: app,
  }));
  if (productVersion !== version && productVersion !== `${version}.0`) throw new Error('The Desktop application product version does not match the staged suite.');
  return true;
}

function installDesktop(ctx, candidate) {
  const staged = stagedDesktops.get(candidate.desktopPins);
  if (!staged || staged.root !== win32.join(ctx.stage, 'release') || staged.arch !== ctx.arch ||
      staged.desktopInstaller !== candidate.desktopInstaller || staged.version !== candidate.version || staged.releaseTag !== candidate.releaseTag) {
    throw new Error('Expected the verified signed Desktop installer from this staging run.');
  }
  if (verifyInstalledDesktop(ctx, candidate.desktopPins, candidate.version)) {
    throw new Error('Desktop already exists; no installer was run.');
  }
  requirePath(ctx, staged.root, { ownerOnly: true });
  assertHash(ctx, staged.desktopInstaller, staged.asset.sha256);
  assertSigner(ctx, staged.desktopInstaller, staged.asset.signerSha256);
  ps(ctx, installNsis, {
    SAIRN_RELEASE_FILE: staged.desktopInstaller, SAIRN_RELEASE_DESKTOP: ctx.desktopDir,
    SAIRN_RELEASE_USER: ctx.windows.userSid, SAIRN_RELEASE_SESSION: String(ctx.windows.sessionId),
  }, { timeout: 300_000 });
  if (!verifyInstalledDesktop(ctx, candidate.desktopPins, candidate.version)) {
    throw new Error('Desktop installer did not produce a verified installation.');
  }
  return win32.join(ctx.desktopDir, 'sairn-desktop.exe');
}

module.exports = { releasePlan, stageRelease, verifyInstalledDesktop, installDesktop, download, confirmDownloadedFile };
