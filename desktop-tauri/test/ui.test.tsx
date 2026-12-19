import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { Conversations, lastVisibleSequence, matchesRoomFilter } from '../src/conversation';
import { Contacts, Devices } from '../src/directory';
import { LocalModel } from '../src/local-model';
import { translator, type Locale } from '../src/locale';
import { message, room as decodeRoom, type Agent, type AgentWorkspace, type LocalModelReport, type Message, type Room, type Settings } from '../src/model';
import { Desktop, type View } from '../src/state';
import { OverviewWorkspace } from '../src/overview';
import { lastVisibleInViewport, topicResults, TopicsWorkspace } from '../src/topic';
import { Topics } from '../src/topics';
import { Action, Mark } from '../src/ui';
import { LiveProjectConfirmation } from '../src/workspace';

const desktop = new Desktop(async () => { throw new Error('Unexpected IPC from static UI'); });
const locale = 'en';
const t = translator(locale);

const overviewModelCell = (report?: LocalModelReport) => {
  const view = { ...desktop.get(), phase: 'workspace', page: 'home', localModel: report ? { report } : {} } as const;
  const rendered = renderToStaticMarkup(createElement(OverviewWorkspace, { desktop, t, locale, view, chooseLocale() {} }));
  const strip = rendered.slice(rendered.indexOf('overview-summary-strip'), rendered.indexOf('overview-grid'));
  return { view, rendered, strip, cell: strip.match(/<button[^>]*data-cell="model"[^>]*>.*?<\/button>/s)?.[0] ?? '' };
};

test('Overview shows model configuration as one Dashboard summary cell, not an inline form', () => {
  const provider = { source: 'desktop', format: 'anthropic', base_url: 'https://provider.invalid', model: 'claude-fixture-model' } as const;
  const { view, rendered, strip, cell } = overviewModelCell({ env_file: '/private/jcode.env', default_model: null, manual: provider, provider, status: 'connected' });
  assert.equal((strip.match(/class="overview-summary-cell"/g) ?? []).length, 4);
  assert.match(cell, /Model configuration/);
  assert.match(cell, /claude-fixture-model/);
  assert.match(cell, /Last request succeeded/);
  assert.match(cell, /data-tone="success"/);
  assert.doesNotMatch(rendered, /Get model list|type="password"|Set the default model and provider/);
  assert.doesNotMatch(renderToStaticMarkup(createElement(Devices, { desktop, t, locale, view })), /Local model|Model configuration/);
});

test('the model cell shows the vendor logo, and an unset model gets a setup prompt above the strip', () => {
  const provider = { source: 'desktop', format: 'openai', base_url: 'https://proxy.example/v1', model: 'gpt-6.2-sol' } as const;
  const configured = overviewModelCell({ env_file: '/private/jcode.env', default_model: null, manual: provider, provider, status: 'unverified' });
  assert.match(configured.cell, /data-provider="openai"/);
  assert.doesNotMatch(configured.rendered, /No model configured yet/);
  const unset = overviewModelCell({ env_file: '/private/jcode.env', default_model: null, manual: null, provider: null, status: 'model_missing' });
  assert.match(unset.cell, /data-attention="true"/);
  assert.doesNotMatch(unset.cell, /data-provider=/);
  const prompt = unset.rendered.slice(unset.rendered.indexOf('overview-title'), unset.rendered.indexOf('overview-summary-strip'));
  assert.match(prompt, /No model configured yet/);
  assert.match(prompt, /<button[^>]*>.*Configure a model/s);
});

test('a saved model whose last change was not confirmed asks for a refresh instead of showing success', () => {
  const provider = { source: 'desktop', format: 'anthropic', base_url: 'https://api.anthropic.com', model: 'claude-sonnet-4-5' } as const;
  const view = { ...desktop.get(), phase: 'workspace', page: 'home',
    localModel: { report: { env_file: '/private/jcode.env', default_model: null, manual: provider, provider, status: 'connected' }, notice: 'localModelSaveUnconfirmed' } } as const;
  const rendered = renderToStaticMarkup(createElement(OverviewWorkspace, { desktop, t, locale, view, chooseLocale() {} }));
  const cell = rendered.match(/<button[^>]*data-cell="model"[^>]*>.*?<\/button>/s)?.[0] ?? '';
  assert.match(cell, /data-provider="claude"/);
  assert.match(cell, /Refresh needed/);
  assert.match(cell, /data-tone="attention"/);
  assert.doesNotMatch(cell, /Last request succeeded/);
});

test('the model summary cell flags a missing model and stays honest while loading', () => {
  const { cell } = overviewModelCell({ env_file: '/private/jcode.env', default_model: null, manual: null, provider: null, status: 'model_missing' });
  assert.match(cell, /Not set/);
  assert.match(cell, /No model configured/);
  assert.match(cell, /data-tone="attention"/);
  const loading = overviewModelCell().cell;
  assert.match(loading, /Model configuration/);
  assert.match(loading, /—/);
  assert.match(loading, /data-tone="neutral"/);
});

test('inline model configuration keeps the saved model visible, masks keys and requires catalog selection', () => {
  const provider = { source: 'desktop', format: 'anthropic', base_url: 'https://provider.invalid', model: 'fixture-model' } as const;
  const report: LocalModelReport = { env_file: '/private/jcode.env', default_model: null, manual: provider, provider, status: 'unverified' };
  const rendered = renderToStaticMarkup(createElement(LocalModel, {
    desktop, view: { ...desktop.get(), localModel: { report } }, t: translator('zh-CN'),
  }));
  assert.match(rendered, /模型配置/);
  assert.doesNotMatch(rendered, /返回设备|<h1|请输入此服务商支持的模型名称/);
  assert.match(rendered, /手动（桌面端）/);
  assert.match(rendered, /<dd>https:\/\/provider\.invalid<\/dd>/);
  assert.match(rendered, /fixture-model/);
  assert.match(rendered, /尚未测试/);
  assert.match(rendered, /获取模型列表/);
  assert.match(rendered, /测试当前模型/);
  assert.match(rendered, /真实推理请求/);
  assert.match(rendered.match(/<input\b[^>]*type="password"[^>]*>/)?.[0] ?? '', /value=""/);
  assert.equal((rendered.match(/<input\b/g) ?? []).length, 2, 'URL and password only; no free-text model ID');
  assert.match(rendered, /<button\b[^>]*role="combobox"[^>]*disabled/);
  assert.match(rendered.match(/<button\b[^>]*data-variant="primary"[^>]*>/)?.[0] ?? '', /aria-disabled="true"/);
});

