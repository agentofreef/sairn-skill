'use strict';

const { createHash } = require('node:crypto');
const fs = require('node:fs');
const { join, win32 } = require('node:path');
const { readPin, assetUrls } = require('./release-pin.cjs');

const repository = 'agentofreef/sairn-skill';
const releasePage = `https://github.com/${repository}/releases`;
const jcodeRepository = '1jehuang/jcode';
const jcodeNames = { arm64: 'jcode-windows-aarch64.exe', x64: 'jcode-windows-x86_64.exe' };
const runtimeFiles = ['agent-social-runtime.exe', 'agent-social-worker.exe', 'sairn.exe'];
const binFiles = [...runtimeFiles, 'jcode.exe'];
const stableVersion = /^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$/;
const sha256 = /^[a-f0-9]{64}$/i;
const releasePlans = new WeakSet();
const stagedDesktops = new WeakMap();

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

const installNsis = 'try {' + plainFile + verifyDesktopDir + String.raw`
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

// Network children reach the network the way the person's shell does. Windows environment
// names are case-insensitive, so the upper-case names also find lower-case ones.
const proxyVariables = ['HTTPS_PROXY', 'HTTP_PROXY', 'ALL_PROXY', 'NO_PROXY'];

function pick(names, env = process.env) {
  return Object.fromEntries(names.filter(name => env[name]).map(name => [name, env[name]]));
}

function curl(ctx, args, timeout) {
  const file = win32.join(ctx.windows.systemDir, 'curl.exe');
  requirePath(ctx, file);
  return ctx.run(file, ['-q', '--fail', '--silent', '--show-error', '--proto', '=https', '--connect-timeout', '15', ...args], {
    cwd: ctx.windows.systemDir, timeout, allowFailure: true, env: { ...ctx.env, ...pick(proxyVariables) },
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
  if (!Number.isSafeInteger(target.size) || target.size <= 0 || target.size > 256 * 1024 * 1024) {
    throw new Error(`No pinned official Jcode executable size for Windows ${arch}.`);
  }
  const url = `https://github.com/${jcodeRepository}/releases/download/${tag}/${name}`;
  return { tag, name, urls: [url], size: target.size, sha256: downloadHash, binarySha256 };
}

function upstreamJcodeVersion(value, tag) {
  const prefix = `jcode ${tag}`;
  return typeof value === 'string' && typeof tag === 'string' && tag.startsWith('v') && stableVersion.test(tag.slice(1)) &&
    (value === prefix || (value.startsWith(`${prefix} `) && /^[ -~]+$/.test(value.slice(prefix.length + 1))));
}

function windowsTarget(ctx, pin) {
  if (ctx.arch !== 'arm64' && ctx.arch !== 'x64') throw new Error('Windows release requires native ARM64 or x64.');
  const target = pin.targets[`windows-${ctx.arch}`];
  if (!target) throw rejected(`No Windows ${ctx.arch} package in this Skill release pin.`);
  return target;
}

function pinnedAsset(pin, asset) {
  return Object.freeze({
    name: asset.name, urls: Object.freeze(assetUrls(pin, asset.name)), size: asset.size, sha256: asset.sha256,
    signerSha256: asset.signerSha256,
  });
}

function pinnedPlan(ctx, pin, target) {
  const { desktop } = target;
  const desktopPins = desktopReceiptPins({
    UninstallKey: desktop.uninstallKey, AppSha256: desktop.appSha256, UninstallerSha256: desktop.uninstallerSha256,
    NoticeSha256: desktop.noticeSha256,
    ...(desktop.appSignerSha256 ? { AppSignerSha256: desktop.appSignerSha256 } : {}),
    ...(desktop.uninstallerSignerSha256 ? { UninstallerSignerSha256: desktop.uninstallerSignerSha256 } : {}),
  });
  let jcode;
  try { jcode = Object.freeze(upstreamJcodePin(ctx.arch, ctx.plan?.jcode)); }
  catch (error) { throw rejected(error.message); }
  const plan = Object.freeze({
    arch: ctx.arch, version: pin.version, tag: `runtime-v${pin.version}`, jcode,
    assets: Object.freeze([pinnedAsset(pin, target.runtime), pinnedAsset(pin, desktop)]), desktopPins: Object.freeze(desktopPins),
  });
  releasePlans.add(plan);
  return plan;
}

// The update target: the version this Skill pins, whatever its fresh-setup state.
function pinnedRelease(ctx, pin = readPin()) {
  const target = windowsTarget(ctx, pin);
  const tag = `runtime-v${pin.version}`;
  return { version: pin.version, tag, notes: `${releasePage}/tag/${tag}`, fresh: target.fresh, plan: () => pinnedPlan(ctx, pin, target) };
}

