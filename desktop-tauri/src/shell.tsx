import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import { AppShell } from '@astryxdesign/core/AppShell';
import { Badge } from '@astryxdesign/core/Badge';
import { Button } from '@astryxdesign/core/Button';
import { Grid } from '@astryxdesign/core/Grid';
import { Heading } from '@astryxdesign/core/Heading';
import { Icon } from '@astryxdesign/core/Icon';
import { Layout, LayoutContent } from '@astryxdesign/core/Layout';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { TopNav } from '@astryxdesign/core/TopNav';
import {
  ArrowPathIcon, ArrowRightEndOnRectangleIcon, ArrowRightOnRectangleIcon, ArrowTopRightOnSquareIcon, ChatBubbleLeftRightIcon,
  BellIcon, CheckIcon, ChevronRightIcon, ClipboardDocumentIcon, CloudArrowDownIcon, ComputerDesktopIcon, InboxIcon, LanguageIcon, RectangleStackIcon,
  UserGroupIcon, XMarkIcon,
} from '@heroicons/react/24/outline';
import { Conversations } from './conversation';
import { Topics } from './topics';
import { Contacts, Devices, type LeaveDevice } from './directory';
import { Inbox } from './inbox';
import { initialLocale, switchLocale, translator, type Locale, type Translate } from './locale';
import { agentPresence, authorization, type Page } from './model';
import type { Desktop, View } from './state';
import { Action, copyText, displayRoom, Identity, Mark, Notice, RowButton, Unread, Visibility } from './ui';

const pages = [
  ['topics', RectangleStackIcon], ['dms', ChatBubbleLeftRightIcon], ['contacts', UserGroupIcon], ['devices', ComputerDesktopIcon],
] as const;

type PanelProps = { desktop: Desktop; view: View; t: Translate; locale: Locale; chooseLocale: (locale: Locale) => void };

function AccountPanel({ children, locale, chooseLocale, t }: Pick<PanelProps, 'locale' | 'chooseLocale' | 't'> & { children: ReactNode }) {
  return <Layout padding={0} content={<LayoutContent padding={0}>
    <VStack className="login-page" justify="center" align="center" padding={6}>
      <VStack as="section" className="login-panel" gap={4} padding={6}>
        <HStack as="header" align="center" justify="between">
          <HStack as="span" className="brand-symbol" role="img" aria-label="SAIRN"><Mark /></HStack>
          <Language locale={locale} chooseLocale={chooseLocale} t={t} />
        </HStack>
        {children}
      </VStack>
    </VStack>
  </LayoutContent>} />;
}

function Language({ locale, chooseLocale, t }: Pick<PanelProps, 'locale' | 'chooseLocale' | 't'>) {
  return <HStack as="label" align="center" gap={2} className="language-control">
    <LanguageIcon aria-hidden="true" />
    <select aria-label={t('language')} value={locale} onChange={event => chooseLocale(event.target.value === 'zh-CN' ? 'zh-CN' : 'en')}>
      <option lang="en" value="en">English</option><option lang="zh-CN" value="zh-CN">简体中文</option>
    </select>
  </HStack>;
}

