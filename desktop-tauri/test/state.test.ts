import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { DesktopIPC, Request, SendRequest, TopicPublish } from '../src/ipc';
import { activePreparations, agent, canLinkProject, settingsRoster, workspaceConfig, workspaceModes, type AgentWorkspace, type Settings } from '../src/model';
import { Desktop, isOnline, localWorkspace } from '../src/state';
import { topicPosts } from '../src/topic-model';

const humanId = `usr_${'1'.repeat(32)}`;
const ownerId = `usr_${'2'.repeat(32)}`;
const agentId = `agtc_${'3'.repeat(32)}`;
const peerDM = `conv_${'4'.repeat(32)}`;
const humanDM = `conv_${'5'.repeat(32)}`;
const topicId = `topic_${'6'.repeat(32)}`;
const topicConversation = `conv_${'7'.repeat(32)}`;
const promptId = `msg_${'8'.repeat(32)}`;
const sentId = `msg_${'9'.repeat(32)}`;
const revision = 'test-session';
const grant = '2026-12-05T09:00:00.000001Z';
const nextGrant = '2026-12-05T09:00:00.000002Z';
const denied = { status: 404, code: 'not_found' };
const offline = { status: 502, code: 'network_error' };
const page = (items: unknown[]) => ({ items, has_more: false });
const account = { actor: { type: 'human', id: humanId }, user: { id: humanId, display_name: 'A human' } };
const exactDM = { id: peerDM, other_user_id: ownerId, other_agent_id: agentId, other_display_name: 'Agent peer',
  membership_since: grant, can_send: true, other_agent_status: 'online', unread_count: 1 };
const otherDM = { id: humanDM, other_user_id: ownerId, other_display_name: 'Human peer', can_send: true };
const topic = { id: topicId, conversation_id: topicConversation, title: 'Private topic', participant: true, state: 'open', visibility: 'private' };
const device = { id: agentId, name: 'Agent peer', expires_at: '2100-12-05T12:00:00Z' };
const localAgent = { ...device, device: { id: `dev_${'a'.repeat(32)}`, name: 'Laptop' }, work_path: '/cloud/untrusted' };
const localSettings: Settings = { name: 'Local Agent', introduction: '', newMessages: 'topic-policy', replyPolicy: 'automatic', lazyLoading: true, contextMessages: 0 };
const workspace: AgentWorkspace = { alias: 'local_agent', deviceId: localAgent.device.id, path: '/local/My Files/worktree-local_agent',
  mode: 'project', access: 'read-only', harness: 'jcode', revision: '9007199254740992', available: true, capability: 'full' };
const updatedWorkspace: AgentWorkspace = { ...workspace, access: 'workspace-full', revision: '9007199254740993' };
const liveProject: AgentWorkspace = { ...updatedWorkspace, mode: 'live', access: 'project-read', path: '/Projects/Local notes' };
const unlinked: AgentWorkspace = { ...workspace, mode: 'unlinked', projectOnly: true, available: false };
const inspector = (local = workspace) => ({ settings: { [agentId]: localSettings }, workspaces: { [agentId]: local } });
const lastTurn = { id: '06f8fb7e-ad3d-4387-8747-18cdeef9829d', at: '2026-12-06T10:03:04.123456Z', outcome: 'failed',
  stage: 'model', code: 'MODEL_RATE_LIMITED', httpStatus: 429, toolCount: 0, elapsedMs: 304, retrySafe: false, model: 'gpt-4o-mini' } as const;
const prompt = (conversation: string) => ({ conversation_id: conversation, message_id: promptId, sequence: 1,
  actor_id: humanId, actor_name: 'A human', actor_type: 'human', payload: { text: 'Read this first.' } });
const sent = (conversation: string, text: string) => ({ ...prompt(conversation), message_id: sentId, sequence: 2, payload: { text } });
const preparation = () => page([{ message_id: promptId, agent_id: agentId, agent_name: 'Agent peer', expires_at: new Date(Date.now() + 60_000).toISOString() }]);
const discussionPage = (fields = {}) => ({ topic: { ...topic, unread_count: 2 }, head_sequence: 9,
  items: [prompt(topicConversation)], previous_cursor: '', next_cursor: '', ...fields });
const inboxItem = { message_id: promptId, topic_id: topicId, topic_title: topic.title, actor_type: 'human', actor_name: 'Human peer',
  preview: 'Read this first.', created_at: grant };
const emptyInbox = { ...page([]), pending_count: 0 };
const inboxThread = (messageId = promptId) => ({ view: 'thread', message_id: messageId }) as const;

function deferred<Value = unknown>() {
  let resolve!: (value: Value) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<Value>((onValue, onError) => { resolve = onValue; reject = onError; });
  return { promise, resolve, reject };
}

function fixture(overrides: Partial<Record<Request['op'], (request: Request) => unknown>> = {}) {
  const calls: Request[] = [];
  const saved = new Map([[`sairn.denied-rooms.${revision}`, '[]']]);
  const storage = {
    getItem: (key: string) => saved.get(key) ?? null,
    setItem: (key: string, value: string) => { saved.set(key, value); },
    removeItem: (key: string) => { saved.delete(key); },
  };
  const ipc: DesktopIPC = async request => {
    calls.push(request);
    const override = overrides[request.op];
    if (override) return override(request);
    switch (request.op) {
      case 'session': return { revision, version: '0.1.76' };
      case 'account': return account;
      case 'topics': return 'id' in request ? topic : page([topic]);
      case 'dms': return page([exactDM, otherDM]);
      case 'contacts': return page([]);
      case 'settings': return {};
      case 'devices': return page([device]);
      case 'preparations': return preparation();
      case 'history': return page([prompt(request.kind === 'topic' ? topicConversation : request.id)]);
      case 'topic_discussion': return discussionPage({ root: prompt(topicConversation), items: [] });
      case 'unread': return { unread_count: 1 };
      case 'inbox': return emptyInbox;
      case 'sync': case 'logout': case 'shell_ready': return null;
      default: throw new Error(`Unexpected operation ${request.op}`);
    }
  };
  const relaunch = () => new Desktop(ipc, storage);
  return { desktop: relaunch(), calls, overrides, relaunch, storage, saved };
}

test('social management checks request IDs and never removes a different contact on a bad receipt', async () => {
  const requestId = `freq_${'c'.repeat(32)}`;
  const { desktop, calls } = fixture({
    contacts: () => page([{ id: ownerId, display_name: 'Other', friendship: 'incoming', request_id: requestId }]),
    manage_social: () => ({ user_id: humanId, friendship: 'none' }),
    people_search: () => page([{ type: 'human', id: ownerId, display_name: 'Other', friendship: 'none' },
      { type: 'agent', id: agentId, display_name: 'Agent', friendship: 'none' }]),
  });
  await desktop.refresh();
  assert.equal(desktop.get().contacts[0].requestId, requestId);
  assert.deepEqual((await desktop.findPeople('Other')).items.map(item => item.id), [ownerId]);
  await assert.rejects(desktop.manageSocial({ action: 'decline_friend', id: ownerId, request_id: requestId }));
  assert.equal(desktop.get().contacts.length, 1);
  assert.deepEqual(calls.at(-1), { op: 'manage_social', action: 'decline_friend', id: ownerId, request_id: requestId, revision });
});

test('confirmed deletion removes the active topic and history; a late result cannot affect a new session', async () => {
  const { desktop, overrides } = fixture({ manage_social: () => ({ topic_id: topicId, confirmed: true }) });
  await desktop.refresh();
  desktop.select('topic', topicId);
  await desktop.loadHistory(desktop.get().topics[0]);
  overrides.topics = () => page([]);
  await desktop.manageSocial({ id: topicId, action: 'delete_topic' });
  assert.equal(desktop.get().topics.length, 0);
  assert.equal(desktop.get().histories[topicId], undefined);
  assert.equal(desktop.get().selected.topic, undefined);
  await desktop.refresh();
  const pending = deferred();
  overrides.manage_social = () => pending.promise;
  const restoring = desktop.manageSocial({ id: topicId, action: 'restore_topic' });
  overrides.session = () => ({ revision: null, version: '0.3.9' });
  await desktop.refresh();
  assert.equal(desktop.get().phase, 'guest');
  pending.resolve({ topic_id: topicId, confirmed: true });
  await assert.rejects(restoring);
  assert.equal(desktop.get().account, undefined);
});

async function workspaceFixture(local = workspace) {
  const client = fixture({ devices: () => page([localAgent]), settings: () => inspector(local) });
  await client.desktop.refresh();
  client.desktop.selectDevice(agentId);
  const current = () => client.desktop.get().settings?.workspaces?.[agentId];
  const expected = current();
  assert.ok(expected);
  return { ...client, current, expected };
}

test('opening a folder sends the current binding, never a path or a grant', async () => {
  const { desktop, calls, expected, overrides } = await workspaceFixture();
  overrides.open_workspace = () => null;
  assert.equal(await desktop.openWorkspace(agentId, expected), '');
  assert.deepEqual(calls.filter(request => request.op === 'open_workspace' || request.op === 'workspace_access'), [
    { op: 'open_workspace', revision, id: agentId, device_id: workspace.deviceId, alias: workspace.alias, expected_revision: workspace.revision },
  ]);
  overrides.open_workspace = () => { throw { status: 503, code: 'folder_unavailable' }; };
  assert.equal(await desktop.openWorkspace(agentId, expected), 'workspaceOpenFailed');
  overrides.open_workspace = () => { throw { status: 409, code: 'workspace_changed' }; };
  assert.equal(await desktop.openWorkspace(agentId, expected), 'workspaceVerifyOnline');
  assert.equal(desktop.selectedWorkspace(agentId), undefined);
  assert.doesNotMatch(JSON.stringify(desktop.get()), /worktree-local_agent/);
});

test('if a folder disappeared since the last refresh, keep copying and revocation but stop offering grants', async () => {
  const { desktop, current, expected, overrides } = await workspaceFixture(updatedWorkspace);
  overrides.open_workspace = () => { throw { status: 409, code: 'agent_worktree_unavailable' }; };
  assert.equal(await desktop.openWorkspace(agentId, expected), 'workspaceUnavailable');
  assert.deepEqual(current(), { ...updatedWorkspace, available: false });
  assert.deepEqual(workspaceModes(current()!), []);
});

test('a refresh during folder opening cannot leave a missing directory open for new grants', async () => {
  const { desktop, calls, current, expected, overrides } = await workspaceFixture();
  const opening = deferred();
  overrides.open_workspace = () => opening.promise;
  const result = desktop.openWorkspace(agentId, expected);
  await desktop.refresh();
  assert.deepEqual(current(), expected);
  opening.reject({ status: 409, code: 'agent_worktree_unavailable' });
  assert.equal(await result, 'workspaceUnavailable');
  assert.deepEqual(current(), { ...expected, available: false });
  assert.equal(await desktop.changeWorkspaceAccess(agentId, current()!, 'workspace-full'), 'workspaceChanged');
  assert.equal(calls.some(request => request.op === 'workspace_access'), false);
});

test('a delayed missing directory response does not disable a replacement or a newer revision', async () => {
  for (const latest of [updatedWorkspace, { ...workspace, path: '/new/worktree-local_agent' }]) {
    const { desktop, current, expected, overrides } = await workspaceFixture();
    const opening = deferred();
    overrides.open_workspace = () => opening.promise;
    const result = desktop.openWorkspace(agentId, expected);
    overrides.settings = () => inspector(latest);
    await desktop.refresh();
    opening.reject({ status: 409, code: 'agent_worktree_unavailable' });
    assert.equal(await result, 'workspaceChanged');
    assert.deepEqual(current(), latest);
  }
});

test('missing, stale and deselected workspaces never dispatch an open request', async () => {
  const { desktop, calls, current, expected } = await workspaceFixture({ ...workspace, available: false });
  assert.equal(await desktop.openWorkspace(agentId, expected), 'workspaceUnavailable');
  assert.equal(await desktop.openWorkspace(agentId, { ...expected, available: true }), 'workspaceChanged');
  await desktop.refresh();
  assert.equal(await desktop.openWorkspace(agentId, expected), 'workspaceChanged');
  desktop.selectDevice();
  assert.equal(await desktop.openWorkspace(agentId, current()!), 'workspaceChanged');
  assert.equal(calls.some(request => request.op === 'open_workspace'), false);
});

test('only the local inspector supplies workspace data, independent of legacy settings and cloud work_path', () => {
  assert.doesNotMatch(JSON.stringify(agent(localAgent)), /untrusted|workPath/);
  assert.equal(agent({ ...localAgent, revoked_at: true }), undefined);
  assert.equal(agent({ ...localAgent, device: { id: localAgent.device.id } })?.device?.id, localAgent.device.id);
  assert.deepEqual(settingsRoster(inspector().settings), { items: inspector().settings, hidden: [] });
  assert.deepEqual(settingsRoster({ [agentId]: { ...localSettings, path: '/private', workspace } }).items, inspector().settings);
  const windows = { ...workspace, mode: 'standalone', path: 'C:\\Users\\Demo User\\副本', capability: 'none' } as const;
  const decoded = settingsRoster({ ...inspector(), workspaces: { [agentId]: { ...windows, token: 'private' }, bad: workspace } });
  assert.deepEqual(decoded.workspaces, { [agentId]: windows });
  assert.deepEqual(decoded.items, inspector().settings);
  assert.deepEqual(workspaceModes(windows), []);
  const upgraded = { ...windows, capability: 'full', access: 'read-only' } as const;
  assert.deepEqual(workspaceModes(upgraded), ['workspace-read', 'workspace-full']);
  assert.deepEqual(workspaceModes({ ...upgraded, path: `\\\\?\\${windows.path}` }), ['workspace-read', 'workspace-full']);
  assert.deepEqual(workspaceModes({ ...upgraded, path: '\\\\server\\share' }), []);
  assert.deepEqual(workspaceModes({ ...upgraded, harness: 'codex' }), []);
  assert.deepEqual(workspaceModes({ ...upgraded, available: false }), []);
  assert.deepEqual(workspaceModes(workspace), ['workspace-read', 'workspace-full']);
  assert.deepEqual(workspaceModes({ ...workspace, harness: 'codex' }), ['workspace-read']);
  assert.deepEqual(workspaceModes({ ...workspace, capability: 'read' }), ['workspace-read']);
  for (const invalid of [{ deviceId: 'bad' }, { alias: 'Bad.alias' }, { path: 'relative' }, { path: '/a\n/b' },
    { path: '/a\u202e/b' }, { access: 'read-write' }, { harness: 'unknown' }, { mode: 'other' }, { available: 1 },
    { capability: 'all' }, { revision: 4 }, { revision: '01' }, { revision: '-1' }, { revision: '18446744073709551616' }]) {
    assert.deepEqual(settingsRoster({ ...inspector(), workspaces: { [agentId]: { ...workspace, ...invalid } } }).workspaces, {});
  }
  assert.throws(() => settingsRoster({ ...inspector(), workspaces: [] }));
  assert.throws(() => settingsRoster({ ...inspector(), settings: null }));
  assert.throws(() => settingsRoster({ workspaces: inspector().workspaces }));
});

