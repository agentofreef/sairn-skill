import { useEffect, useId, useReducer, useRef } from 'react';
import { CpuChipIcon, ExclamationTriangleIcon } from '@heroicons/react/24/outline';
import { Button } from '@astryxdesign/core/Button';
import { Heading } from '@astryxdesign/core/Heading';
import { Selector } from '@astryxdesign/core/Selector';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { TextInput } from '@astryxdesign/core/TextInput';
import type { LocalModelRequest } from './ipc';
import type { Translate } from './locale';
import type { LocalModelReport, ModelConnection, ModelOption, ProviderFormat } from './model';
import { canCheckTools, needsModelRefresh as needsRefresh, type Desktop, type View } from './state';
import { ProviderLogo, providerVendor } from './provider-logos';
import { Notice } from './ui';

const formats = ['openai', 'anthropic'] as const;
type ModelDraft = {
  format: ProviderFormat | 'automatic'; baseUrl: string; key: string; model?: string;
  catalog?: ModelOption[]; request?: number; hasListed?: boolean; failed?: boolean;
};
type DraftAction = { type: 'edit'; values: Partial<Pick<ModelDraft, 'format' | 'baseUrl' | 'key'>> }
  | { type: 'list'; request: number }
  | { type: 'listed'; request: number; models?: ModelOption[] }
  | { type: 'select'; model: string | null }
  | { type: 'reset'; report: LocalModelReport };
const normalizeUrl = (url: string) => url.trim().replace(/\/+$/, '');

export function newModelDraft(report: LocalModelReport): ModelDraft {
  return { format: report.manual?.format ?? 'openai', baseUrl: report.manual?.base_url ?? '', key: '' };
}

export function reduceModelDraft(draft: ModelDraft, action: DraftAction): ModelDraft {
  switch (action.type) {
    case 'edit': return { ...draft, ...action.values, catalog: undefined, model: undefined, request: undefined, hasListed: false, failed: false };
    case 'list': return { ...draft, request: action.request, failed: false };
    case 'listed':
      if (draft.request !== action.request) return draft;
      return { ...draft, request: undefined, catalog: action.models, hasListed: draft.hasListed || action.models !== undefined,
        failed: action.models === undefined, model: action.models?.some(model => model.id === draft.model) ? draft.model : undefined };
    case 'select': return draft.request === undefined && (action.model === null || draft.catalog?.some(model => model.id === action.model))
      ? { ...draft, model: action.model ?? undefined } : draft;
    case 'reset': return newModelDraft(action.report);
  }
}

function canReuseKey(draft: ModelDraft, report: LocalModelReport) {
  return report.manual?.format === draft.format && normalizeUrl(report.manual.base_url) === normalizeUrl(draft.baseUrl);
}

function draftConnection(draft: ModelDraft, report: LocalModelReport): ModelConnection | undefined {
  const base_url = normalizeUrl(draft.baseUrl);
  if (draft.format === 'automatic' || !base_url || (!draft.key && !canReuseKey(draft, report))) return;
  return { format: draft.format, base_url, key: draft.key || undefined };
}

export function modelSettings(draft: ModelDraft, report: LocalModelReport): Extract<LocalModelRequest, { op: 'save_local_model' }>['settings'] | undefined {
  if (draft.format === 'automatic') return report.manual || report.default_model ? { model: null, manual: null } : undefined;
  const connection = draftConnection(draft, report);
  if (!connection || draft.request !== undefined || !draft.catalog?.some(model => model.id === draft.model)) return;
  return { model: draft.model!, manual: connection };
}

type Props = { desktop: Desktop; view: View; t: Translate };

// No usable model yet: nothing selected, or no credentials for the selected one.
const modelUnset = (report?: LocalModelReport) =>
  Boolean(report && (!report.provider?.model || report.status === 'missing' || report.status === 'model_missing'));

// One cell of the Overview summary strip: the effective model and its status. It opens the full form.
export function ModelConfigurationCell({ desktop, view, t, onOpen }: Props & { onOpen: () => void }) {
  const { report, notice } = view.localModel;
  const missing = report === undefined;
  useEffect(() => { if (missing) void desktop.localModel({ op: 'local_model' }); }, [desktop, missing]);
  const model = report?.provider?.model;
  const vendor = providerVendor(model, report?.provider?.base_url);
  const unset = modelUnset(report);
  // A failed or unconfirmed change must not hide behind the last saved status.
  const stale = Boolean(report && needsRefresh(notice));
  const tone = !report ? 'neutral' : stale || unset ? 'attention'
    : report.status === 'connected' ? 'success' : report.status === 'unverified' ? 'neutral' : 'attention';
  const status = !report ? t(notice ?? 'localModelLoading') : stale ? t('localModelRefreshNeeded') : t(`localModelStatus_${report.status}`);
  return <button type="button" className="overview-summary-cell" data-cell="model" data-attention={unset || undefined}
    onClick={event => { event.currentTarget.focus({ preventScroll: true }); onOpen(); }}>
    <span className="overview-summary-head">
      <span className="overview-summary-label">{t('localModel')}</span>
      <span className="overview-summary-dot" data-tone={tone} aria-hidden="true" />
    </span>
    <span className="overview-summary-main">
      {vendor ? <ProviderLogo vendor={vendor} size={28} className="overview-model-logo" />
        : <span className="overview-model-logo overview-model-placeholder" aria-hidden="true">{unset ? <ExclamationTriangleIcon /> : <CpuChipIcon />}</span>}
      <span className="overview-model-text">
        <strong className="overview-summary-value overview-summary-model" title={model ?? undefined}>{report ? model ?? t('localModelNotSet') : '—'}</strong>
        <span className="overview-summary-sub">{status}</span>
      </span>
    </span>
  </button>;
}

