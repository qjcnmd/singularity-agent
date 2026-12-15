import { lazy, Suspense, useEffect, useId, useLayoutEffect, useRef, useState } from 'react'
import { Check } from 'lucide-react'

const EffortSlider = lazy(() => import('./EffortSlider').then(module => ({ default: module.EffortSlider })))
import { usePopoverFocus, focusableElements, navigateList } from '../interactions'
import { sortReasoningVariants, selectedModel } from '../models'
import { selectedSessionPhase } from '../sessionState'
import type { ModelSelection, ModelConfigurationInput, RedactedProvider } from '../protocol'
import { actionOrigin, appStore, pendingKey, type AppState } from '../appStore'

interface ModelChoice {
  provider: RedactedProvider
  model: ModelConfigurationInput
}

interface ModelPickerProps {
  state: Pick<AppState, 'bootstrap' | 'session' | 'liveSessions' | 'selectedWorkspaceRoot' | 'selectedSessionId' | 'pendingActions'>
}

const modelFocusOrder = ['.sg-option[aria-pressed=true]', '.sg-menu button:not(:disabled)'] as const

export function ModelPicker({ state }: ModelPickerProps) {
  const selection = appStore.modelSelection()
  const scope = JSON.stringify([state.selectedWorkspaceRoot, state.selectedSessionId])
  return <ModelPickerControls key={scope} state={state} selection={selection} />
}

function ModelPickerControls({ state, selection }: ModelPickerProps & {
  selection: ModelSelection | null
}) {
  const [open, setOpen] = useState(false)
  const [effortMounted, setEffortMounted] = useState(false)
  if (open && !effortMounted) setEffortMounted(true)
  const popupId = useId()
  const popup = useRef<HTMLDivElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)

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
  const hasEffort = currentChoice !== undefined && variants.length > 0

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
        <div className="sg-card">
          <div className="sg-menu" role="dialog" aria-label="模型与推理强度">
            <div className="sg-modelView">
              <div className="sg-groups">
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
                            title={busy ? '对话进行中，暂不可切换模型' : undefined}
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
            {hasEffort && effortMounted && (
              <div className="sg-effortDivider">
                <Suspense fallback={null}>
                  <EffortSlider
                    variants={variants}
                    selectedIndex={sliderIndex}
                    disabled={switchingDisabled || (variants.length === 1 && resolvedIndex === 0)}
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
