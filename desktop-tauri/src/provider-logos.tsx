import { createElement, type ReactNode } from 'react';
import { logoData } from './provider-logo-data';

export type Vendor = keyof typeof logoData;

// The model id names the vendor even behind a proxy or an OpenAI-compatible gateway; order matters.
const byModel: [RegExp, Vendor][] = [
  [/claude/i, 'claude'],
  [/deepseek/i, 'deepseek'],
  [/kimi|moonshot/i, 'kimi'],
  [/gemini|gemma/i, 'gemini'],
  [/qwen|qwq/i, 'qwen'],
  [/(^|[^a-z])(chat)?glm/i, 'zhipu'],
  [/grok/i, 'grok'],
  [/doubao/i, 'doubao'],
  [/minimax|abab/i, 'minimax'],
  [/mistral|mixtral|codestral|ministral|magistral|devstral|pixtral/i, 'mistral'],
  [/(^|[/_-])(chatgpt|gpt|o\d+)([-_.]|$)/i, 'openai'],
];

const byHost: [RegExp, Vendor][] = [
  [/(^|\.)openai\.com$/, 'openai'],
  [/(^|\.)anthropic\.com$/, 'claude'],
  [/(^|\.)deepseek\.com$/, 'deepseek'],
  [/(^|\.)(moonshot\.(cn|ai)|kimi\.(com|ai))$/, 'kimi'],
  [/(^|\.)generativelanguage\.googleapis\.com$/, 'gemini'],
  [/(^|\.)dashscope(-intl)?\.aliyuncs\.com$/, 'qwen'],
  [/(^|\.)(bigmodel\.cn|z\.ai)$/, 'zhipu'],
  [/(^|\.)x\.ai$/, 'grok'],
  [/(^|\.)volces\.com$/, 'doubao'],
  [/(^|\.)minimaxi?\.(com|chat|io)$/, 'minimax'],
  [/(^|\.)mistral\.ai$/, 'mistral'],
];

export function providerVendor(model?: string | null, baseUrl?: string): Vendor | undefined {
  const named = model ? byModel.find(([pattern]) => pattern.test(model))?.[1] : undefined;
  if (named) return named;
  let host = '';
  try { host = baseUrl ? new URL(baseUrl).hostname.toLowerCase() : ''; } catch { return undefined; }
  return host ? byHost.find(([pattern]) => pattern.test(host))?.[1] : undefined;
}

type LogoNode = readonly [string, Readonly<Record<string, string>>, (readonly LogoNode[])?];
type LogoData = { nodes: readonly LogoNode[]; fill?: string; fillRule?: 'evenodd' | 'nonzero' };

function render(nodes: readonly LogoNode[]): ReactNode[] {
  return nodes.map(([tag, attrs, children], index) => createElement(tag, { ...attrs, key: index }, children && render(children)));
}

// A vendor's mark at `size` pixels; single-colour marks follow the text colour.
export function ProviderLogo({ vendor, size = 20, className }: { vendor: Vendor; size?: number; className?: string }) {
  const { nodes, ...root } = logoData[vendor] as unknown as LogoData;
  return <svg className={className ? `provider-logo ${className}` : 'provider-logo'} data-provider={vendor} viewBox="0 0 24 24"
    width={size} height={size} {...root} aria-hidden="true" focusable="false">{render(nodes)}</svg>;
}
