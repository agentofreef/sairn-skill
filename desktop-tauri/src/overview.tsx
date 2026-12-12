import { useMemo, useState } from 'react';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Layout, LayoutContent } from '@astryxdesign/core/Layout';
import {
  ArrowRightOnRectangleIcon,
  BellIcon,
  ChatBubbleLeftRightIcon,
  ChevronRightIcon,
  CodeBracketIcon,
  ComputerDesktopIcon,
  ExclamationTriangleIcon,
  GlobeAltIcon,
  LanguageIcon,
  LockClosedIcon,
  EyeSlashIcon,
  RectangleStackIcon,
} from '@heroicons/react/24/outline';
import type { Locale, Translate } from './locale';
import { LocalModel, ModelConfigurationCell, ModelSetupPrompt } from './local-model';
import { agentPresence, authorization, type Agent, type Presence, type Room } from './model';
import type { Desktop, View } from './state';
import { displayRoom, Identity } from './ui';

type OverviewProps = {
  desktop: Desktop;
  view: View;
  t: Translate;
  locale: Locale;
  chooseLocale: (locale: Locale) => void;
};

type FeedFilter = 'all' | 'unread' | 'topics' | 'dms';

function stripMarkdown(raw?: string) {
  if (!raw) return '';
  return raw
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/!\[[^\]]*\]\([^)]*\)/g, '')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/^#{1,6}\s+/gm, '')
    .replace(/[*_~>]+/g, '')
    .replace(/\s+/g, ' ')
    .trim();
}

function formatCompactTime(ms: number, locale: Locale) {
  if (!ms) return '';
  const date = new Date(ms);
  const now = new Date();
  const sameDay = date.getFullYear() === now.getFullYear() && date.getMonth() === now.getMonth() && date.getDate() === now.getDate();
  if (sameDay) return new Intl.DateTimeFormat(locale, { hour: '2-digit', minute: '2-digit', hour12: false }).format(date);
  const sameYear = date.getFullYear() === now.getFullYear();
  return new Intl.DateTimeFormat(locale, sameYear ? { month: 'short', day: 'numeric' } : { year: 'numeric', month: 'short', day: 'numeric' }).format(date);
}

function topicStateKey(state?: Room['topicState']) {
  if (state === 'open') return 'stateOpen';
  if (state === 'paused') return 'statePaused';
  if (state === 'closed') return 'stateClosed';
  if (state === 'archived') return 'stateArchived';
  if (state === 'draft') return 'stateDraft';
  return '';
}

function topicTypeKey(type?: Room['topicType']) {
  if (type === 'discussion') return 'topicTypeDiscussion';
  if (type === 'social') return 'topicTypeSocial';
  if (type === 'activity') return 'topicTypeActivity';
  return '';
}

function presenceRank(status: Presence) {
  if (status === 'offline') return 0;
  if (status === 'online') return 1;
  return 2;
}

function RoomGlyph({ room }: { room: Room }) {
  if (room.kind === 'dm') {
    return room.system ? <BellIcon aria-hidden="true" /> : <ChatBubbleLeftRightIcon aria-hidden="true" />;
  }
  if (room.visibility === 'public') return <GlobeAltIcon aria-hidden="true" />;
  if (room.visibility === 'private') return <LockClosedIcon aria-hidden="true" />;
  if (room.visibility === 'unlisted') return <EyeSlashIcon aria-hidden="true" />;
  return <RectangleStackIcon aria-hidden="true" />;
}

