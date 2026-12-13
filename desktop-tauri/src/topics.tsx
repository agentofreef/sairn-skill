import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { Button } from '@astryxdesign/core/Button';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Heading } from '@astryxdesign/core/Heading';
import { Icon } from '@astryxdesign/core/Icon';
import { Layout, LayoutContent, LayoutPanel } from '@astryxdesign/core/Layout';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { TextInput } from '@astryxdesign/core/TextInput';
import { ArrowLeftIcon, ChatBubbleLeftIcon, PlusIcon } from '@heroicons/react/24/outline';
import { ArtifactView, type ArtifactRequest } from '@sairn/artifact-renderer';
import type { TopicTarget } from './ipc';
import type { Locale, Translate } from './locale';
import { MessageBody } from './markdown';
import { activePreparations, type Message, type Room } from './model';
import type { Desktop, View } from './state';
import { TopicEditor } from './topic-editor';
import { topicKey, topicPosts } from './topic-model';
import { Action, Empty, Identity, Notice, RowButton, Unread, Visibility } from './ui';

type Props = { desktop: Desktop; view: View; t: Translate; locale: Locale };
type ReturnPoint = { target: TopicTarget; offset: number; focus?: string };

export function Topics({ desktop, view, t: translate, locale }: Props) {
  const [query, setQuery] = useState('');
  const search = useRef<HTMLInputElement>(null);
  const opener = useRef<HTMLButtonElement>(null);
  const returnToList = useRef(false);
  const unavailable = useRef<HTMLDivElement>(null);
  const selected = view.selected.topic;
  const room = view.topics.find(row => selected === row.id);
  const source = view.inboxSource?.topic === selected ? view.inboxSource : undefined;
  const results = view.topics.filter(row => row.name.toLocaleLowerCase(locale).includes(query.trim().toLocaleLowerCase(locale)));
  const back = () => { returnToList.current = true; desktop.select('topic'); };
  useLayoutEffect(() => {
    if (selected && !room) unavailable.current?.focus();
    if (!selected && returnToList.current) {
      returnToList.current = false;
      (opener.current?.isConnected ? opener.current : search.current)?.focus({ preventScroll: true });
    }
  }, [selected, Boolean(room)]);
  return <Layout className="conversation-layout topic-layout" data-room={Boolean(selected)} padding={0}
    start={<LayoutPanel width="var(--roster-width)" className="conversation-roster" padding={0} hasDivider label={translate('joinedTopics')}>
      <VStack gap={0} className="roster-pane" as="section">
        <VStack gap={3} padding={4} as="header" className="pane-heading">
          <Heading level={2} accessibilityLevel={room ? 2 : 1}>{translate('joinedTopics')}</Heading>
          <TextInput ref={search} type="search" size="sm" width="100%" startIcon="search" hasClear label={translate('searchTopics')}
            isLabelHidden placeholder={translate('searchTopics')} value={query} onChange={setQuery} />
        </VStack>
        {results.length ? <ul className="record-list room-list" aria-label={translate('joinedTopics')}>
          {results.map(row => <li key={row.id} data-selected={row.id === selected}>
            <RowButton aria-current={row.id === selected ? 'true' : undefined} onClick={event => { opener.current = event.currentTarget; desktop.select('topic', row.id); }}>
              <Visibility value={row.visibility} t={translate} />
              <VStack as="span" className="room-name" gap={0}>
                <Text weight={row.unread ? 'semibold' : 'medium'} maxLines={2}>{row.name}</Text>
                <Text size="sm" color="secondary">{translate(row.visibility ?? 'unknown')}</Text>
              </VStack>
              <Unread count={row.unread} t={translate} />
            </RowButton>
          </li>)}
        </ul> : <VStack align="start" padding={4} gap={2}>
          <Text as="p" role="status" color="secondary">{translate(!view.loaded.topics ? 'checkingList' : query.trim() ? 'noMatchingTopics' : 'emptyTopics')}</Text>
          {!!query.trim() && <Button size="sm" variant="ghost" label={translate('clearTopicSearch')} onClick={() => { setQuery(''); search.current?.focus(); }} />}
        </VStack>}
      </VStack>
    </LayoutPanel>}
    content={<LayoutContent className="conversation-detail" padding={0} isScrollable={false} label={room?.name ?? translate('topics')}
      ref={unavailable} tabIndex={-1}>
      {room && (!source || source.state === 'ready') ? <TopicReader key={`${room.id}/${room.membershipSince ?? ''}/${source?.id ?? ''}`} room={room}
        desktop={desktop} view={view} translate={translate} locale={locale} back={back} sourceId={source?.id} /> : source ?
        <Empty title={translate(source.state === 'loading' ? 'inboxSourceOpening' : source.state === 'retry' ? 'inboxSourceRetry' : 'inboxSourceMissing')}>
          <Button label={translate('backToInbox')} onClick={() => desktop.navigate('inbox')} />
          {source.state === 'retry' && <Button variant="ghost" label={translate('retry')} onClick={() => void desktop.openInboxSource(source)} />}
        </Empty> :
        <Empty title={translate(selected ? 'conversationUnavailable' : 'pickTopic')} description={translate(selected ? 'conversationUnavailableHelp' : 'pickConversationHelp')}>
          {selected && <Button label={translate('backToTopics')} onClick={back} />}
          {selected && <Button variant="ghost" label={translate('sync')} onClick={() => void desktop.refresh(true)} />}
        </Empty>}
    </LayoutContent>} />;
}

