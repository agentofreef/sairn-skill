'use strict';

const { isDeepStrictEqual } = require('node:util');

function check(condition, code = 'oracle_untrusted') {
  if (!condition) throw new Error(code);
}

const positive = value => Number.isSafeInteger(value) && value > 0;
const validRepo = name => typeof name === 'string' &&
  /^(?=[^/]{1,39}\/)[a-z0-9]+(?:-[a-z0-9]+)*\/(?!\.+$)[a-z0-9_.-]{1,100}$/i.test(name);
const pullURL = (name, number) => 'https://github.com/' + name + '/pull/' + number;

function instant(value) {
  check(typeof value === 'string' && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{3})?Z$/.test(value));
  const time = Date.parse(value);
  check(Number.isFinite(time) && new Date(time).toISOString() === value.replace(/(\d\d:\d\d:\d\d)Z$/, '$1.000Z'));
  return time;
}

async function request(url, fetchImpl, signal) {
  let failure = 'oracle_unavailable';
  try {
    const response = await fetchImpl(url, {
      method: 'GET', credentials: 'omit', redirect: 'error', signal,
      headers: { Accept: 'application/vnd.github+json', 'User-Agent': 'sairn-repo-oracle' }
    });
    const { headers, status } = response;
    if (status === 403) failure = 'oracle_forbidden';
    const limited = headers.get('x-ratelimit-remaining') === '0' || /^\d+$/.test(headers.get('retry-after'));
    if (status === 429 || (status === 403 && limited)) {
      failure = 'oracle_rate_limited';
      throw new Error(failure);
    }
    check((status === 200 || status === 403) && !response.redirected && (!response.url || response.url === url));
    const chunks = [];
    let bytes = 0;
    for await (const chunk of response.body) {
      bytes += chunk.byteLength;
      check(bytes <= 4 * 1024 * 1024);
      chunks.push(chunk);
    }
    const body = new TextDecoder('utf-8', { fatal: true }).decode(Buffer.concat(chunks));
    const data = JSON.parse(body);
    if (status === 403) {
      const limitMessage = /^(?:(?:API |secondary )?rate limit exceeded|You have exceeded (?:a |the |your )?(?:secondary |API )?rate limit)\b/i;
      if (typeof data?.message === 'string' && limitMessage.test(data.message)) failure = 'oracle_rate_limited';
      throw new Error(failure);
    }
    return { data, headers };
  } catch {
    throw new Error(failure);
  }
}

function pagination(link, url, page, repoId) {
  const relations = new Map();
  if (link === null) return relations;
  const current = new URL(url);
  for (const part of link.split(',')) {
    const match = part.trim().match(/^<(https:\/\/api\.github\.com\/[^<>\s]+)>;\s*rel="(next|last|prev|first)"$/);
    check(match);
    const [, address, relation] = match;
    const target = new URL(address);
    check(target.pathname.toLowerCase() === current.pathname.toLowerCase() ||
      target.pathname === '/repositories/' + repoId + '/pulls');
    const number = Number(target.searchParams.get('page'));
    check(positive(number) && target.searchParams.getAll('page').length === 1 && !relations.has(relation) && !target.hash);
    check(relation === 'last' ? number > page : number === { next: page + 1, prev: page - 1, first: 1 }[relation]);
    for (const [key, value] of target.searchParams) {
      if (key !== 'page') check(current.searchParams.get(key) === value);
    }
    relations.set(relation, number);
  }
  check(relations.has('next') || (page > 1 && !relations.has('last')));
  return relations;
}

async function snapshot(repo, repoId, fetchImpl = fetch) {
  check(validRepo(repo) && positive(repoId), 'oracle_input');
  const root = 'https://api.github.com/repos/' + repo;
  const signal = AbortSignal.timeout(15000);
  let blockedUntil = 0;
  const get = async suffix => {
    check(Date.now() >= blockedUntil, 'oracle_rate_limited');
    const { data, headers } = await request(root + suffix, fetchImpl, signal);
    if (headers.get('x-ratelimit-remaining') === '0') {
      const reset = headers.get('x-ratelimit-reset');
      blockedUntil = /^[1-9]\d*$/.test(reset) ? Number(reset) * 1000 : Infinity;
    }
    return { data, link: headers.get('link') };
  };
  const { data: info } = await get('');
  const name = info?.full_name;
  check(validRepo(name) && name.toLowerCase() === repo.toLowerCase() && info.id === repoId &&
    info.private === false && info.visibility === 'public');
  const seen = new Set();

  async function pulls(state, sort) {
    const ranked = [];
    let ceiling = Infinity;
    let advertised = false;
    let last;
    for (let page = 1; page <= 3; page++) {
      const query = new URLSearchParams({ state, sort, direction: 'desc', per_page: 30, page });
      const path = '/pulls?' + query;
      const { data: rows, link } = await get(path);
      const links = pagination(link, root + path, page, repoId);
      const next = links.has('next');
      last ??= links.get('last');
      if (last) check((links.get('last') ?? last) === last && next === (page < last));
      check(Array.isArray(rows) && rows.length <= 30 && (rows.length || (!next && !advertised)));
      for (const row of rows) {
        check(row?.state === state && positive(row.number) && !seen.has(row.number));
        seen.add(row.number);
        const url = pullURL(name, row.number);
        check(row.html_url === url);
        if (row.base !== undefined) {
          const base = row.base?.repo;
          check(base?.id === repoId && base.full_name === name && base.private === false &&
            (base.visibility === undefined || base.visibility === 'public'));
        }
        const created = instant(row.created_at);
        const updated = instant(row.updated_at);
        const bound = state === 'open' ? created : updated;
        check(created <= updated && bound <= ceiling);
        ceiling = bound;
        if (state === 'open') check(row.merged_at === null && row.closed_at == null);
        else {
          if (row.closed_at !== undefined) {
            const closed = instant(row.closed_at);
            check(created <= closed && closed <= updated);
          }
          if (row.merged_at === null) continue;
        }
        const at = state === 'open' ? row.created_at : row.merged_at;
        const time = instant(at);
        check(created <= time && time <= ceiling);
        ranked.push({ number: row.number, url, at });
      }
      ranked.sort((left, right) => Date.parse(right.at) - Date.parse(left.at));
      const exhausted = !next && (rows.length < 30 || links.size || last === page);
      if (exhausted || (ranked.length >= 3 && instant(ranked[2].at) >= ceiling)) {
        return ranked.slice(0, 3);
      }
      advertised = next;
    }
    throw new Error('oracle_incomplete');
  }

  return { open: await pulls('open', 'created'), merged: await pulls('closed', 'updated') };
}

