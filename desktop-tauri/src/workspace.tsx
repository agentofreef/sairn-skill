import { useId, useState } from 'react';
import { Button } from '@astryxdesign/core/Button';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Icon } from '@astryxdesign/core/Icon';
import { RadioList, RadioListItem } from '@astryxdesign/core/RadioList';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { ArrowPathIcon, ClipboardDocumentIcon } from '@heroicons/react/24/outline';
import type { Translate } from './locale';
import { authorization, workspaceModes, type Agent, type AgentWorkspace, type WorkspaceAccess, type WorkspacePermission } from './model';
import { isOnline, localWorkspace, type Desktop, type View } from './state';
import { copyText, Notice } from './ui';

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

export function WorkspacePanel({ desktop, view, agent, name, translate, editing, blocked, pending, onPending }: Props) {
  const workspace = localWorkspace(view, agent);
  const [feedback, setFeedback] = useState<{ key: string; revision?: string }>();
  const choices = workspace ? workspaceModes(workspace) : [];
  const canManage = workspace && (choices.length > 0 || workspace.access !== 'read-only');
  const reason = !workspace ? unavailableReason(view, agent) : !isOnline(view) ? 'workspaceOffline'
    : editing && canManage ? 'workspaceFinishSettings' : '';
  const restriction = !workspace ? '' : !workspace.available ? 'workspaceUnavailable'
    : !choices.length ? 'workspaceNoTools' : workspace.harness === 'codex' ? 'workspaceCodex'
    : !choices.includes('workspace-full') ? 'workspaceReadTools' : '';
  const result = feedback && (!feedback.revision || feedback.revision === workspace?.revision) ? feedback.key : '';
  const notice = result === 'workspaceAccessUnavailable' && restriction === 'workspaceUnavailable' ? 'workspaceAccessNotIncreased' : result;
  const refresh = restriction === 'workspaceUnavailable' || ['workspaceLoadFailed', 'workspaceOffline', 'workspaceVerifyOnline'].includes(reason) ||
    (reason === 'workspaceVerify' && !agent.revoked && authorization(agent) !== 'expired') ||
    ['workspaceUnconfirmed', 'workspaceRejected', 'workspaceChanged', 'workspaceAccessUnavailable'].includes(notice);

  const selectedWorkspace = () => {
    const snapshot = desktop.get();
    const selected = snapshot.devices.find(row => row.id === snapshot.selected.device);
    if (snapshot.page === 'devices' && selected?.id === agent.id) return localWorkspace(snapshot, selected);
  };

  const change = async (mode: WorkspaceAccess) => {
    if (!workspace || blocked || reason) return;
    onPending(true);
    setFeedback(undefined);
    try {
      const issue = await desktop.changeWorkspaceAccess(agent.id, workspace, mode);
      const fresh = selectedWorkspace();
      setFeedback(!issue && fresh?.access === mode ? { key: mode === 'read-only' ? 'workspaceRevoked' : 'workspaceSaved', revision: fresh.revision }
        : { key: issue || 'workspaceUnconfirmed' });
    } finally {
      onPending(false);
    }
  };

  return <VStack as="section" className="inspector-card inspector-workpath" padding={4} gap={2} aria-label={translate('localWorkspace')}>
    <HStack align="center" justify="between" wrap="wrap" gap={2}>
      <h2 className="inspector-section-title">{translate('localWorkspace')}</h2>
      {workspace && <Text size="sm" color="secondary">{translate(workspace.mode === 'project' ? 'workspaceProject' : 'workspaceStandalone')} · {workspace.harness === 'jcode' ? 'Jcode' : 'Codex'}</Text>}
    </HStack>
    {workspace && <>
      <HStack className="workspace-path" gap={2} align="center" wrap="wrap">
        <code dir="ltr">{workspace.path}</code>
        <Button size="sm" variant="ghost" label={translate('copyWorkspacePath')} icon={<Icon icon={ClipboardDocumentIcon} />}
          onClick={() => {
            if (selectedWorkspace() !== workspace) return;
            void copyText(workspace.path).then(copied => {
              if (selectedWorkspace() === workspace) setFeedback({ key: copied ? 'copied' : 'copyFailed', revision: workspace.revision });
            });
          }} />
      </HStack>
      {restriction && <Text as="p" size="sm" color="secondary">{translate(restriction)}</Text>}
      <HStack align="center" justify="between" wrap="wrap" gap={2}>
        <Text size="sm" weight="medium">{translate(restriction || reason === 'workspaceOffline' ? 'workspaceConfigured' : 'workspaceAccess')}: {translate(workspace.access === 'read-only' ? 'workspaceNotGranted' : `workspace_${workspace.access}`)}</Text>
        {!reason && canManage && <AccessDialog key={JSON.stringify(workspace)} workspace={workspace} choices={choices}
          name={name} translate={translate} disabled={blocked} change={change} />}
      </HStack>
      {!restriction && workspace.access === 'workspace-full' && <p className="inspector-field-hint">{translate('workspaceHint_workspace-full')}</p>}
      {canManage && <p className="inspector-field-hint">{translate('workspaceScope')}</p>}
    </>}
    {reason && <Text as="p" size="sm" color="secondary">{translate(reason)}</Text>}
    <Notice>{pending ? translate('deviceActionPending') : notice && translate(notice)}</Notice>
    {refresh && !view.unconfirmedRemovals.has(agent.id) && <HStack>
      <Button size="sm" label={translate('refreshDeviceStatus')} icon={<Icon icon={ArrowPathIcon} />}
        isDisabled={blocked || view.syncing} onClick={() => { setFeedback(undefined); void desktop.refresh(true); }} />
    </HStack>}
  </VStack>;
}

