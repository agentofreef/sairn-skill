import { useRef, useState } from 'react';
import { Button } from '@astryxdesign/core/Button';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Selector } from '@astryxdesign/core/Selector';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { TextArea } from '@astryxdesign/core/TextArea';
import { TextInput } from '@astryxdesign/core/TextInput';
import { failure, type SocialChange, type TopicFields } from './ipc';
import type { Translate } from './locale';
import type { Contact, Person, Room } from './model';
import type { Desktop } from './state';
import { Notice } from './ui';

type Props = { desktop: Desktop; t: Translate };
type Decision = { label: string; name: string; change: SocialChange; hint?: string };

function problem(error: unknown) {
  const { code, status } = failure(error);
  if (code === 'owner_cannot_leave') return 'ownerCannotLeave';
  if (code === 'session_changed' || status === 401) return 'sessionChanged';
  if (status === 409) return 'socialChanged';
  if (status === 403 || status === 404) return 'socialDenied';
  if (status === 400) return 'socialInvalid';
  return 'socialUnconfirmed';
}

function useChange(desktop: Desktop) {
  const locked = useRef(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const submit = async (change: SocialChange, done: (state: unknown) => void) => {
    if (locked.current) return;
    locked.current = true;
    setBusy(true);
    setError('');
    try { done(await desktop.manageSocial(change)); }
    catch (error) { setError(problem(error)); }
    finally { locked.current = false; setBusy(false); }
  };
  return { busy, submit, error, clear: () => setError('') };
}

function Confirm({ decision, desktop, t, close, done }: Props & { decision: Decision; close: () => void; done: (state: unknown) => void }) {
  const { busy, submit, error } = useChange(desktop);
  const destructive = !['accept_friend', 'add_friend', 'restore_topic'].includes(decision.change.action);
  return <Dialog isOpen onOpenChange={open => { if (!open && !busy) close(); }}>
    <DialogHeader title={t(decision.label)} />
    <VStack gap={3}>
      <Text>{decision.name}</Text>
      <Text>{decision.change.id}</Text>
      {decision.hint && <Text>{t(decision.hint)}</Text>}
      {error && <Notice>{t(error)}</Notice>}
      <HStack justify="end" gap={2} wrap="wrap">
        <Button label={t('cancel')} isDisabled={busy} onClick={close} />
        <Button label={t(decision.label)} variant={destructive ? 'destructive' : 'primary'} isLoading={busy}
          isDisabled={Boolean(error)} onClick={() => void submit(decision.change, done)} />
      </HStack>
    </VStack>
  </Dialog>;
}

export function FriendActions({ desktop, t, contact }: Props & { contact: Contact }) {
  const [decision, setDecision] = useState<Decision>();
  const { id, name, requestId, detail } = contact;
  if (contact.system) return null;
  const choose = (label: string, change: SocialChange) => setDecision({ label, name, change });
  return <>
    {detail === 'friends' ? <Button size="sm" variant="ghost" label={t('removeFriend')} onClick={() => choose('removeFriend', { action: 'remove_friend', id })} />
      : !requestId ? <Text>{t('socialChanged')}</Text> : detail === 'incoming' ? <>
        <Button size="sm" variant="primary" label={t('acceptFriend')} onClick={() => choose('acceptFriend', { action: 'accept_friend', id, request_id: requestId })} />
        <Button size="sm" variant="ghost" label={t('declineFriend')} onClick={() => choose('declineFriend', { action: 'decline_friend', id, request_id: requestId })} />
      </> : <Button size="sm" label={t('cancelFriend')} onClick={() => choose('cancelFriend', { action: 'cancel_friend', id, request_id: requestId })} />}
    {decision && <Confirm decision={decision} desktop={desktop} t={t} close={() => setDecision(undefined)} done={() => setDecision(undefined)} />}
  </>;
}

export function FindPeople({ desktop, t }: Props) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [results, setResults] = useState<Person[]>();
  const [notice, setNotice] = useState('');
  const [loading, setLoading] = useState(false);
  const [decision, setDecision] = useState<Decision>();
  const generation = useRef(0);
  const tooLong = Array.from(query.trim()).length > 80;
  const search = async () => {
    if (loading || !query.trim() || tooLong) return;
    const ticket = ++generation.current;
    setLoading(true);
    setNotice('');
    try {
      const { items, more } = await desktop.findPeople(query.trim());
      if (ticket !== generation.current) return;
      setResults(items);
      setNotice(more ? 'refinePeople' : !items.length ? 'noPeople' : '');
    } catch { if (ticket === generation.current) setNotice('socialReadFailed'); }
    finally { if (ticket === generation.current) setLoading(false); }
  };
  const reset = (value: string) => {
    generation.current++;
    setQuery(value); setResults(undefined); setLoading(false); setNotice(''); setDecision(undefined);
  };
  return <>
    <Button size="sm" label={t('findPeople')} onClick={() => setOpen(true)} />
    <Dialog isOpen={open && !decision} onOpenChange={value => { if (!value) reset(''); setOpen(value); }}>
      <DialogHeader title={t('findPeople')} />
      <VStack gap={3}>
        <form onSubmit={event => { event.preventDefault(); void search(); }}>
          <VStack gap={2}>
            <TextInput label={t('peopleQuery')} value={query} onChange={reset} />
            {tooLong && <Notice>{t('peopleQueryLimit')}</Notice>}
            <Button type="submit" variant="primary" label={t('searchPeople')} isDisabled={!query.trim() || tooLong} isLoading={loading} />
          </VStack>
        </form>
        {notice && <Notice>{t(notice)}</Notice>}
        {results?.map(item => <HStack key={item.id} gap={2} justify="between" align="center" wrap="wrap">
          <VStack gap={1}><Text>{item.name}</Text><Text>{item.id}</Text></VStack>
          {item.detail === 'none' ? <Button size="sm" label={t('addFriend')} onClick={() => setDecision({ name: item.name, label: 'addFriend', change: { action: 'add_friend', id: item.id } })} />
            : <Text>{t(item.detail === 'friends' ? 'friend' : item.detail)}</Text>}
        </HStack>)}
      </VStack>
    </Dialog>
    {decision && <Confirm decision={decision} desktop={desktop} t={t} close={() => setDecision(undefined)} done={state => {
      setDecision(undefined);
      setResults(items => items?.map(item => item.id === decision.change.id ? { ...item, detail: state === 'friends' || state === 'incoming' ? state : 'outgoing' } : item));
    }} />}
  </>;
}

