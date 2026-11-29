import { memo, useEffect, useId, useLayoutEffect, useRef, useState } from 'react'
import { actionOrigin, appStore, pendingKey, useAppStore, type AppState } from '../appStore'
import { CONTEXT_GROUP_ORDER, workspaceName } from '../copy'
import { focusableElements, navigateList, usePopoverFocus } from '../interactions'
import type { ContextGroup, ContextModule } from '../protocol'
import { errorMessage } from '../rpcClient'
import { workspaceKey } from '../workspace'
import { Check, Folder, Plus } from 'lucide-react'
import { ExpandChevron } from './ExpandChevron'

type ModuleQuery =
  | { status: 'idle' }
  | { status: 'loading' }
  | { status: 'ready'; modules: ContextModule[] }
  | { status: 'error'; message: string }

function useContextModules(workspaceRoot: string | null, ready: boolean, settingsOpen: boolean, webSearchKey: string) {
  const [query, setQuery] = useState<ModuleQuery>({ status: 'idle' })
  const [reload, setReload] = useState(0)
  useLayoutEffect(() => {
    if (workspaceRoot === null || !ready) {
      setQuery({ status: 'idle' })
      return
    }
    if (settingsOpen) return
    setQuery({ status: 'loading' })
    let active = true
    void appStore.transport.rpc('context.preview', { workspaceRoot }).then(
      modules => { if (active) setQuery({ status: 'ready', modules }) },
      error => { if (active) setQuery({ status: 'error', message: errorMessage(error) }) },
    )
    return () => { active = false }
  }, [workspaceRoot, ready, settingsOpen, webSearchKey, reload])
  return { query, retry: () => setReload(value => value + 1) }
}

function useGlidingHover(open: boolean) {
  const listRef = useRef<HTMLDivElement>(null)
  const wasVisible = useRef(false)
  const [box, setBox] = useState({ top: 0, height: 0, visible: false, animate: false })

  useEffect(() => {
    if (!open) {
      wasVisible.current = false
      setBox(current => current.visible ? { ...current, visible: false, animate: false } : current)
    }
  }, [open])

  const onItemEnter = (target: HTMLElement) => {
    const inner = listRef.current
    if (!inner || target.getAttribute('aria-disabled') === 'true') {
      wasVisible.current = false
      setBox(current => current.visible ? { ...current, visible: false } : current)
      return
    }
    let top = 0
    for (let el: HTMLElement | null = target; el && el !== inner; el = el.offsetParent as HTMLElement | null) {
      top += el.offsetTop
    }
    const height = target.offsetHeight
    const animate = wasVisible.current
    wasVisible.current = true
    setBox(current => current.top === top && current.height === height && current.visible && current.animate === animate
      ? current
      : { top, height, visible: true, animate })
  }

  const onListLeave = () => {
    wasVisible.current = false
    setBox(current => current.visible ? { ...current, visible: false } : current)
  }

  const hoverStyle = {
    transform: `translateY(${box.top}px)`,
    height: box.height,
    opacity: box.visible ? 1 : 0,
    transition: box.animate ? undefined : 'opacity 130ms ease',
  }

  return { listRef, hoverStyle, onItemEnter, onListLeave }
}

const groupTitles: Record<ContextGroup, string> = { instructions: '指令', tools: '工具', skills: '技能', mcp: 'MCP' }

const capsulesFields = ['disabledModules', 'bootstrap', 'selectedWorkspaceRoot', 'pendingActions', 'settingsOpen'] as const
const groupFocusOrder = ['button:not([aria-disabled="true"])', 'button'] as const
const projectFocusOrder = ['button[aria-pressed="true"]', 'button'] as const

function positionPopover(trigger: HTMLElement | null, node: HTMLElement) {
  const rect = trigger?.getBoundingClientRect()
  if (!rect) return
  node.style.bottom = `${Math.round(window.innerHeight - rect.top + 8)}px`
  const width = node.offsetWidth
  if (width > 0) {
    const centered = rect.left + rect.width / 2 - width / 2
    const left = Math.max(8, Math.min(centered, window.innerWidth - width - 8))
    node.style.left = `${Math.round(left)}px`
  }
}

function IosCheck({ on, locked = false }: { on: boolean; locked?: boolean }) {
  return (
    <span className={`ctx-check${on ? ' is-on' : ''}${locked ? ' is-locked' : ''}`} aria-hidden="true">
      <span className="ctx-check-fill" />
      <svg className="ctx-check-svg" viewBox="0 0 12 12">
        <path d="M2.6 6.2L5 8.5L9.5 3.6" />
      </svg>
    </span>
  )
}

