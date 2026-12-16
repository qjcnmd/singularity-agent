import { Channel, invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { ImageUpload, RpcMethod, RpcParams, RpcResponse, StreamEnvelope } from './protocol'

export type DesktopTheme = 'light' | 'dark'

export const DESKTOP_COMMANDS = [
  'desktop_connect',
  'desktop_rpc',
  'desktop_set_theme',
  'desktop_flushed',
  'desktop_reload',
  'desktop_show',
  'desktop_quit',
  'desktop_open_path',
  'desktop_reveal_path',
  'desktop_pick_files',
  'desktop_read_attachment',
] as const

export const desktopBridge = {
  connect(onFrame: (frame: StreamEnvelope) => void): Promise<StreamEnvelope> {
    const channel = new Channel<StreamEnvelope>(onFrame)
    return invoke<StreamEnvelope>('desktop_connect', { channel })
  },

  rpc<M extends RpcMethod>(method: M, params: RpcParams<M>): Promise<RpcResponse<M>> {
    return invoke<RpcResponse<M>>('desktop_rpc', { request: { method, params } })
  },

  setTheme(theme: DesktopTheme): Promise<void> {
    return invoke<void>('desktop_set_theme', { theme })
  },

  flushed(id: number): Promise<void> {
    return invoke<void>('desktop_flushed', { id })
  },

  reload(): Promise<void> {
    return invoke<void>('desktop_reload')
  },

  show(): Promise<void> {
    return invoke<void>('desktop_show')
  },

  quit(): Promise<void> {
    return invoke<void>('desktop_quit')
  },

  openPath(cwd: string, path: string): Promise<void> {
    return invoke<void>('desktop_open_path', { cwd, path })
  },

  revealPath(cwd: string, path: string): Promise<void> {
    return invoke<void>('desktop_reveal_path', { cwd, path })
  },

  pickFiles(): Promise<string[]> {
    return invoke<string[]>('desktop_pick_files')
  },

  readAttachment(path: string): Promise<ImageUpload | null> {
    return invoke<ImageUpload | null>('desktop_read_attachment', { path })
  },

  onFlushPersistence(handler: (id: number) => void): Promise<() => void> {
    return listen<number>('desktop-flush-persistence', ({ payload }) => handler(payload))
  },
}
