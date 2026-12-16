'use strict';

const fs = require('node:fs');
const { join, win32 } = require('node:path');
const { readPin, assetUrls, cloudflareRelease } = require('./release-pin.cjs');

const repository = 'agentofreef/sairn-skill';
const releasePage = `https://github.com/${repository}/releases`;
const jcodeRepository = '1jehuang/jcode';
const jcodeNames = { arm64: 'jcode-windows-aarch64.exe', x64: 'jcode-windows-x86_64.exe' };
const maxJcodeSize = 256 * 1024 * 1024;
const stableVersion = /^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$/;
const sha256 = /^[a-f0-9]{64}$/i;
const releasePlans = new WeakSet();
const stagedDesktops = new WeakMap();

// The payload directory becomes the Runtime directory and keeps this owner-only ACL: the Daemon
// starts the Worker only from an owner-only bin directory.
const createStage = String.raw`
$user = [Security.Principal.WindowsIdentity]::GetCurrent().User
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetOwner($user)
$acl.SetAccessRuleProtection($true, $false)
$acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
    $user, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow'))
foreach ($directory in $env:SAIRN_RELEASE_STAGE, $env:SAIRN_RELEASE_PAYLOAD, $env:SAIRN_RELEASE_BIN) {
    [void] [IO.Directory]::CreateDirectory($directory, $acl)
}`;

const extractRuntime = String.raw`
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::OpenRead($env:SAIRN_RELEASE_FILE)
try {
    foreach ($name in 'agent-social-runtime.exe', 'agent-social-worker.exe', 'sairn.exe') {
        $entry = $zip.GetEntry($name)
        if ($null -eq $entry) { "The Runtime ZIP has no $name."; return }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, [IO.Path]::Combine($env:SAIRN_RELEASE_BIN, $name), $false)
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

const installNsis = 'try {' + verifyDesktopDir + String.raw`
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

function ps(ctx, command, env, operation) {
  return ctx.ps("$ErrorActionPreference = 'Stop';\n" + command, env, { operation });
}

function digest(value, label) {
  if (typeof value !== 'string' || !sha256.test(value)) throw new Error(`Missing or invalid ${label} pin.`);
  return value.toLowerCase();
}

function desktopReceiptPins(pins) {
  const key = pins?.UninstallKey;
  if (typeof key !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9 ._{}-]*$/.test(key)) {
    throw new Error('Missing the pinned Desktop receipt key.');
  }
  return {
    UninstallKey: key,
    AppSha256: digest(pins.AppSha256, 'Desktop.AppSha256'),
    UninstallerSha256: digest(pins.UninstallerSha256, 'Desktop.UninstallerSha256'),
    NoticeSha256: digest(pins.NoticeSha256, 'Desktop.NoticeSha256'),
  };
}

function requirePath(ctx, file) {
  if (!ctx.checkPath(file)) throw new Error(`Missing release path: ${win32.basename(file)}.`);
}

// Network children reach the network the way the person's shell does. Windows environment
// names are case-insensitive, so the upper-case names also find lower-case ones.
const proxyVariables = ['HTTPS_PROXY', 'HTTP_PROXY', 'ALL_PROXY', 'NO_PROXY'];

function pick(names, env = process.env) {
  return Object.fromEntries(names.filter(name => env[name]).map(name => [name, env[name]]));
}