test('model tests explain billing and isolate the tool result from connection status in both languages', () => {
  const provider = { source: 'desktop', format: 'openai', base_url: 'https://provider.invalid', model: 'saved-model' } as const;
  const report: LocalModelReport = { env_file: '/private/config', default_model: null, manual: provider, provider, status: 'unverified' };
  const render = (language: Locale, patch: View['localModel']) => renderToStaticMarkup(createElement(LocalModel, {
    desktop, t: translator(language), view: { ...desktop.get(), phase: 'workspace', account: { id: 'usr_owner', name: 'Owner' }, localModel: { report, ...patch } },
  }));
  const button = (html: string) => html.match(/<button\b[^>]*>(?:(?!<\/button>).)*(?:Test tool calling|测试工具调用).*?<\/button>/s)?.[0] ?? '';
  const result = render('en', { toolStatus: 'connected' });
  assert.match(result, /Test current model.*Test tool calling.*Refresh model status/s);
  assert.match(result, /saved device model.*provider charges.*no real files or commands/is);
  const hint = button(result).match(/aria-describedby="([^"]+)"/)?.[1];
  assert.ok(hint && result.includes(`id="${hint}"`));
  assert.doesNotMatch(button(result), /aria-disabled="true"/);
  assert.match(result, /role="status">Not tested/);
  assert.match(result, /role="status"[^>]*>.*Tool protocol.*Passed/s);
  assert.doesNotMatch(result, /Last request succeeded/);
  const rejected = render('zh-CN', { toolStatus: 'rejected', report: { ...report, status: 'connected' } });
  assert.match(rejected, /测试当前模型.*测试工具调用.*可能产生.*费用.*文件.*命令/s);
  assert.match(rejected, /上次请求成功/);
  assert.match(rejected, /工具调用.*拒绝/s);
  for (const patch of [{ pending: 'check_local_tools' }, { notice: 'localModelCheckChanged' }, { toolRefreshRequired: 'localToolsUnconfirmed' },
    { report: { ...report, provider: null, status: 'missing' } }] as const) {
    assert.match(button(render('en', patch)), /aria-disabled="true"/);
  }
  const stale = render('en', { report: { ...report, status: 'connected' }, notice: 'localModelCheckChanged' });
  assert.match(stale, /Refresh model status/);
  assert.doesNotMatch(stale, /Last request succeeded|Passed/);
  assert.match(render('en', { toolRefreshRequired: 'localToolsUnsupported' }), /Update the local SAIRN Runtime/);
  const uncertain = render('en', { notice: 'localModelListFailed', toolRefreshRequired: 'localToolsUnconfirmed' });
  assert.match(uncertain, /provider may have charged.*Refresh model status/);
  assert.match(button(uncertain), /aria-disabled="true"/);
});

test('automatic environment configuration is a secondary choice and is not changed when Overview opens', () => {
  const provider = { source: 'environment', format: 'openai', base_url: 'https://environment.invalid/v1', model: 'environment-model' } as const;
  const report: LocalModelReport = { env_file: '/private/jcode.env', default_model: null, manual: null, provider, status: 'connected' };
  const rendered = renderToStaticMarkup(createElement(LocalModel, { desktop, t, view: { ...desktop.get(), localModel: { report } } }));
  assert.match(rendered, /environment-model/);
  assert.match(rendered, /Use automatic configuration/);
  assert.match(rendered, /Get model list/);
  assert.match(rendered.match(/<button\b[^>]*data-variant="primary"[^>]*>/)?.[0] ?? '', /aria-disabled="true"/);
});

test('the Dashboard action renders a sized SVG with its accessible button name', () => {
  const rendered = renderToStaticMarkup(createElement(Action, { label: 'Dashboard', icon: Mark, onClick() {} }));
  assert.match(rendered, /<button[^>]*aria-label="Dashboard"/);
  assert.match(rendered, /<svg[^>]*class="[^"]*astryx-icon/);
});

function timelineGeometry(...rows: [number | null, number, number][]) {
  let lastElementChild: Element | null = null;
  for (const [sequence, top, bottom] of rows) {
    lastElementChild = {
      previousElementSibling: lastElementChild,
      getAttribute: () => sequence === null ? null : String(sequence),
      getBoundingClientRect: () => ({ top, bottom }),
    } as unknown as Element;
  }
  return { lastElementChild, clientTop: 2, clientHeight: 100,
    getBoundingClientRect: () => ({ top: 10, bottom: 120 }) } as unknown as HTMLOListElement;
}

test('read through the last visible message, not the cached tail or a preparation row', () => {
  const scrolledUp = timelineGeometry([1, 0, 50], [null, 50, 90], [5, 112, 160]);
  assert.equal(lastVisibleSequence(scrolledUp), 1);
  assert.equal(lastVisibleSequence(scrolledUp, 5), 0);
  const latest = timelineGeometry([1, 0, 12], [5, 100, 130]);
  assert.equal(lastVisibleSequence(latest), 5);
  assert.equal(lastVisibleSequence(latest, 1), 0);
  assert.equal(lastVisibleSequence(timelineGeometry([5, 113, 160])), 0);
});

test('DM filters use the displayed Agent presence, never treating people or unknown status as offline', () => {
  const agent: Room = { kind: 'dm', id: 'dm-a', conversation: 'dm-a', name: 'Scout', activity: 0, agent: 'scout',
    system: false, canSend: true, presence: 'online', unread: 2, readThrough: 0, revision: 0 };
  const dms = [agent, { ...agent, id: 'dm-b', agent: 'other', presence: 'offline' as const, unread: 0 },
    { ...agent, id: 'dm-c', agent: 'unknown', presence: 'unknown' as const, unread: 0 },
    { ...agent, id: 'dm-d', agent: undefined, presence: 'offline' as const }, { ...agent, id: 'dm-e', system: true, unread: 0 }];
  const view = { ...desktop.get(), dms };
  const matches = (filter: string) => dms.filter(room => matchesRoomFilter(room, view, filter)).map(room => room.id);
  assert.equal(matches('all').length, 5);
  assert.deepEqual(matches('unread'), ['dm-a', 'dm-d']);
  assert.deepEqual(matches('online'), ['dm-a']);
  assert.deepEqual(matches('offline'), ['dm-b']);
  const device: Agent = { id: 'scout', name: 'Scout', presence: 'offline', description: '', expires: Number.MAX_VALUE, revoked: false, hidden: false };
  assert.equal(matchesRoomFilter(agent, { ...view, devices: [device] }, 'offline'), true);
  const rendered = renderToStaticMarkup(createElement(Conversations, { desktop, kind: 'dm', t, locale, view }));
  assert.match(rendered, /Filter conversations/);
  assert.match(rendered, /All.*Unread.*Online.*Offline/s);
});

test('the header does not offer to mark a cached tail before measuring the timeline', () => {
  const room: Room = { kind: 'dm', id: 'conv_example', conversation: 'conv_example', name: 'Example', activity: 0,
    system: true, canSend: false, presence: 'unknown', unread: 1, readThrough: 0, revision: 1 };
  const rendered = renderToStaticMarkup(createElement(Conversations, { desktop, kind: 'dm', t, locale,
    view: { ...desktop.get(), dms: [room], selected: { dm: room.id }, histories: { [room.id]: { revision: 1, rows: [
      { id: 'msg_tail', sequence: 5, actorName: 'Example', owner: 'Example', actorType: 'human', quote: false, date: 0 },
    ] } } } }));
  const header = rendered.match(/<button\b[^>]*aria-disabled="true"[^>]*>(?:(?!<\/button>).)*Mark as read(?:(?!<\/button>).)*<\/button>/s)?.[0];
  assert.match(header ?? '', /\baria-disabled="true"/);
});

test('Topic rendering shows the exact Inbox source without changing normal post-first navigation', () => {
  const room: Room = { kind: 'topic', id: 'topic_example', conversation: 'conv_example', name: 'Example', activity: 0,
    system: false, canSend: true, presence: 'unknown', unread: 0, readThrough: 0, revision: 0, visibility: 'private' };
  const focus: Message = { id: 'msg_exact', sequence: 2, actorName: 'Example', owner: 'Example', actorType: 'human',
    quote: true, date: 0, text: 'Original Inbox request', artifactId: `art_${'1'.repeat(32)}` };
  const thread = { room, description: '', rows: [], activities: [], head: 30, focus };
  const view = { ...desktop.get(), topics: [room], selected: { topic: room.id },
    topicViews: { [room.id]: { [focus.id]: { page: thread, fresh: thread } } } };
  const ordinary = renderToStaticMarkup(createElement(Topics, { desktop, t, locale, view }));
  const fromInbox = renderToStaticMarkup(createElement(Topics, { desktop, t, locale,
    view: { ...view, inboxSource: { topic: room.id, id: focus.id, state: 'ready' } } }));
  assert.doesNotMatch(ordinary, /Original Inbox request|Back to Inbox/);
  assert.match(fromInbox, /Back to Inbox/);
  assert.match(fromInbox, /Original Inbox request/);
  assert.match(fromInbox, /Open artifact/);
  assert.match(fromInbox, /id="reply-msg_exact"/);
});

