import { useCallback, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import { Button } from '@astryxdesign/core/Button';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Icon } from '@astryxdesign/core/Icon';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import {
  ArrowLeftIcon, ArrowPathIcon, ArrowsPointingInIcon, ArrowsPointingOutIcon, ArrowTopRightOnSquareIcon, ChevronDownIcon, ChevronRightIcon,
  ClipboardDocumentIcon, ComputerDesktopIcon, EyeIcon, EyeSlashIcon, MagnifyingGlassIcon,
  TrashIcon, XMarkIcon,
} from '@heroicons/react/24/outline';
import type { Locale, Translate } from './locale';
import { agentPresence, authorization, introductionLimit, validSettings, type Agent, type Settings } from './model';
import type { Desktop, View } from './state';
import { copyText, Identity, Notice } from './ui';
import { WorkspacePanel } from './workspace';
import { ReplyStatus } from './reply-status';
import { FindPeople, FriendActions } from './social';

type Props = { desktop: Desktop; view: View; t: Translate; locale: Locale };
export type LeaveDevice = (leave: () => void, opener: HTMLButtonElement) => void;
const contactFilters = ['all', 'people', 'myAgents'] as const;

function HelpButton({ desktop, t, target, context, primary }: Pick<Props, 'desktop' | 't'> & {
  target: Parameters<Desktop['openHelp']>[0]; context?: string; primary?: boolean;
}) {
  const [status, setStatus] = useState<'opening' | 'failed'>();
  const label = t(target === 'contacts' ? 'openContactsWeb' : 'openSetupGuide');
  return <div className="directory-help-wrap">
    <button
      type="button"
      className={primary ? 'topic-btn topic-btn-primary' : 'topic-btn topic-btn-ghost'}
      aria-label={context ? `${label} · ${context}` : label}
      disabled={status === 'opening'}
      onClick={() => {
        setStatus('opening');
        void desktop.openHelp(target).then(opened => setStatus(opened ? undefined : 'failed'));
      }}
    >
      <ArrowTopRightOnSquareIcon aria-hidden="true" />
      <span>{label}</span>
    </button>
    {status === 'failed' && <Notice>{t('helpBrowserUnavailable')}</Notice>}
  </div>;
}

