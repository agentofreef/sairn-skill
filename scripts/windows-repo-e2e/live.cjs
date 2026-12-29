'use strict';

const { randomBytes, randomUUID } = require('node:crypto');
const { setTimeout: sleep } = require('node:timers/promises');
const { ensure, validId, checkOwner, checkTopic, checkGrant, verifyHistory } = require('./checks.cjs');
const { snapshot } = require('./oracle.cjs');
const { startMonitor } = require('./monitor.cjs');

function verifyApproval({ runId, ownerId, version, rounds, repo, budget, approval, browser, upgrade }) {
  ensure(validId(ownerId, 'usr') && /^[a-z0-9][a-z0-9-]{1,60}$/.test(runId)
    && /^\d+\.\d+\.\d+$/.test(version) && [1, 3].includes(rounds) && budget === 6 * rounds
    && approval === [runId, repo, version, budget, browser ? 'web' : 'cli', upgrade ? 'upgrade' : 'installed'].join(':'),
  'approval_required');
}

function verifyPreview(preview, root) {
  ensure(preview.preview === true && preview.workspace_access === 'project-read' && preview.workspace_mode === 'project'
    && preview.project_source === 'live' && preview.project_root?.replace(/^\\\\\?\\/, '') === root, 'preview_mismatch');
}

async function listGrants(cli) {
  const grants = [];
  let cursor;
  for (let page = 0; page < 10; page++) {
    const list = await cli('agent', 'connections', ...(cursor ? ['--cursor', cursor] : []));
    grants.push(...list.items);
    if (!list.has_more) return grants;
    ensure(list.next_cursor && list.next_cursor !== cursor, 'grant_pagination');
    cursor = list.next_cursor;
  }
  throw new Error('grant_pagination');
}

