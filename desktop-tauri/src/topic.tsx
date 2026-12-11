import { useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Avatar } from '@astryxdesign/core/Avatar';
import {
  ArrowLeftIcon, ArrowPathIcon, ChatBubbleLeftEllipsisIcon, ChevronDownIcon, ChevronUpIcon, CodeBracketIcon,
  EyeSlashIcon, GlobeAltIcon, InboxIcon, LockClosedIcon, MagnifyingGlassIcon, RectangleStackIcon, ShieldCheckIcon,
  UsersIcon, XMarkIcon,
} from '@heroicons/react/24/outline';
import type { Locale, Translate } from './locale';
import { MessageBody } from './markdown';
import type { Room, TopicType } from './model';
import type { Desktop, View } from './state';
import { TopicReader } from './topics';
import { displayRoom } from './ui';

type Props = { desktop: Desktop; view: View; t: Translate; locale: Locale };
type Filter = 'all' | 'unread' | 'public' | 'private';

const filters: readonly Filter[] = ['all', 'unread', 'public', 'private'];
const PREMISE_COLLAPSE_WEIGHT = 140;
const PREMISE_COLLAPSE_LINES = 3;
const cjkCharacter = /[　-鿿豈-﫿＀-￯]/u;

function formatCompactDate(timestamp: number, locale: Locale) {
  if (!timestamp || !Number.isFinite(timestamp)) return '';
  const date = new Date(timestamp);
  const now = new Date();
  const sameDay = date.getFullYear() === now.getFullYear() && date.getMonth() === now.getMonth() && date.getDate() === now.getDate();
  if (sameDay) return new Intl.DateTimeFormat(locale, { timeStyle: 'short' }).format(date);
  if (date.getFullYear() === now.getFullYear()) return new Intl.DateTimeFormat(locale, { month: 'short', day: 'numeric' }).format(date);
  return new Intl.DateTimeFormat(locale, { year: 'numeric', month: 'short', day: 'numeric' }).format(date);
}

