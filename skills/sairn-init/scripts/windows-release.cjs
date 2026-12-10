'use strict';

const { createHash } = require('node:crypto');
const fs = require('node:fs');
const { join, win32 } = require('node:path');

const repository = 'agentofreef/sairn-skill';
const releasePage = `https://github.com/${repository}/releases`;
const latestApi = `https://api.github.com/repos/${repository}/releases/latest`;
const jcodeRepository = '1jehuang/jcode';
const jcodeNames = { arm64: 'jcode-windows-aarch64.exe', x64: 'jcode-windows-x86_64.exe' };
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
        throw 'A release staging path already exists.'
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
    'invalid'; return
}
$hash = [Security.Cryptography.SHA256]::Create()
try {
    $actual = [BitConverter]::ToString($hash.ComputeHash($signature.SignerCertificate.RawData)).Replace('-', '')
    if ($actual -ine $env:SAIRN_RELEASE_SIGNER) { 'mismatch' } else { 'valid' }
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
try { $zip = [IO.Compression.ZipFile]::OpenRead($env:SAIRN_RELEASE_FILE) }
catch [IO.InvalidDataException] { 'Invalid Runtime ZIP.'; return }
try {
    if ($zip.Entries.Count -ne $names.Count) { 'Unexpected entries in the Runtime ZIP.'; return }
    $entries = @()
    foreach ($name in $names) {
        $matchingEntries = @($zip.Entries | Where-Object { [string]::Equals($_.FullName, $name, [StringComparison]::Ordinal) })
        if ($matchingEntries.Count -ne 1) { "ZIP must contain exactly one root-level $name."; return }
        $entries += $matchingEntries[0]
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

const installNsis = 'try {' + plainFile + requireZone + verifyDesktopDir + String.raw`
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$session = [Diagnostics.Process]::GetCurrentProcess().SessionId
if ($identity.User.Value -cne $env:SAIRN_RELEASE_USER -or !$session -or
    [string]$session -cne $env:SAIRN_RELEASE_SESSION -or ![Environment]::UserInteractive -or
    [Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Desktop requires the installing user in their interactive Windows session without elevation.'
}
$installer = $env:SAIRN_RELEASE_FILE
$workingDirectory = [IO.Path]::GetDirectoryName($installer)
$flags = if ($env:SAIRN_RELEASE_UPDATE -eq '1') { '/S /NS /D=' } else { '/S /D=' }
} catch {
    ConvertTo-Json -Compress -InputObject @{notStarted=$_.Exception.Message}
    return
}
$setup = Start-Process -FilePath $installer -WorkingDirectory $workingDirectory -ArgumentList ($flags + $desktop) -Wait -PassThru
[string]$setup.ExitCode
`;

function ps(ctx, command, env, options) {
  return ctx.ps("$ErrorActionPreference = 'Stop';\n" + command, env, options);
}

function digest(value, label) {
  if (typeof value !== 'string' || !sha256.test(value)) throw new Error(`Missing or invalid ${label} pin.`);
  return value.toLowerCase();
}

function signerPin(pins, field, component) {
  const keys = Object.keys(pins).filter(key => key.toLowerCase() === field.toLowerCase());
  if (keys.length > 1) throw new Error(`Ambiguous ${component}.${field} pin.`);
  if (keys.length === 1) return digest(pins[keys[0]], `${component}.${field}`);
}

function rejected(message) {
  return Object.assign(new Error(message), { candidateRejected: true });
}

function pinnedAsset(value, component, extension, tag, signerField = 'SignerSha256') {
  const name = value?.Name;
  if (typeof name !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(name) || !name.endsWith(extension) ||
      /^(?:CON|PRN|AUX|NUL|COM[0-9]|LPT[0-9])\./i.test(name)) {
    throw new Error(`Missing or unsafe release filename for ${component}.`);
  }
  return Object.freeze({
    name, url: `${releasePage}/download/${tag}/${name}`,
    sha256: digest(value.Sha256, `${component}.Sha256`),
    signerSha256: signerPin(value, signerField, component),
  });
}

function desktopReceiptPins(pins) {
  const key = pins?.UninstallKey;
  if (typeof key !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9 ._{}-]*$/.test(key)) {
    throw new Error('Missing the pinned Desktop receipt key.');
  }
  const receipt = {
    UninstallKey: key,
    AppSha256: digest(pins.AppSha256, 'Desktop.AppSha256'),
    UninstallerSha256: digest(pins.UninstallerSha256, 'Desktop.UninstallerSha256'),
    NoticeSha256: digest(pins.NoticeSha256, 'Desktop.NoticeSha256'),
  };
  for (const field of ['AppSignerSha256', 'UninstallerSignerSha256']) {
    const signer = signerPin(pins, field, 'Desktop');
    if (signer !== undefined) receipt[field] = signer;
  }
  return receipt;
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

function readJcodeManifest(file = join(__dirname, 'jcode-release.json')) {
  try { return JSON.parse(fs.readFileSync(file, 'utf8')); }
  catch (error) { if (error.code !== 'ENOENT') throw error; }
}

function upstreamJcodePin(arch, manifest) {
  const name = jcodeNames[arch];
  const tag = manifest?.tag;
  const target = manifest?.targets?.[`windows-${arch}`];
  if (!Object.hasOwn(jcodeNames, arch) || target?.name !== name ||
      typeof tag !== 'string' || !tag.startsWith('v') || !stableVersion.test(tag.slice(1))) {
    throw new Error(`No pinned official Jcode executable for Windows ${arch}.`);
  }
  const downloadHash = digest(target.sha256, 'Jcode download SHA-256');
  const binarySha256 = digest(target.binary_sha256, 'Jcode executable SHA-256');
  if (downloadHash !== binarySha256) throw new Error('The Windows Jcode download and executable digests must match.');
  return { tag, name, url: `https://github.com/${jcodeRepository}/releases/download/${tag}/${name}`, sha256: downloadHash, binarySha256 };
}

function upstreamJcodeVersion(value, tag) {
  const prefix = `jcode ${tag}`;
  return typeof value === 'string' && typeof tag === 'string' && tag.startsWith('v') && stableVersion.test(tag.slice(1)) &&
    (value === prefix || (value.startsWith(`${prefix} `) && /^[ -~]+$/.test(value.slice(prefix.length + 1))));
}

function isPublished(release, tag) {
  return release?.tag_name === tag && release.draft === false && release.prerelease === false &&
    typeof release.published_at === 'string' && Number.isFinite(Date.parse(release.published_at)) && Array.isArray(release.assets);
}

function publishedRelease(ctx, repo, tag) {
  const lookupFailed = message => Object.assign(rejected(message), { releaseLookupFailed: true });
  const result = curl(ctx, ['--max-time', '30', '--header', 'Accept: application/vnd.github+json', '--',
    `https://api.github.com/repos/${repo}/releases/tags/${tag}`], 35_000);
  if (result.status !== 0) throw lookupFailed(`The public release metadata for ${repo} ${tag} could not be verified.`);
  let release;
  try { release = JSON.parse(result.stdout); }
  catch { throw lookupFailed(`The public release metadata for ${repo} ${tag} is not JSON.`); }
  if (!isPublished(release, tag)) throw lookupFailed(`Not a published production release: ${repo} ${tag}.`);
  return release;
}

function latestRelease(ctx) {
  const result = curl(ctx, ['--max-time', '30', '--max-filesize', '2097152', '--header', 'Accept: application/vnd.github+json',
    '--write-out', '\\n%{http_code}', '--', latestApi], 35_000);
  const boundary = result.stdout.lastIndexOf('\n');
  const status = result.stdout.slice(boundary + 1);
  if (result.status === 22 && status === '404') return null;
  if (result.status !== 0 && result.status !== 22) throw new Error(`GitHub latest release lookup failed (curl exit ${result.status}).`);
  if (result.status !== 0 || status !== '200' || boundary < 0) {
    const detail = /^[1-5][0-9]{2}$/.test(status) ? `HTTP ${status}` : 'invalid HTTP status';
    throw new Error(`GitHub latest release lookup failed (${detail}).`);
  }
  let metadata;
  try { metadata = JSON.parse(result.stdout.slice(0, boundary)); }
  catch { throw new Error('GitHub latest release metadata is not JSON.'); }
  const tag = metadata?.tag_name;
  const version = typeof tag === 'string' && tag.startsWith('runtime-v') && tag.slice(9);
  if (!version || !stableVersion.test(version) || !isPublished(metadata, tag)) {
    throw new Error('GitHub Latest is not a published stable SAIRN Runtime release.');
  }
  return { version, tag, notes: `${releasePage}/tag/${tag}`, plan: () => latestReleasePlan(ctx, metadata, version) };
}

function publishedAsset(release, asset) {
  const matches = release.assets.filter(entry => entry?.name === asset.name);
  const hash = typeof matches[0]?.digest === 'string' && /^sha256:([a-f0-9]{64})$/i.exec(matches[0].digest)?.[1].toLowerCase();
  if (matches.length !== 1 || matches[0].state !== 'uploaded' || matches[0].browser_download_url !== asset.url ||
      !hash || (asset.sha256 !== undefined && hash !== asset.sha256)) {
    throw rejected(`No matching public release asset and SHA-256 for ${asset.name} on ${release.tag_name}.`);
  }
  return matches[0];
}

function advertisedAsset(metadata, name) {
  const url = `${releasePage}/download/${metadata.tag_name}/${name}`;
  const { digest: advertisedDigest, size } = publishedAsset(metadata, { name, url });
  return { name, url, sha256: advertisedDigest.slice(7).toLowerCase(), size };
}

function readReleaseManifest(ctx, metadata) {
  const asset = advertisedAsset(metadata, 'sairn-release.json');
  if (!Number.isSafeInteger(asset.size) || asset.size <= 0 || asset.size > 64 * 1024) throw rejected('Invalid size for sairn-release.json.');
  requirePath(ctx, ctx.stage, { ownerOnly: true });
  const file = win32.join(ctx.stage, asset.name);
  download(ctx, asset, file, 30);

  const bytes = Buffer.alloc(asset.size + 1);
  const handle = fs.openSync(file, 'r');
  let length = 0;
  try {
    while (length < bytes.length) {
      const count = fs.readSync(handle, bytes, length, bytes.length - length, null);
      if (!count) break;
      length += count;
    }
  } finally { fs.closeSync(handle); }
  const content = bytes.subarray(0, length);
  if (length !== asset.size || createHash('sha256').update(content).digest('hex') !== asset.sha256) {
    throw rejected('The downloaded sairn-release.json does not match its public size and SHA-256.');
  }
  try { return JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(content)); }
  catch { throw rejected('The verified sairn-release.json is not UTF-8 JSON.'); }
}

function latestReleasePlan(ctx, metadata, version) {
  if (ctx.arch !== 'arm64' && ctx.arch !== 'x64') throw new Error('Windows release requires native ARM64 or x64.');
  const runtime = advertisedAsset(metadata, `sairn-runtime-windows-${ctx.arch}.zip`);
  const desktop = advertisedAsset(metadata, `sairn-desktop-windows-${ctx.arch}.exe`);
  const manifest = readReleaseManifest(ctx, metadata);
  const target = manifest?.windows?.[ctx.arch];
  if (manifest?.version !== version || target?.Desktop?.UninstallKey !== 'SAIRN' ||
      (target.Runtime !== undefined && (!target.Runtime || typeof target.Runtime !== 'object' || Array.isArray(target.Runtime)))) {
    throw rejected(`sairn-release.json does not describe Windows ${ctx.arch} for ${metadata.tag_name}.`);
  }
  return taggedRelease(ctx, {
    Runtime: { ...target.Runtime, Name: runtime.name, Sha256: runtime.sha256 },
    Desktop: { ...target.Desktop, Name: desktop.name, Sha256: desktop.sha256 },
    Jcode: target.Jcode,
  }, version, metadata);
}

function publishedJcode(ctx, pin) {
  const { size } = publishedAsset(publishedRelease(ctx, jcodeRepository, pin.tag), pin);
  if (!Number.isSafeInteger(size) || size <= 0 || size > 256 * 1024 * 1024) {
    throw rejected(`Invalid public release size for ${pin.name}.`);
  }
  return Object.freeze({ ...pin, size });
}

function releasePlan(ctx) {
  if (ctx.arch !== 'arm64' && ctx.arch !== 'x64') throw new Error('Windows release requires native ARM64 or x64.');
  const manifest = join(__dirname, `windows-${ctx.arch}-release.psd1`);
  const pins = JSON.parse(ps(ctx, readPins, { SAIRN_RELEASE_MANIFEST: manifest }));
  if (pins?.Status === 'unavailable') {
    throw rejected(typeof pins.Reason === 'string' && pins.Reason.trim() ? pins.Reason : 'No approved Windows release is available.');
  }
  const version = pins?.Version;
  if (pins?.Status !== 'ready' || typeof version !== 'string' || !stableVersion.test(version)) {
    throw rejected('The Windows release contract does not pin a stable version.');
  }
  try { return taggedRelease(ctx, pins, version); }
  catch (error) { throw Object.assign(error, { releaseVersion: version }); }
}

function taggedRelease(ctx, pins, version, metadata) {
  const releaseTag = `runtime-v${version}`;
  let runtime, jcode, desktop, desktopPins;
  try {
    runtime = pinnedAsset(pins.Runtime, 'Runtime', '.zip', releaseTag);
    jcode = upstreamJcodePin(ctx.arch, ctx.plan?.jcode);
    if (!pins.Jcode || Object.keys(pins.Jcode).some(key => !['Sha256', 'VersionOutput'].includes(key)) ||
        digest(pins.Jcode.Sha256, 'Jcode.Sha256') !== jcode.binarySha256) {
      throw new Error('The suite must bind Jcode to the official upstream executable SHA-256.');
    }
    desktop = pinnedAsset(pins.Desktop, 'Desktop', '.exe', releaseTag);
    desktopPins = Object.freeze(desktopReceiptPins(pins.Desktop));
  } catch (error) { throw rejected(error.message); }
  const jcodeVersion = pins.Jcode.VersionOutput;
  if (!upstreamJcodeVersion(jcodeVersion, jcode.tag)) {
    throw rejected('Missing exact upstream Jcode version output.');
  }
  const release = metadata ?? publishedRelease(ctx, repository, releaseTag);
  const assets = Object.freeze([runtime, desktop]);
  for (const asset of assets) publishedAsset(release, asset);
  const plan = Object.freeze({ arch: ctx.arch, version, tag: releaseTag, jcodeVersion, jcode: publishedJcode(ctx, jcode), assets, desktopPins });
  releasePlans.add(plan);
  return plan;
}

function assertHash(ctx, file, expected) {
  requirePath(ctx, file);
  if (ctx.hash(file) !== expected) throw rejected(`SHA-256 mismatch: ${win32.basename(file)}.`);
}

function assertSigner(ctx, file, signer) {
  if (signer === undefined) return;
  requirePath(ctx, file);
  const result = ps(ctx, verifySigner, { SAIRN_RELEASE_FILE: file, SAIRN_RELEASE_SIGNER: signer });
  if (result === 'invalid' || result === 'mismatch') {
    const message = result === 'invalid' ? 'A valid timestamped embedded Authenticode signature is required.' : 'Unexpected signing certificate.';
    throw Object.assign(rejected(message), { signerRejected: true });
  }
  if (result !== 'valid') throw new Error('Could not verify Authenticode evidence.');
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
  const sizeLimit = asset.size === undefined ? [] : ['--max-filesize', String(asset.size), '--write-out', '%{size_download}'];
  const result = curl(ctx, ['--location', '--max-redirs', '4', '--proto-redir', '=https', '--max-time', String(seconds),
    ...sizeLimit, '--output', destination, '--', asset.url], (seconds + 5) * 1000);
  if (result.status !== 0) {
    const message = `Could not download ${asset.name} (curl exit ${result.status}).`;
    if ([5, 6, 7, 18, 22, 28, 52, 55, 56, 63].includes(result.status)) throw rejected(message);
    throw new Error(message);
  }
  if (asset.size !== undefined && result.stdout !== String(asset.size)) throw rejected(`Downloaded size mismatch: ${asset.name}.`);
  checkAttachment(ctx, markZone, destination, asset.url);
  assertHash(ctx, destination, asset.sha256);
}

function confirmDownloadedFile(ctx, file, url, expected = ctx.hash(file)) {
  if (!/\.(?:tar\.xz|zip)$/i.test(file)) checkAttachment(ctx, markZone, file, url, expected);
  checkAttachment(ctx, confirmAttachment, file, url, expected);
}

function stageJcode(ctx, asset, file) {
  download(ctx, asset, file);
  ctx.assertNative(file, ctx.arch);
  checkAttachment(ctx, confirmAttachment, file, asset.url, asset.binarySha256);
}

function stageSourceJcode(ctx, file) {
  const pin = upstreamJcodePin(ctx.arch, ctx.plan?.jcode);
  stageJcode(ctx, publishedJcode(ctx, pin), file);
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
  if (ctx.checkPath(root, { missing: true })) throw new Error('A release staging directory already exists.');
  ps(ctx, createStage, {
    SAIRN_RELEASE_STAGE: root, SAIRN_RELEASE_PAYLOAD: payload, SAIRN_RELEASE_BIN: bin, SAIRN_RELEASE_USER: ctx.windows.userSid,
  });
  for (const directory of [root, payload, bin]) requirePath(ctx, directory, { ownerOnly: true });

  const [runtime, desktop] = plan.assets;
  const archive = win32.join(root, runtime.name);
  const desktopInstaller = win32.join(root, desktop.name);
  const stagedJcode = win32.join(bin, 'jcode.exe');
  download(ctx, runtime, archive);
  download(ctx, desktop, desktopInstaller);
  assertSigner(ctx, desktopInstaller, desktop.signerSha256);
  assertHash(ctx, archive, runtime.sha256);
  const zipError = ps(ctx, extractRuntime, { SAIRN_RELEASE_FILE: archive, SAIRN_RELEASE_BIN: bin }, { timeout: 300_000 });
  if (zipError) throw rejected(zipError);
  const attachments = [
    [desktopInstaller, desktop.url, desktop.sha256],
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
  stageJcode(ctx, plan.jcode, stagedJcode);
  const entries = JSON.parse(ps(ctx, 'ConvertTo-Json -Compress -InputObject @([IO.Directory]::GetFileSystemEntries($env:SAIRN_RELEASE_BIN) | ForEach-Object { [IO.Path]::GetFileName($_) })', {
    SAIRN_RELEASE_BIN: bin,
  }));
  if (!Array.isArray(entries) || entries.length !== binFiles.length || !binFiles.every(name => entries.includes(name))) {
    throw rejected('Unexpected contents in the staged bin directory.');
  }
  for (const [file, url, hash] of attachments) checkAttachment(ctx, confirmAttachment, file, url, hash);
  const { desktopPins, tag: releaseTag, version, jcodeVersion } = plan;
  stagedDesktops.set(desktopPins, { root, arch: ctx.arch, asset: desktop, desktopInstaller, version, releaseTag });
  return { version, releaseTag, bin, jcodeVersion, jcodeTag: plan.jcode.tag, jcodeSha256: plan.jcode.binarySha256, desktopInstaller, desktopPins };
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
  assertHash(ctx, win32.join(ctx.desktopDir, 'licenses', 'OFL-KaTeX.txt'), receipt.NoticeSha256);
  const productVersion = JSON.parse(ps(ctx, 'ConvertTo-Json -Compress -InputObject ([Diagnostics.FileVersionInfo]::GetVersionInfo($env:SAIRN_RELEASE_FILE).ProductVersion)', {
    SAIRN_RELEASE_FILE: app,
  }));
  if (productVersion !== version && productVersion !== `${version}.0`) throw new Error('The Desktop application product version does not match the staged suite.');
  return true;
}

function installDesktop(ctx, candidate, { update = false } = {}) {
  let params;
  try {
    const staged = stagedDesktops.get(candidate.desktopPins);
    if (!staged || staged.root !== win32.join(ctx.stage, 'release') || staged.arch !== ctx.arch ||
        staged.desktopInstaller !== candidate.desktopInstaller || staged.version !== candidate.version || staged.releaseTag !== candidate.releaseTag) {
      throw new Error('Expected the verified release Desktop installer from this staging run.');
    }
    if (verifyInstalledDesktop(ctx, candidate.desktopPins, candidate.version)) {
      throw new Error('Desktop already exists; no installer was run.');
    }
    requirePath(ctx, staged.root, { ownerOnly: true });
    assertHash(ctx, staged.desktopInstaller, staged.asset.sha256);
    assertSigner(ctx, staged.desktopInstaller, staged.asset.signerSha256);
    params = {
      SAIRN_RELEASE_FILE: staged.desktopInstaller, SAIRN_RELEASE_DESKTOP: ctx.desktopDir,
      SAIRN_RELEASE_USER: ctx.windows.userSid, SAIRN_RELEASE_SESSION: String(ctx.windows.sessionId),
      SAIRN_RELEASE_UPDATE: update ? '1' : '0',
    };
  } catch (error) {
    throw Object.assign(error.processError ? new Error(error.message, { cause: error }) : error, { installerNotStarted: true });
  }
  let exit, refusal;
  try {
    exit = ps(ctx, installNsis, params, { timeout: 300_000 });
    if (!/^-?\d+$/.test(exit)) {
      const result = JSON.parse(exit || 'null');
      if (typeof result?.notStarted !== 'string' || !result.notStarted || Object.keys(result).length !== 1) {
        throw new Error('Desktop installer exit was not confirmed.');
      }
      refusal = result.notStarted;
    }
  } catch (error) { throw Object.assign(error, { installerUnconfirmed: true }); }
  if (refusal) throw Object.assign(new Error(refusal), { installerNotStarted: true });
  try {
    if (exit !== '0') throw new Error(`Desktop installer exited ${exit}.`);
    if (!verifyInstalledDesktop(ctx, candidate.desktopPins, candidate.version)) {
      throw rejected('Desktop installer did not produce a verified installation.');
    }
  } catch (error) { throw Object.assign(error, { installerExited: true }); }
  return win32.join(ctx.desktopDir, 'sairn-desktop.exe');
}

module.exports = { releasePlan, latestRelease, stageRelease, verifyInstalledDesktop, installDesktop, download, confirmDownloadedFile,
  readJcodeManifest, upstreamJcodePin, upstreamJcodeVersion, stageSourceJcode, assertSigner, rejected };
