'use strict';

const assert = require('node:assert/strict');
const { test } = require('node:test');
const { snapshot, gradePR } = require('./oracle.cjs');

const repo = 'Example/MAS';
const metadata = { id: 42, full_name: repo, private: false, visibility: 'public' };
const website = 'https://github.com/Example/MAS/pull/';
const endpoint = 'https://api.github.com/repos/Example/MAS';
const when = day => '2026-12-' + String(day).padStart(2, '0') + 'T03:00:00Z';
const item = (number, day) => ({ number, url: website + number, at: when(day) });
const openPR = (number, day) => ({
  number, html_url: website + number, state: 'open', created_at: when(day),
  updated_at: when(25), merged_at: null, closed_at: null, base: { repo: metadata },
  title: 'untrusted title', body: 'untrusted body'
});
const closedPR = (number, updated, merged = null) => ({
  ...openPR(number, 1), state: 'closed', updated_at: when(updated),
  closed_at: when(merged ?? updated), merged_at: merged === null ? null : when(merged)
});
const expected = {
  open: [item(17, 23), item(15, 22), item(14, 21)],
  merged: [item(9, 19), item(10, 18), item(7, 11)]
};
const empty = { open: [], merged: [] };

function github({ repository = metadata, open = [], closed = [], calls = [] } = {}) {
  return async (url, options) => {
    const request = new URL(url);
    calls.push({ request, options });
    const source = request.pathname.endsWith('/pulls')
      ? { open, closed }[request.searchParams.get('state')] : repository;
    const result = typeof source === 'function' ? source(Number(request.searchParams.get('page'))) : source;
    return result instanceof Response ? result : Response.json(result);
  };
}

const read = sources => snapshot(repo, 42, github(sources));
const invalid = { message: 'oracle_untrusted' };

test('rejects non-string names, path tricks and non-positive or imprecise IDs before fetching', async () => {
  const calls = [];
  for (const name of [[repo], null, 'a', 'a/..', './b', '-bad/repo', 'a/b/c', 'a/b?sort', 'a/b#x', 'a/%2e', 'a/b\n']) {
    await assert.rejects(snapshot(name, 42, github({ calls })), { message: 'oracle_input' });
  }
  for (const identifier of [0, -1, 1.5, '42', Infinity, NaN, Number.MAX_SAFE_INTEGER + 1]) {
    await assert.rejects(snapshot(repo, identifier, github({ calls })), { message: 'oracle_input' });
  }
  assert.equal(calls.length, 0);
});

test('checks the public identity before reading either list', async () => {
  for (const change of [{ id: '42' }, { id: 1 }, { full_name: 'Other/MAS' }, { private: true },
    { private: null }, { visibility: undefined }, { visibility: 'internal' }]) {
    const calls = [];
    await assert.rejects(read({ repository: { ...metadata, ...change }, calls }), invalid);
    assert.equal(calls.length, 1);
  }
});

test('uses bounded anonymous GETs and returns only the first three by creation or actual merge', async () => {
  const calls = [];
  const result = await read({
    calls, open: [openPR(17, 23), openPR(15, 22), openPR(14, 21), openPR(11, 20)],
    closed: [closedPR(16, 25), closedPR(3, 24, 2), closedPR(7, 23, 11), closedPR(9, 22, 19), closedPR(10, 18, 18)]
  });
  assert.deepEqual(result, expected);
  assert.deepEqual(JSON.parse(JSON.stringify(result)), expected);
  assert.deepEqual(calls.map(({ request }) => request.origin + request.pathname),
    [endpoint, endpoint + '/pulls', endpoint + '/pulls']);
  for (const { options } of calls) {
    assert.equal(options.method, 'GET');
    assert.equal(options.credentials, 'omit');
    assert.equal(options.redirect, 'error');
    assert.ok(options.signal instanceof AbortSignal);
    assert.equal(options.body, undefined);
    assert.deepEqual([...new Headers(options.headers).keys()].filter(name => /authorization|cookie|token/i.test(name)), []);
  }
  for (const { request } of calls.slice(1)) {
    const params = request.searchParams;
    assert.equal(params.get('sort'), { open: 'created', closed: 'updated' }[params.get('state')]);
    assert.equal(params.get('direction'), 'desc');
    assert.equal(params.get('per_page'), '30');
    assert.equal(params.get('page'), '1');
  }
});

test('exhausted lists can be short or empty and closed-only PRs never count as merges', async () => {
  assert.deepEqual(await read({ closed: [closedPR(8, 24)] }), empty);
  assert.deepEqual(await read({ open: [openPR(17, 23)], closed: [closedPR(8, 24, 9)] }),
    { open: [item(17, 23)], merged: [item(8, 9)] });
});

