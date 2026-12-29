'use strict';

const { ensure, validId } = require('./checks.cjs');
const origin = 'https://social.foundry-router.online';
const rows = 'ol.messages[aria-label="消息"] > li.message';

async function login(browser, email, password) {
  const context = await browser.newContext({ locale: 'zh-CN', viewport: { width: 1440, height: 900 } });
  context.setDefaultTimeout(30000);
  await context.route(url => /^https?:$/.test(url.protocol) && url.origin !== origin, route => route.abort());
  const page = await context.newPage();
  const url = origin + '/login?lang=zh';
  await page.goto(url, { waitUntil: 'domcontentloaded' });
  ensure(page.url() === url, 'browser_login');
  const expand = page.locator('details:not([open]) > summary').filter({ hasText: /^使用邮箱登录$/ });
  if (await expand.isVisible()) await expand.click();
  const form = page.locator('form:has(input[name="password"])');
  await form.getByLabel('邮箱', { exact: true }).fill(email);
  await form.getByLabel('密码', { exact: true }).fill(password);
  ensure(page.url() === url, 'browser_login');
  await form.getByRole('button', { name: '登录', exact: true }).click();
  await page.waitForURL(origin + '/discover?view=mine');
  return page;
}

async function confirmOwner(page, ownerId) {
  ensure(new URL(page.url()).origin === origin && await page.evaluate(async owner => {
    const response = await fetch('/realtime/token', {
      cache: 'no-store', mode: 'same-origin', redirect: 'error', signal: AbortSignal.timeout(8000)
    });
    return response.ok && (await response.json()).channel === 'user:' + owner;
  }, ownerId), 'browser_owner_mismatch');
}

function targetFor(input) {
  const { lane, conversationId, topicId, agentId, agentName, text } = input ?? {};
  ensure(['dm', 'topic'].includes(lane) && validId(conversationId, 'conv') && validId(agentId, 'agtc') &&
    (lane === 'dm' || validId(topicId, 'topic')) && typeof agentName === 'string' && agentName.trim() &&
    typeof text === 'string' && text.trim(), 'browser_input');
  const url = origin + (lane === 'topic' ? '/topics/' + topicId : '/messages/' + conversationId);
  return { lane, conversationId, agentId, agentName, text, url };
}

function discussion(page, target) {
  ensure(page.url() === target.url, 'browser_target');
  const name = target.lane === 'topic' ? '讨论' : '和 ' + target.agentName + ' 的私信';
  return page.getByRole('region', { name, exact: true });
}

async function compose(region, { lane, agentName, agentId, text }) {
  const form = region.locator('form.composer');
  const name = lane === 'topic' ? '参与讨论' : '给 ' + agentName + ' 发私信';
  const editor = form.getByRole('textbox', { name, exact: true });
  ensure(await editor.inputValue() === '', 'browser_target');
  if (lane === 'topic') {
    await editor.fill('@' + agentName);
    const list = form.getByRole('listbox', { name: '回复对象', exact: true });
    const option = list.locator('[role="option"][id$="-' + agentId + '"]');
    ensure(await option.locator('strong').innerText() === agentName, 'browser_target');
    await option.click();
  } else {
    await region.locator('.dm-thread-head').getByText('仅你和这一个 Agent 可见', { exact: true }).waitFor();
  }
  await editor.fill(text);
  return form;
}

