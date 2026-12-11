import '@astryxdesign/core/reset.css';
import '@astryxdesign/core/astryx.css';
import 'katex/dist/katex.min.css';
import './desktop.css';
import { defineTheme, Theme } from '@astryxdesign/core/theme';
import { neutralTheme } from '@astryxdesign/theme-neutral/built';
import { createRoot } from 'react-dom/client';
import { Shell } from './shell';
import { Desktop } from './state';

const sansStack = "'PingFang SC', 'Hiragino Sans GB', 'Noto Sans SC', 'Microsoft YaHei', -apple-system, BlinkMacSystemFont, 'Segoe UI', ui-sans-serif, system-ui, sans-serif";
const monoStack = "ui-monospace, 'SF Mono', Menlo, Consolas, monospace";

const sairnGraphiteTheme = defineTheme({
  name: 'sairn-graphite',
  extends: neutralTheme,
  tokens: {
    '--font-family-body': sansStack,
    '--font-family-heading': sansStack,
    '--font-family-code': monoStack,
    '--radius-inner': '0.375rem',
    '--radius-element': '0.625rem',
    '--radius-container': '1rem',
    '--color-background-surface': ['oklch(1 0 0)', 'oklch(0.205 0 0)'],
    '--color-background-body': ['oklch(0.985 0 0)', 'oklch(0.182 0 0)'],
    '--color-background-card': ['oklch(0.995 0 0)', 'oklch(0.165 0 0)'],
    '--color-background-muted': ['oklch(0.97 0 0)', 'oklch(0.192 0 0)'],
    '--color-background-popover': ['oklch(1 0 0)', 'oklch(0.235 0 0)'],
    '--color-border': ['oklch(0.922 0 0)', 'oklch(0.269 0 0)'],
    '--color-border-emphasized': ['oklch(0.85 0 0)', 'oklch(0.371 0 0)'],
    '--color-border-error': ['oklch(0.51 0.215 27.325)', 'oklch(0.74 0.18 22.216)'],
    '--color-text-primary': ['oklch(0.145 0 0)', 'oklch(0.985 0 0)'],
    '--color-text-secondary': ['oklch(0.42 0 0)', 'oklch(0.78 0 0)'],
    '--color-text-disabled': ['oklch(0.50 0 0)', 'oklch(0.68 0 0)'],
    '--color-text-accent': ['oklch(0.205 0 0)', 'oklch(0.922 0 0)'],
    '--color-icon-primary': ['oklch(0.145 0 0)', 'oklch(0.985 0 0)'],
    '--color-icon-secondary': ['oklch(0.42 0 0)', 'oklch(0.78 0 0)'],
    '--color-icon-disabled': ['oklch(0.50 0 0)', 'oklch(0.68 0 0)'],
    '--color-icon-accent': ['oklch(0.205 0 0)', 'oklch(0.922 0 0)'],
    '--color-accent': ['oklch(0.205 0 0)', 'oklch(0.922 0 0)'],
    '--color-accent-muted': ['oklch(0.95 0 0)', 'oklch(0.269 0 0)'],
    '--color-on-accent': ['oklch(0.985 0 0)', 'oklch(0.205 0 0)'],
    '--color-error': ['oklch(0.51 0.215 27.325)', 'oklch(0.74 0.18 22.216)'],
    '--color-error-muted': ['oklch(0.96 0.022 25)', 'oklch(0.25 0.05 22)'],
    '--color-text-error': ['oklch(0.51 0.215 27.325)', 'oklch(0.74 0.18 22.216)'],
    '--color-icon-error': ['oklch(0.51 0.215 27.325)', 'oklch(0.74 0.18 22.216)'],
    '--color-success': ['oklch(0.46 0.135 155)', 'oklch(0.76 0.14 155)'],
    '--color-success-muted': ['oklch(0.955 0.024 155)', 'oklch(0.24 0.04 155)'],
    '--color-text-success': ['oklch(0.46 0.135 155)', 'oklch(0.76 0.14 155)'],
    '--color-icon-success': ['oklch(0.46 0.135 155)', 'oklch(0.76 0.14 155)'],
    '--color-warning': ['oklch(0.50 0.13 70)', 'oklch(0.80 0.125 78)'],
    '--color-warning-muted': ['oklch(0.965 0.028 80)', 'oklch(0.26 0.038 75)'],
    '--color-text-warning': ['oklch(0.50 0.13 70)', 'oklch(0.80 0.125 78)'],
    '--color-icon-warning': ['oklch(0.50 0.13 70)', 'oklch(0.80 0.125 78)'],
    '--focus-outline-color': ['oklch(0.45 0 0)', 'oklch(0.708 0 0)'],
  },
});

createRoot(document.getElementById('root')!).render(
  <Theme theme={sairnGraphiteTheme} mode="system"><Shell desktop={new Desktop()} /></Theme>,
);