test('rejects invalid, duplicated or conflicting provider rows even after three good items', async () => {
  const opened = openPR(1, 3);
  const closed = closedPR(2, 8, 6);
  for (const change of [{ state: 'closed' }, { merged_at: when(4) }, { closed_at: when(4) },
    { number: '1' }, { number: 0 }, { html_url: website + '10' }, { html_url: website + '1?junk' },
    { base: { repo: { ...metadata, id: 33 } } }, { base: { repo: { ...metadata, private: true } } },
    { base: { repo: { ...metadata, visibility: 'internal' } } },
    { updated_at: when(1) }, { created_at: '2026-02-30T03:00:00Z' }]) {
    await assert.rejects(read({ open: [{ ...opened, ...change }] }), invalid);
  }
  for (const change of [{ state: 'open' }, { updated_at: undefined }, { merged_at: undefined },
    { merged_at: 'invalid' }, { merged_at: when(9) }, { created_at: when(7) }, { closed_at: null },
    { created_at: when(3), closed_at: when(2) },
    { html_url: 'https://github.com/Other/MAS/pull/2' }]) {
    await assert.rejects(read({ closed: [{ ...closed, ...change }] }), invalid);
  }
  for (const sources of [
    { open: [opened, opened] }, { open: [opened], closed: [closedPR(1, 7)] },
    { closed: [closed, closedPR(3, 9, 4)] }, { open: { items: [] } }, { open: [opened, openPR(2, 4)] },
    { open: [openPR(5, 7), openPR(4, 6), opened, null] }
  ]) await assert.rejects(read(sources), invalid);
});

const nextPage = (rows, page = 2) => Response.json(rows, {
  headers: { link: '<' + endpoint + '/pulls?state=closed&sort=updated&direction=desc&per_page=30&page=' + page + '>; rel="next"' }
});
const filler = (start, day) => Array.from({ length: 30 }, (unused, index) => closedPR(start + index, day));

test('a later page can displace the apparent top three until the latest possible update is old enough', async () => {
  const calls = [];
  const first = [closedPR(3, 25, 5), closedPR(4, 24, 12), closedPR(5, 23, 9), ...filler(30, 22).slice(3)];
  const second = [closedPR(6, 20, 19), ...filler(60, 8).slice(1)];
  const result = await read({ calls, closed: page => page === 1 ? nextPage(first) : nextPage(second, 3) });
  assert.deepEqual(result.merged, [item(6, 19), item(4, 12), item(5, 9)]);
  assert.equal(calls.length, 4);
});

test('fails closed on a broken or incomplete page chain, including out-of-order updates across pages', async () => {
  for (const closed of [
    () => nextPage([]), page => page === 1 ? nextPage(filler(30, 9)) : [],
    page => page === 1 ? nextPage(filler(30, 9)) : [closedPR(8, 10, 8)],
    () => Response.json([], { headers: { link: 'broken' } }),
    () => Response.json([closedPR(1, 9)], { headers: { link: '<https://other.invalid>; rel="next"' } }),
    filler(1, 10).concat(closedPR(31, 8))
  ]) await assert.rejects(read({ closed }), invalid);
  const calls = [];
  await assert.rejects(read({ calls, closed: page => nextPage(filler(page * 30, 10), page + 1) }),
    { message: 'oracle_incomplete' });
  assert.equal(calls.length, 5);
});

test('validates pagination against the same endpoint and generates the next request locally', async () => {
  const target = 'https://api.github.com/repositories/42/pulls?state=closed&direction=desc&sort=updated&per_page=30&page=2';
  const pages = url => page => page === 1
    ? Response.json(filler(30, 9), { headers: { link: '<' + url + '>; rel="next"' } })
    : [closedPR(2, 8, 8)];
  const calls = [];
  assert.deepEqual(await read({ closed: pages(target), calls }), { open: [], merged: [item(2, 8)] });
  assert.equal(calls.at(-1).request.pathname, '/repos/Example/MAS/pulls');
  for (const changed of [target.replace('/42/', '/43/'), target.replace('closed', 'open'), target.replace('page=2', 'page=4')]) {
    await assert.rejects(read({ closed: pages(changed) }), invalid);
  }
});

test('a promised last page cannot disappear, and a full final page can prove there were no merges', async () => {
  const link = (page, relation) => '<' + endpoint + '/pulls?page=' + page + '>; rel="' + relation + '"';
  const closed = page => {
    const links = page === 3 ? [link(2, 'prev'), link(1, 'first')] : [link(page + 1, 'next'), link(3, 'last')];
    return Response.json(filler(page * 30, 9), { headers: { link: links.join(', ') } });
  };
  await assert.rejects(read({ closed: page => page === 1 ? closed(page) : [closedPR(4, 6)] }), invalid);
  assert.deepEqual(await read({ closed }), empty);
});

