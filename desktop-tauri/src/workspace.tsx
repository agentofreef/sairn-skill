import { useEffect, useId, useRef, useState } from 'react';
import { Button } from '@astryxdesign/core/Button';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Icon } from '@astryxdesign/core/Icon';
import { SegmentedControl, SegmentedControlItem } from '@astryxdesign/core/SegmentedControl';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { TextInput } from '@astryxdesign/core/TextInput';
import { ArrowPathIcon, CheckIcon, ClipboardDocumentIcon, FolderOpenIcon } from '@heroicons/react/24/outline';
import type { Translate } from './locale';
import { authorization, canLinkProject, validProjectRoot, workspaceConfig, workspaceModes, type Agent, type AgentWorkspace, type WorkspaceAccess, type WorkspacePermission } from './model';
import { isOnline, localWorkspace, type Desktop, type View } from './state';
import { Action, copyText, Notice } from './ui';

type Props = {
  desktop: Desktop; view: View; agent: Agent; name: string; translate: Translate;
  editing: boolean; blocked: boolean; pending: boolean; onPending: (busy: boolean) => void;
};

const modeLabels = { project: 'workspaceProject', standalone: 'workspaceStandalone', live: 'workspaceLive', unlinked: 'workspaceUnlinked' };

function unavailableReason(view: View, agent: Agent) {
  if (!view.account || authorization(agent) !== 'active' || view.unconfirmedRemovals.has(agent.id)) return 'workspaceVerify';
  if (!agent.device?.id) return 'workspaceUnbound';
  if (view.settings?.workspaces && view.workspaceBindings.get(agent.id) !== agent.device.id) return 'workspaceVerifyOnline';
  if (view.workspaceLoadFailed) return 'workspaceLoadFailed';
  if (!view.settings) return 'checkingList';
  return view.settings.workspaces ? 'workspaceNotLocal' : 'workspaceLegacy';
}

function FolderPath({ path }: { path: string }) {
  const start = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\')) + 1;
  return <code dir="ltr">{path.slice(0, start)}<strong>{path.slice(start)}</strong></code>;
}

