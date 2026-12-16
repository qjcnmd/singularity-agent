import { desktopBridge } from './desktopBridge'
import { coalesceTextDelta, reduceUnread, initialSyncState, acceptSessionStart, acceptSessionRead, resetBaseline, reduceStream, pruneStaleSelection, type SyncState, type TextDeltaFrame } from './sync'
import { loadPersisted, persistedView, type PersistedView } from './viewPersistence'
import { errorMessage, RpcClient, type RpcClientHooks } from './rpcClient'
import type { RpcMethod, SessionReadResult, StreamEnvelope, UserQuestionAnswer, SessionStartParams } from './protocol'
import { DraftStore, type DraftSnapshot } from './drafts'
import { retainFileTabs, type FileTab } from './fileTabs'
import { workspaceKey } from './workspace'

export type { FileTab } from './fileTabs'

export const actionOrigin = {
  session: (id: string | null) => `session:${id}`,
  control: (sessionId: string | null, controlId: string) => `control:${sessionId}:${controlId}`,
  inline: (method: RpcMethod, id: string | null) => `inline:${method}:${id}`,
  renameSession: (sessionId: string) => `inline:session.rename:${sessionId}`,
  deleteSession: (sessionId: string) => `inline:session.delete:${sessionId}`,
  rewind: (sessionId: string) => `inline:session.rewind:${sessionId}`,
  removeWorkspace: (workspaceRoot: string) => `inline:workspace.remove:${workspaceRoot}`,
  saveProvider: (providerId: string) => `inline:model.saveProvider:${providerId}`,
  removeProvider: (providerId: string) => `inline:model.removeProvider:${providerId}`,
  webSearch: 'inline:model.saveWebSearch:web',
  directoryPicker: 'directory:picker',
  attachments: 'attachments',
} as const

export function hasInlineActionError(origin: string): boolean {
  return origin.startsWith('control:') || origin.startsWith('inline:')
}

export function pendingKey(method: RpcMethod, origin: string): string {
  return `${method}:${origin}`
}

export function hasPendingMethod(pendingActions: ReadonlySet<string>, methods: readonly RpcMethod[]): boolean {
  for (const key of pendingActions) {
    if (methods.some(method => key.startsWith(`${method}:`))) return true
  }
  return false
}


export interface ActionError {
  message: string
}

export type SessionLoadState =
  | { status: 'idle' }
  | { status: 'loading' }
  | { status: 'error'; error: ActionError }

export interface QuestionDraft { itemId: string; index: number; answers: UserQuestionAnswer[] }

export interface AppState extends PersistedView, SyncState {
  drafts: DraftSnapshot | null
  questionDrafts: Readonly<Record<string, QuestionDraft>>
  bootstrapLoad: SessionLoadState
  sessionLoad: SessionLoadState
  unreadSessions: ReadonlySet<string>
  pendingActions: ReadonlySet<string>
  actionErrors: Readonly<Record<string, ActionError>>
  actionErrorOrigin: string | null
  settingsOpen: boolean
  fileTabs: readonly FileTab[]
  activeFileTab: string | null
  filePanelHidden: boolean
}


export class SessionStore {
  protected state: AppState = {
    ...loadPersisted(),
    ...initialSyncState(),
    drafts: null,
    questionDrafts: {},
    bootstrapLoad: { status: 'loading' },
    sessionLoad: { status: 'idle' },
    unreadSessions: new Set(),
    pendingActions: new Set(),
    actionErrors: {},
    actionErrorOrigin: null,
    settingsOpen: false,
    fileTabs: [],
    activeFileTab: null,
    filePanelHidden: false,
  }
  private readonly listeners = new Set<() => void>()
  private readonly cacheInvalidators = new Set<(workspaceRoot?: string) => void>()
  private notification: number | null = null
  private viewSave: ReturnType<typeof setTimeout> | null = null
  private viewWrites = Promise.resolve()
  readonly transport: RpcClient
  protected readonly drafts: DraftStore
  private queuedFrames: StreamEnvelope[] = []
  private pendingDelta: TextDeltaFrame | null = null

