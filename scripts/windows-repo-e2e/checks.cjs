'use strict';

function ensure(ok, code) {
  if (!ok) throw new Error(code);
}

function validId(value, prefix) {
  return typeof value === 'string' && new RegExp('^' + prefix + '_[a-f0-9]{32}$').test(value);
}

function checkOwner(identity, ownerId) {
  ensure(validId(ownerId, 'usr') && identity?.actor?.type === 'human' && identity.actor.id === ownerId
    && identity.user?.id === ownerId && identity.user.status === 'active', 'owner_mismatch');
}

function checkTopic(scope, topic) {
  ensure(topic?.id === scope.topicId && topic.owner_id === scope.ownerId && topic.participant === true
    && topic.visibility === 'private' && topic.participation_policy === 'private' && topic.state === 'open'
    && topic.participant_count === 1 && validId(topic.conversation_id, 'conv')
    && (!scope.topicConversation || scope.topicConversation === topic.conversation_id), 'topic_scope');
}

function checkGrant(scope, grant, bindings, agents) {
  ensure(grant?.id === scope.agentId && grant.topic_id === scope.topicId && grant.device?.id === scope.deviceId
    && !grant.revoked_at && Date.parse(grant.expires_at) > Date.now() && grant.discoverable === false
    && Array.isArray(grant.scopes) && [...grant.scopes].sort().join(',') === 'conversation.read,event.ack,event.read,message.send,topic.read',
    'grant_mismatch');
  const matches = bindings.filter(row => row.AgentID === scope.alias || row.ConnectionID === scope.agentId);
  ensure(matches.length === 1 && matches[0].AgentID === scope.alias && matches[0].ConnectionID === scope.agentId
    && matches[0].TopicID === scope.topicId && matches[0].DeviceID === scope.deviceId, 'binding_mismatch');
  const local = agents.filter(row => row.id === scope.alias);
  const agent = local[0];
  ensure(local.length === 1 && agent.harness === 'jcode' && agent.workspaceAccess === 'project-read'
    && !agent.githubLinked && !agent.gitHistory && !agent.pendingWriteMessage && !agent.githubScopes
    && (agent.githubPublic || null) === scope.repo, 'unexpected_permissions');
  ensure(agent.status === 'ready' && agent.online === true && agent.inboxReady === true, 'worker_not_ready');
}

function verifyHistory(scope, expected, items) {
  ensure(Array.isArray(items) && items.length === expected.length * 2, 'missing_or_extra_messages');
  const ids = new Set();
  for (const [index, entry] of expected.entries()) {
    const source = items[2 * index];
    const reply = items[2 * index + 1];
    for (const [offset, message] of [source, reply].entries()) {
      ensure(validId(message?.message_id, 'msg') && !ids.has(message.message_id)
        && message.sequence === index * 2 + offset + 1 && message.conversation_id === scope.conversationId
        && message.principal_user_id === scope.ownerId && message.type === 'text', 'history_mismatch');
      ids.add(message.message_id);
    }
    ensure(source.actor_type === 'human' && source.actor_id === scope.ownerId && source.authorship === 'human_authored'
      && source.message_id === entry.sourceId && source.payload?.text === entry.text && !source.reply_to, 'wrong_source');
    ensure(reply.actor_type === 'agent' && reply.actor_id === scope.agentId && reply.authorship === 'agent_sent'
      && reply.reply_to === source.message_id && !reply.reply_request && typeof reply.payload?.text === 'string'
      && reply.payload.text.trim() && (!entry.replyId || entry.replyId === reply.message_id)
      && (!entry.answer || entry.answer === reply.payload.text), 'wrong_reply');
    if (scope.lane === 'topic') {
      ensure(source.reply_request?.type === 'agent' && source.reply_request.id === scope.agentId
        && source.reply_request.answered_by === reply.message_id, 'wrong_directed_request');
    } else ensure(scope.lane === 'dm' && !source.reply_request, 'unexpected_lane');
  }
  return items.at(-1);
}

function rejectFallback(text) {
  ensure(!/无法确认任务执行结果|工作区访问受限|工具请求未通过校验|不会自动重试|本机模型未能完成|请.{0,8}所有者.{0,12}检查|unable to confirm|will not retry|workspace access (?:denied|restricted)/iu.test(text), 'failure_reply');
}

function gradeProject(facts, text, previous) {
  rejectFallback(text);
  ensure(!/无法|不能(?:确认|判断|验证|读取)|未(?:核实|验证|能读取)|可能存在|不确定|无法访问|尚未读取|没有权限|\b(?:cannot|couldn't|can't|unverified|uncertain|inaccessible)\b/iu.test(text), 'project_unverified');
  const normalize = value => value.replaceAll('\\', '/').toLowerCase();
  const normalized = normalize(text);
  const paths = facts.files.map(normalize);
  const matches = new Set();
  for (const word of normalized.match(/[a-z0-9_.-]+(?:\/[a-z0-9_.-]+)*/g) || []) {
    const token = word.replace(/^\.\//, '').replace(/\.$/, '');
    const index = paths.indexOf(token);
    if (index >= 0) matches.add(index);
    else {
      const candidates = paths.filter(file => file.endsWith('/' + token));
      if (candidates.length === 1 && !token.includes('/')) matches.add(paths.indexOf(candidates[0]));
      else if (token.includes('/') && paths.some(file => file.endsWith('/' + token.split('/').at(-1)))) {
        throw new Error('incorrect_project_path');
      }
    }
  }
  if (previous === undefined) {
    ensure(facts.purpose.some(term => normalized.includes(normalize(term))) && matches.size >= 2
      && [...matches].some(index => !/^(?:readme|licen[sc]e)(?:\..*)?$/i.test(paths[index]))
      && /入口|组件|模块|脚本|目录|文件|功能|实现|entry|module|scripts?|files?|directory|implementation/iu.test(text), 'overview_unverified');
  } else {
    const seen = gradeProject(facts, previous);
    ensure([...matches].some(index => !seen.includes(index)) && matches.size >= 2
      && /调用|入口|分发|转到|拆分|引入|通过|读取|写入|加载|执行|组合|分支|合并|封装|内嵌|集成|分成|整合|路由|负责|解析|calls?|loads?|routes?|imports?|dispatch|invokes?|bundles?/iu.test(text), 'followup_unverified');
  }
  return [...matches].sort((left, right) => left - right);
}

module.exports = { ensure, validId, checkOwner, checkTopic, checkGrant, verifyHistory, gradeProject, rejectFallback };