export function Contacts({ desktop, view, t, locale }: Props) {
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<(typeof contactFilters)[number]>('all');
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
  const totalVisible = contacts.length + agents.length;
  const openAgent = (id: string) => {
    if (inFlight.current) return;
    inFlight.current = true;
    setOpening(id);
    setNotice('');
    void desktop.openAgentDM(id).then(opened => { if (!opened) setNotice('actionUnavailable'); }).finally(() => {
      inFlight.current = false; setOpening(undefined);
    });
  };

  return <main className="directory-page">
    <section className="directory-container">
      <header className="directory-header">
        <div className="directory-header-copy">
          <h1 className="directory-title">{t('contacts')}</h1>
        </div>
        <div className="directory-toolbar">
          {view.account && <FindPeople key={view.account.id} desktop={desktop} t={t} />}
          <div className="overview-tabs" role="group" aria-label={t('contactFilters')}>
            {contactFilters.map(value => (
              <button
                key={value}
                type="button"
                className="overview-tab"
                data-active={filter === value}
                aria-pressed={filter === value}
                onClick={() => { setFilter(value); setNotice(''); }}
              >
                {t(value)}
              </button>
            ))}
          </div>
          <label className="topic-search directory-search-box">
            <MagnifyingGlassIcon className="topic-search-icon" aria-hidden="true" />
            <input
              ref={searchInput}
              type="search"
              aria-label={t('searchContacts')}
              placeholder={t('searchContacts')}
              value={query}
              onChange={event => setQuery(event.target.value)}
            />
            {query && <button
              type="button"
              className="topic-search-clear"
              aria-label={t('clear')}
              onClick={() => { setQuery(''); searchInput.current?.focus(); }}
            >
              <XMarkIcon aria-hidden="true" />
            </button>}
          </label>
        </div>
      </header>

      <Notice>{notice && t(notice)}</Notice>
      {checking && totalVisible > 0 && <Notice>{t('contactsPartial')}</Notice>}

      {totalVisible > 0 ? <section className="directory-card">
        <ul className="directory-list" aria-label={t('contacts')}>
          {contacts.map(contact => {
            const room = view.dms.find(row => !row.agent && row.user === contact.id && !view.denied.has(row.id));
            const friend = contact.detail === 'friends';
            const dmStatus = friend && !room ? (view.loaded.dms ? 'noConversation' : 'checkingList') : undefined;
            const hint = friend ? (room || contact.system ? undefined : view.loaded.dms ? 'contactNoDmHint' : 'listRecovery')
              : contact.detail === 'incoming' ? 'contactIncomingHint' : 'contactOutgoingHint';
            return <li key={contact.id} className="directory-row-static">
              <Identity name={contact.name} src={contact.avatar} t={t} />
              <div className="directory-row-copy">
                <span className="directory-row-name">{contact.name}</span>
                <span className="directory-row-sub">{t(friend ? 'friend' : contact.detail)}{dmStatus && ` · ${t(dmStatus)}`}</span>
                {hint && <span className="directory-row-hint">{t(hint)}</span>}
              </div>
              <div className="directory-row-actions">
                {room && <button
                  type="button"
                  className="topic-btn topic-btn-secondary"
                  aria-label={`${t('openConversation')} · ${contact.name}`}
                  onClick={() => desktop.select('dm', room.id)}
                >
                  {t('openConversation')}
                </button>}
                {!room && friend && !contact.system && view.loaded.dms && <HelpButton desktop={desktop} t={t} target="contacts" context={contact.name} />}
                {view.account && <FriendActions key={`${view.account.id}:${contact.detail}:${contact.requestId}`} desktop={desktop} t={t} contact={contact} />}
              </div>
            </li>;
          })}
          {agents.map(({ id, name, agent }) => {
            const presence = agentPresence(agent);
            return <li key={id} className="directory-row-static">
              <Identity name={view.account?.name ?? name} src={view.account?.avatar} presence={presence} t={t} />
              <div className="directory-row-copy">
                <span className="directory-row-name">{name}</span>
                <span className="directory-row-sub">
                  {t('agentOf')} {view.account?.name} · {t(presence)}
                </span>
              </div>
              <div className="directory-row-actions">
                <button
                  type="button"
                  className="topic-btn topic-btn-secondary"
                  aria-label={`${t('openConversation')} · ${name}`}
                  disabled={opening !== undefined}
                  onClick={() => openAgent(id)}
                >
                  {t('openConversation')}
                </button>
                <button
                  type="button"
                  className="topic-btn topic-btn-ghost"
                  aria-label={`${t('viewAgent')} · ${name}`}
                  onClick={() => desktop.selectDevice(id)}
                >
                  {t('viewAgent')}
                </button>
              </div>
            </li>;
          })}
        </ul>
      </section> : <section className="directory-card directory-empty" role="status">
        <h2 className="directory-empty-title">{t(checking ? 'checkingList' : term ? 'noMatches' : filter === 'myAgents' ? 'noAuthorizedAgents' : 'noContacts')}</h2>
        <p className="directory-empty-copy">{t(checking ? 'listRecovery' : term ? 'contactsSearchHint' : filter === 'myAgents' ? 'connectAgentHint' : 'contactsEmptyHint')}</p>
        {!checking && term && <button
          type="button"
          className="topic-btn topic-btn-secondary"
          onClick={() => { setFilter('all'); setQuery(''); searchInput.current?.focus(); }}
        >
          <ArrowPathIcon aria-hidden="true" />
          <span>{t('resetFilters')}</span>
        </button>}
      </section>}
    </section>
  </main>;
}

