import type { TopicPublish, TopicTarget } from './ipc';
import { items, message, record, room, type Mention, type Message, type Room } from './model';

export const invalidDiscussion = { status: 0, code: 'invalid_response' };
export const topicPosts: TopicTarget = { view: 'posts' };
export const topicKey = (target: TopicTarget) => target.view === 'thread' ? target.message_id : target.view;

type Activity = { root: Message; first: string; sequence: number };
export type Discussion = {
  room: Room; description: string; head: number; rows: Message[]; activities: Activity[];
  before?: string; after?: string; root?: Message; focus?: Message; receipt?: Message;
};
export type DiscussionSlot = { page?: Discussion; fresh?: Discussion; loading?: boolean; error?: string; updated?: boolean };
export type TopicDraft = {
  text: string; mention?: Mention; visibility?: Room['visibility']; attempt?: TopicPublish;
  phase?: 'sending' | 'uncertain' | 'checking' | 'checked'; error?: string;
};

const sequence = (input: unknown): input is number => typeof input === 'number' && Number.isSafeInteger(input) && input >= 0;
const msgID = (input: unknown): input is string => typeof input === 'string' && /^msg_[0-9a-f]{32}$/.test(input);
const cursor = (input: unknown) => {
  if (input == null || input === '') return undefined;
  if (typeof input !== 'string' || !/^[A-Za-z0-9_-]{1,256}$/.test(input)) throw invalidDiscussion;
  return input;
};

export function discussion(value: unknown, expected: Room, target: TopicTarget | { view: 'receipt' }): Discussion {
  const envelope = record(value);
  const current = room('topic', envelope.topic);
  const head = envelope.head_sequence;
  if (!current || current.id !== expected.id || current.conversation !== expected.conversation || !current.visibility ||
      !sequence(head) || current.readThrough > head) throw invalidDiscussion;
  const decode = (entry: unknown) => {
    const parsed = message(entry, expected.conversation);
    if (!parsed || parsed.sequence > head) throw invalidDiscussion;
    return parsed;
  };
  const rows = items(value).map(decode);
  const rowsAscending = target.view === 'thread';
  if (rows.length > 50 || new Set(rows.map(row => row.id)).size !== rows.length || rows.some((row, index) => index > 0 &&
    (rowsAscending ? row.sequence <= rows[index - 1].sequence : row.sequence >= rows[index - 1].sequence))) throw invalidDiscussion;
  const root = envelope.root == null ? undefined : decode(envelope.root);
  const focus = envelope.focus == null ? undefined : decode(envelope.focus);
  if (target.view === 'thread' && (!root && focus?.id !== target.message_id || root && (root.quote || rows.some(row => row.sequence <= root.sequence)))) throw invalidDiscussion;
  if (target.view === 'posts' && rows.some(row => row.quote || row.replyTo)) throw invalidDiscussion;
  const activities = envelope.activities == null ? [] : items(envelope.activities).map(entry => {
    const item = record(entry);
    const root = decode(item.root);
    if (root.quote || !msgID(item.first_unread_id) || !sequence(item.last_sequence) || item.last_sequence < root.sequence || item.last_sequence > head) throw invalidDiscussion;
    return { root, first: item.first_unread_id, sequence: item.last_sequence };
  });
  if (activities.length > 50 || new Set(activities.map(item => item.root.id)).size !== activities.length ||
      activities.some((item, index) => index > 0 && item.sequence >= activities[index - 1].sequence)) throw invalidDiscussion;
  const description = record(envelope.topic).description;
  return { room: current, head, rows, activities, root, focus, receipt: envelope.receipt == null ? undefined : decode(envelope.receipt),
    description: typeof description === 'string' ? description.trim().slice(0, 16_000) : '',
    before: cursor(envelope.previous_cursor), after: cursor(envelope.next_cursor) };
}

export function extendDiscussion(current: Discussion, next: Discussion, target: TopicTarget, older: boolean): Discussion {
  if (current.room.revision !== next.room.revision || current.root?.id !== next.root?.id) return next;
  const rows = [...new Map([...current.rows, ...next.rows].map(row => [row.id, row])).values()]
    .sort((left, right) => target.view === 'thread' ? left.sequence - right.sequence : right.sequence - left.sequence);
  const activities = [...new Map([...current.activities, ...next.activities].map(row => [row.root.id, row])).values()]
    .sort((left, right) => right.sequence - left.sequence);
  return { ...next, rows, activities, head: older ? current.head : next.head,
    before: older ? next.before : current.before, after: older ? current.after : next.after };
}