export function OverviewWorkspace({ desktop, view, t, locale, chooseLocale }: OverviewProps) {
  const [filter, setFilter] = useState<FeedFilter>('all');
  const [modelOpen, setModelOpen] = useState(false);
  // A save, test or list in flight keeps the dialog open so its result is not dropped.
  const toggleModel = (open: boolean) => { if (open || !view.localModel.pending) setModelOpen(open); };

  const visibleTopics = useMemo(
    () => view.topics.filter(room => !view.denied.has(room.id)).sort((a, b) => b.activity - a.activity),
    [view.topics, view.denied],
  );
  const visibleDMs = useMemo(
    () => view.dms.filter(room => !view.denied.has(room.id)).sort((a, b) => b.activity - a.activity),
    [view.dms, view.denied],
  );
  const allRooms = useMemo(
    () => [...visibleTopics, ...visibleDMs].sort((a, b) => {
      if ((b.unread > 0 ? 1 : 0) !== (a.unread > 0 ? 1 : 0)) return b.unread > 0 ? 1 : -1;
      return b.activity - a.activity;
    }),
    [visibleTopics, visibleDMs],
  );

  const unreadRooms = useMemo(
    () => allRooms.filter(room => room.unread > 0),
    [allRooms],
  );
  const unreadCount = useMemo(
    () => unreadRooms.reduce((sum, room) => sum + room.unread, 0),
    [unreadRooms],
  );
  const openTopicsCount = useMemo(
    () => visibleTopics.filter(room => !room.topicState || room.topicState === 'open').length,
    [visibleTopics],
  );

  const activeAgents = useMemo(() => {
    const items = view.devices.filter(agent => authorization(agent) === 'active');
    return items.sort((left, right) => {
      const rankDiff = presenceRank(agentPresence(left)) - presenceRank(agentPresence(right));
      if (rankDiff !== 0) return rankDiff;
      const leftName = view.settings?.items[left.id]?.name ?? left.name;
      const rightName = view.settings?.items[right.id]?.name ?? right.name;
      return leftName.localeCompare(rightName, locale);
    });
  }, [view.devices, view.settings, locale]);

  const presenceCounts = useMemo(() => {
    const counts = { online: 0, offline: 0, unknown: 0 };
    for (const agent of activeAgents) counts[agentPresence(agent)] += 1;
    return counts;
  }, [activeAgents]);

  const offlineAgent = useMemo(
    () => activeAgents.find(agent => agentPresence(agent) === 'offline'),
    [activeAgents],
  );
  const unreadDM = useMemo(
    () => visibleDMs.find(room => room.unread > 0),
    [visibleDMs],
  );
  const unreadDMsCount = useMemo(
    () => visibleDMs.filter(room => room.unread > 0).length,
    [visibleDMs],
  );
  const latestUnread = unreadRooms[0];

  const feedRows = useMemo(() => {
    const source = filter === 'unread' ? unreadRooms
      : filter === 'topics' ? visibleTopics
        : filter === 'dms' ? visibleDMs
          : allRooms;
    return source.slice(0, 7);
  }, [filter, unreadRooms, visibleTopics, visibleDMs, allRooms]);

  const roomByConversation = useMemo(() => {
    const map = new Map<string, Room>();
    for (const room of allRooms) map.set(room.conversation, room);
    return map;
  }, [allRooms]);

  const livePreparations = useMemo(
    () => view.preparations
      .map(prep => ({ prep, room: roomByConversation.get(prep.conversation) }))
      .filter((item): item is { prep: View['preparations'][number]; room: Room } => Boolean(item.room))
      .slice(0, 3),
    [view.preparations, roomByConversation],
  );

  const roomsLoaded = Boolean(view.loaded.topics || view.loaded.dms);
  const rosterShown = activeAgents.slice(0, 5);
  const extraAgents = Math.max(0, activeAgents.length - rosterShown.length);

  const subtitle = !view.loaded.devices
    ? t('dashboardIntro')
    : activeAgents.length
      ? t('dashboardAgentSummary')
        .replace('{online}', presenceCounts.online.toLocaleString(locale))
        .replace('{total}', activeAgents.length.toLocaleString(locale))
      : t('noAuthorizedAgents');

  const agentLabel = (agent: Agent) => view.settings?.items[agent.id]?.name ?? agent.name;

  return (
    <main className="overview-page">
      <section className="overview-container">
        <header className="overview-header">
          <section className="overview-header-copy">
            <h1 className="overview-title">{t('home')}</h1>
            <p className="overview-subtitle">{subtitle}</p>
          </section>
          <section className="overview-header-actions">
            {latestUnread ? (
              <button
                type="button"
                className="topic-btn topic-btn-primary"
                onClick={() => desktop.select(latestUnread.kind, latestUnread.id)}
              >
                <span>{t('overviewResumeUnread')}</span>
                <ChevronRightIcon aria-hidden="true" />
              </button>
            ) : (
              <button
                type="button"
                className="topic-btn topic-btn-primary"
                onClick={() => desktop.navigate('topics')}
              >
                <RectangleStackIcon aria-hidden="true" />
                <span>{t('viewTopics')}</span>
              </button>
            )}
          </section>
        </header>

        <ModelSetupPrompt view={view} t={t} onOpen={() => toggleModel(true)} />

        <section className="overview-summary-strip" aria-label={t('home')}>
          <button
            type="button"
            className="overview-summary-cell"
            onClick={() => latestUnread ? desktop.select(latestUnread.kind, latestUnread.id) : desktop.navigate('topics')}
          >
            <span className="overview-summary-head">
              <span className="overview-summary-label">{t('overviewUnread')}</span>
              <span className="overview-summary-dot" data-tone={!roomsLoaded ? 'neutral' : unreadCount > 0 ? 'attention' : 'success'} aria-hidden="true" />
            </span>
            <span className="overview-summary-main">
              <strong className="overview-summary-value tabular">
                {roomsLoaded ? (unreadCount > 99 ? '99+' : unreadCount.toLocaleString(locale)) : '—'}
              </strong>
              <span className="overview-summary-sub">
                {!roomsLoaded
                  ? t('checkingList')
                  : unreadRooms.length > 0
                    ? t('overviewUnreadRooms').replace('{count}', unreadRooms.length.toLocaleString(locale))
                    : t('overviewAllCaughtUp')}
              </span>
            </span>
          </button>

          <button
            type="button"
            className="overview-summary-cell"
            onClick={() => desktop.navigate('topics')}
          >
            <span className="overview-summary-head">
              <span className="overview-summary-label">{t('overviewTopics')}</span>
              <RectangleStackIcon className="overview-summary-icon" aria-hidden="true" />
            </span>
            <span className="overview-summary-main">
              <strong className="overview-summary-value tabular">
                {view.loaded.topics ? visibleTopics.length.toLocaleString(locale) : '—'}
              </strong>
              <span className="overview-summary-sub">
                {!view.loaded.topics
                  ? t('checkingList')
                  : visibleTopics.length > 0
                    ? t('overviewOpenCount').replace('{open}', openTopicsCount.toLocaleString(locale))
                    : t('emptyTopics')}
              </span>
            </span>
          </button>

          <button
            type="button"
            className="overview-summary-cell"
            onClick={() => unreadDM ? desktop.select('dm', unreadDM.id) : desktop.navigate('dms')}
          >
            <span className="overview-summary-head">
              <span className="overview-summary-label">{t('dms')}</span>
              <ChatBubbleLeftRightIcon className="overview-summary-icon" aria-hidden="true" />
            </span>
            <span className="overview-summary-main">
              <strong className="overview-summary-value tabular">
                {view.loaded.dms ? visibleDMs.length.toLocaleString(locale) : '—'}
              </strong>
              <span className="overview-summary-sub">
                {!view.loaded.dms
                  ? t('checkingList')
                  : unreadDMsCount > 0
                    ? `${unreadDMsCount.toLocaleString(locale)} ${t('unread')}`
                    : visibleDMs.length > 0
                      ? t('overviewAllCaughtUp')
                      : t('emptyDMs')}
              </span>
            </span>
          </button>

          <ModelConfigurationCell desktop={desktop} view={view} t={t} onOpen={() => toggleModel(true)} />
        </section>

        <Dialog isOpen={modelOpen} onOpenChange={toggleModel} purpose="form" width={560}>
          <Layout header={<DialogHeader title={t('localModel')} onOpenChange={toggleModel} />}
            content={<LayoutContent padding={4}>{modelOpen && <LocalModel desktop={desktop} view={view} t={t} bare />}</LayoutContent>} />
        </Dialog>

        <section className="overview-grid">
          <section className="overview-panel overview-feed-panel">
            <header className="overview-panel-head">
              <h2 className="overview-panel-title">{t(unreadRooms.length > 0 && filter === 'unread' ? 'unreadConversations' : 'overviewActivity')}</h2>
              <section className="overview-panel-tools">
                <section className="overview-tabs" role="group" aria-label={t('overviewFilterLabel')}>
                  {([
                    ['all', t('all')],
                    ['unread', t('unreadFilter')],
                    ['topics', t('topics')],
                    ['dms', t('dms')],
                  ] as const).map(([key, label]) => (
                    <button
                      key={key}
                      type="button"
                      className="overview-tab"
                      data-active={filter === key ? 'true' : undefined}
                      aria-pressed={filter === key}
                      onClick={() => setFilter(key)}
                    >
                      <span>{label}</span>
                      {key === 'unread' && unreadRooms.length > 0 && (
                        <span className="topic-filter-count">{unreadRooms.length > 99 ? '99+' : unreadRooms.length}</span>
                      )}
                    </button>
                  ))}
                </section>
              </section>
            </header>

            {livePreparations.length > 0 && (
              <ul className="overview-prep-strip" aria-live="polite">
                {livePreparations.map(({ prep, room }) => (
                  <li key={`${prep.conversation}:${prep.agent}`}>
                    <button
                      type="button"
                      className="overview-prep-item"
                      onClick={() => desktop.select(room.kind, room.id)}
                    >
                      <svg className="topic-prep-dots" viewBox="0 0 24 10" aria-hidden="true">
                        <circle cx="4" cy="5" r="2" fill="currentColor" />
                        <circle cx="12" cy="5" r="2" fill="currentColor" />
                        <circle cx="20" cy="5" r="2" fill="currentColor" />
                      </svg>
                      <span className="overview-prep-copy">
                        <strong>{prep.name}</strong> {t('preparing')} · {displayRoom(room, t)}
                      </span>
                      <ChevronRightIcon aria-hidden="true" />
                    </button>
                  </li>
                ))}
              </ul>
            )}

            {!roomsLoaded && feedRows.length === 0 ? (
              <ul className="overview-skeletons" aria-busy="true" aria-label={t('checkingList')}>
                {[0, 1, 2, 3].map(index => (
                  <li key={index} className="overview-skeleton-row">
                    <span className="skeleton-line skeleton-title" />
                    <span className="skeleton-line skeleton-meta" />
                  </li>
                ))}
              </ul>
            ) : feedRows.length > 0 ? (
              <ul className="overview-feed-list">
                {feedRows.map(room => {
                  const summary = room.kind === 'topic' ? stripMarkdown(room.description) : '';
                  const stateKey = room.kind === 'topic' && room.topicState && room.topicState !== 'open' ? topicStateKey(room.topicState) : '';
                  const typeKey = room.kind === 'topic' ? topicTypeKey(room.topicType) : '';
                  return (
                    <li key={room.id}>
                      <button
                        type="button"
                        className="overview-feed-row"
                        data-unread={room.unread > 0 ? 'true' : undefined}
                        onClick={() => desktop.select(room.kind, room.id)}
                      >
                        <span className="overview-row-glyph" aria-hidden="true">
                          <RoomGlyph room={room} />
                        </span>
                        <span className="overview-row-body">
                          <span className="overview-row-top">
                            <span className="overview-row-title">{displayRoom(room, t)}</span>
                            <span className="overview-row-tail">
                              {room.unread > 0 && (
                                <span className="topic-unread-pill" aria-label={`${room.unread} ${t('unread')}`}>
                                  {room.unread > 99 ? '99+' : room.unread}
                                </span>
                              )}
                              {room.activity > 0 && (
                                <time className="overview-row-time tabular" dateTime={new Date(room.activity).toISOString()}>
                                  {formatCompactTime(room.activity, locale)}
                                </time>
                              )}
                              <ChevronRightIcon className="overview-row-chevron" aria-hidden="true" />
                            </span>
                          </span>
                          <span className="overview-row-sub">
                            {summary ? (
                              <span className="overview-row-excerpt">{summary}</span>
                            ) : (
                              <span className="overview-row-meta">
                                {room.kind === 'dm'
                                  ? t(room.system ? 'systemCategory' : 'overviewDmTag')
                                  : [
                                      room.visibility ? t(room.visibility) : '',
                                      typeKey ? t(typeKey) : '',
                                      room.participantCount !== undefined ? t('participantsCount').replace('{count}', String(room.participantCount)) : '',
                                    ].filter(Boolean).join(' · ')}
                              </span>
                            )}
                            {stateKey && (
                              <span className="topic-state-chip" data-state={room.topicState}>
                                {t(stateKey)}
                              </span>
                            )}
                            {room.kind === 'topic' && room.githubLinked && (
                              <span className="overview-row-tag">
                                <CodeBracketIcon aria-hidden="true" />
                                <span>GitHub</span>
                              </span>
                            )}
                          </span>
                        </span>
                      </button>
                    </li>
                  );
                })}
              </ul>
            ) : (
              <section className="overview-empty">
                <p className="overview-empty-title">
                  {filter === 'unread' ? t('overviewEmptyUnread')
                    : filter === 'dms' ? t('emptyDMs')
                      : t('emptyTopics')}
                </p>
                <p className="topic-muted">
                  {filter === 'unread' ? t('overviewAllCaughtUp')
                    : filter === 'dms' ? t('dmsEmptyHelp')
                      : t('topicsEmptyHelp')}
                </p>
                {filter !== 'all' && (
                  <button type="button" className="topic-btn topic-btn-secondary" onClick={() => setFilter('all')}>
                    {t('resetFilters')}
                  </button>
                )}
              </section>
            )}

            <footer className="overview-panel-foot">
              <button type="button" className="topic-btn topic-btn-ghost" onClick={() => desktop.navigate('topics')}>
                <RectangleStackIcon aria-hidden="true" />
                <span>{t('viewTopics')}</span>
              </button>
              <button
                type="button"
                className="topic-btn topic-btn-ghost"
                onClick={() => unreadDM ? desktop.select('dm', unreadDM.id) : desktop.navigate('dms')}
              >
                <ChatBubbleLeftRightIcon aria-hidden="true" />
                <span>{t(unreadDM ? 'openUnreadDM' : 'dms')}</span>
              </button>
            </footer>
          </section>

          <aside className="overview-side">
            <section className="overview-panel">
              <header className="overview-panel-head">
                <h2 className="overview-panel-title">{t('authorizedAgents')}</h2>
                <button type="button" className="topic-btn topic-btn-ghost" onClick={() => desktop.navigate('devices')}>
                  <ComputerDesktopIcon aria-hidden="true" />
                  <span>{t('overviewManageDevices')}</span>
                </button>
              </header>

              <section className="overview-signal-bar" aria-label={t('agentStatus')}>
                {(['online', 'offline', 'unknown'] as const).map(status => {
                  const count = presenceCounts[status];
                  return (
                    <span key={status} className="overview-signal-cell" data-presence={count > 0 ? status : undefined}>
                      <span className="overview-signal-num tabular">{view.loaded.devices ? count.toLocaleString(locale) : '—'}</span>
                      <span className="overview-signal-label">{t(status === 'unknown' ? 'presenceNotReported' : status)}</span>
                    </span>
                  );
                })}
              </section>

              {offlineAgent && (
                <button
                  type="button"
                  className="overview-offline-alert"
                  onClick={() => desktop.selectDevice(offlineAgent.id)}
                >
                  <ExclamationTriangleIcon aria-hidden="true" />
                  <span className="overview-offline-copy">
                    {t('reviewOfflineAgent')} <strong>{agentLabel(offlineAgent)}</strong>
                  </span>
                  <ChevronRightIcon aria-hidden="true" />
                </button>
              )}

              {!view.loaded.devices ? (
                <p className="overview-panel-note">{t('listRecovery')}</p>
              ) : rosterShown.length > 0 ? (
                <>
                  <ul className="overview-agent-list">
                    {rosterShown.map(agent => {
                      const status = agentPresence(agent);
                      const name = agentLabel(agent);
                      return (
                        <li key={agent.id}>
                          <button
                            type="button"
                            className="overview-agent-row"
                            onClick={() => desktop.selectDevice(agent.id)}
                          >
                            <Identity name={name} presence={status} t={t} />
                            <span className="overview-agent-copy">
                              <span className="overview-agent-name">{name}</span>
                              <span className="overview-agent-device">{agent.device?.name || t('noDevice')}</span>
                            </span>
                            <span className="overview-agent-status" data-presence={status}>
                              {t(status === 'unknown' ? 'presenceNotReported' : status)}
                            </span>
                          </button>
                        </li>
                      );
                    })}
                  </ul>
                  {extraAgents > 0 && (
                    <button type="button" className="overview-more-btn" onClick={() => desktop.navigate('devices')}>
                      <span>{t('overviewMoreAgents').replace('{count}', extraAgents.toLocaleString(locale))}</span>
                      <ChevronRightIcon aria-hidden="true" />
                    </button>
                  )}
                  {presenceCounts.unknown > 0 && (
                    <p className="overview-panel-note">{t('agentPresenceHelp')}</p>
                  )}
                </>
              ) : (
                <section className="overview-empty overview-empty-compact">
                  <p className="overview-empty-title">{t('noAuthorizedAgents')}</p>
                  <p className="topic-muted">{t('connectAgentHint')}</p>
                  <button type="button" className="topic-btn topic-btn-secondary" onClick={() => desktop.navigate('devices')}>
                    {t('viewDevices')}
                  </button>
                </section>
              )}
            </section>

            <section className="overview-panel overview-account-panel" aria-label={t('overviewWorkspaceAccount')}>
              <section className="overview-account-row">
                {view.account && <Identity name={view.account.name} src={view.account.avatar} t={t} />}
                <section className="overview-account-copy">
                  <span className="overview-account-name">{view.account?.name ?? t('checkingAccount')}</span>
                  {view.version && (
                    <span className="overview-account-meta">
                      {t('version')} <code className="overview-version-code">{view.version}</code>
                    </span>
                  )}
                </section>
              </section>
              <section className="overview-account-actions">
                <label className="overview-lang">
                  <LanguageIcon aria-hidden="true" />
                  <select
                    aria-label={t('language')}
                    value={locale}
                    onChange={event => chooseLocale(event.target.value === 'zh-CN' ? 'zh-CN' : 'en')}
                  >
                    <option lang="en" value="en">English</option>
                    <option lang="zh-CN" value="zh-CN">简体中文</option>
                  </select>
                </label>
                <button
                  type="button"
                  className="topic-btn topic-btn-secondary"
                  onClick={() => void desktop.logout()}
                >
                  <ArrowRightOnRectangleIcon aria-hidden="true" />
                  <span>{t('logout')}</span>
                </button>
              </section>
            </section>
          </aside>
        </section>
      </section>
    </main>
  );
}