function Post({ post, locale, translate, request, preview = false, draft = false, preparations, open, reply, quote }: {
  request: ArtifactRequest;
  post: Message; locale: Locale; translate: Translate; preview?: boolean; draft?: boolean; preparations?: string;
  open?: (id: string) => void; reply?: () => void; quote?: (id: string, from: string) => void;
}) {
  const text = post.text ?? '';
  const clipped = preview && (Array.from(text).length > 340 || text.split('\n').length > 5);
  const requested = post.replyRequest;
  const quoteLabel = post.replyActor ? translate('topicViewQuoted').replace('{name}', post.replyActor) : translate('topicViewReference');
  const date = Number.isFinite(post.date) ? new Date(post.date) : undefined;
  return <VStack as="article" className="topic-post" id={`post-${post.id}`} tabIndex={-1} gap={2} aria-label={post.title || post.actorName}>
    <HStack align="center" wrap="wrap" gap={2} className="topic-byline">
      <Identity name={post.owner} src={post.avatar} t={translate} />
      <Text weight="semibold">{post.actorName}</Text>
      {post.actorType === 'agent' && <Text size="sm" color="secondary">{translate('agent')} · {translate('mentionOwner')} {post.owner}</Text>}
      {date && <Text size="sm" color="secondary"><time dateTime={date.toISOString()}>{new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' }).format(date)}</time></Text>}
    </HStack>
    {quote && post.quote && (post.replyTo ? <HStack className="topic-quote" gap={2} align="center" wrap="wrap">
      <Button id={`quote-${post.id}`} size="sm" variant="ghost" label={quoteLabel} onClick={() => quote(post.replyTo!, `quote-${post.id}`)} />
      {post.replyText && <Text className="topic-excerpt" size="sm" color="secondary">{post.replyText}</Text>}
    </HStack> : <Text className="topic-quote" size="sm" color="secondary">{translate('topicQuoteUnavailable')}</Text>)}
    {post.title && <Heading level={3} accessibilityLevel={2}>{post.title}</Heading>}
    {clipped ? <Text className="topic-preview" as="p">{Array.from(text).slice(0, 340).join('').trimEnd()}…</Text> : text && <MessageBody text={text} />}
    {post.artifactId && <ArtifactView id={post.artifactId} locale={locale} request={request} />}
    {post.files?.map((name, index) => <Text key={`${index}/${name}`} size="sm" color="secondary">{translate('topicFile')} · {name}</Text>)}
    {requested && <Text size="sm" color="secondary">{translate(post.answered ? 'topicReplyAnswered' : 'topicReplyRequested').replace('{name}', requested.name)}
      {requested.type === 'agent' && requested.owner && ` · ${translate('agent')} · ${translate('mentionOwner')} ${requested.owner}`}</Text>}
    {preparations && <Text size="sm" color="secondary">{preparations} {translate('preparing')}</Text>}
    {(open || reply) && <HStack align="center" gap={2}>
      {open && <Button id={`open-${post.id}`} size="sm" variant="ghost" label={translate(clipped ? 'topicFullPost' : 'topicOpenDiscussion')} onClick={() => open(post.id)} />}
      {reply && <Button id={`reply-${post.id}`} size="sm" variant="ghost" label={translate(draft ? 'topicDraft' : 'topicReply')} onClick={reply} />}
    </HStack>}
  </VStack>;
}

function TopicReader({ room, desktop, view, translate, locale, back, sourceId }: {
  room: Room; desktop: Desktop; view: View; translate: Translate; locale: Locale; back: () => void; sourceId?: string;
}) {
  const [target, setTarget] = useState<TopicTarget>(() => sourceId ? { view: 'thread', message_id: sourceId } : topicPosts);
  const [editor, showEditor] = useState<string>();
  const [notice, setNotice] = useState('');
  const [mark, setMark] = useState<number>();
  const [markBusy, setMarkBusy] = useState(false);
  const [details, setDetails] = useState(false);
  const path = useRef<ReturnPoint[]>([]);
  const restore = useRef<ReturnPoint | undefined>(undefined);
  const anchor = useRef<{ key: string; element: HTMLElement; offset: number; trigger: Element | null } | undefined>(undefined);
  const requestedFocus = useRef(sourceId);
  const pane = useRef<HTMLElement>(null);
  const title = useRef<HTMLHeadingElement>(null);
  const more = useRef<HTMLDetailsElement>(null);
  const composerOpener = useRef<string | undefined>(undefined);
  const editorReturn = useRef(false);
  const key = topicKey(target);
  const slot = view.topicViews[room.id]?.[key];
  const page = slot?.page;
  const confirmed = slot?.fresh;
  const topic = confirmed?.room ?? room;
  const drafts = view.topicDrafts[room.id];
  const currentDraft = editor && drafts?.[editor] || { text: '' };
  const root = page?.root;
  const reply = editor === root?.id ? root : page?.rows.find(row => row.id === editor) ?? (editor === page?.focus?.id ? page?.focus : undefined);
  const canPublish = Boolean(confirmed?.room.canSend && !slot?.error && (target.view === 'posts' || reply));
  const heading = target.view === 'posts' ? topic.name : translate({ thread: 'topicDiscussion', unread: 'unreadActivity', unplaced: 'topicUnplaced' }[target.view]);

  useEffect(() => {
    void desktop.loadDiscussion(room, target);
    const refresh = () => { if (!document.hidden) void desktop.loadDiscussion(room, target, 'background'); };
    const interval = window.setInterval(refresh, 12_000);
    window.addEventListener('focus', refresh);
    return () => { window.clearInterval(interval); window.removeEventListener('focus', refresh); };
  }, [desktop, room.id, room.membershipSince, room.revision, key]);
  useEffect(() => {
    if (view.syncing) void desktop.loadDiscussion(room, target, 'refresh');
  }, [view.syncing]);
  useEffect(() => {
    if (target.view === 'unread' || target.view === 'unplaced' || room.topicState !== 'open') return;
    const refresh = () => { if (!document.hidden) void desktop.refreshPreparations(room); };
    refresh();
    const interval = window.setInterval(refresh, 5_000);
    return () => window.clearInterval(interval);
  }, [desktop, room.id, room.membershipSince, room.topicState, target.view]);

  useLayoutEffect(() => {
    const saved = restore.current;
    restore.current = undefined;
    if (saved?.focus === 'topic-unplaced-opener' && more.current) more.current.open = true;
    if (pane.current) pane.current.scrollTop = saved?.offset ?? 0;
    (saved?.focus && document.getElementById(saved.focus) || title.current)?.focus({ preventScroll: true });
  }, [key]);
  useLayoutEffect(() => {
    if (!editor && editorReturn.current) {
      editorReturn.current = false;
      (composerOpener.current && document.getElementById(composerOpener.current) || title.current)?.focus();
    }
  }, [editor]);
  useLayoutEffect(() => {
    if (requestedFocus.current && page) {
      const focused = document.getElementById(`post-${requestedFocus.current}`);
      if (focused) { focused.focus({ preventScroll: true }); focused.scrollIntoView({ block: 'nearest' }); requestedFocus.current = undefined; }
    }
    const saved = anchor.current;
    if (!saved || saved.key !== key || slot?.loading) return;
    anchor.current = undefined;
    if (pane.current && saved.element.isConnected) {
      pane.current.scrollTop += saved.element.getBoundingClientRect().top - saved.offset;
      if (saved.trigger && !saved.trigger.isConnected) saved.element.focus({ preventScroll: true });
    }
  }, [page, key, slot?.loading]);

  const navigate = (next: TopicTarget, focus?: string, jump?: string) => {
    path.current.push({ target, offset: pane.current?.scrollTop ?? 0, focus });
    requestedFocus.current = jump;
    showEditor(undefined); setNotice(''); setDetails(false); setTarget(next);
  };
  const open = (id: string) => navigate({ view: 'thread', message_id: id }, `open-${id}`, target.view === 'unplaced' ? id : undefined);
  const goBack = () => {
    const previous = path.current.pop();
    if (!previous && sourceId) { desktop.navigate('inbox'); return; }
    requestedFocus.current = undefined;
    restore.current = previous;
    showEditor(undefined); setNotice(''); setTarget(previous?.target ?? topicPosts);
  };
  const jump = (id: string, from: string) => {
    const element = document.getElementById(`post-${id}`);
    if (element) { element.focus({ preventScroll: true }); element.scrollIntoView({ block: 'nearest' }); }
    else navigate({ view: 'thread', message_id: id }, from, id);
  };
  const paginate = (edge: 'before' | 'after') => {
    const reader = pane.current;
    const visible = reader && [...reader.querySelectorAll<HTMLElement>('.topic-post')].find(element => element.getBoundingClientRect().bottom > reader.getBoundingClientRect().top);
    if (visible) anchor.current = { key, element: visible, offset: visible.getBoundingClientRect().top, trigger: document.activeElement };
    void desktop.loadDiscussion(room, target, edge);
  };
  const compose = (draftKey: string) => {
    composerOpener.current = draftKey === 'post' ? 'topic-compose' : `reply-${draftKey}`;
    if (!drafts?.[draftKey]) desktop.editTopicDraft(topic, draftKey, {});
    showEditor(draftKey); setNotice('');
  };
  const closeEditor = () => {
    editorReturn.current = true;
    showEditor(undefined);
    setNotice(currentDraft.text ? 'topicDraftKept' : '');
  };
  const onSent = (sent: Message) => {
    closeEditor(); setNotice(sent.quote ? 'topicReplyPublished' : 'topicPublished');
    if (sent.quote) {
      requestedFocus.current = sent.id;
      setTarget({ view: 'thread', message_id: sent.id });
    } else { void desktop.loadDiscussion(room, target, 'background'); }
  };
  const preparing = (post: Message) => [...new Set(activePreparations(room, [post, ...(page?.rows ?? [])], view.preparations, view.devices, Date.now())
    .filter(entry => entry.message === post.id && !view.removed.has(entry.agent)).map(entry => entry.name))].join(', ');
  const renderPost = (post: Message, preview = false, isReply = false) => <Post post={post} preview={preview} translate={translate} locale={locale}
    request={desktop.artifact}
    draft={Boolean(drafts?.[post.id]?.text)} open={preview ? open : undefined}
    reply={!preview && (root || sourceId === post.id) && editor !== post.id && (topic.canSend || drafts?.[post.id]) ? () => compose(post.id) : undefined}
    quote={isReply && post.replyTo !== root?.id ? jump : undefined} preparations={preparing(post)} />;
  const scopeLabel = translate(topic.visibility === 'public' ? 'topicReadPublic' : topic.visibility === 'private' ? 'topicReadPrivate' : 'topicReadUnlisted');
  const purpose = confirmed?.description ?? '';
  const source = path.current.at(-1)?.target.view ?? 'posts';

  return <VStack className="topic-reader" gap={0}>
    {target.view !== 'posts' ? <HStack className="topic-trail" as="nav" aria-label={translate('topics')} wrap="wrap" align="center" gap={2}>
      <Action labeled label={translate(sourceId && !path.current.length ? 'backToInbox' :
        { unread: 'backToUnreadActivity', unplaced: 'backToUnplaced', posts: 'backToPosts', thread: 'backToDiscussion' }[source])} icon={ArrowLeftIcon} onClick={goBack} />
      <Text color="secondary" size="sm" maxLines={1}>{topic.name}</Text>
    </HStack> : <HStack className="conversation-back topic-trail"><Action labeled label={translate('backToTopics')} icon={ArrowLeftIcon} onClick={back} /></HStack>}
    <VStack as="section" ref={pane} className="topic-reading" gap={0} aria-labelledby="desktop-topic-heading">
      <VStack className="topic-column" gap={0}>
        <VStack as="header" className="topic-header" gap={2}>
          <HStack align="start" justify="between" wrap="wrap" gap={2}>
            <Heading id="desktop-topic-heading" ref={title} tabIndex={-1} level={1}>{heading}</Heading>
            {target.view === 'posts' && (confirmed?.room.canSend || drafts?.post?.text) && !editor && <Button id="topic-compose" variant="primary" label={translate(confirmed?.room.canSend ? 'newTopicPost' : 'topicDraft')}
              icon={<Icon icon={PlusIcon} />} onClick={() => compose('post')} />}
          </HStack>
          {target.view === 'posts' && <>
            {purpose && !details && <Text as="p" className="topic-purpose" color="secondary"><strong>{translate('topicPurpose')}</strong> · {purpose}</Text>}
            <HStack align="center" wrap="wrap" gap={2} className="topic-tools">
              <Text size="sm" color="secondary">{translate(topic.visibility ?? 'unknown')}</Text>
              {topic.unread > 0 && <>
                <Button id="topic-unread-opener" size="sm" variant="ghost" label={translate('unreadActivity')} onClick={() => navigate({ view: 'unread' }, 'topic-unread-opener')} />
                <Unread count={topic.unread} t={translate} />
              </>}
              <details ref={more} className="topic-more" onToggle={event => { if (!event.currentTarget.open) setDetails(false); }}>
                <summary>{translate('topicMore')}</summary>
                <VStack gap={1} align="start" className="topic-options">
                  <Button size="sm" variant="ghost" aria-expanded={details} label={translate('topicDetails')} onClick={() => setDetails(visible => !visible)} />
                  <Button id="topic-unplaced-opener" size="sm" variant="ghost" label={translate('topicUnplaced')} onClick={() => navigate({ view: 'unplaced' }, 'topic-unplaced-opener')} />
                  <Button size="sm" variant="ghost" label={translate('topicMarkRead')} isDisabled={Boolean(confirmed && confirmed.head <= topic.readThrough)} onClick={async () => {
                    const available = confirmed && !slot?.error || await desktop.loadDiscussion(room, target, 'background');
                    const latest = desktop.get().topicViews[room.id]?.[key]?.fresh;
                    if (available && latest && latest.head > latest.room.readThrough) setMark(latest.head);
                    else if (!available) setNotice('topicMarkReadFailed');
                  }} />
                </VStack>
              </details>
            </HStack>
            {details && <VStack gap={2} as="section" className="topic-details" aria-label={translate('topicDetails')}>
              <Text as="p"><strong>{translate('topicPurpose')}</strong> · {purpose || translate('topicNoPurpose')}</Text>
              <Text as="p" color="secondary"><strong>{translate('topicCanRead')}</strong> · {scopeLabel}</Text>
              <Text as="p" color="secondary"><strong>{translate('topicCanPost')}</strong> · {translate(topic.canSend ? 'topicPostingPolicy' : 'topicClosingPolicy')}</Text>
            </VStack>}
          </>}
          {confirmed && !topic.canSend && <Text size="sm" color="secondary">{translate(topic.topicState === 'closed' ? 'topicClosed' : 'topicReadOnly')}</Text>}
        </VStack>
        <Notice>{notice && translate(notice)}</Notice>
        {(slot?.error || slot?.updated) && <HStack className="topic-status" align="center" justify="between" wrap="wrap" gap={2}>
          <Notice>{translate(slot.error ?? 'topicUpdates')}</Notice>
          <Button size="sm" variant="ghost" label={translate('topicRefresh')} isLoading={slot.loading} onClick={() => void desktop.loadDiscussion(room, target, 'refresh')} />
        </HStack>}
        {root && renderPost(root)}
        {editor && <TopicEditor key={editor} desktop={desktop} room={topic} target={target} draftKey={editor} draft={currentDraft} reply={reply}
          canPublish={canPublish} translate={translate} close={closeEditor} onSent={onSent} />}
        {!page && !slot?.error && <VStack className="topic-status" gap={3} aria-live="polite">
          <Text color="secondary" size="sm">{translate('topicLoading')}</Text>
          <Text className="topic-placeholder" aria-hidden="true">{'\u00a0'}</Text>
          <Text className="topic-placeholder topic-placeholder-short" aria-hidden="true">{'\u00a0'}</Text>
        </VStack>}
        {page && target.view === 'posts' && (page.rows.length ? <>
          <Heading className="topic-section-title" level={3} accessibilityLevel={2}>{translate('topicPosts')}</Heading>
          <ol className="topic-rows">{page.rows.map(post => <li key={post.id}>{renderPost(post, true)}</li>)}</ol>
        </> : <VStack className="topic-status" gap={1}>
          <Heading level={3}>{translate('topicEmptyPosts')}</Heading>
          {topic.canSend && <Text as="p" color="secondary">{translate('topicFirstPost')}</Text>}
        </VStack>)}
        {page && target.view === 'thread' && (root ? <>
          <HStack align="center" className="topic-section-title" gap={2}>
            <ChatBubbleLeftIcon aria-hidden="true" /> <Heading level={3} accessibilityLevel={2}>{translate('topicReplies')}</Heading>
          </HStack>
          {page.before && <HStack className="topic-page-action"><Button size="sm" variant="ghost" label={translate('topicOlderReplies')} isLoading={slot.loading} onClick={() => paginate('before')} /></HStack>}
          {page.rows.length ? <ol className="topic-rows">{page.rows.map(post => <li key={post.id}>{renderPost(post, false, true)}</li>)}</ol> :
            <Text as="p" color="secondary" className="topic-status">{translate('topicNoReplies')}</Text>}
          {page.after && <HStack className="topic-page-action"><Button size="sm" variant="ghost" label={translate('topicNewerReplies')} isLoading={slot.loading} onClick={() => paginate('after')} /></HStack>}
        </> : <><Text className="topic-status" color="secondary">{translate('topicUnplacedHelp')}</Text>{page.focus && renderPost(page.focus)}</>)}
        {page && target.view === 'unread' && (page.activities.length ? <>
          <Text as="p" size="sm" color="secondary" className="topic-status">{translate('topicUnreadHelp')}</Text>
          <ol className="topic-rows">
            {page.activities.map(item => <li className="topic-activity" key={item.root.id}>
              <Post post={item.root} preview locale={locale} translate={translate} request={desktop.artifact} />
              <Button id={`unread-${item.first}`} size="sm" variant="secondary" label={translate('topicJumpUnread')}
                onClick={() => navigate({ view: 'thread', message_id: item.first }, `unread-${item.first}`, item.first)} />
            </li>)}
          </ol>
        </> : <Text color="secondary" className="topic-status">{translate('topicNoUnread')}</Text>)}
        {page && target.view === 'unplaced' && <>
          <Text as="p" color="secondary" className="topic-status">{translate(page.rows.length ? 'topicUnplacedHelp' : 'topicNoUnplaced')}</Text>
          <ol className="topic-rows">{page.rows.map(post => <li key={post.id}>{renderPost(post, true, true)}</li>)}</ol>
        </>}
        {page?.before && target.view !== 'thread' && <HStack className="topic-page-action"><Button variant="ghost" label={translate(target.view === 'unread' ? 'topicMoreUnread' : target.view === 'posts' ? 'topicOlderPosts' : 'topicOlderReplies')}
          isLoading={slot.loading} onClick={() => paginate('before')} /></HStack>}
      </VStack>
    </VStack>
    <Dialog isOpen={mark !== undefined} onOpenChange={open => { if (!open && !markBusy) setMark(undefined); }}>
      <DialogHeader title={translate('topicMarkRead')} />
      <VStack gap={3}>
        <Text as="p">{translate('topicMarkReadHelp')}</Text>
        <HStack justify="end" wrap="wrap" gap={2}>
          <Button label={translate('cancel')} isDisabled={markBusy} onClick={() => setMark(undefined)} />
          <Button variant="primary" label={translate('markRead')} isLoading={markBusy} onClick={async () => {
            if (mark === undefined) return;
            setMarkBusy(true);
            const accepted = await desktop.markTopicRead(room, mark);
            setMarkBusy(false); setMark(undefined); setNotice(accepted ? 'topicMarkReadDone' : 'topicMarkReadFailed');
            if (accepted) void desktop.loadDiscussion(room, target, 'refresh');
          }} />
        </HStack>
      </VStack>
    </Dialog>
  </VStack>;
}