function isHidden(agent: Agent, view: View) {
  return agent.revoked && (agent.hidden || view.hidden.has(agent.id) || view.settings?.hidden.includes(agent.id));
}

export function Devices({ desktop, view, t, locale, leaveDevice }: Props & { leaveDevice?: RefObject<LeaveDevice | null> }) {
  const [showHidden, setShowHidden] = useState(false);
  const [rosterNotice, setRosterNotice] = useState('');
  const heading = useRef<HTMLHeadingElement>(null);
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
  const selectedId = selected?.id;
  const hiddenExists = view.devices.some(row => isHidden(row, view));
  useLayoutEffect(() => {
    if (!selectedId && previous.current) {
      const target = document.getElementById(`device-${previous.current}`);
      (target ?? heading.current)?.focus();
    } else if (selectedId) heading.current?.focus();
    previous.current = selectedId;
  }, [selectedId]);

  if (selected) return <Inspector key={selected.id} agent={selected} desktop={desktop} view={view} t={t} locale={locale} heading={heading}
    report={setRosterNotice} leaveDevice={leaveDevice} />;
  return <main className="directory-page">
    <section className="directory-container">
      <header className="directory-header">
        <div className="directory-header-copy">
          <h1 className="directory-title" ref={heading} tabIndex={-1}>{t('devices')}</h1>
          {groups.length > 0 && <p className="directory-subtitle">{t('devicesIntro')}</p>}
        </div>
        <div className="directory-toolbar">
          {(hiddenExists || showHidden) && <button
            type="button"
            className="topic-btn topic-btn-secondary"
            aria-pressed={showHidden}
            onClick={() => setShowHidden(value => !value)}
          >
            {showHidden ? <EyeSlashIcon aria-hidden="true" /> : <EyeIcon aria-hidden="true" />}
            <span>{t(showHidden ? 'hideHidden' : 'showHidden')}</span>
          </button>}
        </div>
      </header>

      <Notice>{rosterNotice && t(rosterNotice)}</Notice>

      {groups.length ? <div className="directory-groups">
        {groups.map(([key, group]) => <section className="directory-card" key={key}>
          <header className="directory-card-head" data-presence={group.status}>
            <div className="directory-card-title-row">
              <ComputerDesktopIcon className="directory-device-icon" aria-hidden="true" />
              <h2 className="directory-card-title">{group.name || t('noDevice')}</h2>
            </div>
            {group.status && <span className="overview-agent-status" data-presence={group.status}>{t(group.status)}</span>}
          </header>
          <ul className="directory-list" aria-label={group.name || t('noDevice')}>
            {group.agents.map(agent => {
              const name = view.settings?.items[agent.id]?.name ?? agent.name;
              const access = authorization(agent);
              const accessLabel = view.unconfirmedRemovals.has(agent.id) ? t('removalUnconfirmedStatus') : t(access);
              return <li key={agent.id}>
                <button
                  type="button"
                  id={`device-${agent.id}`}
                  className="directory-row-btn"
                  onClick={() => { setRosterNotice(''); desktop.selectDevice(agent.id); }}
                >
                  <Identity name={view.account?.name ?? name} src={view.account?.avatar} presence={agent.presence} t={t} />
                  <span className="directory-row-copy">
                    <span className="directory-row-name">{name}</span>
                    <span className="directory-row-sub">
                      {accessLabel} · {t('reportedPresence').replace('{status}', t(agent.presence))}
                    </span>
                  </span>
                  <span className="directory-row-tail">
                    {isHidden(agent, view) && <span className="directory-muted-pill">{t('hidden')}</span>}
                    <span className="overview-agent-status" data-presence={agent.presence}>{t(agent.presence)}</span>
                    <ChevronRightIcon className="directory-chevron" aria-hidden="true" />
                  </span>
                </button>
              </li>;
            })}
          </ul>
        </section>)}
      </div> : <section className="directory-card directory-empty" role="status">
        <h2 className="directory-empty-title">{t(!view.loaded.devices ? 'checkingList' : hiddenExists ? 'noVisibleAgents' : 'noAgents')}</h2>
        <p className="directory-empty-copy">{t(!view.loaded.devices ? 'listRecovery' : hiddenExists ? 'hiddenAgentsHint' : 'connectAgentHint')}</p>
        {!hiddenExists && <div className="directory-empty-actions">
          {view.loaded.devices && <HelpButton desktop={desktop} t={t} primary target="agent_cli_setup" />}
          <button
            type="button"
            className="topic-btn topic-btn-secondary"
            disabled={view.syncing}
            onClick={() => void desktop.refresh(true)}
          >
            <ArrowPathIcon aria-hidden="true" />
            <span>{t('sync')}</span>
          </button>
        </div>}
      </section>}
    </section>
  </main>;
}

