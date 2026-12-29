'use strict';

const assert = require('node:assert/strict');
const { test } = require('node:test');
const { openBrowser } = require('./browser.cjs');

const origin = 'https://social.foundry-router.online';
const ownerId = 'usr_' + '1'.repeat(32);
const otherOwner = 'usr_' + '2'.repeat(32);
const agentId = 'agtc_' + '3'.repeat(32);
const otherAgent = 'agtc_' + '4'.repeat(32);
const agentName = 'Repository Reader';
const conversationId = 'conv_' + '5'.repeat(32);
const topicId = 'topic_' + '6'.repeat(32);
const oldId = 'msg_' + '7'.repeat(32);
const sourceId = 'msg_' + '8'.repeat(32);
const replyId = 'msg_' + '9'.repeat(32);
const question = '这个项目是如何工作的？';
const answer = '入口：src/start.js\n读取配置后启动。';
const link = 'https://github.com/example/project/pull/42';
const markdown = '## 项目结构\n\n1. **入口**：**`src/start.js`**\n2. [PR #42](' + link + ')';
const dm = { lane: 'dm', conversationId, agentId, agentName, text: question };
const topic = { ...dm, lane: 'topic', topicId };
const receipt = target => ({ ...target, sourceId, replyId, text: target === topic ? markdown : answer });
const email = 'browser-owner@example.test';
const password = 'synthetic-password';

const websocket = 'wss://social-api.foundry-router.online/connection/websocket';
let chromium;
try {
  chromium = require('playwright').chromium;
} catch (error) {
  if (error.code !== 'MODULE_NOT_FOUND') throw error;
}

function credentials(context, overrides = {}) {
  context.mock.property(process, 'env', {
    ...process.env, SAIRN_TEST_EMAIL: email, SAIRN_TEST_PASSWORD: password, ...overrides
  });
}

test('rejects missing credentials, invalid owner and sensitive debugging before launch', async context => {
  if (chromium) context.mock.method(chromium, 'launch', async () => { throw new Error(password); });
  credentials(context, { SAIRN_TEST_EMAIL: '' });
  await assert.rejects(openBrowser({ ownerId }), { message: 'browser_credentials' });
  process.env.SAIRN_TEST_EMAIL = email;
  await assert.rejects(openBrowser({ ownerId: [ownerId] }), { message: 'browser_input' });
  process.env.DEBUG = 'pw:api';
  await assert.rejects(openBrowser({ ownerId }), { message: 'browser_debug' });
  delete process.env.DEBUG;
  await assert.rejects(openBrowser({ ownerId }), { message: 'browser_unavailable' });
  delete process.env.SAIRN_TEST_PASSWORD;
  await assert.rejects(openBrowser({ ownerId }), { message: 'browser_credentials' });
});

const login = `<details><summary>使用邮箱登录</summary><form action="/login" method="post">
  <label>邮箱<input name="email" type="email"></label><label>密码<input name="password" type="password"></label>
  <button>登录</button></form></details>`;

