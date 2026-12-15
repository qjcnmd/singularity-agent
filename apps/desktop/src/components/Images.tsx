import { invoke } from '@tauri-apps/api/core'
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow'
import { useEffect, useEffectEvent, useId, useRef, useState, type ClipboardEvent, type Ref } from 'react'
import { FileText, X } from 'lucide-react'
import type { ImageAttachment, ImageUpload } from '../protocol'
import { actionOrigin, appStore } from '../appStore'
import { restoreImage } from '../drafts'
import { errorMessage } from '../rpcClient'
import { pathBaseName } from '../workspace'
import { Dialog } from './Dialog'

export function useAttachmentInput(
  addImages: (key: string, images: File[]) => void,
  addFiles: (key: string, paths: string[]) => void,
  disabled = false,
) {
  const card = useRef<HTMLDivElement>(null)
  const report = (error: unknown) => appStore.reportError(new Error(errorMessage(error)), actionOrigin.attachments)
  const receivePaths = async (
    paths: string[],
    startedKey = appStore.draftKey(),
    startedWorkspace = appStore.getSnapshot().selectedWorkspaceRoot,
  ) => {
    if (startedKey === null) return
    const results = await Promise.allSettled(paths.map(async path => {
      const image = await invoke<ImageUpload | null>('desktop_read_attachment', { path })
      return image === null ? path : restoreImage(image)
    }))
    if (appStore.draftKey() !== startedKey || appStore.getSnapshot().selectedWorkspaceRoot !== startedWorkspace) return
    const images: File[] = []
    const files: string[] = []
    for (const result of results) {
      if (result.status === 'rejected') report(result.reason)
      else if (typeof result.value === 'string') files.push(result.value)
      else images.push(result.value)
    }
    if (images.length) addImages(startedKey, images)
    if (files.length) addFiles(startedKey, files)
  }
  const receiveDrop = useEffectEvent((paths: string[]) => { if (!disabled) void receivePaths(paths) })
  useEffect(() => {
    let active = true
    let cleaned = false
    const registration = getCurrentWebviewWindow().onDragDropEvent(({ payload }) => {
      if (!active || payload.type !== 'drop') return
      const { x, y } = payload.position
      const scale = window.devicePixelRatio
      if (card.current?.contains(document.elementFromPoint(x / scale, y / scale))) receiveDrop(payload.paths)
    }).catch(error => {
      console.error('无法监听工作台文件拖放', error)
      return undefined
    })
    const cleanup = () => {
      if (cleaned) return
      cleaned = true
      active = false
      void registration.then(unlisten => unlisten?.())
    }
    window.addEventListener('pagehide', cleanup)
    return () => {
      window.removeEventListener('pagehide', cleanup)
      cleanup()
    }
  }, [])
  const onPaste = (event: ClipboardEvent) => {
    const key = appStore.draftKey()
    if (disabled || key === null) return
    const images = [...event.clipboardData.files].filter(file => file.type.startsWith('image/'))
    if (!images.length) return
    event.preventDefault()
    addImages(key, images)
  }
  return {
    card,
    onPaste,
    open: () => {
      const startedKey = appStore.draftKey()
      const startedWorkspace = appStore.getSnapshot().selectedWorkspaceRoot
      if (startedKey === null) return
      void invoke<string[]>('desktop_pick_files')
        .then(paths => receivePaths(paths, startedKey, startedWorkspace))
        .catch(report)
    },
    disabled,
  }
}

const fileKeys = new WeakMap<File, string>()
let nextFileKey = 0
function fileKey(file: File): string {
  let key = fileKeys.get(file)
  if (!key) {
    key = `file-${++nextFileKey}`
    fileKeys.set(file, key)
  }
  return key
}

export function DraftImages({ images, remove }: { images: File[]; remove: (index: number) => void }) {
  return <div className="image-list">{images.map((image, index) => <ImageTile key={fileKey(image)} name={image.name} file={image} remove={() => remove(index)} />)}</div>
}

export function FileChips({ files, remove }: { files: string[]; remove?: (index: number) => void }) {
  return <div className="file-list">{files.map((path, index) => <span key={path} className="file-chip" title={path}>
    <FileText size={14} strokeWidth={1.7} aria-hidden="true" /><span className="file-chip-name">{pathBaseName(path)}</span>
    {remove && <button type="button" className="file-chip-remove" aria-label={`移除附件 ${path}`} onClick={() => remove(index)}><X size={12} /></button>}
  </span>)}</div>
}

export function AttachedImages({ sessionId, images }: { sessionId: string; images: ImageAttachment[] }) {
  return <div className="image-list">{images.map(image => <SavedImage key={JSON.stringify([sessionId, image.id])} sessionId={sessionId} image={image} />)}</div>
}

function SavedImage({ sessionId, image }: { sessionId: string; image: ImageAttachment }) {
  const tile = useRef<HTMLElement>(null)
  const [url, setUrl] = useState<string>()
  const [error, setError] = useState<string | null>(null)
  const [attempt, setAttempt] = useState(0)
  useEffect(() => {
    let active = true
    const read = () => {
      setError(null)
      void appStore.transport.rpc('session.imageRead', { sessionId, imageId: image.id }).then(
        url => { if (active) setUrl(url) },
        error => { if (active) setError(errorMessage(error)) },
      )
    }
    const element = tile.current
    let observer: IntersectionObserver | undefined
    if (attempt > 0 || !element) read()
    else {
      observer = new IntersectionObserver((entries, observer) => {
        if (!active || !entries.some(entry => entry.isIntersecting)) return
        observer.disconnect()
        read()
      }, { root: element.closest('.conversation-scroll'), rootMargin: '300px 0px' })
      observer.observe(element)
    }
    return () => { active = false; observer?.disconnect() }
  }, [sessionId, image.id, attempt])
  return <ImageTile tileRef={tile} name={image.name} url={url} error={error} retry={() => setAttempt(value => value + 1)} />
}

function ImageTile({ name, url: savedUrl, file, remove, error, retry, tileRef }: { name: string; url?: string; file?: File; remove?: () => void; error?: string | null; retry?: () => void; tileRef?: Ref<HTMLElement> }) {
  const [localUrl, setLocalUrl] = useState<string>()
  useEffect(() => {
    if (!file) return
    const url = URL.createObjectURL(file)
    setLocalUrl(url)
    return () => URL.revokeObjectURL(url)
  }, [file])
  const url = file ? localUrl : savedUrl
  const [open, setOpen] = useState(false)
  const [broken, setBroken] = useState(false)
  const titleId = useId()
  useEffect(() => setBroken(false), [url])
  return <figure className="image-tile" ref={tileRef}>
    <button type="button" className="image-preview" aria-label={`查看图片 ${name}`} aria-busy={!url && !error} disabled={!url || broken} onClick={() => setOpen(true)}>
      {url && !broken ? <img src={url} alt={name} onError={() => setBroken(true)} /> : <span>{error || broken ? '图片无法显示' : ''}</span>}
    </button>
    {error && <button type="button" className="image-retry" onClick={retry}>重试读取</button>}
    {remove && <button type="button" className="image-remove" aria-label={`移除图片 ${name}`} onClick={remove}><X size={14} /></button>}
    <Dialog open={open} onClose={() => setOpen(false)} labelledBy={titleId} className="image-dialog">
      <header><h2 id={titleId}>{name}</h2><button type="button" className="quiet-button" aria-label="关闭图片" onClick={() => setOpen(false)}><X size={20} /></button></header>
      <img src={url} alt={name} />
    </Dialog>
  </figure>
}
