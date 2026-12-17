import { useEffect } from 'react';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import type { Locale, Translate } from './locale';
import type { Agent, LastTurn } from './model';
import { isOnline, localWorkspace, needsModelRefresh, type Desktop, type View } from './state';

type Props = { desktop: Desktop; view: View; agent: Agent; locale: Locale; t: Translate };

function nextStep(turn: LastTurn) {
  switch (turn.code) {
    case 'MODEL_RATE_LIMITED': return 'turnNextLimit';
    case 'MODEL_REQUEST_REJECTED': return 'turnNextRejected';
    case 'MODEL_SERVICE_FAILED': return 'turnNextService';
    case 'TOOL_CALL_IDENTITY_INVALID': return 'turnNextToolIdentity';
    case 'TOOL_CALL_DUPLICATE': return 'turnNextToolDuplicate';
    case 'TOOL_CALL_LIMIT': return 'turnNextToolLimit';
    case 'TOOL_ARGUMENTS_INVALID': return 'turnNextToolArguments';
    case 'TOOL_NAME_INVALID': return 'turnNextToolName';
    case 'TOOL_BATCH_UNSUPPORTED': return 'turnNextToolBatch';
    case 'LOCAL_STATE_INVALID': return 'turnNextState';
    default: return `turnNext_${turn.stage}`;
  }
}

function TurnDetails({ turn, locale, t }: Pick<Props, 'locale' | 't'> & { turn: LastTurn }) {
  return <details>
    <summary><Text size="sm" weight="medium">{t('turnPrivate')}</Text></summary>
    <VStack paddingBlockStart={2} gap={2}>
      <dl className="inspector-facts">
        {(turn.code || turn.httpStatus) && <HStack gap={2} align="center">
          <dt>{t('turnCode')}</dt>
          <dd>{turn.code && <code>{turn.code}</code>}{turn.code && turn.httpStatus && ' · '}{turn.httpStatus && `HTTP ${turn.httpStatus}`}</dd>
        </HStack>}
        <HStack gap={2} align="center"><dt>{t('turnTools')}</dt><dd>{turn.toolCount.toLocaleString(locale)}</dd></HStack>
        <HStack gap={2} align="center"><dt>{t('turnDuration')}</dt><dd>{turn.elapsedMs.toLocaleString(locale)} {t('turnMilliseconds')}</dd></HStack>
        {turn.model && <HStack gap={2} align="center"><dt>{t('turnModel')}</dt><dd>{turn.model}</dd></HStack>}
        <HStack gap={2} align="center"><dt>{t('turnId')}</dt><dd><code>{turn.id}</code></dd></HStack>
      </dl>
      {turn.toolCount === 0 && <Text size="sm" color="secondary">{t('turnZeroObserved')}</Text>}
      <Text size="sm" color="secondary">{t('turnScope')}</Text>
    </VStack>
  </details>;
}

export function ReplyStatus({ desktop, view, agent, locale, t }: Props) {
  const workspace = view.phase === 'workspace' && view.page === 'devices' && view.selected.device === agent.id && isOnline(view)
    ? localWorkspace(view, agent) : undefined;
  const turn = workspace?.lastTurn;
  const device = workspace?.deviceId;
  useEffect(() => {
    if (device && !view.syncing) void desktop.localModel({ op: 'local_model' });
  }, [desktop, agent.id, device, workspace?.alias, workspace?.path, workspace?.mode, workspace?.harness,
    workspace?.revision, turn?.id, view.syncing]);
  if (!workspace) return null;
  const { report, notice, pending } = view.localModel;
  const provider = !report || pending || needsModelRefresh(notice) || report.provider?.source === 'agent' ||
    (report.status === 'connected' && !report.provider?.model) ? 'unknown' : `localModelStatus_${report.status}`;
  const inbox = workspace.inboxReady === undefined ? 'unknown' : workspace.inboxReady ? 'agentInboxReady' : 'agentInboxNotReady';

  return <VStack as="section" gap={2} paddingBlockStart={2} aria-label={t('agentReplies')}>
    <dl className="inspector-facts">
      <HStack gap={2} align="center"><dt>{t('agentInbox')}</dt><dd>{t(inbox)}</dd></HStack>
      <HStack gap={2} align="center">
        <dt>{t('turnLast')}</dt>
        <dd>{!turn ? t('turnAbsent') : <>
          <strong>{t(turn.outcome === 'success' ? 'turnSucceeded' : 'turnFailed')}</strong>
          {turn.outcome === 'failed' && ` · ${t(`turnStage_${turn.stage}`)}`} · {' '}
          <time dateTime={turn.at}>{new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' }).format(new Date(turn.at))}</time>
        </>}</dd>
      </HStack>
      <HStack gap={2} align="center"><dt>{t('deviceProvider')}</dt><dd>{t(provider)}</dd></HStack>
    </dl>
    {turn?.outcome === 'failed' ? <Text as="p" size="sm">
      <strong>{t('turnNext')}</strong> {t(nextStep(turn))} {t(turn.retrySafe ? 'turnRetrySafe' : 'turnNoReplay')}
    </Text> : workspace.inboxReady === false && <Text as="p" size="sm"><strong>{t('turnNext')}</strong> {t('turnNextInbox')}</Text>}
    {turn && <TurnDetails key={turn.id} turn={turn} locale={locale} t={t} />}
  </VStack>;
}
