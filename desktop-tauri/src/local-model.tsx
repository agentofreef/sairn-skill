import { useEffect, useState, type RefObject } from 'react';
import { Button } from '@astryxdesign/core/Button';
import { Heading } from '@astryxdesign/core/Heading';
import { Layout, LayoutContent } from '@astryxdesign/core/Layout';
import { SegmentedControl, SegmentedControlItem } from '@astryxdesign/core/SegmentedControl';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { TextInput } from '@astryxdesign/core/TextInput';
import { ArrowLeftIcon } from '@heroicons/react/24/outline';
import type { Translate } from './locale';
import type { ProviderFormat } from './model';
import type { Desktop, View } from './state';
import { Action, Notice } from './ui';

const formats = ['automatic', 'openai', 'anthropic'] as const;
type Draft = { format: ProviderFormat | 'automatic'; baseUrl: string; model: string };

export function LocalModel({ desktop, view, t, heading, onBack }: {
  desktop: Desktop; view: View; t: Translate; heading: RefObject<HTMLHeadingElement | null>; onBack: () => void;
}) {
  const { report, pending, notice } = view.localModel;
  const [draft, setDraft] = useState<Draft>();
  const [key, setKey] = useState('');
  useEffect(() => { void desktop.localModel({ op: 'local_model' }); }, [desktop]);

  const saved: Draft = { format: report?.manual?.format ?? 'automatic', baseUrl: report?.manual?.base_url ?? '', model: report?.default_model ?? '' };
  const current = draft ?? saved;
  const manual = current.format !== 'automatic';
  const model = current.model.trim();
  const baseUrl = current.baseUrl.trim().replace(/\/+$/, '');
  const reuseKey = current.format === saved.format && baseUrl === saved.baseUrl;
  const changed = model !== saved.model || !reuseKey || key !== '';
  const provider = report?.provider ?? report?.manual;
  const busy = pending !== undefined;
  const refreshNeeded = notice === 'localModelLoadFailed' || notice === 'localModelSaveUnconfirmed' || notice === 'localModelCheckChanged';
  const canSave = !busy && !refreshNeeded && changed && (!manual || (Boolean(model && baseUrl) && (reuseKey || key !== '')));

  return <Layout content={<LayoutContent>
    <VStack as="section" className="page" gap={4} padding={6}>
      <HStack as="header" gap={3} align="center" justify="between" wrap="wrap">
        <Heading level={1} ref={heading} tabIndex={-1}>{t('localModel')}</Heading>
        <Action label={t('localModelBack')} icon={ArrowLeftIcon} labeled onClick={onBack} />
      </HStack>
      <Text as="p" color="secondary">{t('localModelIntro')}</Text>
      {report ? <dl className="device-facts">
        <dt>{t('localModelSource')}</dt><dd>{provider ? t(`localModelSource_${provider.source}`) : t('localModelNotSet')}</dd>
        {provider && <>
          <dt>{t('localModelProvider')}</dt><dd>{t(`localModelFormat_${provider.format}`)}</dd>
          <dt>{t('localModelBaseUrl')}</dt><dd>{provider.base_url}</dd>
        </>}
        <dt>{t('localModelEffective')}</dt><dd>{report.provider?.model ?? t('localModelNotSet')}</dd>
        <dt>{t('localModelStatus')}</dt><dd role="status">{t(pending === 'check_local_model' ? 'localModelChecking' : `localModelStatus_${report.status}`)}</dd>
      </dl> : !notice && <Notice>{t('localModelLoading')}</Notice>}
      <Notice>{notice && t(notice)}</Notice>
      {report && <form noValidate onSubmit={event => {
        event.preventDefault();
        if (!canSave) return;
        const { format } = current;
        const settings = { model: model || null, manual: format === 'automatic' ? null : { format, base_url: baseUrl, key: key || undefined } };
        setKey('');
        void desktop.localModel({ op: 'save_local_model', settings }).then(confirmed => { if (confirmed) setDraft(undefined); });
      }}>
        <VStack className="directory-section" gap={3}>
          <VStack gap={1} align="start">
            <Text weight="semibold">{t('localModelSelection')}</Text>
            <SegmentedControl label={t('localModelSelection')} value={current.format} isDisabled={busy} onChange={value => {
              const format = formats.find(candidate => candidate === value);
              if (!format || format === current.format) return;
              setDraft({ ...current, format, baseUrl: format === saved.format ? saved.baseUrl : '' });
              setKey('');
            }}>
              {formats.map(format => <SegmentedControlItem key={format} label={t(`localModelFormat_${format}`)} value={format} />)}
            </SegmentedControl>
          </VStack>
          {manual ? <>
            <TextInput label={t('localModelBaseUrl')} type="url" autoComplete="off" hasSpellCheck={false} isDisabled={busy} isRequired
              value={current.baseUrl} onChange={baseUrl => { setDraft({ ...current, baseUrl }); setKey(''); }} />
            <TextInput label={t('localModelKey')} type="password" autoComplete="off" isDisabled={busy} isRequired={!reuseKey}
              value={key} onChange={setKey} description={t(reuseKey ? 'localModelKeepKey' : 'localModelNewKey')} />
          </> : <VStack gap={1}>
            <Text as="p" color="secondary">{t('localModelAutomaticHint')}</Text>
            <Text as="p" color="secondary">{t('localModelFallbackFile')} <code>{report.env_file}</code></Text>
            {report.manual && <Text as="p" color="secondary">{t('localModelRemoveManual')}</Text>}
          </VStack>}
          <TextInput label={t(manual ? 'localModelDefault' : 'localModelOverride')} autoComplete="off" hasSpellCheck={false} isDisabled={busy} isRequired={manual}
            value={current.model} onChange={model => setDraft({ ...current, model })} description={t(manual ? 'localModelDefaultHint' : 'localModelOverrideHint')} />
          <HStack gap={2} wrap="wrap">
            <Button type="submit" label={t('save')} variant="primary" isDisabled={!canSave} isLoading={pending === 'save_local_model'} />
            <Button type="button" label={t('localModelTest')} isDisabled={busy || changed || refreshNeeded} isLoading={pending === 'check_local_model'}
              onClick={() => { setKey(''); void desktop.localModel({ op: 'check_local_model' }); }} />
          </HStack>
          <Text as="p" color="secondary" size="sm">{t('localModelTestHint')}</Text>
        </VStack>
      </form>}
      {(report || notice) && <HStack>
        <Button label={t('localModelRefresh')} variant="ghost" isDisabled={busy} isLoading={pending === 'local_model'}
          onClick={() => { setKey(''); void desktop.localModel({ op: 'local_model' }); }} />
      </HStack>}
    </VStack>
  </LayoutContent>} />;
}