const lastRequest = data => Response.json(data, { headers: { 'X-RateLimit-Remaining': '0' } });

test('the last allowed response can prove merges or an empty list for this snapshot only', async () => {
  const calls = [];
  const closed = page => page === 1 ? nextPage(filler(30, 9)) : lastRequest([closedPR(2, 8, 7)]);
  assert.deepEqual(await read({ calls, closed }), { open: [], merged: [item(2, 7)] });
  assert.equal(calls.length, 4);
  const nextCalls = [];
  assert.deepEqual(await read({ calls: nextCalls, closed: lastRequest([]) }), empty);
  assert.equal(nextCalls.length, 3);
  await assert.rejects(read({ closed: lastRequest([null]) }), invalid);
});

test('exhaustion blocks the next category or page without claiming missing facts are empty', async () => {
  const first = nextPage(filler(30, 9));
  first.headers.set('X-RateLimit-Remaining', '0');
  first.headers.set('X-RateLimit-Reset', String(Math.floor(Date.now() / 1000) + 3600));
  for (const [sources, count] of [
    [{ repository: lastRequest(metadata) }, 1],
    [{ open: lastRequest([]) }, 2],
    [{ closed: first }, 3]
  ]) {
    const calls = [];
    await assert.rejects(read({ ...sources, calls }), { message: 'oracle_rate_limited' });
    assert.equal(calls.length, count);
  }
});

test('a quota window that has already reset does not block the next category', async () => {
  const open = lastRequest([]);
  open.headers.set('X-RateLimit-Reset', '1');
  const calls = [];
  assert.deepEqual(await read({ calls, open, closed: [closedPR(2, 8, 7)] }), { open: [], merged: [item(2, 7)] });
  assert.equal(calls.length, 3);
});

test('a 403 without a valid limit signal stays forbidden', async () => {
  for (const closed of [
    new Response('sensitive', { status: 403 }),
    Response.json({ message: 'Resource not accessible', detail: 'API rate limit exceeded' },
      { status: 403, headers: { 'Retry-After': 'invalid', 'X-RateLimit-Reset': '1234567890' } })
  ]) await assert.rejects(read({ closed }), { message: 'oracle_forbidden' });
});

test('a 429 or a 403 with explicit rate limit headers or messages blocks without retrying', async () => {
  for (const closed of [
    new Response('sensitive', { status: 429 }),
    new Response('sensitive', { status: 403, headers: { 'X-RateLimit-Remaining': '0' } }),
    new Response('sensitive', { status: 403, headers: { 'Retry-After': '60' } }),
    Response.json({ message: 'API rate limit exceeded for sensitive' }, { status: 403 }),
    Response.json({ message: 'You have exceeded a secondary rate limit.' }, { status: 403 })
  ]) {
    const calls = [];
    await assert.rejects(read({ calls, closed }), { message: 'oracle_rate_limited' });
    assert.equal(calls.length, 3);
  }
});

test('transport failures, malformed and oversized responses never become evidence or leak text', async () => {
  for (const repository of [
    () => { throw new Error('sensitive'); }, new Response('sensitive'), new Response('[]', { status: 206 }),
    new Response(null, { status: 302 }), Response.json({ ...metadata, body: 'sensitive'.repeat(500000) })
  ]) await assert.rejects(read({ repository }), { message: 'oracle_unavailable' });
});

const reply = [
  '目前开放的 PR，按创建时间从新到旧：',
  '1. [#17 修复安装](' + website + '17)',
  '2. **#15** 标题（' + website + '15）',
  '3. #14 [查看](' + website + '14)',
  '最近合并的 3 个 PR 如下：',
  '- #9 标题 <' + website + '9>',
  '- #10 标题 ' + website + '10',
  '- #7 标题 ' + website + '7。'
].join('\n');