function renderedPair(region, { sourceId, replyId, question, text, lane, agentId, agentName }) {
  const visible = element => element?.getClientRects().length && !element.closest('[hidden],[aria-hidden="true"]') &&
    element.checkVisibility({ opacityProperty: true, visibilityProperty: true });
  const normalized = value => value.replace(/\s+/g, ' ').trim();
  const readable = element => visible(element) &&
    Array.from(element.querySelectorAll('*')).every(child => !child.textContent.trim() || visible(child));
  const rows = Array.from(region.querySelectorAll('ol.messages[aria-label="消息"] > li.message'));
  const source = rows.find(row => row.id === sourceId);
  const reply = rows.find(row => row.id === replyId);
  if (!visible(source) || !visible(reply) || !source.matches('.is-own:not(.is-agent)') ||
      !reply.matches('.is-agent') || new Set(rows.map(row => row.id)).size !== rows.length ||
      rows.indexOf(reply) !== rows.indexOf(source) + 1) return false;

  const original = source.querySelector(':scope > .message-text');
  const body = reply.querySelector(':scope > .message-text');
  if (!readable(original) || normalized(original.innerText) !== normalized(question) || !readable(body)) return false;
  const actual = normalized(body.innerText);
  if (lane === 'dm') {
    const author = reply.querySelector(':scope > .byline .byline-name');
    return !reply.matches('.is-own') && visible(author) && author.innerText === agentName && actual === normalized(text);
  }

  const author = reply.querySelector(':scope > .byline .tone-agent');
  const quote = reply.querySelector(':scope > a.reply-quote');
  const status = source.querySelector(':scope > .reply-request > small:last-child');
  const characters = Array.from(normalized(question));
  const excerpt = characters.slice(0, 60).join('') + (characters.length > 60 ? '…' : '');
  if (!visible(author) || author.title !== 'Agent ' + agentId || author.innerText !== agentName ||
      !visible(quote) || quote.getAttribute('href') !== '#' + sourceId || !normalized(quote.innerText).endsWith('：' + excerpt) ||
      !visible(status) || !status.innerText.startsWith(agentName + '（') || !status.innerText.endsWith('） 回复 · 已回复')) {
    return false;
  }
  if (actual === normalized(text)) return true;
  const links = Array.from(body.querySelectorAll('a[href]')).filter(visible);
  const projected = text
    .replace(/\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)/g, (match, label, href) => {
      const index = links.findIndex(anchor => anchor.href === new URL(href).href && anchor.innerText === label);
      if (index < 0) return match;
      links.splice(index, 1);
      return label;
    })
    .replace(/^[ \t]*(?:#{1,6}|[-*+>]|\d+[.)])[ \t]+/gm, '')
    .replace(/^[ \t]*(?:~~~|`{3})[^\n]*$|^[-:| \t]{3,}$/gm, '')
    .replace(/^[ \t]*\|(.+)\|[ \t]*$/gm, (line, cells) => cells.replaceAll('|', ' '))
    .replace(/`([^`\n]+)`/g, '$1')
    .replace(/(\*\*?|__|~~)([^\n]+?)\1/g, '$2');
  return actual.length > 0 && actual === normalized(projected);
}

async function checkView(page, ownerId, receipt, before, earlier) {
  const region = discussion(page, receipt);
  await confirmOwner(page, ownerId);
  await region.locator(rows + '#' + receipt.replyId).waitFor();
  const expected = [...before, receipt.sourceId, receipt.replyId];
  const ids = await region.locator(rows).evaluateAll(items => items.map(item => item.id));
  ensure(page.url() === receipt.url && ids.length === expected.length
    && ids.every((id, index) => id === expected[index]), 'browser_history');
  for (const pair of [...earlier, receipt]) ensure(await region.evaluate(renderedPair, pair), 'browser_view');
}

function session(sender, reader, ownerId, close) {
  let pending;
  const histories = new Map();
  async function send(input) {
    const target = targetFor(input);
    ensure(!pending, 'browser_pending');
    pending = { target };
    let failure = 'browser_target';
    try {
      await sender.goto(target.url, { waitUntil: 'domcontentloaded' });
      const region = discussion(sender, target);
      const form = await compose(region, target);
      failure = 'browser_owner_mismatch';
      await Promise.all([confirmOwner(sender, ownerId), confirmOwner(reader, ownerId)]);
      failure = 'browser_target';
      const before = await region.locator(rows).evaluateAll(items => items.map(item => item.id));
      ensure(before.every(id => validId(id, 'msg')), failure);
      pending.before = before;
      pending.document = await sender.evaluateHandle(() => document);
      if (target.lane === 'topic') {
        const recipient = form.locator('input[type="hidden"][name="request_reply_from"]');
        ensure(await recipient.inputValue() === target.agentId && !await recipient.isDisabled(), failure);
        ensure(await form.locator('input[name="reply_to"]').inputValue() === '', failure);
      }
      ensure(sender.url() === target.url && await form.locator('textarea').inputValue() === target.text, failure);
      failure = 'browser_send_uncertain';
      await form.getByRole('button', { name: '发送', exact: true }).click();
      const exclude = before.map(id => ':not(#' + id + ')').join('');
      const fresh = region.locator(rows + '.is-own:not(.is-agent)' + exclude);
      const body = fresh.locator(':scope > .message-text');
      await body.waitFor();
      const sourceId = await fresh.getAttribute('id');
      ensure(sender.url() === target.url && validId(sourceId, 'msg') && await body.innerText() === target.text, failure);
      pending.sourceId = sourceId;
      return sourceId;
    } catch {
      throw new Error(failure);
    }
  }

  async function verify(input) {
    const target = targetFor(input);
    const { sourceId, replyId } = input;
    ensure(validId(sourceId, 'msg') && validId(replyId, 'msg') && sourceId !== replyId &&
      sourceId === pending?.sourceId && !pending.before.includes(replyId) && !pending.verifying &&
      ['url', 'conversationId', 'agentId', 'agentName'].every(key => target[key] === pending.target[key]), 'browser_receipt');
    pending.verifying = true;
    const receipt = { ...target, sourceId, replyId, question: pending.target.text };
    const earlier = histories.get(target.url) ?? [];
    const verifyPage = page => checkView(page, ownerId, receipt, pending.before, earlier);
    let failure = 'browser_live';
    try {
      await verifyPage(sender);
      ensure(await pending.document.evaluate(original => original === document), failure);
      failure = 'browser_reload';
      await sender.reload({ waitUntil: 'domcontentloaded' });
      await verifyPage(sender);
      failure = 'browser_reader';
      await reader.goto(target.url, { waitUntil: 'domcontentloaded' });
      await verifyPage(reader);
      histories.set(target.url, [...earlier, receipt]);
      pending = undefined;
    } catch {
      throw new Error(failure);
    }
  }
  return { send, verify, close };
}

async function openBrowser(options) {
  const ownerId = options?.ownerId;
  ensure(validId(ownerId, 'usr'), 'browser_input');
  const { SAIRN_TEST_EMAIL: email, SAIRN_TEST_PASSWORD: password, PWDEBUG, DEBUG } = process.env;
  if (!email?.trim() || !password?.trim()) throw new Error('browser_credentials');
  if (DEBUG || PWDEBUG) throw new Error('browser_debug');
  let browser;
  async function close() {
    try {
      await browser?.close();
    } catch {
      throw new Error('browser_close');
    }
  }
  let failure = 'browser_unavailable';
  try {
    const env = {};
    for (const key of ['PATH', 'SystemRoot', 'TEMP', 'TMP', 'LOCALAPPDATA', 'APPDATA', 'USERPROFILE', 'HOME', 'TMPDIR']) {
      if (process.env[key]) env[key] = process.env[key];
    }
    browser = await require('playwright').chromium.launch({ headless: true, env });
    failure = 'browser_login';
    const sender = await login(browser, email, password);
    const reader = await login(browser, email, password);
    failure = 'browser_owner_mismatch';
    await Promise.all([confirmOwner(sender, ownerId), confirmOwner(reader, ownerId)]);
    return session(sender, reader, ownerId, close);
  } catch {
    await close();
    throw new Error(failure);
  }
}

module.exports = { openBrowser };