function validateFacts(facts) {
  check(facts && Object.keys(facts).length === 2);
  const seen = new Set();
  let repo;
  for (const list of [facts.open, facts.merged]) {
    check(Array.isArray(list) && list.length <= 3);
    let previous = Infinity;
    for (const item of list) {
      check(item && Object.keys(item).length === 3 && positive(item.number) && !seen.has(item.number));
      seen.add(item.number);
      check(typeof item.url === 'string');
      repo ??= item.url.match(/^https:\/\/github\.com\/([^/]+\/[^/]+)\/pull\//)?.[1];
      check(validRepo(repo) && item.url === pullURL(repo, item.number));
      const time = instant(item.at);
      check(time <= previous);
      previous = time;
    }
  }
}

const reference = /(?:[a-z][\w+.-]{0,20}:\/\/|github\.com\/)[^\s<>()\[\]*|`，。；、（）【】]+|#(?:[1-9]\d*(?!\w|\.\d))?/gi;
const openLabel = /开放|打开|开启|待合并|未合并|未关闭|进行中|\bopen\b/i;
const mergedLabel = /(?<![待未没])合并(?!请求|时间|日期)|\bmerged\b/i;
const unavailable = /无法|无权|权限|未能|不完整|不确定|限流|已关闭|关闭但|未查询|(?:查询|接口|请求)(?:失败|错误)/;
const failed = /\b(?:unknown|partial|unavailable|unable|failed|closed|denied|rate.limit\w*|not merged|API error|no (?:access|permission))\b/i;
const noPR = /(?:暂无|没有|未找到|未发现|无)\s*(?:任何)?(?:仍?处于|相关)?\s*(?:开放|打开|开启|待合并|未合并|已?合并|PR|Open|Merged|[)）]|$)/i;
const none = /\b(?:none|zero|no (?:(?:recent(?:ly)?|currently) )?(?:open|merged|PRs?|pull requests?))\b/i;
const zero = /(?:^|[：:\s(（])0\s*(?:个|条|项|PR|items|[)）]|$)/i;

function gradePR(text, before, after) {
  check(isDeepStrictEqual(before, after), 'pr_changed');
  validateFacts(before);
  const match = condition => check(condition, 'pr_mismatch');
  match(typeof text === 'string' && text.length <= 32768);
  const open = { refs: [], empty: false };
  const merged = { refs: [], empty: false };
  let section;
  const prose = text.replace(/^[ \t]*#{1,6}[ \t]+/gm, '');
  for (const part of prose.split(/[\n，。；;]|[,.]\s+/)) {
    const refs = [];
    const words = part.replace(/\.$/, '').replace(reference, token => {
      refs.push(token);
      return '\0';
    }).replace(/[*_`|]/g, '').trim();
    match(!unavailable.test(words) && !failed.test(words) && !/未核实|未验证|不能确认|\bunverified\b/i.test(words));
    const heading = words.split('\0', 1)[0];
    const isOpen = openLabel.test(heading);
    const isMerged = mergedLabel.test(heading);
    const empty = noPR.test(words) || none.test(words) || zero.test(words);
    if (empty) match(!/[?？]/.test(words));
    if (!section && isOpen && isMerged && !refs.length && !empty) continue;
    if (isOpen) {
      match(section !== merged && !isMerged);
      section = open;
    } else if (isMerged) {
      match(section);
      section = merged;
    }
    if (!section) {
      match(!refs.length);
      continue;
    }
    if (refs.length) {
      const tail = words.slice(words.indexOf('\0'));
      match(section === open ? !mergedLabel.test(tail) : !openLabel.test(tail));
    }
    section.refs.push(...refs);
    section.empty ||= empty;
  }
  match(section === merged);
  for (const [actual, items] of [[open, before.open], [merged, before.merged]]) {
    match(actual.empty === (items.length === 0));
    match(isDeepStrictEqual(actual.refs, items.flatMap(item => ['#' + item.number, item.url])));
  }
  return true;
}

module.exports = { snapshot, gradePR };
