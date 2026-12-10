import { useCallback, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import { Button } from '@astryxdesign/core/Button';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Heading } from '@astryxdesign/core/Heading';
import { Icon } from '@astryxdesign/core/Icon';
import { Layout, LayoutContent, LayoutFooter, LayoutHeader } from '@astryxdesign/core/Layout';
import { SegmentedControl, SegmentedControlItem } from '@astryxdesign/core/SegmentedControl';
import { HStack, StackItem, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { TextInput } from '@astryxdesign/core/TextInput';
import { ArrowLeftIcon, ArrowPathIcon, ArrowTopRightOnSquareIcon, ChevronRightIcon, ClipboardDocumentIcon, ComputerDesktopIcon, EyeIcon, EyeSlashIcon, TrashIcon, XMarkIcon } from '@heroicons/react/24/outline';
import type { Locale, Translate } from './locale';
import { LocalModel } from './local-model';
import { agentPresence, authorization, validSettings, type Agent, type Settings } from './model';
import type { Desktop, View } from './state';
import { Action, copyText, Identity, Notice, RowButton } from './ui';

type Props = { desktop: Desktop; view: View; t: Translate; locale: Locale };
export type LeaveDevice = (leave: () => void, opener: HTMLButtonElement) => void;
const contactFilters = ['all', 'people', 'myAgents'];

function HelpButton({ desktop, t, target, context, primary }: Pick<Props, 'desktop' | 't'> & {
  target: Parameters<Desktop['openHelp']>[0]; context?: string; primary?: boolean;
}) {
  const [status, setStatus] = useState<'opening' | 'failed'>();
  const label = t(target === 'contacts' ? 'openContactsWeb' : 'openSetupGuide');
  return <VStack gap={1}>
    <Button label={label} aria-label={context ? `${label} · ${context}` : label} icon={<Icon icon={ArrowTopRightOnSquareIcon} />}
      variant={primary ? 'primary' : 'ghost'} size={primary ? 'md' : 'sm'} isLoading={status === 'opening'} onClick={() => {
        setStatus('opening');
        void desktop.openHelp(target).then(opened => setStatus(opened ? undefined : 'failed'));
      }} />
    {status === 'failed' && <Notice>{t('helpBrowserUnavailable')}</Notice>}
  </VStack>;
}

export function Contacts({ desktop, view, t, locale }: Props) {
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState('all');
  const [notice, setNotice] = useState('');
  const [opening, setOpening] = useState<string>();
  const inFlight = useRef(false);
  const searchInput = useRef<HTMLInputElement>(null);
  const term = query.trim().toLocaleLowerCase(locale);
  const matches = (name: string) => name.toLocaleLowerCase(locale).includes(term);
  const contacts = filter === 'myAgents' ? [] : view.contacts.filter(contact => matches(contact.name));
  const agents = filter === 'people' || !view.account ? [] : view.devices.filter(agent => authorization(agent) === 'active').map(agent => ({
    id: agent.id, name: view.settings?.items[agent.id]?.name ?? agent.name, agent,
  })).filter(entry => matches(entry.name));
  const checking = (filter !== 'myAgents' && !view.loaded.contacts) || (filter !== 'people' && !view.loaded.devices);
  const openAgent = (id: string) => {
    if (inFlight.current) return;
    inFlight.current = true;
    setOpening(id);
    setNotice('');
    void desktop.openAgentDM(id).then(opened => { if (!opened) setNotice('actionUnavailable'); }).finally(() => {
      inFlight.current = false; setOpening(undefined);
    });
  };

  return <Layout content={<LayoutContent>
    <VStack as="section" className="page" gap={4} padding={6}>
      <Heading level={1}>{t('contacts')}</Heading>
      <HStack align="center" gap={2} className="directory-tools directory-search">
        <StackItem size="static">
          <SegmentedControl label={t('contactFilters')} value={filter} onChange={value => { setFilter(value); setNotice(''); }}>
            {contactFilters.map(value => <SegmentedControlItem key={value} label={t(value)} value={value} />)}
          </SegmentedControl>
        </StackItem>
        <TextInput ref={searchInput} label={t('searchContacts')} isLabelHidden type="search" size="sm" placeholder={t('searchContacts')} value={query}
          onChange={setQuery} containerClassName="search-field" width="100%" />
        {query && <Action label={t('clear')} icon={XMarkIcon} onClick={() => { setQuery(''); searchInput.current?.focus(); }} />}
      </HStack>
      <Notice>{notice && t(notice)}</Notice>
      {checking && contacts.length + agents.length > 0 && <Notice>{t('contactsPartial')}</Notice>}
      {contacts.length + agents.length > 0 ? <ul className="record-list" aria-label={t('contacts')}>
        {contacts.map(contact => {
          const room = view.dms.find(row => !row.agent && row.user === contact.id && !view.denied.has(row.id));
          const friend = contact.detail === 'friends';
          const dmStatus = friend && !room ? (view.loaded.dms ? 'noConversation' : 'checkingList') : undefined;
          const hint = friend ? (room ? undefined : view.loaded.dms ? 'contactNoDmHint' : 'listRecovery')
            : contact.detail === 'incoming' ? 'contactIncomingHint' : 'contactOutgoingHint';
          return <li key={contact.id}>
            <HStack gap={3} padding={3} align="center">
              <Identity name={contact.name} src={contact.avatar} t={t} />
              <VStack gap={1} className="directory-name">
                <Text weight="semibold">{contact.name}</Text>
                <Text size="sm" color="secondary">{t(friend ? 'friend' : contact.detail)}{dmStatus && ` · ${t(dmStatus)}`}</Text>
                {hint && <Text size="sm" color="secondary">{t(hint)}</Text>}
              </VStack>
              {room && <Button label={`${t('openConversation')} · ${contact.name}`} size="sm" variant="ghost" onClick={() => desktop.select('dm', room.id)}>
                {t('openConversation')}
              </Button>}
              {!room && (!friend || view.loaded.dms) && <HelpButton desktop={desktop} t={t} target="contacts" context={contact.name} />}
            </HStack>
          </li>;
        })}
        {agents.map(({ id, name, agent }) => <li key={id}>
          <HStack gap={3} padding={3} align="center">
            <Identity name={view.account?.name ?? name} src={view.account?.avatar} presence={agentPresence(agent)} t={t} />
            <VStack gap={1} className="directory-name">
              <Text weight="semibold">{name}</Text>
              <Text size="sm" color="secondary">{t('agentOf')} {view.account?.name}</Text>
            </VStack>
            <HStack className="directory-actions" gap={1} justify="end" wrap="wrap">
              <Button label={`${t('openConversation')} · ${name}`} size="sm" variant="ghost" isLoading={opening === id}
                isDisabled={opening !== undefined && opening !== id} onClick={() => openAgent(id)}>{t('openConversation')}</Button>
              <Button label={`${t('viewAgent')} · ${name}`} size="sm" variant="ghost" onClick={() => desktop.selectDevice(id)}>{t('viewAgent')}</Button>
            </HStack>
          </HStack>
        </li>)}
      </ul> : <VStack gap={2}>
        <VStack gap={1} role="status">
          <Heading level={3} accessibilityLevel={2}>{t(checking ? 'checkingList' : term ? 'noMatches' : filter === 'myAgents' ? 'noAuthorizedAgents' : 'noContacts')}</Heading>
          <Text as="p" color="secondary">{t(checking ? 'listRecovery' : term ? 'contactsSearchHint' : filter === 'myAgents' ? 'connectAgentHint' : 'contactsEmptyHint')}</Text>
        </VStack>
        {!checking && term && <HStack><Action label={t('resetFilters')} icon={ArrowPathIcon} labeled onClick={() => {
          setFilter('all'); setQuery(''); searchInput.current?.focus();
        }} /></HStack>}
      </VStack>}
    </VStack>
  </LayoutContent>} />;
}

function isHidden(agent: Agent, view: View) {
  return agent.revoked && (agent.hidden || view.hidden.has(agent.id) || view.settings?.hidden.includes(agent.id));
}

export function Devices({ desktop, view, t, leaveDevice }: Props & { leaveDevice?: RefObject<LeaveDevice | null> }) {
  const [showHidden, setShowHidden] = useState(false);
  const [showLocalModel, setShowLocalModel] = useState(false);
  const [rosterNotice, setRosterNotice] = useState('');
  const heading = useRef<HTMLHeadingElement>(null);
  const localModelButton = useRef<HTMLButtonElement>(null);
  const previous = useRef<string | undefined>(undefined);
  const groups = useMemo(() => {
    const groups = new Map<string, { name?: string; status?: Agent['presence']; agents: Agent[] }>();
    for (const agent of view.devices) {
      if (!showHidden && isHidden(agent, view)) continue;
      const device = agent.device;
      const key = device?.id ?? device?.name ?? '';
      const group = groups.get(key) ?? { name: device?.name, status: device?.presence, agents: [] };
      group.agents.push(agent);
      groups.set(key, group);
    }
    return [...groups.entries()];
  }, [view.devices, view.hidden, view.settings, showHidden]);
  const selected = view.devices.find(row => row.id === view.selected.device);
  const selectedId = selected?.id ?? (showLocalModel ? 'local-model' : undefined);
  const hiddenExists = view.devices.some(row => isHidden(row, view));
  useLayoutEffect(() => {
    if (!selectedId && previous.current) {
      const target = previous.current === 'local-model' ? localModelButton.current : document.getElementById(`device-${previous.current}`);
      (target ?? heading.current)?.focus();
    } else if (selectedId) heading.current?.focus();
    previous.current = selectedId;
  }, [selectedId]);

  if (selected) return <Inspector key={selected.id} agent={selected} desktop={desktop} view={view} t={t} heading={heading}
    report={setRosterNotice} leaveDevice={leaveDevice} />;
  if (showLocalModel) return <LocalModel desktop={desktop} view={view} t={t} heading={heading} onBack={() => setShowLocalModel(false)} />;
  return <Layout content={<LayoutContent>
      <VStack as="section" className="page" gap={4} padding={6}>
        <HStack as="header" gap={3} align="center" justify="between" wrap="wrap">
          <VStack gap={2}>
            <Heading level={1} ref={heading} tabIndex={-1}>{t('devices')}</Heading>
            {groups.length > 0 && <Text as="p" color="secondary">{t('devicesIntro')}</Text>}
          </VStack>
          <HStack gap={2} align="center" wrap="wrap">
            {(hiddenExists || showHidden) && <Button label={t(showHidden ? 'hideHidden' : 'showHidden')} size="sm" variant="ghost"
              icon={<Icon icon={showHidden ? EyeSlashIcon : EyeIcon} />}
              aria-pressed={showHidden}
              onClick={() => setShowHidden(value => !value)} />}
            <Button ref={localModelButton} label={t('localModel')} size="sm" onClick={() => setShowLocalModel(true)} />
          </HStack>
        </HStack>
        <Notice>{rosterNotice && t(rosterNotice)}</Notice>
        {groups.length ? groups.map(([key, group]) => <VStack as="section" gap={2} key={key}>
          <HStack className="device-group" gap={2} align="center" wrap="wrap" data-presence={group.status}>
            <ComputerDesktopIcon aria-hidden="true" />
            <Heading level={3} accessibilityLevel={2} className="directory-name">{group.name || t('noDevice')}</Heading>
            {group.status && <Text color="secondary" size="sm">{t(group.status)}</Text>}
          </HStack>
          <ul className="record-list" aria-label={group.name || t('noDevice')}>
            {group.agents.map(agent => {
              const name = view.settings?.items[agent.id]?.name ?? agent.name;
              const access = authorization(agent);
              const accessLabel = view.unconfirmedRemovals.has(agent.id) ? t('removalUnconfirmedStatus') : t(access);
              return <li key={agent.id}>
                <RowButton id={`device-${agent.id}`} onClick={() => { setRosterNotice(''); desktop.selectDevice(agent.id); }}>
                  <Identity name={view.account?.name ?? name} src={view.account?.avatar} presence={agent.presence} t={t} />
                  <VStack as="span" gap={1} className="directory-name">
                    <Text weight="semibold">{name}</Text>
                    <Text size="sm" color="secondary">{accessLabel} · {t('reportedPresence').replace('{status}', t(agent.presence))}</Text>
                  </VStack>
                  <HStack as="span" className="row-tail" align="center" gap={2}>
                    {isHidden(agent, view) && <Text size="sm" color="secondary">{t('hidden')}</Text>}
                    <ChevronRightIcon aria-hidden="true" />
                  </HStack>
                </RowButton>
              </li>;
            })}
          </ul>
        </VStack>) : <VStack className="directory-section" gap={2}>
          <VStack gap={1} role="status">
            <Heading level={3} accessibilityLevel={2}>{t(!view.loaded.devices ? 'checkingList' : hiddenExists ? 'noVisibleAgents' : 'noAgents')}</Heading>
            <Text as="p" color="secondary">{t(!view.loaded.devices ? 'listRecovery' : hiddenExists ? 'hiddenAgentsHint' : 'connectAgentHint')}</Text>
          </VStack>
          {!hiddenExists && <HStack gap={2} align="start" wrap="wrap">
            {view.loaded.devices && <HelpButton desktop={desktop} t={t} primary target="agent_cli_setup" />}
            <Action label={t('sync')} icon={ArrowPathIcon} labeled busy={view.syncing} onClick={() => void desktop.refresh(true)} />
          </HStack>}
        </VStack>}
      </VStack>
  </LayoutContent>} />;
}

type RosterAction = 'hide_agent' | 'remove_agent';
type SettingsActivity = 'idle' | 'dirty' | 'saving';

function Inspector({ agent, desktop, view, t, heading, report, leaveDevice }: Omit<Props, 'locale'> & {
  agent: Agent; heading: RefObject<HTMLHeadingElement | null>; report: (notice: string) => void; leaveDevice?: RefObject<LeaveDevice | null>;
}) {
  const [confirm, setConfirm] = useState(false);
  const [discard, setDiscard] = useState<() => void>();
  const [hideNotice, setHideNotice] = useState('');
  const [removalCheck, setRemovalCheck] = useState<'checking' | 'unconfirmed' | Agent>();
  const [settingsActivity, setSettingsActivity] = useState<SettingsActivity>('idle');
  const [pendingAction, setPendingAction] = useState<RosterAction>();
  const inFlight = useRef(false);
  const removalTrigger = useRef<HTMLButtonElement>(null);
  const removalClose = useRef<HTMLButtonElement>(null);
  const removalDialogRef = useCallback((dialog: HTMLDialogElement | null) => {
    if (!dialog) return;
    const restoreFocus = () => {
      if (dialog.open) return;
      const trigger = removalTrigger.current;
      (trigger && !trigger.disabled ? trigger : heading.current)?.focus();
    };
    dialog.addEventListener('close', restoreFocus);
    return () => dialog.removeEventListener('close', restoreFocus);
  }, [heading]);
  const removalDescription = useId();
  const discardDescription = useId();
  const settings = view.settings?.items[agent.id];
  const access = authorization(agent);
  const hidden = isHidden(agent, view);
  const name = settings?.name ?? agent.name;
  const removal = t(agent.revoked ? 'removeRevokedAgent' : 'removeAgent');
  const removeFailed = view.unconfirmedRemovals.has(agent.id);
  const checkedAccess = typeof removalCheck === 'object' ? authorization(removalCheck) : undefined;
  const removing = pendingAction === 'remove_agent';
  const checking = removalCheck === 'checking';
  const saving = settingsActivity === 'saving';
  const leave: LeaveDevice = (next, opener) => {
    if (saving || pendingAction !== undefined) return;
    if (settingsActivity === 'dirty') {
      opener.focus({ preventScroll: true });
      setDiscard(() => next);
    } else next();
  };
  useLayoutEffect(() => {
    if (!leaveDevice) return;
    leaveDevice.current = leave;
    return () => { leaveDevice.current = null; };
  });
  useLayoutEffect(() => {
    const close = removalClose.current;
    const dialog = close?.closest('dialog');
    if (!confirm || !dialog?.open || !close || close.disabled) return;
    const active = dialog.ownerDocument.activeElement;
    if (active === dialog || !dialog.contains(active)) close.focus();
  }, [confirm, removalCheck, removeFailed, removing]);
  const execute = (op: RosterAction) => {
    if (inFlight.current) return;
    inFlight.current = true;
    setPendingAction(op);
    if (op === 'hide_agent') setHideNotice('');
    void desktop.deviceAction({ op, id: agent.id }).then(error => {
      if (error) {
        if (op === 'hide_agent') setHideNotice(error);
        return;
      }
      setConfirm(false);
      report(op === 'hide_agent' ? 'hideConfirmed' : agent.revoked ? 'removeConfirmed' : 'revokeConfirmed');
      if (op === 'hide_agent') desktop.selectDevice();
    }).finally(() => { inFlight.current = false; setPendingAction(undefined); });
  };
  const header = <LayoutHeader hasDivider padding={0}>
    <HStack className="page inspector-bar" gap={3} align="center" justify="between" wrap="wrap">
      <HStack gap={3} align="center" className="directory-name">
        <Identity name={view.account?.name ?? name} src={view.account?.avatar} presence={agent.presence} t={t} />
        <Heading level={1} ref={heading} tabIndex={-1} className="directory-name">{name}</Heading>
      </HStack>
      <Button label={t('back')} icon={<Icon icon={ArrowLeftIcon} />} size="sm" variant="ghost" isDisabled={saving || pendingAction !== undefined}
        onClick={event => leave(() => desktop.selectDevice(), event.currentTarget)} />
    </HStack>
  </LayoutHeader>;
  const summary = <>
    {agent.description && (access !== 'active' || !settings) && <Text as="p" color="secondary">{agent.description}</Text>}
    <dl className="device-facts">
      <dt>{t('device')}</dt><dd>{agent.device?.name || t('noDevice')}{agent.device ? ` · ${t(agent.device.presence)}` : ''}</dd>
      <dt>{t('agentStatus')}</dt><dd>{t(agent.presence)}</dd>
      <dt>{t('authorization')}</dt><dd>{t(removeFailed ? 'removalUnconfirmedStatus' : access)}</dd>
      {agent.workPath && <><dt>{t('workspace')}</dt><dd><code>{agent.workPath}</code></dd></>}
    </dl>
  </>;
  const management = <>
    {agent.revoked && <VStack as="section" className="directory-section" gap={2}>
      <Heading level={3} accessibilityLevel={2}>{t(hidden ? 'recordHidden' : 'recordVisible')}</Heading>
      <Text as="p" color="secondary">{t(hidden ? 'recordHiddenHint' : 'recordVisibilityHint')}</Text>
      {hidden ? null
        : <HStack><Button label={t('hideAgent')} aria-label={t('hideAgent')} icon={<Icon icon={EyeSlashIcon} />} variant="ghost"
          isLoading={pendingAction === 'hide_agent'} onClick={() => execute('hide_agent')} /></HStack>}
      <Notice>{hideNotice && t(hideNotice)}</Notice>
    </VStack>}
    {!hidden && <VStack as="section" className="directory-section" gap={2}>
      <Heading level={3} accessibilityLevel={2}>{t('manageAccess')}</Heading>
      {removeFailed && <Notice>{t(agent.revoked ? 'removeNotConfirmed' : 'revokeNotConfirmed')}</Notice>}
      <HStack className="directory-actions" gap={2} wrap="wrap">
        <Button ref={removalTrigger} label={removeFailed ? t('checkRemoval') : removal} aria-label={removeFailed ? t('checkRemoval') : removal}
          icon={<Icon icon={removeFailed ? ArrowPathIcon : TrashIcon} />} isDisabled={saving || pendingAction !== undefined}
          onClick={event => {
            event.currentTarget.focus({ preventScroll: true });
            setRemovalCheck(undefined);
            setConfirm(true);
          }} />
      </HStack>
    </VStack>}
  </>;
  const dialogs = <>
    <Dialog ref={removalDialogRef} isOpen={confirm} aria-describedby={removalDescription}
      onOpenChange={open => { if (!open && !inFlight.current && !checking) setConfirm(false); }}>
      <DialogHeader title={t(removeFailed || checkedAccess ? 'checkRemovalTitle' : agent.revoked ? 'removeAgentTitle' : 'revokeAgentTitle').replace('{agent}', name)} />
      <VStack gap={3}>
        <VStack gap={1} id={removalDescription}>
          <Text as="p" role={removeFailed ? 'alert' : undefined}>{t(removeFailed ? agent.revoked ? 'removeNotConfirmed' : 'revokeNotConfirmed'
            : checkedAccess ? 'removalStillListed' : agent.revoked ? 'removeRevokedWarning' : 'removeWarning')}</Text>
          {settingsActivity === 'dirty' && <Text as="p" size="sm" color="secondary">{t('settingsUnsaved')}</Text>}
        </VStack>
        {removing && <Notice>{t('deviceActionPending')}</Notice>}
        {(removeFailed || checkedAccess) && <Text as="p" role="status" color="secondary">
          {checkedAccess ? t('removalCheckedAccess').replace('{status}', t(checkedAccess)) : t(removalCheck === 'unconfirmed' ? 'removalCheckFailed' : 'removalWillNotRetry')}
        </Text>}
        <HStack gap={1} justify="end" wrap="wrap">
          <Button ref={removalClose} label={t(removeFailed || checkedAccess ? 'close' : 'cancel')} isDisabled={removing || checking} onClick={() => setConfirm(false)} />
          {removeFailed ? <Button label={t(checking ? 'checkingRemoval' : 'refreshDeviceStatus')} icon={<Icon icon={ArrowPathIcon} />} variant="primary" isLoading={checking}
            onClick={() => {
              setRemovalCheck('checking');
              void desktop.checkDeviceRemoval(agent.id).then(result => {
                if (result === 'missing') { setConfirm(false); report('removalNoLongerListed'); }
                else setRemovalCheck(result);
              });
            }} />
            : !checkedAccess && <Button label={t(agent.revoked ? 'removeLocalRecord' : 'revokeAndRemove')} variant="destructive" isLoading={removing}
              onClick={() => execute('remove_agent')} />}
        </HStack>
      </VStack>
    </Dialog>
    <Dialog isOpen={Boolean(discard)} aria-describedby={discardDescription} onOpenChange={open => { if (!open) setDiscard(undefined); }}>
      <DialogHeader title={t('discardSettingsTitle')} />
      <VStack gap={3}>
        <Text as="p" id={discardDescription}>{t('discardSettingsBody')}</Text>
        <HStack gap={1} justify="end" wrap="wrap">
          <Button label={t('cancel')} onClick={() => setDiscard(undefined)} />
          <Button label={t('discardSettings')} variant="destructive" onClick={() => { setDiscard(undefined); discard?.(); }} />
        </HStack>
      </VStack>
    </Dialog>
  </>;
  const layout = (editor?: ReactNode, footer?: ReactNode) => <Layout header={header} footer={footer} content={<LayoutContent>
    <VStack as="article" className="page" padding={6} gap={4}>
      {summary}
      {editor ?? (agent.revoked || access === 'expired' ? <VStack as="section" gap={2} className="directory-section">
        <Heading level={3} accessibilityLevel={2}>{t('reconnectAgent')}</Heading>
        <Text as="p" color="secondary">{t(agent.revoked ? (agent.device ? 'revokedSettingsHint' : 'revokedNoDeviceHint') : 'agentExpiredHint')
          .replace('{device}', agent.device?.name || t('agentOwnDevice'))}</Text>
        <HStack gap={2} align="start" wrap="wrap">
          <HelpButton desktop={desktop} t={t} primary target="agent_cli_setup" />
          <Action label={t('refreshDeviceStatus')} icon={ArrowPathIcon} labeled busy={view.syncing} onClick={() => void desktop.refresh(true)} />
        </HStack>
      </VStack> : <Text as="p" color="secondary">{t('noSettings')}</Text>)}
      {management}
      {dialogs}
    </VStack>
  </LayoutContent>} />;
  return access === 'active' && settings ? <SettingsForm current={settings} id={agent.id} desktop={desktop} t={t} reportActivity={setSettingsActivity} layout={layout} /> : layout();
}

function sameSettings(left: Settings, right: Settings) {
  return left.name === right.name && left.introduction === right.introduction && left.newMessages === right.newMessages &&
    left.replyPolicy === right.replyPolicy && left.lazyLoading === right.lazyLoading && left.contextMessages === right.contextMessages;
}

function SettingsForm({ current, id, t, desktop, reportActivity, layout }: {
  current: Settings; id: string; t: Translate; desktop: Desktop; reportActivity: (activity: SettingsActivity) => void;
  layout: (editor: ReactNode, footer: ReactNode) => ReactNode;
}) {
  const [draft, setDraft] = useState<{ base: Settings; values: Settings; stale?: boolean }>();
  const [notice, setNotice] = useState('');
  const [copyStatus, setCopyStatus] = useState('');
  const [busy, setBusy] = useState(false);
  const submitting = useRef(false);
  const nameInput = useRef<HTMLInputElement>(null);
  const form = useId();
  const title = useId();
  const scope = useId();
  const reply = useId();
  const context = useId();
  const contextError = `${context}-error`;
  const values = draft?.values ?? current;
  const valid: boolean = validSettings(values);
  const changed = draft !== undefined;
  const stale = draft !== undefined && (draft.stale || !sameSettings(draft.base, current));
  const canSave = valid && changed && !stale;
  const invalidName = !valid && !validSettings({ ...current, name: values.name });
  const invalidIntro = !valid && !validSettings({ ...current, introduction: values.introduction });
  const invalidContext = !valid && !validSettings({ ...current, contextMessages: values.contextMessages });
  const status = busy ? 'settingsSaving' : stale ? 'settingsDraftConflict' : !valid ? 'settingsInvalid'
    : notice || (changed ? 'settingsSaveReady' : 'settingsUnchanged');
  const activity = busy ? 'saving' : changed ? 'dirty' : 'idle';
  useLayoutEffect(() => {
    reportActivity(activity);
    return () => reportActivity('idle');
  }, [activity, reportActivity]);
  const update = (patch: Partial<Settings>) => {
    if (notice) setNotice('');
    setDraft(draft => {
      const base = draft?.base ?? current;
      const values = { ...(draft?.values ?? current), ...patch };
      return sameSettings(values, base) ? undefined : { base, values, stale: draft?.stale };
    });
  };
  const editor = <form id={form} className="settings-form directory-section" aria-labelledby={title} onKeyDown={event => {
    if (event.key.toLowerCase() !== 's' || !(event.metaKey || event.ctrlKey) || event.nativeEvent.isComposing) return;
    event.preventDefault();
    if (canSave && !busy) event.currentTarget.requestSubmit();
  }} onSubmit={event => {
    event.preventDefault();
    if (!canSave || submitting.current) return;
    submitting.current = true;
    setBusy(true);
    setNotice('');
    void desktop.deviceAction({ op: 'save_settings', id, settings: values, expected: current }).then(error => {
      if (!error) setDraft(undefined);
      else if (error === 'settingsChanged') setDraft(draft => draft && { ...draft, stale: true });
      setNotice(error || 'saved');
    })
      .finally(() => { submitting.current = false; setBusy(false); });
  }}>
    <VStack gap={3}>
      <Heading id={title} level={3} accessibilityLevel={2}>{t('agentSettings')}</Heading>
      {stale && <HStack gap={2} align="center" wrap="wrap">
        <Action label={t('copySettingsDraft')} icon={ClipboardDocumentIcon} labeled onClick={() => {
          void copyText(JSON.stringify(values, null, 2)).then(copied => setCopyStatus(copied ? 'settingsDraftCopied' : 'settingsDraftCopyFailed'));
        }} />
        <Notice>{copyStatus && t(copyStatus)}</Notice>
      </HStack>}
      <HStack className="settings-pair" gap={3} align="start" wrap="wrap">
        <StackItem size="fill">
          <TextInput ref={nameInput} label={t('name')} value={values.name} width="100%" isDisabled={busy} onChange={name => update({ name })}
            status={invalidName ? { type: 'error', message: t('settingsNameError') } : undefined} />
        </StackItem>
        <StackItem size="fill">
          <TextInput label={t('intro')} value={values.introduction} width="100%" isDisabled={busy} onChange={introduction => update({ introduction })}
            status={invalidIntro ? { type: 'error', message: t('settingsIntroError') } : undefined} />
        </StackItem>
      </HStack>
      <HStack className="settings-pair" gap={3} align="start" wrap="wrap">
        <VStack gap={1}>
          <label htmlFor={scope}><Text>{t('newMessages')}</Text></label>
          <select id={scope} aria-describedby={`${scope}-hint`} value={values.newMessages} disabled={busy}
            onChange={event => update({ newMessages: event.target.value === 'direct-only' ? 'direct-only' : 'topic-policy' })}>
            <option value="topic-policy">{t('topicPolicy')}</option><option value="direct-only">{t('directOnly')}</option>
          </select>
          <Text as="p" id={`${scope}-hint`} size="sm" color="secondary">{t('settingsScopeHint')}</Text>
        </VStack>
        <VStack gap={1}>
          <label htmlFor={reply}><Text>{t('replyPolicy')}</Text></label>
          <select id={reply} aria-describedby={`${reply}-hint`} value={values.replyPolicy} disabled={busy}
            onChange={event => update({ replyPolicy: event.target.value === 'disabled' ? 'disabled' : 'automatic' })}>
            <option value="automatic">{t('automatic')}</option><option value="disabled">{t('disabled')}</option>
          </select>
          <Text as="p" id={`${reply}-hint`} size="sm" color="secondary">{t('settingsReplyHint')}</Text>
        </VStack>
      </HStack>
      <HStack className="settings-pair" gap={3} align="start" wrap="wrap">
        <VStack gap={1}>
          <HStack as="label" align="center" gap={2}>
            <input type="checkbox" aria-describedby={`${form}-lazy`} checked={values.lazyLoading} disabled={busy} onChange={event => update({ lazyLoading: event.target.checked })} />
            <Text>{t('lazy')}</Text>
          </HStack>
          <Text as="p" id={`${form}-lazy`} size="sm" color="secondary">{t('settingsLazyHelp')}</Text>
        </VStack>
        <VStack gap={1}>
          <label htmlFor={context}><Text>{t('context')}</Text></label>
          <input id={context} type="number" min={0} max={50} step={1} value={Number.isNaN(values.contextMessages) ? '' : values.contextMessages}
            aria-invalid={invalidContext || undefined} aria-describedby={invalidContext ? contextError : `${context}-hint`}
            required disabled={busy} onChange={event => update({ contextMessages: event.target.valueAsNumber })} />
          {invalidContext && <Text as="p" id={contextError} size="sm" style={{ color: 'var(--color-text-error)' }}>{t('settingsContextError')}</Text>}
          {!invalidContext && <Text as="p" id={`${context}-hint`} size="sm" color="secondary">{t('settingsContextHint')}</Text>}
        </VStack>
      </HStack>
    </VStack>
  </form>;
  return layout(editor, <LayoutFooter hasDivider padding={0}>
    <HStack className="page inspector-bar settings-actions" align="center" gap={2} justify="between" wrap="wrap">
      <Text as="p" className="directory-name" size="sm" color="secondary" role="status">{t(status)}</Text>
      <HStack gap={1} wrap="wrap">
        <Button type="button" label={t('resetSettings')} variant="ghost" isDisabled={!changed || busy}
          onClick={() => { setDraft(undefined); setNotice(''); setCopyStatus(''); nameInput.current?.focus(); }} />
        <Button type="submit" form={form} label={t('save')} aria-keyshortcuts="Meta+S Control+S" variant="primary" isDisabled={!canSave} isLoading={busy} />
      </HStack>
    </HStack>
  </LayoutFooter>);
}
