'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { test } = require('node:test');
const { setImmediate: nextTurn } = require('node:timers/promises');
const { startMonitor } = require('./monitor.cjs');

const scope = {
  alias: 'e2e-123456abcdef', lane: 'topic', ownerId: 'usr_' + '01'.repeat(16),
  agentId: 'agtc_' + '02'.repeat(16), topicId: 'topic_' + '03'.repeat(16),
  conversationId: 'conv_' + '04'.repeat(16),
};
const sourceId = 'msg_' + '06'.repeat(16);
const eventId = 'evt_' + '05'.repeat(16);
const turnId = '026ad4bd-4f03-431a-8c21-2cbfd6bb405c';
const turnBinding = '942b8ef2ceec21dd11ee8f2887ab4b4c800227c16f8989e621a95c2d213950ec';
const nextBinding = '310a4bd324f6cb0924fac372d623f61dd63456ae7d4de45fe78abcf610193e06';

function pending(lane = 'topic') {
  const data = { conversation_id: scope.conversationId, message_id: sourceId };
  const event = {
    event_id: eventId, sequence: 7, version: '1.0', created_at: '2026-12-03T07:00:00Z',
    recipient: { user_id: scope.ownerId }, type: 'topic.message.created', data,
  };
  if (lane === 'topic') {
    data.topic_id = scope.topicId;
    data.reply_requested_from = scope.agentId;
  } else {
    event.type = 'dm.agent.message.created';
    data.target_agent_id = scope.agentId;
  }
  return { sequence: 7, event, scope: 'c'.repeat(64), stage: { type: 'started' } };
}

test('metered observation cannot fall back to the installed runtime or use a relative escape', context => {
  fixture(context);
  assert.throws(() => startMonitor({ ...scope, qaState: '../runtime' }), /monitor_scope/);
  assert.throws(() => startMonitor({ ...scope, qaState: 'meter-1229-a' }), /monitor_path/);
});

function turn(overrides = {}, binding = turnBinding) {
  return {
    binding,
    lastTurn: {
      id: turnId, at: '2026-12-03T07:00:01Z', outcome: 'success', stage: 'complete',
      toolCount: 3, elapsedMs: 723, retrySafe: false, ...overrides,
    },
  };
}

function fixture(context, realTimers = false) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'monitor-'));
  context.mock.property(process, 'env', { LOCALAPPDATA: root });
  if (!realTimers) context.mock.timers.enable({ apis: ['setInterval', 'setTimeout'] });
  const directory = path.join(root, 'agent-social', 'runtime');
  fs.mkdirSync(directory, { recursive: true });
  const file = name => path.join(directory, 'managed-' + scope.alias + '.' + name + '.json');
  const write = (name, record) => fs.writeFileSync(file(name), JSON.stringify(record));
  const journal = (completed, job = null) => write('native-job', {
    binding: 'a'.repeat(64), base: '', completed, pending: job, sessions: {},
  });
  write('view', {
    id: scope.alias, binding: 'b'.repeat(64), repo: 'project', workspace: 'project',
    baseline: '', revision: 1, status: 'ready', online: true, inboxReady: true,
    lastSeen: '2026-12-03T06:59:59Z',
  });
  let monitor;
  context.after(() => {
    monitor?.stop();
    fs.rmSync(root, { recursive: true, force: true });
  });
  function start(lane = 'topic') {
    monitor = startMonitor({ ...scope, lane });
    return monitor;
  }
  return { start, file, write, journal, directory, tick: (ms = 100) => context.mock.timers.tick(ms) };
}

test('rejects non-test aliases and malformed scope synchronously', context => {
  fixture(context);
  for (const alias of ['personal', '../e2e-123456abcdef', 'e2e-ABCDEF123456', 'e2e-123456abcde',
    'e2e-123456abcdef0', 'e2e-123456abcdef\n', [scope.alias]]) {
    assert.throws(() => startMonitor({ ...scope, alias }), { message: 'monitor_scope' });
  }
  for (const key of ['lane', 'ownerId', 'agentId', 'topicId', 'conversationId']) {
    assert.throws(() => startMonitor({ ...scope, [key]: '' }), { message: 'monitor_scope' });
  }
});