function AccessDialog({ workspace, choices, name, translate, disabled, change }: {
  workspace: AgentWorkspace; choices: WorkspacePermission[]; name: string; translate: Translate; disabled: boolean; change: (mode: WorkspaceAccess) => void;
}) {
  const [action, setAction] = useState<WorkspacePermission | 'choose' | 'revoke'>();
  const description = useId();
  const revoking = action === 'revoke';
  const mode = choices.find(choice => choice === action);
  const target = revoking ? 'read-only' : mode;
  const confirm = revoking ? 'workspaceConfirmRevoke' : mode === 'workspace-full' ? 'workspaceConfirmWrite'
    : mode === 'workspace-read' ? 'workspaceConfirmRead' : 'workspaceConfirm';
  return <>
    <HStack align="center" wrap="wrap" gap={2}>
      {choices.some(choice => choice !== workspace.access) && <Button size="sm" label={translate('changeWorkspaceAccess')} isDisabled={disabled}
        onClick={() => setAction(choices.find(choice => choice === workspace.access) ?? 'choose')} />}
      {workspace.access !== 'read-only' && <Button size="sm" variant="ghost" label={translate('workspaceRevoke')} isDisabled={disabled}
        onClick={() => setAction('revoke')} />}
    </HStack>
    <Dialog isOpen={action !== undefined} aria-describedby={description} onOpenChange={open => { if (!open) setAction(undefined); }}>
      <DialogHeader title={translate(revoking ? 'workspaceRevokeTitle' : 'workspaceAccessTitle').replace('{agent}', name)} />
      <VStack className="inspector-workpath" gap={3}>
        <code dir="ltr">{workspace.path}</code>
        {!revoking && <RadioList label={translate('workspaceAccess')} value={mode ?? ''} onChange={value => setAction(choices.find(choice => choice === value) ?? 'choose')}>
          {choices.map(choice => <RadioListItem key={choice} value={choice} label={translate(`workspace_${choice}`)} />)}
        </RadioList>}
        <VStack id={description} gap={2}>
          {revoking ? <Text as="p" size="sm">{translate('workspaceRevokeHint')}</Text> : <>
            {mode && <Text as="p" size="sm">{translate(workspace.harness === 'codex' ? 'workspaceCodex' : `workspaceHint_${mode}`)}</Text>}
            <Text as="p" size="sm" color="secondary">{translate('workspaceScope')}</Text>
          </>}
        </VStack>
        <HStack justify="end" wrap="wrap" gap={2}>
          <Button label={translate('cancel')} onClick={() => setAction(undefined)} />
          <Button label={translate(confirm)} variant={revoking ? 'destructive' : 'primary'}
            isDisabled={disabled || !target || target === workspace.access} onClick={() => {
              if (!disabled && target && target !== workspace.access) change(target);
              setAction(undefined);
            }} />
        </HStack>
      </VStack>
    </Dialog>
  </>;
}