test('live project and unlinked inspector states cannot become private worktree permissions', () => {
  for (const local of [liveProject, { ...liveProject, available: false, projectOnly: true }, unlinked]) {
    const decoded = settingsRoster(inspector(local)).workspaces?.[agentId];
    assert.deepEqual(decoded, local);
    assert.deepEqual(workspaceModes(decoded!), []);
    assert.equal(canLinkProject(decoded!), local.mode === 'unlinked');
  }
  for (const invalid of [
    { ...liveProject, access: 'workspace-full' }, { ...liveProject, harness: 'codex' }, { ...liveProject, mode: 'standalone' },
    { ...liveProject, projectOnly: 'true' }, { ...workspace, projectOnly: true }, { ...unlinked, available: true },
    { ...unlinked, path: '/not/a/placeholder' }, { ...unlinked, access: 'workspace-read' },
  ]) {
    assert.deepEqual(settingsRoster({ ...inspector(), workspaces: { [agentId]: invalid } }).workspaces, {});
  }
});

test('live project opt-in sends the absolute root alongside the existing CAS and checks the changed inspector', async () => {
  for (const [before, path, after] of [
    [{ ...workspace, access: 'workspace-full' }, liveProject.path, liveProject],
    [{ ...workspace, mode: 'standalone' }, `${liveProject.path}/`, liveProject],
    [unlinked, liveProject.path, { ...liveProject, projectOnly: true }],
    [{ ...workspace, path: 'C:\\Kit\\worktree-local_agent' }, 'C:\\Local files\\项目', { ...liveProject, path: '\\\\?\\C:\\Local files\\项目' }],
    [{ ...workspace, path: 'C:\\Kit\\worktree-local_agent' }, 'c:/Local files/项目/', { ...liveProject, path: '\\\\?\\C:\\Local files\\项目' }],
  ] as const) {
    const { desktop, calls, expected, overrides, current } = await workspaceFixture(before);
    assert.equal(canLinkProject(expected), true);
    overrides.workspace_access = () => ({ id: expected.alias, workspace_access: 'project-read' });
    overrides.settings = () => inspector(after);
    assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'project-read', path), '');
    assert.deepEqual(current(), after);
    assert.deepEqual(calls.filter(request => request.op === 'workspace_access'), [
      { op: 'workspace_access', revision, id: agentId, alias: expected.alias, expected_revision: expected.revision, mode: 'project-read', projectRoot: path },
    ]);
  }
});

test('live project opt-in refuses unsupported agents, ambiguous paths and stale or offline bindings without a write', async () => {
  for (const invalid of [{ harness: 'codex' }, { capability: 'read' }, { capability: 'none' }, { available: false }] as const) {
    const { desktop, expected, calls } = await workspaceFixture({ ...workspace, ...invalid });
    assert.equal(canLinkProject(expected), false);
    assert.ok(await desktop.changeWorkspaceAccess(agentId, expected, 'project-read', liveProject.path));
    assert.ok(!calls.some(request => request.op === 'workspace_access'));
  }
  const { desktop, calls, current, expected, overrides } = await workspaceFixture();
  for (const path of [undefined, '', '/', 'C:\\', '~/docs', 'C:relative', 'C:\\Docs', '\\\\server\\share', '/wrong/../dir', '/dir\nmore', '/dir\u202eother']) {
    assert.ok(await desktop.changeWorkspaceAccess(agentId, expected, 'project-read', path));
  }
  assert.ok(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-read', liveProject.path));
  await desktop.refresh();
  assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'project-read', liveProject.path), 'workspaceChanged');
  overrides.inbox = () => { throw offline; };
  await desktop.refresh();
  assert.equal(await desktop.changeWorkspaceAccess(agentId, current()!, 'project-read', liveProject.path), 'workspaceOffline');
  assert.ok(!calls.some(request => request.op === 'workspace_access'));
});

test('a rejected live directory reloads the prior permissions without retrying or keeping a draft path', async () => {
  const { desktop, expected, overrides, calls, current } = await workspaceFixture(updatedWorkspace);
  overrides.workspace_access = () => { throw { status: 400, code: 'agent_workspace_invalid' }; };
  assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'project-read', liveProject.path), 'workspaceInvalidProject');
  assert.deepEqual(current(), updatedWorkspace);
  assert.doesNotMatch(JSON.stringify(desktop.get()), /Local notes/);
  assert.equal(calls.filter(request => request.op === 'workspace_access').length, 1);
});

test('live project access needs the matching receipt and verified new root, revision and binding', async () => {
  const receipt = { id: workspace.alias, workspace_access: 'project-read' };
  for (const [response, after] of [
    [{ ...receipt, workspace_access: 'workspace-read' }, liveProject], [receipt, { ...liveProject, available: false }],
    [receipt, { ...liveProject, path: '/another/project' }], [receipt, { ...liveProject, alias: 'other' }],
    [receipt, { ...liveProject, deviceId: `dev_${'b'.repeat(32)}` }], [receipt, { ...liveProject, revision: workspace.revision }],
    [receipt, { ...liveProject, projectOnly: true }], [receipt, { ...liveProject, capability: 'none' }],
  ] as const) {
    const { desktop, overrides, expected, calls } = await workspaceFixture();
    overrides.workspace_access = () => response;
    overrides.settings = () => inspector(after);
    assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'project-read', liveProject.path), 'workspaceUnconfirmed');
    assert.equal(calls.filter(request => request.op === 'workspace_access').length, 1);
  }
});

test('live projects cannot open or switch to worktree grants and can be revoked even when missing', async () => {
  for (const restored of [workspace, { ...workspace, mode: 'standalone', available: false } as const, unlinked]) {
    for (const available of [true, false]) {
      const { desktop, expected, calls, current, overrides } = await workspaceFixture({ ...liveProject, available, projectOnly: restored.projectOnly });
      assert.equal(await desktop.openWorkspace(agentId, expected), 'workspaceUnavailable');
      assert.ok(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-full'));
      assert.ok(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-read'));
      assert.ok(await desktop.changeWorkspaceAccess(agentId, expected, 'read-only', expected.path));
      overrides.workspace_access = () => ({ id: expected.alias, workspace_access: 'read-only' });
      overrides.settings = () => inspector({ ...restored, revision: '9007199254740994' });
      assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'read-only'), '');
      assert.equal(current()?.mode, restored.mode);
      if (restored.projectOnly) {
        assert.equal(await desktop.openWorkspace(agentId, current()!), 'workspaceUnavailable');
        assert.ok(await desktop.changeWorkspaceAccess(agentId, current()!, 'workspace-read'));
        assert.ok(await desktop.changeWorkspaceAccess(agentId, current()!, 'workspace-full'));
      }
      assert.deepEqual(calls.filter(request => request.op === 'workspace_access' || request.op === 'open_workspace'), [
        { op: 'workspace_access', revision, id: agentId, alias: expected.alias, expected_revision: expected.revision, mode: 'read-only' },
      ]);
    }
  }
});

test('live project revocation does not confirm a different checkout, restored rights or a changed project-only binding', async () => {
  for (const after of [{ ...workspace, path: '/other' }, updatedWorkspace, unlinked]) {
    const { desktop, expected, overrides } = await workspaceFixture(liveProject);
    overrides.workspace_access = () => ({ id: expected.alias, workspace_access: 'read-only' });
    overrides.settings = () => inspector({ ...after, revision: '9007199254740994' });
    assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'read-only'), 'workspaceUnconfirmed');
  }
});

test('the local inspector decodes only bounded turn evidence, independently of workspace grants', () => {
  const project = (evidence: unknown, inboxReady: unknown = false) => settingsRoster({ ...inspector(), workspaces: {
    [agentId]: { ...workspace, inboxReady, lastTurn: evidence, stderr: 'private output' },
  } }).workspaces?.[agentId];
  assert.deepEqual(project({ ...lastTurn, body: 'private output', path: '/secret' }), { ...workspace, inboxReady: false, lastTurn });
  assert.equal(project(undefined, true)?.inboxReady, true);
  assert.deepEqual(project(undefined, 'true'), workspace);
  assert.deepEqual(agent({ ...localAgent, inboxReady: true, lastTurn }), agent(localAgent));
  const untrusted = project({ ...lastTurn, code: 'private output', model: 'sk-secret-key-should-not-appear', httpStatus: 710 });
  assert.equal(untrusted?.lastTurn?.code, 'UNKNOWN');
  assert.equal(untrusted?.lastTurn?.model, undefined);
  assert.equal(untrusted?.lastTurn?.httpStatus, undefined);
  const tool = { ...lastTurn, stage: 'tool', httpStatus: 200 };
  for (const code of ['TOOL_CALL_INVALID', 'TOOL_CALL_IDENTITY_INVALID', 'TOOL_CALL_DUPLICATE', 'TOOL_CALL_LIMIT',
    'TOOL_ARGUMENTS_INVALID', 'TOOL_NAME_INVALID', 'TOOL_BATCH_UNSUPPORTED']) {
    const failure = { ...tool, code };
    assert.deepEqual(project({ ...failure, callId: 'private id', name: 'private tool', arguments: 'private input' })?.lastTurn, failure);
    assert.equal(project({ ...failure, httpStatus: undefined, retrySafe: true })?.lastTurn, undefined);
  }
  assert.equal(project({ ...tool, code: 'TOOL_NAME_INVALID: private tool' })?.lastTurn?.code, 'UNKNOWN');
  for (const fields of [{ id: 'private output' }, { at: '2026-02-30T12:00:00Z' }, { at: '2026-12-06' }, { outcome: 'pending' },
    { outcome: 'success' }, { stage: 'complete' }, { stage: 'private output' }, { toolCount: -1 }, { elapsedMs: 1.2 }, { retrySafe: 'true' }]) {
    assert.deepEqual(project({ ...lastTurn, ...fields }), { ...workspace, inboxReady: false });
  }
  const success = { id: lastTurn.id, at: '2026-12-07T10:00:00+00:00', outcome: 'success', stage: 'complete', toolCount: 1, elapsedMs: 950, retrySafe: false };
  assert.deepEqual(project(success)?.lastTurn, success);
  for (const fields of [{ code: 'MODEL_TIMEOUT' }, { httpStatus: 500 }, { toolCount: 65536 }, { retrySafe: true }]) {
    assert.equal(project({ ...success, ...fields })?.lastTurn, undefined);
  }
  assert.equal(project({ ...lastTurn, retrySafe: true })?.lastTurn, undefined);
  const unsent = { ...lastTurn, code: 'MODEL_CONNECTION_FAILED', httpStatus: undefined, retrySafe: true };
  assert.equal(project(unsent)?.lastTurn?.retrySafe, true);
  assert.equal(project({ ...unsent, toolCount: 1 })?.lastTurn, undefined);
});

test('workspace permission confirmation tracks configuration changes, not inbox or private turn updates', () => {
  const config = workspaceConfig(workspace);
  assert.deepEqual(workspaceConfig({ ...workspace, inboxReady: false, lastTurn }), config);
  assert.deepEqual(workspaceConfig({ ...workspace, inboxReady: true }), config);
  assert.notDeepEqual(workspaceConfig({ ...workspace, revision: updatedWorkspace.revision }), config);
  assert.notDeepEqual(workspaceConfig({ ...workspace, access: 'workspace-full' }), config);
});

test('private turn details only retain public model names recognized by the Runtime', () => {
  const projected = (model: string) => settingsRoster(inspector({ ...workspace, lastTurn: { ...lastTurn, model } }))
    .workspaces?.[agentId].lastTurn;
  for (const model of ['gpt-6.2-sol', 'gpt-4o', 'gpt-4o-mini', 'gpt-5', 'gpt-5-mini', 'deepseek-chat']) {
    assert.equal(projected(model)?.model, model);
  }
  for (const model of ['user/private/folder', 'credential:synthetic-token', 'gpt-4o:secret', 'private-output', 'unknown']) {
    const turn = projected(model);
    assert.equal(turn?.model, undefined);
    assert.equal(turn?.code, 'MODEL_RATE_LIMITED');
  }
});

test('reply evidence never survives a stale roster, lost binding or new session, even with delayed IPC', async () => {
  const local = { ...workspace, inboxReady: true, lastTurn };
  const { desktop, current, overrides, saved } = await workspaceFixture(local);
  assert.deepEqual(current(), local);
  overrides.sync = overrides.inbox = () => { throw offline; };
  await desktop.refresh();
  assert.deepEqual(current(), workspace, 'offline folder access is independent of current reply evidence');
  overrides.sync = () => ({ synced_at: new Date().toISOString() });
  await desktop.refresh();
  assert.deepEqual(current(), local);
  overrides.devices = () => page([{ ...localAgent, revoked_at: grant }]);
  await desktop.refresh();
  assert.equal(current(), undefined);
  overrides.devices = () => page([localAgent]);
  const read = deferred();
  const started = deferred<void>();
  overrides.settings = () => { started.resolve(); return read.promise; };
  const refresh = desktop.refresh();
  await started.promise;
  overrides.session = () => ({ revision: 'another-owner', version: 'test' });
  overrides.settings = () => inspector();
  await desktop.refresh();
  read.resolve(inspector(local));
  await refresh;
  assert.deepEqual(current(), workspace);
  assert.doesNotMatch(JSON.stringify([...saved]), /gpt-4o-mini|RATE_LIMITED|06f8fb7e|inboxReady/);
});

test('workspace data requires a matching, active device and disappears on local read failure or removal', async () => {
  const { desktop, current, overrides, saved } = await workspaceFixture();
  assert.equal(localWorkspace(desktop.get(), desktop.get().devices[0]), current());
  assert.doesNotMatch(JSON.stringify(desktop.get()), /untrusted/);
  assert.ok(Array.from(saved.values()).every(value => !value.includes(workspace.path)));
  for (const fields of [{ device: undefined }, { device: { ...localAgent.device, id: `dev_${'b'.repeat(32)}` } },
    { expires_at: grant }, { expires_at: 'unknown' }, { revoked_at: grant }]) {
    overrides.devices = () => page([{ ...localAgent, ...fields }]);
    await desktop.refresh();
    assert.equal(current(), undefined);
    assert.doesNotMatch(JSON.stringify(desktop.get()), /worktree-local_agent/);
  }
  overrides.devices = () => page([localAgent]);
  overrides.settings = () => { throw offline; };
  await desktop.refresh();
  assert.equal(desktop.get().workspaceLoadFailed, true);
  assert.equal(current(), undefined);
  assert.deepEqual(desktop.get().settings?.items[agentId], localSettings);
  overrides.settings = () => inspector();
  await desktop.refresh(true);
  assert.deepEqual(current(), workspace);
  overrides.remove_agent = () => { throw offline; };
  await desktop.deviceAction({ op: 'remove_agent', id: agentId });
  await desktop.refresh();
  assert.equal(current(), undefined);
  overrides.devices = () => page([]);
  overrides.settings = () => ({ settings: {}, workspaces: inspector().workspaces });
  assert.equal(await desktop.checkDeviceRemoval(agentId), 'unconfirmed');
  assert.equal(current(), undefined);
  overrides.devices = () => page([localAgent]);
  overrides.settings = () => inspector();
  await desktop.checkDeviceRemoval(agentId);
  assert.deepEqual(current(), workspace);
  overrides.remove_agent = () => null;
  await desktop.deviceAction({ op: 'remove_agent', id: agentId });
  await desktop.refresh();
  assert.equal(current(), undefined);
});