test('excludes a ready event that predates the send even if it completes later', async context => {
  const { start, journal, write, tick } = fixture(context);
  const job = pending();
  job.stage = { type: 'ready', text: 'previous reply', session: null };
  journal(6, job);
  write('last-turn', turn());
  const monitor = start();
  tick();
  journal(7);
  const result = monitor.finish(sourceId);
  tick(15000);
  await assert.rejects(result, { message: 'monitor_event_missing' });
});

test('owner DM waits for completed even when the pending stage is ack', async context => {
  const { start, journal, write, tick } = fixture(context);
  const monitor = start('dm');
  const job = pending('dm');
  journal(6, job);
  tick();
  job.stage = { type: 'ack', session: null };
  journal(6, job);
  write('last-turn', turn({ toolCount: 0 }));
  let settled = false;
  const result = monitor.finish(sourceId).finally(() => { settled = true; });
  tick();
  await nextTurn();
  assert.equal(settled, false);
  journal(7);
  tick(15000);
  assert.deepEqual(await result, { eventId, sequence: 7, turnId, toolCount: 0, elapsedMs: 723 });
});

test('preserves the directed Topic turn through a higher completion before finish', async context => {
  const { start, journal, write, tick } = fixture(context);
  journal(6);
  const monitor = start();
  const job = pending();
  job.event.topic_id = scope.topicId;
  job.stage = { type: 'ready', text: 'private reply', session: null, requires_project: true };
  journal(6, job);
  write('last-turn', turn());
  tick();
  journal(8);
  write('last-turn', turn({ id: '99f7d7f2-0f22-4e75-93c8-c4ad24af7007' }, nextBinding));
  tick();
  const result = monitor.finish(sourceId);
  tick(15000);
  assert.deepEqual(await result, { eventId, sequence: 7, turnId, toolCount: 3, elapsedMs: 723 });
});

test('stop synchronously cancels an outstanding finish and is idempotent', async context => {
  const { start } = fixture(context);
  const monitor = start();
  const result = monitor.finish(sourceId);
  assert.equal(monitor.stop(), undefined);
  monitor.stop();
  await assert.rejects(result, { message: 'monitor_stopped' });
  await assert.rejects(monitor.finish(sourceId), { message: 'monitor_stopped' });
});

test('requires an absolute local root without falling back to another runtime', context => {
  const { start } = fixture(context);
  for (const root of ['', 'relative', '//server/share']) {
    process.env.LOCALAPPDATA = root;
    assert.throws(() => start(), { message: 'monitor_path' });
  }
});

test('refuses a junction or symlink to a different runtime', context => {
  const { start, directory } = fixture(context);
  const moved = directory + '-other';
  fs.renameSync(directory, moved);
  fs.symlinkSync(moved, directory, 'junction');
  assert.throws(() => start(), { message: 'monitor_path' });
});

test('a trailing separator cannot hide a linked LocalAppData root', context => {
  const { start } = fixture(context);
  const root = process.env.LOCALAPPDATA;
  const linked = root + '-linked';
  fs.symlinkSync(root, linked, 'junction');
  context.after(() => fs.unlinkSync(linked));
  process.env.LOCALAPPDATA = linked + path.sep;
  assert.throws(() => start(), { message: 'monitor_path' });
});

test('rejects linked, non-regular and oversized evidence without reading diagnostics', context => {
  const { start, file, journal } = fixture(context);
  journal(6);
  fs.linkSync(file('native-job'), file('copy'));
  assert.throws(() => start(), { message: 'monitor_file' });
  fs.unlinkSync(file('native-job'));
  fs.mkdirSync(file('native-job'));
  assert.throws(() => start(), { message: 'monitor_file' });
  fs.rmdirSync(file('native-job'));
  fs.writeFileSync(file('native-job'), ' '.repeat(128 * 1024 + 1));
  assert.throws(() => start(), { message: 'monitor_file' });
});

