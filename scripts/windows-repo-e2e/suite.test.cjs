'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { runSuite, questions, definePlan } = require('./suite.cjs');

const id = (kind, num) => kind + '_' + num.toString(16).padStart(32, '0');
const profile = { repo: 'demo/calendar', repoId: 123, commit: 'a'.repeat(40), files: ['README.md', 'src/start.js', 'src/parser.js'], purpose: ['日历'] };
const ownerId = id('usr', 1);
const facts = { open: [], merged: [{ number: 7, url: 'https://github.com/demo/calendar/pull/7', at: '2026-01-02T00:00:00Z' }] };
const answers = ['日历项目，入口 start.js，文档 README.md。', 'start.js 调用 parser.js 实现解析。', '开放 PR：暂无\n已合并 PR：[#7](https://github.com/demo/calendar/pull/7)'];

function fixture() {
  const receipts = [];
  const messages = new Map();
  const sent = [];
  const cleaned = [];
  const delay = [];
  let count = 0;
  const ops = {
    async setup(round) {
      const scope = { ownerId, topicId: id('topic', round), agentId: id('agtc', round),
        dm: id('conv', round), topic: id('conv', round + 10) };
      messages.set(scope.dm, []);
      messages.set(scope.topic, []);
      return scope;
    },
    async check() {},
    async cleanup(scope) { cleaned.push(scope); },
    monitor() {
      return { stop() {}, async finish() { return { eventId: id('evt', count), turnId: id('turn', count), sequence: count, toolCount: 2, elapsedMs: 10 }; } };
    },
    async history(scope) { return structuredClone(messages.get(scope.conversationId)); },
    async send(scope) {
      const { lane, conversationId, agentId, text } = scope;
      const items = messages.get(conversationId);
      const common = { conversation_id: conversationId, type: 'text', principal_user_id: ownerId };
      const source = { ...common, message_id: id('msg', ++count), sequence: items.length + 1, payload: { text },
        actor_type: 'human', actor_id: ownerId, authorship: 'human_authored' };
      const reply = { ...common, message_id: id('msg', ++count), sequence: items.length + 2, reply_to: source.message_id,
        actor_id: agentId, actor_type: 'agent', authorship: 'agent_sent', payload: { text: answers[items.length / 2] } };
      if (lane === 'topic') source.reply_request = { id: agentId, type: 'agent', answered_by: reply.message_id };
      items.push(source, reply);
      sent.push(text);
      return source.message_id;
    },
    async snapshot() { return facts; },
    async wait(milliseconds) { delay.push(milliseconds); },
    record(event) { receipts.push(event); },
  };
  const run = (rounds = 1) => runSuite(profile, definePlan(rounds), ops);
  return { ops, run, receipts, messages, sent, cleaned, delay };
}

test('three independent rounds, two lanes, unchanged questions, no UI or release claim', async () => {
  const context = fixture();
  const result = await context.run(3);
  assert.equal(result.planned, 18);
  assert.equal(result.verified, 18);
  assert.equal(result.browser, 'not_run');
  assert.equal(result.releaseReady, false);
  assert.deepEqual(context.sent, Array(6).fill(questions).flat());
  assert.equal(context.cleaned.length, 3);
  assert.equal(context.delay.filter(value => value >= 60000).length, 3);
  const output = JSON.stringify(context.receipts);
  for (const value of [...answers, ...questions]) assert.ok(!output.includes(value));
  for (const invalid of [0, 2, 4, 1.5, '1']) assert.throws(() => definePlan(invalid));
});

test('does not resend after uncertain POST, and does not clean up an unknown result', async () => {
  const context = fixture();
  const original = context.ops.send;
  context.ops.send = async scope => { await original(scope); throw new Error('receipt_unknown'); };
  await assert.rejects(context.run(), /receipt_unknown/);
  assert.equal(context.sent.length, 1);
  assert.equal(context.cleaned.length, 0);
  assert.ok(context.receipts.some(row => row.step === 'send_started'));
});

test('late duplicate after observation invalidates the round', async () => {
  const context = fixture();
  context.ops.wait = async () => {
    const rows = [...context.messages.values()][0];
    rows.push({ ...rows.at(-1), sequence: 7, message_id: id('msg', 100) });
  };
  await assert.rejects(context.run(), /missing_or_extra_messages/);
  assert.equal(context.cleaned.length, 0);
});

test('diagnostic collection preserves a bad grade while testing the other independently approved prompts', async () => {
  const context = fixture();
  const send = context.ops.send;
  context.ops.diagnostic = true;
  context.ops.send = async scope => {
    const sourceId = await send(scope);
    if (context.sent.length === 2) context.messages.get(scope.conversationId).at(-1).payload.text = 'Only a generic answer';
    return sourceId;
  };
  await assert.rejects(context.run(), /incomplete_plan/);
  assert.equal(context.sent.length, 6);
  assert.equal(context.cleaned.length, 1);
  assert.equal(context.receipts.filter(row => row.step === 'unverified').length, 1);
});

test('failure reply, failed browser, and unavailable GitHub never earn a green receipt', async () => {
  for (const mode of ['reply', 'browser', 'github']) {
    const context = fixture();
    if (mode === 'reply') {
      const send = context.ops.send;
      context.ops.send = async scope => {
        const result = await send(scope);
        context.messages.get(scope.conversationId).at(-1).payload.text = '工作区访问受限';
        return result;
      };
    } else if (mode === 'browser') context.ops.verify = async () => { throw new Error('browser_unverified'); };
    else context.ops.snapshot = async () => { throw new Error('oracle_rate_limited'); };
    await assert.rejects(context.run(), /failure_reply|browser_unverified|oracle_rate_limited/);
    assert.equal(context.sent.length, mode === 'github' ? 2 : 1);
  }
});

test('diagnostics ask the actual PR question on oracle outage, never report a verified answer', async () => {
  const context = fixture();
  context.ops.diagnostic = true;
  let calls = 0;
  context.ops.snapshot = async () => { calls++; throw new Error('oracle_rate_limited'); };
  await assert.rejects(context.run(), /incomplete_plan/);
  assert.equal(calls, 1);
  assert.equal(context.sent.length, 6);
  assert.equal(context.receipts.filter(row => row.step === 'unverified').length, 2);
  assert.equal(context.cleaned.length, 1);
});

test('a confirmed first receipt is re-read before continuing, never resent or counted in the new slice', async () => {
  for (const altered of [false, true]) {
    const context = fixture();
    const session = await context.ops.setup(1);
    const dm = { ...session, lane: 'dm', conversationId: session.dm, text: questions[0] };
    const sourceId = await context.ops.send(dm);
    const reply = (await context.ops.history(dm))[1];
    const first = { sourceId, replyId: reply.message_id, answer: reply.payload.text, text: questions[0] };
    if (altered) first.answer += ' different';
    context.ops.setup = async () => session;
    context.ops.firstDM = first;
    const resumed = runSuite(profile, definePlan(1).slice(1), context.ops);
    if (altered) {
      await assert.rejects(resumed, /wrong_reply/);
      assert.equal(context.sent.length, 1);
      assert.equal(context.cleaned.length, 0);
    } else {
      assert.equal((await resumed).verified, 5);
      assert.deepEqual(context.sent, [...questions, ...questions]);
    }
  }
});
