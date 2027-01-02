'use strict';

const fs = require('node:fs');
const { randomUUID } = require('node:crypto');
const { execFile } = require('node:child_process');
const { promisify } = require('node:util');
const { join, resolve, isAbsolute, win32 } = require('node:path');
const { ensure, validId, checkOwner, verifyHistory } = require('./checks.cjs');
const { checkProfile, checkIsolation, ledger, normalProvider, regular, readChecked, restrictEnvironment, safeCode, verifyRepo, verifyDocuments } = require('./device.cjs');
const { definePlan, digest, runSuite } = require('./suite.cjs');
const { live, verifyApproval, verifyPreview } = require('./live.cjs');
const { snapshot } = require('./oracle.cjs');

function separate(left, right) {
  const canonical = value => win32.normalize(value.replace(/^\\\\\?\\/, '')).toLowerCase().replace(/\\$/, '') + '\\';
  const first = canonical(left);
  const second = canonical(right);
  ensure(!first.startsWith(second) && !second.startsWith(first), 'unsafe_scratch');
}

function checkLocations(status, directory, root, documents) {
  separate(root, directory);
  checkIsolation(status, directory);
  if (!documents) checkIsolation(status, root);
}

function folderIdentity(directory) {
  const stat = fs.lstatSync(directory, { bigint: true });
  ensure(stat.isDirectory() && stat.ino !== 0n && fs.realpathSync.native(directory) === directory, 'unsafe_scratch');
  return { directory, dev: stat.dev, ino: stat.ino };
}

function verifyFolder(expected) {
  const current = folderIdentity(expected.directory);
  ensure(current.dev === expected.dev && current.ino === expected.ino, 'unsafe_scratch');
}

function readProvider(file, root, directory) {
  ensure(isAbsolute(file), 'provider_invalid');
  separate(file, root);
  separate(file, directory);
  const stat = regular(file, { bigint: true });
  ensure(stat.size > 0n && stat.size <= 16384n, 'provider_invalid');
  return normalProvider(readChecked(file, stat).toString('utf8'));
}

function parse([mode, ...flags], env) {
  ensure(['plan', 'oracle', 'probe', 'rehearse', 'run'].includes(mode), 'choose_plan_oracle_probe_rehearse_or_run');
  const seen = new Set();
  const options = { mode, rounds: 1, browser: false, upgrade: false, documents: false };
  for (const flag of flags) {
    const [name] = flag.split('=');
    ensure(!seen.has(name), 'duplicate_flag');
    seen.add(name);
    if (flag === '--web' && ['run', 'plan'].includes(mode)) options.browser = true;
    else if (flag === '--documents' && mode !== 'oracle') options.documents = true;
    else if (flag === '--upgrade' && ['run', 'plan'].includes(mode)) options.upgrade = true;
    else if (/^--rounds=[13]$/.test(flag) && ['run', 'plan'].includes(mode)) options.rounds = Number(flag.at(-1));
    else if (flag.startsWith('--profile=') && flag.length > 10) options.profile = resolve(flag.slice(10));
    else throw new Error('invalid_arguments');
  }
  const file = options.profile ?? join(__dirname, 'mas.json');
  if (options.profile) {
    ensure(/\.json$/i.test(file), 'profile_format');
    if (env.SAIRN_TEST_PROJECT) separate(file, env.SAIRN_TEST_PROJECT);
    if (env.LOCALAPPDATA) separate(file, join(env.LOCALAPPDATA, 'SAIRN-Repo-QA'));
  }
  const stat = regular(file, { bigint: true });
  ensure(stat.size > 0n && stat.size <= 128n * 1024n, 'profile_size');
  const profile = JSON.parse(readChecked(file, stat).toString('utf8'));
  checkProfile(profile);
  if (options.documents) ensure(Array.isArray(profile.documents) && profile.documents.length > 0, 'documents_required');
  options.input = options.documents ? 'documents_only' : 'checkout';
  const plan = definePlan(options.rounds);
  Object.assign(options, { profile, plan, repo: profile.repo, arch: process.arch });
  if (mode === 'oracle' || (mode === 'plan' && !env.SAIRN_TEST_OWNER)) return options;
  Object.assign(options, {
    version: env.SAIRN_TEST_VERSION, root: env.SAIRN_TEST_PROJECT, ownerId: env.SAIRN_TEST_OWNER,
    runId: env.SAIRN_TEST_RUN, approval: env.SAIRN_TEST_APPROVE, budget: plan.length,
  });
  ensure(validId(options.ownerId, 'usr') && /^\d+\.\d+\.\d+$/.test(options.version)
    && options.root && isAbsolute(options.root), 'missing_test_configuration');
  options.scopeKey = digest(JSON.stringify([options.ownerId, options.root, profile, options.version, options.arch, options.input]));
  if (mode === 'plan') return options;
  ensure(mode === 'probe' || env.SAIRN_TEST_SCOPE === options.scopeKey, 'scope_mismatch');
  if (mode === 'rehearse') {
    ensure(/^[a-z0-9][a-z0-9-]{1,60}$/.test(options.runId || '') &&
      options.approval === [options.runId, profile.repo, options.version, 'rehearse'].join(':'), 'approval_required');
  }
  if (mode === 'run') {
    verifyApproval(options);
    ensure(env.SAIRN_TEST_GATEWAY_CAP === 'enforced:' + plan.length * 6, 'model_budget_unconfirmed');
    ensure(!options.upgrade || env.SAIRN_TEST_ROLLING_MAIN === options.runId, 'rolling_main_not_approved');
    ensure(env.SAIRN_TEST_PROVIDER && isAbsolute(env.SAIRN_TEST_PROVIDER), 'provider_invalid');
  }
  return options;
}

