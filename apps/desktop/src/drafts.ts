import type { ImageUpload, JsonValue } from './protocol'
import type { RpcClient } from './rpcClient'

export interface DraftAnnotation {
  id: string
  messageId: string
  quote: string
  comment: string
  startOffset: number
  endOffset: number
  prefix: string
  suffix: string
}

export interface Draft {
  text: string
  images: File[]
  files: string[]
  annotations: DraftAnnotation[]
}
export const emptyDraft: Draft = { text: '', images: [], files: [], annotations: [] }
export const hasMessageAttachments = (message: {
  images?: readonly unknown[]
  files?: readonly unknown[]
  annotations?: readonly unknown[]
}) => (message.images?.length ?? 0) > 0 || (message.files?.length ?? 0) > 0 || (message.annotations?.length ?? 0) > 0
export const hasDraftContent = (draft: Pick<Draft, 'text' | 'images' | 'files' | 'annotations'>) =>
  draft.text.trim() !== '' || hasMessageAttachments(draft)

const hasDraft = (draft: Draft | undefined) => draft !== undefined && (
  draft.text !== ''
  || draft.images.length > 0
  || draft.files.length > 0
  || draft.annotations.length > 0
)

export type DraftSnapshot = Readonly<Record<string, Draft>>

type SavedDraft = Omit<Draft, 'images'> & { images: ImageUpload[] }

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function isImageUpload(value: unknown): value is ImageUpload {
  return isRecord(value) && typeof value.name === 'string' && typeof value.dataUrl === 'string'
}

function isDraftAnnotation(value: unknown): value is DraftAnnotation {
  return isRecord(value)
    && typeof value.id === 'string'
    && typeof value.messageId === 'string'
    && typeof value.quote === 'string'
    && typeof value.comment === 'string'
    && typeof value.startOffset === 'number'
    && typeof value.endOffset === 'number'
    && typeof value.prefix === 'string'
    && typeof value.suffix === 'string'
}

function parseSavedDraft(value: unknown): SavedDraft | null {
  if (!isRecord(value)) return null
  if (typeof value.text !== 'string' || !Array.isArray(value.images)
    || !Array.isArray(value.files) || !Array.isArray(value.annotations)) return null
  if (!value.images.every(isImageUpload)
    || !value.files.every((file): file is string => typeof file === 'string')
    || !value.annotations.every(isDraftAnnotation)) return null
  return {
    text: value.text,
    images: value.images,
    files: value.files,
    annotations: value.annotations,
  }
}

export class DraftStore {
  private snapshot: DraftSnapshot = {}
  private pendingSaves = new Map<string, ReturnType<typeof setTimeout>>()
  private writes = Promise.resolve()
  private readonly transport: RpcClient
  private readonly onChange: (drafts: DraftSnapshot) => void

  constructor(transport: RpcClient, onChange: (drafts: DraftSnapshot) => void) {
    this.transport = transport
    this.onChange = onChange
  }

  hydrate(saved: Record<string, JsonValue>): void {
    const drafts: Array<[string, Draft]> = []
    for (const [key, value] of Object.entries(saved)) {
      try {
        const draft = parseSavedDraft(value)
        if (draft === null) continue
        drafts.push([key, { ...draft, images: draft.images.map(restoreImage) }])
      } catch {}
    }
    this.publish(Object.fromEntries(drafts))
  }

  get(sessionId: string): Draft {
    return this.snapshot[sessionId] ?? emptyDraft
  }

  set(sessionId: string, draft: Draft): void {
    const drafts = { ...this.snapshot }
    if (hasDraft(draft)) drafts[sessionId] = draft
    else delete drafts[sessionId]
    this.publish(drafts)
    this.cancelPending(sessionId)
    this.pendingSaves.set(sessionId, setTimeout(() => { void this.flush(sessionId) }, 250))
  }

  async clearIfUnchanged(sessionId: string, submitted: Draft): Promise<void> {
    const current = this.snapshot[sessionId]
    if (current !== submitted) {
      if (!current || submitted.annotations.length === 0) return
      const submittedComments = new Map(submitted.annotations.map(item => [item.id, item.comment]))
      const remaining = current.annotations.filter(item => submittedComments.get(item.id) !== item.comment)
      if (remaining.length === current.annotations.length) return
      const next = { ...current, annotations: remaining }
      if (hasDraft(next)) {
        this.set(sessionId, next)
        await this.flush(sessionId)
        return
      }
    }
    await this.remove([sessionId])
  }

  remove(sessionIds: string[]): Promise<void> {
    const drafts = { ...this.snapshot }
    for (const id of sessionIds) {
      this.cancelPending(id)
      delete drafts[id]
    }
    this.publish(drafts)
    return this.enqueue(() => this.transport.rpc('app.removeDrafts', { sessionKeys: sessionIds }))
  }

  flush(sessionId: string): Promise<void> {
    if (!this.cancelPending(sessionId)) return this.writes
    const draft = this.snapshot[sessionId]
    if (!draft) return this.enqueue(() => this.transport.rpc('app.removeDrafts', { sessionKeys: [sessionId] }))
    return this.enqueue(async () => {
      const draftJson = {
        text: draft.text,
        images: await Promise.all(draft.images.map(imageUpload)),
        files: draft.files,
        annotations: draft.annotations.map(item => ({ ...item })),
      }
      await this.transport.rpc('app.saveDraft', { sessionKey: sessionId, draftJson })
    })
  }

  flushAll(): Promise<void> {
    for (const id of this.pendingSaves.keys()) void this.flush(id)
    return this.writes
  }

  private cancelPending(id: string): boolean {
    const timer = this.pendingSaves.get(id)
    if (timer === undefined) return false
    clearTimeout(timer)
    this.pendingSaves.delete(id)
    return true
  }

  private enqueue(operation: () => Promise<unknown>): Promise<void> {
    this.writes = this.writes.then(operation).then(() => {}, () => {})
    return this.writes
  }

  private publish(drafts: DraftSnapshot): void {
    this.snapshot = drafts
    this.onChange(drafts)
  }
}

export function restoreImage({ name, dataUrl }: ImageUpload): File {
  const match = /^data:([^;]+);base64,(.*)$/.exec(dataUrl)
  const mime = match?.[1]
  const payload = match?.[2]
  if (mime === undefined || payload === undefined) throw new Error('草稿图片格式无效。')
  const decoded = atob(payload)
  const bytes = new Uint8Array(decoded.length)
  for (let index = 0; index < decoded.length; index += 1) bytes[index] = decoded.charCodeAt(index)
  return new File([bytes], name, { type: mime })
}

const imageUploads = new WeakMap<File, Promise<ImageUpload>>()
export function imageUpload(file: File): Promise<ImageUpload> {
  const saved = imageUploads.get(file)
  if (saved) return saved
  const upload = new Promise<ImageUpload>((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => {
      if (typeof reader.result !== 'string') {
        imageUploads.delete(file)
        reject(new Error(`无法读取 ${file.name}：图片编码结果无效`))
        return
      }
      resolve({ name: file.name, dataUrl: reader.result })
    }
    reader.onerror = () => {
      imageUploads.delete(file)
      reject(new Error(`无法读取 ${file.name}：${reader.error?.message}`))
    }
    reader.readAsDataURL(file)
  })
  imageUploads.set(file, upload)
  return upload
}
