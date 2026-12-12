import type { ComponentProps, MouseEventHandler, ReactNode } from 'react';
import { Avatar } from '@astryxdesign/core/Avatar';
import { Button } from '@astryxdesign/core/Button';
import { Heading } from '@astryxdesign/core/Heading';
import { Icon, type IconType } from '@astryxdesign/core/Icon';
import { IconButton } from '@astryxdesign/core/IconButton';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { CpuChipIcon, GlobeAltIcon, LockClosedIcon, EyeSlashIcon, BellIcon } from '@heroicons/react/24/outline';
import type { Presence, Room } from './model';
import type { Translate } from './locale';

export function Action({ label, icon, onClick, disabled, busy, primary, destructive, type, labeled, current }: {
  label: string; icon: IconType; onClick?: MouseEventHandler<HTMLButtonElement>; disabled?: boolean; busy?: boolean;
  primary?: boolean; destructive?: boolean; type?: 'button' | 'submit'; labeled?: boolean; current?: boolean;
}) {
  const Control = labeled ? Button : IconButton;
  return <Control label={label} tooltip={labeled ? undefined : label} size="md" icon={<Icon icon={icon} />} onClick={onClick} type={type}
    aria-current={current ? 'page' : undefined} isDisabled={disabled} isLoading={busy}
    variant={destructive ? 'destructive' : primary ? 'primary' : 'ghost'} />;
}

export function Mark(props: ComponentProps<'svg'>) {
  return <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false" fill="currentColor" {...props}>
    <path opacity=".54" d="M4.1 12.2 Q4.6 14.85 8.2 14.85 H14.7 L19.85 12 Q19.7 10.4 17.5 10.4 H8 Z" />
    <path d="M23 2.75 H14.7 Q13.4 2.75 12.15 3.45 L6.55 6.55 C4.45 7.65 3.65 9.1 3.65 11.2 Q3.65 12.5 4.2 13.2 Z" />
    <path d="M1 21.25 H9.2 Q10.45 21.25 11.65 20.6 L17.7 17.3 C19.55 16.25 20.25 14.75 20.25 12.9 Q20.25 11.65 19.65 10.85 Z" />
  </svg>;
}

export function RowButton({ children, compact, ...props }: ComponentProps<'button'> & { compact?: boolean }) {
  return <button {...props} type="button" className="row-control"><HStack as="span" align="center" gap={compact ? 2 : 3} padding={compact ? 2 : 3}>
    {children}
  </HStack></button>;
}

export function Identity({ name, src, presence, t }: { name: string; src?: string; presence?: Presence; t: Translate }) {
  return <HStack as="span" className="identity" data-presence={presence} aria-label={presence ? `${name} · ${t(presence)}` : undefined}
    role={presence ? 'img' : undefined}>
    <Avatar name={name} src={src} size="md" />
    {presence && <CpuChipIcon className="agent-mark" title={t(presence)} aria-hidden="true" />}
  </HStack>;
}

export function Visibility({ value, t }: { value: Room['visibility']; t: Translate }) {
  if (!value) return null;
  const Graphic = value === 'public' ? GlobeAltIcon : value === 'private' ? LockClosedIcon : EyeSlashIcon;
  return <HStack as="span" className="inline-symbol" role="img" aria-label={t(value)}><Graphic title={t(value)} aria-hidden="true" /></HStack>;
}

export function Unread({ count, t }: { count: number; t: Translate }) {
  if (count <= 0) return null;
  return <HStack as="span" gap={1} align="center" className="unread" role="img" aria-label={`${count} ${t('unread')}`}>
    <BellIcon title={`${count} ${t('unread')}`} aria-hidden="true" /><Text size="xsm" color="inherit">{count > 99 ? '99+' : count}</Text>
  </HStack>;
}

export function Empty({ title, description, children }: { title: string; description?: string; children?: ReactNode }) {
  return <VStack as="section" className="empty-pane" padding={5} gap={2} justify="center" align="center">
    <Heading level={3} accessibilityLevel={2}>{title}</Heading>
    {description && <Text as="p" color="secondary">{description}</Text>}{children}
  </VStack>;
}

export function Notice({ children }: { children: ReactNode }) {
  return children ? <p className="notice" role="status"><Text color="secondary">{children}</Text></p> : null;
}

export async function copyText(text: string) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

export const displayRoom = (room: Room, t: Translate) => room.system ? t('system') : room.name;

export function stripMarkdown(raw?: string) {
  if (!raw) return '';
  return raw
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/!\[[^\]]*\]\([^)]*\)/g, '')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/^#{1,6}\s+/gm, '')
    .replace(/[*_~>]+/g, '')
    .replace(/\s+/g, ' ')
    .trim();
}