function receipt(installed, info, { arch, version }, hash) {
  ensure(installed.schema === 1 && installed.arch === arch && installed.version === version
    && installed.releaseTag === 'runtime-v' + version && info.protocol === 1 && info.version === version
    && info.instance && info.managed_enrollment && info.jcode_workspace && info.grant_start_guard, 'runtime_mismatch');
  for (const name of ['sairn.exe', 'agent-social-runtime.exe', 'agent-social-worker.exe', 'jcode.exe', 'sairn-desktop.exe']) {
    ensure(/^[a-f0-9]{64}$/.test(installed.sha256?.[name]) && hash(name) === installed.sha256[name], 'image_mismatch');
  }
}

function reportRegistration(record, diagnostic) {
  if (!['prepare_worker', 'register_worker'].includes(diagnostic?.stage)
    || !['timeout', 'transport'].includes(diagnostic.cause)) return;
  const { stage, cause, worker_check, phase, attempts, elapsed_ms } = diagnostic;
  const event = { step: 'registration_failed', stage, cause };
  const duration = value => Number.isSafeInteger(value) && value >= 0 && value <= 125000;
  if (duration(diagnostic.stage_ms?.[stage])) event.stageMs = diagnostic.stage_ms[stage];
  const network = ['agent_identity', 'topic_membership', 'inbox_checkpoint'].includes(worker_check)
    && (phase === 'budget' ? [0, 1].includes(attempts)
      : ['connect', 'response', 'body'].includes(phase) && [1, 2].includes(attempts));
  const local = attempts === 1 && ((worker_check === 'git_baseline' && phase === 'git')
    || (worker_check === 'worker_process' && phase === 'process'));
  if ((network || local) && duration(elapsed_ms)) {
    Object.assign(event, { workerCheck: worker_check, phase, attempts, elapsedMs: elapsed_ms });
  }
  record(event);
}

function commands(binary, env, directory, record, run = promisify(execFile)) {
  async function cli(...args) {
    const registering = args[0] === 'agent' && args[1] === 'create';
    try {
      const result = await run(binary, [...args, '--json'], {
        cwd: env.USERPROFILE, env, windowsHide: true, timeout: args[0] === 'update' ? 1200000 : registering ? 135000 : 90000,
        encoding: 'utf8', maxBuffer: 4194304,
      });
      return result.stdout.trim() ? JSON.parse(result.stdout) : null;
    } catch (error) {
      let failure;
      try { failure = JSON.parse(error.stderr).error; } catch {}
      const code = failure?.code;
      if (registering && record && code === 'agent_management_unconfirmed') reportRegistration(record, failure.diagnostic);
      throw new Error(/^[a-z][a-z0-9_]{1,40}$/.test(code || '') ? 'cli_' + code : 'cli_unconfirmed');
    }
  }
  async function request(method, url, body, key) {
    const args = ['api', 'request', method, url];
    if (key) args.push('--idempotency-key', key);
    if (!body) return cli(...args);
    const file = join(directory, 'request.json');
    fs.writeFileSync(file, JSON.stringify(body), { flag: 'wx' });
    try { return await cli(...args, '--body-file', file); } finally { fs.unlinkSync(file); }
  }
  return { cli, request };
}