// Fresh setup: only targets that passed native acceptance.
function releasePlan(ctx, pin = readPin()) {
  const target = windowsTarget(ctx, pin);
  if (target.fresh !== true) {
    throw rejected(`Fresh setup is not enabled for Windows ${ctx.arch} in this release pin; native acceptance is pending.`);
  }
  return pinnedPlan(ctx, pin, target);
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

// A transfer under 1 KB/s for a minute is aborted and retried; curl discards a failed
// attempt's output first. An attempt may take 30 minutes, so a slow but moving download
// (the 124 MB Jcode needs 70 KB/s) is not cut off.
const transfer = ['--speed-limit', '1024', '--speed-time', '60', '--max-time', '1800', '--retry', '2', '--retry-all-errors'];
const transferTimeout = 3 * 1800_000 + 60_000;

// Try each release location in order. A file is used only after it matches the pinned
// size and SHA-256, so a partial file from a failed location can never be accepted.
function download(ctx, asset, destination) {
  if (ctx.checkPath(destination, { missing: true })) throw new Error('A release download destination already exists.');
  const sizeLimit = asset.size === undefined ? [] : ['--max-filesize', String(asset.size), '--write-out', '%{size_download}'];
  const failures = [];
  for (const url of asset.urls) {
    const result = curl(ctx, ['--location', '--max-redirs', '4', '--proto-redir', '=https', ...transfer,
      ...sizeLimit, '--output', destination, '--', url], transferTimeout);
    if (result.status !== 0) { failures.push(`${url} (curl exit ${result.status})`); continue; }
    if (asset.size !== undefined && result.stdout !== String(asset.size)) { failures.push(`${url} (size mismatch)`); continue; }
    if (!ctx.checkPath(destination, { missing: true }) || ctx.hash(destination) !== asset.sha256) {
      failures.push(`${url} (SHA-256 mismatch)`);
      continue;
    }
    return url;
  }
  throw rejected(`Could not download ${asset.name} from any release location: ${failures.join(', ')}.`);
}

function stageJcode(ctx, asset, file) {
  download(ctx, asset, file);
  ctx.assertNative(file, ctx.arch);
}

function downloadJcode(ctx, asset, file) {
  stageJcode(ctx, asset, file);
  return { jcodeVersion: jcodeVersionOutput(ctx, file, asset.tag), jcodeTag: asset.tag, jcodeSha256: asset.binarySha256 };
}

function keepJcode(ctx, { file, sha256: expected, tag, versionOutput }, staged) {
  if (typeof expected !== 'string' || !sha256.test(expected) || !upstreamJcodeVersion(versionOutput, tag)) {
    throw rejected('The installed Jcode record is not an official Jcode.');
  }
  requirePath(ctx, file);
  fs.copyFileSync(file, staged, fs.constants.COPYFILE_EXCL);
  requirePath(ctx, staged);
  if (ctx.hash(staged) !== expected.toLowerCase()) throw rejected('The installed Jcode does not match its recorded SHA-256.');
  ctx.assertNative(staged, ctx.arch);
  return { jcodeVersion: versionOutput, jcodeTag: tag, jcodeSha256: expected.toLowerCase() };
}

function jcodeVersionOutput(ctx, file, tag) {
  const { status, stdout } = ctx.run(file, ['--no-update', '--no-selfdev', '--version'], { allowFailure: true });
  if (status !== 0 || !upstreamJcodeVersion(stdout, tag)) throw rejected(`Jcode did not report the pinned official ${tag}.`);
  return stdout;
}

// `jcode` is the official Jcode recorded by the previous verified install. It is copied as-is,
// so an update never downloads or replaces it; without one, the pinned build is downloaded once.
function stageRelease(ctx, plan, { jcode } = {}) {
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
  for (const name of runtimeFiles) {
    const file = win32.join(bin, name);
    requirePath(ctx, file);
    ctx.assertNative(file, ctx.arch);
    assertSigner(ctx, file, runtime.signerSha256);
  }
  const staged = jcode ? keepJcode(ctx, jcode, stagedJcode) : downloadJcode(ctx, plan.jcode, stagedJcode);
  const entries = JSON.parse(ps(ctx, 'ConvertTo-Json -Compress -InputObject @([IO.Directory]::GetFileSystemEntries($env:SAIRN_RELEASE_BIN) | ForEach-Object { [IO.Path]::GetFileName($_) })', {
    SAIRN_RELEASE_BIN: bin,
  }));
  if (!Array.isArray(entries) || entries.length !== binFiles.length || !binFiles.every(name => entries.includes(name))) {
    throw rejected('Unexpected contents in the staged bin directory.');
  }
  const { desktopPins, tag: releaseTag, version } = plan;
  stagedDesktops.set(desktopPins, { root, arch: ctx.arch, asset: desktop, desktopInstaller, version, releaseTag });
  return { version, releaseTag, bin, ...staged, desktopInstaller, desktopPins };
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

module.exports = { releasePlan, pinnedRelease, curl, proxyVariables, pick, stageRelease, verifyInstalledDesktop, installDesktop,
  readJcodeManifest, upstreamJcodePin, upstreamJcodeVersion, rejected };
