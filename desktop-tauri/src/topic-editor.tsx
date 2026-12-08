import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import { Button } from '@astryxdesign/core/Button';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { TextArea } from '@astryxdesign/core/TextArea';
import { TextInput } from '@astryxdesign/core/TextInput';
import type { TopicTarget } from './ipc';
import type { Translate } from './locale';
import { mentionToken, MESSAGE_LIMIT, validText, type Mention, type Message, type Room } from './model';
import type { Desktop } from './state';
import type { TopicDraft } from './topic-model';
import { copyText, Identity, Notice, RowButton } from './ui';

type Props = {
  desktop: Desktop; room: Room; target: TopicTarget; draftKey: string; draft: TopicDraft;
  reply?: Message; canPublish: boolean; translate: Translate; close: () => void; onSent: (message: Message) => void;
};

export function TopicEditor({ desktop, room, target, draftKey, draft, reply, canPublish, translate, close, onSent }: Props) {
  const field = useRef<HTMLTextAreaElement>(null);
  const submit = useRef<HTMLButtonElement>(null);
  const receipt = useRef<HTMLButtonElement>(null);
  const audience = useRef<HTMLButtonElement>(null);
  const form = useRef<HTMLFormElement>(null);
  const shortcut = useId();
  const [caret, setCaret] = useState(-1);
  const [search, setSearch] = useState<string | null>(null);
  const [dismissed, setDismissed] = useState(false);
  const [highlight, setHighlight] = useState(-1);
  const [lookup, setLookup] = useState<{ query: string; choices: Mention[]; failed?: boolean }>();
  const [retryLookup, setRetryLookup] = useState(0);
  const [discard, setDiscard] = useState(false);
  const [feedback, setFeedback] = useState('');
  const busy = draft.phase === 'sending' || draft.phase === 'checking';
  const editable = !draft.attempt && room.canSend;
  const token = caret >= 0 && !dismissed && editable && !draft.mention ? mentionToken(draft.text, caret) : null;
  const query = editable && !draft.mention ? search ?? token?.query : undefined;
  const picking = query !== undefined;
  const current = lookup?.query === query ? lookup : undefined;
  const choices = current?.choices ?? [];
  const tooLong = Array.from(draft.text).length > MESSAGE_LIMIT;
  const changedAudience = draft.visibility && room.visibility && draft.visibility !== room.visibility;
  const ready = editable && canPublish && !changedAudience && validText(draft.text) && !picking;

  useLayoutEffect(() => {
    (field.current ?? receipt.current ?? form.current)?.focus();
    if (field.current) form.current?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }, [draftKey]);

  useLayoutEffect(() => {
    const active = document.activeElement;
    if (active !== document.body && active !== submit.current) return;
    if (draft.phase === 'uncertain' || draft.phase === 'checked') receipt.current?.focus();
    if (canPublish && changedAudience && draft.error === 'topicScopeChanged') {
      form.current?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      audience.current?.focus();
    }
  }, [draft.phase, draft.error, changedAudience, canPublish]);

  useEffect(() => {
    if (query === undefined) return;
    let present = true;
    const timer = window.setTimeout(() => void desktop.findMentions(room, query, true).then(choices => {
      if (present) setLookup({ query, choices });
    }).catch(() => { if (present) setLookup({ query, choices: [], failed: true }); }), 130);
    return () => { present = false; window.clearTimeout(timer); };
  }, [desktop, room.id, room.membershipSince, query, retryLookup]);

  const dismiss = () => { setSearch(null); setDismissed(true); setHighlight(-1); setLookup(undefined); };
  const pick = (choice: Mention) => {
    const text = search === null && token ? `${draft.text.slice(0, token.start)}@${choice.name} ${draft.text.slice(token.end)}` : draft.text;
    desktop.editTopicDraft(room, draftKey, { text, mention: choice });
    dismiss();
    field.current?.focus();
  };
  const publish = async (check = false) => {
    const sent = await desktop.publishTopic(room, target, draftKey, check);
    if (sent && form.current) onSent(sent);
  };
  const keyboard = (event: KeyboardEvent<HTMLFormElement>) => {
    if (event.nativeEvent.isComposing || event.keyCode === 229 || discard) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      if (picking) { dismiss(); field.current?.focus(); }
      else if (!busy) close();
      return;
    }
    if (picking && ['ArrowDown', 'ArrowUp'].includes(event.key)) {
      event.preventDefault();
      if (choices.length) setHighlight(active => active < 0 ? event.key === 'ArrowDown' ? 0 : choices.length - 1 :
        (active + (event.key === 'ArrowDown' ? 1 : -1) + choices.length) % choices.length);
    }
    if (event.key === 'Enter' && picking && (event.target instanceof HTMLInputElement || event.target === field.current || event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      if (!event.metaKey && !event.ctrlKey && choices[highlight]) pick(choices[highlight]);
    } else if (event.key === 'Enter' && event.target === field.current && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      if (ready) void publish();
    }
  };

  const verb = translate(reply || target.view === 'thread' ? 'topicPublishReply' : 'topicPublish');
  return <form ref={form} tabIndex={-1} aria-label={verb} className="topic-editor" onKeyDown={keyboard} onSubmit={event => {
    event.preventDefault();
    if (ready) void publish();
  }}>
    <VStack gap={2}>
      <HStack align="center" justify="between" wrap="wrap" gap={2}>
        <Text weight="semibold">{reply ? translate('topicReplyToReply').replace('{name}', reply.actorName) : translate(target.view === 'thread' ? 'topicReplies' : 'newTopicPost')}</Text>
        <Text size="sm" color="secondary">{translate('topicAudience').replace('{audience}', translate(draft.attempt?.visibility ?? room.visibility ?? 'unknown'))}</Text>
      </HStack>
      {reply && <Text className="topic-excerpt" size="sm" color="secondary">{reply.title || reply.text || reply.files?.[0]}</Text>}
      {changedAudience && editable && <VStack gap={1} align="start">
        <Notice>{translate('topicScopeTransition').replace('{before}', translate(draft.visibility!)).replace('{after}', translate(room.visibility!))}</Notice>
        <Button ref={audience} size="sm" label={translate('topicConfirmAudience').replace('{audience}', translate(room.visibility!))}
          isDisabled={!canPublish} onClick={() => { desktop.confirmTopicAudience(room, target, draftKey); field.current?.focus(); }} />
      </VStack>}
      {editable ? <TextArea ref={field} label={verb} isLabelHidden width="100%" rows={3} value={draft.text}
        placeholder={translate(reply || target.view === 'thread' ? 'topicWriteReply' : 'topicWritePost')} aria-describedby={shortcut}
        status={tooLong ? { type: 'error', message: translate('messageLimit').replace('{limit}', MESSAGE_LIMIT.toLocaleString()) } : undefined}
        onSelect={() => {
          const selected = field.current?.selectionStart ?? -1;
          if (selected !== caret) setHighlight(-1);
          setCaret(selected);
        }} onChange={(text, event) => {
          setCaret(event.currentTarget.selectionStart); setDismissed(false); setHighlight(-1); setLookup(undefined);
          desktop.editTopicDraft(room, draftKey, { text });
        }} /> : draft.text && <blockquote className="topic-kept"><Text as="p">{draft.text}</Text></blockquote>}
      {draft.mention ? <HStack align="center" wrap="wrap" gap={2}>
        <Text size="sm">{translate('topicRequestFrom').replace('{name}', draft.mention.name)}</Text>
        {editable && <Button size="sm" variant="ghost" label={translate('topicRemoveRequest')} onClick={() => { dismiss(); desktop.editTopicDraft(room, draftKey, { mention: undefined }); field.current?.focus(); }} />}
      </HStack> : editable && <HStack align="center" wrap="wrap" gap={2}>
        <Button size="sm" variant="ghost" aria-expanded={picking} label={translate(picking ? 'topicCloseSuggestions' : 'topicRequestReply')} onClick={() => { if (picking) { dismiss(); field.current?.focus(); } else setSearch(''); }} />
        {!picking && <Text size="sm" color="secondary">{translate('topicReplyOptional')}</Text>}
      </HStack>}
      {picking && <VStack className="topic-candidates" gap={2}>
        {search !== null && <TextInput hasAutoFocus type="search" size="sm" width="100%" label={translate('topicFindPerson')} aria-describedby={shortcut} value={search} onChange={text => {
          setSearch(text.slice(0, 80)); setHighlight(-1); setLookup(undefined);
        }} />}
        {choices.length > 0 && <ul className="mention-menu" aria-label={translate('topicRequestReply')}>
          {choices.map((choice, index) => <li key={choice.id} data-selected={index === highlight}>
            <RowButton compact aria-current={index === highlight ? 'true' : undefined} aria-label={translate('topicRequestFrom').replace('{name}', choice.name)}
              aria-description={`${translate(choice.type === 'agent' ? 'agent' : 'personLabel')}${choice.owner ? ` · ${translate('mentionOwner')} ${choice.owner}` : ''}`} onClick={() => pick(choice)}>
              <Identity name={choice.owner || choice.name} src={choice.avatar} t={translate} />
              <VStack as="span" gap={0}>
                <Text>{translate('topicRequestFrom').replace('{name}', choice.name)}</Text>
                <Text size="sm" color="secondary">{translate(choice.type === 'agent' ? 'agent' : 'personLabel')}{choice.owner && ` · ${translate('mentionOwner')} ${choice.owner}`}</Text>
              </VStack>
            </RowButton>
          </li>)}
        </ul>}
        <Text id={shortcut} role="status" size="sm" color="secondary">{choices[highlight]
          ? translate('topicRequestFrom').replace('{name}', choices[highlight].name)
          : translate(!current ? 'mentionLoading' : current.failed ? 'topicCandidatesFailed' : !choices.length ? 'topicNoCandidates' : 'topicPickHelp')}</Text>
        {current?.failed && <HStack><Button size="sm" label={translate('topicRefresh')} onClick={() => { setLookup(undefined); setRetryLookup(value => value + 1); }} /></HStack>}
      </VStack>}
      <Notice>{draft.error && (!changedAudience || draft.error !== 'topicScopeChanged') ? translate(draft.error) : draft.phase ? translate({ sending: 'topicPublishPending', checking: 'checking',
        uncertain: 'topicPublishUnknown', checked: 'topicReceiptMissing' }[draft.phase]) : ''}</Notice>
      <HStack align="center" justify="between" wrap="wrap" gap={2}>
        <HStack align="center" wrap="wrap" gap={1}>
          <Button size="sm" variant="ghost" label={translate('topicCloseEditor')} isDisabled={busy} onClick={close} />
          {draft.text && !busy && <Button size="sm" variant="ghost" label={translate('discardDraft')} onClick={() => setDiscard(true)} />}
          {!editable && draft.text && !busy && <Button size="sm" variant="ghost" label={translate('copyDraft')} onClick={() => {
            void copyText(draft.text).then(copied => setFeedback(copied ? 'copied' : 'copyFailed'));
          }} />}
        </HStack>
        <HStack align="center" wrap="wrap" gap={2}>
          {editable && !picking && <Text id={shortcut} size="sm" color="secondary">{translate('sendShortcut')}</Text>}
          {draft.attempt && draft.phase !== 'sending' && <Button ref={receipt} size="sm" label={translate('topicCheckReceipt')} isLoading={draft.phase === 'checking'} onClick={() => void publish(true)} />}
          {draft.phase === 'checked' && draft.attempt?.visibility === room.visibility && canPublish && <Button size="sm" variant="primary" label={translate('topicReplay')} onClick={() => void publish()} />}
          {(editable || draft.phase === 'sending') && <Button ref={submit} type="submit" variant="primary" label={verb} isDisabled={!ready && !busy} isLoading={draft.phase === 'sending'} />}
        </HStack>
      </HStack>
      <Notice>{feedback && translate(feedback)}</Notice>
    </VStack>
    <Dialog isOpen={discard} onOpenChange={setDiscard}>
      <DialogHeader title={translate('discardDraft')} />
      <VStack gap={3}>
        <Text as="p">{translate(draft.attempt ? 'topicDiscardUncertain' : 'topicDiscardHelp')}</Text>
        <HStack justify="end" wrap="wrap" gap={2}>
          <Button label={translate('cancel')} onClick={() => setDiscard(false)} />
          <Button label={translate('discardDraft')} variant="destructive" onClick={() => {
            desktop.editTopicDraft(room, draftKey, null); setDiscard(false); close();
          }} />
        </HStack>
      </VStack>
    </Dialog>
  </form>;
}