export const ContextCapsules = memo(function ContextCapsules() {
  const state = useAppStore(capsulesFields)
  const webSearch = state.bootstrap?.modelCatalog.webSearch
  const webSearchKey = webSearch ? `${webSearch.credentialConfigured}:${webSearch.baseUrl}` : ''
  const { query, retry } = useContextModules(state.selectedWorkspaceRoot, state.bootstrap !== null, state.settingsOpen, webSearchKey)
  const disabled = new Set(state.disabledModules)
  const groups = query.status === 'ready'
    ? CONTEXT_GROUP_ORDER.map(group => ({
      group,
      title: groupTitles[group],
      members: query.modules.filter(module => module.group === group),
    })).filter(entry => entry.members.length > 0)
    : []

  return (
    <div className="context-capsules">
      <div className="context-bar">
        <div className="context-bar-controls">
          <ProjectMenu state={state} />
          {query.status === 'loading' && <span className="capsule-status" role="status">正在读取上下文…</span>}
          {query.status === 'error' && (
            <span className="capsule-status form-error" role="alert">
              {query.message}
              <button type="button" className="quiet-button" onClick={retry}>重试</button>
            </span>
          )}
          {groups.length > 0 && <span className="context-bar-sep" aria-hidden="true" />}
          {groups.map(({ group, title, members }) => {
            if (group === 'skills' && members.length === 1 && !members[0].locked) {
              const skillModule = members[0]
              const on = !disabled.has(skillModule.id)
              return (
                <button
                  key={group}
                  type="button"
                  role="switch"
                  aria-checked={on}
                  title={skillModule.detail}
                  className={`ctx-pill${on ? '' : ' is-off'}`}
                  onClick={() => appStore.setModuleEnabled(skillModule.id, !on)}
                >
                  <IosCheck on={on} />
                  <span>{title}</span>
                </button>
              )
            }
            return <ContextGroupMenu key={group} title={title} modules={members} disabled={disabled} />
          })}
        </div>
      </div>
    </div>
  )
})