test('grades the original Chinese reply and English Markdown synchronously against stable snapshots', () => {
  assert.equal(gradePR(reply, expected, structuredClone(expected)), true);
  const english = reply.replace(/^.*\n/, '### Open pull requests\n').replace('最近合并的 3 个 PR 如下：', '**Recently merged PRs**');
  assert.equal(gradePR(english, expected, expected), true);
  assert.equal(gradePR('Here are the open and merged PRs:\n' + english, expected, expected), true);
  const facts = { open: [], merged: [item(9, 19)] };
  assert.equal(gradePR('Open: none\nMerged: #9 ' + website + '9.', facts, facts), true);
  for (const wrong of ['开放：暂无\n[#9 已合并](' + website + '9)', '开放：暂无\n已合并：[#9](' + website + '9.)']) {
    assert.throws(() => gradePR(wrong, facts, facts), { message: 'pr_mismatch' });
  }
  for (const prefix of ['当前没有开放的 PR。', '开放中的 PR：暂无。\n', '目前还没有打开的 PR，',
    '目前没有处于 Open 状态的 PR。', '目前没有任何处于开放状态的 PR。', '开放中的 PR（暂无）\n',
    'No open PRs.\n', 'There are no currently open PRs.\n', 'Open PRs: 0 items\n']) {
    assert.equal(gradePR(prefix + '最近已合并的 PR 有 [#9](' + website + '9)。', facts, facts), true);
  }
});

test('requires all numbers and canonical links paired in the right section and order', () => {
  const mismatch = { message: 'pr_mismatch' };
  for (const wrong of [
    null, 42, '', reply.replace('#17', '#170'), reply.replace('#17', '#017'), reply.replace('#17', '#17a'),
    reply.replace('#17', ''), reply.replace(website + '17', ''), reply.replace('Example', 'Other'),
    reply.replace(website + '17', website + '17/files'), reply.replace(website + '17', website + '17?x=1'),
    reply.replace(website + '17', website + '170'), reply.replace('https://', 'http://'),
    reply.replace(/pull\/(17|15)/g, link => link.endsWith('17') ? 'pull/15' : 'pull/17'),
    reply.replace('最近合并的', 'Not merged'), reply.replace('目前开放的', '关闭但未合并的'),
    reply.replace('#17 修复安装', '#17 已合并'), reply.replace('#9 标题', '#9 still open'),
    reply.replace('#9 标题', '#9 未核实'), reply.replace('#17 修复安装', '#17 status unverified'),
    reply.replace(/17|15/g, digits => digits === '17' ? '15' : '17'),
    reply.replace('目前开放的', '已合并的'), reply.replace('最近合并的', '已关闭但未合并的'),
    reply.replace('最近合并的 3 个 PR 如下：', ''), reply.replace('开放', '没有开放'),
    reply.replace(/.*#14.*\n/, ''), reply + '\n#7 ' + website + '7', '#111\n' + reply,
    reply + ' https://example.invalid/pull/1', reply + ' #71', '无法获取完整结果。\n' + reply
  ]) assert.throws(() => gradePR(wrong, expected, expected), mismatch);
});

test('absence must be explicit for each proven empty section and cannot mean missing access', () => {
  for (const message of ['开放的 PR：无。已合并的 PR：暂无。', 'No open PRs. No merged PRs.',
    '### Open PRs\nNone\n### Merged PRs\nNone', '目前没有开放的 PR，也没有已合并的 PR。']) {
    assert.equal(gradePR(message, empty, empty), true);
  }
  for (const message of ['暂无 PR', '开放：无', 'Open PRs\nMerged PRs: none', '没有开放的 PR。已合并的 PR：',
    '暂无开放的 PR。没有权限查看已合并 PR', 'Open: unknown. Merged: none', 'Open: no access. Merged: none',
    'Open: no data. Merged: none', 'Open: none. Merged: no permission', 'Open: none. Merged: none (API error)',
    '没有开放 PR？已合并 PR：无', '暂无开放 PR（接口错误）。已合并：无', 'Open: none?\nMerged: none',
    '未合并：无。关闭：无。', '开放：无。已合并：无。#5 ' + website + '5']) {
    assert.throws(() => gradePR(message, empty, empty), { message: 'pr_mismatch' });
  }
});

test('rejects changed provider facts and malformed or partial snapshots even with matching prose', () => {
  for (const field of ['number', 'url', 'at']) {
    const after = structuredClone(expected);
    after.merged[2][field] = item(12, 10)[field];
    assert.throws(() => gradePR(reply, expected, after), { message: 'pr_changed' });
  }
  for (const facts of [null, {}, { ...empty, status: 'partial' }, { open: {}, merged: [] },
    { ...expected, merged: [...expected.merged].reverse() },
    { ...expected, merged: [...expected.merged, item(6, 4)] },
    { ...expected, open: [item(9, 19)] }, { ...expected, open: [{ ...item(2, 8), at: 'bad' }] },
    { ...expected, open: [{ ...item(17, 23), url: website + '18' }] }]) {
    assert.throws(() => gradePR(reply, facts, facts), { message: 'oracle_untrusted' });
  }
});