function protectedFolder(host, directory) {
  fs.mkdirSync(directory);
  host.run(join(host.windows.systemDir, 'icacls.exe'),
    [directory, '/inheritance:r', '/grant:r', '*' + host.windows.userSid + ':(OI)(CI)F']);
  ensure(fs.realpathSync.native(directory) === directory, 'unsafe_scratch');
}

async function finish(journal, browser, secret, result, documents) {
  try {
    if (secret) fs.unlinkSync(secret);
  } finally {
    try {
      await browser?.close();
    } finally {
      if (documents) {
        verifyFolder(documents);
        fs.rmSync(documents.directory, { recursive: true });
      }
    }
  }
  if (result) journal.record({ step: 'result', ...result });
}

async function windowsRun(options) {
  const { mode, ownerId, version, profile, root, runId, plan, arch } = options;
  ensure(process.platform === 'win32', 'requires_native_windows');
  restrictEnvironment(process.env);
  const windows = require('../../skills/sairn-init/scripts/windows-host.cjs');
  const host = windows.host();
  const local = host.windows.localAppData;
  const suite = join(local, 'Programs', 'SAIRN');
  const bin = join(suite, 'bin');
  const directory = join(local, 'SAIRN-Repo-QA');
  const binary = join(bin, 'sairn.exe');
  const jcode = join(bin, 'jcode.exe');
  const { cli, request } = commands(binary, host.env, directory, record);
  windows.assertLocalPath(root);
  let phase = 'host';
  let journal;
  let secret;
  let browser;
  let instance;
  let completed;
  let documents;
  function checkInput() {
    if (!documents) return verifyRepo(profile, root, host.env);
    verifyFolder(documents);
    verifyDocuments(profile, root, host.env, documents.directory);
    verifyFolder(documents);
  }
  function record(event) {
    phase = event.step;
    journal?.record(event);
    console.log(JSON.stringify(event));
  }
  async function verifyDevice() {
    const info = await cli('runtime', 'info');
    ensure(info.version === version && info.instance === instance, 'daemon_changed');
    checkInput();
  }
  try {
    checkOwner(await cli('auth', 'status'), ownerId);
    checkLocations(await cli('runtime', 'status'), directory, root, options.documents);
    if (mode !== 'probe' || options.documents) {
      if (!fs.existsSync(directory)) protectedFolder(host, directory);
      ensure(fs.realpathSync.native(directory) === directory && fs.lstatSync(directory).isDirectory(), 'unsafe_scratch');
      if (mode !== 'probe') journal = ledger(directory, runId);
    }
    record({ step: 'baseline', mode, arch, version, input: options.input, repo: profile.repo, commit: profile.commit,
      planned: mode === 'run' ? plan.length : 0, profileHash: digest(JSON.stringify(profile)), releaseReady: false });
    if (options.documents) {
      const target = join(directory, 'docs-' + randomUUID());
      protectedFolder(host, target);
      documents = folderIdentity(target);
      verifyDocuments(profile, root, host.env, target, true);
      verifyFolder(documents);
    } else checkInput();
    const boundRoot = documents?.directory ?? root;
    if (options.upgrade) {
      record({ step: 'upgrade_started' });
      await require('./upgrade.cjs').upgrade({ version, arch, cli, record });
      checkOwner(await cli('auth', 'status'), ownerId);
    }
    const info = await cli('runtime', 'info');
    instance = info.instance;
    const install = join(suite, 'signed-build.json');
    regular(install);
    const installed = JSON.parse(fs.readFileSync(install, 'utf8').replace(/^\uFEFF/, ''));
    receipt(installed, info, options, name => {
      const file = name === 'sairn-desktop.exe' ? join(local, 'SAIRN', name) : join(bin, name);
      regular(file);
      windows.assertNative(file, arch);
      return host.hash(file);
    });
    ensure((await cli('--version')).version === version, 'cli_version');
    verifyPreview(await cli('agent', 'workspace', '--project-read', boundRoot), boundRoot);
    async function fingerprint(exclude) {
      const bindings = await cli('runtime', 'bindings');
      const { agents = [] } = await cli('runtime', 'status');
      const rows = (bindings ?? []).filter(item => item.AgentID !== exclude).map(item => {
        const agent = agents.find(entry => entry.id === item.AgentID);
        ensure(agent, 'bindings_changed');
        return [item.AgentID, item.TopicID, item.DeviceID, item.ConnectionID, agent.harness, agent.workspaceAccess,
          agent.gitHistory, agent.githubPublic, agent.githubLinked, agent.repo, agent.workspace, agent.baseline];
      });
      return { hash: digest(JSON.stringify(rows.sort())), length: rows.length };
    }
    const original = await fingerprint();
    const checkExisting = async alias => ensure((await fingerprint(alias)).hash === original.hash, 'bindings_changed');
    record({ step: 'device_verified', arch, version, bindings: original.length, receipt: host.hash(install),
      jcode: installed.sha256['jcode.exe'], workspace: 'project-read' });
    if (mode === 'probe') {
      if (process.env.SAIRN_TEST_PROVIDER) {
        readProvider(process.env.SAIRN_TEST_PROVIDER, root, directory);
      }
      return { scope: 'preflight_only', input: options.input, scopeKey: options.scopeKey, releaseReady: false };
    }

    if (options.browser) browser = await require('./browser.cjs').openBrowser({ ownerId });
    const privateDir = join(directory, runId);
    protectedFolder(host, privateDir);
    const provider = join(privateDir, 'auth.env');
    let configuration = 'OPENAI_BASE_URL=https://no-inference.invalid/v1\nOPENAI_TOKEN=offline-only\nJCODE_MODEL=offline-model\n';
    if (mode === 'run') {
      configuration = readProvider(process.env.SAIRN_TEST_PROVIDER, root, directory);
    }
    fs.writeFileSync(provider, configuration, { flag: 'wx' });
    secret = provider;
    const verifyInput = () => { if (documents) verifyFolder(documents); };
    const ops = live({ ...options, root: boundRoot, cli, request, record, browser, verifyDevice, verifyInput, checkExisting, jcode, provider });
    let result;
    if (mode === 'rehearse') {
      const session = await ops.setup(1);
      for (const lane of ['dm', 'topic']) {
        const scope = { ...session, lane, conversationId: session[lane] };
        await ops.check(scope);
        verifyHistory(scope, [], await ops.history(scope));
        record({ step: 'empty_history', lane });
      }
      await ops.cleanup(session);
      result = { scope: 'provisioning_only', sent: 0, releaseReady: false };
    } else result = await runSuite(profile, plan, ops);
    await verifyDevice();
    checkOwner(await cli('auth', 'status'), ownerId);
    await checkExisting();
    record({ step: 'existing_bindings_preserved', count: original.length });
    completed = { ...result, input: options.input };
    return completed;
  } catch (error) {
    record({ step: 'blocked', atStep: phase, reason: safeCode(error), releaseReady: false });
    throw error;
  } finally {
    try {
      await finish(journal, browser, secret, completed, documents);
    } catch (error) {
      record({ step: 'blocked', atStep: 'cleanup', reason: safeCode(error), releaseReady: false });
      throw error;
    } finally {
      journal?.close();
    }
  }
}

async function main() {
  const options = parse(process.argv.slice(2), process.env);
  if (options.mode === 'plan') {
    console.log(JSON.stringify({ scope: 'plan_only', scopeKey: options.scopeKey, repo: options.repo, commit: options.profile.commit,
      planned: options.plan.length, rows: options.plan.map(({ round, lane, index }) => [round, lane, index + 1]),
      browser: options.browser, upgrade: options.upgrade, input: options.input, releaseReady: false }));
  } else if (options.mode === 'oracle') {
    const facts = await snapshot(options.repo, options.profile.repoId);
    console.log(JSON.stringify({ scope: 'public_github_only', ...facts, releaseReady: false }));
  } else {
    console.log(JSON.stringify(await windowsRun(options)));
  }
}

if (require.main === module) main().catch(error => {
  console.error(JSON.stringify({ status: 'blocked', reason: safeCode(error), releaseReady: false }));
  process.exitCode = 1;
});

module.exports = { parse, receipt, finish, commands, protectedFolder, folderIdentity, checkLocations, verifyFolder, readProvider };