test('device inspector distinguishes cross-device revocation from hiding a revoked record', () => {
  const agent: Agent = { id: 'agtc_example', name: 'Example', description: '', presence: 'unknown', expires: Infinity, revoked: false, hidden: false };
  function render(revoked: boolean) {
    return renderToStaticMarkup(createElement(Devices, { desktop, t, locale,
      view: { ...desktop.get(), devices: [{ ...agent, revoked }], selected: { device: agent.id } } }));
  }
  assert.match(render(false), /aria-label="Revoke Agent access on all devices"/);
  assert.doesNotMatch(render(false), /aria-label="Hide revoked record/);
  const revoked = render(true);
  assert.match(revoked, /aria-label="Hide revoked record from this list"/);
  assert.match(revoked, /aria-label="Remove revoked Agent record"/);
  assert.doesNotMatch(revoked, /aria-label="Revoke Agent access/);
});

test('topic room and message decoders preserve premise metadata and quoted reply excerpts', () => {
  const topicId = `topic_${'a'.repeat(32)}`;
  const convId = `conv_${'b'.repeat(32)}`;
  const ownerId = `usr_${'c'.repeat(32)}`;
  const msg1 = `msg_${'1'.repeat(32)}`;
  const msg2 = `msg_${'2'.repeat(32)}`;
  const decodedRoom = decodeRoom('topic', {
    id: topicId, conversation_id: convId, title: 'Protocol alignment',
    description: 'First line\n\n**Second** line‮',
    type: 'discussion', visibility: 'private', state: 'open', participant: true,
    owner_id: ownerId, owner_display_name: 'Lin', participant_count: 6, message_count: 24,
    github_linked: true, github_writes: false, unread_count: 2, last_read_sequence: 1,
  });
  assert.ok(decodedRoom);
  assert.equal(decodedRoom.description, 'First line\n\n**Second** line');
  assert.equal(decodedRoom.topicType, 'discussion');
  assert.equal(decodedRoom.ownerName, 'Lin');
  assert.equal(decodedRoom.participantCount, 6);
  assert.equal(decodedRoom.messageCount, 24);
  assert.equal(decodedRoom.githubLinked, true);

  const decodedMsg = message({
    conversation_id: convId, message_id: msg2, sequence: 2,
    actor_id: `agtc_${'d'.repeat(32)}`, actor_type: 'agent', actor_name: 'Archivist',
    sender_display_name: 'Lin', payload: { text: 'Grounded summary.' },
    reply_to: msg1,
    reply_preview: { message_id: msg1, actor_name: 'Ada', actor_type: 'human', sender_display_name: 'Ada', text: 'Should we keep IPC v1 frozen?\nYes.' },
    created_at: '2026-12-11T09:00:00Z',
  }, convId);
  assert.ok(decodedMsg);
  assert.equal(decodedMsg.replyActor, 'Ada');
  assert.equal(decodedMsg.replyPreview?.text, 'Should we keep IPC v1 frozen? Yes.');
  assert.equal(decodedMsg.replyPreview?.actorType, 'human');
});

test('topic viewport visibility measures against the document scroll container', () => {
  const list = timelineGeometry([1, 20, 60], [null, 60, 80], [3, 120, 170]);
  const viewport = { clientTop: 0, clientHeight: 100, getBoundingClientRect: () => ({ top: 10, bottom: 110 }) } as unknown as HTMLElement;
  assert.equal(lastVisibleInViewport(viewport, list), 1);
  assert.equal(lastVisibleInViewport(viewport, list, 3), 0);
});

test('TopicsWorkspace renders premise sheet, delegated Agent attribution, quoted excerpt, unread divider, and disabled mark-read', () => {
  const room: Room = {
    kind: 'topic', id: `topic_${'1'.repeat(32)}`, conversation: `conv_${'2'.repeat(32)}`,
    name: 'Aligning desktop IPC v1 boundaries', description: 'Keep the **Daemon** separate from UI.',
    topicType: 'discussion', visibility: 'private', topicState: 'open',
    ownerId: `usr_${'3'.repeat(32)}`, ownerName: 'Lin', participantCount: 4, messageCount: 2,
    githubLinked: true, activity: Date.UTC(2026, 11, 11, 8, 30),
    system: false, canSend: true, presence: 'unknown', unread: 1, readThrough: 1, revision: 1,
  };
  const rendered = renderToStaticMarkup(createElement(TopicsWorkspace, {
    desktop, t, locale,
    view: {
      ...desktop.get(),
      loaded: { topics: true },
      topics: [room],
      selected: { topic: room.id },
      histories: {
        [room.id]: {
          revision: 1,
          presence: { [`agtc_${'4'.repeat(32)}`]: 'online' },
          rows: [
            { id: `msg_${'1'.repeat(32)}`, sequence: 1, actor: `usr_${'3'.repeat(32)}`, actorName: 'Lin', owner: 'Lin', actorType: 'human', text: 'Let us confirm the boundary.', quote: false, date: Date.UTC(2026, 11, 11, 8, 0) },
            {
              id: `msg_${'2'.repeat(32)}`, sequence: 2, actor: `agtc_${'4'.repeat(32)}`, actorName: 'ReviewBot', owner: 'Lin', actorType: 'agent',
              text: 'Verified against bridge.rs.', artifactId: `art_${'2'.repeat(32)}`, quote: true, replyTo: `msg_${'1'.repeat(32)}`, replyActor: 'Lin',
              replyPreview: { id: `msg_${'1'.repeat(32)}`, actorName: 'Lin', actorType: 'human', text: 'Let us confirm the boundary.' },
              date: Date.UTC(2026, 11, 11, 8, 5),
            },
          ],
        },
      },
    },
  }));
  assert.match(rendered, /<h1 class="topic-premise-title">Aligning desktop IPC v1 boundaries<\/h1>/);
  assert.match(rendered, /Open artifact/);
  assert.doesNotMatch(rendered, /class="topic-list"|class="topic-feed-head"/);
  assert.match(rendered, /Back to topics/);
  assert.match(rendered, /Post comment/);
  assert.match(rendered, /data-reply="true"/);
  assert.match(rendered, /<strong>Daemon<\/strong>/);
  assert.match(rendered, /GitHub linked/);
  assert.match(rendered, /Agent · for Lin/);
  assert.match(rendered, /data-presence="online"/);
  assert.match(rendered, /Let us confirm the boundary\./);
  assert.match(rendered, /role="separator"[^>]*aria-label="Unread messages"/);
  assert.match(rendered, /<button[^>]*disabled=""[^>]*aria-disabled="true"[^>]*>.*Mark as read/s);
});

const inboxRoom: Room = {
  kind: 'topic', id: `topic_${'5'.repeat(32)}`, conversation: `conv_${'6'.repeat(32)}`, name: 'Release plan',
  topicType: 'discussion', visibility: 'private', topicState: 'open', activity: Date.UTC(2026, 11, 11, 8, 30),
  system: false, canSend: true, presence: 'unknown', unread: 0, readThrough: 2, revision: 1,
};
const inboxRequest = `msg_${'7'.repeat(32)}`;

test('the topic feed shows readable summaries without a reader or denied rooms', () => {
  const topic = { ...inboxRoom, description: 'A **short** summary', participantCount: 3, messageCount: 7, ownerName: 'Ren' };
  const denied = { ...topic, id: 'denied', name: 'Do not show this private title' };
  const view = { ...desktop.get(), topics: [topic, denied], loaded: { topics: true }, denied: new Set([denied.id]) };
  const render = (selected: View['selected']) => renderToStaticMarkup(createElement(TopicsWorkspace, { desktop, view: { ...view, selected }, t, locale }));
  const feed = render({});
  assert.match(feed, /Release plan.*A short summary.*Ren.*3 participants.*7 comments/s);
  assert.match(feed, /Created by me.*Recent activity.*Newest first/s);
  assert.doesNotMatch(feed, /Do not show|topic-doc|topic-stage|Choose a row|Select a topic/);
  const unavailable = render({ topic: denied.id });
  assert.doesNotMatch(unavailable, /Do not show|A short summary|topic-list/);
  assert.match(unavailable, /Back to topics/);
});

test('topic search composes with filters and creation order without mutating the catalog', () => {
  const recent = { ...inboxRoom, id: 'recent', description: 'Project NEWS', activity: 10, createdAt: 1, ownerId: 'me', unread: 1 };
  const newer = { ...inboxRoom, id: 'newer', visibility: 'public' as const, activity: 5, createdAt: 5 };
  const rooms = [recent, newer];
  assert.deepEqual(topicResults(rooms, 'me', 'all', '', 'created', locale).results, [newer, recent]);
  assert.deepEqual(rooms, [recent, newer]);
  assert.deepEqual(topicResults(rooms, 'me', 'all', '', 'activity', locale).results, [recent, newer]);
  assert.deepEqual(topicResults(rooms, 'me', 'mine', '', 'activity', locale).results, [recent]);
  assert.deepEqual(topicResults(rooms, undefined, 'mine', '', 'activity', locale).results, []);
  assert.deepEqual(topicResults(rooms, 'me', 'unread', ' news ', 'activity', locale).results, [recent]);
  assert.deepEqual(topicResults(rooms, 'me', 'public', 'news', 'activity', locale).results, []);
  assert.deepEqual(topicResults(rooms, 'me', 'private', 'Release', 'activity', locale).results, [recent]);
  assert.equal(topicResults(rooms, 'me', 'all', 'no match', 'activity', locale).unreadTopicsCount, 0);
});

const latestRows: Message[] = [
  { id: `msg_${'8'.repeat(32)}`, sequence: 60, actor: `usr_${'3'.repeat(32)}`, actorName: 'Lin', owner: 'Lin', actorType: 'human', text: 'Latest update.', quote: false, date: Date.UTC(2026, 11, 11, 9, 0) },
];

test('a Topic opened from the Inbox shows the request state instead of calling the Topic unavailable', () => {
  const render = (state: 'loading' | 'retry' | 'missing') => renderToStaticMarkup(createElement(TopicsWorkspace, {
    desktop, t, locale,
    view: { ...desktop.get(), loaded: { topics: true }, topics: [], selected: { topic: inboxRoom.id },
      inboxSource: { topic: inboxRoom.id, id: inboxRequest, state } },
  }));
  const opening = render('loading');
  assert.match(opening, /Opening the original request…/);
  assert.doesNotMatch(opening, /no longer available/i);
  const retry = render('retry');
  assert.match(retry, /Couldn’t verify the original request\./);
  assert.match(retry, /<button[^>]*>.*Try again/s);
  assert.match(retry, /Back to Inbox/);
  const missing = render('missing');
  assert.match(missing, /The original request is no longer available\./);
  assert.match(missing, /Back to Inbox/);
});

test('an Inbox request older than the loaded messages is shown with a way to reply to it', () => {
  const rendered = renderToStaticMarkup(createElement(TopicsWorkspace, {
    desktop, t, locale,
    view: { ...desktop.get(), loaded: { topics: true }, topics: [inboxRoom], selected: { topic: inboxRoom.id },
      inboxSource: { topic: inboxRoom.id, id: inboxRequest, state: 'ready', message: { id: inboxRequest, sequence: 1,
        actorType: 'human', actorName: 'Zhou', owner: 'Zhou', quote: false,
        text: 'Can you check the dark mode screenshots?', date: Date.UTC(2026, 11, 11, 7, 0) } },
      histories: { [inboxRoom.id]: { revision: 1, rows: latestRows } } },
  }));
  assert.match(rendered, /Zhou/);
  assert.match(rendered, /Can you check the dark mode screenshots\?/);
  assert.match(rendered, /<button[^>]*>.*Reply to this request/s);
  assert.match(rendered, /Back to Inbox/);
});

test('a reply keeps showing who it answers after that message leaves the loaded window', () => {
  const rendered = renderToStaticMarkup(createElement(TopicsWorkspace, {
    desktop, t, locale,
    view: { ...desktop.get(), loaded: { topics: true }, topics: [inboxRoom], selected: { topic: inboxRoom.id },
      histories: { [inboxRoom.id]: { revision: 1, rows: latestRows } },
      drafts: { [inboxRoom.id]: { text: 'On it.', phase: 'ready', reply: inboxRequest,
        replyPreview: { actor: 'Zhou', text: 'Can you check the dark mode screenshots?' } } } },
  }));
  assert.match(rendered, /Replying to Zhou/);
  assert.match(rendered, /Can you check the dark mode screenshots\?/);
  assert.match(rendered, /aria-label="Cancel reply"/);
});

test('TopicsWorkspace has a real empty list and shows the full CJK opening post by default', () => {
  const empty = renderToStaticMarkup(createElement(TopicsWorkspace, {
    desktop, t, locale,
    view: { ...desktop.get(), loaded: { topics: true }, topics: [] },
  }));
  assert.match(empty, /<h2 class="topic-empty-title">No topics yet\.<\/h2>/);
  assert.doesNotMatch(empty, /Choose a row on the left/);

  const cjkRoom: Room = {
    kind: 'topic', id: `topic_${'9'.repeat(32)}`, conversation: `conv_${'8'.repeat(32)}`,
    name: '中文长简介测试',
    description: '目标：对齐 Tauri 桌面端在离线冷启动与失权撤销时的状态边界。\n\n- 只读边界\n- 失权持久化\n- 同步策略',
    topicType: 'discussion', visibility: 'private', topicState: 'open',
    activity: Date.UTC(2026, 11, 11, 8, 30), system: false, canSend: true, presence: 'unknown', unread: 0, readThrough: 0, revision: 1,
  };
  const expanded = renderToStaticMarkup(createElement(TopicsWorkspace, {
    desktop, t, locale,
    view: { ...desktop.get(), loaded: { topics: true }, topics: [cjkRoom], selected: { topic: cjkRoom.id }, histories: { [cjkRoom.id]: { revision: 1, rows: [] } } },
  }));
  assert.doesNotMatch(expanded, /data-collapsed="true"/);
  assert.match(expanded, /同步策略.*Collapse post/s);
});

test('OverviewWorkspace surfaces KPI summary, unread discussions, offline Agent alerts, and excludes denied rooms', () => {
  const openTopic: Room = {
    kind: 'topic', id: `topic_${'1'.repeat(32)}`, conversation: `conv_${'1'.repeat(32)}`,
    name: 'Graphite Mono design review', description: 'Unify **desktop** tokens across Overview and Topics.',
    topicType: 'discussion', visibility: 'private', topicState: 'open',
    participantCount: 5, githubLinked: true, activity: Date.UTC(2026, 11, 11, 9, 40),
    system: false, canSend: true, presence: 'unknown', unread: 3, readThrough: 1, revision: 1,
  };
  const deniedTopic: Room = {
    ...openTopic, id: `topic_${'2'.repeat(32)}`, conversation: `conv_${'2'.repeat(32)}`,
    name: 'Revoked secret topic', unread: 9,
  };
  const onlineAgent: Agent = {
    id: 'agtc_online', name: 'Archivist', description: '', device: { name: 'MacBook Pro', presence: 'online' },
    presence: 'online', expires: Date.now() + 86_400_000, revoked: false, hidden: false,
  };
  const offlineAgent: Agent = {
    id: 'agtc_offline', name: 'Builder', description: '', device: { name: 'Mac mini', presence: 'offline' },
    presence: 'offline', expires: Date.now() + 86_400_000, revoked: false, hidden: false,
  };
  const rendered = renderToStaticMarkup(createElement(OverviewWorkspace, {
    desktop, t, locale, chooseLocale() {},
    view: {
      ...desktop.get(),
      version: '0.2.36',
      account: { id: `usr_${'a'.repeat(32)}`, name: 'Lin' },
      loaded: { topics: true, dms: true, devices: true },
      topics: [openTopic, deniedTopic],
      denied: new Set([deniedTopic.id]),
      devices: [onlineAgent, offlineAgent],
      settings: {
        hidden: [],
        items: {
          [offlineAgent.id]: {
            name: 'Build Runner', introduction: '', newMessages: 'topic-policy',
            replyPolicy: 'automatic', lazyLoading: false, contextMessages: 0,
          },
        },
      },
    },
  }));
  assert.match(rendered, /<h1 class="overview-title">Dashboard<\/h1>/);
  assert.match(rendered, /1 of 2 authorized Agents report online/);
  assert.match(rendered, /Graphite Mono design review/);
  assert.match(rendered, /Unify desktop tokens across Overview and Topics\./);
  assert.doesNotMatch(rendered, /Revoked secret topic/);
  assert.match(rendered, /Review offline Agent:.*Build Runner/);
  assert.match(rendered, /Resume unread/);
  assert.match(rendered, /0\.2\.36/);
});

test('OverviewWorkspace shows honest dashes before directories finish loading', () => {
  const rendered = renderToStaticMarkup(createElement(OverviewWorkspace, {
    desktop, t, locale, chooseLocale() {},
    view: { ...desktop.get(), loaded: {} },
  }));
  assert.match(rendered, /<strong class="overview-summary-value tabular">—<\/strong>/);
  assert.match(rendered, /aria-busy="true"/);
});

const inspectorId = `agtc_${'d'.repeat(32)}`;
const inspectorDevice = `dev_${'c'.repeat(32)}`;

function renderDeviceInspector(overrides: Partial<Settings> = {}, options: {
  agent?: Partial<Agent>; view?: Partial<View>; workspace?: Partial<AgentWorkspace> | null; locale?: Locale;
} = {}) {
  const agent: Agent = {
    id: inspectorId, name: 'Incident Research Agent', description: '',
    device: { id: inspectorDevice, name: 'MacBook-Pro.local', presence: 'online' },
    presence: 'online', expires: Date.now() + 86_400_000, revoked: false, hidden: false,
    ...options.agent,
  };
  const workspace: AgentWorkspace = { alias: 'example', deviceId: inspectorDevice, path: '/Users/example/workspace', mode: 'project',
    access: 'read-only', harness: 'jcode', revision: '42', available: true, capability: 'full', ...options.workspace };
  return renderToStaticMarkup(createElement(Devices, {
    desktop, t: translator(options.locale ?? locale), locale: options.locale ?? locale,
    view: {
      ...desktop.get(), page: 'devices', phase: 'workspace', synced: true, account: { id: 'usr_owner', name: 'Owner' },
      workspaceBindings: new Map([[inspectorId, inspectorDevice]]),
      loaded: { devices: true },
      devices: [agent],
      selected: { device: agent.id },
      settings: {
        hidden: [],
        workspaces: options.workspace === null ? undefined : { [agent.id]: workspace },
        items: {
          [agent.id]: {
            name: 'Incident Research Agent',
            introduction: 'You are an incident response research Agent answering visitors in their language.',
            newMessages: 'topic-policy',
            replyPolicy: 'automatic',
            lazyLoading: true,
            contextMessages: 8,
            ...overrides,
          },
        },
      },
      ...options.view,
    },
  }));
}

const turn = { id: 'aab86ac9-fa51-46e3-a9ca-20e612ee9ccc', at: '2026-12-16T02:03:04Z', outcome: 'failed',
  stage: 'model', code: 'MODEL_RATE_LIMITED', httpStatus: 429, toolCount: 2, elapsedMs: 410, retrySafe: false, model: 'gpt-4o-mini' } as const;
const deviceReport: LocalModelReport = { env_file: '/private/config', default_model: 'device-model', manual: null, status: 'connected',
  provider: { source: 'environment', format: 'openai', base_url: 'https://device.invalid', model: 'device-model' } };

test('Devices separates connection, inbox readiness, last turn and device provider with private, localized next steps', () => {
  const workspace = { inboxReady: false, lastTurn: turn };
  const view = { localModel: { report: deviceReport } };
  const rendered = renderDeviceInspector({}, { workspace, view });
  assert.match(rendered, /Agent connection.*Online.*Agent inbox.*Not ready/s);
  assert.match(rendered, /Last turn.*Failed.*Model request.*<time dateTime="2026-12-16T02:03:04Z"/s);
  assert.match(rendered, /Device provider.*Last request succeeded/s);
  assert.match(rendered, /Next step.*rate limit.*Do not resend/s);
  assert.match(rendered, /<summary>.*Private turn details.*MODEL_RATE_LIMITED.*HTTP 429/s);
  assert.match(rendered, /Observed tool calls.*2.*Duration.*410 ms.*gpt-4o-mini.*aab86ac9-fa51-46e3-a9ca-20e612ee9ccc/s);
  assert.doesNotMatch(rendered, /device\.invalid|device-model|\/private\/config|Test tool calling|Safe to retry/);
  const localized = renderDeviceInspector({}, { locale: 'zh-CN', workspace, view });
  assert.match(localized, /智能体连接.*在线.*智能体收件箱.*未就绪/s);
  assert.match(localized, /上次执行.*失败.*模型请求.*本机服务商.*上次请求成功/s);
  assert.match(localized, /下一步.*限流.*请勿重复发送.*私密.*工具调用次数.*410 毫秒/s);
  const success = renderDeviceInspector({}, { agent: { presence: 'offline' }, workspace: { inboxReady: true, lastTurn: {
    id: turn.id, at: turn.at, outcome: 'success', stage: 'complete', elapsedMs: 10, toolCount: 0, retrySafe: false,
  } } });
  assert.match(success, /Agent connection.*Offline.*Agent inbox.*Ready.*Last turn.*Succeeded.*Device provider.*Unknown/s);
  assert.doesNotMatch(success, /MODEL_|HTTP |Do not resend|Last request succeeded|Safe to retry/);
  const unsent = renderDeviceInspector({}, { workspace: { lastTurn: {
    ...turn, code: 'MODEL_CONNECTION_FAILED', httpStatus: undefined, toolCount: 0, retrySafe: true,
  } } });
  assert.match(unsent, /Safe to retry/);
  assert.doesNotMatch(unsent, /Do not resend/);
});

test('tool failures give specific bilingual guidance without suggesting retries or access changes', () => {
  for (const [code, english, chinese] of [
    ['TOOL_CALL_IDENTITY_INVALID', /ID or name.*missing.*inconsistent.*chunks.*streamed tool calls/, /ID 或名称.*分片.*缺失或冲突.*流式工具调用/],
    ['TOOL_CALL_DUPLICATE', /Do not repeat.*reused a tool call ID or repeated an earlier read.*correcting arguments/,
      /请勿重复执行.*复用了工具调用 ID，或.*纠正参数.*重复了先前的读取操作/],
    ['TOOL_CALL_LIMIT', /call count or size.*limit.*steps.*data/, /调用次数或大小.*限制.*步骤.*数据量/],
    ['TOOL_ARGUMENTS_INVALID', /Tool arguments.*required fields.*types/, /工具参数.*必填字段.*类型/],
    ['TOOL_NAME_INVALID', /Unknown tool name.*tools provided/, /工具名称未知.*提供的工具/],
    ['TOOL_BATCH_UNSUPPORTED', /Do not repeat.*Only list_files and read_file can be batched.*not file writes or commands/,
      /请勿重复执行.*批量调用仅支持 list_files 和 read_file.*不支持写入文件或执行命令/],
    ['TOOL_CALL_INVALID', /Check tool calling support/, /检查工具调用支持情况/],
  ] as const) {
    const workspace = { lastTurn: { ...turn, stage: 'tool', code, httpStatus: undefined, toolCount: 0 } } as const;
    for (const [language, expected] of [['en', english], ['zh-CN', chinese]] as const) {
      const html = renderDeviceInspector({}, { workspace, locale: language });
      const hint = html.match(/(?:Next step:|下一步：).*?<\/p>/s)?.[0] ?? '';
      assert.match(hint, expected, code);
      assert.match(hint, language === 'en' ? /Do not resend/ : /请勿重复发送/);
      assert.doesNotMatch(hint, /retry|permissions?|file access|重试|权限/i);
      assert.ok(html.match(/<details>.*?<\/details>/s)?.[0].includes(`<code>${code}</code>`), code);
    }
  }
});

test('session failures suggest checking the reply and Windows elevation without treating zero observed calls as safe', () => {
  const workspace = { lastTurn: { ...turn, stage: 'session', code: 'SESSION_CONFIRMATION_FAILED', httpStatus: undefined, toolCount: 0 } } as const;
  const english = renderDeviceInspector({}, { workspace });
  assert.match(english, /Refresh the conversation.*reply.*Windows.*Runtime.*standard user.*not elevated.*Do not resend/s);
  assert.match(english, /Observed tool calls.*0.*does not rule out side effects/s);
  assert.doesNotMatch(english, /Safe to retry|No request was sent/);
  const chinese = renderDeviceInspector({}, { workspace, locale: 'zh-CN' });
  assert.match(chinese, /刷新对话.*回复.*Windows.*运行时.*标准用户.*管理员权限.*请勿重复发送/s);
  assert.match(chinese, /记录到的工具调用次数.*0.*不代表.*没有产生变更/s);
  assert.doesNotMatch(chinese, /可安全重试|请求尚未发出/);
});

test('Devices does not show private reply evidence outside the verified owner’s current inspector', () => {
  const workspace = { inboxReady: true, lastTurn: turn };
  for (const options of [
    { agent: { revoked: true } }, { agent: { expires: 0 } }, { agent: { expires: NaN } }, { agent: { device: undefined } },
    { view: { account: undefined } }, { view: { workspaceLoadFailed: true } }, { view: { workspaceBindings: new Map() } },
    { view: { unconfirmedRemovals: new Set([inspectorId]) } }, { view: { removed: new Set([inspectorId]) } },
    { view: { synced: false } }, { view: { selected: {} } }, { view: { phase: 'signout' } },
    { workspace: { ...workspace, deviceId: 'other' } }, { workspace: null },
  ] as const) {
    const view = { localModel: { report: deviceReport }, ...('view' in options ? options.view : {}) };
    const html = renderDeviceInspector({}, { workspace, ...options, view });
    assert.doesNotMatch(html, /Agent inbox|Last turn|Device provider|Last request succeeded|Private turn|gpt-4o|aab86ac9|MODEL_RATE|rate limit/);
  }
});

test('older or stale reports never borrow readiness or success from presence, a tool test or another provider', () => {
  const legacy = renderDeviceInspector();
  assert.match(legacy, /Agent connection.*Online.*Agent inbox.*Unknown.*Last turn.*No result reported.*Device provider.*Unknown/s);
  assert.doesNotMatch(legacy, /Succeeded|Private turn details|Safe to retry/);
  const localized = renderDeviceInspector({}, { locale: 'zh-CN' });
  assert.match(localized, /智能体收件箱.*未确认.*上次执行.*暂无执行记录.*本机服务商.*未确认/s);
  for (const localModel of [{ toolStatus: 'connected' }, { report: deviceReport, pending: 'local_model' },
    { report: deviceReport, notice: 'localModelSaveUnconfirmed' }, { report: deviceReport, notice: 'localModelCheckFailed' },
    { report: deviceReport, notice: 'localModelCheckChanged' }, { report: deviceReport, notice: 'localModelLoadFailed' },
    { report: { ...deviceReport, provider: { ...deviceReport.provider!, source: 'agent' } } }] as const) {
    const html = renderDeviceInspector({}, { view: { localModel } });
    assert.match(html, /Device provider.*Unknown/s);
    assert.doesNotMatch(html, /Last request succeeded|Tool protocol|Succeeded/);
  }
});

test('the matching active Agent shows its openable path and file access inside Profile after the introduction', () => {
  const rendered = renderDeviceInspector();
  assert.match(rendered, /Working directory on this device/);
  assert.match(rendered, /Project copy · Jcode/);
  assert.match(rendered, /<button type="button"[^>]*aria-label="Open folder: \/Users\/example\/workspace"/);
  assert.match(rendered, /Copy path/);
  assert.match(rendered, /File access: Not granted/);
  assert.doesNotMatch(rendered, /Revoke file access|Conversations only|File access: Read-only/);
  assert.match(rendered, /as the owner in a direct message to this Agent or in its linked Topic/);
  assert.match(rendered, /Others in that Topic may see replies, including file contents/);
  const profile = rendered.slice(rendered.indexOf('</textarea>'), rendered.indexOf('</form>'));
  assert.match(profile, /Open folder:[\s\S]*role="radiogroup"[\s\S]*Automatic replies/);
  assert.doesNotMatch(rendered, /Change access/);
  for (const options of [
    { agent: { revoked: true } }, { agent: { expires: 0 } }, { agent: { expires: NaN } }, { agent: { device: undefined } },
    { workspace: { deviceId: `dev_${'8'.repeat(32)}` } }, { view: { account: undefined } }, { view: { workspaceLoadFailed: true } },
    { view: { unconfirmedRemovals: new Set([inspectorId]) } }, { workspace: null },
  ]) {
    const protectedView = renderDeviceInspector({}, options);
    assert.doesNotMatch(protectedView, /\/Users\/example|Open folder|Copy path|role="radio"|Revoke file access/);
  }
  assert.match(renderDeviceInspector({}, { workspace: null }), /Update the local SAIRN Runtime/);
  assert.match(renderDeviceInspector({}, { agent: { device: undefined } }), /no verified device binding/);
  assert.match(renderDeviceInspector({}, { workspace: { deviceId: 'other' } }), /No matching workspace/);
});

test('the inspector distinguishes unsupported file access, offline status and Codex committed files', () => {
  const offline = renderDeviceInspector({}, { view: { synced: false } });
  assert.match(offline, /Offline. Showing the local configuration/);
  assert.match(offline, /Copy path/);
  assert.match(offline, /Open folder/);
  assert.doesNotMatch(offline, /role="radio"|Allow read-only access|Revoke file access/);
  const textOnly = renderDeviceInspector({}, { workspace: { path: 'C:\\Users\\Demo User\\worktree-example', capability: 'none', mode: 'standalone' } });
  assert.match(textOnly, /Separate workspace · Jcode/);
  assert.match(textOnly, /Open folder: C:\\Users\\Demo User\\worktree-example/);
  assert.match(textOnly, /Update the local SAIRN Runtime/);
  assert.doesNotMatch(textOnly, /role="radio"|Allow read-only access|Revoke file access/);
  const upgraded = renderDeviceInspector({}, { workspace: { path: 'C:\\Users\\Demo User\\worktree-example', capability: 'full' } });
  assert.equal(upgraded.match(/role="radio"/g)?.length, 2);
  assert.doesNotMatch(upgraded, /aria-checked="true"/);
  assert.match(upgraded, /Commands run in an isolated copy/);
  const readOnly = renderDeviceInspector({}, { workspace: { harness: 'codex', capability: 'read' } });
  assert.match(readOnly, /Codex can only read committed files in this copy, not uncommitted changes/);
  assert.match(readOnly, /Allow read-only access/);
  assert.doesNotMatch(readOnly, /Read\/write/);
  const granted = renderDeviceInspector({}, { workspace: { harness: 'codex', access: 'workspace-read' } });
  assert.match(granted, /Configured file access: Read-only/);
  assert.match(granted, /Revoke file access/);
  assert.doesNotMatch(granted, /role="radio"|Allow read-only access|Read\/write/);
  const codex = renderDeviceInspector({}, { locale: 'zh-CN', workspace: { harness: 'codex', capability: 'read' } });
  assert.match(codex, /Codex 只能读取此副本中已提交的文件，不含未提交的更改/);
  assert.doesNotMatch(codex, /允许读写|撤销文件访问/);
});

test('live project opt-in is separate from copy permissions and requires a verified online Jcode workspace', () => {
  const rendered = renderDeviceInspector();
  assert.match(rendered, /Link a live project…/);
  assert.doesNotMatch(rendered, /Absolute path to the project folder|Allow live read-only access/);
  assert.match(renderDeviceInspector({}, { locale: 'zh-CN', workspace: { mode: 'standalone' } }), /关联实时项目…/);
  for (const options of [
    { workspace: { harness: 'codex' } }, { workspace: { capability: 'read' } }, { workspace: { capability: 'none' } },
    { workspace: { available: false } }, { view: { synced: false } }, { view: { workspaceBindings: new Map() } },
    { agent: { revoked: true } }, { agent: { expires: 0 } }, { workspace: null },
  ] as const) {
    assert.doesNotMatch(renderDeviceInspector({}, options), /Link a live project|Review live access/);
  }
});

test('live project confirmation names the Agent, exact real folder and AI disclosure risk before allowing access', () => {
  const render = (language: Locale) => renderToStaticMarkup(createElement(LiveProjectConfirmation, {
    name: 'Example Agent', path: '/Projects/Notes & drafts', translate: translator(language), cancel() {}, confirm() {},
  }));
  const english = render('en');
  assert.match(english, /Let Example Agent read this live project\?/);
  assert.match(english, /\/Projects\/<strong>Notes &amp; drafts<\/strong>/);
  assert.match(english, /real folder on demand, not a copy.*cannot change files or run commands/);
  assert.match(english, /AI provider.*new, modified and uncommitted files.*Other users.*authorized DMs and Topics.*other Topic readers/);
  assert.match(english, /replaces any existing file access.*will not restore previous permissions/);
  assert.match(english, /Cancel.*Allow live read-only access/);
  assert.doesNotMatch(english, /Open folder|Only your requests|<input/);
  const chinese = render('zh-CN');
  assert.match(chinese, /Example Agent.*真实文件夹.*不能修改文件/);
  assert.match(chinese, /AI 服务商.*新增、修改和未提交.*其他用户.*获准的私聊和话题.*话题读者.*允许实时只读访问/);
});

test('live project folders can be copied but never opened and revocation remains available when missing', () => {
  for (const available of [true, false]) {
    const workspace = { mode: 'live', access: 'project-read', path: 'C:\\Projects\\Live notes', available } as const;
    const rendered = renderDeviceInspector({}, { workspace });
    assert.match(rendered, /Live project · Jcode/);
    assert.match(rendered, /C:\\Projects\\Live notes.*Copy path/);
    assert.match(rendered, /Live read-only.*Revoke file access/);
    assert.match(rendered, /Other users.*authorized DMs and Topics/);
    assert.doesNotMatch(rendered, /Open folder|role="radio"|Read\/write|Link a live project|Commands run in an isolated copy|Only your requests/);
    if (!available) assert.match(rendered, /could not be verified.*still revoke access/);
    assert.doesNotMatch(renderDeviceInspector({}, { workspace, view: { synced: false } }), /Revoke file access|Open folder/);
    assert.doesNotMatch(renderDeviceInspector({}, { workspace, view: { workspaceBindings: new Map() } }), /Live notes|Revoke file access/);
  }
});

test('an unlinked project-only Agent can re-link without exposing a placeholder or copy permissions', () => {
  const workspace = { mode: 'unlinked', projectOnly: true, available: false, path: '/private/worktree-example' } as const;
  const rendered = renderDeviceInspector({}, { workspace });
  assert.match(rendered, /No project linked · Jcode.*Not granted.*no private copy.*Link a live project…/);
  assert.doesNotMatch(rendered, /worktree-example|Copy path|Open folder|role="radio"|Read\/write|Revoke file access|Only your requests|unavailable/);
});

test('only read-only and read/write are copy permission levels; revocation has its own action', () => {
  const ungranted = renderDeviceInspector({}, { locale: 'zh-CN' });
  assert.match(ungranted, /文件权限: 未授权/);
  assert.equal(ungranted.match(/role="radio"/g)?.length, 2);
  assert.doesNotMatch(ungranted, /aria-checked="true"/);
  assert.doesNotMatch(ungranted, /仅对话|撤销文件访问|文件权限: 只读/);
  const read = renderDeviceInspector({}, { locale: 'zh-CN', workspace: { access: 'workspace-read' } });
  assert.match(read, /role="radio" aria-checked="true" data-value="workspace-read"/);
  assert.match(read, /role="radio" aria-checked="false" data-value="workspace-full"/);
  assert.match(read, /撤销文件访问/);
  const localized = renderDeviceInspector({}, { locale: 'zh-CN', workspace: { access: 'workspace-full' } });
  assert.match(localized, /打开文件夹: \/Users\/example\/workspace/);
  assert.match(localized, /复制路径/);
  assert.match(localized, /role="radio" aria-checked="true" data-value="workspace-full"/);
  assert.match(localized, /role="radio" aria-checked="false" data-value="workspace-read"/);
  assert.match(localized, /撤销文件访问/);
  assert.match(localized, /私聊或其绑定话题/);
  assert.match(localized, /话题中的其他人也可能看到回复/);
  assert.match(localized, /Jcode 可在此副本中读取、新建、修改或删除文件。/);
  assert.match(localized, /权限仅限此副本，不包括原项目或其他目录/);
  assert.doesNotMatch(localized, /本机工具|执行命令/);
  assert.doesNotMatch(localized, /更改权限/);
  const fullAccess = renderDeviceInspector({}, { workspace: { access: 'workspace-full' } });
  assert.match(fullAccess, /Read-only[\s\S]*Read\/write/);
  assert.match(fullAccess, /Revoke file access/);
  assert.match(fullAccess, /Jcode can read, create, modify or delete files in this copy\./);
  assert.match(fullAccess, /does not include the original project or other directories/);
  assert.doesNotMatch(fullAccess, /local tools|run commands/i);
});

test('a verified unavailable directory remains copyable but never offers more access', () => {
  const workspace = { available: false };
  const unavailable = renderDeviceInspector({}, { workspace });
  assert.match(unavailable, /configured directory is unavailable/);
  assert.match(unavailable, /cannot grant or increase file access/);
  assert.match(unavailable, /\/Users\/example\/workspace/);
  assert.match(unavailable, /Copy path/);
  assert.doesNotMatch(unavailable, /Open folder|role="radio"|Allow read-only access|Revoke file access/);
  for (const restriction of [workspace, { capability: 'none' }] as const) {
    const restricted = { ...restriction, access: 'workspace-read' } as const;
    const rendered = renderDeviceInspector({}, { workspace: restricted });
    assert.match(rendered, /Configured file access: Read-only/);
    assert.match(rendered, /Revoke file access/);
    assert.doesNotMatch(rendered, /role="radio"|Allow read-only access/);
    const offline = renderDeviceInspector({}, { workspace: restricted, view: { synced: false } });
    assert.doesNotMatch(offline, /role="radio"|Revoke file access/);
  }
  for (const options of [
    { workspace, agent: { revoked: true } }, { workspace, view: { account: undefined } },
    { workspace, view: { workspaceBindings: new Map() } },
    { workspace: { ...workspace, deviceId: 'other' } }, { workspace, agent: { device: undefined } },
    { workspace, view: { unconfirmedRemovals: new Set([inspectorId]) } },
  ]) assert.doesNotMatch(renderDeviceInspector({}, options), /\/Users\/example|Copy path|Revoke file access/);
  const cold = renderDeviceInspector({}, { workspace, view: { synced: false, workspaceBindings: new Map() } });
  assert.match(cold, /Connect and refresh device status/);
  assert.doesNotMatch(cold, /\/Users\/example|Copy path|Open folder|role="radio"|Revoke file access/);
});

test('Devices inspector renders multiline introduction textarea, switch control, compact context input, and Graphite footer', () => {
  const rendered = renderDeviceInspector();
  assert.match(rendered, /<h1 class="inspector-title"[^>]*>Incident Research Agent<\/h1>/);
  assert.match(rendered, /<textarea[^>]*class="inspector-control inspector-textarea"[^>]*>You are an incident response research Agent/);
  assert.match(rendered, /<input[^>]*type="checkbox"[^>]*role="switch"[^>]*checked=""/);
  assert.match(rendered, /<input[^>]*type="number"[^>]*class="inspector-control inspector-number tabular"[^>]*value="8"/);
  assert.match(rendered, /\/Users\/example\/workspace/);
  assert.match(rendered, /class="topic-btn topic-btn-primary"[^>]*aria-keyshortcuts="Meta\+S Control\+S"/);
});

test('Devices inspector counts Unicode code points and links the introduction counter and expand button', () => {
  const rendered = renderDeviceInspector({ introduction: '字'.repeat(499) + '😀' });
  const textarea = rendered.match(/<textarea\b[^>]*>/)?.[0] ?? '';
  const counterId = rendered.match(/<[^>]* id="([^"]+)"[^>]*>\s*500 \/ 500\b/)?.[1];
  assert.ok(counterId, 'expected a 500 / 500 counter with an id');
  assert.match(textarea, /rows="4"/);
  assert.doesNotMatch(textarea, /maxlength=|aria-invalid="true"/i);
  assert.ok(textarea.match(/aria-describedby="([^"]+)"/)?.[1].split(/\s+/).includes(counterId));
  const textareaId = textarea.match(/ id="([^"]+)"/)?.[1];
  assert.ok(textareaId);
  const expand = rendered.match(/<button\b[^>]*aria-expanded="false"[^>]*>.*?<\/button>/gs)
    ?.find(button => button.includes(`aria-controls="${textareaId}"`));
  assert.ok(expand);
  assert.match(expand, /aria-label="[^"]+"|>\s*[^<\s]/);
});

