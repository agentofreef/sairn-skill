import { Fragment, useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { ArtifactView } from '@sairn/artifact-renderer';
import { Heading } from '@astryxdesign/core/Heading';
import { Icon } from '@astryxdesign/core/Icon';
import { IconButton } from '@astryxdesign/core/IconButton';
import { Layout, LayoutContent, LayoutPanel } from '@astryxdesign/core/Layout';
import { SegmentedControl, SegmentedControlItem } from '@astryxdesign/core/SegmentedControl';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { TextArea } from '@astryxdesign/core/TextArea';
import { TextInput } from '@astryxdesign/core/TextInput';
import {
  ArrowDownIcon, ArrowLeftIcon, ArrowPathIcon, ArrowUturnLeftIcon, AtSymbolIcon, CheckIcon, ClipboardDocumentIcon,
  InformationCircleIcon, PaperAirplaneIcon, ShieldCheckIcon, TrashIcon, XMarkIcon,
} from '@heroicons/react/24/outline';
import type { Locale, Translate } from './locale';
import { MessageBody } from './markdown';
import { activePreparations, agentPresence, authorization, mentionToken, MESSAGE_LIMIT, validText, type Kind, type Mention, type Message, type Room } from './model';
import { emptyDraft, type Desktop, type Draft, type View } from './state';
import { Action, copyText, displayRoom, Empty, Identity, Notice, RowButton, Unread, Visibility } from './ui';

type Props = { desktop: Desktop; view: View; kind: Kind; t: Translate; locale: Locale };
type RoomProps = Omit<Props, 'kind'> & { room: Room; onBack: () => void };
const filters = { topic: ['all', 'public', 'private'], dm: ['all', 'unread', 'online', 'offline'] } as const;
const noMessages: Message[] = [];

export function lastVisibleSequence(list: HTMLOListElement | null, only?: number): number {
  if (!list?.clientHeight) return 0;
  const bounds = list.getBoundingClientRect();
  const top = bounds.top + list.clientTop;
  const bottom = Math.min(bounds.bottom, top + list.clientHeight);
  for (let row = list.lastElementChild; row; row = row.previousElementSibling) {
    const sequence = Number(row.getAttribute('data-sequence'));
    if (!sequence || (only !== undefined && only !== sequence)) continue;
    const rect = row.getBoundingClientRect();
    if (Math.min(bottom, rect.bottom) > Math.max(top, rect.top)) return sequence;
  }
  return 0;
}

function roomPresence(room: Room, view: View) {
  if (!room.agent || room.system) return;
  return view.removed.has(room.agent) ? 'offline' : agentPresence(view.devices.find(agent => agent.id === room.agent), room.presence);
}

export function matchesRoomFilter(room: Room, view: View, filter: string) {
  if (filter === 'all') return true;
  if (room.kind === 'topic') return room.visibility === filter;
  if (filter === 'unread') return room.unread > 0;
  return (filter === 'online' || filter === 'offline') && roomPresence(room, view) === filter;
}

export function Conversations({ desktop, view, kind, t, locale }: Props) {
  const [filter, chooseFilter] = useState('all');
  const [query, setQuery] = useState('');
  const detail = useRef<HTMLDivElement>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const opener = useRef<HTMLButtonElement>(null);
  const returning = useRef(false);
  const section = kind === 'topic' ? 'topics' : 'dms';
  const search = t(kind === 'topic' ? 'searchTopics' : 'searchDMs');
  const backLabel = t(kind === 'topic' ? 'backToTopics' : 'backToDMs');
  const selectedId = view.selected[kind];
  const selected = view[section].find(room => room.id === selectedId);
  const available = Boolean(selected);
  const term = query.trim().toLocaleLowerCase(locale);
  const results = view[section].filter(room => matchesRoomFilter(room, view, filter) &&
    displayRoom(room, t).toLocaleLowerCase(locale).includes(term));
  const onBack = () => { returning.current = true; desktop.select(kind); };
  useLayoutEffect(() => {
    if (selectedId) detail.current?.focus({ preventScroll: true });
    else if (returning.current) {
      returning.current = false;
      (opener.current?.isConnected ? opener.current : searchInput.current)?.focus({ preventScroll: true });
    }
  }, [selectedId, available]);

  return <Layout className="conversation-layout" data-room={Boolean(selectedId)} padding={0}
    start={<LayoutPanel width="var(--roster-width)" className="conversation-roster" padding={0} hasDivider label={t(section)}>
    <VStack as="section" className="roster-pane" gap={0}>
      <VStack as="header" padding={4} gap={3} className="pane-heading">
        <Heading level={2} accessibilityLevel={1}>{t(section)}</Heading>
        <TextInput ref={searchInput} size="sm" width="100%" type="search" label={search} isLabelHidden placeholder={search}
          value={query} onChange={setQuery} startIcon="search" hasClear />
        <SegmentedControl size="sm" layout="fill" label={t(kind === 'dm' ? 'dmFilter' : 'topicVisibility')} value={filter} onChange={chooseFilter}>
          {filters[kind].map(value => <SegmentedControlItem key={value} value={value} label={t(value === 'unread' ? 'unreadFilter' : value)} />)}
        </SegmentedControl>
        {(filter === 'online' || filter === 'offline') && <Text size="sm" color="secondary">{t('dmPresenceHelp')}</Text>}
      </VStack>
      {results.length ? <ul className="record-list room-list" aria-label={t(section)}>
        {results.map(room => {
          const presence = roomPresence(room, view);
          const category = kind === 'topic' ? t(room.visibility ?? 'unknown') : room.system ? t('systemCategory') :
            room.agent ? `${t('agent')} · ${t(presence ?? 'unknown')}` : t('personLabel');
          return <li key={room.id} data-selected={room.id === selectedId}>
            <RowButton aria-current={room.id === selectedId ? 'true' : undefined} onClick={event => {
              opener.current = event.currentTarget;
              desktop.select(kind, room.id);
            }}>
              {kind === 'topic' ? <HStack as="span" aria-hidden="true"><Visibility value={room.visibility} t={t} /></HStack> :
                room.system ? <HStack as="span" className="inline-symbol" aria-hidden="true"><InformationCircleIcon /></HStack> :
                <Identity name={(room.agent && room.user && room.user === view.account?.id && view.account.name) || room.name}
                  src={(room.agent && room.user && room.user === view.account?.id && view.account.avatar) || room.avatar}
                  presence={presence} t={t} />}
              <VStack as="span" className="room-name" gap={0}>
                <Text maxLines={2} weight={room.unread ? 'semibold' : 'medium'}>{displayRoom(room, t)}</Text>
                <Text size="sm" color="secondary">{category}</Text>
              </VStack>
              <HStack as="span" className="row-tail"><Unread count={room.unread} t={t} /></HStack>
            </RowButton>
          </li>;
        })}
      </ul> : <VStack padding={4} gap={2}>
        <Text as="p" color="secondary" role="status">{t(!view.loaded[section] ? 'checkingList' : query || filter !== 'all' ? 'noMatches' : kind === 'topic' ? 'emptyTopics' : 'emptyDMs')}</Text>
        {query || filter !== 'all' ? <HStack><Action labeled label={t('resetFilters')} icon={ArrowPathIcon} onClick={() => {
          setQuery(''); chooseFilter('all'); searchInput.current?.focus();
        }} /></HStack> : <Text as="p" size="sm" color="secondary">{t(!view.loaded[section] ? 'listRecovery' : kind === 'topic' ? 'topicsEmptyHelp' : 'dmsEmptyHelp')}</Text>}
      </VStack>}
    </VStack>
  </LayoutPanel>} content={<LayoutContent className="conversation-detail" padding={0} isScrollable={false} tabIndex={-1} ref={detail} role="region"
    label={selected ? displayRoom(selected, t) : t('conversationDetail')}>
    {selected ? <Conversation key={`${selected.id}/${selected.conversation}/${selected.membershipSince ?? ''}`} room={selected}
      desktop={desktop} view={view} t={t} locale={locale} onBack={onBack} />
      : <Empty title={t(selectedId ? 'conversationUnavailable' : kind === 'topic' ? 'pickTopic' : 'pickDM')}
        description={t(selectedId ? 'conversationUnavailableHelp' : 'pickConversationHelp')}>
        {selectedId && <HStack className="conversation-back"><Action labeled label={backLabel} icon={ArrowLeftIcon} onClick={onBack} /></HStack>}
        {selectedId && view.denied.has(selectedId) && <Action labeled label={t('checkAccess')} icon={ShieldCheckIcon} busy={view.syncing}
          onClick={() => void desktop.refresh(true)} />}
      </Empty>}
  </LayoutContent>} />;
}

function Typing({ names, direct, t, locale }: { names: string[]; direct: boolean; t: Translate; locale: Locale }) {
  if (!names.length) return null;
  const joined = new Intl.ListFormat(locale).format(names);
  return <HStack gap={2} align="center" className="typing" role="status" aria-label={`${joined} ${t(direct ? 'typing' : 'preparing')}`}>
    <svg viewBox="0 0 24 10" aria-hidden="true" focusable="false" fill="currentColor">
      <circle cx="4" cy="5" r="2" /><circle cx="12" cy="5" r="2" /><circle cx="20" cy="5" r="2" />
    </svg>
    {!direct && <Text size="sm" color="secondary">{joined} {t('preparing')}</Text>}
  </HStack>;
}

function Conversation({ room, desktop, view, t, locale, onBack }: RoomProps) {
  const snapshot = view.histories[room.id];
  const timeline = snapshot?.rows ?? noMessages;
  const draft = view.drafts[room.id] ?? emptyDraft;
  const [notice, setNotice] = useState('');
  const [reading, setReading] = useState(false);
  const [visibleThrough, setVisibleThrough] = useState(0);
  const readBusy = useRef(false);
  const scroll = useRef<HTMLOListElement>(null);
  const follow = useRef(true);
  const presence = roomPresence(room, view);
  const candidates = activePreparations(room, timeline, view.preparations, view.devices, Date.now()).filter(item => !view.removed.has(item.agent));
  const latestSequence = timeline.at(-1)?.sequence ?? 0;

  useEffect(() => {
    if (room.system || (room.kind === 'topic' && room.topicState !== 'open')) return;
    let stopped = false;
    let timer: number;
    const poll = async () => {
      if (!document.hidden) await desktop.refreshPreparations(room);
      if (!stopped) timer = window.setTimeout(poll, 2000);
    };
    void poll();
    return () => { stopped = true; window.clearTimeout(timer); };
  }, [desktop, room.id, room.revision, room.conversation, room.kind, room.system, room.topicState]);

  useLayoutEffect(() => {
    const list = scroll.current;
    if (!list) { setVisibleThrough(0); return; }
    const update = () => setVisibleThrough(lastVisibleSequence(list));
    const followLatest = () => {
      if (follow.current) list.scrollTop = list.scrollHeight;
      update();
    };
    followLatest();
    const observer = new IntersectionObserver(update, { root: list, threshold: Number.EPSILON });
    for (const row of list.querySelectorAll('[data-sequence]')) observer.observe(row);
    const resizes = new ResizeObserver(followLatest);
    resizes.observe(list);
    return () => { observer.disconnect(); resizes.disconnect(); };
  }, [timeline]);

  const markRead = (only?: number) => {
    if (readBusy.current || room.unread === 0) return;
    const sequence = lastVisibleSequence(scroll.current, only);
    if (sequence <= room.readThrough) return;
    readBusy.current = true;
    setReading(true);
    void desktop.markRead(room, sequence).then(confirmed => setNotice(confirmed ? '' : 'markFailed')).finally(() => {
      readBusy.current = false; setReading(false);
    });
  };
  const canReply = room.canSend && draft.phase === 'ready' && (room.kind === 'topic' || Boolean(room.agent));

  return <VStack as="article" className="conversation" gap={0}>
    <HStack as="header" className="pane-heading" padding={4} gap={3} align="center" justify="between">
      <HStack align="center" gap={3} className="conversation-title">
        <HStack className="conversation-back"><Action labeled label={t(room.kind === 'topic' ? 'backToTopics' : 'backToDMs')} icon={ArrowLeftIcon} onClick={onBack} /></HStack>
        {room.agent && !room.system && <Identity name={(room.user && room.user === view.account?.id && view.account.name) || room.name}
          src={(room.user && room.user === view.account?.id && view.account.avatar) || room.avatar} presence={presence} t={t} />}
        <HStack className="conversation-heading" align="center" wrap="wrap" gap={2}>
          <Heading level={3} accessibilityLevel={2} maxLines={2}>{displayRoom(room, t)}</Heading>
          {room.kind === 'topic' && <Text size="sm" color="secondary">{t(room.visibility ?? 'unknown')}</Text>}
          {room.agent && !room.system && <Text size="sm" color="secondary">{t('agent')}</Text>}
          {!room.canSend && <Text className="conversation-read-only" size="sm" color="secondary" weight="semibold">{t('readOnlyLabel')}</Text>}
        </HStack>
        {room.kind === 'dm' && <Typing names={[...new Set(candidates.map(item => item.name))]} direct t={t} locale={locale} />}
      </HStack>
      <HStack align="center" gap={1}>
        <Unread count={room.unread} t={t} />
        {room.unread > 0 && <Action labeled label={t('markRead')} icon={CheckIcon} disabled={visibleThrough <= room.readThrough} busy={reading} onClick={() => markRead()} />}
        {latestSequence > visibleThrough && <Action label={t('jumpLatest')} icon={ArrowDownIcon} onClick={() => {
          const list = scroll.current;
          if (!list) return;
          follow.current = true;
          list.scrollTop = list.scrollHeight;
          setVisibleThrough(lastVisibleSequence(list));
          list.focus({ preventScroll: true });
        }} />}
      </HStack>
    </HStack>
    {notice && <Notice>{t(notice)}</Notice>}
    {timeline.length > 0 ? <ol ref={scroll} className="timeline" aria-label={displayRoom(room, t)} tabIndex={0} onScroll={event => {
      const element = event.currentTarget;
      follow.current = element.scrollHeight - element.scrollTop - element.clientHeight <= 2;
    }}>
      {timeline.map(message => {
        const device = view.devices.find(item => item.id === message.actor);
        const status = message.actor && message.actorType === 'agent' ?
          view.removed.has(message.actor) || (device && ['expired', 'revoked'].includes(authorization(device))) ? 'offline' :
            agentPresence(device, snapshot?.presence?.[message.actor] ?? (message.actor === room.agent ? room.presence : 'unknown')) : undefined;
        return <Fragment key={message.id}>
          <li className="message-row" data-sequence={message.sequence} data-reply={message.quote || Boolean(message.replyTo)} data-own={message.actor === view.account?.id}>
            <Identity name={message.owner} src={message.avatar} presence={status} t={t} />
            <VStack gap={1} className="message-content">
              <HStack gap={2} align="center" className="message-meta">
                <Text weight="semibold">{message.actorName}</Text>
                {message.actorType === 'agent' && <Text size="sm" color="secondary">{t('agent')}</Text>}
                {message.quote && !message.replyTo && <HStack as="span" className="inline-symbol" role="img" aria-label={t('response')}>
                  <ArrowUturnLeftIcon aria-hidden="true" />
                </HStack>}
                {Number.isFinite(message.date) && <time dateTime={new Date(message.date).toISOString()}>
                  <Text color="secondary" size="sm">{new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' }).format(message.date)}</Text>
                </time>}
                {canReply && <IconButton label={`${t('reply')} · ${message.actorName}`} tooltip={t('reply')} size="sm" variant="ghost"
                  icon={<Icon icon={ArrowUturnLeftIcon} />} onClick={() => desktop.editDraft(room, { reply: message.id, replyPreview: { actor: message.actorName, text: message.text?.slice(0, 160) } })} />}
              </HStack>
              {message.replyTo && <blockquote className="message-reply"><Text size="sm" color="secondary">
                {message.replyActor ? `${t('replyingTo')} ${message.replyActor}` : t('reply')}
              </Text></blockquote>}
              {message.replyRequest && <Text size="sm" color="secondary">{t('requested')} @{message.replyRequest.name}</Text>}
              {message.text ? <MessageBody text={message.text} /> : <Text color="secondary">{t('nonText')}</Text>}
              {message.artifactId && <ArtifactView id={message.artifactId} locale={locale} request={desktop.artifact} />}
            </VStack>
            {room.unread > 0 && message.sequence > room.readThrough && <HStack className="message-actions message-read" align="start">
              <Action label={t('markThrough')} icon={CheckIcon} disabled={reading} onClick={() => markRead(message.sequence)} />
            </HStack>}
          </li>
          {room.kind === 'topic' && candidates.some(item => item.message === message.id) && <li className="topic-preparation">
            <Typing names={candidates.filter(item => item.message === message.id).map(item => item.name)} direct={false} t={t} locale={locale} />
          </li>}
        </Fragment>;
      })}
    </ol> : <Empty title={t(snapshot ? 'noMessages' : 'fetchingHistory')}
      description={t(snapshot ? room.canSend ? 'startConversationHelp' : 'emptyReadOnlyHelp' : 'historyRecovery')}>
      {!snapshot && <Action labeled label={t('retry')} icon={ArrowPathIcon} busy={view.syncing} onClick={() => void desktop.refresh(true)} />}
    </Empty>}
    <Composer room={room} desktop={desktop} t={t} draft={draft} timeline={timeline} />
  </VStack>;
}

function Composer({ room, desktop, t, draft, timeline }: {
  room: Room; desktop: Desktop; t: Translate; draft: Draft; timeline: Message[];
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
  const reply = found ? { actorName: found.actorName } : draft.reply && draft.replyPreview ? { actorName: draft.replyPreview.actor } : undefined;
  const ready = room.canSend && draft.phase === 'ready';
  const overLimit = draft.text.length > MESSAGE_LIMIT && Array.from(draft.text).length > MESSAGE_LIMIT;
  const token = ready && room.kind === 'topic' ? mentionToken(draft.text, caret) : null;
  const key = token ? `${token.start}:${token.query}` : '';
  const entries = token && key !== dismissed && choices?.key === key ? choices.entries : [];
  const picking = Boolean(key && key !== dismissed && (choices?.key !== key || entries.length));
  const canSend = ready && !picking && validText(draft.text);

  useEffect(() => {
    if (!token || !key || key === dismissed) return;
    let active = true;
    const timer = window.setTimeout(() => {
      void desktop.findMentions(room, token.query).then(entries => {
        if (active) { setChoices({ key, entries }); setHighlight(0); }
      });
    }, 160);
    return () => { active = false; window.clearTimeout(timer); };
  }, [key, dismissed, desktop, room.id, room.conversation]);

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
    setChoices(undefined); setCaret(point);
    window.requestAnimationFrame(() => { editor.current?.focus(); editor.current?.setSelectionRange(point, point); });
  };

  const keyboard = (event: KeyboardEvent<HTMLFormElement>) => {
    if (event.target !== editor.current || event.nativeEvent.isComposing) return;
    if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      if (canSend) void desktop.send(room);
    } else if (picking && event.key === 'Escape') {
      event.preventDefault(); setDismissed(key);
    } else if (entries.length && ['ArrowDown', 'ArrowUp', 'Enter'].includes(event.key) && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey) {
      event.preventDefault();
      if (event.key === 'Enter') pick(entries[highlight] ?? entries[0]);
      else setHighlight(index => (index + (event.key === 'ArrowDown' ? 1 : -1) + entries.length) % entries.length);
    }
  };

  const readOnly = room.kind === 'topic' ? postingCheck === 'failed' ? 'postingCheckFailed' : postingCheck === 'confirmed' ? 'postingStillReadOnly' : 'readOnlyTopic' : 'readOnlyDM';
  const notice = draft.phase === 'ready' ? room.system ? '' : room.canSend ? draft.error : readOnly :
    ({ blocked: 'sendingBlocked', sending: 'sending', uncertain: 'uncertain', checking: 'checking', checkFailed: 'checkFailed', checked: 'checked', confirm: 'checked' })[draft.phase];
  const recovery = !['ready', 'sending'].includes(draft.phase);
  const canShowEditor = room.canSend && (ready || draft.phase === 'sending');

  return <form className="composer" onKeyDown={keyboard} onSelect={() => {
    if (editor.current) setCaret(editor.current.selectionStart);
  }} onSubmit={event => { event.preventDefault(); if (canSend) void desktop.send(room); }}>
    {ready && (reply || draft.mention) && <HStack align="center" wrap="wrap" gap={2} className="compose-context">
      {reply && <><Text size="sm">{t('replyingTo')} {reply.actorName}</Text>
        <Action label={t('cancelReply')} icon={XMarkIcon} onClick={() => desktop.editDraft(room, { reply: undefined })} /></>}
      {draft.mention && <><Text size="sm"><AtSymbolIcon aria-hidden="true" />{draft.mention.name}</Text>
        <Action label={t('untag')} icon={XMarkIcon} onClick={() => desktop.editDraft(room, { mention: undefined })} /></>}
    </HStack>}
    {entries.length > 0 && <ul ref={mentionMenu} className="mention-menu" aria-label={t('mentions')}>
      {entries.map((entry, index) => <li key={entry.id} data-selected={index === highlight}>
        <RowButton compact aria-current={index === highlight ? 'true' : undefined} onClick={() => pick(entry)}>
          <Identity name={entry.owner || entry.name} src={entry.avatar} presence={entry.type === 'agent' ? entry.presence : undefined} t={t} />
          <VStack as="span" className="mention-option-copy" gap={0}>
            <Text weight="medium">{entry.name}</Text>
            <Text size="sm" color="secondary">{t(entry.type === 'agent' ? 'agent' : 'personLabel')}
              {entry.type === 'agent' && entry.owner && ` · ${t('mentionOwner')} ${entry.owner}`}</Text>
          </VStack>
        </RowButton>
      </li>)}
    </ul>}
    {canShowEditor && <HStack className="compose-input" gap={3} align="center">
      <TextArea ref={editor} label={t('message')} isLabelHidden placeholder={t('write')} value={draft.text} rows={2}
        width="100%" containerClassName="compose-editor" isDisabled={!ready} aria-describedby={canSend || picking ? shortcutDescription : undefined}
        status={overLimit ? { type: 'error', message: t('messageLimit').replace('{limit}', MESSAGE_LIMIT.toLocaleString()) } : undefined} onChange={(value, event) => {
          setCaret(event.currentTarget.selectionStart); setDismissed('');
          desktop.editDraft(room, { text: value, mention: draft.mention && value.includes(`@${draft.mention.name}`) ? draft.mention : undefined });
        }} />
      <VStack align="end" gap={1}>
        <Action labeled type="submit" label={t('send')} icon={PaperAirplaneIcon} primary disabled={ready && !canSend} busy={!ready} />
        {(canSend || picking) && <Text id={shortcutDescription} className="send-shortcut" size="sm" color="secondary">{t(picking ? entries.length ? 'mentionShortcut' : 'mentionLoading' : 'sendShortcut')}</Text>}
      </VStack>
    </HStack>}
    <Notice>{notice && t(notice)}</Notice>
    {room.system && <Text as="p" size="sm" color="secondary">{t('systemHelp')}</Text>}
    {!canShowEditor && draft.text && <blockquote className="kept-draft" aria-label={t('message')}><Text as="p">{draft.text}</Text></blockquote>}
    {(recovery || (!room.canSend && (room.kind === 'topic' || draft.text))) && <HStack gap={2} align="center" wrap="wrap" className="recovery-actions">
      {draft.phase !== 'confirm' && (recovery || room.kind === 'topic') && <Action labeled primary
        label={t(!recovery && postingCheck === 'checking' ? 'checkingPosting' : draft.phase === 'blocked' || !recovery ? 'checkPosting' : 'checkMessage')}
        icon={ArrowPathIcon} busy={draft.phase === 'checking' || (!recovery && postingCheck === 'checking')} onClick={() => {
          if (recovery) void desktop.checkDraft(room);
          else {
            setPostingCheck('checking');
            void desktop.checkTopicPosting(room).then(verified => setPostingCheck(verified ? 'confirmed' : 'failed'));
          }
        }} />}
      {draft.text && <Action labeled label={t('copyDraft')} icon={ClipboardDocumentIcon} onClick={() => {
        void copyText(draft.text).then(copied => setFeedback(copied ? 'copied' : 'copyFailed'));
      }} />}
      {(draft.phase === 'checked' || draft.phase === 'blocked') && <Action labeled label={t(draft.phase === 'checked' ? 'clearDelivered' : 'discardDraft')}
        icon={TrashIcon} onClick={() => { desktop.discardDraft(room); setFeedback(''); }} />}
      {(draft.phase === 'checked' || draft.phase === 'confirm') && room.canSend && <Action labeled label={t('resend')} icon={PaperAirplaneIcon}
        onClick={event => {
          event.currentTarget.focus({ preventScroll: true });
          desktop.confirmResend(room, true);
        }} />}
    </HStack>}
    {feedback && <Notice>{t(feedback)}</Notice>}
    <Dialog isOpen={draft.phase === 'confirm'} aria-describedby={resendDescription} onOpenChange={open => { if (!open) desktop.confirmResend(room, false); }}>
      <DialogHeader title={t('resend')} />
      <VStack gap={3}>
        <Text as="p" id={resendDescription}>{t('resendWarning')}</Text>
        <HStack justify="end" gap={1}>
          <Action labeled label={t('cancelResend')} icon={XMarkIcon} onClick={() => desktop.confirmResend(room, false)} />
          <Action labeled label={t('sendAnyway')} icon={PaperAirplaneIcon} primary disabled={!room.canSend} onClick={() => void desktop.send(room, true)} />
        </HStack>
      </VStack>
    </Dialog>
  </form>;
}
