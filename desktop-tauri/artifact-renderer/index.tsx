'use client';

import React, { createContext, useContext, useEffect, useRef, useState } from 'react';
import { createLibrary, defineComponent, Renderer } from '@openuidev/react-lang';
import { z } from 'zod/v4';
import { Button } from '@astryxdesign/core/Button';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { ProgressBar } from '@astryxdesign/core/ProgressBar';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Text } from '@astryxdesign/core/Text';
import { TextInput } from '@astryxdesign/core/TextInput';

const label = z.string().min(1).max(320);
const amount = z.int().min(0).max(1_000_000_000);
const block = z.discriminatedUnion('type', [
  z.object({ type: z.literal('text'), value: z.string().max(8000) }),
  z.object({ type: z.literal('metric'), label, value: z.string().max(8000) }),
  z.object({ type: z.literal('bar'), label, percent: z.int().min(0).max(100) }),
  z.object({ type: z.literal('calculator'), label, unit: z.string().max(64), base: amount.default(0), rate: amount.min(1) }),
  z.object({ type: z.literal('poll'), label, options: z.array(label).min(2).max(12) }),
]);
const viewSchema = z.object({
  id: z.string().regex(/^art_[a-f0-9]{32}$/), revision: z.int().positive(),
  document: z.object({ schema_version: z.literal(1), title: label, summary: z.string().max(1200), blocks: z.array(block).min(1).max(48) }),
  counts: z.array(z.int().nonnegative()).max(12).default([]), choice: z.int().nonnegative().optional(), can_vote: z.boolean(),
});
export type Artifact = z.infer<typeof viewSchema>;
export function parseArtifact(id: string, raw: unknown): Artifact {
  const view = viewSchema.parse(raw);
  const polls = view.document.blocks.filter(item => item.type === 'poll');
  if (view.id !== id || polls.length > 1 || (polls[0]?.options.length ?? 0) !== view.counts.length ||
      (view.choice !== undefined && view.choice >= view.counts.length) ||
      view.document.blocks.filter(item => item.type === 'calculator').length > 1) throw new Error('invalid_artifact');
  return view;
}

type Action = { action: 'vote'; revision: number; choice: number; key: string }
  | { action: 'calculate'; revision: number; quantity: number };
export type ArtifactRequest = (id: string, action?: Action) => Promise<unknown>;
type Props = { id: string; locale: string; request: ArtifactRequest };
type Display = {
  view: Artifact; chinese: boolean; busy: boolean; result?: string; quantity: string;
  setQuantity(value: string): void; selected?: number; select(index: number): void; submit(action: Action): void;
};
const Content = createContext<Display | null>(null);

function BlockAt({ index }: { index: number }) {
  const context = useContext(Content);
  if (!context) return null;
  const { view, chinese, busy, quantity, setQuantity, selected, select, submit, result } = context;
  const item = view.document.blocks[index];
  switch (item.type) {
    case 'text': return <Text>{item.value}</Text>;
    case 'metric': return <VStack gap={1}><Text color="secondary" size="sm">{item.label}</Text><Text weight="semibold" size="lg">{item.value}</Text></VStack>;
    case 'bar': return <ProgressBar label={item.label} value={item.percent} hasValueLabel />;
    case 'calculator': return <VStack gap={2}>
      <TextInput label={item.label} value={quantity} onChange={setQuantity} isDisabled={busy} />
      <Text size="sm" color="secondary">{item.base} + {item.rate} × {item.label} · {item.unit}</Text>
      <Button label={chinese ? '计算' : 'Calculate'} size="sm" variant="secondary"
        isDisabled={busy || !/^\d{1,7}$/.test(quantity) || Number(quantity) > 1_000_000}
        onClick={() => submit({ action: 'calculate', quantity: Number(quantity), revision: view.revision })} />
      {result && <output>{result}</output>}
    </VStack>;
    case 'poll': {
      const total = view.counts.reduce((sum, count) => sum + count, 0);
      const allowed = view.can_vote && view.choice === undefined;
      return <VStack gap={2}>
        <Text weight="semibold">{item.label}</Text>
        {item.options.map((option, choice) => <VStack gap={1} key={choice}>
          <ProgressBar label={`${view.choice === choice ? '✓ ' : ''}${option}`} value={view.counts[choice]} max={total || 1}
            hasValueLabel formatValueLabel={() => `${view.counts[choice]} / ${total}`} />
          {allowed && <Button label={selected === choice ? (chinese ? '已选择' : 'Selected') : `${chinese ? '选择' : 'Select'} ${option}`}
            size="sm" variant={selected === choice ? 'secondary' : 'ghost'} isDisabled={busy} onClick={() => select(choice)} />}
        </VStack>)}
        {allowed && selected !== undefined && <Button size="sm" variant="primary" isDisabled={busy}
          label={`${chinese ? '确认投票（不可更改）' : 'Confirm final vote'} · ${item.options[selected]}`}
          onClick={() => submit({ action: 'vote', revision: view.revision, choice: selected, key: crypto.randomUUID().replaceAll('-', '') })} />}
      </VStack>;
    }
  }
}

