import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import { AppShell } from '@astryxdesign/core/AppShell';
import { Badge } from '@astryxdesign/core/Badge';
import { Button } from '@astryxdesign/core/Button';
import { Heading } from '@astryxdesign/core/Heading';
import { Icon } from '@astryxdesign/core/Icon';
import { IconButton } from '@astryxdesign/core/IconButton';
import { Layout, LayoutContent } from '@astryxdesign/core/Layout';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { TopNav } from '@astryxdesign/core/TopNav';
import {
  ArrowPathIcon, ArrowRightEndOnRectangleIcon, ArrowTopRightOnSquareIcon, ChatBubbleLeftRightIcon,
  BellIcon, CheckIcon, ClipboardDocumentIcon, ComputerDesktopIcon, InboxIcon, LanguageIcon, RectangleStackIcon,
  UserGroupIcon, XMarkIcon,
} from '@heroicons/react/24/outline';
import { CloudIcon } from '@heroicons/react/24/solid';
import { Conversations } from './conversation';
import { Contacts, Devices, type LeaveDevice } from './directory';
import { Inbox } from './inbox';
import { initialLocale, switchLocale, translator, type Locale, type Translate } from './locale';
import type { Page } from './model';
import { OverviewWorkspace } from './overview';
import { isOnline, type Desktop, type View } from './state';
import { TopicsWorkspace } from './topic';
import { Action, copyText, Mark, Notice } from './ui';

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
  const online = isOnline(view);
  const refreshLabel = `${t(view.syncing ? 'refreshing' : 'sync')} · ${t(online ? 'online' : 'offline')}`;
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
      {pages.map(([page, symbol]) => <li key={page} data-selected={page === view.page}>
        <Action label={t(page)} icon={symbol} current={view.page === page} onClick={event => choose(page, event.currentTarget)} />
      </li>)}
    </HStack>}
    endContent={<HStack as="ul" className="top-links" gap={1} align="center">
      <li data-selected={view.page === 'inbox'}>
        <Button label={inboxLabel} variant="ghost" icon={<Icon icon={InboxIcon} />} aria-current={view.page === 'inbox' ? 'page' : undefined}
          onClick={event => choose('inbox', event.currentTarget)}
          endContent={inboxPending > 0 ? <Badge label={inboxPending > 99 ? '99+' : inboxCount} /> : undefined}>{t('inbox')}</Button>
      </li>
      <li>
        <IconButton variant="ghost" label={refreshLabel} icon={<Icon icon={CloudIcon} color={online ? 'success' : 'secondary'} />}
          aria-busy={view.syncing} isDisabled={view.syncing} onClick={() => void desktop.refresh(true)} />
      </li>
    </HStack>} />}
  >
    {view.phase === 'signout' || view.phase === 'boot' ? <SessionRecovery {...panel} /> : !workspace ? <Login {...panel} /> : view.page === 'home' ? <OverviewWorkspace {...panel} /> :
      view.page === 'inbox' ? <Inbox desktop={desktop} inbox={view.inbox} t={t} locale={locale} /> :
      view.page === 'contacts' ? <Contacts {...panel} /> : view.page === 'devices' ? <Devices {...panel} leaveDevice={leaveDevice} /> :
        view.page === 'topics' ? <TopicsWorkspace {...panel} /> : <Conversations {...panel} kind="dm" />}
  </AppShell>;
}