// Shown above the summary strip while no model is usable: Agents cannot reply until one is configured.
export function ModelSetupPrompt({ view, t, onOpen }: { view: View; t: Translate; onOpen: () => void }) {
  if (!modelUnset(view.localModel.report)) return null;
  return <section className="overview-model-setup" role="status">
    <ExclamationTriangleIcon aria-hidden="true" />
    <span className="overview-model-setup-copy">
      <strong>{t('modelSetupTitle')}</strong>
      <span>{t('modelSetupBody')}</span>
    </span>
    <button type="button" className="topic-btn topic-btn-primary"
      onClick={event => { event.currentTarget.focus({ preventScroll: true }); onOpen(); }}>{t('modelSetupAction')}</button>
  </section>;
}

// The full form. `bare` drops the panel frame and heading when a dialog supplies them.
export function LocalModel({ desktop, view, t, bare = false }: Props & { bare?: boolean }) {
  const { report, pending, notice, toolStatus, toolRefreshRequired } = view.localModel;
  const title = useId();
  const testHint = useId();
  const missing = report === undefined;
  useEffect(() => { if (missing) void desktop.localModel({ op: 'local_model' }); }, [desktop, missing]);
  const provider = report?.provider ?? report?.manual;
  const toolMessage = pending === 'check_local_tools' ? 'localToolsChecking'
    : toolRefreshRequired ?? (toolStatus ? `localToolsStatus_${toolStatus}` : undefined);

  return <VStack as="section" className={bare ? 'model-configuration' : 'overview-panel model-configuration'} gap={4} padding={bare ? 0 : 4}
    aria-labelledby={bare ? undefined : title}>
    {!bare && <Heading level={2} id={title}>{t('localModel')}</Heading>}
    <Text as="p" color="secondary">{t('localModelIntro')}</Text>
    {report ? <dl className="device-facts">
      <dt>{t('localModelEffective')}</dt><dd className="model-effective">{(() => {
        const vendor = providerVendor(report.provider?.model, report.provider?.base_url);
        return vendor && <ProviderLogo vendor={vendor} size={18} />;
      })()}{report.provider?.model ?? t('localModelNotSet')}</dd>
      <dt>{t('localModelSource')}</dt><dd>{provider ? t(`localModelSource_${provider.source}`) : t('localModelNotSet')}</dd>
      {provider && <>
        <dt>{t('localModelProvider')}</dt><dd>{t(`localModelFormat_${provider.format}`)}</dd>
        <dt>{t('localModelBaseUrl')}</dt><dd>{provider.base_url}</dd>
      </>}
      <dt>{t('localModelStatus')}</dt><dd role="status">{t(pending === 'check_local_model' ? 'localModelChecking'
        : needsRefresh(notice) ? 'localModelRefreshNeeded' : `localModelStatus_${report.status}`)}</dd>
    </dl> : !notice && <Notice>{t('localModelLoading')}</Notice>}
    <Notice>{notice && notice !== 'localModelRefreshNeeded' && !notice.startsWith('localModelList') && t(notice)}</Notice>
    {report && <ModelForm desktop={desktop} view={view} report={report} t={t} />}
    {(report || notice || toolMessage) && <VStack gap={2}>
      <HStack gap={2} wrap="wrap">
        {report && <>
          <Button type="button" label={t('localModelTest')} aria-describedby={testHint} isDisabled={pending !== undefined || needsRefresh(notice)} isLoading={pending === 'check_local_model'}
            onClick={() => { void desktop.localModel({ op: 'check_local_model' }); }} />
          <Button type="button" label={t('localToolsTest')} aria-describedby={testHint} isDisabled={!canCheckTools(view)} isLoading={pending === 'check_local_tools'}
            onClick={() => { void desktop.localModel({ op: 'check_local_tools' }); }} />
        </>}
        <Button type="button" label={t('localModelRefresh')} variant="ghost" isDisabled={pending !== undefined} isLoading={pending === 'local_model'}
          onClick={() => { void desktop.localModel({ op: 'local_model' }); }} />
      </HStack>
      {report && <Text as="p" id={testHint} color="secondary" size="sm">{t('localModelTestHint')}</Text>}
      {toolMessage && <Text as="p" role="status" size="sm"><strong>{t('localToolsLabel')}</strong> {t(toolMessage)}</Text>}
    </VStack>}
  </VStack>;
}