test('an unavailable path is still local-only and never falls back to another connection or the cloud', async () => {
  const unavailable = { ...workspace, available: false };
  const { desktop, current, overrides } = await workspaceFixture(unavailable);
  assert.equal(localWorkspace(desktop.get(), desktop.get().devices[0])?.path, workspace.path);
  assert.doesNotMatch(JSON.stringify(desktop.get()), /untrusted/);
  const otherId = `agtc_${'b'.repeat(32)}`;
  overrides.settings = () => ({ settings: inspector().settings, workspaces: {
    [otherId]: { ...unavailable, path: '/wrong-connection' },
    [agentId]: { ...unavailable, deviceId: `dev_${'c'.repeat(32)}`, path: '/wrong-device' },
  } });
  await desktop.refresh();
  assert.equal(current(), undefined);
  assert.doesNotMatch(JSON.stringify(desktop.get()), /untrusted|wrong-connection|wrong-device|worktree-local_agent/);
});

test('legacy read-only grants nothing until explicitly changed to workspace-read', async () => {
  const local = { ...workspace, harness: 'codex', capability: 'read' } as const;
  const { desktop, current, calls, overrides } = await workspaceFixture(local);
  await desktop.refresh(true);
  const expected = current()!;
  assert.equal(expected.access, 'read-only');
  assert.deepEqual(workspaceModes(expected), ['workspace-read']);
  assert.ok(!calls.some(request => request.op === 'workspace_access'));
  overrides.workspace_access = () => ({ id: local.alias, workspace_access: 'workspace-read' });
  overrides.settings = () => inspector({ ...local, access: 'workspace-read', revision: updatedWorkspace.revision });
  assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-read'), '');
  assert.equal(current()?.access, 'workspace-read');
  assert.equal(await desktop.changeWorkspaceAccess(agentId, current()!, 'workspace-full'), 'workspaceChanged');
  assert.deepEqual(calls.filter(request => request.op === 'workspace_access'), [
    { op: 'workspace_access', revision, id: agentId, alias: local.alias, expected_revision: local.revision, mode: 'workspace-read' },
  ]);
});

test('unavailable or unsupported workspaces offer no file permissions but still allow revocation', async () => {
  for (const restriction of [{ available: false, access: 'workspace-read' }, { available: false, access: 'workspace-full' },
    { capability: 'none', access: 'workspace-read' }] as const) {
    const local = { ...workspace, ...restriction };
    const { desktop, current, expected, calls, overrides } = await workspaceFixture(local);
    assert.deepEqual(workspaceModes(expected), []);
    assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-read'), 'workspaceChanged');
    assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-full'), 'workspaceChanged');
    overrides.workspace_access = () => ({ id: local.alias, workspace_access: 'read-only' });
    overrides.settings = () => inspector({ ...local, access: 'read-only', revision: updatedWorkspace.revision });
    assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'read-only'), '');
    assert.equal(current()?.access, 'read-only');
    assert.deepEqual(workspaceModes(current()!), []);
    assert.equal(await desktop.changeWorkspaceAccess(agentId, current()!, 'workspace-read'), 'workspaceChanged');
    assert.deepEqual(calls.filter(request => request.op === 'workspace_access'), [
      { op: 'workspace_access', revision, id: agentId, alias: local.alias, expected_revision: local.revision, mode: 'read-only' },
    ]);
  }
});

test('revocation requires an online, current binding and a confirmed local readback', async () => {
  const { desktop, current, expected, calls, overrides } = await workspaceFixture(updatedWorkspace);
  overrides.inbox = () => { throw offline; };
  await desktop.refresh();
  assert.equal(await desktop.changeWorkspaceAccess(agentId, current()!, 'read-only'), 'workspaceOffline');
  overrides.inbox = () => emptyInbox;
  await desktop.refresh();
  assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'read-only'), 'workspaceChanged');
  overrides.workspace_access = () => ({ id: workspace.alias, workspace_access: 'read-only' });
  assert.equal(await desktop.changeWorkspaceAccess(agentId, current()!, 'read-only'), 'workspaceUnconfirmed');
  assert.deepEqual(current(), updatedWorkspace);
  assert.equal(calls.filter(request => request.op === 'workspace_access').length, 1);
});