const entry = defineComponent({
  name: 'Entry', description: 'Render a validated document block by position', props: z.object({ index: z.number() }),
  component: ({ props }) => <BlockAt index={props.index} />,
});
const panel = defineComponent({
  name: 'Panel', description: 'Ordered document', props: z.object({ children: z.array(entry.ref) }),
  component: ({ props, renderNode }) => <VStack gap={4}>{renderNode(props.children)}</VStack>,
});
const library = createLibrary({ root: 'Panel', components: [panel, entry] });

export function ArtifactBody(props: Display) {
  const { blocks, title, summary } = props.view.document;
  const program = `root = Panel([${blocks.map((_, index) => `Entry(${index})`).join(', ')}])`;
  return <Content.Provider value={props}>
    <Text weight="semibold">{title} · v{props.view.revision}</Text>
    <Text color="secondary">{summary}</Text>
    <Renderer response={program} library={library} isStreaming={false} />
  </Content.Provider>;
}

export function ArtifactView(props: Props) {
  return <Viewer key={props.id} {...props} />;
}

function Viewer({ id, request, locale }: Props) {
  const chinese = locale.startsWith('zh');
  const [open, setOpen] = useState(false);
  const [full, setFull] = useState(false);
  const [view, setView] = useState<Artifact>();
  const [busy, setBusy] = useState(false);
  const [issue, setIssue] = useState('');
  const [selected, select] = useState<number>();
  const [quantity, edit] = useState('1');
  const [result, setResult] = useState<string>();
  const pending = useRef(false);
  const active = useRef(true);
  useEffect(() => {
    active.current = true;
    return () => { active.current = false; };
  }, []);

  async function run(action?: Action) {
    if (pending.current || (issue && action)) return;
    pending.current = true;
    setBusy(true);
    try {
      if (action) {
        const response = await request(id, action);
        if (!active.current) return;
        const receipt = z.object({ id: z.literal(id), revision: z.literal(action.revision), action: z.string().optional(),
          result: z.int().optional(), unit: z.string().optional() }).parse(response);
        if (action.action === 'calculate') {
          if (receipt.result === undefined || !receipt.unit) throw new Error('invalid_result');
          setResult(`${receipt.result} ${receipt.unit}`);
          return;
        }
        if (receipt.action !== 'vote') throw new Error('invalid_vote');
        select(undefined);
      }
      const next = parseArtifact(id, await request(id));
      if (!active.current) return;
      if (next.revision !== view?.revision) {
        setResult(undefined);
        edit('1');
      }
      if (!next.can_vote || next.choice !== undefined || next.revision !== view?.revision) select(undefined);
      setView(next);
      setIssue('');
    } catch (error) {
      if (!active.current) return;
      const { status, code } = (error ?? {}) as { status?: number; code?: string };
      if ([401, 403, 404, 410].includes(status ?? 0) || code === 'session_changed') {
        setView(undefined);
        setIssue(chinese ? '内容已撤回或无权访问。' : 'Withdrawn or no access.');
      } else if (status === 409) {
        setIssue(chinese ? '内容或投票状态已变更，请刷新后确认。' : 'State changed. Refresh and review before acting.');
      } else {
        setIssue(chinese ? '无法确认最新状态，请刷新重试。' : 'Could not confirm the latest state. Refresh to retry.');
      }
    } finally {
      pending.current = false;
      if (active.current) setBusy(false);
    }
  }

  useEffect(() => {
    if (!open || !view) return;
    const refresh = () => { if (!document.hidden) void run(); };
    const timer = window.setInterval(refresh, 30000);
    document.addEventListener('visibilitychange', refresh);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener('visibilitychange', refresh);
    };
  }, [open, view, request, locale]);

  if (!open) return <Button size="sm" variant="secondary" label={chinese ? '打开 Artifact' : 'Open artifact'}
    onClick={() => { setOpen(true); void run(); }} />;
  const body = <VStack gap={3}>
    <HStack gap={2}>
      <Button size="sm" variant="secondary" label={chinese ? '刷新' : 'Refresh'} isDisabled={busy} onClick={() => void run()} />
      {!full && <Button size="sm" variant="ghost" label={chinese ? '全屏' : 'Full screen'} onClick={() => setFull(true)} />}
      <Button size="sm" variant="ghost" label={chinese ? '收起' : 'Collapse'} onClick={() => full ? setFull(false) : setOpen(false)} />
    </HStack>
    {issue && <p role="alert">{issue}</p>}
    {busy && !view && <Text>{chinese ? '正在读取…' : 'Loading…'}</Text>}
    {view && <ArtifactBody view={view} chinese={chinese} busy={busy || !!issue} selected={selected} select={select}
      quantity={quantity} setQuantity={value => { edit(value); setResult(undefined); }} result={result} submit={run} />}
  </VStack>;
  return full ? <Dialog isOpen variant="fullscreen" onOpenChange={setFull}>
    <DialogHeader title="Artifact" />{body}
  </Dialog> : body;
}
