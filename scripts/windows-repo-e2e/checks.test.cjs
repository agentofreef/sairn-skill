'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { verifyHistory, gradeProject, checkGrant, checkOwner, checkTopic } = require('./checks.cjs');

const id = (kind, number) => kind + '_' + String(number).padStart(32, '0');
const scope = {
  ownerId: id('usr', 1), agentId: id('agtc', 2), topicId: id('topic', 3), conversationId: id('conv', 4),
  alias: 'e2e-123456abcdef', deviceId: id('dev', 5), repo: 'example/project', lane: 'topic',
};

function pair(lane = 'topic') {
  const common = { conversation_id: scope.conversationId, principal_user_id: scope.ownerId, type: 'text' };
  const source = { ...common, sequence: 1, actor_id: scope.ownerId, actor_type: 'human', authorship: 'human_authored',
    message_id: id('msg', 1), payload: { text: 'question' } };
  const reply = { ...common, sequence: 2, actor_id: scope.agentId, actor_type: 'agent', authorship: 'agent_sent',
    message_id: id('msg', 2), reply_to: source.message_id, payload: { text: 'answer' } };
  if (lane === 'topic') source.reply_request = { type: 'agent', id: scope.agentId, answered_by: reply.message_id };
  return [source, reply];
}

test('requires a new quotation and exact directed answer, not an old bubble or ACK', () => {
  const expected = [{ text: 'question', sourceId: id('msg', 1) }];
  for (const lane of ['topic', 'dm']) {
    const messages = pair(lane);
    const inspect = items => verifyHistory({ ...scope, lane }, expected, items);
    assert.equal(inspect(messages).message_id, id('msg', 2));
    assert.throws(() => inspect([...messages, messages[1]]));
    assert.throws(() => inspect([{ ...messages[0], message_id: id('msg', 3) }, messages[1]]));
    for (const diff of [
      { conversation_id: id('conv', 8) }, { actor_id: id('agtc', 4) }, { principal_user_id: id('usr', 7) },
      { authorship: 'system_generated' }, { reply_to: id('msg', 7) }, { sequence: 1 }, { payload: { text: '' } },
    ]) assert.throws(() => inspect([messages[0], { ...messages[1], ...diff }]));
    assert.throws(() => inspect([{ ...messages[0], actor_id: id('usr', 7) }, messages[1]]));
    if (lane === 'topic') {
      messages[0].reply_request.answered_by = id('msg', 99);
      assert.throws(() => inspect(messages));
    }
  }
});

test('re-reading detects changed text or another response to a previous question', () => {
  const [source, reply] = pair();
  const expected = [{ text: 'question', sourceId: source.message_id, replyId: reply.message_id, answer: 'answer' }];
  assert.throws(() => verifyHistory(scope, expected, [source, { ...reply, payload: { text: 'altered' } }]));
  assert.throws(() => verifyHistory(scope, expected, [source, { ...reply, message_id: id('msg', 3) }]));
});

test('requires a fresh verifiable detail, not a fallback, repetition or loose name match', () => {
  const facts = { purpose: ['日历'], files: ['README.md', 'src/start.js', 'src/parser.js', 'src/io.js'] };
  const first = '日历项目，入口 src/start.js，文档 README.md';
  assert.deepEqual(gradeProject(facts, first), [0, 1]);
  assert.deepEqual(gradeProject(facts, 'start.js 调用 parser.js 解析事件', first), [1, 2]);
  for (const bad of ['日历 README.md', '日历 notREADME.md start.js', '我无法确认任务执行结果。' + first,
    '无法读取 README.md 和 start.js，不能判断是否用于日历', '日历 README.md 和 start.js 可能存在',
    '工具请求未通过校验' + first, '工作区访问受限' + first, first + ' 以及 nope/start.js']) {
    assert.throws(() => gradeProject(facts, bad));
  }
  assert.throws(() => gradeProject(facts, first, first));
  assert.throws(() => gradeProject(facts, 'parser.js', first));
});

test('checks actual Human, exact local and SaaS identity, live approval and private audience', () => {
  const owner = { user: { id: scope.ownerId, status: 'active' }, actor: { type: 'human', id: scope.ownerId } };
  checkOwner(owner, scope.ownerId);
  assert.throws(() => checkOwner({ ...owner, actor: { type: 'agent', id: scope.ownerId } }, scope.ownerId));
  const topic = { id: scope.topicId, owner_id: scope.ownerId, state: 'open', visibility: 'private',
    participation_policy: 'private', participant: true, participant_count: 1, conversation_id: scope.conversationId };
  checkTopic(scope, topic);
  for (const diff of [{ owner_id: id('usr', 2) }, { visibility: 'unlisted' }, { participant_count: 2 }]) {
    assert.throws(() => checkTopic(scope, { ...topic, ...diff }));
  }
  const grant = { id: scope.agentId, topic_id: scope.topicId, device: { id: scope.deviceId }, discoverable: false,
    scopes: ['conversation.read', 'event.ack', 'event.read', 'message.send', 'topic.read'],
    expires_at: new Date(Date.now() + 86400000).toISOString() };
  const local = { AgentID: scope.alias, ConnectionID: scope.agentId, TopicID: scope.topicId, DeviceID: scope.deviceId };
  const agent = { id: scope.alias, workspaceAccess: 'project-read', harness: 'jcode', githubPublic: scope.repo,
    status: 'ready', online: true, inboxReady: true };
  checkGrant(scope, grant, [local], [agent]);
  assert.throws(() => checkGrant(scope, { ...grant, scopes: [...grant.scopes, 'topic.delete'] }, [local], [agent]));
  assert.throws(() => checkGrant(scope, { ...grant, revoked_at: 'now' }, [local], [agent]));
  assert.throws(() => checkGrant(scope, grant, [{ ...local, DeviceID: id('dev', 8) }], [agent]));
  assert.throws(() => checkGrant(scope, grant, [local, local], [agent]));
  for (const diff of [{ workspaceAccess: 'workspace-full' }, { githubPublic: 'other/project' },
    { githubLinked: true }, { gitHistory: true }, { inboxReady: false }, { harness: 'codex' }]) {
    assert.throws(() => checkGrant(scope, grant, [local], [{ ...agent, ...diff }]));
  }
});