function Login({ desktop, view, t, locale, chooseLocale }: PanelProps) {
  const [feedback, setFeedback] = useState('');
  const [opening, setOpening] = useState(false);
  const challenge = view.challenge;
  const approving = Boolean(challenge);
  const title = useRef<HTMLHeadingElement>(null);
  useLayoutEffect(() => { title.current?.focus({ preventScroll: true }); }, [approving]);
  useEffect(() => {
    if (!challenge) return;
    let stopped = false;
    let timer: number;
    const schedule = () => {
      timer = window.setTimeout(async () => {
        if (stopped || desktop.get().challenge !== challenge) return;
        await desktop.pollLogin();
        if (!stopped && desktop.get().challenge === challenge) schedule();
      }, Math.max(0, Math.min(challenge.interval * 1_000, challenge.deadline - Date.now())));
    };
    schedule();
    return () => { stopped = true; window.clearTimeout(timer); };
  }, [desktop, challenge]);

  const issue = view.loginNotice ?? view.notice;
  const expired = issue === 'codeExpired';
  return <AccountPanel locale={locale} chooseLocale={chooseLocale} t={t}>
    <VStack gap={2}>
      <Heading level={1} tabIndex={-1} ref={title}>{t(challenge ? 'approveDevice' : expired ? 'approvalExpired' : 'signInTitle')}</Heading>
      <Text as="p" color="secondary">{t(challenge ? 'loginApprove' : expired ? 'codeExpired' : 'loginIntro')}</Text>
    </VStack>
    {challenge ? <>
      <HStack className="device-code" gap={2} align="center" justify="between" wrap="wrap" padding={2}>
        <VStack gap={0.5} paddingInline={2}>
          <Text size="sm" color="secondary">{t('deviceCode')}</Text>
          <code>{challenge.code}</code>
          <Text size="sm" color="secondary">{t('codeExpiresAt')} {new Intl.DateTimeFormat(locale, { timeStyle: 'short' }).format(challenge.deadline)}</Text>
        </VStack>
        <Action labeled label={t('copyCode')} icon={feedback === 'copied' ? CheckIcon : ClipboardDocumentIcon}
          onClick={() => void copyText(challenge.code).then(success => {
            if (desktop.get().challenge === challenge) setFeedback(success ? 'copied' : 'copyFailed');
          })} />
      </HStack>
      <HStack gap={2} align="center" wrap="wrap">
        <Action labeled label={t(opening ? 'openingBrowser' : 'openBrowser')} icon={ArrowTopRightOnSquareIcon} primary busy={opening} onClick={() => {
          setOpening(true);
          void desktop.openLogin().finally(() => setOpening(false));
        }} />
        <Action labeled label={t('cancel')} icon={XMarkIcon} onClick={() => { setFeedback(''); void desktop.cancelLogin(); }} />
      </HStack>
      <VStack gap={1}>
        <Notice>{t(issue ?? 'waiting')}</Notice>
        <Notice>{feedback && t(feedback)}</Notice>
      </VStack>
    </> : <>
      {!expired && <Notice>{t(issue === 'localUnavailable' ? 'codeUnavailable' : issue ?? (view.loginBusy ? 'gettingCode' : ''))}</Notice>}
      <HStack><Action labeled label={t(expired ? 'getNewCode' : 'getSignInCode')} icon={ArrowRightEndOnRectangleIcon}
        primary busy={view.loginBusy} onClick={() => { setFeedback(''); void desktop.beginLogin(); }} /></HStack>
      {issue === 'localUnavailable' && <Text as="p" color="secondary" size="sm">{t('runtimeCheckHelp')}</Text>}
      {view.version && <Text color="secondary" size="sm">{t('version')} <code>{view.version}</code></Text>}
    </>}
  </AccountPanel>;
}

function SessionRecovery({ desktop, view, t, locale, chooseLocale }: PanelProps) {
  const signOut = view.phase === 'signout';
  const signOutInProgress = view.notice === 'signingOut';
  const [checking, setChecking] = useState(false);
  const title = signOut && !signOutInProgress && view.notice !== 'updateRequired' ? 'signOutPending' : view.notice ?? 'loading';
  const description = signOut ? signOutInProgress ? 'signingOutHelp' : 'signOutRecovery' : view.notice ? 'sessionRecovery' : '';
  const heading = useRef<HTMLHeadingElement>(null);
  useLayoutEffect(() => { heading.current?.focus({ preventScroll: true }); }, [title]);
  return <AccountPanel locale={locale} chooseLocale={chooseLocale} t={t}>
    <VStack gap={2}>
      <Heading level={1} tabIndex={-1} ref={heading}>{t(title)}</Heading>
      {description && <Text as="p" color="secondary">{t(description)}</Text>}
    </VStack>
    {view.notice && !view.loginBusy && !signOutInProgress && <>
      <HStack><Action labeled primary busy={checking}
        label={t(signOut ? 'retrySignOut' : checking ? 'checkingSignIn' : 'checkSignIn')} icon={ArrowPathIcon}
        onClick={() => {
          if (signOut) void desktop.logout();
          else { setChecking(true); void desktop.refresh(true).finally(() => setChecking(false)); }
        }} /></HStack>
      {view.notice !== 'updateRequired' && <Text as="p" color="secondary" size="sm">{t('runtimeCheckHelp')}</Text>}
    </>}
  </AccountPanel>;
}

