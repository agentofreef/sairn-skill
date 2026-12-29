'use strict';

const { createHash } = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

function validId(value, prefix) {
  return typeof value === 'string' && new RegExp('^' + prefix + '_[a-f0-9]{32}$').test(value);
}

function validBinding(value) {
  return typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
}

function evidenceFiles(alias, qaState) {
  const local = process.env.LOCALAPPDATA;
  if (typeof local !== 'string' || !path.isAbsolute(local) || /^[/\\]{2}/.test(local) ||
      (process.platform === 'win32' && !/^[A-Za-z]:[/\\]/.test(local))) {
    throw new Error('monitor_path');
  }
  const root = path.resolve(local);
  if (qaState !== undefined && (typeof qaState !== 'string' || !/^meter-[a-z0-9-]{1,40}$/.test(qaState))) {
    throw new Error('monitor_scope');
  }
  const qaRoot = path.join(root, 'SAIRN-Repo-QA');
  const home = qaState ? path.join(qaRoot, qaState) : path.join(root, 'agent-social');
  const directory = path.join(home, 'runtime');
  const file = suffix => path.join(directory, 'managed-' + alias + '.' + suffix + '.json');
  return {
    check() {
      try {
        for (const folder of qaState ? [root, qaRoot, home, directory] : [root, home, directory]) {
          if (!fs.lstatSync(folder).isDirectory()) throw new Error('monitor_path');
        }
      } catch {
        throw new Error('monitor_path');
      }
    },
    journal: () => readJson(file('native-job'), 128 * 1024),
    view: () => readJson(file('view'), 32 * 1024),
    turn: () => readJson(file('last-turn'), 1024),
  };
}

function readJson(file, limit) {
  const regular = entry => entry.isFile() && entry.nlink === 1n && entry.size <= limit;
  try {
    const entry = fs.lstatSync(file, { bigint: true, throwIfNoEntry: false });
    if (!entry) return;
    if (!regular(entry)) throw new Error('monitor_file');
    const flags = fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0) | (fs.constants.O_NONBLOCK ?? 0);
    const descriptor = fs.openSync(file, flags);
    try {
      const opened = fs.fstatSync(descriptor, { bigint: true });
      if (!regular(opened)) throw new Error('monitor_file');
      if (opened.dev !== entry.dev || opened.ino !== entry.ino) return;
      const size = Number(opened.size);
      const bytes = Buffer.alloc(size + 1);
      const count = fs.readSync(descriptor, bytes);
      if (count !== size) throw new Error('monitor_file');
      const record = JSON.parse(bytes.toString('utf8', 0, count));
      if (!record || typeof record !== 'object' || Array.isArray(record)) throw new Error('monitor_file');
      return record;
    } finally {
      fs.closeSync(descriptor);
    }
  } catch (error) {
    if (error.code !== 'ENOENT') throw new Error('monitor_file');
  }
}

function matchesTarget(event, scope) {
  const { data } = event;
  if (event.version !== '1.0' || event.recipient?.user_id !== scope.ownerId ||
      data?.conversation_id !== scope.conversationId ||
      !validId(data.message_id, 'msg') || !validId(event.event_id, 'evt')) return false;
  if (scope.lane === 'dm') {
    return event.type === 'dm.agent.message.created' && data.target_agent_id === scope.agentId &&
      (data.peer_user_id === undefined || data.peer_user_id === scope.ownerId) &&
      data.membership_since === undefined && event.topic_id === undefined &&
      data.topic_id === undefined && data.reply_requested_from === undefined;
  }
  return event.type === 'topic.message.created' && data.topic_id === scope.topicId &&
    (event.topic_id === undefined || event.topic_id === scope.topicId) &&
    data.reply_requested_from === scope.agentId && data.target_agent_id === undefined &&
    data.peer_user_id === undefined && data.membership_since === undefined;
}

function validJournal({ binding, completed, pending }) {
  if (!validBinding(binding) || !Number.isSafeInteger(completed) || completed < 0) return false;
  return pending === null || (Number.isSafeInteger(pending?.sequence) && pending.sequence > completed &&
    pending.event?.sequence === pending.sequence && ['started', 'ready', 'ack'].includes(pending.stage?.type));
}

function summarizeTurn(turn) {
  if (turn?.outcome === 'failed') return { error: 'monitor_turn_failed' };
  const uuid = /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/;
  if (turn?.outcome !== 'success' || turn.stage !== 'complete' || turn.retrySafe !== false ||
      turn.code !== undefined || turn.httpStatus !== undefined || typeof turn.id !== 'string' ||
      !uuid.test(turn.id) || typeof turn.at !== 'string' || !turn.at.endsWith('Z') || !Number.isFinite(Date.parse(turn.at)) ||
      !Number.isInteger(turn.toolCount) || turn.toolCount < 0 || turn.toolCount > 65535 ||
      !Number.isInteger(turn.elapsedMs) || turn.elapsedMs < 0 || turn.elapsedMs > 4294967295) {
    return { error: 'monitor_turn_invalid' };
  }
  return { turnId: turn.id, toolCount: turn.toolCount, elapsedMs: turn.elapsedMs };
}