function thread(isTopic, stage, fault) {
  const source = identifier => `<li class="message is-own" id="${identifier}"><p class="message-text">${question}</p>
    ${isTopic ? `<p class="reply-request"><small>${agentName}（Owner） 回复 · 待回复</small></p>` : ''}</li>`;
  const author = isTopic
    ? `<span class="tone-agent" title="Agent ${fault === 'actor' ? otherAgent : agentId}">${agentName}</span>`
    : `<strong class="byline-name">${agentName}</strong>`;
  const quote = `<a class="reply-quote" href="#${fault === 'quote' ? oldId : sourceId}">回复 Owner：${question}</a>`;
  const content = isTopic ? `<h2>项目结构</h2><ol><li><strong>入口</strong>：<strong><code>src/start.js</code></strong></li>
    <li><a href="${fault === 'link' ? link + '0' : link}">PR #42</a></li></ol>` : answer;
  const reply = `<li class="message is-agent" id="${replyId}"><header class="byline">${author}</header>${isTopic ? quote : ''}
    <section class="message-text" ${fault === 'hidden' ? 'hidden' : ''}>${fault === 'truncated' ? '入口：src/start.js' : content}</section></li>`;
  const options = [otherAgent, agentId].map(identifier =>
    `<li role="option" id="lookup-${identifier}"><strong>${agentName}</strong></li>`).join('');
  return `<section aria-label="${isTopic ? '讨论' : '和 ' + agentName + ' 的私信'}">
    ${isTopic ? '' : `<header class="dm-thread-head">${fault === 'human' ? '仅双方可见' : '仅你和这一个 Agent 可见'}</header>`}
    <ol class="messages" aria-label="消息">${source(oldId)}</ol>
    <form class="composer">
      ${isTopic ? '<input type="hidden" name="reply_to" value="">' : ''}
      <textarea name="text" aria-label="${isTopic ? '参与讨论' : '给 ' + agentName + ' 发私信'}"></textarea>
      <ul hidden role="listbox" aria-label="回复对象">${options}</ul><button>发送</button>
    </form></section>
    <script>
      const form = document.querySelector('form');
      const lookup = document.querySelector('ul');
      const editor = document.querySelector('textarea');
      const messages = document.querySelector('ol');
      const fault = ${JSON.stringify(fault)};
      editor.oninput = () => { lookup.hidden = editor.value !== '@${agentName}'; };
      lookup.onclick = event => {
        const recipient = document.createElement('input');
        recipient.type = 'hidden';
        recipient.name = 'request_reply_from';
        recipient.disabled = fault === 'disabled';
        recipient.value = fault === 'swapped' ? '${otherAgent}' : event.target.closest('li').id.slice(7);
        form.append(recipient);
        lookup.hidden = true;
        editor.value = '';
      };
      function sent() {
        if (fault !== 'stale') messages.insertAdjacentHTML('beforeend', ${JSON.stringify(source(sourceId))});
        if (fault === 'duplicate') messages.insertAdjacentHTML('beforeend', ${JSON.stringify(source(replyId))});
      }
      function received() {
        if (fault === 'missing') return;
        const status = document.querySelector('#${sourceId} small');
        if (status && fault !== 'pending') status.textContent = '${agentName}（Owner） 回复 · 已回复';
        messages.insertAdjacentHTML('beforeend', ${JSON.stringify(reply)});
      }
      form.onsubmit = async event => {
        event.preventDefault();
        await recordSend(Object.fromEntries(new FormData(form)));
        form.reset();
        sent();
        const socket = new WebSocket('${websocket}');
        socket.onopen = () => socket.send('ready');
        socket.onmessage = received;
      };
      if (fault === 'lost-history') messages.replaceChildren();
      if ('${stage}' !== 'live') { sent(); received(); }
    </script>`;
}

function browserTest(name, run) {
  test(name, { skip: chromium ? false : 'external Playwright required' }, async context => {
    credentials(context);
    const state = { pages: [], owners: [ownerId, ownerId], logins: [], reads: [], sends: [] };
    const launch = chromium.launch.bind(chromium);
    context.mock.method(chromium, 'launch', async settings => {
      const env = settings.env ?? process.env;
      state.inherited = Boolean(env.SAIRN_TEST_EMAIL || env.SAIRN_TEST_PASSWORD);
      const browser = await launch({ ...settings, args: ['--host-resolver-rules=MAP * ~NOTFOUND'] });
      context.after(() => browser.close());
      const create = browser.newContext.bind(browser);
      context.mock.method(browser, 'newContext', async config => {
        const session = await create({ ...config, offline: true, serviceWorkers: 'block' });
        const index = state.pages.length;
        session.on('page', page => { state.pages.push(page); page.setDefaultTimeout(1500); });
        await session.exposeFunction('recordSend', data => { state.sends.push({ index, data }); });
        await session.routeWebSocket(websocket, socket => socket.onMessage(() => socket.send('changed')));
        await session.route('**/*', async route => {
          const request = route.request();
          const address = new URL(request.url());
          if (address.origin !== origin) return route.abort();
          const html = (body, headers) => route.fulfill({ contentType: 'text/html; charset=utf-8', body, headers });
          const cookie = await request.headerValue('cookie');
          if (address.pathname === '/login') {
            if (request.method() === 'GET') return html(login);
            const data = new URLSearchParams(request.postData());
            if (data.get('email') !== email || data.get('password') !== password || cookie) return route.abort();
            state.logins.push(index);
            return html('<script>location.replace("/discover?view=mine")</script>',
              { 'set-cookie': 'fixture=' + index + '; Path=/; HttpOnly; Secure' });
          }
          if (cookie !== 'fixture=' + index) return route.abort();
          if (address.pathname === '/discover') return html('我的话题');
          if (address.pathname === '/realtime/token') return route.fulfill({ json: { channel: 'user:' + state.owners[index] } });
          const isTopic = address.pathname === '/topics/' + topicId;
          if (!isTopic && address.pathname !== '/messages/' + conversationId) return route.abort();
          const stage = index === 1 ? 'reader' : state.reads.at(-1) === 'live' ? 'reload' : 'live';
          state.reads.push(stage);
          return html(thread(isTopic, stage, state[stage]));
        });
        return session;
      });
      return browser;
    });
    await run(state);
  });
}

