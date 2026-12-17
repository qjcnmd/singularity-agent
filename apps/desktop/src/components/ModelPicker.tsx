import { lazy, Suspense, useEffect, useId, useLayoutEffect, useRef, useState } from 'react'
import { Check } from 'lucide-react'
import { usePopoverFocus, focusableElements, navigateList } from '../interactions'
import { sortReasoningVariants, selectedModel } from '../models'
import { selectedSessionPhase } from '../sessionState'
import type { ModelSelection, RedactedModel, RedactedProvider } from '../protocol'
import { actionOrigin, appStore, pendingKey, useAppStore, type AppState } from '../appStore'
import { resolveModelPickerSky } from '../viewPersistence'

const EffortSlider = lazy(() => import('./EffortSlider').then(module => ({ default: module.EffortSlider })))

interface ModelChoice {
  provider: RedactedProvider
  model: RedactedModel
}

interface ModelPickerProps {
  state: Pick<AppState, 'bootstrap' | 'session' | 'liveSessions' | 'selectedWorkspaceRoot' | 'selectedSessionId' | 'pendingActions'>
}

const modelFocusOrder = ['.sg-option[aria-pressed=true]', '.sg-menu button:not(:disabled)'] as const

function syncChosenPill(list: HTMLDivElement) {
  const row = list.querySelector<HTMLElement>('.sg-option[aria-pressed=true]')
  if (!row || row.offsetHeight === 0) {
    list.dataset.hasChosen = 'false'
    return
  }
  list.dataset.hasChosen = 'true'
  list.style.setProperty('--chosen', `${row.offsetTop}px`)
  list.style.setProperty('--chosen-h', `${row.offsetHeight}px`)
}

export function ModelPicker({ state }: ModelPickerProps) {
  const selection = appStore.modelSelection()
  const scope = JSON.stringify([state.selectedWorkspaceRoot, state.selectedSessionId])
  return <ModelPickerControls key={scope} state={state} selection={selection} />
}