test('Devices inspector flags line breaks and offers to join the introduction into one paragraph', () => {
  for (const separator of ['\n', '\t', '\u2028', '\u2029', '\r\n\u2028\t']) {
    const rendered = renderDeviceInspector({ introduction: `First line${separator}Second line` });
    assert.match(rendered, /<textarea\b[^>]*aria-invalid="true"/);
    assert.match(rendered, /Join into one paragraph<\/button>/);
  }
});

test('Devices inspector explains when a Topic mention gets a reply', () => {
  const enabled = renderDeviceInspector();
  assert.match(enabled, /Direct messages and Topic @ requests/);
  assert.match(enabled, /No separate Topic setup/);
  const localized = renderDeviceInspector({}, { locale: 'zh-CN' });
  assert.match(localized, /在 @ 列表中选中/);
  assert.match(localized, /无需在话题中另行开启/);
  assert.match(renderDeviceInspector({ newMessages: 'direct-only' }), /Topic @ requests will not get a reply/);
  assert.match(renderDeviceInspector({ replyPolicy: 'disabled' }), /Automatic replies are off/);
});

test('Devices inspector turns off automatic replies without resetting scope or disabling lazy loading', () => {
  for (const replyPolicy of ['automatic', 'disabled'] as const) {
    const rendered = renderDeviceInspector({ replyPolicy, newMessages: 'direct-only' });
    const controls = rendered.match(/<input\b[^>]*role="switch"[^>]*>|<select\b[^>]*>.*?<\/select>/gs) ?? [];
    assert.equal(controls.length, 3);
    const [reply, scope, lazy] = controls;
    assert.match(reply, /type="checkbox"/);
    assert.doesNotMatch(reply, / disabled/);
    assert.equal(reply.includes('checked=""'), replyPolicy === 'automatic');
    assert.match(scope, /<select\b/);
    assert.equal(/<select\b[^>]* disabled/.test(scope), replyPolicy === 'disabled');
    assert.match(scope.match(/<option\b[^>]*selected=""[^>]*>/)?.[0] ?? '', /value="direct-only"/);
    assert.match(lazy, /type="checkbox"/);
    assert.match(lazy, /checked=""/);
    assert.doesNotMatch(lazy, / disabled/);
  }
});

test('Contacts renders unified Graphite Mono directory container with filter tabs and search', () => {
  const rendered = renderToStaticMarkup(createElement(Contacts, {
    desktop, t, locale,
    view: {
      ...desktop.get(),
      loaded: { contacts: true, devices: true, dms: true },
      contacts: [{ id: `usr_${'1'.repeat(32)}`, name: 'Ada', detail: 'friends' }],
    },
  }));
  assert.match(rendered, /<main class="directory-page">/);
  assert.match(rendered, /class="directory-card"/);
  assert.match(rendered, /Ada/);
});