function observe(scope) {
  const files = evidenceFiles(scope.alias, scope.qaState);
  const events = [];
  let baseline = 0;
  let completed = 0;
  let configBinding;
  let journalBinding;
  let previousBinding;

  function capture(pending) {
    const active = events.at(-1);
    const event = pending?.event;
    const matches = pending?.sequence > baseline && matchesTarget(event, scope);
    if (active && active.sequence > completed) {
      return matches && active.sequence === pending.sequence && active.eventId === event.event_id &&
        active.sourceId === event.data.message_id;
    }
    if (!matches) return true;
    const sourceId = event.data.message_id;
    if (events.some(item => item.sourceId === sourceId || item.eventId === event.event_id)) return false;
    events.push({ sourceId, eventId: event.event_id, sequence: pending.sequence });
    return true;
  }

  function sample(initial = false) {
    files.check();
    if (initial) previousBinding = files.turn()?.binding;
    const view = files.view();
    if (view) {
      if (view.id !== scope.alias || !validBinding(view.binding) ||
          (configBinding && view.binding !== configBinding)) return 'monitor_view';
      configBinding = view.binding;
    }
    const journal = files.journal();
    if (!journal) return;
    if (!validJournal(journal) || journal.completed < completed ||
        (journalBinding && journal.binding !== journalBinding)) return 'monitor_journal';
    journalBinding = journal.binding;
    const { pending } = journal;
    completed = journal.completed;
    if (initial) {
      baseline = pending?.sequence ?? completed;
      return;
    }
    if (!capture(pending)) return 'monitor_conflict';
    if (!configBinding) return;
    const candidates = events.filter(item => !item.turn &&
      (completed >= item.sequence || (pending?.sequence === item.sequence && pending.stage?.type !== 'started')));
    if (!candidates.length) return;
    const record = files.turn();
    if (!record) return;
    for (const item of candidates) {
      const digest = createHash('sha256').update(configBinding + '\0' + item.sequence).digest('hex');
      if (record.binding !== digest) continue;
      item.turn = digest === previousBinding ? { error: 'monitor_turn_stale' } : summarizeTurn(record.lastTurn);
    }
  }

  function result(sourceId) {
    const item = events.find(event => event.sourceId === sourceId);
    if (!item) return { missing: 'monitor_event_missing' };
    if (item.turn?.error) return item.turn;
    if (completed < item.sequence) return { missing: 'monitor_ack_missing' };
    if (!configBinding) return { missing: 'monitor_view_missing' };
    if (!item.turn) return { missing: 'monitor_turn_missing' };
    return { receipt: { eventId: item.eventId, sequence: item.sequence, ...item.turn } };
  }

  const issue = sample(true);
  if (issue) throw new Error(issue);
  return { sample, result };
}

function startMonitor(options) {
  const { alias, lane, ownerId, agentId, topicId, conversationId } = options ?? {};
  if (typeof alias !== 'string' || !/^e2e-[a-f0-9]{12}$/.test(alias) ||
      !['dm', 'topic'].includes(lane) || !validId(ownerId, 'usr') || !validId(agentId, 'agtc') ||
      !validId(topicId, 'topic') || !validId(conversationId, 'conv')) {
    throw new Error('monitor_scope');
  }

  let evidence = observe({ alias, lane, ownerId, agentId, topicId, conversationId, qaState: options.qaState });
  const interval = setInterval(poll, 50);
  interval.unref();
  let closed;
  let request;
  let timeout;

  function close(code, receipt) {
    if (closed) return;
    closed = code ?? 'monitor_stopped';
    clearInterval(interval);
    clearTimeout(timeout);
    evidence = undefined;
    if (code) request?.reject(new Error(code));
    else request.resolve(receipt);
    request = undefined;
  }

  function poll() {
    try {
      const issue = evidence.sample();
      if (issue) return close(issue);
      if (request) {
        const { receipt, error } = evidence.result(request.sourceId);
        if (error) return close(error);
        if (receipt) close(null, receipt);
      }
    } catch {
      close('monitor_file');
    }
  }

  async function finish(sourceId) {
    if (closed) throw new Error(closed);
    if (request) throw new Error('monitor_in_use');
    return new Promise((resolve, reject) => {
      request = { sourceId, resolve, reject };
      if (!validId(sourceId, 'msg')) return close('monitor_source');
      timeout = setTimeout(() => close(evidence.result(sourceId).missing), 15000);
      poll();
    });
  }

  return { finish, stop: () => close('monitor_stopped') };
}

module.exports = { startMonitor };
