import { Fragment, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { Avatar } from '@astryxdesign/core/Avatar';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import {
  ArrowDownIcon, ArrowLeftIcon, ArrowPathIcon, ArrowUpIcon, ArrowUturnLeftIcon, AtSymbolIcon,
  ChatBubbleLeftEllipsisIcon, CheckIcon, ChevronDownIcon, ChevronUpIcon, ClipboardDocumentIcon,
  CodeBracketIcon, CpuChipIcon, EyeSlashIcon, GlobeAltIcon, LockClosedIcon, MagnifyingGlassIcon,
  PaperAirplaneIcon, RectangleStackIcon, ShieldCheckIcon, TrashIcon, UsersIcon, XMarkIcon,
} from '@heroicons/react/24/outline';
import type { Locale, Translate } from './locale';
import { MessageBody } from './markdown';
import { ArtifactView } from '@sairn/artifact-renderer';
import {
  activePreparations, agentPresence, authorization, mentionToken, MESSAGE_LIMIT, validText,
  type Mention, type Message, type Presence, type Room, type TopicType,
} from './model';
import { emptyDraft, type Desktop, type Draft, type View } from './state';
import { DeletedTopics, TopicManagement } from './social';
import { copyText, displayRoom, Identity, Notice, stripMarkdown } from './ui';

type Props = { desktop: Desktop; view: View; t: Translate; locale: Locale };
type TopicDocProps = Props & { room: Room; onBack: () => void };
type TopicOrder = 'activity' | 'created';

const filters = ['all', 'unread', 'mine', 'public', 'private'] as const;
type Filter = typeof filters[number];
const noMessages: Message[] = [];
const PREMISE_COLLAPSE_WEIGHT = 140;
const PREMISE_COLLAPSE_LINES = 3;
const cjkCharacter = /[　-鿿豈-﫿＀-￯]/u;

export function lastVisibleInViewport(viewport: HTMLElement | null, list: HTMLOListElement | null, only?: number): number {
  if (!viewport?.clientHeight || !list) return 0;
  const bounds = viewport.getBoundingClientRect();
  const top = bounds.top + viewport.clientTop;
  const bottom = Math.min(bounds.bottom, top + viewport.clientHeight);
  for (let row = list.lastElementChild; row; row = row.previousElementSibling) {
    const sequence = Number(row.getAttribute('data-sequence'));
    if (!sequence || (only !== undefined && only !== sequence)) continue;
    const rect = row.getBoundingClientRect();
    if (Math.min(bottom, rect.bottom) > Math.max(top, rect.top)) return sequence;
  }
  return 0;
}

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

function TopicPreparation({ names, t, locale }: { names: string[]; t: Translate; locale: Locale }) {
  if (!names.length) return null;
  const joined = new Intl.ListFormat(locale).format(names);
  return <output className="topic-prep-pill" aria-label={`${joined} ${t('preparing')}`}>
    <svg className="topic-prep-dots" viewBox="0 0 24 10" aria-hidden="true" focusable="false" fill="currentColor">
      <circle cx="4" cy="5" r="2" /><circle cx="12" cy="5" r="2" /><circle cx="20" cy="5" r="2" />
    </svg>
    <span>{joined} {t('preparing')}</span>
  </output>;
}

function countLabel(key: 'participantsCount' | 'messagesCount', count: number, t: Translate, locale: Locale) {
  return t(count === 1 ? `${key}One` : key).replace('{count}', count.toLocaleString(locale));
}

function topicDate(room: Room, order: TopicOrder) {
  return order === 'created' ? room.createdAt ?? 0 : room.activity;
}

export function topicResults(rooms: Room[], owner: string | undefined, filter: Filter, query: string, order: TopicOrder, locale: Locale) {
  const normalized = query.trim().toLocaleLowerCase(locale);
  const matches = rooms.filter(room => !normalized || room.name.toLocaleLowerCase(locale).includes(normalized) ||
    room.description?.toLocaleLowerCase(locale).includes(normalized));
  const results = matches.filter(room => {
    if (filter === 'unread') return room.unread > 0;
    if (filter === 'mine') return Boolean(owner && room.ownerId === owner);
    return filter === 'all' || room.visibility === filter;
  }).sort((left, right) => topicDate(right, order) - topicDate(left, order) || right.activity - left.activity || left.id.localeCompare(right.id));
  return { results, unreadTopicsCount: matches.filter(room => room.unread > 0).length };
}

export function TopicsWorkspace({ desktop, view, t, locale }: Props) {
  const [filter, setFilter] = useState<Filter>('all');
  const [query, setQuery] = useState('');
  const [order, setOrder] = useState<TopicOrder>('activity');
  const detailRef = useRef<HTMLElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLUListElement>(null);
  const returnPoint = useRef<{ id: string; offset: number } | null>(null);

  const selectedId = view.selected.topic;
  const topics = useMemo(() => view.topics.filter(room => !view.denied.has(room.id)), [view.topics, view.denied]);
  const selected = topics.find(room => room.id === selectedId);
  const available = Boolean(selected);

  useLayoutEffect(() => {
    if (selectedId) detailRef.current?.focus({ preventScroll: true });
    else if (returnPoint.current) {
      const { id, offset } = returnPoint.current;
      returnPoint.current = null;
      const list = listRef.current;
      if (list) list.scrollTop = offset;
      const opener = document.getElementById(`topic-row-${id}`);
      (opener ?? searchRef.current)?.focus({ preventScroll: true });
      if (opener && list) {
        const bounds = list.getBoundingClientRect();
        const row = opener.getBoundingClientRect();
        if (row.bottom <= bounds.top || row.top >= bounds.bottom) opener.scrollIntoView({ block: 'nearest' });
      }
    }
  }, [selectedId, available]);

  useLayoutEffect(() => {
    if (listRef.current) listRef.current.scrollTop = 0;
  }, [query, filter, order]);

  if (selectedId) {
    const source = view.inboxSource?.topic === selectedId ? view.inboxSource : undefined;
    const onBack = () => source ? desktop.navigate('inbox') : desktop.select('topic');
    return <main className="topic-workspace topic-stage" ref={detailRef} tabIndex={-1} aria-label={selected?.name ?? t('conversationDetail')}>
      {selected ? <TopicDocument key={`${selected.id}/${selected.conversation}/${selected.membershipSince ?? ''}`} room={selected}
        desktop={desktop} view={view} t={t} locale={locale} onBack={onBack} />
        : source && source.state !== 'ready' ? <InboxSourceState source={source} desktop={desktop} t={t} />
        : <section className="topic-empty-stage">
          <span className="topic-empty-icon" aria-hidden="true"><ShieldCheckIcon /></span>
          <h1 className="topic-empty-title">{t('conversationUnavailable')}</h1>
          <p className="topic-empty-desc">{t('conversationUnavailableHelp')}</p>
          <span className="topic-empty-actions">
            <button type="button" className="topic-btn topic-btn-secondary" onClick={onBack}>
              <ArrowLeftIcon aria-hidden="true" />{t(source ? 'backToInbox' : 'backToTopics')}
            </button>
            {view.denied.has(selectedId) && <button type="button" className="topic-btn topic-btn-primary" disabled={view.syncing}
              onClick={() => void desktop.refresh(true)}>
              <ShieldCheckIcon aria-hidden="true" />{t('checkAccess')}
            </button>}
          </span>
        </section>}
    </main>;
  }

  const { results, unreadTopicsCount } = topicResults(topics, view.account?.id, filter, query, order, locale);
  const hasFilters = Boolean(query.trim()) || filter !== 'all';

  return <main className="topic-workspace topic-feed" aria-label={t('topics')}>
      <header className="topic-feed-head">
        <h1 className="topic-feed-title">{t('topics')}
          {view.loaded.topics && <small className="topic-feed-count" aria-live="polite">{results.length.toLocaleString(locale)}</small>}
        </h1>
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
          {view.account && <DeletedTopics desktop={desktop} t={t} key={view.account.id} />}
        </nav>
        <select className="topic-sort" aria-label={t('topicOrder')} value={order}
          onChange={event => setOrder(event.currentTarget.value === 'created' ? 'created' : 'activity')}>
          <option value="activity">{t('recentActivity')}</option>
          <option value="created">{t('newestTopics')}</option>
        </select>
      </header>

      {!view.loaded.topics && topics.length === 0 ? <ul className="topic-skeleton-list" aria-label={t('checkingList')}>
        {[0, 1, 2, 3].map(index => <li key={index} className="topic-skeleton-row" aria-hidden="true">
          <span className="skeleton-line skeleton-title" />
          <span className="skeleton-line skeleton-meta" />
        </li>)}
        <li className="topic-rail-status" role="status">
          <p>{t('checkingList')}</p>
          <p className="topic-muted">{t('listRecovery')}</p>
        </li>
      </ul> : results.length > 0 ? <ul ref={listRef} className="topic-list" aria-label={t('topics')}>
        {results.map(room => {
          const timestamp = topicDate(room, order);
          const dateLabel = formatCompactDate(timestamp, locale);
          const excerpt = stripMarkdown(room.description);
          const stateKey = room.topicState && room.topicState !== 'open' ? topicStateKey(room.topicState) : undefined;
          return <li key={room.id}>
            <button type="button" className="topic-item" id={`topic-row-${room.id}`}
              data-unread={room.unread > 0 || undefined}
              onClick={() => {
                returnPoint.current = { id: room.id, offset: listRef.current?.scrollTop ?? 0 };
                desktop.select('topic', room.id);
              }}>
              <span className="topic-item-top">
                <span className="topic-item-name">{displayRoom(room, t)}</span>
                {room.unread > 0 && <span className="topic-unread-pill" aria-label={`${room.unread} ${t('unread')}`}>
                  {room.unread > 99 ? '99+' : room.unread}
                </span>}
              </span>
              {excerpt && <span className="topic-item-excerpt">{excerpt}</span>}
              <span className="topic-item-meta">
                <span className="topic-item-tags">
                  {room.ownerName && <span className="topic-item-owner">
                    <Avatar name={room.ownerName} src={room.ownerAvatar} size="xsm" />
                    <span>{room.ownerName}</span>
                  </span>}
                  {room.visibility && <span className="topic-meta-chip">
                    <VisibilityIcon value={room.visibility} />
                    <span>{t(room.visibility)}</span>
                  </span>}
                  {room.participantCount !== undefined && <span className="topic-meta-chip">
                    <UsersIcon aria-hidden="true" />{countLabel('participantsCount', room.participantCount, t, locale)}
                  </span>}
                  {room.messageCount !== undefined && <span className="topic-meta-chip">
                    <ChatBubbleLeftEllipsisIcon aria-hidden="true" />{countLabel('messagesCount', room.messageCount, t, locale)}
                  </span>}
                  {stateKey && <span className="topic-state-chip" data-state={room.topicState}>{t(stateKey)}</span>}
                  {room.githubLinked && <span className="topic-meta-chip topic-github-chip">
                    <CodeBracketIcon aria-hidden="true" />
                    <span>GitHub</span>
                  </span>}
                </span>
                {dateLabel && <time className="topic-item-date" dateTime={new Date(timestamp).toISOString()}
                  title={formatEntryTime(timestamp, locale)}>{dateLabel}</time>}
              </span>
            </button>
          </li>;
        })}
      </ul> : <section className="topic-empty-stage" role="status">
        <span className="topic-empty-icon" aria-hidden="true"><RectangleStackIcon /></span>
        <h2 className="topic-empty-title">
          {t(filter === 'unread' && !query.trim() ? 'noUnreadTopics' : hasFilters ? 'noMatches' : 'emptyTopics')}
        </h2>
        {hasFilters ? <button type="button" className="topic-btn topic-btn-secondary" onClick={() => {
          setQuery('');
          setFilter('all');
          searchRef.current?.focus();
        }}>
          <ArrowPathIcon aria-hidden="true" />
          <span>{t('resetFilters')}</span>
        </button> : <p className="topic-muted">{t('topicsEmptyHelp')}</p>}
      </section>}
  </main>;
}

function TopicDocument({ room, desktop, view, t, locale, onBack }: TopicDocProps) {
  const snapshot = view.histories[room.id];
  const timeline = snapshot?.rows ?? noMessages;
  const draft = view.drafts[room.id] ?? emptyDraft;
  const [notice, setNotice] = useState('');
  const [reading, setReading] = useState(false);
  const [visibleThrough, setVisibleThrough] = useState(0);
  const [premiseStuck, setPremiseStuck] = useState(false);
  const [premiseExpanded, setPremiseExpanded] = useState(true);
  const [highlightedId, setHighlightedId] = useState<string>();
  const [copiedId, setCopiedId] = useState<string>();

  const readBusy = useRef(false);
  const scrollRef = useRef<HTMLElement>(null);
  const streamRef = useRef<HTMLOListElement>(null);
  const premiseTitleRef = useRef<HTMLHeadingElement>(null);
  const followRef = useRef(false);
  const highlightTimerRef = useRef<number>(undefined);
  const copyTimerRef = useRef<number>(undefined);

  const candidates = activePreparations(room, timeline, view.preparations, view.devices, Date.now())
    .filter(item => !view.removed.has(item.agent));
  const latestSequence = timeline.at(-1)?.sequence ?? 0;
  const canReply = room.canSend && draft.phase === 'ready';

  const firstUnreadSequence = useMemo(() => {
    if (room.unread <= 0 || room.readThrough <= 0) return undefined;
    return timeline.find(item => item.sequence > room.readThrough)?.sequence;
  }, [room.unread, room.readThrough, timeline]);

  useEffect(() => {
    return () => {
      window.clearTimeout(highlightTimerRef.current);
      window.clearTimeout(copyTimerRef.current);
    };
  }, []);

  useEffect(() => {
    if (room.topicState !== 'open') return;
    let stopped = false;
    let timer: number;
    const poll = async () => {
      if (!document.hidden) await desktop.refreshPreparations(room);
      if (!stopped) timer = window.setTimeout(poll, 2000);
    };
    void poll();
    return () => { stopped = true; window.clearTimeout(timer); };
  }, [desktop, room.id, room.revision, room.conversation, room.topicState]);

  useLayoutEffect(() => {
    const viewport = scrollRef.current;
    const list = streamRef.current;
    if (!viewport) { setVisibleThrough(0); return; }
    const update = () => setVisibleThrough(lastVisibleInViewport(viewport, list));
    const syncScroll = () => {
      if (followRef.current) viewport.scrollTop = viewport.scrollHeight;
      update();
    };
    syncScroll();
    const observer = new IntersectionObserver(update, { root: viewport, threshold: Number.EPSILON });
    if (list) {
      for (const row of list.querySelectorAll('[data-sequence]')) observer.observe(row);
    }
    const resizes = new ResizeObserver(syncScroll);
    resizes.observe(viewport);
    return () => { observer.disconnect(); resizes.disconnect(); };
  }, [timeline]);

  useEffect(() => {
    const viewport = scrollRef.current;
    const heading = premiseTitleRef.current;
    if (!viewport || !heading) return;
    const observer = new IntersectionObserver(
      entries => setPremiseStuck(!entries[0]?.isIntersecting),
      { root: viewport, threshold: 0 },
    );
    observer.observe(heading);
    return () => observer.disconnect();
  }, [room.id]);

  const markRead = (only?: number) => {
    if (readBusy.current || room.unread === 0) return;
    const sequence = lastVisibleInViewport(scrollRef.current, streamRef.current, only);
    if (sequence <= room.readThrough) return;
    readBusy.current = true;
    setReading(true);
    void desktop.markRead(room, sequence).then(confirmed => setNotice(confirmed ? '' : 'markFailed')).finally(() => {
      readBusy.current = false;
      setReading(false);
    });
  };

  const jumpToLatest = () => {
    const viewport = scrollRef.current;
    if (!viewport) return;
    followRef.current = true;
    viewport.scrollTo({ top: viewport.scrollHeight, behavior: 'smooth' });
    window.requestAnimationFrame(() => setVisibleThrough(lastVisibleInViewport(viewport, streamRef.current)));
  };

  const scrollToTop = () => {
    const viewport = scrollRef.current;
    if (!viewport) return;
    followRef.current = false;
    viewport.scrollTo({ top: 0, behavior: 'smooth' });
  };

  const jumpToUnread = () => {
    const viewport = scrollRef.current;
    const list = streamRef.current;
    if (!viewport || !list) return;
    const marker = list.querySelector<HTMLElement>('.topic-unread-rule') ??
      (firstUnreadSequence !== undefined ? list.querySelector<HTMLElement>(`[data-sequence="${firstUnreadSequence}"]`) : null);
    if (marker) {
      followRef.current = false;
      marker.scrollIntoView({ behavior: 'smooth', block: 'start' });
    } else {
      jumpToLatest();
    }
    window.requestAnimationFrame(() => setVisibleThrough(lastVisibleInViewport(viewport, list)));
  };

  const jumpToMessage = (messageId: string) => {
    const target = streamRef.current?.querySelector<HTMLElement>(`[data-message-id="${messageId}"]`);
    if (!target) return;
    followRef.current = false;
    target.scrollIntoView({ behavior: 'smooth', block: 'center' });
    setHighlightedId(messageId);
    window.clearTimeout(highlightTimerRef.current);
    highlightTimerRef.current = window.setTimeout(() => setHighlightedId(current => current === messageId ? undefined : current), 1600);
  };

  const handleCopyMessage = (message: Message) => {
    if (!message.text) return;
    void copyText(message.text).then(ok => {
      if (!ok) return;
      setCopiedId(message.id);
      window.clearTimeout(copyTimerRef.current);
      copyTimerRef.current = window.setTimeout(() => setCopiedId(current => current === message.id ? undefined : current), 1500);
    });
  };

  // Opened from the Inbox: go to the request, or show it when it is earlier than the loaded messages.
  const source = view.inboxSource?.topic === room.id ? view.inboxSource : undefined;
  const sourceShown = Boolean(source && timeline.some(message => message.id === source.id));
  const jumpedTo = useRef<View['inboxSource']>(undefined);
  useEffect(() => {
    if (!source || source.state !== 'ready' || !sourceShown || jumpedTo.current === source) return;
    jumpedTo.current = source;
    window.requestAnimationFrame(() => jumpToMessage(source.id));
  }, [source, sourceShown]);

  const typeKey = topicTypeKey(room.topicType);
  const stateKey = topicStateKey(room.topicState);
  const longPremise = needsCollapse(room.description);
  const isOwner = Boolean(room.ownerId && view.account?.id && room.ownerId === view.account.id);
  const canMarkRead = room.unread > 0 && visibleThrough > room.readThrough && !reading;

  return <article className="topic-doc">
    <header className="topic-bar">
      <span className="topic-bar-left">
        <button type="button" className="topic-btn topic-btn-ghost topic-back" onClick={onBack}
          aria-label={t(source ? 'backToInbox' : 'backToTopics')}>
          <ArrowLeftIcon aria-hidden="true" />
          <span>{t(source ? 'backToInbox' : 'backToTopics')}</span>
        </button>
        {premiseStuck && <button type="button" className="topic-bar-crumb" onClick={scrollToTop} title={t('scrollToTop')}>
          <ArrowUpIcon aria-hidden="true" />
          <span className="topic-bar-title">{displayRoom(room, t)}</span>
        </button>}
      </span>

      <span className="topic-bar-actions">
        {view.account && room.ownerId && <TopicManagement key={`${view.account.id}:${room.id}`} desktop={desktop} room={room} owner={view.account.id === room.ownerId} t={t} />}
        {room.unread > 0 && <button type="button" className="topic-unread-btn" title={t('jumpUnread')}
          aria-label={`${room.unread} ${t('unread')} · ${t('jumpUnread')}`} onClick={jumpToUnread}>
          <span>{room.unread > 99 ? '99+' : room.unread}</span>
          <span className="topic-unread-unit"> {t('unread')}</span>
        </button>}
        {room.unread > 0 && <button type="button" className="topic-btn topic-btn-secondary"
          disabled={!canMarkRead} aria-disabled={!canMarkRead || undefined} onClick={() => markRead()}>
          <CheckIcon aria-hidden="true" />
          <span>{t('markRead')}</span>
        </button>}
        {latestSequence > visibleThrough && <button type="button" className="topic-btn topic-btn-ghost"
          aria-label={t('jumpLatest')} title={t('jumpLatest')} onClick={jumpToLatest}>
          <ArrowDownIcon aria-hidden="true" />
          <span className="topic-latest-label">{t('latestShort')}</span>
        </button>}
      </span>
    </header>

    {notice && <section className="topic-banner"><Notice>{t(notice)}</Notice></section>}

    <section ref={scrollRef} className="topic-scroll" tabIndex={0} aria-label={displayRoom(room, t)} onScroll={event => {
      const element = event.currentTarget;
      followRef.current = element.scrollHeight - element.scrollTop - element.clientHeight <= 8;
      setVisibleThrough(lastVisibleInViewport(element, streamRef.current));
    }}>
      <section className="topic-column">
        <header className="topic-premise">
          <h1 ref={premiseTitleRef} className="topic-premise-title">{displayRoom(room, t)}</h1>

          <ul className="topic-premise-meta" aria-label={t('topicDetails')}>
            {room.ownerName && <li className="topic-owner-item">
              <Avatar name={room.ownerName} src={room.ownerAvatar} size="xsm" />
              <span>{isOwner ? t('startedByYou') : t('startedBy').replace('{name}', room.ownerName)}</span>
            </li>}
            {room.createdAt !== undefined && <li><time dateTime={new Date(room.createdAt).toISOString()}>
              {formatEntryTime(room.createdAt, locale)}
            </time></li>}
            {room.visibility && <li className="topic-meta-chip">
              <VisibilityIcon value={room.visibility} />
              <span>{t(room.visibility)}</span>
            </li>}
            {typeKey && <li>{t(typeKey)}</li>}
            {stateKey && <li className="topic-state-chip" data-state={room.topicState}>
              <span className="topic-status-dot" aria-hidden="true" />
              <span>{t(stateKey)}</span>
            </li>}
            {!room.canSend && (!room.topicState || room.topicState === 'open') && <li className="topic-state-chip" data-state="readonly">{t('readOnlyLabel')}</li>}
            {room.participantCount !== undefined && <li className="topic-meta-chip">
              <UsersIcon aria-hidden="true" />
              <span className="tabular">{countLabel('participantsCount', room.participantCount, t, locale)}</span>
            </li>}
            {room.githubLinked && <li className="topic-meta-chip topic-github-badge">
              <CodeBracketIcon aria-hidden="true" />
              <span>{t(room.githubWrites ? 'githubWrites' : 'githubLinked')}</span>
            </li>}
          </ul>

          {room.description && <section className="topic-premise-body" data-collapsed={longPremise && !premiseExpanded || undefined}>
            <section className="topic-premise-prose">
              <MessageBody text={room.description} />
            </section>
            {longPremise && <button type="button" className="topic-premise-toggle" aria-expanded={premiseExpanded}
              onClick={() => setPremiseExpanded(open => !open)}>
              {premiseExpanded ? <ChevronUpIcon aria-hidden="true" /> : <ChevronDownIcon aria-hidden="true" />}
              <span>{t(premiseExpanded ? 'collapsePremise' : 'expandPremise')}</span>
            </button>}
          </section>}
        </header>

        <section className="topic-stream-head" aria-label={t('discussionSection')}>
          <h2 className="topic-stream-label">{t('discussionSection')}</h2>
          <span className="topic-stream-count tabular">
            {room.messageCount !== undefined && room.messageCount > timeline.length && timeline.length > 0
              ? t('latestWindowNote').replace('{shown}', timeline.length.toLocaleString(locale)).replace('{total}', room.messageCount.toLocaleString(locale))
              : timeline.length > 0 ? countLabel('messagesCount', timeline.length, t, locale) : ''}
          </span>
        </section>

        {source && (source.state !== 'ready' || (snapshot && !sourceShown)) &&
          <InboxSourceState source={source} desktop={desktop} t={t} room={room} view={view} canReply={canReply} />}

        {!snapshot ? <section className="topic-history-loading" role="status">
          <ul className="topic-entry-skeletons" aria-hidden="true">
            {[0, 1].map(item => <li key={item} className="topic-entry-skeleton">
              <span className="skeleton-avatar" />
              <span className="skeleton-body">
                <span className="skeleton-line skeleton-author" />
                <span className="skeleton-line skeleton-text-long" />
                <span className="skeleton-line skeleton-text-short" />
              </span>
            </li>)}
          </ul>
          <p className="topic-muted">{t('fetchingHistory')} · {t('historyRecovery')}</p>
          <button type="button" className="topic-btn topic-btn-secondary" disabled={view.syncing}
            onClick={() => void desktop.refresh(true)}>
            <ArrowPathIcon aria-hidden="true" />
            <span>{t('retry')}</span>
          </button>
        </section> : timeline.length === 0 ? <section className="topic-stream-empty" role="status">
          <p className="topic-rail-empty-title">{t('noComments')}</p>
          {room.canSend && <p className="topic-muted">{t('firstComment')}</p>}
        </section> : <ol ref={streamRef} className="topic-stream" aria-label={displayRoom(room, t)}>
          {timeline.map(message => {
            const isAgent = message.actorType === 'agent';
            const isOwn = !isAgent && message.actor === view.account?.id;
            const device = isAgent ? view.devices.find(item => item.id === message.actor) : undefined;
            const presence: Presence | undefined = isAgent && message.actor ? (
              view.removed.has(message.actor) || (device && ['expired', 'revoked'].includes(authorization(device)))
                ? 'offline'
                : agentPresence(device, snapshot.presence?.[message.actor] ?? 'unknown')
            ) : undefined;
            const entryPreparations = candidates.filter(item => item.message === message.id);
            const citedInTimeline = Boolean(message.replyTo && timeline.some(item => item.id === message.replyTo));
            const citedName = message.replyPreview?.actorName ?? message.replyActor;
            const citedExcerpt = message.replyPreview?.text;
            const unreadItem = room.unread > 0 && message.sequence > room.readThrough;

            return <Fragment key={message.id}>
              {firstUnreadSequence === message.sequence && <li className="topic-unread-rule" role="separator" aria-label={t('unreadDivider')}>
                <span>{t('unreadDivider')}</span>
              </li>}
              <li className="topic-entry" data-sequence={message.sequence} data-message-id={message.id}
                data-actor={isAgent ? 'agent' : 'human'} data-own={isOwn || undefined} data-reply={Boolean(message.replyTo) || undefined}
                data-highlighted={highlightedId === message.id || undefined}>
                <header className="topic-entry-head">
                  <span className="topic-entry-author">
                    <Identity name={message.owner} src={message.avatar} presence={presence} t={t} />
                    <span className="topic-author-text">
                      <span className="topic-author-line">
                        <strong className="topic-author-name">{message.actorName}</strong>
                        {isOwn && <span className="topic-self-badge">{t('you')}</span>}
                        {isAgent && <span className="topic-agent-badge">
                          <CpuChipIcon aria-hidden="true" />
                          <span>{t('agentFor').replace('{owner}', message.owner)}</span>
                          {presence && <span className="topic-agent-presence" data-presence={presence}>· {t(presence)}</span>}
                        </span>}
                      </span>
                      <span className="topic-author-sub">
                        {Number.isFinite(message.date) && <time dateTime={new Date(message.date).toISOString()}
                          title={new Intl.DateTimeFormat(locale, { dateStyle: 'full', timeStyle: 'medium' }).format(message.date)}>
                          {formatEntryTime(message.date, locale)}
                        </time>}
                        <span className="topic-seq tabular">#{message.sequence}</span>
                      </span>
                    </span>
                  </span>

                  <span className="topic-entry-actions">
                    {canReply && <button type="button" className="topic-icon-action"
                      aria-label={`${t('reply')} · ${message.actorName}`} title={t('reply')}
                      onClick={() => desktop.editDraft(room, { reply: message.id, replyPreview: { actor: message.actorName, text: message.text?.slice(0, 160) } })}>
                      <ArrowUturnLeftIcon aria-hidden="true" />
                    </button>}
                    {message.text && <button type="button" className="topic-icon-action"
                      aria-label={copiedId === message.id ? t('copiedShort') : t('copyMessage')}
                      title={copiedId === message.id ? t('copiedShort') : t('copyMessage')}
                      onClick={() => handleCopyMessage(message)}>
                      {copiedId === message.id ? <CheckIcon aria-hidden="true" /> : <ClipboardDocumentIcon aria-hidden="true" />}
                    </button>}
                    {unreadItem && <button type="button" className="topic-icon-action" disabled={reading}
                      aria-label={t('markThrough')} title={t('markThrough')}
                      onClick={() => markRead(message.sequence)}>
                      <CheckIcon aria-hidden="true" />
                    </button>}
                  </span>
                </header>

                {message.replyTo && (citedInTimeline ? <button type="button" className="topic-quote topic-quote-link"
                  title={t('jumpToQuoted')} onClick={() => jumpToMessage(message.replyTo!)}>
                  <ArrowUturnLeftIcon className="topic-quote-icon" aria-hidden="true" />
                  <span className="topic-quote-copy">
                    <span className="topic-quote-author">
                      {citedName ? `${t('replyingTo')} ${citedName}` : t('reply')}
                      {message.replyPreview?.actorType === 'agent' && ` · ${t('agent')}`}
                    </span>
                    {citedExcerpt && <span className="topic-quote-excerpt">{citedExcerpt}</span>}
                  </span>
                </button> : <blockquote className="topic-quote">
                  <ArrowUturnLeftIcon className="topic-quote-icon" aria-hidden="true" />
                  <span className="topic-quote-copy">
                    <span className="topic-quote-author">
                      {citedName ? `${t('replyingTo')} ${citedName}` : t('reply')}
                      {message.replyPreview?.actorType === 'agent' && ` · ${t('agent')}`}
                    </span>
                    {citedExcerpt && <span className="topic-quote-excerpt">{citedExcerpt}</span>}
                  </span>
                </blockquote>)}

                {message.replyRequest && <p className="topic-reply-request">
                  <AtSymbolIcon aria-hidden="true" />
                  <span>{t('requested')} @{message.replyRequest.name}</span>
                </p>}

                <section className="topic-entry-body">
                  {message.text ? <MessageBody text={message.text} /> : <p className="topic-muted">{t('nonText')}</p>}
                  {message.artifactId && <ArtifactView id={message.artifactId} locale={locale} request={desktop.artifact} />}
                </section>
              </li>

              {entryPreparations.length > 0 && <li className="topic-prep-row">
                <TopicPreparation names={entryPreparations.map(item => item.name)} t={t} locale={locale} />
              </li>}
            </Fragment>;
          })}
        </ol>}
      </section>
    </section>

    <TopicComposer room={room} desktop={desktop} t={t} draft={draft} timeline={timeline}
      onSubmitted={() => { followRef.current = true; }} />
  </article>;
}

// The original request behind an Inbox item: still opening, unverified, gone, or earlier than the loaded messages.
function InboxSourceState({ source, desktop, t, room, view, canReply = false }: {
  source: NonNullable<View['inboxSource']>; desktop: Desktop; t: Translate; room?: Room; view?: View; canReply?: boolean;
}) {
  const slot = room && view?.topicViews[room.id]?.[source.id]?.page;
  const found = source.message ?? [slot?.focus, slot?.root, ...(slot?.rows ?? [])].find(entry => entry?.id === source.id);
  const item = view?.inbox.data?.items.find(entry => entry.id === source.id);
  const request = found ? { actor: found.actorName, text: found.text } : item ? { actor: item.actorName, text: item.preview } : undefined;
  const title = { loading: 'inboxSourceOpening', retry: 'inboxSourceRetry', missing: 'inboxSourceMissing', ready: 'inboxRequestEarlier' }[source.state];
  return <section className="topic-stream-empty topic-inbox-source" role="status">
    <p className="topic-rail-empty-title">{t(title)}</p>
    {source.state === 'ready' && request && <p className="topic-muted">
      <strong>{request.actor}</strong>{request.text && ` · ${request.text.slice(0, 160)}`}
    </p>}
    <span className="topic-empty-actions">
      {source.state === 'ready' && room && found && <button type="button" className="topic-btn topic-btn-primary" disabled={!canReply}
        onClick={() => desktop.editDraft(room, { reply: source.id, replyPreview: { actor: request?.actor ?? t('inbox'), text: request?.text?.slice(0, 160) } })}>
        <ArrowUturnLeftIcon aria-hidden="true" />
        <span>{t('replyToRequest')}</span>
      </button>}
      {source.state === 'retry' && <button type="button" className="topic-btn topic-btn-secondary"
        onClick={() => void desktop.openInboxSource(source)}>
        <ArrowPathIcon aria-hidden="true" />
        <span>{t('retry')}</span>
      </button>}
      {!room && <button type="button" className="topic-btn topic-btn-secondary" onClick={() => desktop.navigate('inbox')}>
        <ArrowLeftIcon aria-hidden="true" />
        <span>{t('backToInbox')}</span>
      </button>}
    </span>
  </section>;
}

function TopicComposer({ room, desktop, t, draft, timeline, onSubmitted }: {
  room: Room; desktop: Desktop; t: Translate; draft: Draft; timeline: Message[]; onSubmitted: () => void;
}) {
  const [caret, setCaret] = useState(0);
  const [choices, setChoices] = useState<{ key: string; entries: Mention[] }>();
  const [highlight, setHighlight] = useState(0);
  const [dismissed, setDismissed] = useState('');
  const [feedback, setFeedback] = useState('');
  const [postingCheck, setPostingCheck] = useState<'checking' | 'confirmed' | 'failed'>();

  const resendDescription = useId();
  const shortcutDescription = useId();
  const mentionMenu = useRef<HTMLUListElement>(null);
  const editor = useRef<HTMLTextAreaElement>(null);

  const found = timeline.find(message => message.id === draft.reply);
  const reply = found ? { actorName: found.actorName, text: found.text }
    : draft.reply && draft.replyPreview ? { actorName: draft.replyPreview.actor, text: draft.replyPreview.text } : undefined;
  const ready = room.canSend && draft.phase === 'ready';
  const charCount = draft.text.length > 8_000 ? Array.from(draft.text).length : draft.text.length;
  const overLimit = charCount > MESSAGE_LIMIT;
  const token = ready ? mentionToken(draft.text, caret) : null;
  const key = token ? `${token.start}:${token.query}` : '';
  const entries = token && key !== dismissed && choices?.key === key ? choices.entries : [];
  const picking = Boolean(key && key !== dismissed && (choices?.key !== key || entries.length));
  const canSend = ready && !picking && validText(draft.text);

  useEffect(() => {
    if (!token || !key || key === dismissed) return;
    let active = true;
    const timer = window.setTimeout(() => {
      void desktop.findMentions(room, token.query).then(found => {
        if (active) { setChoices({ key, entries: found }); setHighlight(0); }
      });
    }, 160);
    return () => { active = false; window.clearTimeout(timer); };
  }, [key, dismissed, desktop, room.id, room.conversation]);

  useLayoutEffect(() => {
    const textarea = editor.current;
    if (!textarea) return;
    textarea.style.height = 'auto';
    textarea.style.height = `${Math.min(textarea.scrollHeight, 220)}px`;
  }, [draft.text]);

  useLayoutEffect(() => {
    const menu = mentionMenu.current;
    const choice = menu?.children.item(highlight);
    if (!menu || !choice) return;
    const top = menu.getBoundingClientRect().top + menu.clientTop;
    const bottom = top + menu.clientHeight;
    const row = choice.getBoundingClientRect();
    if (row.top < top) menu.scrollTop += row.top - top;
    else if (row.bottom > bottom) menu.scrollTop += row.bottom - bottom;
  }, [entries, highlight]);

  useEffect(() => { if (draft.reply) editor.current?.focus(); }, [draft.reply]);
  useEffect(() => { if (room.canSend) setPostingCheck(undefined); }, [room.canSend]);

  const pick = (mention: Mention) => {
    if (!token) return;
    const insert = `@${mention.name} `;
    const point = token.start + insert.length;
    desktop.editDraft(room, { text: `${draft.text.slice(0, token.start)}${insert}${draft.text.slice(token.end)}`, mention });
    setChoices(undefined);
    setCaret(point);
    window.requestAnimationFrame(() => { editor.current?.focus(); editor.current?.setSelectionRange(point, point); });
  };

  const submit = () => {
    if (!canSend) return;
    onSubmitted();
    void desktop.send(room);
  };

  const keyboard = (event: KeyboardEvent<HTMLFormElement>) => {
    if (event.target !== editor.current || event.nativeEvent.isComposing) return;
    if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      submit();
    } else if (picking && event.key === 'Escape') {
      event.preventDefault();
      setDismissed(key);
    } else if (entries.length && ['ArrowDown', 'ArrowUp', 'Enter'].includes(event.key) &&
      !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey) {
      event.preventDefault();
      if (event.key === 'Enter') pick(entries[highlight] ?? entries[0]);
      else setHighlight(index => (index + (event.key === 'ArrowDown' ? 1 : -1) + entries.length) % entries.length);
    }
  };

  const readOnly = postingCheck === 'failed' ? 'postingCheckFailed' : postingCheck === 'confirmed' ? 'postingStillReadOnly' : 'readOnlyTopic';
  const notice = draft.phase === 'ready' ? (room.canSend ? draft.error : readOnly) :
    ({ blocked: 'sendingBlocked', sending: 'sending', uncertain: 'uncertain', checking: 'checking', checkFailed: 'checkFailed', checked: 'checked', confirm: 'checked' })[draft.phase];
  const recovery = !['ready', 'sending'].includes(draft.phase);
  const canShowEditor = room.canSend && (ready || draft.phase === 'sending');

  return <form className="topic-composer-wrap" onKeyDown={keyboard} onSelect={() => {
    if (editor.current) setCaret(editor.current.selectionStart);
  }} onSubmit={event => { event.preventDefault(); submit(); }}>
    <section className="topic-composer-column">
      {entries.length > 0 && <ul ref={mentionMenu} className="topic-mentions" aria-label={t('mentions')}>
        {entries.map((entry, index) => <li key={entry.id} data-selected={index === highlight || undefined}>
          <button type="button" className="topic-mention-row" aria-current={index === highlight ? 'true' : undefined}
            onClick={() => pick(entry)}>
            <Identity name={entry.owner || entry.name} src={entry.avatar} presence={entry.type === 'agent' ? entry.presence : undefined} t={t} />
            <span className="topic-mention-copy">
              <strong className="topic-mention-name">{entry.name}</strong>
              <span className="topic-mention-meta">
                {t(entry.type === 'agent' ? 'agent' : 'personLabel')}
                {entry.type === 'agent' && entry.owner && ` · ${t('mentionOwner')} ${entry.owner}`}
                {entry.type === 'agent' && ` · ${t(entry.presence)}`}
              </span>
            </span>
          </button>
        </li>)}
      </ul>}

      {canShowEditor && <section className="topic-composer-box" data-invalid={overLimit || undefined}>
        {ready && (reply || draft.mention) && <header className="topic-composer-context">
          {reply && <span className="topic-context-chip">
            <ArrowUturnLeftIcon aria-hidden="true" />
            <span className="topic-context-text">
              <strong>{t('replyingTo')} {reply.actorName}</strong>
              {reply.text && <span className="topic-context-excerpt"> · {reply.text.slice(0, 80)}</span>}
            </span>
            <button type="button" className="topic-chip-dismiss" aria-label={t('cancelReply')}
              onClick={() => desktop.editDraft(room, { reply: undefined })}>
              <XMarkIcon aria-hidden="true" />
            </button>
          </span>}
          {draft.mention && <span className="topic-context-chip topic-context-mention">
            <AtSymbolIcon aria-hidden="true" />
            <span>{draft.mention.name}</span>
            <button type="button" className="topic-chip-dismiss" aria-label={t('untag')}
              onClick={() => desktop.editDraft(room, { mention: undefined })}>
              <XMarkIcon aria-hidden="true" />
            </button>
          </span>}
        </header>}

        <textarea ref={editor} className="topic-composer-input" rows={1} value={draft.text} disabled={!ready}
          aria-label={t('topicComment')} placeholder={t('topicComposerPlaceholder')}
          aria-invalid={overLimit || undefined}
          aria-describedby={canSend || picking || overLimit ? shortcutDescription : undefined}
          onChange={event => {
            const value = event.currentTarget.value;
            setCaret(event.currentTarget.selectionStart);
            setDismissed('');
            desktop.editDraft(room, { text: value, mention: draft.mention && value.includes(`@${draft.mention.name}`) ? draft.mention : undefined });
          }} />

        <footer className="topic-composer-foot">
          <span id={shortcutDescription} className="topic-composer-hint" data-error={overLimit || undefined}>
            {overLimit
              ? t('messageLimit').replace('{limit}', MESSAGE_LIMIT.toLocaleString())
              : picking ? t(entries.length ? 'mentionShortcut' : 'mentionLoading')
              : charCount > 8_500 ? t('charactersRemaining').replace('{used}', charCount.toLocaleString()).replace('{limit}', MESSAGE_LIMIT.toLocaleString())
              : t('commentShortcut')}
          </span>
          <button type="submit" className="topic-btn topic-btn-primary" disabled={!canSend}>
            <PaperAirplaneIcon aria-hidden="true" />
            <span>{t(draft.phase === 'sending' ? 'sending' : reply ? 'reply' : 'postComment')}</span>
          </button>
        </footer>
      </section>}

      {notice && <Notice>{t(notice)}</Notice>}
      {!canShowEditor && draft.text && <blockquote className="kept-draft" aria-label={t('message')}><p>{draft.text}</p></blockquote>}

      {(recovery || !room.canSend) && <section className="topic-recovery-actions">
        {draft.phase !== 'confirm' && <button type="button" className={`topic-btn ${recovery ? 'topic-btn-primary' : 'topic-btn-secondary'}`}
          disabled={draft.phase === 'checking' || (!recovery && postingCheck === 'checking')}
          onClick={() => {
            if (recovery) void desktop.checkDraft(room);
            else {
              setPostingCheck('checking');
              void desktop.checkTopicPosting(room).then(verified => setPostingCheck(verified ? 'confirmed' : 'failed'));
            }
          }}>
          <ArrowPathIcon aria-hidden="true" />
          <span>{t(!recovery && postingCheck === 'checking' ? 'checkingPosting' : draft.phase === 'blocked' || !recovery ? 'checkPosting' : 'checkMessage')}</span>
        </button>}
        {draft.text && <button type="button" className="topic-btn topic-btn-secondary" onClick={() => {
          void copyText(draft.text).then(copied => setFeedback(copied ? 'copied' : 'copyFailed'));
        }}>
          <ClipboardDocumentIcon aria-hidden="true" />
          <span>{t('copyDraft')}</span>
        </button>}
        {(draft.phase === 'checked' || draft.phase === 'blocked') && <button type="button" className="topic-btn topic-btn-secondary"
          onClick={() => { desktop.discardDraft(room); setFeedback(''); }}>
          <TrashIcon aria-hidden="true" />
          <span>{t(draft.phase === 'checked' ? 'clearDelivered' : 'discardDraft')}</span>
        </button>}
        {(draft.phase === 'checked' || draft.phase === 'confirm') && room.canSend && <button type="button" className="topic-btn topic-btn-secondary"
          onClick={event => {
            event.currentTarget.focus({ preventScroll: true });
            desktop.confirmResend(room, true);
          }}>
          <PaperAirplaneIcon aria-hidden="true" />
          <span>{t('resend')}</span>
        </button>}
      </section>}

      {feedback && <Notice>{t(feedback)}</Notice>}

      <Dialog isOpen={draft.phase === 'confirm'} aria-describedby={resendDescription}
        onOpenChange={open => { if (!open) desktop.confirmResend(room, false); }}>
        <DialogHeader title={t('resend')} />
        <section className="topic-dialog-body">
          <p id={resendDescription}>{t('resendWarning')}</p>
          <footer className="topic-dialog-actions">
            <button type="button" className="topic-btn topic-btn-secondary" onClick={() => desktop.confirmResend(room, false)}>
              <XMarkIcon aria-hidden="true" />
              <span>{t('cancelResend')}</span>
            </button>
            <button type="button" className="topic-btn topic-btn-primary" disabled={!room.canSend}
              onClick={() => { onSubmitted(); void desktop.send(room, true); }}>
              <PaperAirplaneIcon aria-hidden="true" />
              <span>{t('sendAnyway')}</span>
            </button>
          </footer>
        </section>
      </Dialog>
    </section>
  </form>;
}
