import assert from 'node:assert/strict';
import { test } from 'node:test';
import { modelSettings, newModelDraft, reduceModelDraft } from '../src/local-model';
import type { LocalModelReport } from '../src/model';

const provider = { source: 'desktop', format: 'openai', base_url: 'https://saved.invalid/v1/', model: 'working-model' } as const;
const report: LocalModelReport = { env_file: '/private/jcode.env', default_model: 'working-model', manual: provider, provider, status: 'connected' };
const models = [{ id: 'returned-model', name: 'Returned model' }, { id: 'working-model', name: 'Working model' }];

test('manual save requires an explicitly selected member of the current fetched catalog', () => {
  let draft = newModelDraft(report);
  assert.equal(modelSettings(draft, report), undefined);
  draft = reduceModelDraft(draft, { type: 'select', model: 'invented-model' });
  assert.equal(draft.model, undefined);
  draft = reduceModelDraft(draft, { type: 'list', request: 1 });
  assert.equal(modelSettings(draft, report), undefined);
  draft = reduceModelDraft(draft, { type: 'listed', request: 1, models });
  assert.equal(draft.model, undefined, 'listing never silently selects the saved model');
  assert.equal(modelSettings(draft, report), undefined);
  assert.equal(reduceModelDraft(draft, { type: 'select', model: 'invented-model' }).model, undefined);
  draft = reduceModelDraft(draft, { type: 'select', model: 'returned-model' });
  assert.deepEqual(modelSettings(draft, report), { model: 'returned-model', manual: { format: 'openai', base_url: 'https://saved.invalid/v1', key: undefined } });
  draft = reduceModelDraft(draft, { type: 'select', model: null });
  assert.equal(draft.model, undefined, 'clearing the controlled selector requires another explicit choice');
  assert.equal(modelSettings(draft, report), undefined);
});

test('blank key reuses only the same saved manual protocol and normalized URL', () => {
  for (const patch of [{ format: 'anthropic' as const }, { baseUrl: 'https://other.invalid/v1' }]) {
    let draft = reduceModelDraft(newModelDraft(report), { type: 'edit', values: patch });
    draft = reduceModelDraft(draft, { type: 'list', request: 1 });
    draft = reduceModelDraft(draft, { type: 'listed', request: 1, models });
    draft = reduceModelDraft(draft, { type: 'select', model: 'returned-model' });
    assert.equal(modelSettings(draft, report), undefined);
    draft = reduceModelDraft(draft, { type: 'edit', values: { key: 'synthetic-new-key' } });
    draft = reduceModelDraft(draft, { type: 'list', request: 2 });
    draft = reduceModelDraft(draft, { type: 'listed', request: 2, models });
    draft = reduceModelDraft(draft, { type: 'select', model: 'returned-model' });
    assert.equal(modelSettings(draft, report)?.manual?.key, 'synthetic-new-key');
  }
  const automatic = { ...report, manual: null };
  let draft = newModelDraft(automatic);
  draft = reduceModelDraft(draft, { type: 'edit', values: { baseUrl: provider.base_url } });
  draft = reduceModelDraft(draft, { type: 'list', request: 1 });
  draft = reduceModelDraft(draft, { type: 'listed', request: 1, models });
  draft = reduceModelDraft(draft, { type: 'select', model: 'returned-model' });
  assert.equal(modelSettings(draft, automatic), undefined, 'environment credentials are never silently reused');
});

test('protocol, URL and key edits invalidate the catalog and ignore an older draft response', () => {
  for (const values of [{ format: 'anthropic' as const }, { baseUrl: 'https://other.invalid' }, { key: 'synthetic-key' }]) {
    let draft = reduceModelDraft(newModelDraft(report), { type: 'list', request: 1 });
    draft = reduceModelDraft(draft, { type: 'listed', request: 1, models });
    draft = reduceModelDraft(draft, { type: 'select', model: 'returned-model' });
    draft = reduceModelDraft(draft, { type: 'list', request: 2 });
    draft = reduceModelDraft(draft, { type: 'edit', values });
    assert.equal(draft.catalog, undefined);
    assert.equal(draft.model, undefined);
    const edited = draft;
    assert.equal(reduceModelDraft(draft, { type: 'listed', request: 2, models }), edited);
    draft = reduceModelDraft(draft, { type: 'list', request: 3 });
    assert.equal(reduceModelDraft(draft, { type: 'listed', request: 2, models }), draft);
    draft = reduceModelDraft(draft, { type: 'listed', request: 3, models });
    assert.deepEqual(draft.catalog, models);
    assert.equal(draft.model, undefined);
  }
});

test('explicit refresh preserves only a still-returned selection, and failed or empty catalogs cannot save', () => {
  let draft = reduceModelDraft(newModelDraft(report), { type: 'edit', values: { key: 'synthetic-key' } });
  draft = reduceModelDraft(draft, { type: 'list', request: 1 });
  draft = reduceModelDraft(draft, { type: 'listed', request: 1, models });
  draft = reduceModelDraft(draft, { type: 'select', model: 'working-model' });
  draft = reduceModelDraft(draft, { type: 'list', request: 2 });
  assert.equal(modelSettings(draft, report), undefined, 'refresh must finish before saving');
  draft = reduceModelDraft(draft, { type: 'listed', request: 2, models });
  assert.equal(draft.model, 'working-model');
  assert.equal(draft.key, 'synthetic-key', 'listing leaves the unsaved key in transient form scope');
  draft = reduceModelDraft(draft, { type: 'list', request: 3 });
  draft = reduceModelDraft(draft, { type: 'listed', request: 3, models: [models[0]] });
  assert.equal(draft.model, undefined, 'missing saved IDs are not invented');
  for (const catalog of [undefined, []]) {
    draft = reduceModelDraft(draft, { type: 'list', request: 4 });
    draft = reduceModelDraft(draft, { type: 'listed', request: 4, models: catalog });
    assert.equal(modelSettings(draft, report), undefined);
    assert.equal(draft.key, 'synthetic-key');
  }
});

test('automatic configuration only applies by explicit save and clears the manual override', () => {
  const draft = reduceModelDraft(newModelDraft(report), { type: 'edit', values: { format: 'automatic' } });
  assert.deepEqual(modelSettings(draft, report), { model: null, manual: null });
  assert.deepEqual(newModelDraft(report).format, 'openai');
  const automatic = { ...report, manual: null, default_model: null };
  assert.equal(modelSettings(draft, automatic), undefined);
});
