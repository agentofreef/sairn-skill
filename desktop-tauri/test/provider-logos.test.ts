import assert from 'node:assert/strict';
import { test } from 'node:test';
import { providerVendor } from '../src/provider-logos';

test('the model id names the vendor first, then the service host, else no logo', () => {
  for (const [model, baseUrl, vendor] of [
    ['gpt-6.2-sol', 'https://proxy.example/v1', 'openai'],
    ['o4-mini', undefined, 'openai'],
    ['claude-sonnet-4-5-20250929', 'https://openrouter.ai/api/v1', 'claude'],
    ['deepseek-chat', undefined, 'deepseek'],
    ['kimi-k2-turbo-preview', undefined, 'kimi'],
    ['moonshot-v1-8k', undefined, 'kimi'],
    ['gemini-2.5-pro', undefined, 'gemini'],
    ['qwen3-coder-plus', undefined, 'qwen'],
    ['glm-4.6', undefined, 'zhipu'],
    ['grok-4', undefined, 'grok'],
    ['doubao-seed-1-6', undefined, 'doubao'],
    ['MiniMax-M2', undefined, 'minimax'],
    ['mistral-large-latest', undefined, 'mistral'],
    ['custom-model', 'https://api.deepseek.com', 'deepseek'],
    ['custom-model', 'https://api.anthropic.com', 'claude'],
    ['custom-model', 'https://api.openai.com/v1', 'openai'],
    ['custom-model', 'https://api.moonshot.cn/v1', 'kimi'],
    ['custom-model', 'https://dashscope.aliyuncs.com/compatible-mode/v1', 'qwen'],
    ['custom-model', 'https://open.bigmodel.cn/api/paas/v4', 'zhipu'],
    ['custom-model', 'https://proxy.example/v1', undefined],
    [null, undefined, undefined],
  ] as const) {
    assert.equal(providerVendor(model, baseUrl), vendor, `${model} @ ${baseUrl}`);
  }
});