function curl(ctx, args, timeout, run = ctx.run) {
  const file = win32.join(ctx.windows.systemDir, 'curl.exe');
  requirePath(ctx, file);
  return run(file, ['-q', '--fail', '--silent', '--show-error', '--proto', '=https', '--connect-timeout', '15', ...args], {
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
  if (!Number.isSafeInteger(target.size) || target.size <= 0 || target.size > maxJcodeSize) {
    throw new Error(`No pinned official Jcode executable size for Windows ${arch}.`);
  }
  // The SAIRN release site keeps a copy of each pinned official Jcode; Jcode's own release is the fallback.
  const urls = [`${cloudflareRelease}jcode/${tag}/${name}`, `https://github.com/${jcodeRepository}/releases/download/${tag}/${name}`];
  return { tag, name, urls, size: target.size, sha256: downloadHash, binarySha256 };
}

function upstreamJcodeVersion(value, tag) {
  const prefix = `jcode ${tag}`;
  return typeof value === 'string' && typeof tag === 'string' && tag.startsWith('v') && stableVersion.test(tag.slice(1)) &&
    (value === prefix || (value.startsWith(`${prefix} `) && /^[ -~]+$/.test(value.slice(prefix.length + 1))));
}

function windowsTarget(ctx, pin) {
  if (ctx.arch !== 'arm64' && ctx.arch !== 'x64') throw new Error('Windows release requires native ARM64 or x64.');
  const target = pin.targets[`windows-${ctx.arch}`];
  if (!target) throw new Error(`No Windows ${ctx.arch} package in this Skill release pin.`);
  return target;
}

function pinnedAsset(pin, asset) {
  return Object.freeze({
    name: asset.name, urls: Object.freeze(assetUrls(pin, asset.name)), size: asset.size, sha256: asset.sha256,
  });
}

function pinnedPlan(ctx, pin, target) {
  const { desktop } = target;
  const desktopPins = desktopReceiptPins({
    UninstallKey: desktop.uninstallKey, AppSha256: desktop.appSha256, UninstallerSha256: desktop.uninstallerSha256,
    NoticeSha256: desktop.noticeSha256,
  });
  const jcode = Object.freeze(upstreamJcodePin(ctx.arch, ctx.plan?.jcode));
  const plan = Object.freeze({
    arch: ctx.arch, version: pin.version, tag: `runtime-v${pin.version}`, jcode,
    assets: Object.freeze([pinnedAsset(pin, target.runtime), pinnedAsset(pin, desktop)]), desktopPins: Object.freeze(desktopPins),
  });
  releasePlans.add(plan);
  return plan;
}

// The version this Skill pins. Any target in the pin can be set up fresh or updated.
function pinnedRelease(ctx, pin = readPin()) {
  const target = windowsTarget(ctx, pin);
  const tag = `runtime-v${pin.version}`;
  return { version: pin.version, tag, notes: `${releasePage}/tag/${tag}`, plan: () => pinnedPlan(ctx, pin, target) };
}

function releasePlan(ctx, pin = readPin()) {
  return pinnedPlan(ctx, pin, windowsTarget(ctx, pin));
}

function assertHash(ctx, file, expected) {
  requirePath(ctx, file);
  if (ctx.hash(file) !== expected) throw new Error(`SHA-256 mismatch: ${win32.basename(file)}.`);
}

// A transfer under 1 KB/s for a minute is aborted and retried; curl discards a failed
// attempt's output first. An attempt may take 30 minutes, so a slow but moving download
// (the 124 MB Jcode needs 70 KB/s) is not cut off.
const transfer = ['--speed-limit', '1024', '--speed-time', '60', '--max-time', '1800', '--retry', '2', '--retry-all-errors'];
const transferTimeout = 3 * 1800_000 + 60_000;

function downloadProgress(component, source, cli, stderr = process.stderr) {
  const label = `${component} [${source}]`;
  let previous = -1;
  function write(text) {
    if (stderr.destroyed) return;
    try {
      stderr.write(text, error => {
        if (error && !stderr.listenerCount('error')) stderr.once('error', () => {});
      });
    } catch (error) {
      if (error.code !== 'EPIPE') throw error;
    }
  }
  return progress => {
    if (progress === previous) return;
    const failed = progress === 'failed';
    if (cli) {
      write(`SAIRN_UPDATE download=${component} source=${source} progress=${progress}\n`);
    } else if (stderr.isTTY) {
      const filled = Math.floor((failed ? previous : progress) / 5);
      const bar = '#'.repeat(filled).padEnd(20, '-');
      const value = failed ? 'failed' : `${String(progress).padStart(3)}%`;
      write(`\r${label} [${bar}] ${value}${failed || progress === 100 ? '\n' : ''}`);
    } else if (failed || Math.floor(progress / 25) !== Math.floor(previous / 25)) {
      write(`${label} ${failed ? 'failed' : `${progress}%`}\n`);
    }
    previous = progress;
  };
}

// Try each release location in order. A file is used only after it matches the pinned
// size and SHA-256, so a partial file from a failed location can never be accepted.
async function download(ctx, component, asset, destination) {
  if (ctx.checkPath(destination, { missing: true })) throw new Error('A release download destination already exists.');
  const size = String(asset.size);
  const args = ['--location', '--max-redirs', '4', '--proto-redir', '=https', ...transfer,
    '--max-filesize', size, '--write-out', '%{size_download}', '--output', destination, '--'];
  const cli = process.env.SAIRN_CLI_UPDATE === '1';
  const failures = [];
  for (const url of asset.urls) {
    if (failures.length) {
      try { fs.rmSync(destination, { force: true }); }
      catch { throw new Error(`Could not remove the failed ${component} download.`); }
    }
    const source = url.startsWith(cloudflareRelease) ? 'R2' : 'GitHub';
    const location = cli ? source : url;
    const report = downloadProgress(component, source, cli, ctx.stderr);
    report(0);
    const timer = setInterval(() => {
      let bytes;
      try { bytes = fs.statSync(destination, { throwIfNoEntry: false })?.size; } catch { return; }
      if (bytes !== undefined) report(Math.min(99, Math.floor(bytes * 100 / asset.size)));
    }, 200);
    let verified = false;
    try {
      const result = await curl(ctx, [...args, url], transferTimeout, ctx.runDownload);
      if (result.status !== 0) { failures.push(`${location} (curl exit ${result.status})`); continue; }
      if (result.stdout !== size) { failures.push(`${location} (size mismatch)`); continue; }
      if (!ctx.checkPath(destination, { missing: true }) || ctx.hash(destination) !== asset.sha256) {
        failures.push(`${location} (SHA-256 mismatch)`);
        continue;
      }
      verified = true;
      return url;
    } catch (error) {
      if (!error.processError || error.code !== 'ETIMEDOUT') throw error;
      failures.push(`${location} (download timed out)`);
    } finally {
      clearInterval(timer);
      report(verified ? 100 : 'failed');
    }
  }
  throw new Error(`Could not download ${asset.name} from any release location: ${failures.join(', ')}.`);
}

// The Worker runs any Jcode build, so a local jcode.exe that runs and reports a stable version is
// copied instead of downloading the pinned one ("Jcode is installed, use it"). A file that cannot
// be read, copied or run is skipped (a jcode on PATH is a user file); a partial copy is removed.
function reuseJcode(ctx, file, staged) {
  try {
    if (fs.statSync(file).size > maxJcodeSize) return null;
    fs.copyFileSync(file, staged, fs.constants.COPYFILE_EXCL);
    return jcodeVersionOutput(ctx, staged);
  } catch {}
  try { fs.rmSync(staged, { force: true, maxRetries: 3 }); } catch {}
  return null;
}

// `jcode vX.Y.Z[ detail]` from any official Jcode build; the tag is read from the output.
function jcodeVersionOutput(ctx, file) {
  const { status, stdout } = ctx.run(file, ['--no-update', '--no-selfdev', '--version'], { allowFailure: true });
  const tag = typeof stdout === 'string' ? /^jcode (v\S+)/.exec(stdout)?.[1] : undefined;
  if (status !== 0 || !upstreamJcodeVersion(stdout, tag)) throw new Error('Jcode did not report a stable version.');
  return { jcodeVersion: stdout, jcodeTag: tag };
}

// `jcode` lists local jcode.exe files to copy instead of downloading the pinned Jcode.
async function stageRelease(ctx, plan, { jcode = [] } = {}) {
  if (!releasePlans.has(plan) || plan.arch !== ctx.arch) throw new Error('Expected the validated release plan for this Windows architecture.');
  const root = win32.join(ctx.stage, 'release');
  const payload = win32.join(root, 'SAIRN');
  const bin = win32.join(payload, 'bin');
  ps(ctx, createStage, { SAIRN_RELEASE_STAGE: root, SAIRN_RELEASE_PAYLOAD: payload, SAIRN_RELEASE_BIN: bin }, 'create-stage');

  const [runtime, desktop] = plan.assets;
  const archive = win32.join(root, runtime.name);
  const desktopInstaller = win32.join(root, desktop.name);
  const stagedJcode = win32.join(bin, 'jcode.exe');
  await download(ctx, 'Runtime', runtime, archive);
  await download(ctx, 'Desktop', desktop, desktopInstaller);
  const zipError = ps(ctx, extractRuntime, { SAIRN_RELEASE_FILE: archive, SAIRN_RELEASE_BIN: bin }, 'extract-runtime');
  if (zipError) throw new Error(zipError);
  let reused = null;
  for (const file of jcode) if ((reused = reuseJcode(ctx, file, stagedJcode))) break;
  if (!reused) await download(ctx, 'Jcode', plan.jcode, stagedJcode);
  const staged = { ...(reused ?? jcodeVersionOutput(ctx, stagedJcode)), jcodeSha256: ctx.hash(stagedJcode) };
  const { desktopPins, tag: releaseTag, version } = plan;
  stagedDesktops.set(desktopPins, { root, arch: ctx.arch, desktopInstaller, version, releaseTag });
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
  }, 'desktop-receipt');
  if (!exists && evidence === 'absent') return false;
  if (!exists || evidence !== 'present') throw new Error('The existing Desktop path or per-user receipt is incomplete or differs from the release.');

  const app = win32.join(ctx.desktopDir, 'sairn-desktop.exe');
  const uninstaller = win32.join(ctx.desktopDir, 'uninstall.exe');
  assertHash(ctx, app, receipt.AppSha256);
  assertHash(ctx, uninstaller, receipt.UninstallerSha256);
  assertHash(ctx, win32.join(ctx.desktopDir, 'licenses', 'OFL-KaTeX.txt'), receipt.NoticeSha256);
  const productVersion = JSON.parse(ps(ctx, 'ConvertTo-Json -Compress -InputObject ([Diagnostics.FileVersionInfo]::GetVersionInfo($env:SAIRN_RELEASE_FILE).ProductVersion)', {
    SAIRN_RELEASE_FILE: app,
  }, 'desktop-version'));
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
    exit = ps(ctx, installNsis, params, 'install-desktop');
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
      throw new Error('Desktop installer did not produce a verified installation.');
    }
  } catch (error) { throw Object.assign(error, { installerExited: true }); }
  return win32.join(ctx.desktopDir, 'sairn-desktop.exe');
}

module.exports = { releasePlan, pinnedRelease, curl, proxyVariables, pick, stageRelease, verifyInstalledDesktop, installDesktop,
  readJcodeManifest, upstreamJcodePin, upstreamJcodeVersion, jcodeVersionOutput };