function ModelPickerControls({ state, selection }: ModelPickerProps & {
  selection: ModelSelection | null
}) {
  const { theme, modelPickerStyle } = useAppStore(['theme', 'modelPickerStyle'])
  const sky = resolveModelPickerSky(modelPickerStyle, theme)

  const [open, setOpen] = useState(false)
  const [effortMounted, setEffortMounted] = useState(false)
  if (open && !effortMounted) setEffortMounted(true)
  const popupId = useId()
  const popup = useRef<HTMLDivElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  const listWrap = useRef<HTMLDivElement>(null)
  const groupsRef = useRef<HTMLDivElement>(null)

  const placePopover = (node: HTMLElement) => {
    const rect = trigger.current?.getBoundingClientRect()
    if (!rect) return
    const measured = node.getBoundingClientRect().width || parseFloat(getComputedStyle(node).width) || 244
    const width = Math.min(measured, window.innerWidth - 16)
    node.style.left = `${Math.min(Math.max(8, rect.right - width), window.innerWidth - width - 8)}px`
    node.style.bottom = `${window.innerHeight - rect.top + 8}px`
  }

  const [previewIndex, setPreviewIndex] = useState<number | null>(null)
  const catalog = state.bootstrap?.modelCatalog
  const currentChoice = selectedModel(catalog, selection)
  const variants = sortReasoningVariants(currentChoice?.model.reasoningVariants)
  const resolvedEffort = currentChoice?.effort ?? null
  const resolvedIndex = variants.findIndex((variant) => variant === resolvedEffort)
  const sliderIndex = previewIndex ?? Math.max(0, resolvedIndex)
  const selectedKey = currentChoice ? `${currentChoice.provider.providerId}\0${currentChoice.model.modelId}` : ''

  useEffect(() => {
    setPreviewIndex(null)
  }, [selection, open])

  useLayoutEffect(() => {
    if (open && popup.current) placePopover(popup.current)
  }, [open, state.bootstrap?.modelCatalog])

  useEffect(() => {
    if (!open) return
    const onResize = () => { if (popup.current) placePopover(popup.current) }
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [open])

  // Sync sliding selection pill, hover highlight, scroll feather edges, and inertial drag scrolling
  useLayoutEffect(() => {
    if (!open) return
    const root = listWrap.current
    const list = groupsRef.current
    if (!root || !list) return

    let drag: { pointerId: number; start: number; top: number; speed: number; time: number; y: number } | null = null
    let coastFrame = 0
    let alignFrame = 0
    let readyFrame = 0
    let dragged = false
    delete root.dataset.ready

    const center = (row: HTMLElement) => row.offsetTop + row.offsetHeight / 2 - list.clientHeight / 2

    const updateEdges = () => {
      list.dataset.top = String(list.scrollTop <= 2)
      list.dataset.bottom = String(list.scrollTop + list.clientHeight >= list.scrollHeight - 2)
    }

    const clearDrag = () => {
      drag = null
      delete root.dataset.held
    }

    const onPointerDown = (event: PointerEvent) => {
      if (event.button !== 0 || !event.isPrimary) return
      cancelAnimationFrame(coastFrame)
      dragged = false
      if (!(event.target instanceof Element) || !event.target.closest('.sg-option')) return
      drag = { pointerId: event.pointerId, start: event.clientY, top: list.scrollTop, speed: 0, time: event.timeStamp, y: event.clientY }
    }

    const onPointerMove = (event: PointerEvent) => {
      const row = event.target instanceof Element ? event.target.closest<HTMLElement>('.sg-option') : null
      if (row) {
        list.style.setProperty('--hover', `${row.offsetTop}px`)
        list.style.setProperty('--hover-h', `${row.offsetHeight}px`)
        root.dataset.over = 'true'
      } else {
        delete root.dataset.over
      }
      if (!drag || event.pointerId !== drag.pointerId) return
      if (event.pointerType === 'mouse' && (event.buttons & 1) === 0) {
        clearDrag()
        dragged = false
        return
      }
      if (!dragged) {
        if (Math.abs(event.clientY - drag.start) < 4) return
        dragged = true
        list.setPointerCapture(event.pointerId)
        root.dataset.held = 'true'
      }
      list.scrollTop = drag.top + drag.start - event.clientY
      drag.speed = (drag.y - event.clientY) / Math.max(8, event.timeStamp - drag.time)
      drag.time = event.timeStamp
      drag.y = event.clientY
    }

    const onPointerEnd = (event: PointerEvent) => {
      if (!drag || event.pointerId !== drag.pointerId) return
      const stateSnapshot = drag
      clearDrag()
      if (dragged && event.type === 'pointerup' && event.timeStamp - stateSnapshot.time < 70) {
        let speed = Math.max(-32, Math.min(32, stateSnapshot.speed * 14))
        const coast = () => {
          list.scrollTop += speed
          speed *= 0.86
          if (Math.abs(speed) > 0.6) coastFrame = requestAnimationFrame(coast)
        }
        coast()
      }
    }

    const onLostCapture = () => clearDrag()

    const onClickCapture = (event: MouseEvent) => {
      if (dragged && event.detail > 0) {
        event.preventDefault()
        event.stopPropagation()
      }
      dragged = false
    }

    const onPointerLeave = () => delete root.dataset.over
    const onWheel = () => {
      cancelAnimationFrame(coastFrame)
      onPointerLeave()
    }

    list.addEventListener('pointerdown', onPointerDown, true)
    list.addEventListener('pointermove', onPointerMove, true)
    list.addEventListener('lostpointercapture', onLostCapture)
    window.addEventListener('pointerup', onPointerEnd)
    window.addEventListener('pointercancel', onPointerEnd)
    list.addEventListener('click', onClickCapture, true)
    list.addEventListener('wheel', onWheel, true)
    list.addEventListener('pointerleave', onPointerLeave)
    list.addEventListener('scroll', updateEdges)

    const selectedRow = list.querySelector<HTMLElement>('.sg-option[aria-pressed=true]')
    if (selectedRow) list.scrollTop = center(selectedRow)
    updateEdges()
    syncChosenPill(list)
    alignFrame = requestAnimationFrame(() => {
      if (selectedRow) list.scrollTop = center(selectedRow)
      updateEdges()
      syncChosenPill(list)
      readyFrame = requestAnimationFrame(() => {
        root.dataset.ready = 'true'
      })
    })

    return () => {
      cancelAnimationFrame(coastFrame)
      cancelAnimationFrame(alignFrame)
      cancelAnimationFrame(readyFrame)
      list.removeEventListener('pointerdown', onPointerDown, true)
      list.removeEventListener('pointermove', onPointerMove, true)
      list.removeEventListener('lostpointercapture', onLostCapture)
      window.removeEventListener('pointerup', onPointerEnd)
      window.removeEventListener('pointercancel', onPointerEnd)
      list.removeEventListener('click', onClickCapture, true)
      list.removeEventListener('wheel', onWheel, true)
      list.removeEventListener('pointerleave', onPointerLeave)
      list.removeEventListener('scroll', updateEdges)
      list.style.removeProperty('--hover')
      list.style.removeProperty('--hover-h')
      delete root.dataset.held
      delete root.dataset.ready
      delete root.dataset.over
    }
  }, [open, state.bootstrap?.modelCatalog])

  // Keep sliding selection pill aligned when the selected model changes while open
  useLayoutEffect(() => {
    if (!open || !groupsRef.current) return
    syncChosenPill(groupsRef.current)
  }, [open, selectedKey])

  const sessionId = state.selectedSessionId
  const origin = actionOrigin.session(sessionId)
  const pending = state.pendingActions.has(pendingKey('session.updateSettings', origin))
  const busy = sessionId !== null && selectedSessionPhase(state) !== 'idle'
  const switchingDisabled = pending || busy

  usePopoverFocus(open, popup, modelFocusOrder)

  const chooseModel = async (choice: ModelChoice) => {
    if (switchingDisabled) return
    const nextVariants = sortReasoningVariants(choice.model.reasoningVariants)
    const effort = nextVariants.length === 0
      ? null
      : nextVariants.some((variant) => variant === resolvedEffort)
        ? resolvedEffort
        : nextVariants.find(variant => variant === 'high')
          ?? nextVariants.find(variant => variant === 'medium')
          ?? nextVariants[0]
          ?? null
    await appStore.updateSettings({ provider: choice.provider.providerId, model: choice.model.modelId, reasoning: effort })
  }

  const chooseEffort = async (position: number) => {
    if (switchingDisabled) return
    const index = Math.round(position)
    const variant = variants[index]
    if (currentChoice === undefined || variant === undefined) return
    setPreviewIndex(index)
    try {
      await appStore.updateSettings({
        provider: currentChoice.provider.providerId,
        model: currentChoice.model.modelId,
        reasoning: variant,
      })
    } finally {
      setPreviewIndex(null)
    }
  }

  const modelLabel = currentChoice?.model.modelId ?? '选择模型'
  const effortLabel = resolvedEffort
  const providers = catalog?.providers ?? []
  const multipleProviders = providers.length > 1

  return (
    <div className="sg-root" onKeyDown={event => {
      if (event.target instanceof HTMLInputElement || !open) return
      const menu = event.currentTarget.querySelector<HTMLElement>('.sg-groups')
      if (menu && navigateList(event.key, focusableElements(menu).filter(node => node.tagName === 'BUTTON'))) event.preventDefault()
    }}>
      <button
        ref={trigger}
        popoverTarget={popupId}
        type="button"
        className="sg-trigger"
        disabled={state.selectedWorkspaceRoot === null}
        aria-haspopup="dialog"
        aria-expanded={open}
      >
        <span className="sg-triggerLabel">{modelLabel}</span>
        {effortLabel !== null && <span className="sg-triggerEffort">{effortLabel}</span>}
      </button>

      <div
        ref={popup}
        id={popupId}
        popover="auto"
        className="picker-disclosure model-popover"
        inert={!open}
        aria-hidden={!open}
        onBeforeToggle={event => {
          if (event.newState === 'open') placePopover(event.currentTarget)
        }}
        onToggle={event => {
          const isOpen = event.newState === 'open'
          if (isOpen) placePopover(event.currentTarget)
          setOpen(isOpen)
        }}
      >
        <div className="sg-card" data-sky={sky}>
          <div className="sg-menu" role="dialog" aria-label="模型与推理强度">
            <div className="sg-modelView">
              <div ref={listWrap} className="sg-listWrap">
                <div className="sg-listViewport">
                  <div ref={groupsRef} className="sg-groups">
                    {providers.length === 0 && <p className="candidate-message">尚未配置模型</p>}
                    {providers.map((provider) => (
                      <section key={provider.providerId} className="sg-group">
                        {multipleProviders && (
                          <div className="sg-groupTitle">{provider.displayName ?? provider.providerId}</div>
                        )}
                        <div className="sg-groupItems">
                          {provider.models.map((model) => {
                            const isSelected =
                              provider.providerId === currentChoice?.provider.providerId &&
                              model.modelId === currentChoice.model.modelId
                            return (
                              <button
                                key={model.modelId}
                                type="button"
                                aria-pressed={isSelected}
                                disabled={switchingDisabled}
                                title={busy ? '对话进行中，暂不可切换模型' : model.modelId}
                                className="sg-option"
                                onClick={() => { void chooseModel({ provider, model }) }}
                              >
                                <span className="sg-modelName">{model.modelId}</span>
                                {isSelected && (
                                  <span className="sg-check"><Check size={14} strokeWidth={1.9} aria-hidden="true" /></span>
                                )}
                              </button>
                            )
                          })}
                        </div>
                      </section>
                    ))}
                  </div>
                </div>
              </div>
            </div>
            {currentChoice !== undefined && effortMounted && (
              <div className="sg-effortDivider">
                <Suspense fallback={null}>
                  <EffortSlider
                    variants={variants}
                    selectedIndex={sliderIndex}
                    disabled={switchingDisabled || variants.length <= 1}
                    sky={sky}
                    onCommit={index => { void chooseEffort(index) }}
                  />
                </Suspense>
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  )
}