  private resyncing: Promise<void> | null = null
  private connectFailed = false
  private bufferingSessionFrames = 0
  private focusSeq = 0
  protected selectionRequest = 0
  private latestRead: symbol | null = null

  constructor(transportHooks?: RpcClientHooks) {
    this.transport = new RpcClient(frame => this.onFrame(frame), transportHooks)
    this.drafts = new DraftStore(this.transport, drafts => this.patch({ drafts }))
  }

  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
  }

  onCacheInvalidate(listener: (workspaceRoot?: string) => void): () => void {
    this.cacheInvalidators.add(listener)
    return () => this.cacheInvalidators.delete(listener)
  }

  protected invalidateWorkspaceCaches(workspaceRoot?: string): void {
    for (const listener of this.cacheInvalidators) listener(workspaceRoot)
  }

  readonly getSnapshot = (): AppState => this.state

  start(): void {
    const flushListener = desktopBridge.onFlushPersistence(id => {
      void this.flushPersistence().then(() => desktopBridge.flushed(id)).catch(() => {})
    }).catch(error => {
      console.error('无法监听工作台持久化请求', error)
      return undefined
    })
    window.addEventListener('pagehide', () => {
      void flushListener.then(unlisten => unlisten?.())
      void this.flushPersistence()
    })
    void this.resync({ reconnect: true })
  }

  async flushPersistence(): Promise<void> {
    this.flushView()
    await Promise.all([this.drafts.flushAll(), this.viewWrites])
  }

  protected isPending(method: RpcMethod, origin: string): boolean {
    return this.state.pendingActions.has(pendingKey(method, origin))
  }

  async retrySession(): Promise<void> {
    const sessionId = this.state.selectedSessionId
    if (sessionId !== null) await this.readSession(sessionId)
  }

  async selectSession(sessionId: string): Promise<void> {
    this.commitPendingDelta()
    const workspaceRoot = Object.entries(this.state.bootstrap?.sessionsByWorkspace ?? {})
      .find(([, sessions]) => sessions.some(session => session.threadId === sessionId))?.[0]
    if (workspaceRoot === undefined) return
    this.selectionRequest += 1
    if (sessionId === this.state.selectedSessionId) {
      if (this.state.session === null) {
        await this.readSession(sessionId)
      }
      return
    }
    const workspaceChanged = workspaceRoot !== this.state.selectedWorkspaceRoot
    this.patch({
      selectedWorkspaceRoot: workspaceRoot,
      selectedSessionId: sessionId,
      session: null,
      sessionLoad: { status: 'loading' },
      ...(workspaceChanged ? { filePanelHidden: true } : {}),
    })
    this.saveSelection()
    await this.readSession(sessionId)
  }

  newTask(workspaceRoot = this.state.selectedWorkspaceRoot): void {
    this.commitPendingDelta()
    if (workspaceRoot === null) return
    this.selectionRequest += 1
    this.latestRead = null
    const collapsed = this.state.sidebarView.collapsed
    const workspaceChanged = workspaceRoot !== this.state.selectedWorkspaceRoot
    this.patch({
      selectedWorkspaceRoot: workspaceRoot,
      selectedSessionId: null,
      session: null,
      sessionLoad: { status: 'idle' },
      ...(workspaceChanged ? { filePanelHidden: true } : {}),
      ...(collapsed.includes(workspaceRoot)
        ? { sidebarView: { ...this.state.sidebarView, collapsed: collapsed.filter(id => id !== workspaceRoot) } }
        : {}),
    })
    this.saveSelection()
    this.clearFocus()
    if (this.resyncing === null && this.bufferingSessionFrames === 0) this.flushFrames()
  }

  private clearFocus(): void {
    if (this.state.bootstrap === null) return
    const focusSeq = ++this.focusSeq
    void this.transport.rpc('session.focus', { sessionId: null, focusSeq }).catch(() => {})
  }

  draftKey(): string | null {
    return this.state.selectedSessionId ?? (this.state.selectedWorkspaceRoot === null ? null : 'new-task')
  }

  protected async startSession(params: SessionStartParams, selection: number): Promise<void> {
    const started = await this.transport.rpc('session.start', params)
    this.applySync(acceptSessionStart(this.state, started))
    if (selection === this.selectionRequest) void this.selectSession(started.summary.threadId)
  }

  private async readSession(sessionId: string): Promise<void> {
    const request = Symbol()
    this.latestRead = request
    const focusSeq = ++this.focusSeq
    this.patch({ sessionLoad: { status: 'loading' } })
    try {
      const session = await this.transport.rpc('session.read', { sessionId, focusSeq })
      if (!this.readIsCurrent(request, sessionId)) return
      this.discardPendingDelta(sessionId)
      const accepted = acceptSessionRead(this.state, session)
      this.applySync(accepted)
      this.patch({ sessionLoad: { status: 'idle' } })
    } catch (error) {
      if (!this.readIsCurrent(request, sessionId)) return
      this.patch({
        session: null,
        sessionLoad: { status: 'error', error: this.toActionError(error) },
      })
    } finally {
      if (request === this.latestRead) {
        this.latestRead = null
        if (this.resyncing === null && this.bufferingSessionFrames === 0) this.flushFrames()
      }
    }
  }

  protected async withSessionBuffer<T>(sessionId: string, operation: () => Promise<T>): Promise<T> {
    const buffered = this.state.selectedSessionId === sessionId
    if (buffered) {
      this.discardPendingDelta(sessionId)
      this.bufferingSessionFrames += 1
    }
    try {
      return await operation()
    } finally {
      if (buffered) {
        this.bufferingSessionFrames -= 1
        if (this.bufferingSessionFrames === 0 && this.resyncing === null && this.latestRead === null) {
          this.flushFrames()
        }
      }
    }
  }

  private readIsCurrent(request: symbol, sessionId: string): boolean {
    return request === this.latestRead && this.state.selectedSessionId === sessionId
  }

  private onFrame(frame: StreamEnvelope): void {
    if (this.state.bootstrapLoad.status === 'error') return
    if (this.resyncing !== null || this.latestRead != null || this.bufferingSessionFrames > 0
      || (frame.type !== 'ready' && this.state.bootstrap === null)) {
      this.queuedFrames.push(frame)
      return
    }
    this.applyFrame(frame)
  }

  private discardPendingDelta(sessionId?: string): void {
    if (this.pendingDelta !== null && (sessionId === undefined || this.pendingDelta.sessionId === sessionId)) {
      this.pendingDelta = null
    }
  }

  private commitPendingDelta(): void {
    const delta = this.pendingDelta
    if (delta === null) return
    this.pendingDelta = null
    this.applySync(reduceStream(this.state, delta), true)
  }

  private applyFrame(frame: StreamEnvelope): void {
    if (frame.type === 'turn_event' && frame.payload.method === 'item/textDelta') {
      const step = coalesceTextDelta(this.state, this.pendingDelta, { ...frame, payload: frame.payload })
      if (step.action === 'drop') return
      if (step.action === 'merge') {
        this.pendingDelta = step.next
        return
      }
      if (step.action === 'replace') {
        this.commitPendingDelta()
        this.pendingDelta = step.next
        this.notification ??= requestAnimationFrame(this.onAnimationFrame)
        return
      }
    }
    this.commitPendingDelta()
    if (frame.type === 'ready') {
      if (this.state.bootstrap === null || frame.revision > this.state.revision) {
        void this.resync()
      }
      return
    }
    if (frame.type === 'app_read_failed' && frame.revision > this.state.revision) {
      this.patch({ bootstrapLoad: { status: 'error', error: frame.error } })
    }
    const state = reduceStream(this.state, frame)
    this.applySync(state, (frame.type === 'background_task_updated' && frame.payload.task.state.status === 'running')
      || (frame.type === 'turn_event' && (
        frame.payload.method === 'item/textDelta'
        || frame.payload.method === 'tool/output')))
    if ((frame.type === 'session_changed' || frame.type === 'session_settled')
      && this.state.session?.summary.threadId !== frame.sessionId
      && state.liveSessions[frame.sessionId]?.revision === frame.revision) {
      this.retainQuestionDraft(frame.sessionId, frame.payload.pendingQuestion?.itemId)
    }
  }

  resync(options?: { reconnect?: boolean }): Promise<void> {
    if (this.resyncing !== null) return this.resyncing
    const shouldReconnect = options?.reconnect === true || this.connectFailed
    this.queuedFrames = []
    this.discardPendingDelta()
    this.patch({ bootstrapLoad: { status: 'loading' } })
    this.resyncing = (async () => {
      try {
        if (shouldReconnect) {
          try {
            await this.transport.start()
            this.connectFailed = false
          } catch (error) {
            this.connectFailed = true
            this.patch({
              bootstrapLoad: {
                status: 'error',
                error: { message: errorMessage(error, '无法连接到工作台后端。') },
              },
            })
            return
          }
        }
        const bootstrap = await this.transport.rpc('app.bootstrap', {})
        const { drafts, uiPrefs, ...baseline } = bootstrap
        if (this.state.drafts === null) {
          this.patch(loadPersisted(uiPrefs))
          this.drafts.hydrate(drafts ?? {})
        }
        this.applySync(resetBaseline(baseline))
        this.invalidateWorkspaceCaches()
        const { selectedSessionId } = this.state
        if (selectedSessionId !== null) {
          await this.readSession(selectedSessionId)
          this.patch({ bootstrapLoad: { status: 'idle' } })
        } else {
          this.patch({
            session: null,
            sessionLoad: { status: 'idle' },
            bootstrapLoad: { status: 'idle' },
          })
          this.clearFocus()
        }
      } catch (error) {
        this.patch({ bootstrapLoad: { status: 'error', error: this.toActionError(error) } })
      } finally {
        this.resyncing = null
        if (this.bufferingSessionFrames === 0 && this.latestRead === null) this.flushFrames()
      }
    })()
    return this.resyncing
  }

  private flushFrames(): void {
    const queued = this.queuedFrames
    this.queuedFrames = []
    for (const frame of queued) this.onFrame(frame)
  }

  protected async action(
    method: RpcMethod,
    origin: string,
    operation: () => Promise<unknown>,
  ): Promise<boolean> {
    const key = pendingKey(method, origin)
    if (this.state.pendingActions.has(key)) return false
    const pendingActions = new Set(this.state.pendingActions)
    pendingActions.add(key)
    const actionErrors = { ...this.state.actionErrors }
    delete actionErrors[origin]
    this.patch({ pendingActions, actionErrors, actionErrorOrigin: null })
    try {
      await operation()
      return true
    } catch (error) {
      this.reportError(error, origin)
      return false
    } finally {
      const next = new Set(this.state.pendingActions)
      next.delete(key)
      this.patch({ pendingActions: next })
    }
  }

  reportError(error: unknown, origin: string): void {
    this.patch({
      actionErrors: { ...this.state.actionErrors, [origin]: this.toActionError(error) },
      actionErrorOrigin: origin,
    })
  }

  private toActionError(error: unknown): ActionError {
    return { message: errorMessage(error, '发生了未知错误。') }
  }

  protected applyRewoundSession(result: SessionReadResult): void {
    const id = result.history.summary.threadId
    this.discardPendingDelta(id)
    if (this.state.selectedSessionId === id) {
      const accepted = acceptSessionRead(this.state, result)
      if (accepted !== this.state) {
        this.applySync(accepted)
        if (accepted.session !== null) {
          const validIds = new Set<string>()
          for (const turn of accepted.session.facts) {
            for (const item of turn.items) {
              if (item.type === 'message') validIds.add(item.id)
            }
          }
          const draft = this.drafts.get(id)
          if (draft.annotations.length > 0) {
            const retained = draft.annotations.filter(item => validIds.has(item.messageId))
            if (retained.length !== draft.annotations.length) {
              this.drafts.set(id, { ...draft, annotations: retained })
            }
          }
        }
      } else {
        void this.readSession(id)
      }
    }
  }

  protected applySync(state: SyncState, progress = false): void {
    if (state === this.state) return
    const { revision, bootstrap, session, liveSessions, modelCatalogRevision, summaryRevisions } = state
    const patch: Partial<AppState> = { revision, bootstrap, session, liveSessions, modelCatalogRevision, summaryRevisions }
    let selectionDropped = false
    if (bootstrap !== null && bootstrap !== this.state.bootstrap) {
      const pruned = pruneStaleSelection(bootstrap, { ...this.state, session, liveSessions })
      patch.liveSessions = pruned.liveSessions
      patch.session = pruned.session
      selectionDropped = pruned.selectionDropped
      if (selectionDropped) {
        this.latestRead = null
        this.selectionRequest += 1
        patch.selectedWorkspaceRoot = pruned.selectedWorkspaceRoot
        patch.selectedSessionId = pruned.selectedSessionId
        patch.sessionLoad = { status: 'idle' }
        if (pruned.selectedWorkspaceRoot !== this.state.selectedWorkspaceRoot) {
          patch.filePanelHidden = true
        }
      }
      const existingWorkspaces = new Set(bootstrap.workspaces.map(item => workspaceKey(item.root)))
      const retainedTabs = retainFileTabs(this.state, existingWorkspaces)
      if (retainedTabs) Object.assign(patch, retainedTabs)
    }
    this.patch(patch, progress)
    if (selectionDropped) {
      this.saveSelection()
      this.clearFocus()
      if (this.resyncing === null && this.bufferingSessionFrames === 0) this.flushFrames()
    }
  }

  protected patch(patch: Partial<AppState>, progress = false): void {
    if (patch.session) patch = { ...patch, questionDrafts: retainedQuestionDrafts(
      this.state.questionDrafts, patch.session.summary.threadId, patch.session.runtime.pendingQuestion?.itemId,
    ) }
    if (patch.liveSessions !== undefined || patch.selectedSessionId !== undefined) {
      patch = { ...patch, unreadSessions: reduceUnread(
        this.state.unreadSessions,
        this.state.liveSessions,
        patch.liveSessions ?? this.state.liveSessions,
        patch.selectedSessionId === undefined ? this.state.selectedSessionId : patch.selectedSessionId,
      ) }
    }
    this.state = { ...this.state, ...patch }
    if (progress) this.notification ??= requestAnimationFrame(this.onAnimationFrame)
    else this.notify()
  }

  private readonly onAnimationFrame = (): void => {
    this.notification = null
    this.commitPendingDelta()
    if (this.notification !== null) {
      cancelAnimationFrame(this.notification)
      this.notification = null
    }
    this.notifyListeners()
  }

  private notify(): void {
    if (this.pendingDelta === null && this.notification !== null) {
      cancelAnimationFrame(this.notification)
      this.notification = null
    }
    this.notifyListeners()
  }

  private notifyListeners(): void {
    for (const listener of this.listeners) listener()
  }

  protected retainQuestionDraft(sessionId: string, itemId?: string): void {
    const questionDrafts = retainedQuestionDrafts(this.state.questionDrafts, sessionId, itemId)
    if (questionDrafts !== this.state.questionDrafts) this.patch({ questionDrafts })
  }

  protected saveView(patch: Partial<PersistedView>, continuous = false): void {
    this.patch(patch)
    if (continuous) this.viewSave ??= setTimeout(this.flushView, 100)
    else this.saveSelection()
  }

  private readonly flushView = (): void => {
    if (this.viewSave !== null) this.saveSelection()
  }

  private saveSelection(): void {
    if (this.viewSave !== null) clearTimeout(this.viewSave)
    this.viewSave = null
    if (this.state.drafts === null) return
    const prefsJson = persistedView(this.state)
    this.viewWrites = this.viewWrites
      .then(() => this.transport.rpc('app.savePrefs', { prefsJson }))
      .then(() => {}, () => {})
  }
}

function retainedQuestionDrafts(drafts: AppState['questionDrafts'], sessionId: string, itemId?: string): AppState['questionDrafts'] {
  if (drafts[sessionId] === undefined || drafts[sessionId].itemId === itemId) return drafts
  const retained = { ...drafts }
  delete retained[sessionId]
  return retained
}
