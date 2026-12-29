'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { live, verifyPreview, verifyApproval } = require('./live.cjs');

const id = name => name + '_' + '1'.repeat(32);
const ownerId = id('usr');
const topicId = id('topic');
const agentId = id('agtc');
const deviceId = id('dev');
const topic = id('conv');
const dm = 'conv_' + '2'.repeat(32);
const repo = 'test/demo';
const root = 'C:\\Tests\\Sample';
const preview = { preview: true, workspace_mode: 'project', project_source: 'live', workspace_access: 'project-read', project_root: '\\\\?\\' + root };

test('requires owner, fresh run, exact approval and an explicit number of questions', () => {
  const input = { ownerId, version: '0.3.16', rounds: 1, runId: 'qa-1229', repo, budget: 6,
    approval: 'qa-1229:test/demo:0.3.16:6:cli:installed' };
  verifyApproval(input);
  for (const change of [{ runId: 'other' }, { budget: 5 }, { version: '0.3.17' }, { browser: true },
    { upgrade: true }, { repo: 'other/demo' }, { ownerId: 'test-human' }, { rounds: 3 }]) {
    assert.throws(() => verifyApproval({ ...input, ...change }));
  }
  verifyPreview(preview, root);
  assert.throws(() => verifyPreview({ ...preview, project_root: root + '2' }, root));
  assert.throws(() => verifyPreview({ ...preview, workspace_access: 'workspace-read' }, root));
});

function harness() {
  let alias;
  const calls = [];
  const approved = { ownerId, repo, root, jcode: 'test.exe', provider: 'auth.env', record() {}, verifyDevice() {} };
  const state = { approved, calls, other: false, drift: false, wrong: false };
  const owner = { actor: { type: 'human', id: ownerId }, user: { id: ownerId, status: 'active' } };
  let granted = false;
  let removed = false;
  let cleared = false;
  const current = () => ({ id: topicId, title: alias, owner_id: ownerId, participant: true, visibility: 'private', state: 'open',
    participant_count: state.other ? 2 : 1, participation_policy: 'private', conversation_id: topic, message_count: 0 });
  const room = () => ({ id: dm, other_agent_id: agentId, other_user_id: ownerId, can_send: true,
    can_clear: true, last_sequence: state.extra ? 1 : 0, cleared_through_sequence: cleared ? 0 : null });
  async function cli(...args) {
    const action = args.slice(0, 2).join(' ');
    calls.push(action);
    const flag = key => args[args.indexOf(key) + 1];
    switch (action) {
      case 'auth status': return owner;
      case 'agent workspace': return preview;
      case 'topic create': alias = flag('--title'); return current();
      case 'topic show': return current();
      case 'agent create':
        assert.equal(flag('--id'), alias);
        assert.equal(flag('--project-read'), root);
        return { ...preview, id: alias, device_id: deviceId, topic_id: topicId, connection_id: agentId,
          harness: 'jcode', registered: true, subscribed: true, agent_dm: true };
      case 'agent access':
        if (state.accessFails) throw new Error('grant_update_failed');
        assert.equal(flag('--id'), alias);
        assert.equal(flag('--github-public'), repo);
        granted = true;
        return { id: alias, workspace_access: 'project-read', github_public: repo };
      case 'runtime status': return { serving: true, managedInboxReadiness: true,
        agents: !alias || removed ? [] : [{ id: alias, inboxReady: true, online: true, status: 'ready',
          workspaceAccess: 'project-read', harness: 'jcode', githubPublic: granted ? repo : undefined }] };
      case 'runtime bindings': return !alias || removed ? [] : [{ AgentID: alias, TopicID: topicId, ConnectionID: agentId,
        DeviceID: state.drift ? id('usr') : deviceId }];
      case 'agent connections': return { items: removed || !alias ? [] : [{ id: agentId, name: alias, topic_id: topicId, device: { id: deviceId },
        discoverable: false, scopes: ['conversation.read', 'event.ack', 'event.read', 'message.send', 'topic.read'],
        expires_at: new Date(Date.now() + 86400000).toISOString() }], has_more: false };
      case 'agent remove': assert.equal(args[2], agentId); removed = true; return null;
      case 'topic delete': assert.equal(args[2], topicId); return current();
      case 'topic deleted': return { items: state.missing ? [] : [{ id: topicId, title: alias }], has_more: false };
      default: throw new Error('unexpected_cli');
    }
  }
  async function request(method, url, body, key) {
    calls.push(method + ' ' + url);
    if (url.endsWith('/agents?include_subscription=true')) return { items: [{ id: agentId, name: alias, owner: { user_id: ownerId },
      can_ask: true, can_dm: true, topic_bound: true, subscribed: true }] };
    if (url.endsWith('/clear')) { cleared = true; return { cleared_through_sequence: body.through_sequence }; }
    if (url.includes('/messages') && method === 'GET') return { items: [] };
    if (url.endsWith('/messages')) {
      assert.ok(key);
      assert.equal(body.request_reply_from, url.includes('/topics/') ? agentId : undefined);
      return { message_id: id('msg'), conversation_id: state.wrong ? 'wrong' : url.includes('/topics/') ? topic : dm,
        actor_id: ownerId, actor_type: 'human', payload: { text: body.text } };
    }
    return room();
  }
  state.ops = live({ ...approved, cli, request });
  return state;
}

test('new private scope only, rechecks binding before sending or deleting anything', async () => {
  const state = harness();
  const session = await state.ops.setup(1);
  assert.match(session.alias, /^e2e-[0-9a-f]{12}$/);
  for (const lane of ['topic', 'dm']) {
    const scope = { ...session, lane, conversationId: session[lane], text: 'question' };
    await state.ops.check(scope);
    assert.equal(await state.ops.send(scope), id('msg'));
    state.wrong = true;
    await assert.rejects(state.ops.send(scope), /receipt_unknown/);
    state.wrong = false;
  }
  state.drift = true;
  await assert.rejects(state.ops.cleanup(session), /binding_mismatch/);
  assert.ok(!state.calls.includes('agent remove'));
  state.drift = false;
  state.other = true;
  await assert.rejects(state.ops.cleanup(session), /topic_scope/);
  assert.ok(!state.calls.includes('topic delete'));
  state.other = false;
  state.extra = true;
  await assert.rejects(state.ops.cleanup(session), /unexpected_dm_activity/);
  assert.ok(!state.calls.some(call => call.endsWith('/clear')));
  state.extra = false;
  await state.ops.cleanup(session);
  assert.equal(state.calls.filter(call => call === 'agent remove').length, 1);
  assert.equal(state.calls.filter(call => call === 'topic delete').length, 1);
});

test('released partial setup cleans only the confirmed new Agent and its empty Topic', async () => {
  const state = harness();
  state.accessFails = true;
  await assert.rejects(state.ops.setup(1), /grant_update_failed/);
  assert.ok(state.calls.includes('agent remove'));
  assert.ok(state.calls.includes('topic delete'));
  assert.ok(!state.calls.some(call => call.endsWith('/clear')));
});

test('missing Topic deletion evidence is not a completed cleanup', async () => {
  const state = harness();
  const session = await state.ops.setup(1);
  state.missing = true;
  await assert.rejects(state.ops.cleanup(session), /delete_unconfirmed/);
});
