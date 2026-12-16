import { useEffect, useId, useRef, useState } from 'react';
import { Button } from '@astryxdesign/core/Button';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Icon } from '@astryxdesign/core/Icon';
import { SegmentedControl, SegmentedControlItem } from '@astryxdesign/core/SegmentedControl';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { ArrowPathIcon, CheckIcon, ClipboardDocumentIcon, FolderOpenIcon } from '@heroicons/react/24/outline';
import type { Translate } from './locale';
import { authorization, workspaceConfig, workspaceModes, type Agent, type AgentWorkspace, type WorkspaceAccess, type WorkspacePermission } from './model';
import { isOnline, localWorkspace, type Desktop, type View } from './state';
import { Action, copyText, Notice } from './ui';

type Props = {
  desktop: Desktop; view: View; agent: Agent; name: string; translate: Translate;
  editing: boolean; blocked: boolean; pending: boolean; onPending: (busy: boolean) => void;
};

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
  const canManage = workspace && (choices.length > 0 || workspace.access !== 'read-only');
  const reason = !workspace ? unavailableReason(view, agent) : !isOnline(view) ? 'workspaceOffline'
    : editing && canManage ? 'workspaceFinishSettings' : '';
  const restriction = !workspace ? '' : !workspace.available ? 'workspaceUnavailable'
    : !choices.length ? 'workspaceNoTools' : workspace.harness === 'codex' ? 'workspaceCodex'
    : !choices.includes('workspace-full') ? 'workspaceReadTools' : '';
  const result = feedback && (!feedback.revision || feedback.revision === workspace?.revision) ? feedback.key : '';
  const notice = result === 'copied' || result === restriction || result === reason ? ''
    : result === 'workspaceAccessUnavailable' && restriction === 'workspaceUnavailable' ? 'workspaceAccessNotIncreased' : result;
  const pathNotice = ['copyFailed', 'workspaceOpenFailed', 'workspaceUnavailable'].includes(notice);
  const refresh = restriction === 'workspaceUnavailable' || ['workspaceLoadFailed', 'workspaceOffline', 'workspaceVerifyOnline'].includes(reason) ||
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

  const change = async (mode: WorkspaceAccess) => {
    if (!workspace || blocked || opening || reason) return;
    onPending(true);
    setFeedback(undefined);
    try {
      const issue = await desktop.changeWorkspaceAccess(agent.id, workspace, mode);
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
          : `${translate(workspace.mode === 'project' ? 'workspaceProject' : 'workspaceStandalone')} · ${workspace.harness === 'jcode' ? 'Jcode' : 'Codex'}`}
      </Text>}
    </HStack>
    {workspace && <>
      <HStack className="workspace-path" gap={1} align="center">
        {workspace.available ? <button type="button" className="workspace-open" title={translate('openWorkspace')}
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
      </HStack>
      <Notice>{pathNotice && translate(notice)}</Notice>
      <AccessControls key={JSON.stringify([workspaceConfig(workspace), reason])} workspace={workspace} choices={choices}
        name={name} translate={translate} configured={Boolean(restriction) || reason === 'workspaceOffline'}
        offline={reason === 'workspaceOffline'} disabled={blocked || opening || editing} change={change} />
      <Notice>{pending ? translate('deviceActionPending') : !pathNotice && notice && translate(notice)}</Notice>
      {restriction ? <p className="inspector-field-hint">{translate(restriction)}</p>
        : workspace.access !== 'read-only' && <p className="inspector-field-hint">{translate(`workspaceHint_${workspace.access}`)}</p>}
      {choices.length > 0 && !workspace.path.startsWith('/') && <p className="inspector-field-hint">{translate('workspaceWindowsCommands')}</p>}
      {canManage && <p className="inspector-field-hint">{translate('workspaceScope')}</p>}
    </>}
    {reason && <Text as="p" size="sm" color="secondary">{translate(reason)}</Text>}
    {!workspace && notice && <Notice>{translate(notice)}</Notice>}
    {refresh && !view.unconfirmedRemovals.has(agent.id) && <HStack>
      <Button type="button" size="sm" label={translate('refreshDeviceStatus')} icon={<Icon icon={ArrowPathIcon} />}
        isDisabled={blocked || view.syncing} onClick={() => { setFeedback(undefined); void desktop.refresh(true); }} />
    </HStack>}
  </VStack>;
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
          {revoking ? <Text as="p" size="sm">{translate('workspaceRevokeHint')}</Text> : <>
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