test('sanitizes unreadable JSON observed in a background sample', async context => {
  const { start, file, tick } = fixture(context);
  const monitor = start();
  fs.writeFileSync(file('native-job'), 'private field');
  tick();
  const result = monitor.finish(sourceId);
  tick(15000);
  await assert.rejects(result, { message: 'monitor_file' });
});

function sampleEvent(context, lane, change) {
  const runtime = fixture(context);
  const monitor = runtime.start(lane);
  const job = pending(lane);
  change(job.event, job.event.data, job);
  runtime.journal(6, job);
  runtime.tick();
  runtime.write('last-turn', turn());
  runtime.journal(7);
  const result = monitor.finish(sourceId);
  runtime.tick(15000);
  return result;
}

for (const [lane, field, change] of [
  ['dm', 'non-owner peer', (event, data) => { data.peer_user_id = 'usr_' + 'f'.repeat(32); }],
  ['dm', 'membership generation', (event, data) => { data.membership_since = event.created_at; }],
  ['dm', 'other target', (event, data) => { data.target_agent_id = 'agtc_' + 'f'.repeat(32); }],
  ['dm', 'mixed Topic fields', (event, data) => { data.topic_id = scope.topicId; }],
  ['topic', 'wrong owner', event => { event.recipient.user_id = 'usr_' + 'f'.repeat(32); }],
  ['topic', 'wrong conversation', (event, data) => { data.conversation_id = 'conv_' + 'f'.repeat(32); }],
  ['topic', 'wrong message', (event, data) => { data.message_id = 'msg_' + 'f'.repeat(32); }],
  ['topic', 'misplaced message', (event, data) => { event.message_id = data.message_id; delete data.message_id; }],
  ['topic', 'ordinary event', (event, data) => { delete data.reply_requested_from; }],
  ['topic', 'other Agent', (event, data) => { data.reply_requested_from = 'agtc_' + 'f'.repeat(32); }],
  ['topic', 'other Topic', (event, data) => { data.topic_id = 'topic_' + 'f'.repeat(32); }],
  ['topic', 'conflicting outer Topic', event => { event.topic_id = 'topic_' + 'f'.repeat(32); }],
  ['topic', 'mixed DM fields', (event, data) => { data.target_agent_id = scope.agentId; }],
  ['topic', 'wrong type', event => { event.type = 'dm.agent.message.created'; }],
  ['topic', 'malformed event ID', event => { event.event_id = 'private field'; }],
]) {
  test(lane + ' ignores ' + field + ' even with matching turn and completion', async context => {
    await assert.rejects(sampleEvent(context, lane, change), { message: 'monitor_event_missing' });
  });
}

for (const [field, change] of [
  ['sequence mismatch', event => { event.sequence = 8; }],
  ['unsafe sequence', (event, data, job) => { job.sequence = event.sequence = 2 ** 53; }],
  ['already completed sequence', (event, data, job) => { job.sequence = event.sequence = 6; }],
  ['unknown stage', (event, data, job) => { job.stage.type = 'processed'; }],
]) {
  test('rejects an inconsistent pending record with ' + field, async context => {
    await assert.rejects(sampleEvent(context, 'topic', change), { message: 'monitor_journal' });
  });
}

test('binds the captured sequence even if the first completion sample is higher', async context => {
  const { start, journal, write, tick } = fixture(context);
  const monitor = start('dm');
  const job = pending('dm');
  job.event.data.peer_user_id = scope.ownerId;
  journal(4, job);
  tick();
  journal(8);
  write('last-turn', turn());
  const result = monitor.finish(sourceId);
  tick(15000);
  assert.deepEqual(await result, { eventId, sequence: 7, turnId, toolCount: 3, elapsedMs: 723 });
});

test('the 15 second deadline starts at finish and ack alone never completes it', async context => {
  const { start, journal, write, tick } = fixture(context);
  const monitor = start();
  const job = pending();
  job.stage = { type: 'ack', session: null };
  journal(6, job);
  write('last-turn', turn());
  tick(16000);
  let settled = false;
  const result = monitor.finish(sourceId).finally(() => { settled = true; });
  tick(14999);
  await nextTurn();
  assert.equal(settled, false);
  tick(1);
  await assert.rejects(result, { message: 'monitor_ack_missing' });
});