export function WorkspacePanel({ desktop, view, agent, name, translate, editing, blocked, pending, onPending }: Props) {
  const workspace = localWorkspace(view, agent);
  const [feedback, setFeedback] = useState<{ key: string; revision?: string }>();
  const [opening, setOpening] = useState(false);
  const panel = useRef<HTMLElement>(null);
  const wasPending = useRef(false);
  useEffect(() => {
    const current = panel.current;
    if (wasPending.current && !pending && current && document.activeElement === document.body) {
      const next = current.querySelector<HTMLElement>('[role="radio"][aria-checked="true"]')
        ?? current.querySelector<HTMLElement>('[role="radio"], .workspace-access button:enabled')
        ?? current.querySelector<HTMLElement>('button:enabled');
      next?.focus({ preventScroll: true });
    }
    wasPending.current = pending;
  }, [pending]);
  useEffect(() => {
    if (feedback?.key !== 'copied') return;
    const reset = window.setTimeout(() => setFeedback(undefined), 2000);
    return () => window.clearTimeout(reset);
  }, [feedback]);
  const choices = workspace ? workspaceModes(workspace) : [];
  const live = workspace?.mode === 'live';
  const unlinked = workspace?.mode === 'unlinked';
  const linkProject = workspace && canLinkProject(workspace);
  const canManage = workspace && (linkProject || choices.length > 0 || workspace.access !== 'read-only');
  const reason = !workspace ? unavailableReason(view, agent) : !isOnline(view) ? 'workspaceOffline'
    : editing && canManage ? 'workspaceFinishSettings' : '';
  const accessKey = workspace && JSON.stringify([agent.id, workspaceConfig(workspace), reason]);
  const restriction = !workspace || unlinked ? '' : live ? (workspace.available ? '' : 'workspaceLiveUnavailable')
    : !workspace.available ? 'workspaceUnavailable'
    : !choices.length ? 'workspaceNoTools' : workspace.harness === 'codex' ? 'workspaceCodex'
    : !choices.includes('workspace-full') ? 'workspaceReadTools' : '';
  const result = feedback && (!feedback.revision || feedback.revision === workspace?.revision) ? feedback.key : '';
  const notice = result === 'copied' || result === restriction || result === reason ? ''
    : result === 'workspaceAccessUnavailable' && restriction === 'workspaceUnavailable' ? 'workspaceAccessNotIncreased' : result;
  const pathNotice = ['copyFailed', 'workspaceOpenFailed', 'workspaceUnavailable'].includes(notice);
  const refresh = ['workspaceUnavailable', 'workspaceLiveUnavailable'].includes(restriction) || ['workspaceLoadFailed', 'workspaceOffline', 'workspaceVerifyOnline'].includes(reason) ||
    (reason === 'workspaceVerify' && !agent.revoked && authorization(agent) !== 'expired') ||
    ['workspaceUnconfirmed', 'workspaceRejected', 'workspaceChanged', 'workspaceAccessUnavailable', 'workspaceUnavailable', 'workspaceOpenFailed'].includes(notice);

  const open = async () => {
    if (!workspace || blocked || opening) return;
    setOpening(true);
    setFeedback(undefined);
    try {
      const issue = await desktop.openWorkspace(agent.id, workspace);
      if (issue) setFeedback({ key: issue, revision: workspace.revision });
    } finally {
      setOpening(false);
    }
  };

  const change = async (mode: WorkspaceAccess, projectRoot?: string) => {
    if (!workspace || blocked || opening || reason) return;
    onPending(true);
    setFeedback(undefined);
    try {
      const issue = await desktop.changeWorkspaceAccess(agent.id, workspace, mode, projectRoot);
      const fresh = desktop.selectedWorkspace(agent.id);
      setFeedback(!issue && fresh?.access === mode ? { key: mode === 'read-only' ? 'workspaceRevoked' : 'workspaceSaved', revision: fresh.revision }
        : { key: issue || 'workspaceUnconfirmed' });
    } finally {
      onPending(false);
    }
  };

  return <VStack as="section" ref={panel} className="inspector-workpath" gap={2} aria-label={translate('localWorkspace')}>
    <HStack align="center" justify="between" wrap="wrap" gap={2}>
      <h3 className="inspector-label">{translate('localWorkspace')}</h3>
      {workspace && <Text size="sm" color="secondary" role="status">
        {opening ? translate('openingWorkspace') : result === 'copied' ? translate('copied')
          : `${translate(modeLabels[workspace.mode])} · ${workspace.harness === 'jcode' ? 'Jcode' : 'Codex'}`}
      </Text>}
    </HStack>
    {workspace && <>
      {!unlinked && <HStack className="workspace-path" gap={1} align="center">
        {workspace.available && !live ? <button type="button" className="workspace-open" title={translate('openWorkspace')}
          aria-label={`${translate('openWorkspace')}: ${workspace.path}`} aria-busy={opening} disabled={blocked || opening} onClick={open}>
          <FolderOpenIcon aria-hidden="true" />
          <FolderPath path={workspace.path} />
        </button> : <code dir="ltr">{workspace.path}</code>}
        <Action type="button" label={translate('copyWorkspacePath')} icon={result === 'copied' ? CheckIcon : ClipboardDocumentIcon}
          onClick={() => {
            if (desktop.selectedWorkspace(agent.id) !== workspace) return;
            void copyText(workspace.path).then(copied => {
              if (desktop.selectedWorkspace(agent.id) === workspace) setFeedback({ key: copied ? 'copied' : 'copyFailed', revision: workspace.revision });
            });
          }} />
      </HStack>}
      <Notice>{pathNotice && translate(notice)}</Notice>
      <AccessControls key={accessKey} workspace={workspace} choices={choices}
        name={name} translate={translate} configured={Boolean(restriction) || reason === 'workspaceOffline'}
        offline={reason === 'workspaceOffline'} disabled={blocked || opening || editing} change={change} />
      <Notice>{pending ? translate('deviceActionPending') : !pathNotice && notice && translate(notice)}</Notice>
      {restriction ? <p className="inspector-field-hint">{translate(restriction)}</p>
        : live ? <p className="inspector-field-hint">{translate('workspaceLiveRead')}</p>
        : unlinked ? <p className="inspector-field-hint">{translate('workspaceUnlinkedHint')}</p>
        : workspace.access !== 'read-only' && <p className="inspector-field-hint">{translate(`workspaceHint_${workspace.access}`)}</p>}
      {choices.length > 0 && !workspace.path.startsWith('/') && <p className="inspector-field-hint">{translate('workspaceWindowsCommands')}</p>}
      {canManage && !unlinked && <p className="inspector-field-hint">{translate(live ? 'workspaceLiveScope' : 'workspaceScope')}</p>}
      {linkProject && reason !== 'workspaceOffline' && <LiveProjectGrant key={`live:${accessKey}`}
        name={name} translate={translate} workspacePath={workspace.path} disabled={blocked || opening || editing}
        grant={path => change('project-read', path)} />}
    </>}
    {reason && <Text as="p" size="sm" color="secondary">{translate(reason)}</Text>}
    {!workspace && notice && <Notice>{translate(notice)}</Notice>}
    {refresh && !view.unconfirmedRemovals.has(agent.id) && <HStack>
      <Button type="button" size="sm" label={translate('refreshDeviceStatus')} icon={<Icon icon={ArrowPathIcon} />}
        isDisabled={blocked || view.syncing} onClick={() => { setFeedback(undefined); void desktop.refresh(true); }} />
    </HStack>}
  </VStack>;
}