function ModelForm({ desktop, view, report, t }: Props & { report: LocalModelReport }) {
  const [draft, dispatch] = useReducer(reduceModelDraft, report, newModelDraft);
  const mounted = useRef(false);
  const sequence = useRef(0);
  const { pending, notice } = view.localModel;
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const manual = draft.format !== 'automatic';
  const busy = pending !== undefined;
  const listing = pending === 'list_local_models';
  const locked = busy && !listing;
  const refreshNeeded = needsRefresh(notice);
  const connection = draftConnection(draft, report);
  const settings = modelSettings(draft, report);
  const listStatus = draft.request !== undefined ? (draft.hasListed ? 'localModelListRefreshing' : 'localModelListLoading')
    : draft.failed ? (notice?.startsWith('localModelList') ? notice : 'localModelListFailed')
      : draft.catalog ? (draft.catalog.length ? 'localModelListReady' : 'localModelListEmpty') : 'localModelListHint';

  return <form className="model-configuration-form" noValidate onSubmit={event => {
    event.preventDefault();
    if (!settings || busy || refreshNeeded) return;
    void desktop.localModel({ op: 'save_local_model', settings }).then(confirmed => {
      const saved = desktop.get().localModel.report;
      if (confirmed && mounted.current && saved) dispatch({ type: 'reset', report: saved });
    });
  }}>
    <VStack className="directory-section" gap={3}>
      <Selector label={t('localModelSelection')} width="100%" isDisabled={locked}
        options={[...formats.map(format => ({ value: format, label: t(`localModelFormat_${format}`) })),
          { type: 'divider' }, { value: 'automatic', label: t('localModelFormat_automatic') }]}
        value={draft.format} onChange={value => {
          const format = value === 'automatic' ? value : formats.find(candidate => candidate === value);
          if (format && format !== draft.format) dispatch({ type: 'edit', values: { format, key: '' } });
        }} />
      {manual ? <>
        <TextInput label={t('localModelBaseUrl')} type="url" autoComplete="off" hasSpellCheck={false} isDisabled={locked} isRequired
          value={draft.baseUrl} onChange={baseUrl => dispatch({ type: 'edit', values: { baseUrl } })} />
        <TextInput label={t('localModelKey')} type="password" autoComplete="off" isDisabled={locked} isRequired={!canReuseKey(draft, report)}
          value={draft.key} onChange={key => dispatch({ type: 'edit', values: { key } })} description={t(canReuseKey(draft, report) ? 'localModelKeepKey' : 'localModelNewKey')} />
        <HStack>
          <Button type="button" label={t(draft.hasListed ? 'localModelListRefresh' : 'localModelListGet')} isDisabled={busy || refreshNeeded || !connection} isLoading={listing}
            onClick={() => {
              if (!connection || busy || refreshNeeded) return;
              const request = ++sequence.current;
              dispatch({ type: 'list', request });
              void desktop.listModels(connection).then(models => {
                if (mounted.current) dispatch({ type: 'listed', request, models });
              });
            }} />
        </HStack>
        <Text as="p" role="status" color="secondary" size="sm">{t(listStatus)}</Text>
        <Selector label={t('localModelDefault')} isRequired width="100%"
          options={(draft.catalog ?? []).map(model => {
            const vendor = providerVendor(model.id, draft.baseUrl);
            return { value: model.id, label: model.name === model.id ? model.id : `${model.name} · ${model.id}`,
              ...(vendor ? { icon: <ProviderLogo vendor={vendor} size={16} /> } : {}) };
          })}
          value={draft.model ?? null} hasClear onChange={model => dispatch({ type: 'select', model })} hasSearch={(draft.catalog?.length ?? 0) > 10}
          searchPlaceholder={t('localModelSearch')} emptyText={t('localModelListEmpty')} emptySearchText={t('localModelNoMatches')}
          placeholder={t('localModelChoose')} isDisabled={busy || !draft.catalog?.length} isLoading={listing} />
      </> : <VStack gap={1}>
        <Text as="p" color="secondary">{t('localModelAutomaticHint')}</Text>
        <Text as="p" color="secondary">{t('localModelFallbackFile')} <code>{report.env_file}</code></Text>
        {report.manual && <Text as="p" color="secondary">{t('localModelRemoveManual')}</Text>}
      </VStack>}
      <HStack gap={2} wrap="wrap">
        <Button type="submit" label={t('localModelApply')} variant="primary" isDisabled={busy || refreshNeeded || !settings} isLoading={pending === 'save_local_model'} />
        {manual && <Button type="button" label={t('localModelUseAutomatic')} variant="ghost" isDisabled={locked}
          onClick={() => dispatch({ type: 'edit', values: { format: 'automatic', key: '' } })} />}
      </HStack>
    </VStack>
  </form>;
}
