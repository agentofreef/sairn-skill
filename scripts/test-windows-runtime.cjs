const assert = require('node:assert/strict');
const { execFile, spawn } = require('node:child_process');
const { createHash } = require('node:crypto');
const { existsSync } = require('node:fs');
const { access, mkdir, mkdtemp, readFile, realpath, rm, writeFile } = require('node:fs/promises');
const { createServer } = require('node:http');
const { tmpdir } = require('node:os');
const { dirname, join, resolve } = require('node:path');
const { setTimeout: sleep } = require('node:timers/promises');
const { promisify } = require('node:util');
const { upstreamJcodeVersion } = require('../skills/sairn-init/scripts/windows-release.cjs');

const execute = promisify(execFile);
const id = (prefix, value) => `${prefix}_${value.toString(16).padStart(32, '0')}`;
const owner = id('usr', 1);
const peer = id('usr', 2);
const agent = id('agtc', 3);
const topic = id('topic', 4);
const otherAgent = id('agtc', 7);
const humanToken = `as_h_${'A'.repeat(43)}`;
const agentToken = `as_a_${'B'.repeat(42)}A`;
const deviceCode = `as_d_${'C'.repeat(42)}A`;
const providerToken = 'fixture-only';
const model = 'fixture-model';
const alias = 'windows-runtime-smoke';
const description = 'Reply to the Windows acceptance fixture';
const cursor = sequence => Buffer.from(`${agent}:${sequence}`).toString('base64url');
const policy = '42c97fd5-5e46-4d71-b039-e50e0673a996';
const generation = new Date(Date.now() - 60000).toISOString().replace(/\.\d{3}Z$/, 'Z');
const createdAt = new Date().toISOString();
const scopes = ['conversation.read', 'event.ack', 'event.read', 'message.send', 'topic.read'];
const types = ['topic.message.created', 'dm.agent.message.created'];
const user = { id: owner, display_name: 'Windows Smoke', email: 'smoke@example.invalid', status: 'active' };
const turns = [
  { lane: 'dm', sender: owner, prompt: '给我讲一下这个项目' },
  { lane: 'topic', sender: owner, prompt: 'Synthetic Windows topic: 主题\nsecond line', reply: 'WINDOWS_TOPIC_OK' },
  { lane: 'dm', sender: peer, prompt: 'Synthetic Windows peer DM: 私信\nwith "quotes"', reply: 'WINDOWS_PEER_DM_OK' },
  { lane: 'topic', sender: peer, prompt: 'Synthetic Windows peer mention: 参与者', reply: 'WINDOWS_PEER_TOPIC_OK' },
  { lane: 'topic', sender: otherAgent, prompt: 'Synthetic Windows Agent mention: 另一个助手', reply: 'WINDOWS_AGENT_TOPIC_OK' },
  { lane: 'topic', sender: owner, prompt: 'stale-topic-must-not-reach-model', reply: null },
].map((turn, index) => {
  const inTopic = turn.lane === 'topic';
  const peerDm = !inTopic && turn.sender === peer;
  const conversation = id('conv', inTopic ? 5 : peerDm ? 6 : 8);
  return { ...turn, event: id('evt', index + 1), source: id('msg', index * 2 + 1),
    conversation, peerDm, sequence: index + 1,
    messages: inTopic ? `/v1/topics/${topic}/messages` : `/v1/dm/${conversation}/messages`,
    accepted: false, leased: false, modelCalls: 0, posts: 0, receiptSent: false,
  };
});

function json(response, status, actor, data, headers = {}) {
  response.writeHead(status, { 'Content-Type': 'application/json', 'x-agent-social-actor': actor, ...headers });
  response.end(data === undefined ? undefined : JSON.stringify(data));
}

async function waitFor(label, condition, failures, timeout = 30000) {
  const deadline = Date.now() + timeout;
  do {
    if (failures.length) throw new Error(`Fixture rejected ${failures[0]}`);
    const result = await condition();
    if (result) return result;
    await sleep(200);
  } while (Date.now() < deadline);
  throw new Error(`Timed out: ${label}`);
}

