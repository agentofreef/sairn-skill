import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { ArtifactBody, ArtifactView, parseArtifact } from '@sairn/artifact-renderer';
import { message } from '../src/model';

const suffix = '0123456789abcdef0123456789abcdef';
const id = `art_${suffix}`;
const document = { schema_version: 1, title: 'Book club', summary: 'Report', blocks: [
  { type: 'text', value: 'root = Entry(200) <b>literal</b>' }, { type: 'metric', label: 'Seats', value: 'Four' },
] };
const raw = { id, revision: 1, document, can_vote: false };

test('artifact references are validated; first frame never sends a request', () => {
  const row = { message_id: `msg_${suffix}`, sequence: 1, actor_type: 'human', actor_name: 'Ada', conversation_id: `conv_${suffix}` };
  assert.equal(message({ ...row, artifact_id: id }, row.conversation_id)?.artifactId, id);
  assert.equal(message({ ...row, artifact_id: '../me' }, row.conversation_id)?.artifactId, undefined);
  const markup = renderToStaticMarkup(createElement(ArtifactView, { id, locale: 'en', request: () => assert.fail('unexpected read') }));
  assert.match(markup, /Open artifact/);
});

test('OpenUI receives only block positions and treats document content as text', () => {
  const view = parseArtifact(id, raw);
  assert.throws(() => parseArtifact(id, { ...raw, id: 'wrong' }));
  assert.throws(() => parseArtifact(id, { ...raw, document: { ...document, blocks: [{ type: 'html' }] } }));
  const markup = renderToStaticMarkup(createElement(ArtifactBody, { view, chinese: false, busy: false, quantity: '1',
    setQuantity: () => {}, select: () => {}, submit: () => assert.fail('unexpected action') }));
  assert.match(markup, /root = Entry\(200\) &lt;b&gt;literal&lt;\/b&gt;/);
  assert.match(markup, /Four/);
});