function LiveProjectGrant({ name, translate, workspacePath, disabled, grant }: {
  name: string; translate: Translate; workspacePath: string; disabled: boolean; grant: (path: string) => void;
}) {
  const [draft, setDraft] = useState<string>();
  const [review, setReview] = useState<string>();
  if (draft === undefined) return <HStack>
    <Button type="button" size="sm" label={translate('workspaceLinkProject')} isDisabled={disabled} onClick={() => setDraft('')} />
  </HStack>;
  const valid = validProjectRoot(draft, workspacePath);
  return <VStack gap={2}>
    <TextInput label={translate('workspaceProjectRoot')} value={draft} onChange={setDraft} hasAutoFocus
      autoComplete="off" hasSpellCheck={false} hasAutoCorrect={false} autoCapitalize="off" isDisabled={disabled}
      onKeyDown={event => { if (event.key === 'Enter') event.preventDefault(); }}
      description={translate('workspaceProjectExample').replace('{path}', workspacePath.startsWith('/') ? '/Users/me/Projects/Notes' : 'C:\\Projects\\Notes')}
      status={draft && !valid ? { type: 'error', message: translate('workspaceInvalidProject') } : undefined} />
    <HStack gap={2} wrap="wrap">
      <Button type="button" size="sm" label={translate('cancel')} onClick={() => setDraft(undefined)} />
      <Button type="button" size="sm" label={translate('workspaceReviewProject')} isDisabled={disabled || !valid}
        onClick={() => { if (valid && !disabled) setReview(draft); }} />
    </HStack>
    {review && !disabled && <LiveProjectConfirmation name={name} translate={translate} path={review}
      cancel={() => setReview(undefined)} confirm={() => { setReview(undefined); setDraft(undefined); grant(review); }} />}
  </VStack>;
}

export function LiveProjectConfirmation({ name, path, translate, cancel, confirm }: {
  name: string; path: string; translate: Translate; cancel: () => void; confirm: () => void;
}) {
  const description = useId();
  return <Dialog width="32rem" isOpen aria-describedby={description} onOpenChange={open => { if (!open) cancel(); }}>
    <DialogHeader title={translate('workspaceProjectTitle').replace('{agent}', name)} />
    <VStack className="inspector-workpath" gap={3} paddingInline={4}>
      <VStack id={description} gap={2}>
        <FolderPath path={path} />
        <Text as="p" size="sm">{translate('workspaceLiveRead')}</Text>
        <Text as="p" size="sm"><strong>{translate('workspaceLiveScope')}</strong></Text>
        <Text as="p" size="sm" color="secondary">{translate('workspaceProjectReplace')}</Text>
      </VStack>
      <HStack justify="end" wrap="wrap" gap={2}>
        <Button type="button" label={translate('cancel')} onClick={cancel} />
        <Button type="button" label={translate('workspaceConfirmProject')} variant="primary" onClick={confirm} />
      </HStack>
    </VStack>
  </Dialog>;
}