type RosterAction = 'hide_agent' | 'remove_agent';
type SettingsActivity = 'idle' | 'dirty' | 'saving';

function Inspector({ agent, desktop, view, t, locale, heading, report, leaveDevice }: Props & {
  agent: Agent; heading: RefObject<HTMLHeadingElement | null>; report: (notice: string) => void; leaveDevice?: RefObject<LeaveDevice | null>;
}) {
  const [confirm, setConfirm] = useState(false);
  const [discard, setDiscard] = useState<() => void>();
  const [hideNotice, setHideNotice] = useState('');
  const [removalCheck, setRemovalCheck] = useState<'checking' | 'unconfirmed' | Agent>();
  const [settingsActivity, setSettingsActivity] = useState<SettingsActivity>('idle');
  const [pendingAction, setPendingAction] = useState<RosterAction | 'workspace_access'>();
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

  const authTone = removeFailed ? 'warning' : access === 'active' ? 'success' : access === 'revoked' ? 'attention' : 'warning';

  const header = <header className="inspector-header">
    <div className="inspector-column inspector-header-inner">
      <div className="inspector-identity">
        <Identity name={view.account?.name ?? name} src={view.account?.avatar} presence={agent.presence} t={t} />
        <h1 className="inspector-title" ref={heading} tabIndex={-1}>{name}</h1>
      </div>
      <button
        type="button"
        className="topic-btn topic-btn-secondary"
        disabled={saving || pendingAction !== undefined}
        onClick={event => leave(() => desktop.selectDevice(), event.currentTarget)}
      >
        <ArrowLeftIcon aria-hidden="true" />
        <span>{t('back')}</span>
      </button>
    </div>
  </header>;

  const summary = <section>
    <dl className="inspector-facts">
      <HStack gap={2} align="center">
        <dt>{t('device')}</dt>
        <dd className="inspector-fact-device" data-presence={agent.device?.presence}>
          {agent.device?.name || t('noDevice')}{agent.device ? ` · ${t(agent.device.presence)}` : ''}
        </dd>
      </HStack>
      <HStack gap={2} align="center">
        <dt>{t('agentConnection')}</dt>
        <dd className="overview-agent-status" data-presence={agent.presence}>{t(agent.presence)}</dd>
      </HStack>
      <HStack gap={2} align="center">
        <dt>{t('authorization')}</dt>
        <dd className="inspector-auth-pill" data-tone={authTone}>{t(removeFailed ? 'removalUnconfirmedStatus' : access)}</dd>
      </HStack>
    </dl>
    <ReplyStatus agent={agent} desktop={desktop} view={view} t={t} locale={locale} />
    {agent.description && (access !== 'active' || !settings) && <p className="inspector-readonly-desc">{agent.description}</p>}
  </section>;

  const management = <>
    {agent.revoked && <section className="inspector-card">
      <div className="inspector-action-row">
        <div className="inspector-action-copy">
          <h2 className="inspector-section-title">{t(hidden ? 'recordHidden' : 'recordVisible')}</h2>
          <p className="inspector-field-hint">{t(hidden ? 'recordHiddenHint' : 'recordVisibilityHint')}</p>
          {hideNotice && <Notice>{t(hideNotice)}</Notice>}
        </div>
        {!hidden && <button
          type="button"
          className="topic-btn topic-btn-secondary"
          aria-label={t('hideAgent')}
          disabled={pendingAction === 'hide_agent'}
          onClick={() => execute('hide_agent')}
        >
          <EyeSlashIcon aria-hidden="true" />
          <span>{t('hideAgent')}</span>
        </button>}
      </div>
    </section>}
    {!hidden && <section className="inspector-card inspector-danger-card">
      <div className="inspector-action-row">
        <div className="inspector-action-copy">
          <h2 className="inspector-section-title">{t('manageAccess')}</h2>
          <p className="inspector-field-hint">
            {t(removeFailed ? (agent.revoked ? 'removeNotConfirmed' : 'revokeNotConfirmed') : (agent.revoked ? 'removeRevokedWarning' : 'removeWarning'))}
          </p>
        </div>
        <button
          ref={removalTrigger}
          type="button"
          className={removeFailed ? 'topic-btn topic-btn-secondary' : 'topic-btn inspector-btn-danger'}
          aria-label={removeFailed ? t('checkRemoval') : removal}
          disabled={saving || pendingAction !== undefined}
          onClick={event => {
            event.currentTarget.focus({ preventScroll: true });
            setRemovalCheck(undefined);
            setConfirm(true);
          }}
        >
          {removeFailed ? <ArrowPathIcon aria-hidden="true" /> : <TrashIcon aria-hidden="true" />}
          <span>{removeFailed ? t('checkRemoval') : removal}</span>
        </button>
      </div>
    </section>}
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

  const workspace = <WorkspacePanel desktop={desktop} view={view} agent={agent} name={name} translate={t}
    editing={settingsActivity === 'dirty'} blocked={saving || pendingAction !== undefined}
    pending={pendingAction === 'workspace_access'} onPending={busy => setPendingAction(busy ? 'workspace_access' : undefined)} />;

  const layout = (editor?: ReactNode, footer?: ReactNode) => <div className="inspector-shell">
    {header}
    <main className="inspector-scroll">
      <article className="inspector-column inspector-body">
        {summary}
        {!editor && <VStack className="inspector-card" padding={4}>{workspace}</VStack>}
        {editor ?? (agent.revoked || access === 'expired' ? <section className="inspector-card">
          <div className="inspector-action-row">
            <div className="inspector-action-copy">
              <h2 className="inspector-section-title">{t('reconnectAgent')}</h2>
              <p className="inspector-field-hint">
                {t(agent.revoked ? (agent.device ? 'revokedSettingsHint' : 'revokedNoDeviceHint') : 'agentExpiredHint')
                  .replace('{device}', agent.device?.name || t('agentOwnDevice'))}
              </p>
            </div>
            <div className="directory-empty-actions">
              <HelpButton desktop={desktop} t={t} primary target="agent_cli_setup" />
              <button
                type="button"
                className="topic-btn topic-btn-secondary"
                disabled={view.syncing}
                onClick={() => void desktop.refresh(true)}
              >
                <ArrowPathIcon aria-hidden="true" />
                <span>{t('refreshDeviceStatus')}</span>
              </button>
            </div>
          </div>
        </section> : <section className="inspector-card inspector-empty-card">
          <p className="inspector-field-hint">{t('noSettings')}</p>
        </section>)}
        {management}
        {dialogs}
      </article>
    </main>
    {footer}
  </div>;

  return access === 'active' && settings ? <SettingsForm current={settings} id={agent.id} desktop={desktop} t={t} workspace={workspace}
    locked={pendingAction !== undefined} reportActivity={setSettingsActivity} layout={layout} /> : layout();
}

