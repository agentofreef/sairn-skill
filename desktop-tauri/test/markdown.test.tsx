import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { MessageBody } from '../src/markdown';

test('message Markdown renders math and formatting without HTML, external links, or remote images', () => {
  const text = String.raw`**Hello** $E=mc^2$

<i data-raw="true">Raw markup</i>

[read the source](https://example.invalid/network) ![text description](https://example.invalid/image.png)

$\href{https://example.invalid/math}{\text{math link}}$`;
  const rendered = renderToStaticMarkup(createElement(MessageBody, { text }));
  assert.match(rendered, /<strong>Hello<\/strong>/);
  assert.match(rendered, /class="katex"/);
  assert.match(rendered, /<math\b/);
  assert.match(rendered, /read the source/);
  assert.match(rendered, /text description/);
  assert.doesNotMatch(rendered, /<(a|img|i)\b|\s(href|src|data-raw)=/);
});
