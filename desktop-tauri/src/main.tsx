import '@astryxdesign/core/reset.css';
import '@astryxdesign/core/astryx.css';
import 'katex/dist/katex.min.css';
import './desktop.css';
import { Theme } from '@astryxdesign/core/theme';
import { neutralTheme } from '@astryxdesign/theme-neutral/built';
import { createRoot } from 'react-dom/client';
import { Shell } from './shell';
import { Desktop } from './state';

createRoot(document.getElementById('root')!).render(
  <Theme theme={neutralTheme} mode="system"><Shell desktop={new Desktop()} /></Theme>,
);