async function main() {
  assert.equal(process.platform, 'win32');
  const [binArg, jcodeArg, version, jcodeSha256, architecture = process.arch, source = 'project'] = process.argv.slice(2);
  const folder = source === 'folder';
  const mode = folder ? 'project' : source;
  const permission = source === 'project' ? 'workspace-full' : 'workspace-read';
  const machine = { arm64: 0xaa64, x64: 0x8664 }[architecture];
  assert.ok(binArg && jcodeArg && version && machine && ['project', 'standalone'].includes(mode) && /^[a-f0-9]{64}$/i.test(jcodeSha256 ?? ''),
    'Usage: node test-windows-runtime.cjs BIN JCODE VERSION JCODE_SHA256 [arm64|x64] [project|folder|standalone]');
  const projectName = folder ? '松果' : '星桥';
  const entry = folder ? 'indexNotesByTag' : 'groupCalendarEventsByWeek';
  turns[0].reply = mode === 'standalone' ? '当前未关联项目，请指定仓库或文件夹。'
    : folder ? '松果把读书笔记整理成标签索引，入口是 src/main.js。' : '星桥把日历事件整理成每周日程，入口是 src/main.js。';
  const bin = resolve(binArg);
  const cliPath = join(bin, 'sairn.exe');
  const daemonPath = join(bin, 'agent-social-runtime.exe');
  const workerPath = join(bin, 'agent-social-worker.exe');
  const jcode = resolve(jcodeArg);
  const git = [process.env.ProgramW6432, process.env.ProgramFiles,
    process.env.LOCALAPPDATA && join(process.env.LOCALAPPDATA, 'Programs')]
    .filter(Boolean).map(root => join(root, 'Git', 'bin', 'git.exe')).find(path => existsSync(path));
  assert.ok(git, 'Expected a standard machine-wide or per-user Git for Windows install');
  for (const path of [cliPath, daemonPath, workerPath, jcode]) {
    const bytes = await readFile(path);
    assert.equal(bytes.toString('ascii', 0, 2), 'MZ');
    assert.equal(bytes.readUInt16LE(bytes.readUInt32LE(0x3c) + 4), machine, `Not Windows ${architecture}: ${path}`);
    if (path === jcode) {
      assert.equal(createHash('sha256').update(bytes).digest('hex'), jcodeSha256.toLowerCase());
    }
  }
  const root = await mkdtemp(join(tmpdir(), 'sairn-windows-runtime-'));
  const config = join(root, 'private config');
  const state = join(root, 'private runtime');
  const repo = join(root, '项目 with spaces');
  const provider = join(config, 'jcode.env');
  const failures = [];
  const requests = [];
  let workerPid;
  const status = { issued: false, bound: '', subscribed: false, revoked: false, offered: 0, checkpoint: 0, online: false };
  const topicRoute = `/v1/topics/${topic}`;
  const grantRoute = `/v1/agent/connections/${agent}`;
  const grant = () => ({ id: agent, name: alias, description, topic_id: topic, scopes, discoverable: false,
    expires_at: new Date(Date.now() + 3600000).toISOString(),
    ...(status.bound && { device: { id: status.bound, name: 'Fixture' } }),
    ...(status.subscribed && { subscription: { types, checkpoint_sequence: status.checkpoint } }),
  });
  const identity = { actor: { type: 'human', id: owner }, user };
  const route = async (request, response) => {
    const { pathname: path, searchParams } = new URL(request.url, 'http://localhost');
    const { method, headers } = request;
    if (requests.length === 12) requests.shift();
    requests.push(`${method} ${path}`);
    const current = turns[status.checkpoint];
    let payload = '';
    for await (const chunk of request) payload += chunk;
    const body = payload ? JSON.parse(payload) : null;
    assert.notEqual(path, '/v1/models', 'Model discovery must stay in the Worker relay');
    if (path === '/v1/chat/completions') {
      assert.equal(method, 'POST');
      assert.equal(headers.authorization, `Bearer ${providerToken}`);
      assert.equal(headers['x-agent-social-expect-actor'], undefined);
      assert.ok(![humanToken, agentToken, '# Session Context', 'uncommitted host canary']
        .some(marker => payload.includes(marker)));
      assert.ok(current?.leased && current.reply);
      assert.equal(current.modelCalls, 0);
      assert.equal(body.model, model);
      assert.ok(body.stream);
      const tools = (body.tools || []).map(tool => tool.function.name).sort();
      assert.deepEqual(tools, current.sender !== owner ? [] : permission === 'workspace-full'
        ? ['agentgrep', 'bash', 'read', 'write'] : ['agentgrep', 'bash', 'read']);
      const last = body.messages.at(-1);
      const requestMessage = body.messages.findLast(message => message.role === 'user');
      const text = typeof requestMessage.content === 'string' ? requestMessage.content : requestMessage.content.map(part => part.text).join('');
      assert.equal(text.includes('"workspace":{'), current.sender === owner);
      if (current.sender === owner) {
        assert.ok(text.includes(`"mode":${JSON.stringify(mode)}`));
        assert.equal(text.includes('"project_source":"folder"'), folder);
        assert.ok(text.includes(`"access":${JSON.stringify(permission)}`));
      }
      assert.ok(text.includes(`"request":${JSON.stringify(current.prompt)}`) &&
        text.includes(`"introduction":${JSON.stringify(description)}`), 'The UTF-8 request or introduction changed in transport');
      assert.ok(Number.isInteger(workerPid));
      const commandLine = await inspectProcesses(workerPid, 'jcode.exe', 'CommandLine');
      assert.match(commandLine, /\brun --json -- sairn-prompt-ref-[a-f0-9]{32}\b/);
      assert.ok(!payload.includes('sairn-prompt-ref-'), 'Opaque launch references must not reach the provider');
      assert.ok(![current.prompt.split('\n')[0], description, humanToken, agentToken, providerToken]
        .some(marker => commandLine.includes(marker)), 'Private message or credential on command line');
      let tool;
      if (current === turns[0]) {
        const inspect = (id, file) => ({ index: 0, id, type: 'function', function: {
          name: file ? 'read' : 'agentgrep',
          arguments: JSON.stringify(file ? { file_path: file } : { mode: 'find', path: '.', paths_only: true }),
        } });
        if (last.role === 'user') {
          tool = inspect('list_root');
        } else if (last.tool_call_id === 'list_root') {
          const entries = last.content.replaceAll('\\', '/');
          assert.ok(entries.includes('Agent.md'));
          assert.equal(entries.includes('README.md'), mode === 'project');
          assert.equal(entries.includes('src/main.js'), mode === 'project');
          assert.ok(!['untouched.txt', '.env', '.git/', 'credentials.json'].some(name => entries.includes(name)));
          tool = inspect('read_guide', 'Agent.md');
        } else if (last.tool_call_id === 'read_guide') {
          assert.ok(last.content.includes(description));
          assert.ok(last.content.includes(mode === 'standalone' ? '未关联项目' : folder ? '文件夹快照' : '已关联项目'));
          if (mode === 'project') tool = inspect('read_overview', 'README.md');
        } else if (last.tool_call_id === 'read_overview') {
          assert.ok(last.content.includes(projectName));
          tool = inspect('read_source', 'src/main.js');
        } else {
          assert.equal(last.tool_call_id, 'read_source');
          assert.ok(last.content.includes(entry));
        }
      } else {
        assert.equal(last.role, 'user');
      }
      if (!tool) current.modelCalls++;
      const delta = tool ? { role: 'assistant', tool_calls: [tool] } : { role: 'assistant', content: current.reply };
      response.writeHead(200, { 'Content-Type': 'text/event-stream' });
      const chunk = { id: 'chatcmpl-arm64', object: 'chat.completion.chunk', model,
        choices: [{ index: 0, delta, finish_reason: tool ? 'tool_calls' : 'stop' }] };
      return response.end(`data: ${JSON.stringify(chunk)}\n\ndata: [DONE]\n\n`);
    }
    if (method === 'POST' && path === '/v1/auth/device') {
      assert.equal(headers.authorization, undefined);
      return json(response, 201, 'anonymous', { device_code: deviceCode, user_code: 'ABCD-EF23',
        verification_uri: 'https://example.invalid/activate', expires_in: 25, interval: 1 });
    }
    if (method === 'POST' && path === '/v1/auth/device/token') {
      assert.equal(headers.authorization, undefined);
      assert.deepEqual(body, { device_code: deviceCode });
      return json(response, 200, 'human', { token: humanToken, user, expires_at: new Date(Date.now() + 3600000).toISOString() });
    }
    const actor = headers.authorization === `Bearer ${humanToken}` ? 'human'
      : status.issued && headers.authorization === `Bearer ${agentToken}` ? 'agent' : 'anonymous';
    if (actor === 'anonymous' || (actor === 'human' && status.revoked)) {
      return json(response, 401, 'anonymous', { error: { code: 'unauthorized' } }, { 'x-agent-social-error-code': 'unauthorized' });
    }
    assert.equal(headers['x-agent-social-expect-actor'], actor);
    const ok = data => json(response, 200, actor, data);
    const empty = () => json(response, 204, actor);
    if (method === 'DELETE' && path === '/v1/auth/session' && actor === 'human') { status.revoked = true; return empty(); }
    if (method === 'GET' && (path === '/v1/me' || path === '/v1/agent/status')) {
      return ok(actor === 'human' ? identity : { actor: { type: 'agent', id: agent, topic_id: topic, scopes } });
    }
    if (method === 'GET' && path === topicRoute) {
      return ok({ id: topic, state: 'open', participant: true, conversation_id: id('conv', 5),
        participation_updated_at: generation, message_deletion_revision: 3 });
    }
    if (actor === 'human') {
      if (method === 'POST' && path === '/v1/topics') {
        assert.match(headers['idempotency-key'], /^[\x21-\x2b\x2d-\x7e]{1,128}$/);
        assert.deepEqual(body, { title: '读书会', description: '', type: 'discussion', visibility: 'private', participation_policy: 'private' });
        return json(response, 201, actor, { ...body, id: topic, conversation_id: id('conv', 5), state: 'open', participant: true });
      }
      if (method === 'POST' && path === '/v1/agent/connections') {
        assert.ok(!status.issued && headers['idempotency-key']);
        assert.deepEqual(body, { name: alias, description, topic_id: topic, scopes });
        status.issued = true;
        return json(response, 201, actor, { ...grant(), token: agentToken });
      }
      if (method === 'GET' && path === '/v1/agent/connections') return ok({ items: status.issued ? [grant()] : [], has_more: false });
      if (method === 'PUT' && path === `${grantRoute}/device`) {
        assert.ok(status.issued && !status.bound && /^dev_[0-9a-f]{32}$/.test(body.device_id));
        assert.equal(body.work_path, undefined);
        status.bound = body.device_id;
        return ok({ id: status.bound, name: body.device_name });
      }
      if (method === 'POST' && path === `${grantRoute}/subscription`) {
        assert.ok(status.issued && !status.subscribed);
        assert.deepEqual([...body.types].sort(), [...types].sort());
        status.subscribed = true;
        return empty();
      }
      if (method === 'GET' && path === `${topicRoute}/mentions`) return ok({ items: [{ id: agent, type: 'agent' }] });
    } else {
      if (method === 'GET' && path === '/v1/agent/events/status') {
        return ok({ subscribed: status.subscribed, types, checkpoint: cursor(status.checkpoint), checkpoint_sequence: status.checkpoint,
          expired_through: 0, webhook_configured: false });
      }
      if (method === 'GET' && path === '/v1/agent/events') {
        assert.equal(searchParams.get('pull_only'), 'true');
        assert.equal(searchParams.get('cursor'), cursor(status.checkpoint));
        const next = current && status.checkpoint < status.offered ? current : null;
        const items = !next ? [] : [{ event_id: next.event, sequence: next.sequence, created_at: createdAt,
          version: '1.0', recipient: { user_id: owner }, type: types[Number(next.lane === 'dm')],
          data: { conversation_id: next.conversation, message_id: next.source, ...(next.lane === 'topic'
            ? (next.reply ? { topic_id: topic, reply_requested_from: agent } : { topic_id: topic })
            : { target_agent_id: agent, ...(next.peerDm && { peer_user_id: peer, membership_since: generation }) }) } }];
        return ok({ items, next_cursor: cursor(status.checkpoint + items.length), has_more: false, retry_pending: false });
      }
      if (method === 'PUT' && path === '/v1/agent/runtime/heartbeat') {
        assert.equal(body.device_id, status.bound);
        assert.equal(headers['x-agent-social-runtime-features'], 'agent-dm');
        status.online = body.active;
        return ok({ status: 'recorded' });
      }
      if (method === 'GET' && path === `${topicRoute}/agents/${agent}/reply-policy`) return ok({ configured: true, defaulted: true, mode: 'passive', revision: policy });
      if (current && status.checkpoint < status.offered) {
        const { lane, sender, conversation, source, event, sequence, reply, peerDm } = current;
        const message = { message_id: source, conversation_id: conversation, sequence: sequence * 2 - 1,
          actor_id: sender, payload: { text: current.prompt },
          ...(sender === otherAgent
            ? { actor_type: 'agent', principal_user_id: owner, authorship: 'agent_sent' }
            : { actor_type: 'human', principal_user_id: sender, authorship: 'human_authored' }),
          ...(lane === 'topic' && { reply_request: { id: agent, type: 'agent' } }),
          ...(peerDm && { membership_since: generation }) };
        if (method === 'GET' && path === `${current.messages}/${source}`) { assert.ok(reply); return ok(message); }
        if (path === `/v1/agent/events/${event}/ack` && method === 'POST') {
          assert.equal(searchParams.get('pull_only'), 'true');
          if (body.stage === 'accepted') { assert.ok(reply && !current.accepted); current.accepted = true; }
          else {
            assert.equal(body.stage, 'processed');
            assert.ok(!current.leased && Boolean(reply) === current.receiptSent);
            status.checkpoint++;
          }
          return empty();
        }
        if (path === `/v1/agent/events/${event}/reply-preparation`) {
          assert.ok(current.accepted);
          if (method === 'PUT') assert.equal(current.leased, searchParams.get('renew') === 'true');
          else assert.ok(method === 'DELETE' && current.leased && current.receiptSent);
          current.leased = method === 'PUT';
          return empty();
        }
        if (path === current.messages && method === 'POST') {
          assert.ok(current.leased && !current.receiptSent);
          assert.equal(current.modelCalls, 1);
          assert.equal(headers['idempotency-key'], `runtime-${event}`);
          assert.equal(headers['x-agent-social-grant-start'], peerDm ? generation : undefined);
          assert.deepEqual(body, { text: reply, reply_to: source, ...(lane === 'topic'
            && { reply_policy_guard: { revision: policy, message_deletion_revision: 3 } }) });
          if (++current.posts === 1 && peerDm) return json(response, 503, actor);
          current.receiptSent = true;
          return json(response, 201, actor, { ...message, message_id: id('msg', sequence * 2), sequence: sequence * 2,
            actor_type: 'agent', actor_id: agent, principal_user_id: owner, authorship: 'agent_sent', reply_to: source,
            payload: { text: reply }, ...(peerDm && { membership_since: generation }) });
        }
      }
    }
    if (method === 'GET' && path === '/v1/mobile/changes') return ok({ items: [], cursor: 'initial', has_more: false });
    if (method === 'GET' && path === '/v1/messages/recent') return ok({ threads: [] });
    if (method === 'GET' && ['/v1/topics', '/v1/dm', '/v1/friends', '/v1/me/inbox', '/v1/conversations/reply-preparations'].includes(path)) {
      return ok({ items: [], has_more: false, pending_count: 0 });
    }
    return json(response, 404, actor, { error: { code: 'not_found' } }, { 'x-agent-social-error-code': 'not_found' });
  };
  const server = createServer((request, response) => route(request, response).catch(error => {
    const assertion = error.stack?.match(/test-windows-runtime\.cjs:(\d+:\d+)/)?.[1];
    failures.push(`${request.method} ${request.url.split('?')[0]} (${error.code || error.name}${assertion ? ` at ${assertion}` : ''})`);
    response.destroy();
  }));
  await new Promise((ready, reject) => server.listen(0, '127.0.0.1', ready).once('error', reject));
  const base = `http://127.0.0.1:${server.address().port}`;
  const env = { ...process.env, AGENT_SOCIAL_API_URL: base, AGENT_SOCIAL_CONFIG_DIR: config, AGENT_SOCIAL_DAEMON_STATE_DIR: state };
  delete env.AGENT_SOCIAL_TOKEN;
  delete env.AGENT_SOCIAL_AGENT_ONLY;
  const cli = async (args, override) => {
    const output = await execute(cliPath, [...args, '--json'], { env: { ...env, ...override }, timeout: 100000, windowsHide: true });
    assert.ok(![humanToken, agentToken, deviceCode].some(token => (output.stdout + output.stderr).includes(token)));
    return JSON.parse(output.stdout);
  };
  const powerShell = join(process.env.SystemRoot, 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe');
  const inspectProcesses = async (parentPid, name, field) => {
    const query = `@(Get-CimInstance Win32_Process -Filter 'ParentProcessId = ${parentPid} AND Name = "${name}"' | Where-Object CommandLine -Match ' run ' | ForEach-Object ${field}) -join ','`;
    const { stdout } = await execute(powerShell, ['-NoProfile', '-NonInteractive', '-Command', query], { timeout: 8000, windowsHide: true });
    return stdout.trim();
  };
  const workers = async daemon => (await inspectProcesses(daemon.pid, 'agent-social-worker.exe', 'ProcessId'))
    .split(',').filter(Boolean).map(Number);
  const gone = pid => {
    try { process.kill(pid, 0); return false; } catch (error) { if (error.code === 'ESRCH') return true; throw error; }
  };
  let daemon;
  let daemonDone;
  let diagnostics = '';
  try {
    for (const [path, expected] of [[daemonPath, `agent-social-runtime ${version}`], [workerPath, `agent-social-worker ${version}`]]) {
      const { stdout } = await execute(path, ['--version'], { windowsHide: true, timeout: 10000 });
      assert.equal(stdout.trim(), expected, `Wrong version: ${path}`);
    }
    const jcodeVersion = await execute(jcode, ['--no-update', '--no-selfdev', '--version'], { windowsHide: true, timeout: 10000 });
    // Any Jcode build may run (0.2.57); JCODE_SHA256 only proves which file was tested.
    const reported = jcodeVersion.stdout.trim();
    assert.ok(upstreamJcodeVersion(reported, /^jcode (v\S+)/.exec(reported)?.[1]), 'Jcode did not report a stable version');
    assert.equal((await cli(['version'])).version, version);
    daemon = spawn(daemonPath, ['serve'], { env, stdio: ['ignore', 'ignore', 'pipe'], windowsHide: true });
    daemon.stderr.on('data', chunk => { diagnostics = (diagnostics + chunk).slice(-5000); });
    daemonDone = new Promise((ready, reject) => daemon.once('close', ready).once('error', reject));
    const info = await waitFor('private Daemon IPC', async () => {
      try { return await cli(['runtime', 'info']); } catch (error) { if (daemon.exitCode !== null) throw error; return null; }
    }, failures, 10000);
    assert.equal(info.pid, daemon.pid);
    assert.equal(info.version, version);
    assert.equal(info.protocol, 1);
    assert.equal(info.managed_enrollment, true, 'Daemon does not advertise managed enrollment');
    assert.equal(info.jcode_workspace, true, 'Daemon does not advertise Windows Jcode workspace tools');
    const duplicate = join(root, 'never opened');
    await assert.rejects(execute(daemonPath, ['serve', '--state-dir', duplicate], { env, timeout: 5000, windowsHide: true }),
      error => typeof error.code === 'number' && /holds the machine lock/.test(error.stderr));
    await assert.rejects(access(duplicate), { code: 'ENOENT' });
    console.log(`PASS: Windows ${architecture} CLI/Daemon/Worker ${version}, Jcode ${reported}, IPC v1, machine singleton.`);

    assert.equal((await cli(['auth', 'login'])).user.id, owner);
    const created = await cli(['topic', 'create', '--title', '读书会', '--visibility', 'private']);
    assert.equal(created.id, topic);
    assert.equal(created.visibility, 'private');
    console.log('PASS: Human sign-in and private Topic creation through the CLI and Daemon.');
    await mkdir(repo);
    await writeFile(provider, `OPENAI_BASE_URL=${base}/v1\nOPENAI_TOKEN=${providerToken}\nJCODE_MODEL=${model}\n`, { flag: 'wx' });
    const projectGit = (...args) => execute(git, ['-C', repo, '-c', 'core.hooksPath=NUL', ...args], {
      env: { ...env, GIT_CONFIG_GLOBAL: 'NUL', GIT_CONFIG_NOSYSTEM: '1' }, windowsHide: true, timeout: 10000,
    });
    await writeFile(join(repo, 'known.txt'), 'committed baseline');
    await mkdir(join(repo, 'src'));
    await writeFile(join(repo, 'README.md'), `# ${projectName}\n${folder ? '整理读书笔记' : '整理日历事件'}`);
    await writeFile(join(repo, 'src', 'main.js'), `export const main = data => ${entry}(data);`);
    if (folder) {
      await writeFile(join(repo, '.gitignore'), 'untouched.txt\n');
      await writeFile(join(repo, '.env'), 'not for import');
      await writeFile(join(repo, 'credentials.json'), 'not for import');
    } else {
      await projectGit('init', '-b', 'main', '--template=');
      await projectGit('add', 'known.txt', 'README.md', 'src/main.js');
      await projectGit('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '--no-gpg-sign', '-m', 'Fixture baseline');
      await writeFile(join(repo, 'README.md'), 'uncommitted host canary');
    }
    await writeFile(join(repo, 'untouched.txt'), 'uncommitted host canary');
    const args = ['agent', 'create', '--id', alias, '--topic-id', topic, '--description', description,
      '--jcode', jcode, '--jcode-env-file', provider];
    const projectArgs = folder ? [...args, '--folder', repo] : [...args, '--repo', repo, '--baseline', 'main'];
    await assert.rejects(cli(projectArgs), error => JSON.parse(error.stderr).error.code === 'invalid_usage');
    if (folder) {
      const filtered = join(root, 'filtered');
      await mkdir(filtered);
      await writeFile(join(filtered, '.env'), 'not for import');
      for (const [path, code] of [[filtered, 'folder_snapshot_empty'], [config, 'workspace_storage_overlap'],
        [state, 'workspace_storage_overlap'], [process.env.USERPROFILE, 'project_too_broad'], [resolve(root, '/'), 'project_too_broad']]) {
        await assert.rejects(cli([...args, '--workspace-read', '--folder', path]), error => JSON.parse(error.stderr).error.code === code);
      }
    } else {
      await assert.rejects(cli([...args, '--workspace-read', '--folder', repo]), error => JSON.parse(error.stderr).error.code === 'folder_in_repository');
    }
    const preview = await cli(['agent', 'workspace']);
    assert.equal(preview.workspace_mode, 'standalone');
    assert.equal(preview.workspace_access_required, true);
    assert.equal(preview.workspace_access, null);
    assert.ok(!status.issued);
    args.push(`--${permission}`);
    projectArgs.push(`--${permission}`);
    const enrolled = await cli(mode === 'project' ? projectArgs : args);
    assert.ok(enrolled.registered && enrolled.subscribed && enrolled.agent_dm);
    assert.equal(enrolled.connection_id, agent);
    assert.equal(enrolled.workspace_mode, mode);
    assert.equal(enrolled.workspace_access, permission);
    await assert.rejects(cli(mode === 'project' ? args : projectArgs), error => {
      const failure = JSON.parse(error.stderr).error;
      return failure.code === 'agent_project_mismatch' && failure.diagnostic.workspace_mode === (mode === 'project' ? 'standalone' : 'project');
    });
    assert.equal(await realpath(dirname(enrolled.workspace)), await realpath(state));
    const guide = await readFile(join(enrolled.workspace, 'Agent.md'), 'utf8');
    for (const detail of [description, mode === 'project' ? '项目副本' : '未关联项目', permission === 'workspace-full' ? '读写' : '只读']) {
      assert.ok(guide.includes(detail), `Agent.md missing ${detail}`);
    }
    await assert.rejects(access(join(repo, 'Agent.md')), { code: 'ENOENT' });
    if (folder) {
      assert.equal(enrolled.project_source, 'folder');
      assert.equal(enrolled.snapshot_files, 3);
      assert.equal(enrolled.snapshot_reused, false);
      assert.ok(guide.includes('文件夹快照'));
      await assert.rejects(access(join(repo, '.git')), { code: 'ENOENT' });
      await assert.rejects(access(join(enrolled.workspace, '.env')), { code: 'ENOENT' });
      await assert.rejects(access(join(enrolled.workspace, 'credentials.json')), { code: 'ENOENT' });
      await writeFile(join(repo, 'README.md'), 'changed after enrollment');
    }
    if (mode === 'project') {
      assert.equal(await readFile(join(enrolled.workspace, 'known.txt'), 'utf8'), 'committed baseline');
    } else {
      await assert.rejects(access(join(enrolled.workspace, 'known.txt')), { code: 'ENOENT' });
    }
    await assert.rejects(access(join(enrolled.workspace, 'untouched.txt')), { code: 'ENOENT' });
    await waitFor('Worker heartbeat', () => status.online, failures);
    const initialWorkers = await workers(daemon);
    assert.equal(initialWorkers.length, 1, 'Expected one Worker child');
    const [firstWorker] = initialWorkers;
    workerPid = firstWorker;
    console.log(`PASS: saved Human login, grant, device, subscription, separate Git worktree, private Daemon child, ${permission}.`);

    status.offered = turns.length - 1;
    await waitFor('Owner DM, Topic and peer DM processed ACKs', () => status.checkpoint === status.offered, failures, 120000);
    for (const turn of turns.slice(0, -1)) {
      assert.equal(turn.modelCalls, 1);
      assert.equal(turn.posts, turn.peerDm ? 2 : 1);
    }
    console.log(`PASS: first owner DM (${source}): ${turns[0].prompt} → ${turns[0].reply}`);
    console.log('PASS: default Topic replies for owner, peer and other Agent; no tools for non-owners. Lost DM receipt retried with the same key and one model run.');

    await cli(['agent', 'pause', '--id', alias]);
    await waitFor('Worker exited on pause', () => gone(firstWorker), failures);
    await rm(join(enrolled.workspace, 'Agent.md'));
    const revoked = await cli(['agent', 'access', '--id', alias, '--revoke']);
    assert.equal(revoked.workspace_access_revoked, true);
    const restored = await cli(['agent', 'access', '--id', alias, '--mode', permission]);
    assert.equal(restored.workspace_access, permission);
    const bindings = await cli(['runtime', 'bindings']);
    assert.ok(bindings.some(item => item.AgentID === alias && item.ConnectionID === enrolled.connection_id && item.DeviceID === enrolled.device_id));
    status.offered = turns.length;
    await cli(['agent', 'resume', '--id', alias]);
    await waitFor('ignored undirected Topic event ACK on resume', () => status.checkpoint === turns.length, failures);
    assert.equal(await readFile(join(enrolled.workspace, 'Agent.md'), 'utf8'), guide);
    assert.equal(turns.at(-1).modelCalls, 0);
    assert.equal(turns.at(-1).posts, 0);
    const resumedWorkers = await workers(daemon);
    assert.equal(resumedWorkers.length, 1, 'Expected one resumed Worker child');
    const [resumedWorker] = resumedWorkers;
    assert.notEqual(resumedWorker, firstWorker);
    await cli(['auth', 'logout']);
    assert.ok(status.revoked);
    await assert.rejects(cli(['auth', 'status']), error => JSON.parse(error.stderr).error.code === 'unauthenticated');

    assert.ok(!gone(resumedWorker), 'Worker exited before its owning Daemon');
    assert.ok(daemon.kill());
    await daemonDone;
    await waitFor('Worker killed with owning Daemon', () => gone(resumedWorker), failures, 10000);
    assert.ok(![providerToken, ...turns.map(turn => turn.prompt.split('\n')[0])]
      .some(marker => diagnostics.includes(marker)), 'Private message or credential in Daemon logs');
    console.log('PASS: pause/resume, durable checkpoint, undirected event not sent to model, Human logout, no orphan Worker.');
  } catch (error) {
    if (diagnostics) console.error(diagnostics.replaceAll(humanToken, '[redacted]').replaceAll(agentToken, '[redacted]'));
    if (requests.length) console.error(`Last fixture requests:\n${requests.join('\n')}`);
    if (error.stderr && error.stderr.includes('"error"')) {
      try {
        const { code, diagnostic } = JSON.parse(error.stderr).error;
        console.error(`CLI failure: ${code}, step: ${diagnostic?.stage}, cause: ${diagnostic?.cause}`);
      } catch {}
    }
    throw error;
  } finally {
    if (daemon && daemon.exitCode === null && daemon.signalCode === null) daemon.kill();
    if (daemonDone) await daemonDone;
    server.close();
    server.closeAllConnections();
    await rm(root, { recursive: true, force: true, maxRetries: 5 });
  }
}

main().catch(error => { console.error(error.message.replaceAll(humanToken, '[redacted]').replaceAll(agentToken, '[redacted]')); process.exitCode = 1; });