function AccessControls({ workspace, choices, name, translate, disabled, configured, offline, change }: {
  workspace: AgentWorkspace; choices: WorkspacePermission[]; name: string; translate: Translate;
  disabled: boolean; configured: boolean; offline: boolean; change: (mode: WorkspaceAccess) => void;
}) {
  const [target, setTarget] = useState<WorkspaceAccess>();
  const description = useId();
  const revoking = target === 'read-only';
  const granted = workspace.access !== 'read-only';
  const label = translate(configured ? 'workspaceConfigured' : 'workspaceAccess');
  const status = translate(granted ? `workspace_${workspace.access}` : 'workspaceNotGranted');
  if (offline || (!choices.length && !granted)) return <p className="inspector-label">{label}: {status}</p>;
  const segmented = choices.length === 2;
  const confirm = revoking ? 'workspaceConfirmRevoke' : target === 'workspace-full' ? 'workspaceConfirmWrite' : 'workspaceConfirmRead';
  return <>
    <HStack className="workspace-access" align="center" justify="between" wrap="wrap" gap={2} paddingBlockStart={1}>
      <HStack align="center" wrap="wrap" gap={3}>
        <p className="inspector-label">{segmented && granted ? label : `${label}: ${status}`}</p>
        {segmented && <SegmentedControl label={label} value={workspace.access} isDisabled={disabled}
          onChange={value => setTarget(choices.find(choice => choice === value))}>
          {choices.map(choice => <SegmentedControlItem key={choice} value={choice} label={translate(`workspace_${choice}`)}
            icon={choice === workspace.access ? <Icon icon={CheckIcon} /> : undefined} />)}
        </SegmentedControl>}
        {choices.length === 1 && choices[0] !== workspace.access &&
          <Button type="button" size="sm" label={translate('workspaceConfirmRead')} isDisabled={disabled} onClick={() => setTarget(choices[0])} />}
      </HStack>
      {granted && <Button type="button" size="sm" variant="ghost" label={translate('workspaceRevoke')} isDisabled={disabled}
        onClick={() => setTarget('read-only')} />}
    </HStack>
    <Dialog width="32rem" isOpen={target !== undefined && !disabled} aria-describedby={target ? description : undefined}
      onOpenChange={open => { if (!open) setTarget(undefined); }}>
      <DialogHeader title={translate(revoking ? 'workspaceRevokeTitle' : 'workspaceAccessTitle').replace('{agent}', name)} />
      {target && <VStack className="inspector-workpath" gap={3} paddingInline={4}>
        <FolderPath path={workspace.path} />
        <VStack id={description} gap={2}>
          {revoking ? <Text as="p" size="sm">{translate(workspace.mode === 'live' ? 'workspaceRevokeLiveHint' : 'workspaceRevokeHint')}</Text> : <>
            <Text as="p" size="sm">{translate(workspace.harness === 'codex' ? 'workspaceCodex' : `workspaceHint_${target}`)}</Text>
            <Text as="p" size="sm" color="secondary">{translate('workspaceScope')}</Text>
          </>}
        </VStack>
        <HStack justify="end" wrap="wrap" gap={2}>
          <Button type="button" label={translate('cancel')} onClick={() => setTarget(undefined)} />
          <Button type="button" label={translate(confirm)} variant={revoking ? 'destructive' : 'primary'}
            isDisabled={disabled || target === workspace.access} onClick={() => {
              if (!disabled && target !== workspace.access) change(target);
              setTarget(undefined);
            }} />
        </HStack>
      </VStack>}
    </Dialog>
  </>;
}
