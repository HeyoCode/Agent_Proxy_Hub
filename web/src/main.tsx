import React from 'react';
import ReactDOM from 'react-dom/client';
import '@fontsource-variable/plus-jakarta-sans';
import './styles/inter-cyrillic.css';
import '@fontsource-variable/jetbrains-mono';
import { App } from './App';
import { FloatingMiniCard } from './components/FloatingMiniCard';
import { TrayQuickPanel } from './components/TrayQuickPanel';
import { I18nProvider } from './i18n';
import { applyResolvedTheme, loadThemePreference, resolveTheme } from './theme';
import './styles/nordic-dashboard.css';

const params = new URLSearchParams(window.location.search);
const isTrayMode = params.get('tray') === '1';
const isMiniMode = params.get('mini') === '1';
if (isTrayMode) {
  document.documentElement.setAttribute('data-tray', '1');
} else if (isMiniMode) {
  document.documentElement.setAttribute('data-mini', '1');
}

// 启动即同步主题并监听系统深浅色与跨窗口偏好变更
const syncTheme = () => applyResolvedTheme(resolveTheme(loadThemePreference()));
syncTheme();
if (typeof window !== 'undefined' && window.matchMedia) {
  const mql = window.matchMedia('(prefers-color-scheme: dark)');
  mql.addEventListener?.('change', syncTheme);
}
window.addEventListener('storage', e => {
  if (e.key === 'aph_theme_mode') syncTheme();
});

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <I18nProvider>
      {isMiniMode ? <FloatingMiniCard /> : (isTrayMode ? <TrayQuickPanel /> : <App />)}
    </I18nProvider>
  </React.StrictMode>
);