export function DeletedTopics({ desktop, t }: Props) {
  const [open, setOpen] = useState(false);
  const [items, setItems] = useState<Awaited<ReturnType<Desktop['deletedTopics']>>>();
  const [error, setError] = useState(false);
  const [decision, setDecision] = useState<Decision>();
  const generation = useRef(0);
  const load = () => {
    const ticket = ++generation.current;
    setOpen(true); setError(false); setItems(undefined);
    void desktop.deletedTopics().then(items => { if (generation.current === ticket) setItems(items); })
      .catch(() => { if (generation.current === ticket) setError(true); });
  };
  return <>
    <Button size="sm" variant="ghost" label={t('deletedTopics')} onClick={load} />
    <Dialog isOpen={open && !decision} onOpenChange={setOpen}>
      <DialogHeader title={t('deletedTopics')} />
      <VStack gap={3}>
        {error ? <><Notice>{t('socialReadFailed')}</Notice><Button label={t('retry')} onClick={load} /></>
          : !items ? <Text>{t('checkingList')}</Text> : !items.length ? <Text>{t('noDeletedTopics')}</Text> : items.map(item =>
            <HStack key={item.id} gap={2} justify="between" wrap="wrap" align="center">
              <VStack gap={1}><Text>{item.title}</Text><Text>{new Date(item.deletedAt).toLocaleDateString()}</Text></VStack>
              <Button size="sm" label={t('restoreTopic')} onClick={() => setDecision({ name: item.title, label: 'restoreTopic', hint: 'restoreHint', change: { action: 'restore_topic', id: item.id } })} />
            </HStack>)}
      </VStack>
    </Dialog>
    {decision && <Confirm decision={decision} desktop={desktop} t={t} close={() => setDecision(undefined)} done={() => {
      setItems(items => items?.filter(item => item.id !== decision.change.id)); setDecision(undefined);
    }} />}
  </>;
}