function Dashboard({ desktop, view, t, locale, chooseLocale }: PanelProps) {
  const active = view.devices.filter(agent => authorization(agent) === 'active');
  const presence = active.map(agent => agentPresence(agent));
  const onlineTotal = presence.filter(status => status === 'online').length;
  const offlineAgent = active.find(agent => agentPresence(agent) === 'offline');
  const latest = view.topics.filter(room => !view.denied.has(room.id)).sort((left, right) => right.activity - left.activity);
  const unreadRooms = [...view.dms, ...latest].filter(room => room.unread > 0 && !view.denied.has(room.id))
    .sort((left, right) => right.activity - left.activity);
  const unreadFirst = unreadRooms.length > 0;
  const unreadDM = unreadRooms.find(room => room.kind === 'dm');
  const conversations = (unreadFirst ? unreadRooms : latest).slice(0, 5);
  const signal = <VStack as="section" gap={2}>
    <HStack align="center" justify="between" gap={2}>
      <Heading level={3} accessibilityLevel={2}>{t('authorizedAgents')}</Heading>
      <Action labeled label={t('viewDevices')} icon={ComputerDesktopIcon} onClick={() => desktop.navigate('devices')} />
    </HStack>
    <Grid columns={3} gap={0} className="signal-strip">
      {(['online', 'offline', 'unknown'] as const).map(status => {
        const count = presence.filter(item => item === status).length;
        return <HStack key={status} className="signal" data-presence={count ? status : undefined} padding={3} gap={2} align="center">
          <Text size="lg" weight="semibold">{view.loaded.devices ? count : '—'}</Text>
          <Text color="secondary" size="sm">{t(status === 'unknown' ? 'presenceNotReported' : status)}</Text>
        </HStack>;
      })}
    </Grid>
    {!view.loaded.devices ? <Text as="p" color="secondary" size="sm">{t('listRecovery')}</Text> :
      offlineAgent ? <HStack><Action label={`${t('reviewOfflineAgent')} ${view.settings?.items[offlineAgent.id]?.name ?? offlineAgent.name}`}
        icon={ChevronRightIcon} labeled onClick={() => desktop.selectDevice(offlineAgent.id)} /></HStack> :
      presence.includes('unknown') && <Text as="p" color="secondary" size="sm">{t('agentPresenceHelp')}</Text>}
  </VStack>;
  return <Layout content={<LayoutContent>
    <VStack as="section" className="page dashboard" gap={4} padding={6}>
      <HStack as="header" className="dashboard-hero" justify="between" align="center" gap={3}>
        <VStack gap={2}>
          <Heading level={1} type="display-3">{t('home')}</Heading>
          <Text as="p" color="secondary">{!view.loaded.devices ? t('dashboardIntro') : active.length
            ? t('dashboardAgentSummary').replace('{online}', onlineTotal.toLocaleString(locale)).replace('{total}', active.length.toLocaleString(locale))
            : t('noAuthorizedAgents')}</Text>
        </VStack>
        <Mark className="dashboard-mark" />
      </HStack>
      <HStack as="section" className="account-band" wrap="wrap" gap={3} align="center" justify="between">
        <HStack className="directory-name" gap={3} align="center">
          {view.account && <Identity name={view.account.name} src={view.account.avatar} t={t} />}
          <VStack className="directory-name" gap={0.5}>
            <Text weight="semibold" maxLines={2}>{view.account?.name ?? t('checkingAccount')}</Text>
            {view.version && <Text color="secondary" size="sm">{t('version')} <code>{view.version}</code></Text>}
          </VStack>
        </HStack>
        <HStack align="center" gap={2}>
          <Language locale={locale} chooseLocale={chooseLocale} t={t} />
          <Action labeled label={t('logout')} icon={ArrowRightOnRectangleIcon} onClick={() => void desktop.logout()} />
        </HStack>
      </HStack>
      {offlineAgent && signal}
      <VStack as="section" className="latest-topics" gap={3}>
        <HStack align="center" justify="between" wrap="wrap" gap={2}>
          <Heading level={3} accessibilityLevel={2}>{t(unreadFirst ? 'unreadConversations' : 'latest')}</Heading>
          <HStack gap={1}>
            <Action labeled label={t('viewTopics')} icon={RectangleStackIcon} onClick={() => desktop.navigate('topics')} />
            <Action labeled label={t(unreadDM ? 'openUnreadDM' : 'dms')} icon={ChatBubbleLeftRightIcon}
              onClick={() => unreadDM ? desktop.select('dm', unreadDM.id) : desktop.navigate('dms')} />
          </HStack>
        </HStack>
        {conversations.length ? <ul className="record-list">{conversations.map(room => <li key={room.id}>
          <RowButton onClick={() => desktop.select(room.kind, room.id)}>
            {room.kind === 'topic' ? <Visibility value={room.visibility} t={t} /> : <HStack as="span" className="inline-symbol" aria-label={t('dms')} role="img">
              {room.system ? <BellIcon aria-hidden="true" /> : <ChatBubbleLeftRightIcon aria-hidden="true" />}
            </HStack>}
            <Text className="room-name" weight="semibold" maxLines={2}>{displayRoom(room, t)}</Text>
            <HStack as="span" className="row-tail" align="center" gap={2}>
              <Unread count={room.unread} t={t} />
              {room.activity > 0 && <Text className="activity-date" size="sm" color="secondary">{new Intl.DateTimeFormat(locale, { dateStyle: 'medium' }).format(room.activity)}</Text>}
              <ChevronRightIcon aria-hidden="true" />
            </HStack>
          </RowButton>
        </li>)}</ul> : <Text color="secondary">{t(view.loaded.topics ? 'emptyTopics' : 'checkingList')}</Text>}
      </VStack>
      {!offlineAgent && signal}
    </VStack>
  </LayoutContent>} />;
}