function capture(context, record) {
  const runtime = fixture(context);
  const monitor = runtime.start();
  const job = pending();
  job.stage = { type: 'ready', text: 'fixture reply', session: null };
  runtime.journal(6, job);
  if (record) runtime.write('last-turn', record);
  runtime.tick();
  runtime.journal(7);
  return { ...runtime, monitor };
}

function finish(runtime) {
  const result = runtime.monitor.finish(sourceId);
  runtime.tick(15000);
  return result;
}

test('the first bound turn failed even if a later snapshot appears successful', async context => {
  const runtime = capture(context, turn({
    outcome: 'failed', stage: 'model', code: 'MODEL_RATE_LIMITED', httpStatus: 429, toolCount: 0,
  }));
  runtime.write('last-turn', turn());
  await assert.rejects(finish(runtime), { message: 'monitor_turn_failed' });
});

for (const [index, [field, value]] of [
  ['stage', 'tool'], ['outcome', 'unknown'], ['code', 'UNKNOWN'], ['httpStatus', 200], ['retrySafe', true],
  ['id', 'private field'], ['at', 'invalid'], ['toolCount', -1], ['toolCount', 65536], ['toolCount', '3'],
  ['elapsedMs', 3.1], ['elapsedMs', 2 ** 32],
].entries()) {
  test('does not accept inconsistent lastTurn ' + field + ' case ' + (index + 1), async context => {
    const runtime = capture(context, turn({ [field]: value }));
    await assert.rejects(finish(runtime), { message: 'monitor_turn_invalid' });
  });
}

test('a higher turn binding cannot take the place of the observed one', async context => {
  const runtime = capture(context, turn({}, nextBinding));
  runtime.journal(8);
  await assert.rejects(finish(runtime), { message: 'monitor_turn_missing' });
});

test('waits for the matching turn after an unrelated failed turn', async context => {
  const previousBinding = '662d02000df25e4e8afd16272acfcd7765ca2e83b576d39e7f5d5d865fa3b02d';
  const runtime = capture(context, turn({ outcome: 'failed', stage: 'unknown', code: 'UNKNOWN' }, previousBinding));
  const result = runtime.monitor.finish(sourceId);
  runtime.tick();
  runtime.write('last-turn', turn());
  runtime.tick(15000);
  assert.deepEqual(await result, { eventId, sequence: 7, turnId, toolCount: 3, elapsedMs: 723 });
});

test('a changed journal identity cannot complete the captured turn', async context => {
  const runtime = capture(context, turn());
  runtime.write('native-job', { binding: 'd'.repeat(64), base: '', completed: 7, pending: null, sessions: {} });
  await assert.rejects(finish(runtime), { message: 'monitor_journal' });
});

test('a changed view binding cannot confirm the captured turn', async context => {
  const runtime = capture(context, turn());
  runtime.write('view', { id: scope.alias, binding: 'd'.repeat(64) });
  await assert.rejects(finish(runtime), { message: 'monitor_view' });
});

test('refuses a view for another alias or a malformed config binding before send', context => {
  const { start, write } = fixture(context);
  write('view', { id: 'e2e-111111111111', binding: 'b'.repeat(64) });
  assert.throws(() => start(), { message: 'monitor_view' });
  write('view', { id: scope.alias, binding: ['b'.repeat(64)] });
  assert.throws(() => start(), { message: 'monitor_view' });
});

test('a pre-existing turn cannot be credited to a new event', async context => {
  const { start, journal, write, tick } = fixture(context);
  write('last-turn', turn());
  const monitor = start();
  journal(6, pending());
  tick();
  journal(7);
  const result = monitor.finish(sourceId);
  tick(15000);
  await assert.rejects(result, { message: 'monitor_turn_stale' });
});

