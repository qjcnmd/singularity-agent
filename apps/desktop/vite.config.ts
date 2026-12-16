import fs from 'node:fs'
import path from 'node:path'
import { defineConfig, type Plugin, type PluginOption } from 'vite'
import react from '@vitejs/plugin-react'

function stripLegacyKatexFonts(): Plugin {
  return {
    name: 'strip-legacy-katex-fonts',
    generateBundle(_options, bundle) {
      for (const [fileName, output] of Object.entries(bundle)) {
        if (output.type !== 'asset') continue
        if (/\.(?:ttf|woff)$/i.test(fileName)) {
          delete bundle[fileName]
          continue
        }
        if (fileName.endsWith('.css') && typeof output.source === 'string') {
          output.source = output.source
            .replace(/,\s*url\([^)]+\.(?:woff|ttf)\)\s*format\((?:"|')?(?:woff|truetype)(?:"|')?\)/gi, '')
            .replace(/url\([^)]+\.(?:woff|ttf)\)\s*format\((?:"|')?(?:woff|truetype)(?:"|')?\)\s*,?/gi, '')
        }
      }
    },
  }
}

function stubElkjs(): Plugin {
  const virtualId = '\0virtual:elkjs-stub'
  return {
    name: 'stub-elkjs',
    enforce: 'pre',
    resolveId(source, importer) {
      if (importer && /^\.\/elk-[^/]+\.mjs$/.test(source) && /[\\/]mermaid[\\/]dist[\\/]chunks[\\/]mermaid\.core[\\/]/.test(importer)) {
        const dir = path.dirname(importer)
        const dagreChunk = fs.readdirSync(dir).find(name => /^dagre-[^/]+\.mjs$/.test(name))
        if (dagreChunk) return path.join(dir, dagreChunk)
      }
      if (source === 'elkjs' || source.startsWith('elkjs/')) return virtualId
      return null
    },
    load(id) {
      if (id === virtualId) {
        return 'export default class ELK { async layout() { throw new Error("ELK layout is not bundled") } }\n'
      }
      return null
    },
  }
}

function devBridgeTauriShim(wsUrl: string): Plugin {
  const coreId = '\0virtual:dev-bridge-tauri-core'
  const eventId = '\0virtual:dev-bridge-tauri-event'
  const webviewId = '\0virtual:dev-bridge-tauri-webview'
  const coreSource = `
const WS_URL = ${JSON.stringify(wsUrl)};
let socket = null;
let socketReady = null;
let nextId = 1;
let activeChannel = null;
let pendingConnect = [];
const pendingRpc = new Map();

function rejectAll(reason) {
  for (const entry of pendingRpc.values()) entry.reject(reason);
  pendingRpc.clear();
  for (const entry of pendingConnect) entry.reject(reason);
  pendingConnect = [];
}

function ensureSocket() {
  if (socket && (socket.readyState === WebSocket.OPEN || socket.readyState === WebSocket.CONNECTING)) {
    return socketReady;
  }
  socketReady = new Promise((resolve, reject) => {
    const ws = new WebSocket(WS_URL);
    socket = ws;
    ws.addEventListener('open', () => resolve(ws));
    ws.addEventListener('error', () => {
      const err = new Error('Dev bridge WebSocket connection failed');
      reject(err);
      rejectAll(err);
    });
    ws.addEventListener('close', () => {
      if (socket === ws) { socket = null; socketReady = null; }
      rejectAll(new Error('Dev bridge WebSocket closed'));
    });
    ws.addEventListener('message', event => {
      const msg = JSON.parse(String(event.data));
      if (typeof msg.id === 'number') {
        const entry = pendingRpc.get(msg.id);
        if (entry) { pendingRpc.delete(msg.id); entry.resolve(msg.response); }
        return;
      }
      if (msg.type === 'ready' && pendingConnect.length > 0) {
        const waiters = pendingConnect;
        pendingConnect = [];
        for (const waiter of waiters) waiter.resolve(msg);
        return;
      }
      activeChannel?.onmessage?.(msg);
    });
  });
  return socketReady;
}

export class Channel {
  constructor(onmessage) { this.onmessage = onmessage; }
}

export async function invoke(cmd, args) {
  if (cmd === 'desktop_connect') {
    activeChannel = args?.channel ?? null;
    const ws = await ensureSocket();
    return new Promise((resolve, reject) => {
      pendingConnect.push({ resolve, reject });
      ws.send(JSON.stringify({ type: 'connect' }));
    });
  }
  if (cmd === 'desktop_rpc') {
    const ws = await ensureSocket();
    const id = nextId++;
    return new Promise((resolve, reject) => {
      pendingRpc.set(id, { resolve, reject });
      ws.send(JSON.stringify({ id, request: args?.request }));
    });
  }
  if (cmd === 'desktop_reload') { window.location.reload(); return; }
  if (cmd === 'desktop_set_theme' || cmd === 'desktop_show' || cmd === 'desktop_flushed' || cmd === 'desktop_quit') return;
  if (cmd === 'desktop_open_path' || cmd === 'desktop_reveal_path') {
    throw new Error(\`dev:bridge 模式暂不支持调用系统命令: \${cmd}\`);
  }
  if (cmd === 'desktop_pick_directory') return null;
  if (cmd === 'desktop_pick_files') return [];
  if (cmd === 'desktop_read_attachment') return null;
  throw new Error(\`Unsupported Tauri command in dev:bridge: \${cmd}\`);
}
`
  return {
    name: 'dev-bridge-tauri-shim',
    apply: 'serve',
    enforce: 'pre',
    resolveId(source) {
      if (source === '@tauri-apps/api/core') return coreId
      if (source === '@tauri-apps/api/event') return eventId
      if (source === '@tauri-apps/api/webviewWindow') return webviewId
      return null
    },
    load(id) {
      if (id === coreId) return coreSource
      if (id === eventId) return 'export async function listen() { return () => {} }\n'
      if (id === webviewId) return 'export function getCurrentWebviewWindow() { return { onDragDropEvent: async () => () => {} } }\n'
      return null
    },
  }
}

export default defineConfig(({ command }) => {
  const plugins: PluginOption[] = [react(), stubElkjs(), stripLegacyKatexFonts()]
  if (command === 'serve' && process.env.SINGULARITY_DEV_BRIDGE === '1') {
    plugins.unshift(devBridgeTauriShim(process.env.SINGULARITY_BRIDGE_WS_URL ?? ''))
  }
  return {
    base: './',
    plugins,
    worker: {
      format: 'es',
    },
    build: {
      target: 'es2023',
    },
  }
})