function ContextGroupMenu({ title, modules, disabled }: {
  title: string
  modules: ContextModule[]
  disabled: ReadonlySet<string>
}) {
  const [open, setOpen] = useState(false)
  const popupId = useId()
  const trigger = useRef<HTMLButtonElement>(null)
  const popup = useRef<HTMLDivElement>(null)
  const hover = useGlidingHover(open)
  const enabledCount = modules.filter(module => module.locked || !disabled.has(module.id)).length
  const countWidth = `${String(modules.length).length * 2 + 1}ch`

  usePopoverFocus(open, popup, groupFocusOrder)
  useLayoutEffect(() => {
    if (!open || !popup.current) return
    const update = () => { if (popup.current) positionPopover(trigger.current, popup.current) }
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [open, modules])

  return (
    <div
      className="ctx-anchor"
      onKeyDown={event => {
        if (!open) return
        const list = event.currentTarget.querySelector<HTMLElement>('.ctx-list')
        if (list && navigateList(event.key, focusableElements(list).filter(node => node.tagName === 'BUTTON'))) {
          event.preventDefault()
        }
      }}
    >
      <button
        ref={trigger}
        popoverTarget={popupId}
        type="button"
        className="ctx-pill"
        aria-controls={popupId}
        aria-haspopup="dialog"
        aria-expanded={open}
      >
        <span>{title}</span>
        <span
          className={`ctx-count${enabledCount < modules.length ? ' is-custom' : ''}`}
          style={{ minWidth: countWidth }}
        >
          {enabledCount}/{modules.length}
        </span>
        <ExpandChevron expanded={open} size={10} />
      </button>

      <div
        ref={popup}
        id={popupId}
        popover="auto"
        className="ctx-popover"
        inert={!open}
        aria-hidden={!open}
        onBeforeToggle={event => { if (event.newState === 'open') positionPopover(trigger.current, event.currentTarget) }}
        onToggle={event => {
          const isOpen = event.newState === 'open'
          if (isOpen) positionPopover(trigger.current, event.currentTarget)
          setOpen(isOpen)
        }}
      >
        <div className="ctx-popover-panel" role="dialog" aria-label={title}>
          <div className="ctx-list" onPointerLeave={hover.onListLeave}>
            <div ref={hover.listRef} className="ctx-listInner">
              <span className="ctx-hoverPill" aria-hidden="true" style={hover.hoverStyle} />
              {modules.map(module => {
                const on = module.locked || !disabled.has(module.id)
                return (
                  <button
                    key={module.id}
                    type="button"
                    role="switch"
                    aria-checked={on}
                    aria-disabled={module.locked}
                    title={module.locked ? `${module.detail}（基础能力，不能关闭）` : module.detail}
                    className={`ctx-item${module.locked ? ' is-locked' : on ? '' : ' is-off'}`}
                    onPointerEnter={event => hover.onItemEnter(event.currentTarget)}
                    onFocus={event => hover.onItemEnter(event.currentTarget)}
                    onClick={() => { if (!module.locked) appStore.setModuleEnabled(module.id, !on) }}
                  >
                    <span className="ctx-item-main">
                      <IosCheck on={on} locked={module.locked} />
                      <span className="ctx-item-name">{module.label}</span>
                    </span>
                  </button>
                )
              })}
            </div>
          </div>
        </div>
      </div>
    </div>
  )
}

type ProjectState = Pick<AppState, 'bootstrap' | 'selectedWorkspaceRoot' | 'pendingActions'>

function ProjectMenu({ state }: { state: ProjectState }) {
  const [open, setOpen] = useState(false)
  const popupId = useId()
  const trigger = useRef<HTMLButtonElement>(null)
  const popup = useRef<HTMLDivElement>(null)
  const hover = useGlidingHover(open)
  const workspaces = state.bootstrap?.workspaces ?? []
  const selected = workspaces.find(workspace => workspaceKey(workspace.root) === state.selectedWorkspaceRoot)

  usePopoverFocus(open, popup, projectFocusOrder)
  useLayoutEffect(() => {
    if (!open || !popup.current) return
    const update = () => { if (popup.current) positionPopover(trigger.current, popup.current) }
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [open, workspaces.length])

  const pick = (id: string) => {
    popup.current?.hidePopover()
    if (id === 'add') appStore.openDirectoryPicker()
    else if (id !== state.selectedWorkspaceRoot) appStore.newTask(id)
  }

  return (
    <div
      className="ctx-anchor"
      onKeyDown={event => {
        if (!open) return
        const list = event.currentTarget.querySelector<HTMLElement>('.ctx-list')
        if (list && navigateList(event.key, focusableElements(list).filter(node => node.tagName === 'BUTTON'))) {
          event.preventDefault()
        }
      }}
    >
      <button
        ref={trigger}
        popoverTarget={popupId}
        type="button"
        className="ctx-pill is-primary"
        aria-label="选择项目"
        aria-controls={popupId}
        aria-haspopup="true"
        aria-expanded={open}
        disabled={state.pendingActions.has(pendingKey('directory.pick', actionOrigin.directoryPicker))}
      >
        <Folder size={12.5} strokeWidth={1.85} className="ctx-pill-icon" aria-hidden="true" />
        <span className="ctx-pill-name">{selected ? workspaceName(selected) : '选择项目'}</span>
        <ExpandChevron expanded={open} size={11} />
      </button>

      <div
        ref={popup}
        id={popupId}
        popover="auto"
        className="ctx-popover"
        inert={!open}
        aria-hidden={!open}
        onBeforeToggle={event => { if (event.newState === 'open') positionPopover(trigger.current, event.currentTarget) }}
        onToggle={event => {
          const isOpen = event.newState === 'open'
          if (isOpen) positionPopover(trigger.current, event.currentTarget)
          setOpen(isOpen)
        }}
      >
        <div className="ctx-popover-panel" role="group" aria-label="项目选项">
          <div className="ctx-list" onPointerLeave={hover.onListLeave}>
            <div ref={hover.listRef} className="ctx-listInner">
              <span className="ctx-hoverPill" aria-hidden="true" style={hover.hoverStyle} />
              {workspaces.map(workspace => {
                const id = workspaceKey(workspace.root)
                const active = id === state.selectedWorkspaceRoot
                return (
                  <button
                    key={id}
                    type="button"
                    className="ctx-item"
                    aria-pressed={active}
                    onPointerEnter={event => hover.onItemEnter(event.currentTarget)}
                    onFocus={event => hover.onItemEnter(event.currentTarget)}
                    onClick={() => pick(id)}
                  >
                    <span className="ctx-item-main">
                      <Folder size={12.5} strokeWidth={1.85} className="ctx-item-icon" aria-hidden="true" />
                      <span className="ctx-item-name">{workspaceName(workspace)}</span>
                    </span>
                    {active && <span className="ctx-project-check" aria-hidden="true"><Check size={13.5} strokeWidth={2.4} /></span>}
                  </button>
                )
              })}
              <button
                type="button"
                className="ctx-item"
                onPointerEnter={event => hover.onItemEnter(event.currentTarget)}
                onFocus={event => hover.onItemEnter(event.currentTarget)}
                onClick={() => pick('add')}
              >
                <span className="ctx-item-main">
                  <Plus size={12.5} strokeWidth={1.85} className="ctx-item-icon" aria-hidden="true" />
                  <span className="ctx-item-name">添加项目</span>
                </span>
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  )
}