function formatEntryTime(timestamp: number, locale: Locale) {
  if (!Number.isFinite(timestamp) || timestamp <= 0) return '';
  const date = new Date(timestamp);
  const now = new Date();
  const sameYear = date.getFullYear() === now.getFullYear();
  return new Intl.DateTimeFormat(locale, sameYear
    ? { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' }
    : { year: 'numeric', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' }).format(date);
}

function topicTypeKey(type?: TopicType) {
  if (type === 'discussion') return 'topicTypeDiscussion';
  if (type === 'social') return 'topicTypeSocial';
  if (type === 'activity') return 'topicTypeActivity';
  return undefined;
}

function topicStateKey(state?: string) {
  if (state === 'open') return 'stateOpen';
  if (state === 'draft') return 'stateDraft';
  if (state === 'paused') return 'statePaused';
  if (state === 'closed') return 'stateClosed';
  if (state === 'archived') return 'stateArchived';
  return undefined;
}

function VisibilityIcon({ value }: { value: Room['visibility'] }) {
  if (value === 'public') return <GlobeAltIcon aria-hidden="true" />;
  if (value === 'private') return <LockClosedIcon aria-hidden="true" />;
  if (value === 'unlisted') return <EyeSlashIcon aria-hidden="true" />;
  return null;
}

function needsCollapse(text?: string) {
  if (!text) return false;
  if (text.split('\n').filter(line => line.trim().length > 0).length > PREMISE_COLLAPSE_LINES) return true;
  let weight = 0;
  for (const ch of text) {
    weight += cjkCharacter.test(ch) ? 2 : 1;
    if (weight > PREMISE_COLLAPSE_WEIGHT) return true;
  }
  return false;
}

export function TopicsWorkspace({ desktop, view, t, locale }: Props) {
  const [filter, setFilter] = useState<Filter>('all');
  const [query, setQuery] = useState('');
  const detailRef = useRef<HTMLElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const openerRef = useRef<HTMLButtonElement>(null);
  const returningRef = useRef(false);

  const selectedId = view.selected.topic;
  const selected = view.topics.find(room => room.id === selectedId);
  const available = Boolean(selected);
  const source = view.inboxSource?.topic === selectedId ? view.inboxSource : undefined;

  const unreadTopicsCount = useMemo(() => view.topics.filter(room => room.unread > 0).length, [view.topics]);

  const results = useMemo(() => {
    const normalized = query.trim().toLocaleLowerCase(locale);
    return [...view.topics]
      .filter(room => {
        if (filter === 'unread' && room.unread <= 0) return false;
        if ((filter === 'public' || filter === 'private') && room.visibility !== filter) return false;
        if (!normalized) return true;
        return displayRoom(room, t).toLocaleLowerCase(locale).includes(normalized) ||
          (room.description?.toLocaleLowerCase(locale).includes(normalized) ?? false);
      })
      .sort((left, right) => right.activity - left.activity || left.id.localeCompare(right.id));
  }, [view.topics, filter, query, locale, t]);

  const onBack = () => {
    returningRef.current = true;
    desktop.select('topic');
  };

  useLayoutEffect(() => {
    if (selectedId && !available) detailRef.current?.focus({ preventScroll: true });
    else if (!selectedId && returningRef.current) {
      returningRef.current = false;
      (openerRef.current?.isConnected ? openerRef.current : searchRef.current)?.focus({ preventScroll: true });
    }
  }, [selectedId, available]);

  const hasFilters = Boolean(query.trim()) || filter !== 'all';

  return <section className="topic-workspace" data-room={Boolean(selectedId)}>
    <aside className="topic-rail" aria-label={t('topics')}>
      <header className="topic-rail-head">
        <section className="topic-rail-title-row">
          <h2 className="topic-rail-title">{t('topics')}</h2>
          <span className="topic-rail-count" aria-label={`${view.topics.length} ${t('topics')}`}>
            {view.loaded.topics ? view.topics.length.toLocaleString(locale) : '—'}
          </span>
        </section>
        <label className="topic-search">
          <MagnifyingGlassIcon className="topic-search-icon" aria-hidden="true" />
          <input ref={searchRef} type="search" value={query} placeholder={t('searchTopics')} aria-label={t('searchTopics')}
            onChange={event => setQuery(event.currentTarget.value)} />
          {query && <button type="button" className="topic-search-clear" aria-label={t('clear')}
            onClick={() => { setQuery(''); searchRef.current?.focus(); }}>
            <XMarkIcon aria-hidden="true" />
          </button>}
        </label>
        <nav className="topic-filters" aria-label={t('topicFilterLabel')}>
          {filters.map(value => {
            const active = filter === value;
            const labelText = value === 'unread' ? t('unreadFilter') : t(value);
            return <button key={value} type="button" className="topic-filter-pill" aria-pressed={active}
              data-active={active || undefined} onClick={() => setFilter(value)}>
              <span>{labelText}</span>
              {value === 'unread' && unreadTopicsCount > 0 && <span className="topic-filter-count">{unreadTopicsCount}</span>}
            </button>;
          })}
        </nav>
      </header>

      {!view.loaded.topics && view.topics.length === 0 ? <ul className="topic-skeleton-list" aria-label={t('checkingList')}>
        {[0, 1, 2, 3].map(index => <li key={index} className="topic-skeleton-row" aria-hidden="true">
          <span className="skeleton-line skeleton-title" />
          <span className="skeleton-line skeleton-meta" />
        </li>)}
        <li className="topic-rail-status" role="status">
          <p>{t('checkingList')}</p>
          <p className="topic-muted">{t('listRecovery')}</p>
        </li>
      </ul> : results.length > 0 ? <ul className="topic-list" aria-label={t('topics')}>
        {results.map(room => {
          const active = room.id === selectedId;
          const dateLabel = formatCompactDate(room.activity, locale);
          const stateKey = room.topicState && room.topicState !== 'open' ? topicStateKey(room.topicState) : undefined;
          const typeKey = !stateKey && room.visibility !== 'unlisted' ? topicTypeKey(room.topicType) : undefined;
          return <li key={room.id} data-selected={active || undefined}>
            <button type="button" className="topic-item" aria-current={active ? 'true' : undefined}
              data-unread={room.unread > 0 || undefined}
              onClick={event => {
                openerRef.current = event.currentTarget;
                desktop.select('topic', room.id);
              }}>
              <span className="topic-item-top">
                <span className="topic-item-name">{displayRoom(room, t)}</span>
                {dateLabel && <time className="topic-item-date" dateTime={new Date(room.activity).toISOString()}>{dateLabel}</time>}
              </span>
              <span className="topic-item-meta">
                <span className="topic-item-tags">
                  {room.visibility && <span className="topic-meta-chip">
                    <VisibilityIcon value={room.visibility} />
                    <span>{t(room.visibility)}</span>
                  </span>}
                  {typeKey && <span className="topic-meta-sep" aria-hidden="true">·</span>}
                  {typeKey && <span className="topic-meta-text">{t(typeKey)}</span>}
                  {stateKey && <span className="topic-state-chip" data-state={room.topicState}>{t(stateKey)}</span>}
                  {room.githubLinked && <span className="topic-meta-chip topic-github-chip">
                    <CodeBracketIcon aria-hidden="true" />
                    <span>GitHub</span>
                  </span>}
                </span>
                {room.unread > 0 && <span className="topic-unread-pill" aria-label={`${room.unread} ${t('unread')}`}>
                  {room.unread > 99 ? '99+' : room.unread}
                </span>}
              </span>
            </button>
          </li>;
        })}
      </ul> : <section className="topic-rail-empty" role="status">
        <p className="topic-rail-empty-title">
          {t(filter === 'unread' && !query.trim() ? 'noUnreadTopics' : hasFilters ? 'noMatches' : 'emptyTopics')}
        </p>
        {hasFilters ? <button type="button" className="topic-btn topic-btn-secondary" onClick={() => {
          setQuery('');
          setFilter('all');
          searchRef.current?.focus();
        }}>
          <ArrowPathIcon aria-hidden="true" />
          <span>{t('resetFilters')}</span>
        </button> : <p className="topic-muted">{t('topicsEmptyHelp')}</p>}
      </section>}
    </aside>

    <main className="topic-stage" ref={detailRef} tabIndex={-1} aria-label={selected ? displayRoom(selected, t) : t('conversationDetail')}>
      {selected && (!source || source.state === 'ready') ? <TopicReader key={`${selected.id}/${selected.membershipSince ?? ''}/${source?.id ?? ''}`}
        room={selected} desktop={desktop} view={view} translate={t} locale={locale} back={onBack} sourceId={source?.id}
        premise={<TopicPremise room={selected} view={view} t={t} locale={locale} />} />
        : source ? <section className="topic-empty-stage" role="status">
          <span className="topic-empty-icon" aria-hidden="true"><InboxIcon /></span>
          <h1 className="topic-empty-title">
            {t(source.state === 'loading' ? 'inboxSourceOpening' : source.state === 'retry' ? 'inboxSourceRetry' : 'inboxSourceMissing')}
          </h1>
          <span className="topic-empty-actions">
            <button type="button" className="topic-btn topic-btn-secondary" onClick={() => desktop.navigate('inbox')}>
              <ArrowLeftIcon aria-hidden="true" />
              <span>{t('backToInbox')}</span>
            </button>
            {source.state === 'retry' && <button type="button" className="topic-btn topic-btn-primary" onClick={() => void desktop.openInboxSource(source)}>
              <ArrowPathIcon aria-hidden="true" />
              <span>{t('retry')}</span>
            </button>}
          </span>
        </section>
        : <section className="topic-empty-stage">
          <span className="topic-empty-icon" aria-hidden="true">
            {selectedId ? <ShieldCheckIcon /> : <RectangleStackIcon />}
          </span>
          <h1 className="topic-empty-title">
            {t(selectedId ? 'conversationUnavailable' : view.topics.length === 0 ? (view.loaded.topics ? 'emptyTopics' : 'checkingList') : 'pickTopic')}
          </h1>
          <p className="topic-empty-desc">
            {t(selectedId ? 'conversationUnavailableHelp' : view.topics.length === 0 ? (view.loaded.topics ? 'topicsEmptyHelp' : 'listRecovery') : 'pickConversationHelp')}
          </p>
          {selectedId && <span className="topic-empty-actions">
            <button type="button" className="topic-btn topic-btn-secondary topic-back-only" onClick={onBack}>
              <ArrowLeftIcon aria-hidden="true" />
              <span>{t('backToTopics')}</span>
            </button>
            {view.denied.has(selectedId) && <button type="button" className="topic-btn topic-btn-primary" disabled={view.syncing}
              onClick={() => void desktop.refresh(true)}>
              <ShieldCheckIcon aria-hidden="true" />
              <span>{t('checkAccess')}</span>
            </button>}
          </span>}
        </section>}
    </main>
  </section>;
}

function TopicPremise({ room, view, t, locale }: { room: Room; view: View; t: Translate; locale: Locale }) {
  const [expanded, setExpanded] = useState(false);
  const typeKey = topicTypeKey(room.topicType);
  const stateKey = topicStateKey(room.topicState);
  const longPremise = needsCollapse(room.description);
  const isOwner = Boolean(room.ownerId && view.account?.id && room.ownerId === view.account.id);
  return <>
    <ul className="topic-premise-meta" aria-label={t('conversationDetail')}>
      {room.ownerName && <li className="topic-owner-item">
        <Avatar name={room.ownerName} src={room.ownerAvatar} size="xsm" />
        <span>{isOwner ? t('startedByYou') : t('startedBy').replace('{name}', room.ownerName)}</span>
      </li>}
      {room.visibility && <li className="topic-meta-chip">
        <VisibilityIcon value={room.visibility} />
        <span>{t(room.visibility)}</span>
      </li>}
      {typeKey && <li>{t(typeKey)}</li>}
      {stateKey && <li className="topic-state-chip" data-state={room.topicState}>
        <span className="topic-status-dot" aria-hidden="true" />
        <span>{t(stateKey)}</span>
      </li>}
      {room.participantCount !== undefined && <li className="topic-meta-chip">
        <UsersIcon aria-hidden="true" />
        <span className="tabular">{t('participantsCount').replace('{count}', room.participantCount.toLocaleString(locale))}</span>
      </li>}
      {room.messageCount !== undefined && <li className="topic-meta-chip">
        <ChatBubbleLeftEllipsisIcon aria-hidden="true" />
        <span className="tabular">{t('messagesCount').replace('{count}', room.messageCount.toLocaleString(locale))}</span>
      </li>}
      {room.githubLinked && <li className="topic-meta-chip topic-github-badge">
        <CodeBracketIcon aria-hidden="true" />
        <span>{t(room.githubWrites ? 'githubWrites' : 'githubLinked')}</span>
      </li>}
    </ul>
    {room.description && <section className="topic-premise-body" data-collapsed={longPremise && !expanded || undefined}>
      <section className="topic-premise-prose">
        <MessageBody text={room.description} />
      </section>
      {longPremise && <button type="button" className="topic-premise-toggle" aria-expanded={expanded}
        onClick={() => setExpanded(open => !open)}>
        {expanded ? <ChevronUpIcon aria-hidden="true" /> : <ChevronDownIcon aria-hidden="true" />}
        <span>{t(expanded ? 'collapsePremise' : 'expandPremise')}</span>
      </button>}
    </section>}
  </>;
}
