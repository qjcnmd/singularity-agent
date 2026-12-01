import { EffortSlider } from './EffortSlider'
import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react'
import { Check, ChevronLeft } from 'lucide-react'
import { AnimatePresence, motion, useReducedMotion } from 'motion/react'
import { usePopoverFocus, focusableElements, navigateList } from '../interactions'
import { sortReasoningVariants, selectedModel } from '../models'
import type { ModelSelection, ModelConfigurationInput, RedactedProvider } from '../protocol'
import { actionOrigin, appStore, pendingKey, type AppState } from '../appStore'

interface ModelChoice {
  provider: RedactedProvider
  model: ModelConfigurationInput
}

interface ModelPickerProps {
  state: Pick<AppState, 'bootstrap' | 'session' | 'selectedWorkspaceRoot' | 'selectedSessionId' | 'pendingActions'>
}

const morphEase = [0.22, 1, 0.36, 1] as const

export function ModelPicker({ state }: ModelPickerProps) {
  const selection = appStore.modelSelection()
  const scope = JSON.stringify([state.selectedWorkspaceRoot, state.selectedSessionId])
  return <ModelPickerControls key={scope} state={state} selection={selection} />
}

function ModelPickerControls({ state, selection }: ModelPickerProps & {
  selection: ModelSelection | null
}) {
  const reducedMotion = useReducedMotion()
  const [open, setOpen] = useState(false)
  const [view, setView] = useState<'effort' | 'models'>('effort')
  const [animateMorph, setAnimateMorph] = useState(false)
  const [cardHeight, setCardHeight] = useState<number | null>(null)
  const popupId = useId()
  const popup = useRef<HTMLDivElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  const effortViewRef = useRef<HTMLDivElement>(null)
  const modelsViewRef = useRef<HTMLDivElement>(null)

  const placePopover = (node: HTMLElement) => {
    const rect = trigger.current?.getBoundingClientRect()
    if (!rect) return
    const width = parseFloat(getComputedStyle(node).width)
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
  const hasEffortView = currentChoice !== undefined && variants.length > 0
  const activeView = view === 'effort' && hasEffortView ? 'effort' : 'models'

  useEffect(() => {
    setPreviewIndex(null)
  }, [selection, open])

  useEffect(() => {
    if (!open) return
    const onResize = () => { if (popup.current) placePopover(popup.current) }
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [open])

  useLayoutEffect(() => {
    const node = activeView === 'effort' ? effortViewRef.current : modelsViewRef.current
    if (!open || !node) {
      setCardHeight(null)
      return
    }
    const sync = () => {
      const next = Math.ceil(node.offsetHeight)
      if (next > 0) setCardHeight(current => current === next ? current : next)
    }
    sync()
    const observer = new ResizeObserver(sync)
    observer.observe(node)
    return () => observer.disconnect()
  }, [open, activeView, catalog?.providers])

  const sessionId = state.selectedSessionId
  const origin = actionOrigin.session(sessionId)
  const pending = state.pendingActions.has(pendingKey('session.updateSettings', origin))

  usePopoverFocus(
    open && activeView === 'models',
    popup,
    '.sg-option[aria-pressed=true], .sg-menu button:not(:disabled)',
  )

  const switchView = (next: 'effort' | 'models') => {
    setAnimateMorph(true)
    setView(next)
  }

  const chooseModel = async (choice: ModelChoice) => {
    const nextVariants = sortReasoningVariants(choice.model.reasoningVariants)
    const effort = nextVariants.length === 0
      ? null
      : nextVariants.some((variant) => variant === resolvedEffort)
        ? resolvedEffort
        : nextVariants.find(variant => variant === 'high')
          ?? nextVariants.find(variant => variant === 'medium')
          ?? nextVariants[0]
    const ok = await appStore.updateSettings({ provider: choice.provider.providerId, model: choice.model.modelId, reasoning: effort })
    if (!ok) return
    if (nextVariants.length > 0) switchView('effort')
    else popup.current?.hidePopover()
  }

  const chooseEffort = async (position: number) => {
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
      if (activeView === 'models') {
        const menu = event.currentTarget.querySelector<HTMLElement>('.sg-groups')
        if (menu && navigateList(event.key, focusableElements(menu).filter(node => node.tagName === 'BUTTON'))) event.preventDefault()
      }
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
          if (event.newState === 'open') {
            setAnimateMorph(false)
            setView(hasEffortView ? 'effort' : 'models')
            placePopover(event.currentTarget)
          }
        }}
        onToggle={event => {
          const isOpen = event.newState === 'open'
          setOpen(isOpen)
          if (!isOpen) setAnimateMorph(false)
        }}
      >
        <motion.div
          className="sg-card"
          animate={cardHeight !== null ? { height: cardHeight } : undefined}
          transition={reducedMotion || !animateMorph ? { duration: 0 } : { duration: 0.22, ease: morphEase }}
        >
          <div className="sg-menu" role="dialog" aria-label="模型与推理等级">
            <AnimatePresence mode="popLayout" initial={false}>
              {activeView === 'effort' ? (
                <motion.div
                  ref={effortViewRef}
                  key="effort"
                  className="sg-view"
                  initial={reducedMotion || !animateMorph ? false : { opacity: 0, x: -14 }}
                  animate={{ opacity: 1, x: 0 }}
                  exit={reducedMotion ? { opacity: 0 } : { opacity: 0, x: -14 }}
                  transition={reducedMotion ? { duration: 0 } : { duration: 0.18, ease: morphEase }}
                >
                  <EffortSlider
                    variants={variants}
                    selectedIndex={sliderIndex}
                    modelLabel={modelLabel}
                    disabled={pending || (variants.length === 1 && resolvedIndex === 0)}
                    switchDisabled={pending}
                    onOpenModels={() => switchView('models')}
                    onCommit={index => { void chooseEffort(index) }}
                  />
                </motion.div>
              ) : (
                <motion.div
                  ref={modelsViewRef}
                  key="models"
                  className="sg-view sg-modelView"
                  initial={reducedMotion || !animateMorph ? false : { opacity: 0, x: 14 }}
                  animate={{ opacity: 1, x: 0 }}
                  exit={reducedMotion ? { opacity: 0 } : { opacity: 0, x: 14 }}
                  transition={reducedMotion ? { duration: 0 } : { duration: 0.18, ease: morphEase }}
                >
                  <div className="sg-listHead">
                    {hasEffortView ? (
                      <button type="button" className="sg-backButton" onClick={() => switchView('effort')} aria-label="返回推理强度">
                        <ChevronLeft size={14} strokeWidth={1.8} aria-hidden="true" />
                        <span>选择模型</span>
                      </button>
                    ) : (
                      <span className="sg-listTitle">选择模型</span>
                    )}
                  </div>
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
                                disabled={pending}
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
                </motion.div>
              )}
            </AnimatePresence>
          </div>
        </motion.div>
      </div>
    </div>
  )
}
