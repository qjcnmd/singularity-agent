import { Channel, invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { getCurrentWebviewWindow, type DragDropEvent } from '@tauri-apps/api/webviewWindow'
import type { ImageUpload, RpcMethod, RpcParams, RpcResponse, StreamEnvelope } from './protocol'
import type { PersistedView } from './viewPersistence'

export const desktopBridge = {
  connect(onFrame: (frame: StreamEnvelope) => void): Promise<StreamEnvelope> {
    const channel = new Channel<StreamEnvelope>(onFrame)
    return invoke<StreamEnvelope>('desktop_connect', { channel })
  },

  rpc<M extends RpcMethod>(method: M, params: RpcParams<M>): Promise<RpcResponse<M>> {
    return invoke<RpcResponse<M>>('desktop_rpc', { request: { method, params } })
  },

  setTheme(theme: PersistedView['theme']): Promise<void> {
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

  pickDirectory(): Promise<string | null> {
    return invoke<string | null>('desktop_pick_directory')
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

  onDragDrop(handler: (event: DragDropEvent) => void): Promise<() => void> {
    return getCurrentWebviewWindow().onDragDropEvent(({ payload }) => handler(payload))
  },
}