function sameSettings(left: Settings, right: Settings) {
  return left.name === right.name && left.introduction === right.introduction && left.newMessages === right.newMessages &&
    left.replyPolicy === right.replyPolicy && left.lazyLoading === right.lazyLoading && left.contextMessages === right.contextMessages;
}

function SettingsForm({ current, id, t, desktop, locked, reportActivity, layout, workspace }: {
  current: Settings; id: string; t: Translate; desktop: Desktop; locked: boolean; reportActivity: (activity: SettingsActivity) => void;
  workspace: ReactNode;
  layout: (editor: ReactNode, footer: ReactNode) => ReactNode;
}) {
  const [draft, setDraft] = useState<{ base: Settings; values: Settings; stale?: boolean }>();
  const [notice, setNotice] = useState('');
  const [copyStatus, setCopyStatus] = useState('');
  const [saving, setSaving] = useState(false);
  const busy = saving || locked;
  const [expanded, setExpanded] = useState(false);
  const submitting = useRef(false);
  const nameInput = useRef<HTMLInputElement>(null);
  const introInput = useRef<HTMLTextAreaElement>(null);
  const form = useId();
  const nameField = useId();
  const introField = useId();
  const scope = useId();
  const reply = useId();
  const lazy = useId();
  const context = useId();
  const nameError = `${nameField}-error`;
  const introError = `${introField}-error`;
  const contextError = `${context}-error`;
  const values = draft?.values ?? current;
  const automatic = values.replyPolicy === 'automatic';
  const introLength = Array.from(values.introduction).length;
  const joinedIntro = values.introduction.replace(/[\t-\r\u0085\u2028\u2029]+/g, ' ');
  const hasBreaks = joinedIntro !== values.introduction;
  const valid: boolean = validSettings(values);
  const changed = draft !== undefined;
  const stale = draft !== undefined && (draft.stale || !sameSettings(draft.base, current));
  const canSave = valid && changed && !stale && !busy;
  const invalidName = !valid && !validSettings({ ...current, name: values.name });
  const invalidIntro = !valid && !validSettings({ ...current, introduction: values.introduction });
  const invalidContext = !valid && !validSettings({ ...current, contextMessages: values.contextMessages });
  const status = saving ? 'settingsSaving' : stale ? 'settingsDraftConflict' : !valid ? 'settingsInvalid'
    : notice || (changed ? 'settingsSaveReady' : 'settingsUnchanged');
  const statusTone = stale || !valid || notice === 'actionUnavailable' ? 'attention' : notice === 'saved' ? 'success' : changed ? 'dirty' : 'idle';
  const activity = saving ? 'saving' : changed ? 'dirty' : 'idle';
  useLayoutEffect(() => {
    reportActivity(activity);
    return () => reportActivity('idle');
  }, [activity, reportActivity]);
  useLayoutEffect(() => {
    const input = introInput.current;
    if (expanded) input?.parentElement?.scrollIntoView({ block: 'nearest' });
    else if (input === document.activeElement) input?.form?.scrollIntoView({ block: 'nearest' });
  }, [expanded]);
  const update = (patch: Partial<Settings>) => {
    if (notice) setNotice('');
    setDraft(draft => {
      const base = draft?.base ?? current;
      const values = { ...(draft?.values ?? current), ...patch };
      return sameSettings(values, base) ? undefined : { base, values, stale: draft?.stale };
    });
  };

  const editor = <form id={form} className="inspector-card settings-form" data-expanded={expanded} aria-label={t('agentSettings')} onKeyDown={event => {
    if (event.key.toLowerCase() !== 's' || !(event.metaKey || event.ctrlKey) || event.nativeEvent.isComposing) return;
    event.preventDefault();
    if (canSave) event.currentTarget.requestSubmit();
  }} onSubmit={event => {
    event.preventDefault();
    if (!canSave || submitting.current) return;
    submitting.current = true;
    setSaving(true);
    setNotice('');
    void desktop.deviceAction({ op: 'save_settings', id, settings: values, expected: current }).then(error => {
      if (!error) setDraft(undefined);
      else if (error === 'settingsChanged') setDraft(draft => draft && { ...draft, stale: true });
      setNotice(error || 'saved');
    })
      .finally(() => { submitting.current = false; setSaving(false); });
  }}>
    {stale && <HStack className="inspector-stale-bar" gap={2} align="center" wrap="wrap">
      <button
        type="button"
        className="topic-btn topic-btn-secondary"
        onClick={() => {
          void copyText(JSON.stringify(values, null, 2)).then(copied => setCopyStatus(copied ? 'settingsDraftCopied' : 'settingsDraftCopyFailed'));
        }}
      >
        <ClipboardDocumentIcon aria-hidden="true" />
        {t('copySettingsDraft')}
      </button>
      {copyStatus && <p className="inspector-field-hint" role="status">{t(copyStatus)}</p>}
    </HStack>}

    <section className="inspector-group">
      <h2 className="inspector-section-title">{t('agentProfile')}</h2>
      <VStack gap={1.5}>
        <label className="inspector-label" htmlFor={nameField}>{t('name')}</label>
        <input
          ref={nameInput}
          id={nameField}
          type="text"
          className="inspector-control inspector-name-input"
          value={values.name}
          disabled={busy}
          aria-invalid={invalidName || undefined}
          aria-describedby={invalidName ? nameError : undefined}
          onChange={event => update({ name: event.target.value })}
        />
        {invalidName && <p id={nameError} className="inspector-field-error">{t('settingsNameError')}</p>}
      </VStack>

      <VStack gap={1.5} className="inspector-intro">
        <HStack gap={2} align="center">
          <label className="inspector-label" htmlFor={introField}>{t('intro')}</label>
          <small id={`${introField}-count`} className="inspector-char-count tabular" data-over={introLength > introductionLimit}>
            {t('charactersRemaining').replace('{used}', String(introLength)).replace('{limit}', String(introductionLimit))}
          </small>
          <button type="button" className="topic-btn topic-btn-ghost" aria-expanded={expanded} aria-controls={introField} disabled={busy}
            onClick={() => { setExpanded(!expanded); introInput.current?.focus({ preventScroll: true }); }}>
            {expanded ? <ArrowsPointingInIcon aria-hidden="true" /> : <ArrowsPointingOutIcon aria-hidden="true" />}
            {t(expanded ? 'collapseIntro' : 'expandIntro')}
          </button>
        </HStack>
        <textarea
          ref={introInput}
          id={introField}
          rows={expanded ? 16 : 4}
          className="inspector-control inspector-textarea"
          placeholder={t('introPlaceholder')}
          value={values.introduction}
          disabled={busy}
          aria-invalid={invalidIntro || undefined}
          aria-describedby={`${introField}-count ${invalidIntro ? introError : `${introField}-hint`}`}
          onChange={event => update({ introduction: event.target.value })}
        />
        {invalidIntro ? <HStack gap={2} align="center" wrap="wrap">
          <p id={introError} className="inspector-field-error">
            {hasBreaks ? t('settingsIntroBreaks') : introLength > introductionLimit
              ? t('settingsIntroLong').replace('{count}', String(introLength - introductionLimit)) : t('settingsIntroError')}
          </p>
          {hasBreaks && <button type="button" className="topic-btn topic-btn-secondary" disabled={busy} onClick={() => {
            update({ introduction: joinedIntro.trim() });
            introInput.current?.focus();
          }}>{t('joinIntro')}</button>}
        </HStack> : <p id={`${introField}-hint`} className="inspector-field-hint">{t('introHint')}</p>}
      </VStack>
      {workspace}
    </section>

    <section className="inspector-group">
      <VStack gap={1}>
        <HStack align="center" justify="between" gap={2}>
          <h2 className="inspector-section-title"><label htmlFor={reply}>{t('replyPolicy')}</label></h2>
          <input id={reply} type="checkbox" role="switch" className="inspector-switch" aria-describedby={`${reply}-hint`}
            checked={automatic} disabled={busy} onChange={event => update({ replyPolicy: event.target.checked ? 'automatic' : 'disabled' })} />
        </HStack>
        <p id={`${reply}-hint`} className="inspector-field-hint" aria-live="polite">
          {t(!automatic ? 'settingsReplyDisabled' : values.newMessages === 'direct-only' ? 'settingsReplyDirectOnly' : 'settingsReplyHint')}
        </p>
      </VStack>
      <VStack gap={1.5}>
        <label className="inspector-label" htmlFor={scope}>{t('newMessages')}</label>
        <HStack className="inspector-select-wrap" align="center">
          <select
            id={scope}
            className="inspector-control inspector-select"
            aria-describedby={`${reply}-hint`}
            value={values.newMessages}
            disabled={busy || !automatic}
            onChange={event => update({ newMessages: event.target.value === 'direct-only' ? 'direct-only' : 'topic-policy' })}
          >
            <option value="topic-policy">{t('topicPolicy')}</option>
            <option value="direct-only">{t('directOnly')}</option>
          </select>
          <ChevronDownIcon className="inspector-select-chevron" aria-hidden="true" />
        </HStack>
      </VStack>

      <h2 className="inspector-section-title inspector-preferences">{t('runtimePreferences')}</h2>
      <HStack gap={4} align="center" justify="between">
        <VStack gap={1}>
          <label className="inspector-label" htmlFor={context}>{t('context')}</label>
          <p id={`${context}-hint`} className="inspector-field-hint">{t('settingsContextHint')}</p>
          {invalidContext && <p id={contextError} className="inspector-field-error">{t('settingsContextError')}</p>}
        </VStack>
        <input
          id={context}
          type="number"
          min={0}
          max={50}
          step={1}
          className="inspector-control inspector-number tabular"
          value={Number.isNaN(values.contextMessages) ? '' : values.contextMessages}
          aria-invalid={invalidContext || undefined}
          aria-describedby={invalidContext ? contextError : `${context}-hint`}
          required
          disabled={busy}
          onChange={event => update({ contextMessages: event.target.valueAsNumber })}
        />
      </HStack>

      <HStack gap={4} align="center" justify="between">
        <VStack gap={1}>
          <label className="inspector-label" htmlFor={lazy}>{t('lazy')}</label>
          <p id={`${form}-lazy`} className="inspector-field-hint">{t('settingsLazyHelp')}</p>
        </VStack>
        <input
          id={lazy}
          type="checkbox"
          role="switch"
          className="inspector-switch"
          aria-describedby={`${form}-lazy`}
          checked={values.lazyLoading}
          disabled={busy}
          onChange={event => update({ lazyLoading: event.target.checked })}
        />
      </HStack>
    </section>
  </form>;

  return layout(editor, <footer className="inspector-footer">
    <HStack className="inspector-column inspector-footer-inner" align="center" justify="between" gap={3} wrap="wrap">
      <p className="inspector-footer-status" data-tone={statusTone} role="status">
        {t(status).replace('{shortcut}', globalThis.navigator?.platform?.startsWith('Mac') ? '⌘S' : 'Ctrl+S')}
      </p>
      <HStack gap={2} align="center">
        {changed && <button
          type="button"
          className="topic-btn topic-btn-ghost"
          disabled={busy}
          onClick={() => { setDraft(undefined); setNotice(''); setCopyStatus(''); nameInput.current?.focus(); }}
        >
          {t('resetSettings')}
        </button>}
        <button
          type="submit"
          form={form}
          className="topic-btn topic-btn-primary"
          aria-keyshortcuts="Meta+S Control+S"
          disabled={!canSave}
        >
          {t(saving ? 'settingsSaving' : 'save')}
        </button>
      </HStack>
    </HStack>
  </footer>);
}