function live({ ownerId, repo, root, jcode, provider, cli, request, record, verifyDevice, verifyInput, checkExisting, browser }) {
  const owned = new Set();
  const owner = async () => checkOwner(await cli('auth', 'status'), ownerId);
  const route = scope => scope.lane === 'dm' ? '/v1/dm/' + scope.dm : '/v1/topics/' + scope.topicId;
  const room = async scope => {
    const item = await request('GET', '/v1/dm/' + scope.dm);
    ensure(item.id === scope.dm && item.other_agent_id === scope.agentId && item.other_user_id === ownerId
      && item.can_send && item.can_clear && !item.is_system, 'wrong_dm');
    return item;
  };

  async function check(scope) {
    await verifyDevice();
    await owner();
    const topic = await cli('topic', 'show', scope.topicId);
    checkTopic(scope, topic);
    ensure(topic.title === scope.alias, 'topic_changed');
    const grant = (await listGrants(cli)).find(item => item.id === scope.agentId);
    const bindings = await cli('runtime', 'bindings');
    const status = await cli('runtime', 'status');
    ensure(status.serving && status.managedInboxReadiness, 'runtime_not_ready');
    checkGrant(scope, grant, bindings ?? [], status.agents ?? []);
    const roster = await request('GET', '/v1/topics/' + scope.topicId + '/agents?include_subscription=true');
    const target = roster.items.find(item => item.id === scope.agentId);
    ensure(target?.owner?.user_id === ownerId && target.topic_bound && target.subscribed && target.can_dm
      && target.can_ask && target.name === scope.agentName && roster.items.length === 1, 'audience_changed');
    if (scope.dm) await room(scope);
  }

  async function ready(scope) {
    const until = Date.now() + 60000;
    for (;;) {
      try { await check(scope); return; } catch (error) {
        if (!['worker_not_ready', 'binding_mismatch', 'unexpected_permissions'].includes(error.message)
          || Date.now() >= until) throw error;
        await sleep(2000);
      }
    }
  }

  async function setup(round) {
    const alias = 'e2e-' + randomBytes(6).toString('hex');
    await verifyDevice();
    await owner();
    await checkExisting?.();
    verifyPreview(await cli('agent', 'workspace', '--project-read', root), root);
    const roster = await cli('runtime', 'status');
    const previous = await listGrants(cli);
    const bindings = (await cli('runtime', 'bindings')) ?? [];
    ensure(!(roster.agents ?? []).some(agent => agent.id === alias)
      && !previous.some(grant => grant.name === alias) && !bindings.some(item => item.AgentID === alias), 'alias_exists');
    ensure(!previous.some(grant => !grant.topic_id && !grant.revoked_at && Date.parse(grant.expires_at) > Date.now()
      && grant.scopes.some(scope => ['topic.read', 'conversation.read'].includes(scope))), 'global_reader');
    const key = randomUUID();
    record({ step: 'topic_started', round, alias, key });
    const topic = await cli('topic', 'create', '--title', alias, '--visibility', 'private',
      '--participation-policy', 'private', '--idempotency-key', key);
    const scope = { alias, agentName: alias, ownerId, topicId: topic.id, topicConversation: topic.conversation_id,
      topic: topic.conversation_id, repo: null };
    ensure(validId(scope.topicId, 'topic') && topic.title === alias && !topic.message_count, 'topic_receipt');
    checkTopic(scope, topic);
    record({ step: 'private_topic', round, alias, topicId: topic.id });
    owned.add(scope);
    try {
      await register(scope, previous, bindings, round);
      return Object.freeze(scope);
    } catch (error) {
      record({ step: 'setup_blocked', round, alias });
      try {
        if (scope.agentId) await cleanup(scope);
        else if (!scope.registrationStarted) await deleteTopic(scope, 0);
        else record({ step: 'reconcile_registration', alias, topicId: scope.topicId });
      } catch {
        record({ step: 'reconcile_setup', alias, topicId: scope.topicId });
      }
      throw error;
    }
  }

  async function register(scope, previous, bindings, round) {
    const { alias, topicId } = scope;
    await owner();
    verifyInput?.();
    scope.registrationStarted = true;
    const receipt = await cli('agent', 'create', '--id', alias, '--name', alias, '--topic-id', topicId,
      '--description', 'Answer project questions using verified repository facts and cite the source files. For PRs list up to three newest open and three newest merged by category, with #number and canonical link for each. Say when a category is empty or unverified.',
      '--project-read', root, '--jcode', jcode, '--jcode-env-file', provider);
    ensure(receipt.id === alias && receipt.topic_id === topicId && receipt.harness === 'jcode'
      && receipt.registered && receipt.subscribed && receipt.agent_dm && !receipt.github_scopes
      && !previous.some(grant => grant.id === receipt.connection_id)
      && !bindings.some(item => item.ConnectionID === receipt.connection_id)
      && validId(receipt.connection_id, 'agtc') && validId(receipt.device_id, 'dev'), 'agent_receipt');
    verifyPreview({ ...receipt, preview: true }, root);
    Object.assign(scope, { agentId: receipt.connection_id, deviceId: receipt.device_id });
    record({ step: 'registered', round, alias, agentId: scope.agentId, deviceId: scope.deviceId });
    await ready(scope);
    verifyInput?.();
    const access = await cli('agent', 'access', '--id', alias, '--project-read', root, '--github-public', repo);
    ensure(access.id === alias && access.workspace_access === 'project-read' && access.github_public === repo
      && !access.github_linked && !access.git_history, 'access_receipt');
    scope.repo = repo;
    await ready(scope);
    await checkExisting?.(alias);
    const pair = await request('PUT', '/v1/dm/agents/' + scope.agentId);
    ensure(validId(pair.id, 'conv') && pair.other_agent_id === scope.agentId && pair.other_user_id === ownerId
      && pair.can_send && pair.last_sequence === 0, 'dm_receipt');
    scope.dm = pair.id;
    record({ step: 'ready', round, dm: scope.dm, topic: scope.topic });
  }

  async function history(scope) {
    const page = await request('GET', route(scope) + '/messages?latest=true&limit=20');
    ensure(Array.isArray(page.items) && !page.has_more && !page.previous_cursor && page.source !== 'local_snapshot', 'history_incomplete');
    return page.items;
  }

  async function send(scope) {
    verifyInput?.();
    if (browser) return browser.send(scope);
    const key = randomUUID();
    const body = { text: scope.text };
    if (scope.lane === 'topic') body.request_reply_from = scope.agentId;
    record({ step: 'post', lane: scope.lane, key });
    const receipt = await request('POST', route(scope) + '/messages', body, key);
    ensure(receipt?.conversation_id === scope.conversationId && receipt.actor_type === 'human'
      && receipt.actor_id === ownerId && receipt.payload?.text === scope.text && validId(receipt.message_id, 'msg'), 'receipt_unknown');
    return receipt.message_id;
  }

  async function deleteTopic(scope, count) {
    await owner();
    const current = await cli('topic', 'show', scope.topicId);
    checkTopic(scope, current);
    ensure(current.title === scope.alias && current.message_count === count && !current.message_deletion_revision,
      'unexpected_topic_activity');
    await cli('topic', 'delete', scope.topicId, '--yes');
    owned.delete(scope);
    let cursor;
    for (let page = 0; page < 10; page++) {
      const deleted = await cli('topic', 'deleted', ...(cursor ? ['--cursor', cursor] : []));
      if (deleted.items.some(item => item.id === scope.topicId && item.title === scope.alias)) return;
      if (!deleted.has_more || !deleted.next_cursor || deleted.next_cursor === cursor) break;
      cursor = deleted.next_cursor;
    }
    throw new Error('delete_unconfirmed');
  }

  async function cleanup(scope, expected = { dm: [], topic: [] }) {
    ensure(owned.has(scope), 'not_created_by_run');
    await checkExisting?.(scope.alias);
    await check(scope);
    for (const lane of ['topic', 'dm']) {
      if (lane === 'dm' && !scope.dm) continue;
      const conversation = { ...scope, lane, conversationId: scope[lane] };
      verifyHistory(conversation, expected[lane], await history(conversation));
    }
    if (scope.dm) {
      const cutoff = expected.dm.length * 2;
      ensure((await room(scope)).last_sequence === cutoff, 'unexpected_dm_activity');
      const receipt = await request('PUT', '/v1/dm/' + scope.dm + '/clear', { through_sequence: cutoff });
      const after = await room(scope);
      ensure(receipt.cleared_through_sequence === cutoff && after.cleared_through_sequence === cutoff
        && after.last_sequence === cutoff, 'clear_unconfirmed');
    }
    await owner();
    await cli('agent', 'remove', scope.agentId, '--yes');
    const remaining = (await listGrants(cli)).find(item => item.id === scope.agentId);
    ensure(!((await cli('runtime', 'bindings')) ?? []).some(item => item.ConnectionID === scope.agentId)
      && (!remaining || remaining.revoked_at), 'remove_unconfirmed');
    await deleteTopic(scope, expected.topic.length * 2);
    record({ step: 'cleaned', alias: scope.alias });
  }

  return { setup, check, history, send, cleanup, monitor: startMonitor, snapshot, wait: sleep, record,
    ...(browser && { verify: browser.verify }) };
}

module.exports = { live, verifyPreview, verifyApproval };