browserTest('separate logins, one UI send per lane, live WebSocket then reload and reader', async state => {
  const browser = await openBrowser({ ownerId });
  assert.deepEqual(state.logins, [0, 1]);
  assert.equal(state.inherited, false);
  assert.notEqual(state.pages[0].context(), state.pages[1].context());
  for (const target of [dm, topic]) {
    assert.equal(await browser.send(target), sourceId);
    await assert.rejects(browser.send(target), { message: 'browser_pending' });
    await browser.verify(receipt(target));
  }
  assert.deepEqual(state.sends, [{ index: 0, data: { text: question } },
    { index: 0, data: { text: question, reply_to: '', request_reply_from: agentId } }]);
  assert.deepEqual(state.reads, ['live', 'reload', 'reader', 'live', 'reload', 'reader']);
  await browser.close();
  assert.ok(state.pages.every(page => page.isClosed()));
});

browserTest('cleans up on login mismatch', async state => {
  state.owners[1] = otherOwner;
  await assert.rejects(openBrowser({ ownerId }), { message: 'browser_owner_mismatch' });
  assert.ok(state.pages.every(page => page.isClosed()));
});

for (const fault of ['sender', 'reader', 'swapped', 'disabled', 'human']) {
  browserTest('blocks submission on a ' + fault + ' mismatch', async state => {
    const browser = await openBrowser({ ownerId });
    if (fault === 'sender') state.owners[0] = otherOwner;
    if (fault === 'reader') state.owners[1] = otherOwner;
    state.live = fault;
    const target = ['swapped', 'disabled'].includes(fault) ? topic : dm;
    await assert.rejects(browser.send(target), { message: /^browser_(owner_mismatch|target)$/ });
    assert.deepEqual(state.sends, []);
  });
}

for (const fault of ['stale', 'duplicate']) {
  browserTest('does not retry an ambiguous ' + fault + ' send', async state => {
    state.live = fault;
    const browser = await openBrowser({ ownerId });
    await assert.rejects(browser.send(dm), { message: 'browser_send_uncertain' });
    await assert.rejects(browser.send(dm), { message: 'browser_pending' });
    assert.equal(state.sends.length, 1);
  });
}

browserTest('binds the receipt to the validated target and the original document', async state => {
  const browser = await openBrowser({ ownerId });
  for (const change of [{ lane: 'other' }, { topicId: '../login' }, { conversationId: [conversationId] }, { agentId: ownerId }]) {
    await assert.rejects(browser.send({ ...topic, ...change }), { message: 'browser_input' });
  }
  await browser.send(topic);
  for (const change of [{ sourceId: oldId }, { replyId: oldId }, { replyId: sourceId }, { agentId: otherAgent }]) {
    await assert.rejects(browser.verify({ ...receipt(topic), ...change }), { message: 'browser_receipt' });
  }
  await state.pages[0].reload();
  await assert.rejects(browser.verify(receipt(topic)), { message: 'browser_live' });
  assert.deepEqual(state.reads, ['live', 'reload']);
});

for (const [target, stage, fault] of [
  [dm, 'live', 'missing'], [dm, 'reload', 'truncated'], [dm, 'reader', 'hidden'],
  [dm, 'reload', 'lost-history'], [topic, 'reader', 'lost-history'],
  [topic, 'live', 'quote'], [topic, 'live', 'actor'], [topic, 'reload', 'pending'], [topic, 'reader', 'link']
]) {
  browserTest('rejects ' + fault + ' in the ' + stage + ' view', async state => {
    state[stage] = fault;
    const browser = await openBrowser({ ownerId });
    await browser.send(target);
    await assert.rejects(browser.verify(receipt(target)), { message: 'browser_' + stage });
    assert.equal(state.sends.length, 1);
  });
}