export function TopicManagement({ desktop, t, room, owner }: Props & { room: Room; owner: boolean }) {
  const [draft, setDraft] = useState<TopicFields>();
  const [decision, setDecision] = useState<Decision>();
  const { busy, submit, error, clear } = useChange(desktop);
  const start = useRef<TopicFields>({});
  const settings = () => {
    start.current = { title: room.name, description: room.description ?? '', visibility: room.visibility,
      participation_policy: room.participationPolicy, state: room.topicState };
    clear(); setDraft(start.current);
  };
  const choose = (field: keyof TopicFields, label: string, options: string[][]) => <Selector label={t(label)} value={draft?.[field]}
    options={options.map(([value, key]) => ({ value, label: t(key) }))} onChange={value => { if (value) setDraft({ ...draft, [field]: value }); }} />;
  const fields = Object.fromEntries(Object.entries(draft ?? {}).filter(([key, value]) => value !== start.current[key as keyof TopicFields])
    .map(([key, value]) => [key, value.trim()]));
  const tooLong = Array.from(draft?.title?.trim() ?? '').length > 160 || Array.from(draft?.description ?? '').length > 4000;
  const states = [['open', 'stateOpen'], ['paused', 'statePaused'], ['closed', 'stateClosed'], ['archived', 'stateArchived']];
  if (start.current.state === 'draft') states.unshift(['draft', 'stateDraft']);
  return <>
    {owner ? <Button size="sm" variant="ghost" label={t('topicSettings')} onClick={settings} />
      : <Button size="sm" variant="ghost" label={t('leaveTopic')} onClick={() => setDecision({ name: room.name, label: 'leaveTopic', hint: 'leaveHint', change: { action: 'leave_topic', id: room.id } })} />}
    <Dialog isOpen={Boolean(draft) && !decision} onOpenChange={open => { if (!open && !busy) setDraft(undefined); }}>
      <DialogHeader title={t('topicSettings')} />
      {draft && <VStack gap={3}>
        <TextInput label={t('editTopicTitle')} value={draft.title ?? ''} onChange={title => setDraft({ ...draft, title })} />
        <TextArea label={t('editTopicDescription')} value={draft.description ?? ''} onChange={description => setDraft({ ...draft, description })} />
        {tooLong && <Notice>{t('topicTextLimits')}</Notice>}
        {choose('visibility', 'editVisibility', [['private', 'private'], ['unlisted', 'unlisted'], ['public', 'public']])}
        {choose('participation_policy', 'editParticipation', [['open', 'openJoin'], ['private', 'approveJoin']])}
        {choose('state', 'editState', states)}
        {error && <Notice>{t(error)}</Notice>}
        <HStack gap={2} wrap="wrap" justify="between">
          <Button variant="ghost" isDisabled={busy} label={t('deleteTopic')} onClick={() => setDecision({ name: room.name, label: 'deleteTopic', hint: 'deleteHint', change: { action: 'delete_topic', id: room.id } })} />
          <Button variant="primary" label={t('save')} isLoading={busy} isDisabled={tooLong || !draft.title?.trim() || !Object.keys(fields).length}
            onClick={() => void submit({ action: 'edit_topic', id: room.id, fields }, () => setDraft(undefined))} />
        </HStack>
      </VStack>}
    </Dialog>
    {decision && <Confirm decision={decision} desktop={desktop} t={t} close={() => setDecision(undefined)} done={() => { setDecision(undefined); setDraft(undefined); }} />}
  </>;
}
