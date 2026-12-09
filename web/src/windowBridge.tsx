import React from 'react';

type WindowEdge = 'n' | 's' | 'w' | 'e' | 'nw' | 'ne' | 'sw' | 'se';

export interface NativeBridgePayload {
  type:
    | 'window:drag'
    | 'window:resize'
    | 'window:minimize'
    | 'window:toggleMaximize'
    | 'window:hideToTray'
    | 'window:toggleMini'
    | 'window:preferencesSync'
    | 'window:openUrl'
    | 'window:requestAttention'
    | 'tray:openMain'
    | 'tray:hide'
    | 'tray:exitApp'
    | 'tray:toggleMini'
    | 'tray:resize'
    | 'mini:drag'
    | 'mini:openMain'
    | 'mini:close'
    | 'mini:resize';
  edge?: WindowEdge;
  url?: string;
  height?: number;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: {
      invoke: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
    };
    chrome?: {
      webview?: {
        postMessage: (msg: unknown) => void;
        addEventListener?: (name: string, fn: (e: { data: unknown }) => void) => void;
        removeEventListener?: (name: string, fn: (e: { data: unknown }) => void) => void;
      };
    };
    webkit?: {
      messageHandlers?: {
        windowControl?: {
          postMessage: (msg: unknown) => void;
        };
      };
    };
  }
}

export function isDesktopShell(): boolean {
  return Boolean(
    window.__TAURI_INTERNALS__ ||
      window.chrome?.webview ||
      window.webkit?.messageHandlers?.windowControl
  );
}

const TAURI_RESIZE_DIR: Record<WindowEdge, string> = {
  n: 'North',
  s: 'South',
  w: 'West',
  e: 'East',
  nw: 'NorthWest',
  ne: 'NorthEast',
  sw: 'SouthWest',
  se: 'SouthEast'
};

export function sendWindowCommand(payload: NativeBridgePayload): void {
  if (window.__TAURI_INTERNALS__?.invoke) {
    if (payload.type === 'window:resize' && payload.edge) {
      void window.__TAURI_INTERNALS__
        .invoke('plugin:window|start_resize_dragging', { value: TAURI_RESIZE_DIR[payload.edge] })
        .catch(err => {
          console.warn('[windowBridge] start_resize_dragging failed:', err);
        });
      return;
    }
    void window.__TAURI_INTERNALS__
      .invoke('desktop_bridge_command', { payload })
      .catch(err => {
        console.warn('[windowBridge] desktop_bridge_command failed:', payload.type, err);
      });
    return;
  }
  if (window.chrome?.webview) {
    window.chrome.webview.postMessage(payload);
    return;
  }
  if (window.webkit?.messageHandlers?.windowControl) {
    window.webkit.messageHandlers.windowControl.postMessage(payload);
  }
}

export function startWindowDrag(e: React.MouseEvent): void {
  if (e.button !== 0) return;
  const target = e.target as HTMLElement | null;
  if (target?.closest('button, a, input, select, textarea, label, [data-no-drag="true"]')) {
    return;
  }
  sendWindowCommand({ type: 'window:drag' });
}

export function toggleWindowMaximizeOnDoubleClick(e: React.MouseEvent): void {
  const target = e.target as HTMLElement | null;
  if (target?.closest('button, a, input, select, textarea, label, [data-no-drag="true"]')) {
    return;
  }
  sendWindowCommand({ type: 'window:toggleMaximize' });
}

export function subscribeMaximizedState(onChange: (maximized: boolean) => void): () => void {
  return subscribeHostMessage(data => {
    if ((data as { type?: string }).type === 'window:maximizedState') {
      onChange(Boolean((data as { maximized?: boolean }).maximized));
    }
  });
}

export function subscribeTrayShown(onShown: () => void): () => void {
  return subscribeTrayVisibility(visible => {
    if (visible) onShown();
  });
}

export function subscribeTrayVisibility(onChange: (visible: boolean) => void): () => void {
  return subscribeHostMessage(data => {
    const type = (data as { type?: string }).type;
    if (type === 'tray:shown') onChange(true);
    else if (type === 'tray:hidden') onChange(false);
  });
}

export function subscribeMiniVisibility(onChange: (visible: boolean) => void): () => void {
  return subscribeHostMessage(data => {
    const type = (data as { type?: string }).type;
    if (type === 'mini:shown') onChange(true);
    else if (type === 'mini:hidden') onChange(false);
  });
}

function subscribeHostMessage(onPayload: (data: Record<string, unknown>) => void): () => void {
  const dispatch = (raw: unknown) => {
    try {
      const data = typeof raw === 'string' ? JSON.parse(raw) : raw;
      if (data && typeof data === 'object') {
        onPayload(data as Record<string, unknown>);
      }
    } catch {
      // 忽略无关消息
    }
  };

  const webview = window.chrome?.webview;
  if (!window.__TAURI_INTERNALS__ && webview?.addEventListener) {
    const handler = (ev: { data: unknown }) => dispatch(ev.data);
    webview.addEventListener('message', handler);
    return () => webview.removeEventListener?.('message', handler);
  }

  // Tauri v2、macOS WKWebView 或浏览器上下文监听 window message 事件
  const winHandler = (ev: MessageEvent) => dispatch(ev.data);
  window.addEventListener('message', winHandler);
  return () => window.removeEventListener('message', winHandler);
}

const EDGE_HANDLES: { edge: WindowEdge; className: string }[] = [
  { edge: 'n', className: 'win-edge win-edge-n' },
  { edge: 's', className: 'win-edge win-edge-s' },
  { edge: 'w', className: 'win-edge win-edge-w' },
  { edge: 'e', className: 'win-edge win-edge-e' },
  { edge: 'nw', className: 'win-edge win-edge-nw' },
  { edge: 'ne', className: 'win-edge win-edge-ne' },
  { edge: 'sw', className: 'win-edge win-edge-sw' },
  { edge: 'se', className: 'win-edge win-edge-se' }
];

export const WindowResizeHandles: React.FC = () => (
  <>
    {EDGE_HANDLES.map(h => (
      <div
        key={h.edge}
        className={h.className}
        aria-hidden="true"
        onMouseDown={e => {
          if (e.button === 0) {
            e.preventDefault();
            sendWindowCommand({ type: 'window:resize', edge: h.edge });
          }
        }}
      />
    ))}
  </>
);