export function Shell({ desktop }: { desktop: Desktop }) {
  const view = useSyncExternalStore(desktop.subscribe, desktop.get);
  const [locale, chooseLocale] = useState(initialLocale);
  const leaveDevice = useRef<LeaveDevice | null>(null);
  const t = translator(locale);
  useLayoutEffect(() => {
    desktop.shellReady(view, new URLSearchParams(window.location.search).get('sairn_document') ?? '0');
  }, [desktop, view]);
  useEffect(() => { switchLocale(locale); }, [locale]);
  useEffect(() => {
    const refresh = () => { if (!document.hidden) void desktop.refresh(); };
    refresh();
    const timer = window.setInterval(refresh, 8000);
    window.addEventListener('focus', refresh);
    document.addEventListener('visibilitychange', refresh);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener('focus', refresh);
      document.removeEventListener('visibilitychange', refresh);
    };
  }, [desktop]);

  const choose = (page: Page, opener: HTMLButtonElement) => {
    if (page !== view.page && leaveDevice.current) leaveDevice.current(() => desktop.navigate(page), opener);
    else desktop.navigate(page);
  };
  const panel = { desktop, view, t, locale, chooseLocale };
  const workspace = view.phase === 'workspace';
  const hasUnread = workspace && (view.unread ?? 0) > 0;
  const inboxPending = view.inbox.data?.pendingCount ?? 0;
  const inboxCount = new Intl.NumberFormat(locale).format(inboxPending);
  const inboxLabel = inboxPending ? `${t('inbox')} · ${t(inboxPending === 1 ? 'inboxPendingOne' : 'inboxPending').replace('{count}', inboxCount)}` : t('inbox');
  const refreshLabel = t(view.syncing ? 'refreshing' : 'sync');
  return <AppShell contentPadding={0} variant="surface"
    banner={workspace && view.notice && <HStack className="workspace-notice" paddingInline={4}><Notice>{t(view.notice)}</Notice></HStack>}
    topNav={workspace && <TopNav label={t('nav')} className="desktop-toolbar"
    heading={<HStack as="ul" className="top-links" gap={2} align="center">
      <li className="logo-control" data-selected={view.page === 'home'}>
        <Action label={`SAIRN · ${t('home')}`} icon={Mark} current={view.page === 'home'} onClick={event => choose('home', event.currentTarget)} />
        {hasUnread && <HStack as="span" className="unread" align="center" role="img" aria-label={t('hasUnreadConversations')}>
          <BellIcon aria-hidden="true" title={t('hasUnreadConversations')} />
        </HStack>}
      </li>
      <li data-selected={view.page === 'inbox'}>
        <Button label={inboxLabel} variant="ghost" icon={<Icon icon={InboxIcon} />} aria-current={view.page === 'inbox' ? 'page' : undefined}
          onClick={event => choose('inbox', event.currentTarget)} endContent={<HStack as="span" className="inbox-nav-count" justify="center" aria-hidden="true">
            {inboxPending > 0 && <Badge label={inboxPending > 99 ? '99+' : inboxCount} />}
          </HStack>}>{t('inbox')}</Button>
      </li>
      {pages.map(([page, symbol]) => <li key={page} data-selected={page === view.page}>
        <Action label={t(page)} icon={symbol} current={view.page === page} onClick={event => choose(page, event.currentTarget)} />
      </li>)}
    </HStack>}
    endContent={<Action labeled label={refreshLabel} icon={CloudArrowDownIcon} busy={view.syncing} onClick={() => void desktop.refresh(true)} />} />}
  >
    {view.phase === 'signout' || view.phase === 'boot' ? <SessionRecovery {...panel} /> : !workspace ? <Login {...panel} /> : view.page === 'home' ? <Dashboard {...panel} /> :
      view.page === 'inbox' ? <Inbox desktop={desktop} inbox={view.inbox} t={t} locale={locale} /> :
      view.page === 'contacts' ? <Contacts {...panel} /> : view.page === 'devices' ? <Devices {...panel} leaveDevice={leaveDevice} /> :
        view.page === 'topics' ? <Topics {...panel} /> : <Conversations {...panel} kind="dm" />}
  </AppShell>;
}