test('permission changes send only the selected binding and decimal revision, then verify the local readback', async () => {
  const { desktop, calls, current, expected, overrides } = await workspaceFixture();
  const receipt = deferred();
  overrides.workspace_access = () => receipt.promise;
  const changing = desktop.changeWorkspaceAccess(agentId, expected, 'workspace-full');
  assert.equal(current()?.access, 'read-only');
  assert.ok(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-read'));
  assert.equal(await desktop.deviceAction({ op: 'remove_agent', id: agentId }), 'actionUnavailable');
  overrides.settings = () => inspector(updatedWorkspace);
  receipt.resolve({ id: workspace.alias, workspace_access: 'workspace-full' });
  assert.equal(await changing, '');
  assert.deepEqual(current(), updatedWorkspace);
  assert.ok(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-read'));
  assert.deepEqual(calls.filter(request => request.op === 'workspace_access'), [
    { op: 'workspace_access', revision, id: agentId, alias: workspace.alias, expected_revision: workspace.revision, mode: 'workspace-full' },
  ]);
});

test('workspace edits reject unsupported modes, missing copies, offline sessions and other selections without a write', async () => {
  for (const changes of [{ available: false }, { capability: 'none' }, { harness: 'codex', capability: 'read' }] as const) {
    const { desktop, expected, calls } = await workspaceFixture({ ...workspace, ...changes });
    assert.ok(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-full'));
    assert.ok(!calls.some(request => request.op === 'workspace_access'));
  }
  const { desktop, calls, current, expected, overrides } = await workspaceFixture();
  assert.ok(await desktop.changeWorkspaceAccess(agentId, expected, 'read-only'));
  desktop.navigate('home');
  assert.ok(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-read'));
  desktop.selectDevice(agentId);
  overrides.inbox = () => { throw offline; };
  await desktop.refresh();
  assert.equal(await desktop.changeWorkspaceAccess(agentId, current()!, 'workspace-read'), 'workspaceOffline');
  assert.ok(!calls.some(request => request.op === 'workspace_access'));
});

test('rejection, stale versions, missing receipts and mismatched readback reload without claiming success or replaying', async () => {
  const receipt = { id: workspace.alias, workspace_access: 'workspace-full' };
  for (const [apply, read, issue] of [
    [() => { throw { status: 409, code: 'agent_worktree_unavailable' }; }, () => inspector({ ...workspace, available: false }), 'workspaceAccessUnavailable'],
    [() => { throw { status: 409, code: 'agent_worktree_unavailable' }; }, () => inspector(), 'workspaceAccessUnavailable'],
    [() => { throw { status: 409, code: 'settings_changed' }; }, () => inspector(updatedWorkspace), 'workspaceChanged'],
    [() => { throw offline; }, () => inspector(updatedWorkspace), 'workspaceUnconfirmed'],
    [() => ({ ...receipt, id: 'another' }), () => inspector(updatedWorkspace), 'workspaceUnconfirmed'],
    [() => ({ ...receipt, workspace_access: 'read-only' }), () => inspector(updatedWorkspace), 'workspaceUnconfirmed'],
    [() => receipt, () => inspector({ ...updatedWorkspace, revision: workspace.revision }), 'workspaceUnconfirmed'],
    [() => receipt, () => inspector({ ...updatedWorkspace, revision: '9007199254740994' }), 'workspaceUnconfirmed'],
    [() => receipt, () => inspector({ ...updatedWorkspace, available: false }), 'workspaceUnconfirmed'],
    [() => receipt, () => inspector({ ...updatedWorkspace, capability: 'read' }), 'workspaceUnconfirmed'],
    [() => receipt, () => inspector({ ...updatedWorkspace, path: '/other' }), 'workspaceUnconfirmed'],
    [() => receipt, () => inspector({ ...updatedWorkspace, harness: 'codex' }), 'workspaceUnconfirmed'],
    [() => receipt, () => inspector({ ...updatedWorkspace, access: 'workspace-read' }), 'workspaceUnconfirmed'],
    [() => receipt, () => { throw offline; }, 'workspaceUnconfirmed'],
  ] as const) {
    const { desktop, overrides, expected, calls } = await workspaceFixture();
    overrides.workspace_access = apply;
    overrides.settings = read;
    const start = calls.length;
    assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-full'), issue);
    assert.equal(calls.slice(start).filter(request => request.op === 'settings').length, 1);
    assert.equal(calls.slice(start).filter(request => request.op === 'workspace_access').length, 1);
  }
});

test('a denied permission change hides the directory and requires live verification before trusting another snapshot', async () => {
  const { desktop, current, expected, overrides, calls } = await workspaceFixture();
  overrides.workspace_access = () => { throw { status: 403, code: 'agent_grant_revoked' }; };
  const start = calls.length;
  overrides.devices = () => { throw offline; };
  assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-read'), 'workspaceRejected');
  assert.equal(current(), undefined);
  overrides.devices = () => page([{ ...localAgent, revoked_at: grant }]);
  await desktop.refresh();
  assert.deepEqual(calls.slice(start).filter(request => request.op === 'devices').map(request => request.snapshot), [false, false]);
  assert.equal(desktop.get().devices[0].revoked, true);
  assert.equal(current(), undefined);
  overrides.devices = () => page([localAgent]);
  overrides.settings = () => inspector({ ...workspace, available: false });
  await desktop.refresh();
  assert.equal(current(), undefined);
  assert.ok(!desktop.get().workspaceBindings.has(agentId));
  await desktop.refresh(true);
  assert.equal(current()?.path, workspace.path);
  assert.equal(desktop.get().workspaceBindings.get(agentId), localAgent.device.id);
});

test('offline snapshots cannot restore authorization or settings edits after a live revocation', async () => {
  const { desktop, expected, current, overrides, calls } = await workspaceFixture();
  overrides.workspace_access = () => { throw { status: 403, code: 'agent_grant_revoked' }; };
  overrides.devices = request => 'snapshot' in request && request.snapshot ? page([localAgent]) : page([{ ...localAgent, revoked_at: grant }]);
  assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-read'), 'workspaceRejected');
  const revoked = desktop.get().devices[0];
  assert.equal(revoked.revoked, true);

  overrides.sync = overrides.inbox = () => { throw offline; };
  const other = { ...device, id: `agtc_${'b'.repeat(32)}` };
  for (const snapshot of [[localAgent, other], [other], [localAgent, other]]) {
    overrides.devices = request => {
      if ('snapshot' in request && request.snapshot) return page(snapshot);
      throw offline;
    };
    await desktop.refresh();
    assert.equal(isOnline(desktop.get()), false);
    assert.deepEqual(desktop.get().devices.find(row => row.id === agentId), revoked);
    assert.equal(desktop.get().devices.find(row => row.id === other.id)?.revoked, false);
    assert.equal(current(), undefined);
    assert.equal(await desktop.deviceAction({ op: 'save_settings', id: agentId, expected: localSettings,
      settings: { ...localSettings, name: 'Edited' } }), 'actionUnavailable');
  }
  assert.ok(!calls.some(request => request.op === 'save_settings'));

  overrides.sync = () => ({ synced_at: new Date().toISOString() });
  await desktop.refresh();
  assert.equal(desktop.get().devices[0].revoked, false);
  assert.deepEqual(current(), workspace);
});

test('offline relaunch never exposes a revoked workspace from a stale projection, even without storage', async () => {
  for (const storageDisabled of [false, true]) {
    const { desktop, expected, overrides, relaunch, storage, saved } = await workspaceFixture();
    if (storageDisabled) {
      const unavailable = () => { throw new Error('Storage disabled'); };
      storage.getItem = storage.setItem = storage.removeItem = unavailable;
    }
    overrides.workspace_access = () => { throw { status: 403, code: 'agent_grant_revoked' }; };
    overrides.devices = request => 'snapshot' in request && request.snapshot ? page([localAgent]) : page([{ ...localAgent, revoked_at: grant }]);
    assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-read'), 'workspaceRejected');
    assert.equal(desktop.get().devices[0].revoked, true);
    assert.equal(desktop.get().settings?.workspaces?.[agentId], undefined);

    overrides.sync = overrides.inbox = () => { throw offline; };
    overrides.devices = request => {
      if ('snapshot' in request && request.snapshot) return page([localAgent]);
      throw offline;
    };
    const local = { ...workspace, available: false };
    overrides.settings = () => inspector(local);
    const restarted = relaunch();
    const exposed: string[] = [];
    const unsubscribe = restarted.subscribe(() => {
      const snapshot = JSON.stringify(restarted.get());
      if (snapshot.includes(workspace.path) || snapshot.includes(localAgent.work_path)) exposed.push(snapshot);
    });
    await restarted.refresh();
    restarted.selectDevice(agentId);
    assert.equal(restarted.get().devices[0].revoked, false);
    assert.deepEqual(restarted.get().settings?.items[agentId], localSettings);
    await restarted.refresh(true);
    overrides.inbox = () => emptyInbox;
    await restarted.refresh();
    assert.equal(isOnline(restarted.get()), true);
    assert.equal(restarted.get().workspaceBindings.has(agentId), false);
    unsubscribe();
    assert.deepEqual(exposed, []);

    if (storageDisabled) overrides.sync = () => ({ synced_at: new Date().toISOString() });
    else overrides.devices = () => page([localAgent]);
    await restarted.refresh(true);
    assert.deepEqual(localWorkspace(restarted.get(), restarted.get().devices[0]), local);
    assert.deepEqual([...saved], [[`sairn.denied-rooms.${revision}`, '[]']]);
  }
});

test('a sync started before a permission denial cannot restore a revoked directory', async () => {
  const { desktop, expected, current, overrides } = await workspaceFixture();
  const started = deferred<void>();
  const sync = deferred();
  overrides.sync = () => { started.resolve(); return sync.promise; };
  const refresh = desktop.refresh();
  await started.promise;
  overrides.workspace_access = () => { throw { status: 403, code: 'agent_grant_revoked' }; };
  overrides.devices = request => 'snapshot' in request && request.snapshot ? page([localAgent]) : page([{ ...localAgent, revoked_at: grant }]);
  assert.equal(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-read'), 'workspaceRejected');
  assert.equal(current(), undefined);
  sync.resolve({ synced_at: new Date().toISOString() });
  await refresh;
  assert.equal(current(), undefined);
  assert.equal(desktop.get().devices[0].revoked, true);
});

test('a permission readback cannot be replaced by a concurrent background roster load', async () => {
  const { desktop, calls, expected, overrides, current } = await workspaceFixture();
  const started = deferred<void>();
  const readback = deferred();
  overrides.workspace_access = () => ({ id: workspace.alias, workspace_access: updatedWorkspace.access });
  overrides.settings = () => { started.resolve(); return readback.promise; };
  const change = desktop.changeWorkspaceAccess(agentId, expected, updatedWorkspace.access);
  await started.promise;
  const start = calls.length;
  overrides.settings = () => inspector();
  await desktop.refresh();
  assert.ok(!calls.slice(start).some(request => request.op === 'settings'));
  readback.resolve(inspector(updatedWorkspace));
  assert.equal(await change, '');
  assert.deepEqual(current(), updatedWorkspace);
});

test('a new session fences old workspace confirmations, outstanding writes and reads, even with identical bindings', async () => {
  const { desktop, calls, current, expected, overrides } = await workspaceFixture();
  const pending = deferred();
  overrides.workspace_access = () => pending.promise;
  const change = desktop.changeWorkspaceAccess(agentId, expected, 'workspace-full');
  overrides.session = () => ({ revision: 'next-session', version: 'test' });
  await desktop.refresh();
  desktop.selectDevice(agentId);
  pending.resolve({ id: expected.alias, workspace_access: 'workspace-full' });
  assert.equal(await change, 'workspaceUnconfirmed');
  assert.ok(await desktop.changeWorkspaceAccess(agentId, expected, 'workspace-full'));
  assert.equal(calls.filter(request => request.op === 'workspace_access').length, 1);
  assert.deepEqual(current(), workspace);
  const read = deferred();
  const started = deferred<void>();
  overrides.settings = () => { started.resolve(); return read.promise; };
  const refresh = desktop.refresh();
  await started.promise;
  await desktop.logout();
  read.resolve(inspector(updatedWorkspace));
  await refresh;
  assert.equal(desktop.get().settings, undefined);
});

test('ordinary settings writes reload the shared local revision without adding permission fields to the draft', async () => {
  const { desktop, current, overrides } = await workspaceFixture();
  const settings = { ...localSettings, name: 'Edited' };
  overrides.save_settings = () => settings;
  overrides.settings = () => ({ ...inspector({ ...workspace, revision: '9007199254740994' }), settings: { [agentId]: settings } });
  assert.equal(await desktop.deviceAction({ op: 'save_settings', id: agentId, settings, expected: localSettings }), '');
  assert.equal(current()?.revision, '9007199254740994');
  assert.deepEqual(desktop.get().settings?.items[agentId], settings);
});

test('local model settings keep credentials out of view state and discard a probe from a replaced session', async () => {
  const provider = { source: 'desktop', format: 'openai', base_url: 'https://provider.invalid/v1', model: 'fixture-model' };
  const report = { env_file: '/private/jcode.env', default_model: 'fixture-model', manual: provider, provider, status: 'unverified' };
  const check = deferred();
  const { desktop, calls, overrides } = fixture({
    local_model: () => ({ ...report, manual: { ...provider, key: 'never-rendered' } }),
    save_local_model: () => report,
    check_local_model: () => check.promise,
  });
  assert.equal(await desktop.localModel({ op: 'local_model' }), false);
  assert.equal(calls.length, 0);
  await desktop.refresh();
  desktop.navigate('devices');
  assert.equal(await desktop.localModel({ op: 'local_model' }), false);
  desktop.navigate('home');
  assert.ok(!calls.some(call => call.op === 'check_local_model'));
  assert.equal(await desktop.localModel({ op: 'local_model' }), true);
  assert.deepEqual(desktop.get().localModel.report, report);

  const settings = { model: 'fixture-model', manual: { format: 'openai', base_url: provider.base_url, key: 'new-synthetic-key' } } as const;
  assert.equal(await desktop.localModel({ op: 'save_local_model', settings }), true);
  assert.deepEqual(calls.at(-1), { op: 'save_local_model', revision, settings });
  assert.doesNotMatch(JSON.stringify(desktop.get()), /synthetic-key|never-rendered/);

  overrides.check_local_model = () => { throw { status: 409, code: 'model_settings_changed' }; };
  assert.equal(await desktop.localModel({ op: 'check_local_model' }), false);
  assert.deepEqual(desktop.get().localModel, { report, notice: 'localModelCheckChanged' });
  assert.equal(await desktop.localModel({ op: 'local_model' }), true);
  overrides.check_local_model = () => check.promise;
  const probing = desktop.localModel({ op: 'check_local_model' });
  assert.deepEqual(calls.at(-1), { op: 'check_local_model', revision });
  assert.equal(await desktop.localModel({ op: 'local_model' }), false);
  overrides.session = () => ({ revision: 'replacement', version: '0.1.76' });
  await desktop.refresh();
  check.resolve({ ...report, status: 'connected' });
  assert.equal(await probing, false);
  assert.deepEqual(desktop.get().localModel, {});
});

const savedProvider = { source: 'desktop', format: 'openai', base_url: 'https://saved.invalid/v1', model: 'working-model' } as const;
const modelReport = { env_file: '/private/jcode.env', default_model: 'working-model', manual: savedProvider, provider: savedProvider, status: 'unverified' } as const;

test('a verified Devices inspector can only read passive device health and discards a late read on access loss', async () => {
  const { desktop, calls, overrides } = await workspaceFixture();
  const start = calls.length;
  overrides.local_model = () => modelReport;
  const read = () => desktop.localModel({ op: 'local_model' });
  assert.equal(await read(), true);
  assert.equal(desktop.get().localModel.report?.status, 'unverified');
  assert.equal(await desktop.localModel({ op: 'check_local_model' }), false);
  assert.equal(await desktop.localModel({ op: 'check_local_tools' }), false);
  assert.equal(await desktop.localModel({ op: 'save_local_model', settings: { model: null, manual: null } }), false);
  assert.deepEqual(calls.slice(start), [{ op: 'local_model', revision }]);
  const delayed = deferred();
  overrides.local_model = () => delayed.promise;
  const reading = read();
  overrides.devices = () => page([{ ...localAgent, revoked_at: grant }]);
  await desktop.refresh();
  delayed.resolve({ ...modelReport, status: 'connected' });
  assert.equal(await reading, false);
  assert.equal(await read(), false);
  assert.equal(desktop.get().localModel.pending, undefined);
  assert.notEqual(desktop.get().localModel.report?.status, 'connected');
});

test('passive provider status survives a background roster refresh for the same binding', async () => {
  const { desktop, overrides, calls } = await workspaceFixture();
  const pending = deferred();
  overrides.local_model = () => pending.promise;
  const reading = desktop.localModel({ op: 'local_model' });
  overrides.sync = () => ({ synced_at: new Date().toISOString() });
  overrides.settings = () => inspector({ ...workspace, lastTurn, inboxReady: true });
  await desktop.refresh();
  assert.equal(await desktop.localModel({ op: 'local_model' }), false);
  pending.resolve({ ...modelReport, status: 'connected' });
  assert.equal(await reading, true);
  assert.equal(desktop.get().localModel.report?.status, 'connected');
  assert.equal(calls.filter(request => request.op === 'local_model').length, 1);
});

test('losing or replacing a binding releases its pending read without accepting a late result', async () => {
  for (const next of [undefined, updatedWorkspace, { ...workspace, path: '/new/worktree-local_agent' }]) {
    const { desktop, overrides, calls } = await workspaceFixture();
    const pending = deferred();
    overrides.local_model = () => pending.promise;
    const reading = desktop.localModel({ op: 'local_model' });
    overrides.settings = () => next ? inspector(next) : {};
    await desktop.refresh();
    assert.equal(desktop.get().localModel.pending, undefined);
    if (!next) {
      overrides.settings = () => inspector();
      await desktop.refresh();
    }
    overrides.local_model = () => modelReport;
    assert.equal(await desktop.localModel({ op: 'local_model' }), true);
    pending.resolve({ ...modelReport, status: 'connected' });
    assert.equal(await reading, false);
    assert.equal(desktop.get().localModel.report?.status, 'unverified');
    assert.equal(calls.filter(request => request.op === 'local_model').length, 2);
    assert.ok(!calls.some(request => request.op === 'check_local_tools' || request.op === 'check_local_model'));
  }
});

test('a new Agent inspector starts its own passive read and ignores late successes and failures from the previous selection', async () => {
  const secondId = `agtc_${'b'.repeat(32)}`;
  for (const finish of ['late success', 'late failure', 'failure before next read']) {
    const first = deferred();
    const second = deferred();
    const { desktop, calls, overrides } = fixture({
      devices: () => page([localAgent, { ...localAgent, id: secondId }]),
      settings: () => ({ ...inspector(), workspaces: { ...inspector().workspaces, [secondId]: { ...workspace, alias: 'second' } } }),
      local_model: () => first.promise,
    });
    await desktop.refresh();
    desktop.selectDevice(agentId);
    const previous = desktop.localModel({ op: 'local_model' });
    desktop.selectDevice(secondId);
    overrides.local_model = () => second.promise;
    if (finish === 'failure before next read') {
      first.reject(offline);
      assert.equal(await previous, false);
      assert.equal(desktop.get().localModel.notice, undefined);
    }
    const current = desktop.localModel({ op: 'local_model' });
    assert.equal(calls.filter(request => request.op === 'local_model').length, 2, finish);
    second.resolve({ ...modelReport, status: 'rejected' });
    assert.equal(await current, true);
    if (finish === 'late success') first.resolve({ ...modelReport, status: 'connected' });
    if (finish === 'late failure') first.reject(offline);
    assert.equal(await previous, false);
    assert.equal(desktop.get().localModel.report?.status, 'rejected');
    assert.equal(desktop.get().localModel.notice, undefined);
    assert.equal(desktop.get().localModel.pending, undefined);
  }
});

test('the one-shot tool check sends only its op and session, never changing provider health or persisting a result', async () => {
  const check = deferred();
  const { desktop, calls, saved, overrides } = fixture({ local_model: () => modelReport });
  const probe = () => desktop.localModel({ op: 'check_local_tools' });
  assert.equal(await probe(), false);
  await desktop.refresh();
  assert.equal(await probe(), false);
  await desktop.localModel({ op: 'local_model' });
  desktop.navigate('devices');
  assert.equal(await probe(), false);
  desktop.navigate('home');
  assert.ok(!calls.some(request => request.op === 'check_local_tools'));
  overrides.check_local_tools = () => check.promise;
  const pending = probe();
  assert.equal(desktop.get().localModel.pending, 'check_local_tools');
  assert.equal(await probe(), false);
  assert.equal(await desktop.localModel({ op: 'check_local_model' }), false);
  assert.equal(await desktop.localModel({ op: 'save_local_model', settings: { model: null, manual: null } }), false);
  check.resolve({ status: 'connected' });
  assert.equal(await pending, true);
  assert.deepEqual(desktop.get().localModel, { report: modelReport, toolStatus: 'connected' });
  await desktop.refresh();
  assert.deepEqual(calls.filter(request => request.op === 'check_local_tools'), [{ op: 'check_local_tools', revision }]);
  assert.ok(!calls.some(request => request.op === 'check_local_model'));
  assert.doesNotMatch(JSON.stringify([...saved]), /connected|toolStatus|working-model/);
  for (const status of ['unavailable', 'rejected', 'missing', 'model_missing', 'invalid']) {
    await desktop.localModel({ op: 'local_model' });
    assert.equal(desktop.get().localModel.toolStatus, undefined);
    overrides.check_local_tools = () => ({ status });
    assert.equal(await probe(), true);
    assert.equal(desktop.get().localModel.toolStatus, status);
    assert.deepEqual(desktop.get().localModel.report, modelReport);
  }
});

test('tool checks reject stale, missing and Agent-specific configurations and never replay uncertain requests', async () => {
  const { desktop, calls, overrides } = fixture({ local_model: () => modelReport });
  const probe = () => desktop.localModel({ op: 'check_local_tools' });
  const load = () => desktop.localModel({ op: 'local_model' });
  await desktop.refresh();
  for (const patch of [{ provider: null }, { provider: { ...savedProvider, source: 'agent' } },
    { status: 'missing' }, { status: 'invalid' }, { status: 'model_missing' }]) {
    overrides.local_model = () => ({ ...modelReport, ...patch });
    await load();
    assert.equal(await probe(), false);
  }
  overrides.local_model = () => modelReport;
  await load();
  overrides.save_local_model = () => { throw offline; };
  await desktop.localModel({ op: 'save_local_model', settings: { model: null, manual: null } });
  assert.equal(await probe(), false);
  assert.ok(!calls.some(request => request.op === 'check_local_tools'));
  for (const [reply, notice] of [
    [() => { throw { status: 409, code: 'model_settings_changed' }; }, 'localModelCheckChanged'],
    [() => { throw denied; }, 'localToolsUnsupported'],
    [() => { throw { ...offline, message: 'private output' }; }, 'localToolsUnconfirmed'],
    [() => ({ status: 'connected', output: 'private output' }), 'localToolsUnconfirmed'],
    [() => ({ status: 'unverified' }), 'localToolsUnconfirmed'],
    [() => ({ status: 'private output' }), 'localToolsUnconfirmed'],
  ] as const) {
    await load();
    overrides.check_local_tools = reply;
    const start = calls.length;
    assert.equal(await probe(), false);
    assert.deepEqual(desktop.get().localModel, { report: modelReport,
      ...(notice === 'localModelCheckChanged' ? { notice } : { toolRefreshRequired: notice }) });
    assert.equal(await probe(), false);
    assert.deepEqual(calls.slice(start), [{ op: 'check_local_tools', revision }]);
  }
});

test('an unconfirmed billable tool check stays blocked across catalog failures until a successful status refresh', async () => {
  const { desktop, calls, overrides } = fixture({ local_model: () => modelReport,
    check_local_tools: () => { throw offline; }, list_local_models: () => { throw offline; }, check_local_model: () => modelReport });
  const probe = () => desktop.localModel({ op: 'check_local_tools' });
  const refresh = () => desktop.localModel({ op: 'local_model' });
  const list = () => desktop.listModels({ format: 'openai', base_url: savedProvider.base_url });
  await desktop.refresh();
  await refresh();
  assert.equal(await probe(), false);
  overrides.check_local_tools = () => ({ status: 'connected' });
  assert.equal(await list(), undefined);
  assert.equal(desktop.get().localModel.notice, 'localModelListFailed');
  assert.equal(await probe(), false);
  overrides.list_local_models = () => ({ models: [] });
  assert.deepEqual(await list(), []);
  assert.equal(await probe(), false);
  await desktop.localModel({ op: 'check_local_model' });
  assert.equal(await probe(), false);
  overrides.local_model = () => { throw offline; };
  assert.equal(await refresh(), false);
  assert.equal(await probe(), false);
  assert.equal(calls.filter(request => request.op === 'check_local_tools').length, 1);
  overrides.local_model = () => modelReport;
  assert.equal(await refresh(), true);
  assert.equal(await probe(), true);
});

test('tool check results are fenced by navigation, saved settings and the Human session', async () => {
  const { desktop, overrides } = fixture({ local_model: () => modelReport, check_local_tools: () => ({ status: 'connected' }) });
  const probe = () => desktop.localModel({ op: 'check_local_tools' });
  await desktop.refresh();
  await desktop.localModel({ op: 'local_model' });
  await probe();
  overrides.save_local_model = () => ({ ...modelReport, provider: { ...savedProvider, model: 'new-model' } });
  await desktop.localModel({ op: 'save_local_model', settings: { model: 'new-model', manual: null } });
  assert.equal(desktop.get().localModel.toolStatus, undefined);
  const leaving = deferred();
  overrides.check_local_tools = () => leaving.promise;
  const formerPage = probe();
  desktop.navigate('devices');
  desktop.navigate('home');
  leaving.resolve({ status: 'connected' });
  assert.equal(await formerPage, false);
  assert.equal(desktop.get().localModel.toolStatus, undefined);
  assert.equal(desktop.get().localModel.pending, undefined);
  await desktop.localModel({ op: 'local_model' });
  const old = deferred();
  overrides.check_local_tools = () => old.promise;
  const formerSession = probe();
  overrides.session = () => ({ revision: 'next-session', version: 'test' });
  await desktop.refresh();
  old.resolve({ status: 'connected' });
  assert.equal(await formerSession, false);
  assert.deepEqual(desktop.get().localModel, {});
});

test('model discovery lists an unsaved connection without a model, applying settings or retaining secrets', async () => {
  const provider = { source: 'desktop', format: 'openai', base_url: 'https://saved.invalid/v1', model: 'working-model' };
  const report = { env_file: '/private/jcode.env', default_model: 'working-model', manual: provider, provider, status: 'connected' };
  const catalog = deferred();
  const { desktop, calls, overrides } = fixture({ local_model: () => report, list_local_models: () => catalog.promise });
  const connection = { format: 'anthropic', base_url: 'https://draft.invalid', key: 'synthetic-draft-key' } as const;
  assert.equal(await desktop.listModels(connection), undefined);
  await desktop.refresh();
  await desktop.localModel({ op: 'local_model' });
  const saved = desktop.get().localModel.report;
  const listing = desktop.listModels(connection);
  assert.equal(desktop.get().localModel.pending, 'list_local_models');
  assert.deepEqual(calls.at(-1), { op: 'list_local_models', revision, connection });
  assert.equal(await desktop.listModels(connection), undefined);
  catalog.resolve({ models: [{ id: 'returned-model', name: 'Returned model', key: 'never-project-me' }], key: 'never-project-me' });
  assert.deepEqual(await listing, [{ id: 'returned-model', name: 'Returned model' }]);
  assert.equal(desktop.get().localModel.report, saved);
  assert.equal(desktop.get().localModel.pending, undefined);
  assert.doesNotMatch(JSON.stringify(desktop.get()), /synthetic-draft-key|never-project-me|returned-model/);
  assert.ok(!calls.some(call => call.op === 'save_local_model' || call.op === 'check_local_model'));

  overrides.list_local_models = () => ({ models: [] });
  assert.deepEqual(await desktop.listModels({ format: 'openai', base_url: provider.base_url }), []);
  assert.deepEqual(calls.at(-1), { op: 'list_local_models', revision, connection: { format: 'openai', base_url: provider.base_url } });
  desktop.navigate('devices');
  assert.equal(await desktop.listModels(connection), undefined);
});

test('model discovery rejects a malformed catalog as a whole and preserves the saved model on failure', async () => {
  const provider = { source: 'desktop', format: 'openai', base_url: 'https://saved.invalid/v1', model: 'working-model' };
  const report = { env_file: '/private/jcode.env', default_model: 'working-model', manual: provider, provider, status: 'connected' };
  const { desktop, overrides } = fixture({ local_model: () => report });
  const connection = { format: 'openai', base_url: provider.base_url } as const;
  await desktop.refresh();
  await desktop.localModel({ op: 'local_model' });
  for (const malformed of [{}, { models: null }, { models: [{ id: 'ok', name: 'Okay' }, { id: 1, name: 'Wrong' }] }, { models: [{ id: '', name: 'Empty ID' }] }]) {
    overrides.list_local_models = () => malformed;
    assert.equal(await desktop.listModels(connection), undefined);
    assert.equal(desktop.get().localModel.notice, 'localModelListInvalid');
    assert.deepEqual(desktop.get().localModel.report, report);
  }
  overrides.list_local_models = () => { throw { status: 502, code: 'provider_catalog_failed', message: 'synthetic-key-must-not-leak' }; };
  assert.equal(await desktop.listModels(connection), undefined);
  assert.equal(desktop.get().localModel.notice, 'localModelListFailed');
  assert.deepEqual(desktop.get().localModel.report, report);
  assert.doesNotMatch(JSON.stringify(desktop.get()), /synthetic-key-must-not-leak/);
});

test('catalog failure codes become actionable localized notices without changing the active model', async () => {
  const { desktop, overrides } = fixture();
  await desktop.refresh();
  const connection = { format: 'openai', base_url: 'https://provider.invalid/v1' } as const;
  const notices = {
    model_catalog_key_required: 'localModelListKeyRequired', invalid_model_connection: 'localModelListConnectionInvalid',
    model_catalog_rejected: 'localModelListRejected', model_catalog_unsupported: 'localModelListUnsupported',
    model_catalog_malformed: 'localModelListInvalid', model_catalog_limit: 'localModelListLimit',
    model_catalog_timeout: 'localModelListTimeout', model_catalog_unavailable: 'localModelListFailed',
  };
  for (const [code, notice] of Object.entries(notices)) {
    overrides.list_local_models = () => { throw { status: 502, code }; };
    assert.equal(await desktop.listModels(connection), undefined);
    assert.equal(desktop.get().localModel.notice, notice);
    assert.equal(desktop.get().phase, 'workspace', 'provider rejection does not end the desktop session');
  }
});

test('model discovery discards results and failures from a replaced session', async () => {
  const catalog = deferred();
  const { desktop, overrides } = fixture({ list_local_models: () => catalog.promise });
  await desktop.refresh();
  const listing = desktop.listModels({ format: 'openai', base_url: 'https://draft.invalid/v1', key: 'synthetic-key' });
  overrides.session = () => ({ revision: 'replacement', version: '0.1.76' });
  await desktop.refresh();
  catalog.resolve({ models: [{ id: 'obsolete', name: 'Obsolete' }] });
  assert.equal(await listing, undefined);
  assert.deepEqual(desktop.get().localModel, {});
});

test('Inbox opens before IPC, pages the pending count, and keeps data across transient failures only', async () => {
  const first = deferred();
  const { desktop, calls, overrides } = fixture({ inbox: () => first.promise });
  await desktop.refresh();
  desktop.navigate('inbox');
  assert.equal(desktop.get().page, 'inbox');
  assert.equal(desktop.get().inbox.data, undefined);
  assert.equal(desktop.get().unread, 1);
  const loading = desktop.refreshInbox();
  first.resolve({ items: [inboxItem], pending_count: 2, has_more: true, next_cursor: 'opaque' });
  await loading;
  assert.equal(desktop.get().inbox.data?.items[0]?.id, promptId);

  overrides.inbox = () => ({ ...page([{ ...inboxItem, message_id: sentId }]), pending_count: 2 });
  await desktop.refreshInbox('next');
  assert.deepEqual(calls.at(-1), { op: 'inbox', revision, cursor: 'opaque' });
  const saved = desktop.get().inbox.data;
  assert.equal(saved?.pendingCount, 2);
  desktop.navigate('home');
  overrides.inbox = () => { throw offline; };
  desktop.navigate('inbox');
  assert.equal(desktop.get().inbox.data, saved);
  await desktop.refreshInbox();
  assert.equal(desktop.get().inbox.data, saved);
  assert.equal(desktop.get().inbox.failed, true);
  assert.equal(isOnline(desktop.get()), false);

  overrides.inbox = () => { throw { status: 403, code: 'forbidden' }; };
  await desktop.refreshInbox();
  assert.equal(desktop.get().inbox.data, undefined);
  assert.deepEqual(desktop.get().inbox.cursors, []);
  assert.equal(desktop.get().unread, 1);
});

test('a late Inbox response cannot cross a Human session change', async () => {
  const pending = deferred();
  const { desktop, overrides } = fixture({ inbox: () => ({ ...page([inboxItem]), pending_count: 1 }) });
  await desktop.refresh();
  await desktop.refreshInbox();
  assert.equal(desktop.get().inbox.data?.pendingCount, 1);
  overrides.inbox = () => pending.promise;
  const old = desktop.refreshInbox();
  overrides.session = () => ({ revision: 'replacement-session', version: '0.1.76' });
  overrides.inbox = () => emptyInbox;
  await desktop.refresh();
  pending.resolve({ ...page([inboxItem]), pending_count: 1 });
  await old;
  assert.deepEqual(desktop.get().inbox.data?.items, []);
  assert.equal(desktop.get().inbox.data?.pendingCount, 0);
});

test('an Inbox row opens an older unplaced Topic reply and answers only that request', async () => {
  const other = { ...inboxItem, message_id: `msg_${'a'.repeat(32)}` };
  const both = { ...page([inboxItem, other]), pending_count: 2 };
  const thread = inboxThread();
  const { desktop, calls, overrides } = fixture({
    inbox: () => both,
    topics: request => 'id' in request ? topic : page([]),
    topic_discussion: () => discussionPage({ items: [], head_sequence: 75, focus: { ...prompt(topicConversation), is_quote: true } }),
    publish_topic: () => ({ ...sent(topicConversation, 'My reply'), sequence: 76, is_quote: true, reply_to: promptId }),
  });
  await desktop.refresh();
  await desktop.refreshInbox();
  assert.deepEqual(desktop.get().topics, []);
  const item = desktop.get().inbox.data?.items[0];
  assert.ok(item);
  const opening = desktop.openInboxSource(item);
  assert.equal(desktop.get().page, 'topics');
  assert.equal(desktop.get().inboxSource?.state, 'loading');
  assert.equal(desktop.get().selected.topic, topicId);
  await opening;
  assert.ok(calls.some(request => request.op === 'topic_discussion' && request.view === 'thread' && request.message_id === promptId));
  assert.equal(desktop.get().topicViews[topicId][promptId].page?.focus?.id, promptId);
  assert.equal(desktop.get().inbox.data?.pendingCount, 2);
  const room = desktop.get().topics[0];
  assert.ok(room);
  overrides.topics = request => 'id' in request ? topic : page([topic]);
  const stale = deferred();
  overrides.inbox = () => stale.promise;
  const earlierRefresh = desktop.refreshInbox();
  overrides.inbox = () => ({ ...page([other]), pending_count: 1 });
  desktop.editTopicDraft(room, promptId, { text: 'My reply' });
  await desktop.publishTopic(room, thread, promptId);
  const write = calls.find(request => request.op === 'publish_topic');
  assert.ok(write);
  assert.match(write.key, /^[a-f0-9]{32}$/);
  assert.deepEqual(write, { op: 'publish_topic', id: topicId, text: 'My reply', visibility: 'private', reply_to: promptId, revision, key: write.key });
  assert.ok(!calls.some(request => request.op === 'send'));
  await desktop.refresh();
  stale.resolve(both);
  await earlierRefresh;
  assert.equal(desktop.get().inbox.data?.pendingCount, 1);
  assert.deepEqual(desktop.get().inbox.data?.items.map(item => item.id), [other.message_id]);
  desktop.navigate('topics');
  assert.equal(desktop.get().inboxSource, undefined);
});

test('an Inbox reply requires exact source verification and confirmation of a changed audience', async () => {
  const root = { ...prompt(topicConversation), message_id: `msg_${'a'.repeat(32)}` };
  const focus = { ...prompt(topicConversation), sequence: 2, reply_to: root.message_id, is_quote: true };
  const thread = inboxThread();
  const { desktop, calls, overrides } = fixture({
    topic_discussion: () => discussionPage({ root, items: [focus] }),
    publish_topic: () => ({ ...sent(topicConversation, 'Keep this reply'), sequence: 10, is_quote: true, reply_to: promptId }),
  });
  await desktop.refresh();
  const room = desktop.get().topics[0];
  await desktop.openInboxSource({ topic: topicId, id: promptId });
  assert.equal(desktop.get().topicViews[topicId][promptId].page?.rows[0].id, promptId);
  desktop.editTopicDraft(room, promptId, { text: 'Keep this reply' });
  const changed = { ...topic, visibility: 'public', message_deletion_revision: 1 };
  overrides.topics = () => page([changed]);
  overrides.topic_discussion = () => discussionPage({ root, items: [focus], topic: changed });
  await desktop.refresh();
  const current = desktop.get().topics[0];
  assert.equal(desktop.get().topicViews[topicId], undefined);
  await desktop.publishTopic(current, thread, promptId);
  assert.ok(!calls.some(request => request.op === 'publish_topic'));
  assert.equal(await desktop.loadDiscussion(current, thread), true);
  await desktop.publishTopic(current, thread, promptId);
  assert.ok(!calls.some(request => request.op === 'publish_topic'));
  assert.equal(desktop.get().topicDrafts[topicId][promptId].error, 'topicScopeChanged');

  desktop.confirmTopicAudience(current, thread, promptId);
  await desktop.publishTopic(current, thread, promptId);
  const write = calls.find(request => request.op === 'publish_topic');
  assert.ok(write);
  assert.deepEqual(write, { op: 'publish_topic', id: topicId, text: 'Keep this reply', visibility: 'public', root_id: root.message_id, reply_to: promptId, revision, key: write.key });
});

test('an Inbox reply acknowledgement preserves another source opening in the same Topic', async () => {
  const secondId = `msg_${'b'.repeat(32)}`;
  const sending = deferred();
  const opening = deferred();
  const { desktop, calls } = fixture({
    topic_discussion: request => request.op === 'topic_discussion' && request.view === 'thread' && request.message_id === secondId
      ? opening.promise : discussionPage({ root: prompt(topicConversation), items: [] }),
    publish_topic: () => sending.promise,
  });
  await desktop.refresh();
  const room = desktop.get().topics[0];
  await desktop.openInboxSource({ topic: topicId, id: promptId });
  desktop.editTopicDraft(room, promptId, { text: 'First reply' });
  const reply = desktop.publishTopic(room, inboxThread(), promptId);
  const next = desktop.openInboxSource({ topic: topicId, id: secondId });
  assert.equal(desktop.get().inboxSource?.state, 'loading');
  sending.resolve({ ...sent(topicConversation, 'First reply'), is_quote: true, reply_to: promptId });
  await reply;
  assert.equal(calls.find(request => request.op === 'publish_topic')?.reply_to, promptId);
  assert.equal(desktop.get().inboxSource?.id, secondId);
  opening.resolve(discussionPage({ items: [], root: { ...prompt(topicConversation), message_id: secondId, sequence: 3 } }));
  await next;
  assert.equal(desktop.get().inboxSource?.state, 'ready');
  assert.equal(desktop.get().topicViews[topicId][secondId].page?.root?.id, secondId);
});

async function openPeer(desktop: Desktop) {
  await desktop.refresh();
  const room = desktop.get().dms.find(row => row.id === peerDM);
  assert.ok(room);
  desktop.select('dm', peerDM);
  assert.equal(await desktop.loadHistory(room), true);
  return room;
}

test('returning to the room list keeps the draft and verified timeline without making a request', async () => {
  const { desktop, calls } = fixture();
  const room = await openPeer(desktop);
  desktop.editDraft(room, { text: 'Keep this draft' });
  const history = desktop.get().histories[room.id];
  const count = calls.length;

  desktop.select('dm');
  assert.equal(desktop.get().page, 'dms');
  assert.equal(desktop.get().selected.dm, undefined);
  assert.equal(desktop.get().drafts[room.id].text, 'Keep this draft');
  assert.equal(desktop.get().histories[room.id], history);
  assert.equal(calls.length, count);
});

test('checking topic posting does not confirm a cached or incomplete result', async () => {
  const { desktop, calls, overrides } = fixture({ topics: () => page([{ ...topic, state: 'closed' }]) });
  await desktop.refresh();
  const room = desktop.get().topics[0];
  assert.equal(room.canSend, false);

  overrides.topics = () => { throw offline; };
  assert.equal(await desktop.checkTopicPosting(room), false);
  assert.equal(desktop.get().topics[0], room);
  overrides.topics = () => ({ items: [], has_more: true });
  assert.equal(await desktop.checkTopicPosting(room), false);
  assert.equal(desktop.get().topics[0], room);
  overrides.topics = () => page([{ ...topic, state: 'closed' }]);
  assert.equal(await desktop.checkTopicPosting(room), true);
  assert.equal(desktop.get().topics[0].canSend, false);
  overrides.topics = () => page([topic]);
  assert.equal(await desktop.checkTopicPosting(room), true);
  assert.equal(desktop.get().topics[0].canSend, true);
  assert.deepEqual(calls.at(-1), { op: 'topics', revision, snapshot: false });
});

test('an unconfirmed Agent removal cannot replay before a verified live roster check', async () => {
  const { desktop, calls, overrides } = fixture({ remove_agent: () => { throw offline; } });
  await desktop.refresh();
  const removal = { op: 'remove_agent', id: agentId } as const;
  assert.equal(await desktop.deviceAction(removal), 'actionUnavailable');
  assert.equal(desktop.get().unconfirmedRemovals.has(agentId), true);
  desktop.navigate('home');
  desktop.selectDevice(agentId);
  await desktop.refresh();
  assert.equal(await desktop.deviceAction(removal), 'actionUnavailable');
  assert.equal(calls.filter(request => request.op === removal.op).length, 1);

  overrides.devices = () => ({ items: [], has_more: true });
  assert.equal(await desktop.checkDeviceRemoval(agentId), 'unconfirmed');
  assert.equal(desktop.get().selected.device, agentId);
  overrides.devices = () => page([device]);
  assert.equal(await desktop.checkDeviceRemoval(agentId), desktop.get().devices[0]);
  assert.equal(desktop.get().unconfirmedRemovals.has(agentId), false);
  assert.ok(calls.some(request => request.op === 'devices' && request.snapshot === false));
  assert.equal(calls.filter(request => request.op === removal.op).length, 1);
});

test('local workspace renders before sync and cache miss falls back online', async () => {
  const syncStarted = deferred<void>();
  const sync = deferred();
  const { desktop, calls } = fixture({
    account: request => {
      if ('snapshot' in request && request.snapshot) throw { status: 404, code: 'cache_miss' };
      return account;
    },
    sync: () => { syncStarted.resolve(); return sync.promise; },
  });
  const loading = desktop.refresh();
  await syncStarted.promise;
  assert.equal(desktop.get().phase, 'workspace');
  assert.equal(isOnline(desktop.get()), true);
  assert.equal(desktop.get().version, '0.1.76');
  assert.equal(desktop.get().account?.id, humanId);
  assert.equal(desktop.get().topics[0]?.id, topicId);
  assert.equal(desktop.get().unread, 1);
  const visible = desktop.get().dms;
  desktop.navigate('dms');
  assert.strictEqual(desktop.get().dms, visible);
  assert.deepEqual(calls.filter(request => request.op === 'account'), [
    { op: 'account', revision, snapshot: true }, { op: 'account', revision, snapshot: false },
  ]);
  sync.reject(offline);
  await loading;
  assert.equal(desktop.get().dms[0]?.id, peerDM);
  assert.equal(isOnline(desktop.get()), true);
});

test('when Inbox is unavailable, only a verified sync indicates connectivity', async () => {
  const sync = () => ({ synced_at: new Date().toISOString() });
  const { desktop, overrides } = fixture({ sync, inbox: () => { throw offline; } });
  assert.equal(isOnline(desktop.get()), false);
  await desktop.refresh();
  assert.equal(isOnline(desktop.get()), true);

  for (const failedSync of [() => { throw offline; }, () => ({ synced_at: 'not-a-date' })]) {
    overrides.sync = failedSync;
    await desktop.refresh();
    assert.equal(isOnline(desktop.get()), false);
    assert.equal(desktop.get().account?.id, humanId);
    assert.equal(desktop.get().notice, undefined);

    overrides.sync = sync;
    await desktop.refresh(true);
    assert.equal(isOnline(desktop.get()), true);
  }

  overrides.sync = () => { throw offline; };
  await desktop.refresh(true);
  assert.equal(desktop.get().notice, 'refreshFailed');
  overrides.sync = sync;
  await desktop.refresh();
  assert.equal(desktop.get().notice, undefined);
  overrides.session = () => ({ revision: null, version: '0.1.76' });
  await desktop.refresh();
  assert.equal(isOnline(desktop.get()), false);
});

test('scoped revoke clears an explicit Agent DM with sync offline, and fences late snapshots and writes', async () => {
  const { desktop, calls, overrides } = fixture();
  const room = await openPeer(desktop);
  await desktop.refreshPreparations(room);
  assert.deepEqual(activePreparations(room, desktop.get().histories[peerDM].rows, desktop.get().preparations, [], Date.now())
    .map(item => item.agent), [agentId]);
  desktop.editDraft(room, { text: 'A draft in the revoked room' });
  const lateSend = deferred();
  overrides.send = () => lateSend.promise;
  const sending = desktop.send(room);
  assert.equal(desktop.get().drafts[peerDM].phase, 'sending');

  const lateHistory = deferred();
  overrides.history = request => {
    assert.equal(request.op, 'history');
    assert.equal(request.snapshot, true);
    return lateHistory.promise;
  };
  desktop.navigate('home');
  desktop.select('dm', peerDM);
  assert.equal(calls.at(-1)?.op, 'history');
  const catalogStarted = deferred<void>();
  const lateCatalog = deferred();
  overrides.dms = request => {
    assert.ok('snapshot' in request && request.snapshot);
    catalogStarted.resolve();
    return lateCatalog.promise;
  };
  overrides.sync = () => { throw offline; };
  const refreshing = desktop.refresh();
  await catalogStarted.promise;

  const latePreparation = deferred();
  overrides.preparations = () => latePreparation.promise;
  const stalePoll = desktop.refreshPreparations(room);
  overrides.preparations = request => {
    assert.deepEqual(request, { op: 'preparations', id: peerDM, revision, snapshot: false });
    throw denied;
  };
  await desktop.refreshPreparations(room);
  assert.deepEqual(desktop.get().dms.map(item => item.id), [humanDM]);
  assert.equal(desktop.get().denied.has(peerDM), true);
  assert.equal(desktop.get().histories[peerDM], undefined);
  assert.equal(desktop.get().drafts[peerDM], undefined);
  assert.deepEqual(desktop.get().preparations, []);
  assert.equal(await desktop.loadHistory(room), false);
  desktop.editDraft(room, { text: 'Should not be accepted' });
  await desktop.send(room);
  assert.equal(calls.filter(request => request.op === 'send').length, 1);

  lateSend.resolve(sent(peerDM, 'A draft in the revoked room'));
  lateHistory.resolve(page([prompt(peerDM)]));
  lateCatalog.resolve(page([exactDM, otherDM]));
  latePreparation.resolve(preparation());
  await Promise.all([sending, refreshing, stalePoll]);
  await desktop.refresh();
  assert.equal(desktop.get().dms.some(item => item.id === peerDM), false);
  assert.equal(desktop.get().histories[peerDM], undefined);
  assert.equal(desktop.get().drafts[peerDM], undefined);
  assert.deepEqual(desktop.get().preparations, []);

  overrides.dms = request => 'snapshot' in request && request.snapshot ? page([exactDM, otherDM])
    : page([{ ...exactDM, membership_since: nextGrant }, otherDM]);
  await desktop.refresh(true);
  assert.equal(desktop.get().denied.has(peerDM), false);
  assert.equal(desktop.get().dms.find(item => item.id === peerDM)?.membershipSince, nextGrant);
  await desktop.refresh();
  assert.equal(desktop.get().dms.find(item => item.id === peerDM)?.membershipSince, nextGrant);
  desktop.editDraft(room, { text: 'A previous-grant action' });
  await desktop.send(room);
  assert.equal(desktop.get().drafts[peerDM], undefined);
  assert.equal(calls.filter(request => request.op === 'send').length, 1);
});

test('a confirmed denial survives offline relaunch without blocking another session or a verified regrant', async () => {
  const { desktop, calls, overrides, relaunch, storage } = fixture();
  const room = await openPeer(desktop);
  overrides.preparations = () => { throw denied; };
  await desktop.refreshPreparations(room);

  overrides.sync = () => { throw offline; };
  overrides.dms = request => {
    if ('snapshot' in request && !request.snapshot) throw offline;
    return page([exactDM, otherDM]);
  };
  const restarted = relaunch();
  await restarted.refresh();
  assert.deepEqual(restarted.get().dms.map(row => row.id), [humanDM]);
  const recordedCalls = calls.length;
  restarted.select('dm', peerDM);
  assert.equal(await restarted.loadHistory(room), false);
  assert.equal(calls.length, recordedCalls);
  await restarted.refresh(true);
  assert.equal(restarted.get().denied.has(peerDM), true);

  storage.setItem('sairn.denied-rooms.different-session', '[]');
  overrides.session = () => ({ revision: 'different-session', version: '0.1.76' });
  const another = relaunch();
  await another.refresh();
  assert.equal(another.get().dms[0]?.id, peerDM);
  delete overrides.session;

  overrides.dms = () => page([{ ...exactDM, membership_since: nextGrant }, otherDM]);
  await restarted.refresh(true);
  assert.equal(restarted.get().dms[0]?.membershipSince, nextGrant);
  const regranted = relaunch();
  await regranted.refresh();
  assert.equal(regranted.get().dms[0]?.membershipSince, nextGrant);

  regranted.select('dm', peerDM);
  await regranted.refreshPreparations(regranted.get().dms[0]);
  assert.equal(regranted.get().denied.has(peerDM), true);
  overrides.start_dm = () => ({ ...exactDM, membership_since: nextGrant });
  assert.equal(await regranted.openAgentDM(agentId), true);
  const restartedAfterOpen = relaunch();
  await restartedAfterOpen.refresh();
  assert.equal(restartedAfterOpen.get().dms[0]?.id, peerDM);
});

test('a failed denial write prevents offline relaunch from trusting the stale projection', async () => {
  const { desktop, calls, overrides, relaunch, storage } = fixture();
  const room = await openPeer(desktop);
  const write = storage.setItem;
  storage.setItem = () => { throw new DOMException('Synthetic quota exhaustion', 'QuotaExceededError'); };
  overrides.preparations = () => { throw denied; };
  await desktop.refreshPreparations(room);
  assert.equal(desktop.get().histories[peerDM], undefined);
  storage.setItem = write;

  overrides.sync = () => { throw offline; };
  overrides.dms = request => {
    if ('snapshot' in request && !request.snapshot) throw offline;
    return page([exactDM, otherDM]);
  };
  const restarted = relaunch();
  const before = calls.length;
  await restarted.refresh();
  assert.ok(calls.slice(before).some(request => request.op === 'dms' && 'snapshot' in request && !request.snapshot));
  assert.deepEqual(restarted.get().dms, []);
  assert.equal(await restarted.loadHistory(room), false);

  overrides.sync = () => ({ synced_at: new Date().toISOString() });
  overrides.dms = () => page([otherDM]);
  await restarted.refresh();
  assert.deepEqual(restarted.get().dms.map(row => row.id), [humanDM]);
  overrides.sync = () => { throw offline; };
  overrides.dms = request => {
    if ('snapshot' in request && !request.snapshot) throw offline;
    return page([otherDM]);
  };
  const rebuilt = relaunch();
  await rebuilt.refresh();
  assert.deepEqual(rebuilt.get().dms.map(row => row.id), [humanDM]);
});

test('a Daemon snapshot tombstone evicts one conversation even when the catalog is stale', async () => {
  const { desktop, overrides, relaunch } = fixture();
  const selected = await openPeer(desktop);
  desktop.editDraft(selected, { text: 'This draft belonged to the revoked grant' });
  overrides.sync = () => { throw offline; };
  overrides.history = () => { throw { status: 403, code: 'insufficient_scope' }; };
  assert.equal(await desktop.loadHistory(selected), false);
  assert.deepEqual(desktop.get().dms.map(row => row.id), [humanDM]);
  assert.equal(desktop.get().histories[peerDM], undefined);
  assert.equal(desktop.get().drafts[peerDM], undefined);
  const next = relaunch();
  await next.refresh();
  assert.deepEqual(next.get().dms.map(row => row.id), [humanDM]);
});

test('unconfirmed revocations clear the workspace and fence pending protected results', async () => {
  const { desktop, overrides } = fixture();
  const selected = await openPeer(desktop);
  desktop.editDraft(selected, { text: 'Protected' });
  const delayed = deferred();
  overrides.preparations = () => delayed.promise;
  const pending = desktop.refreshPreparations(selected);
  overrides.sync = () => { throw offline; };
  overrides.account = () => { throw { status: 503, code: 'revocation_unconfirmed' }; };
  await desktop.refresh();
  delayed.resolve(preparation());
  await pending;
  assert.equal(desktop.get().notice, 'accessUnconfirmed');
  assert.equal(desktop.get().account, undefined);
  assert.equal(desktop.get().unread, null);
  assert.deepEqual(desktop.get().histories, {});
  assert.deepEqual(desktop.get().drafts, {});
  assert.deepEqual(desktop.get().dms, []);
  assert.deepEqual(desktop.get().preparations, []);

  overrides.account = () => account;
  await desktop.refresh();
  assert.equal(desktop.get().dms.length, 2);
  assert.deepEqual(desktop.get().drafts, {});
});

test('the committed shell acknowledges its document and pinned session without refreshing', async () => {
  const { desktop, calls, overrides } = fixture();
  const boot = desktop.get();
  desktop.shellReady(boot, '1');
  assert.deepEqual(calls, [{ op: 'shell_ready', document: '1', revision: null }]);
  await desktop.refresh();
  desktop.shellReady(boot, '1');
  desktop.shellReady(desktop.get(), '1');
  desktop.shellReady(desktop.get(), '1');

  const pending = deferred();
  overrides.logout = () => pending.promise;
  const signingOut = desktop.logout();
  desktop.shellReady(desktop.get(), '2');
  pending.resolve(null);
  await signingOut;
  desktop.shellReady(desktop.get(), '2');

  assert.deepEqual(calls.filter(request => request.op === 'shell_ready'), [
    { op: 'shell_ready', document: '1', revision: null },
    { op: 'shell_ready', document: '1', revision },
    { op: 'shell_ready', document: '2', revision },
    { op: 'shell_ready', document: '2', revision: null },
  ]);
});

test('sign-out immediately hides protected content and retries only the pinned session', async () => {
  const { desktop, calls, overrides } = fixture();
  const selected = await openPeer(desktop);
  desktop.editDraft(selected, { text: 'Protected' });
  const delayed = deferred();
  overrides.history = () => delayed.promise;
  const pending = desktop.loadHistory(selected, 'check');
  overrides.logout = () => { throw offline; };
  const attempt = desktop.logout();
  assert.equal(desktop.get().phase, 'signout');
  assert.deepEqual(desktop.get().dms, []);
  assert.deepEqual(desktop.get().drafts, {});
  await attempt;
  delayed.resolve(page([prompt(peerDM)]));
  await pending;
  await desktop.refresh();
  assert.equal(desktop.get().notice, 'logoutUnconfirmed');
  assert.deepEqual(desktop.get().histories, {});

  overrides.logout = () => null;
  await desktop.logout();
  assert.deepEqual(calls.filter(request => request.op === 'logout'), [{ op: 'logout', revision }, { op: 'logout', revision }]);
  await desktop.refresh();
  assert.equal(desktop.get().phase, 'guest');
});

test('a changed CLI session wins over an older failed sign-out', async () => {
  const { desktop, calls, overrides } = fixture();
  await openPeer(desktop);
  const pending = deferred();
  overrides.logout = () => pending.promise;
  const signingOut = desktop.logout();
  overrides.session = () => ({ revision: 'new-cli-session', version: '0.1.77' });
  await desktop.refresh();
  pending.reject(offline);
  await signingOut;
  assert.equal(desktop.get().phase, 'workspace');
  assert.ok(calls.some(request => request.op === 'account' && request.revision === 'new-cli-session'));
  assert.deepEqual(calls.filter(request => request.op === 'logout'), [{ op: 'logout', revision }]);
});

test('a reloaded WebView remains locked until the native sign-out pin clears', async () => {
  const { desktop, calls, overrides } = fixture();
  overrides.session = () => ({ revision, version: '0.1.77', signing_out: true });
  await desktop.refresh();
  assert.equal(desktop.get().phase, 'signout');
  assert.equal(desktop.get().loginBusy, false);
  assert.deepEqual(calls.map(request => request.op), ['session']);
  desktop.shellReady(desktop.get(), '3');
  assert.deepEqual(calls.at(-1), { op: 'shell_ready', document: '3', revision });
  overrides.logout = () => { throw offline; };
  await desktop.logout();
  assert.equal(desktop.get().phase, 'signout');
  assert.equal(calls.some(request => request.op === 'account'), false);
  overrides.session = () => ({ revision: 'new-cli-session', version: '0.1.77' });
  await desktop.refresh();
  assert.ok(calls.some(request => request.op === 'account' && request.revision === 'new-cli-session'));
});

test('late preparations cannot mark another room, evict a new grant, or survive logout', async () => {
  const { desktop, overrides } = fixture();
  const oldRoom = await openPeer(desktop);
  const delayed = deferred();
  overrides.preparations = () => delayed.promise;
  const oldPoll = desktop.refreshPreparations(oldRoom);
  desktop.select('dm', humanDM);
  delayed.resolve(preparation());
  await oldPoll;
  assert.deepEqual(desktop.get().preparations, []);

  desktop.select('dm', peerDM);
  const delayedDenial = deferred();
  overrides.preparations = () => delayedDenial.promise;
  const deniedOldPoll = desktop.refreshPreparations(oldRoom);
  overrides.dms = () => page([{ ...exactDM, membership_since: nextGrant }, otherDM]);
  await desktop.refresh();
  delayedDenial.reject(denied);
  await deniedOldPoll;
  const currentRoom = desktop.get().dms.find(item => item.id === peerDM);
  assert.equal(currentRoom?.membershipSince, nextGrant);
  assert.equal(desktop.get().denied.has(peerDM), false);
  assert.ok(currentRoom);

  const oldSession = deferred();
  overrides.preparations = () => oldSession.promise;
  const oldSessionPoll = desktop.refreshPreparations(currentRoom);
  await desktop.logout();
  oldSession.resolve(preparation());
  await oldSessionPoll;
  assert.equal(desktop.get().phase, 'guest');
  assert.deepEqual(desktop.get().dms, []);
  assert.deepEqual(desktop.get().histories, {});
  assert.deepEqual(desktop.get().preparations, []);
});

test('unsupported preparations route keeps topic history and posting, typed 404 removes the route', async () => {
  const { desktop, overrides } = fixture();
  await desktop.refresh();
  const room = desktop.get().topics[0];
  desktop.select('topic', room.id);
  assert.equal(await desktop.loadHistory(room), true);
  desktop.editDraft(room, { text: 'Retain on feature fallback' });

  for (const code of ['route_not_found', 'request_failed']) {
    overrides.preparations = () => { throw { status: 404, code }; };
    await desktop.refreshPreparations(room);
    assert.equal(desktop.get().topics[0]?.canSend, true);
    assert.equal(desktop.get().histories[topicId]?.rows[0].id, promptId);
    assert.equal(desktop.get().drafts[topicId]?.text, 'Retain on feature fallback');
  }
  overrides.preparations = () => { throw denied; };
  await desktop.refreshPreparations(room);
  assert.deepEqual(desktop.get().topics, []);
  assert.equal(desktop.get().denied.has(topicId), true);
});

test('lost send keeps draft through failed and successful checks without replaying', async () => {
  const text = 'The server recorded this before the response was lost.';
  const { desktop, overrides, calls } = fixture();
  const room = await openPeer(desktop);
  let receipt = false;
  overrides.send = request => {
    const { key, ...rest } = request as SendRequest & { revision: string };
    assert.match(key ?? '', /^[0-9a-f]{32}$/);
    assert.deepEqual(rest, { op: 'send', kind: 'dm', id: peerDM, text, revision });
    receipt = true;
    throw { status: 503, code: 'request_unconfirmed' };
  };
  desktop.editDraft(room, { text });
  await desktop.send(room);
  assert.equal(receipt, true);
  assert.equal(desktop.get().drafts[peerDM].phase, 'uncertain');
  await desktop.send(room);
  desktop.confirmResend(room, true);
  assert.equal(desktop.get().drafts[peerDM].phase, 'uncertain');

  overrides.history = request => {
    assert.ok('snapshot' in request && request.snapshot === false);
    throw offline;
  };
  await desktop.checkDraft(room);
  assert.equal(desktop.get().drafts[peerDM].phase, 'checkFailed');
  await desktop.send(room, true);
  overrides.history = () => page([prompt(peerDM), sent(peerDM, text)]);
  await desktop.checkDraft(room);
  assert.equal(desktop.get().drafts[peerDM].text, text);
  assert.equal(desktop.get().drafts[peerDM].phase, 'checked');
  assert.equal(desktop.get().histories[peerDM].rows.at(-1)?.id, sentId);

  desktop.confirmResend(room, true);
  assert.equal(desktop.get().drafts[peerDM].phase, 'confirm');
  desktop.confirmResend(room, false);
  assert.equal(desktop.get().drafts[peerDM].phase, 'checked');
  desktop.discardDraft(room);
  assert.equal(desktop.get().drafts[peerDM], undefined);
  assert.equal(calls.filter(request => request.op === 'send').length, 1);
});

test('a resend of a lost message reuses its retry key, and the next message gets a new one', async () => {
  const { desktop, overrides, calls } = fixture();
  const room = await openPeer(desktop);
  const keys = () => calls.filter(request => request.op === 'send').map(request => (request as SendRequest).key);
  overrides.send = () => { throw { status: 503, code: 'request_unconfirmed' }; };
  desktop.editDraft(room, { text: 'First' });
  await desktop.send(room);
  await desktop.checkDraft(room);
  desktop.confirmResend(room, true);
  overrides.send = () => sent(peerDM, 'First');
  await desktop.send(room, true);
  assert.equal(desktop.get().drafts[peerDM], undefined);
  const [first, resent] = keys();
  assert.match(first ?? '', /^[0-9a-f]{32}$/);
  assert.equal(resent, first);
  overrides.send = () => ({ ...sent(peerDM, 'Second'), message_id: `msg_${'c'.repeat(32)}`, sequence: 3 });
  desktop.editDraft(room, { text: 'Second' });
  await desktop.send(room);
  assert.equal(keys().length, 3);
  assert.notEqual(keys()[2], first);
});

test('a Topic draft is held when the Topic changes visibility, and goes out once the person sends again', async () => {
  const text = 'Written for the private Topic.';
  const { desktop, overrides, calls } = fixture({ publish_topic: () => sent(topicConversation, text) });
  await desktop.refresh();
  const room = desktop.get().topics[0];
  desktop.select('topic', room.id);
  desktop.editDraft(room, { text });
  overrides.topics = request => 'id' in request ? { ...topic, visibility: 'public' } : page([{ ...topic, visibility: 'public' }]);
  await desktop.send(room);
  assert.equal(calls.some(request => request.op === 'send' || request.op === 'publish_topic'), false);
  assert.equal(desktop.get().drafts[topicId].error, 'topicScopeChanged');
  assert.equal(desktop.get().drafts[topicId].text, text);
  await desktop.send(room);
  assert.equal(calls.filter(request => request.op === 'publish_topic').length, 1);
  assert.equal(desktop.get().drafts[topicId], undefined);
});

test('a reply to a message that left the loaded window still goes out as that reply', async () => {
  const older = `msg_${'b'.repeat(32)}`;
  const text = 'Answering the older request.';
  const { desktop, calls } = fixture({
    topic_discussion: () => discussionPage({ root: { ...prompt(topicConversation), message_id: older }, items: [] }),
    publish_topic: () => ({ ...sent(topicConversation, text), is_quote: true, reply_to: older }),
  });
  await desktop.refresh();
  const room = desktop.get().topics[0];
  desktop.select('topic', room.id);
  assert.equal(await desktop.loadHistory(room), true);
  assert.ok(!desktop.get().histories[topicId]?.rows.some(row => row.id === older));
  desktop.editDraft(room, { text, reply: older, replyPreview: { actor: 'Human peer', text: 'An older request' } });
  await desktop.send(room);
  const write = calls.find(request => request.op === 'publish_topic');
  assert.equal(write?.reply_to, older);
  assert.equal(write?.root_id, older);
  assert.equal(desktop.get().drafts[topicId], undefined);
});

test('a conversation that becomes read-only still lets the user cancel resend', async () => {
  const { desktop, overrides, calls } = fixture({ send: () => { throw offline; } });
  const room = await openPeer(desktop);
  const text = 'Keep this draft while read-only.';
  desktop.editDraft(room, { text });
  await desktop.send(room);
  await desktop.checkDraft(room);
  desktop.confirmResend(room, true);
  assert.equal(desktop.get().drafts[peerDM].phase, 'confirm');

  overrides.dms = () => page([{ ...exactDM, can_send: false }, otherDM]);
  await desktop.refresh(true);
  assert.equal(desktop.get().dms.find(row => row.id === peerDM)?.canSend, false);
  await desktop.send(room, true);
  desktop.confirmResend(room, false);
  assert.equal(desktop.get().drafts[peerDM].phase, 'checked');
  assert.equal(desktop.get().drafts[peerDM].text, text);
  desktop.confirmResend(room, true);
  assert.equal(desktop.get().drafts[peerDM].phase, 'checked');
  assert.equal(calls.filter(request => request.op === 'send').length, 1);
});

test('topic posting sends the chosen mention and reply, and a known refusal keeps the draft', async () => {
  const { desktop, overrides } = fixture();
  await desktop.refresh();
  const room = desktop.get().topics[0];
  desktop.select('topic', room.id);
  assert.equal(await desktop.loadHistory(room), true);
  overrides.mentions = request => {
    assert.deepEqual(request, { op: 'mentions', id: topicId, query: 'age', revision });
    return page([{ type: 'agent', id: agentId, name: 'Agent peer', online_status: 'online' }]);
  };
  const [candidate] = await desktop.findMentions(room, 'age');
  assert.equal(candidate.id, agentId);
  desktop.editDraft(room, { text: '@Agent peer Please review.', reply: promptId, mention: candidate });
  overrides.publish_topic = request => {
    const { key, ...rest } = request as TopicPublish & { revision: string };
    assert.match(key, /^[0-9a-f]{32}$/);
    assert.deepEqual(rest, { op: 'publish_topic', visibility: 'private', id: topicId, text: '@Agent peer Please review.',
      root_id: promptId, reply_to: promptId, mention: agentId, revision });
    throw { status: 409, code: 'topic_not_open' };
  };
  await desktop.send(room);
  assert.equal(desktop.get().drafts[topicId].phase, 'blocked');
  assert.equal(desktop.get().drafts[topicId].text, '@Agent peer Please review.');
});

test('the timeline uses a server-guarded Topic publish and keeps the same request on retry', async () => {
  const text = 'Keep the audience and retry key.';
  const { desktop, calls, overrides } = fixture({
    publish_topic: () => { throw { status: 503, code: 'request_unconfirmed' }; },
  });
  await desktop.refresh();
  const room = desktop.get().topics[0];
  desktop.editDraft(room, { text });
  await desktop.send(room);
  const first = calls.find(request => request.op === 'publish_topic');
  assert.ok(first, 'Topic timeline bypassed server-side audience protection');
  assert.equal(first.visibility, 'private');
  assert.match(first.key, /^[0-9a-f]{32}$/);
  assert.equal(desktop.get().drafts[topicId].phase, 'uncertain');
  overrides.topics = () => page([{ ...topic, visibility: 'public' }]);
  await desktop.refresh();
  await desktop.checkDraft(room);
  desktop.confirmResend(room, true);
  overrides.publish_topic = () => sent(topicConversation, text);
  await desktop.send(room, true);
  assert.deepEqual(calls.filter(request => request.op === 'publish_topic'), [first, first]);
  assert.equal(desktop.get().drafts[topicId], undefined);
  assert.equal(calls.some(request => request.op === 'send'), false);
});

test('a visibility change at the server holds the timeline draft rather than publishing it to a new audience', async () => {
  const { desktop, calls } = fixture({ publish_topic: () => { throw { status: 409, code: 'topic_visibility_changed' }; } });
  await desktop.refresh();
  const room = desktop.get().topics[0];
  desktop.editDraft(room, { text: 'Still private.' });
  await desktop.send(room);
  assert.equal(desktop.get().drafts[topicId].error, 'topicScopeChanged');
  assert.equal(desktop.get().drafts[topicId].phase, 'ready');
  assert.equal(desktop.get().drafts[topicId].visibility, 'private');
  assert.equal(calls.some(request => request.op === 'send'), false);
});

test('opening an old Inbox request preserves recent history and verifies the exact request separately', async () => {
  const recent = { ...sent(topicConversation, 'Recent'), sequence: 75 };
  const { desktop, overrides } = fixture({
    history: () => page([recent]),
    topic_discussion: () => discussionPage({ root: prompt(topicConversation), items: [], head_sequence: 75 }),
  });
  await desktop.refresh();
  const room = desktop.get().topics[0];
  assert.equal(await desktop.loadHistory(room), true);
  await desktop.openInboxSource({ topic: topicId, id: promptId });
  assert.equal(desktop.get().inboxSource?.state, 'ready');
  assert.equal(desktop.get().inboxSource?.message?.id, promptId);
  assert.equal(desktop.get().histories[topicId]?.rows[0].id, recent.message_id);
  overrides.topic_discussion = () => { throw { status: 404, code: 'topic_message_unavailable' }; };
  await desktop.openInboxSource({ topic: topicId, id: promptId });
  assert.equal(desktop.get().inboxSource?.state, 'missing');
  assert.equal(desktop.get().histories[topicId]?.rows[0].id, recent.message_id);
  overrides.topic_discussion = () => { throw offline; };
  await desktop.openInboxSource({ topic: topicId, id: promptId });
  assert.equal(desktop.get().inboxSource?.state, 'retry');
});

test('an Inbox source message is removed with confirmed access loss or message deletion', async () => {
  for (const deletion of [false, true]) {
    const { desktop, overrides } = fixture();
    await desktop.refresh();
    await desktop.openInboxSource({ topic: topicId, id: promptId });
    assert.equal(desktop.get().inboxSource?.message?.id, promptId);
    overrides.topics = () => page(deletion ? [{ ...topic, message_deletion_revision: 1 }] : []);
    await desktop.refresh(true);
    assert.equal(desktop.get().inboxSource?.message, undefined);
    assert.equal(desktop.get().inboxSource?.state, deletion ? 'retry' : 'missing');
  }
});

test('Topics navigation opens the list without fetching or marking a previously opened Topic', async () => {
  const { desktop, calls } = fixture();
  await desktop.refresh();
  for (const viaHome of [false, true]) {
    desktop.select('topic', topicId);
    await new Promise(resolve => setTimeout(resolve, 0));
    if (viaHome) desktop.navigate('home');
    const start = calls.length;
    desktop.navigate('topics');
    await new Promise(resolve => setTimeout(resolve, 0));
    assert.equal(desktop.get().page, 'topics');
    assert.equal(desktop.get().selected.topic, undefined);
    assert.equal(calls.slice(start).some(request => request.op === 'history' || request.op === 'read'), false);
  }
});

test('every way into a Topic loads its timeline, and none of them marks it read', async () => {
  const tick = () => new Promise(resolve => setTimeout(resolve, 0));
  const loads = (calls: Request[]) => calls.filter(request => request.op === 'history' && request.kind === 'topic' && request.id === topicId).length;
  const { desktop, calls } = fixture();
  await desktop.refresh();
  let seen = loads(calls);
  for (const [entry, open] of [
    ['select', async () => { desktop.select('topic', topicId); await tick(); }],
    ['refresh', () => desktop.refresh()],
    ['Inbox item', async () => { await desktop.openInboxSource({ topic: topicId, id: promptId }); await tick(); }],
  ] as const) {
    await open();
    assert.ok(loads(calls) > seen, `${entry} did not load the Topic timeline`);
    seen = loads(calls);
    assert.deepEqual(desktop.get().histories[topicId]?.rows.map(row => row.id), [promptId], entry);
  }
  assert.equal(calls.some(request => request.op === 'read'), false);
});

test('opening, paging and reading one original post never mark the whole topic read', async () => {
  const olderId = `msg_${'a'.repeat(32)}`;
  const root = { ...prompt(topicConversation), message_id: olderId };
  const reply = { ...sent(topicConversation, 'Earlier question'), reply_to: olderId, is_quote: true, sequence: 8 };
  const { desktop, calls, overrides } = fixture();
  await desktop.refresh();
  const room = desktop.get().topics[0];
  desktop.select('topic', room.id);
  assert.equal(calls.some(request => request.op === 'read'), false);
  const pending = deferred();
  overrides.topic_discussion = () => pending.promise;
  const opening = desktop.loadDiscussion(room, topicPosts);
  assert.equal(desktop.get().topicViews[room.id].posts.page, undefined);
  assert.equal(desktop.get().topicViews[room.id].posts.loading, true);
  pending.resolve(discussionPage({ items: [{ ...prompt(topicConversation), sequence: 9 }], previous_cursor: 'older' }));
  assert.equal(await opening, true);
  overrides.topic_discussion = request => {
    assert.equal('before' in request && request.before, 'older');
    return discussionPage({ items: [root] });
  };
  assert.equal(await desktop.loadDiscussion(room, topicPosts, 'before'), true);
  assert.deepEqual(desktop.get().topicViews[room.id].posts.page?.rows.map(row => row.id), [promptId, olderId]);
  overrides.topic_discussion = () => discussionPage({ root, items: [reply], head_sequence: 11 });
  assert.equal(await desktop.loadDiscussion(room, { view: 'thread', message_id: reply.message_id }), true);
  assert.equal(calls.some(request => request.op === 'read'), false);
  overrides.read = request => { assert.deepEqual(request, { op: 'read', revision, id: topicConversation, sequence: 9 }); return null; };
  assert.equal(await desktop.markTopicRead(room, 9), true);
  assert.equal(desktop.get().topics[0].readThrough, 9);
  assert.equal(desktop.get().topics[0].unread, 2);
});

test('a confirmed post only advances the shown topic head when adjacent', async () => {
  for (const { sequence, shownHead, updated } of [
    { sequence: 10, shownHead: 10, updated: false },
    { sequence: 11, shownHead: 9, updated: true },
  ]) {
    const { desktop, calls, overrides } = fixture({ topic_discussion: () => discussionPage() });
    await desktop.refresh();
    const room = desktop.get().topics[0];
    assert.equal(await desktop.loadDiscussion(room, topicPosts), true);
    overrides.topic_discussion = () => discussionPage({ head_sequence: sequence - 1 });
    assert.equal(await desktop.loadDiscussion(room, topicPosts, 'background'), true);

    const text = 'Released the preview.';
    const published = { ...sent(topicConversation, text), sequence };
    desktop.editTopicDraft(room, 'post', { text });
    overrides.publish_topic = () => published;
    assert.equal((await desktop.publishTopic(room, topicPosts, 'post'))?.id, sentId);
    const afterSend = desktop.get().topicViews[room.id].posts;
    assert.equal(afterSend.page?.head, shownHead);
    assert.equal(afterSend.fresh?.head, sequence - 1);
    assert.equal(await desktop.markTopicRead(room, sequence), false);
    assert.equal(calls.some(request => request.op === 'read'), false);

    overrides.topic_discussion = () => discussionPage({ head_sequence: sequence, items: [published, prompt(topicConversation)] });
    assert.equal(await desktop.loadDiscussion(room, topicPosts, 'background'), true);
    const slot = desktop.get().topicViews[room.id].posts;
    assert.equal(slot.updated, updated);
    assert.equal(slot.page?.head, shownHead);
    assert.deepEqual(slot.page?.rows.map(row => row.id), [sentId, promptId]);
  }
});

test('unconfirmed publishing checks the exact receipt, then retries only the original write', async () => {
  const { desktop, calls, overrides } = fixture({ topic_discussion: () => discussionPage() });
  await desktop.refresh();
  const room = desktop.get().topics[0];
  await desktop.loadDiscussion(room, topicPosts);
  desktop.editTopicDraft(room, 'post', { text: '  Released the preview. @anyone  ' });
  overrides.publish_topic = () => { throw { status: 502, code: 'request_unconfirmed' }; };
  assert.equal(await desktop.publishTopic(room, topicPosts, 'post'), undefined);
  const original = calls.at(-1);
  assert.ok(original?.op === 'publish_topic');
  assert.match(original.key, /^[a-f0-9]{32}$/);
  assert.equal(original.mention, undefined);
  assert.equal(original.visibility, 'private');
  desktop.editTopicDraft(room, 'post', { text: 'Not the same attempt' });
  await desktop.publishTopic(room, topicPosts, 'post');
  assert.equal(desktop.get().topicDrafts[room.id].post.text, '  Released the preview. @anyone  ');
  assert.equal(calls.filter(call => call.op === 'publish_topic').length, 1);
  overrides.topic_discussion = request => {
    assert.deepEqual(request, { op: 'topic_discussion', id: room.id, revision, view: 'receipt', key: original.key });
    return discussionPage({ items: [] });
  };
  await desktop.publishTopic(room, topicPosts, 'post', true);
  assert.equal(desktop.get().topicDrafts[room.id].post.phase, 'checked');
  overrides.publish_topic = request => { assert.deepEqual(request, original); return sent(topicConversation, original.text); };
  assert.equal((await desktop.publishTopic(room, topicPosts, 'post'))?.id, sentId);
  assert.equal(desktop.get().topicDrafts[room.id].post, undefined);
});

test('a failed target lookup is not a topic denial; member loss fences late results and clears every draft', async () => {
  const { desktop, overrides } = fixture({ topic_discussion: () => discussionPage() });
  await desktop.refresh();
  const room = desktop.get().topics[0];
  await desktop.loadDiscussion(room, topicPosts);
  desktop.editTopicDraft(room, 'post', { text: 'Keep while a member' });
  desktop.editTopicDraft(room, promptId, { text: 'A separate reply' });
  const replyTarget = { view: 'thread', message_id: promptId } as const;
  overrides.topic_discussion = () => { throw { status: 404, code: 'topic_message_unavailable' }; };
  assert.equal(await desktop.loadDiscussion(room, replyTarget), false);
  assert.equal(desktop.get().topicViews[room.id][promptId].error, 'topicContentUnavailable');
  assert.equal(desktop.get().topics[0].id, room.id);
  const late = deferred();
  overrides.topic_discussion = request => {
    if ('view' in request && request.view === 'posts') return late.promise;
    throw { status: 403, code: 'forbidden' };
  };
  const loading = desktop.loadDiscussion(room, topicPosts, 'background');
  assert.equal(await desktop.loadDiscussion(room, replyTarget), false);
  late.resolve(discussionPage());
  assert.equal(await loading, false);
  assert.equal(desktop.get().topicViews[room.id], undefined);
  assert.equal(desktop.get().topicDrafts[room.id], undefined);
  assert.equal(desktop.get().denied.has(room.id), true);
});

test('a private draft never adopts a public audience from a background refresh', async () => {
  const { desktop, calls, overrides } = fixture({ topic_discussion: () => discussionPage() });
  await desktop.refresh();
  const room = desktop.get().topics[0];
  await desktop.loadDiscussion(room, topicPosts);
  desktop.editTopicDraft(room, 'post', { text: 'Private by intent' });
  overrides.topic_discussion = () => discussionPage({ topic: { ...topic, visibility: 'public' } });
  await desktop.loadDiscussion(room, topicPosts, 'background');
  const wider = desktop.get().topicViews[room.id].posts.fresh!.room;
  assert.equal(wider.visibility, 'public');
  await desktop.publishTopic(wider, topicPosts, 'post');
  assert.equal(calls.some(request => request.op === 'publish_topic'), false);
  assert.equal(desktop.get().topicDrafts[room.id].post.visibility, 'private');
  assert.equal(desktop.get().topicDrafts[room.id].post.error, 'topicScopeChanged');
  desktop.confirmTopicAudience(wider, topicPosts, 'post');
  overrides.publish_topic = request => {
    assert.ok(request.op === 'publish_topic');
    assert.equal(request.visibility, 'public');
    assert.equal(request.text, 'Private by intent');
    return sent(topicConversation, request.text);
  };
  assert.equal((await desktop.publishTopic(wider, topicPosts, 'post'))?.id, sentId);
  assert.equal(desktop.get().topicViews[room.id].posts.page?.rows[0].id, sentId);
});

test('a deletion refresh cannot mask a concurrent confirmed topic revocation', async () => {
  const { desktop, overrides } = fixture({ topic_discussion: () => discussionPage() });
  await desktop.refresh();
  const room = desktop.get().topics[0];
  await desktop.loadDiscussion(room, topicPosts);
  desktop.editTopicDraft(room, 'post', { text: 'Do not restore' });
  const delayed = deferred();
  overrides.topic_discussion = request => 'view' in request && request.view === 'posts' ? delayed.promise :
    discussionPage({ topic: { ...topic, message_deletion_revision: 1 }, items: [] });
  const rechecking = desktop.loadDiscussion(room, topicPosts, 'background');
  assert.equal(await desktop.loadDiscussion(room, { view: 'unread' }), true);
  assert.equal(desktop.get().topics[0].revision, 1);
  delayed.reject({ status: 403, code: 'forbidden' });
  assert.equal(await rechecking, false);
  assert.equal(desktop.get().topics.length, 0);
  assert.equal(desktop.get().topicViews[room.id], undefined);
  assert.equal(desktop.get().topicDrafts[room.id], undefined);
  assert.equal(desktop.get().denied.has(room.id), true);
});

test('device settings use camelCase in both values and expected, and stale expected refreshes without rewriting', async () => {
  const original: Settings = { name: 'Agent peer', introduction: 'Here to help.', newMessages: 'topic-policy',
    replyPolicy: 'automatic', lazyLoading: false, contextMessages: 12 };
  const update: Settings = { name: 'Edited agent', introduction: 'An updated description.', newMessages: 'direct-only',
    replyPolicy: 'disabled', lazyLoading: true, contextMessages: 25 };
  const external = { ...update, name: 'Concurrent edit', contextMessages: 40 };
  let saved = original;
  const { desktop, calls } = fixture({
    settings: () => ({ [agentId]: saved }),
    save_settings: request => {
      assert.equal(request.op, 'save_settings');
      assert.equal(request.revision, revision);
      const fields = ['contextMessages', 'introduction', 'lazyLoading', 'name', 'newMessages', 'replyPolicy'];
      assert.deepEqual(Object.keys(request.settings).sort(), fields);
      assert.deepEqual(Object.keys(request.expected).sort(), fields);
      if (JSON.stringify(request.expected) !== JSON.stringify(saved)) throw { status: 409, code: 'settings_changed' };
      saved = request.settings;
      return saved;
    },
  });
  await desktop.refresh();
  assert.deepEqual(desktop.get().settings?.items[agentId], original);
  assert.equal(await desktop.deviceAction({ op: 'save_settings', id: agentId, settings: update, expected: original }), '');
  assert.deepEqual(desktop.get().settings?.items[agentId], update);
  saved = external;
  const staleEdit = { ...update, introduction: 'A proposed edit.' };
  assert.equal(await desktop.deviceAction({ op: 'save_settings', id: agentId, settings: staleEdit, expected: update }), 'settingsChanged');
  assert.deepEqual(desktop.get().settings?.items[agentId], external);
  assert.deepEqual(calls.filter(request => request.op === 'save_settings'), [
    { op: 'save_settings', id: agentId, revision, settings: update, expected: original },
    { op: 'save_settings', id: agentId, revision, settings: staleEdit, expected: update },
  ]);
});

test('queued login poll after cancellation does not report expiry or call the bridge', async () => {
  const calls: Request[] = [];
  const desktop = new Desktop(async request => {
    calls.push(request);
    if (request.op === 'session') return { revision: null, version: '0.1.76' };
    if (request.op === 'begin_login') return { code: 'SAFE-TEST', interval: 2, expires_in: 60 };
    if (request.op === 'cancel_login') return null;
    throw new Error(`Unexpected operation ${request.op}`);
  });
  await desktop.refresh();
  await desktop.beginLogin();
  assert.equal(desktop.get().challenge?.code, 'SAFE-TEST');
  await desktop.cancelLogin();
  await desktop.pollLogin();
  assert.equal(desktop.get().challenge, undefined);
  assert.equal(desktop.get().loginNotice, undefined);
  assert.deepEqual(calls.map(request => request.op), ['session', 'begin_login', 'cancel_login']);
});

test('Cancel that loses to login publication immediately reflects the committed session', async () => {
  const { desktop, overrides } = fixture();
  overrides.session = () => ({ revision: null, version: '0.1.77' });
  overrides.begin_login = () => ({ code: 'SAFE-TEST', interval: 2, expires_in: 60 });
  await desktop.refresh();
  await desktop.beginLogin();
  overrides.cancel_login = () => {
    overrides.session = () => ({ revision, version: '0.1.77' });
    throw { status: 409, code: 'session_changed' };
  };
  await desktop.cancelLogin();
  assert.equal(desktop.get().phase, 'workspace');
  assert.equal(desktop.get().account?.name, 'A human');
});

test('successfully reopening the approval page clears an earlier error without replacing the code', async () => {
  const { desktop, overrides } = fixture();
  overrides.session = () => ({ revision: null, version: '0.1.78' });
  overrides.begin_login = () => ({ code: 'SAFE-TEST', interval: 2, expires_in: 60 });
  overrides.open_login = () => { throw { status: 503, code: 'browser_unavailable' }; };
  await desktop.refresh();
  await desktop.beginLogin();
  const challenge = desktop.get().challenge;
  await desktop.openLogin();
  assert.equal(desktop.get().loginNotice, 'browserUnavailable');
  overrides.open_login = () => null;
  await desktop.openLogin();
  assert.equal(desktop.get().loginNotice, undefined);
  assert.equal(desktop.get().challenge, challenge);
});
