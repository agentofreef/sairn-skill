import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createElement, createRef } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { Conversations, lastVisibleSequence } from '../src/conversation';
import { Devices } from '../src/directory';
import { LocalModel } from '../src/local-model';
import { translator } from '../src/locale';
import type { Agent, LocalModelReport, Message, Room } from '../src/model';
import { Desktop } from '../src/state';
import { Topics } from '../src/topics';
import { Action, Mark } from '../src/ui';

const desktop = new Desktop(async () => { throw new Error('Unexpected IPC from static UI'); });
const locale = 'en';
const t = translator(locale);

test('Devices opens a localized local model panel with a blank credential field', () => {
  const view = { ...desktop.get(), phase: 'workspace', page: 'devices' } as const;
  assert.match(renderToStaticMarkup(createElement(Devices, { desktop, t, locale, view })), /Local model/);
  const provider = { source: 'desktop', format: 'anthropic', base_url: 'https://provider.invalid', model: 'fixture-model' } as const;
  const report: LocalModelReport = { env_file: '/private/jcode.env', default_model: null, manual: provider, provider, status: 'unverified' };
  const rendered = renderToStaticMarkup(createElement(LocalModel, {
    desktop, view: { ...view, localModel: { report } }, t: translator('zh-CN'), heading: createRef<HTMLHeadingElement>(), onBack() {},
  }));
  assert.match(rendered, /本地模型/);
  assert.match(rendered, /手动（桌面端）/);
  assert.match(rendered, /<dd>https:\/\/provider\.invalid<\/dd>/);
  assert.match(rendered, /fixture-model/);
  assert.match(rendered, /默认模型/);
  assert.match(rendered, /请输入此服务商支持的模型名称/);
  assert.match(rendered, /尚未测试/);
  assert.match(rendered, /测试连接/);
  assert.match(rendered.match(/<input\b[^>]*type="password"[^>]*>/)?.[0] ?? '', /value=""/);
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
    quote: true, date: 0, text: 'Original Inbox request' };
  const thread = { room, description: '', rows: [], activities: [], head: 30, focus };
  const view = { ...desktop.get(), topics: [room], selected: { topic: room.id },
    topicViews: { [room.id]: { [focus.id]: { page: thread, fresh: thread } } } };
  const ordinary = renderToStaticMarkup(createElement(Topics, { desktop, t, locale, view }));
  const fromInbox = renderToStaticMarkup(createElement(Topics, { desktop, t, locale,
    view: { ...view, inboxSource: { topic: room.id, id: focus.id, state: 'ready' } } }));
  assert.doesNotMatch(ordinary, /Original Inbox request|Back to Inbox/);
  assert.match(fromInbox, /Back to Inbox/);
  assert.match(fromInbox, /Original Inbox request/);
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