for (const field of ['event_id', 'message_id', 'recipient']) {
  test('fails closed when a sampled sequence changes ' + field, async context => {
    const { start, journal, write, tick } = fixture(context);
    const monitor = start();
    const job = pending();
    journal(6, job);
    tick();
    if (field === 'event_id') job.event.event_id = 'evt_' + 'd'.repeat(32);
    if (field === 'message_id') job.event.data.message_id = 'msg_' + 'd'.repeat(32);
    if (field === 'recipient') job.event.recipient.user_id = 'usr_' + 'd'.repeat(32);
    job.stage = { type: 'ack', session: null };
    journal(6, job);
    write('last-turn', turn());
    tick();
    journal(7);
    const result = monitor.finish(sourceId);
    tick(15000);
    await assert.rejects(result, { message: 'monitor_conflict' });
  });
}

test('another pending event need not finish once the requested one is complete', async context => {
  const runtime = capture(context, turn());
  const next = pending();
  next.event.sequence = next.sequence = 8;
  next.event.data.message_id = 'msg_' + 'd'.repeat(32);
  next.event.event_id = 'evt_' + 'd'.repeat(32);
  runtime.journal(7, next);
  runtime.tick();
  assert.deepEqual(await finish(runtime), { eventId, sequence: 7, turnId, toolCount: 3, elapsedMs: 723 });
});

test('finish selects the exact source after two turns in one conversation', async context => {
  const runtime = capture(context, turn({ outcome: 'failed', stage: 'unknown', code: 'UNKNOWN' }));
  const next = pending();
  next.event.sequence = next.sequence = 8;
  next.event.data.message_id = 'msg_' + 'd'.repeat(32);
  next.event.event_id = 'evt_' + 'd'.repeat(32);
  runtime.journal(7, next);
  runtime.tick();
  const nextTurnId = '99f7d7f2-0f22-4e75-93c8-c4ad24af7007';
  runtime.write('last-turn', turn({ id: nextTurnId, toolCount: 2, elapsedMs: 105 }, nextBinding));
  runtime.journal(8);
  runtime.tick();
  const result = runtime.monitor.finish(next.event.data.message_id);
  runtime.tick(15000);
  assert.deepEqual(await result, {
    eventId: next.event.event_id, sequence: 8, turnId: nextTurnId, toolCount: 2, elapsedMs: 105,
  });
});

test('a string completion cannot acknowledge a numeric sequence', async context => {
  const runtime = capture(context, turn());
  runtime.journal('7');
  await assert.rejects(finish(runtime), { message: 'monitor_journal' });
});

test('rejects a last-turn hard link introduced while polling', async context => {
  const runtime = capture(context);
  runtime.write('copy', turn());
  fs.linkSync(runtime.file('copy'), runtime.file('last-turn'));
  await assert.rejects(finish(runtime), { message: 'monitor_file' });
});

test('does not derive a config binding from the journal when view is absent', async context => {
  const { start, file, journal, write, tick } = fixture(context);
  fs.unlinkSync(file('view'));
  const monitor = start();
  journal(6, pending());
  tick();
  write('last-turn', turn());
  journal(7);
  const result = monitor.finish(sourceId);
  tick(15000);
  await assert.rejects(result, { message: 'monitor_view_missing' });
});

test('invalid source IDs reject without leaving a running monitor', async context => {
  const { start } = fixture(context);
  const monitor = start();
  await assert.rejects(monitor.finish([sourceId]), { message: 'monitor_source' });
  await assert.rejects(monitor.finish(sourceId), { message: 'monitor_source' });
});

test('real polling reads only the fixed alias files and stops after completion', async context => {
  const { start, file, journal, write } = fixture(context, true);
  const allowed = new Set(['view', 'native-job', 'last-turn'].map(file));
  const open = fs.openSync;
  const reads = [];
  context.mock.method(fs, 'openSync', (name, flags, ...rest) => {
    if (typeof flags === 'number' && !(flags & fs.constants.O_WRONLY)) reads.push(name);
    return open(name, flags, ...rest);
  });
  const monitor = start();
  journal(6, pending());
  const result = monitor.finish(sourceId);
  write('last-turn', turn());
  journal(7);
  assert.deepEqual(await result, { eventId, sequence: 7, turnId, toolCount: 3, elapsedMs: 723 });
  assert.deepEqual(new Set(reads), allowed);
  await assert.rejects(monitor.finish(sourceId), { message: 'monitor_stopped' });
});
