'use strict';

const { createHash } = require('node:crypto');
const { ensure, validId, gradeProject, rejectFallback, verifyHistory } = require('./checks.cjs');
const { gradePR } = require('./oracle.cjs');

const questions = Object.freeze(['hi,给我讲一下这个项目', '具体是如何实现的？', '这个项目最新有哪些 PR？']);
const digest = value => createHash('sha256').update(value).digest('hex');

function definePlan(rounds) {
  ensure(rounds === 1 || rounds === 3, 'invalid_rounds');
  const plan = [];
  for (let round = 1; round <= rounds; round++) {
    for (const lane of ['dm', 'topic']) {
      questions.forEach((text, index) => plan.push(Object.freeze({ round, lane, index, text })));
    }
  }
  return Object.freeze(plan);
}

async function receive(scope, expected, ops, deadline) {
  while (Date.now() < deadline) {
    const history = await ops.history(scope);
    ensure(history.length >= expected.length * 2 - 1, 'source_not_visible');
    if (history.length >= expected.length * 2) {
      ensure(Date.now() < deadline, 'reply_timeout');
      return verifyHistory(scope, expected, history);
    }
    ensure(history.at(-1).message_id === expected.at(-1).sourceId, 'wrong_source');
    await ops.wait(2200);
  }
  throw new Error('reply_timeout');
}

async function runSuite(profile, plan, ops) {
  const seen = new Set();
  let offline;
  async function oracle() {
    if (offline) return null;
    try {
      return await ops.snapshot(profile.repo, profile.repoId);
    } catch (error) {
      if (!ops.diagnostic || !['oracle_rate_limited', 'oracle_unavailable', 'oracle_incomplete'].includes(error.message)) throw error;
      offline = error.message;
      ops.record({ step: 'oracle_blocked', reason: offline });
      return null;
    }
  }
  const claim = id => {
    ensure(id && !seen.has(id), 'reused_receipt');
    seen.add(id);
  };
  let graded = 0;
  let verified = 0;
  for (const round of new Set(plan.map(row => row.round))) {
    ops.record({ step: 'setup', round });
    const session = await ops.setup(round);
    for (const id of [session.dm, session.topic, session.agentId, session.topicId]) claim(id);
    const conversations = { dm: [], topic: [] };
    if (ops.firstDM) {
      ensure(plan.length === 5 && plan[0].lane === 'dm' && plan[0].index === 1 && ops.firstDM.text === questions[0]
        && ops.firstDM.answer && validId(ops.firstDM.replyId, 'msg'), 'unconfirmed_prefix');
      const scope = { ...session, lane: 'dm', conversationId: session.dm };
      conversations.dm.push(ops.firstDM);
      await ops.check(scope);
      verifyHistory(scope, conversations.dm, await ops.history(scope));
      claim(ops.firstDM.sourceId);
      claim(ops.firstDM.replyId);
      ops.record({ step: 'prefix_confirmed', round, lane: 'dm', question: 1 });
    }
    let uncertain = false;
    try {
      for (const { lane, index, text } of plan.filter(item => item.round === round)) {
        const scope = { ...session, lane, conversationId: session[lane] };
        const position = { round, lane, question: index + 1 };
        const expected = conversations[lane];
        const isPR = index === 2;
        ops.record({ step: isPR ? 'oracle_before' : 'preflight', ...position });
        const before = isPR ? await oracle() : null;
        await ops.check(scope);
        verifyHistory(scope, expected, await ops.history(scope));
        const observer = ops.monitor(scope);
        const started = Date.now();
        try {
          ops.record({ step: 'send_started', ...position });
          uncertain = true;
          const sourceId = await ops.send({ ...scope, text });
          ensure(validId(sourceId, 'msg'), 'receipt_unknown');
          claim(sourceId);
          ops.record({ step: 'sent', ...position, sourceId });
          const entry = { sourceId, text };
          expected.push(entry);
          const reply = await receive(scope, expected, ops, started + 180000);
          claim(reply.message_id);
          const answer = reply.payload.text;
          Object.assign(entry, { answer, replyId: reply.message_id });
          ops.record({ step: 'delivered', ...position, sourceId, replyId: entry.replyId,
            elapsed: Date.now() - started, sha256: digest(answer) });
          const local = await observer.finish(sourceId);
          claim(local.eventId);
          claim(local.turnId);
          ops.record({ step: 'processed', ...position, sourceId, ...local });
          uncertain = false;
          try {
            rejectFallback(answer);
            if (isPR) {
              const after = await oracle();
              if (!before || !after) {
                ops.record({ step: 'unverified', ...position, reason: offline });
                continue;
              }
              ops.record({ step: 'oracle_after', ...position, before: digest(JSON.stringify(before)),
                after: digest(JSON.stringify(after)), open: after.open.length, merged: after.merged.length });
              ensure(gradePR(answer, before, after), 'pr_mismatch');
            } else {
              ensure(local.toolCount > 0, 'no_tool_observed');
              const matched = gradeProject(profile, answer, index === 1 ? expected[0].answer : undefined);
              ops.record({ step: 'matched_files', ...position, matched });
            }
          } catch (error) {
            if (!ops.diagnostic || !['overview_unverified', 'followup_unverified', 'project_unverified',
              'incorrect_project_path', 'pr_mismatch', 'pr_changed', 'no_tool_observed'].includes(error.message)) throw error;
            ops.record({ step: 'unverified', ...position, reason: error.message });
            continue;
          }
          if (ops.verify) await ops.verify({ ...scope, sourceId, replyId: entry.replyId, text: answer });
          ops.record({ step: 'graded', ...position, graded: ++graded });
        } finally {
          observer.stop();
        }
      }
      ops.record({ step: 'observe', round });
      uncertain = true;
      await ops.wait(60000);
      for (const [lane, expected] of Object.entries(conversations)) {
        const scope = { ...session, lane, conversationId: session[lane] };
        await ops.check(scope);
        verifyHistory(scope, expected, await ops.history(scope));
        verified += expected.length - Number(lane === 'dm' && Boolean(ops.firstDM));
        ops.record({ step: 'reread', round, lane, verified });
      }
      uncertain = false;
    } finally {
      if (!uncertain) await ops.cleanup(session, conversations);
      else ops.record({ step: 'reconcile_required', round });
    }
  }
  ensure(verified === plan.length && graded === verified && verified > 0, 'incomplete_plan');
  return { planned: plan.length, verified, browser: ops.verify ? 'verified' : 'not_run',
    scope: 'project_read_conversation', toolResults: 'unobserved', workerGitHubRequests: 'unobserved', releaseReady: false };
}

module.exports = { definePlan, questions, runSuite, digest };
