import { useLayoutEffect, useRef } from 'react';
import { ArrowLeftIcon, ArrowPathIcon, ArrowRightIcon, ChevronRightIcon } from '@heroicons/react/24/outline';
import { Heading } from '@astryxdesign/core/Heading';
import { Layout, LayoutContent } from '@astryxdesign/core/Layout';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import type { Locale, Translate } from './locale';
import type { Desktop, View } from './state';
import { Action, RowButton } from './ui';

export function Inbox({ desktop, inbox, t, locale }: { desktop: Desktop; inbox: View['inbox']; t: Translate; locale: Locale }) {
  const { data, cursors, failed } = inbox;
  const cursor = cursors.at(-1);
  const heading = useRef<HTMLHeadingElement>(null);
  useLayoutEffect(() => { heading.current?.focus({ preventScroll: true }); }, [cursor]);
  const dateFormat = new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' });

  return <Layout content={<LayoutContent>
    <VStack as="section" className="page" gap={4} padding={6}>
      <VStack gap={2}>
        <Heading level={1} ref={heading} tabIndex={-1}>{t('inbox')}</Heading>
        <Text as="p" color="secondary">{t('inboxIntro')}</Text>
      </VStack>
      {failed && <HStack align="center" wrap="wrap" gap={2}>
        <Text as="p" color="secondary" role="status">{t('inboxRefreshFailed')}</Text>
        <Action labeled label={t('retry')} icon={ArrowPathIcon} onClick={() => void desktop.refreshInbox()} />
      </HStack>}
      {data?.items.length ? <ul className="record-list" aria-label={t('inbox')}>
        {data.items.map(item => <li key={item.id}>
          <RowButton onClick={() => void desktop.openInboxSource(item)}>
            <VStack as="span" className="room-name" gap={1}>
              <Text maxLines={2} weight="semibold">{item.preview || t('inboxNoPreview')}</Text>
              <Text size="sm" color="secondary">
                {item.actorName} · {t(item.actorType)} · {item.title} · <time dateTime={new Date(item.date).toISOString()}>{dateFormat.format(item.date)}</time>
              </Text>
            </VStack>
            <HStack as="span" className="row-tail"><ChevronRightIcon aria-hidden="true" /></HStack>
          </RowButton>
        </li>)}
      </ul> : (data || !failed) && <Text as="p" color="secondary" role="status">
        {t(!data ? 'inboxLoading' : data.pendingCount ? 'inboxEmptyPage' : 'inboxEmpty')}
      </Text>}
      {(cursor || data?.nextCursor) && <HStack as="nav" aria-label={t('inboxPageNav')} gap={2}>
        <Action labeled label={t('inboxPrevious')} icon={ArrowLeftIcon} disabled={!cursor} onClick={() => void desktop.refreshInbox('previous')} />
        <Action labeled label={t('inboxNext')} icon={ArrowRightIcon} disabled={!data?.nextCursor} onClick={() => void desktop.refreshInbox('next')} />
      </HStack>}
    </VStack>
  </LayoutContent>} />;
}
