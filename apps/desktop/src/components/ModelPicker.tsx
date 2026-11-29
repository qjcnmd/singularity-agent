import { EffortSlider } from './EffortSlider'
import { ExpandChevron } from './ExpandChevron'
import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react'
import { Check } from 'lucide-react'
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

export function ModelPicker({ state }: ModelPickerProps) {
  const selection = appStore.modelSelection()
  const scope = JSON.stringify([state.selectedWorkspaceRoot, state.selectedSessionId])
  return <ModelPickerControls key={scope} state={state} selection={selection} />
}

function ModelPickerControls({ state, selection }: ModelPickerProps & {
  selection: ModelSelection | null
}) {
  const [open, setOpen] = useState(false)
  const popupId = useId()
  const popup = useRef<HTMLDivElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  const groupsInner = useRef<HTMLDivElement>(null)
  const wasPillVisible = useRef(false)
  const [pill, setPill] = useState<{ top: number; height: number; visible: boolean; animate: boolean }>({
    top: 0,
    height: 0,
    visible: false,
    animate: false,
  })
  const placePopover = (node: HTMLElement) => {
    const rect = trigger.current?.getBoundingClientRect()
    if (!rect) return
    const width = parseFloat(getComputedStyle(node).width)
    node.style.left = `${Math.min(Math.max(8, rect.left + rect.width / 2 - width / 2), window.innerWidth - width - 8)}px`
    node.style.bottom = `${window.innerHeight - rect.top + 8}px`
  }
  const [previewIndex, setPreviewIndex] = useState<number | null>(null)
  const catalog = state.bootstrap?.modelCatalog
  const currentChoice = selectedModel(catalog, selection)
  const variants = sortReasoningVariants(currentChoice?.model.reasoningVariants)
  const resolvedEffort = currentChoice?.effort ?? null
  const resolvedIndex = variants.findIndex((variant) => variant === resolvedEffort)
  const sliderIndex = previewIndex ?? Math.max(0, resolvedIndex)
  useEffect(() => {
    setPreviewIndex(null)
  }, [selection, open])
  const sessionId = state.selectedSessionId
  const origin = actionOrigin.session(sessionId)
  const pending = state.pendingActions.has(pendingKey('session.updateSettings', origin))

  usePopoverFocus(open, popup, '.sg-option[aria-pressed=true], .sg-menu button:not(:disabled)')

  const chooseModel = async (choice: ModelChoice) => {
    const effort = choice.model.reasoningVariants?.some((variant) => variant === resolvedEffort)
      ? resolvedEffort
      : null
    await appStore.updateSettings({ provider: choice.provider.providerId, model: choice.model.modelId, reasoning: effort })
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
  const hasAnyVariants = providers.some(provider => provider.models.some(model => (model.reasoningVariants?.length ?? 0) > 0))
  const selectedProviderId = currentChoice?.provider.providerId
  const selectedModelId = currentChoice?.model.modelId

  useLayoutEffect(() => {
    const inner = groupsInner.current
    if (!open || !inner) {
      wasPillVisible.current = false
      setPill(current => current.visible ? { ...current, visible: false, animate: false } : current)
      return
    }
    const measure = () => {
      const target = inner.querySelector<HTMLElement>('.sg-option[aria-pressed="true"]')
      if (!target) {
        wasPillVisible.current = false
        setPill(current => current.visible ? { ...current, visible: false, animate: false } : current)
        return
      }
      let top = 0
      for (let el: HTMLElement | null = target; el && el !== inner; el = el.offsetParent as HTMLElement | null) {
        top += el.offsetTop
      }
      const height = target.offsetHeight
      const animate = wasPillVisible.current
      wasPillVisible.current = true
      setPill(current => current.top === top && current.height === height && current.visible && current.animate === animate
        ? current
        : { top, height, visible: true, animate })
    }
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(inner)
    return () => observer.disconnect()
  }, [open, selectedProviderId, selectedModelId, catalog?.providers])

  return (
    <div className="sg-root" onKeyDown={event => {
      if (event.target instanceof HTMLInputElement || !open) return
      const menu = event.currentTarget.querySelector<HTMLElement>('.sg-menu')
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
        {effortLabel !== null && <>
          <span className="sg-triggerDot" aria-hidden="true">·</span>
          <span className="sg-triggerEffort">{effortLabel}</span>
        </>}
        <ExpandChevron expanded={open} size={12} />
      </button>

      <div ref={popup} id={popupId} popover="auto" className="picker-disclosure model-popover" inert={!open} aria-hidden={!open}
        onBeforeToggle={event => { if (event.newState === 'open') placePopover(event.currentTarget) }}
        onToggle={event => setOpen(event.newState === 'open')}><div>
        <div className="sg-menu" role="dialog" aria-label="模型与推理等级">
          <div className="sg-groups">
            <div ref={groupsInner} className="sg-groupsInner">
              <span
                className="sg-activePill"
                aria-hidden="true"
                style={{
                  transform: `translateY(${pill.top}px)`,
                  height: pill.height,
                  opacity: pill.visible ? 1 : 0,
                  transition: pill.animate ? undefined : 'none',
                }}
              />
              {providers.length === 0 && <p className="candidate-message">尚未配置模型</p>}
              {providers.map((provider) => (
                <section key={provider.providerId} className="sg-group">
                  <div className="sg-groupTitle">{provider.displayName ?? provider.providerId}</div>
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
                          <span className="sg-check">{isSelected && <Check size={14} strokeWidth={2.3} aria-hidden="true" />}</span>
                        </button>
                      )
                    })}
                  </div>
                </section>
              ))}
            </div>
          </div>
          {hasAnyVariants && (
            <fieldset className="effort-field" disabled={pending || variants.length === 0 || (variants.length === 1 && resolvedIndex === 0)}>
              {variants.length > 0
                ? <EffortSlider variants={variants} selectedIndex={sliderIndex} onCommit={index => { void chooseEffort(index) }} />
                : (
                  <div className="effort">
                    <div className="effort-head">
                      <span className="effort-label">思考程度</span>
                      <span className="effort-value is-empty">不支持</span>
                    </div>
                    <div className="track-wrap">
                      <div className="track is-empty" aria-hidden="true" />
                    </div>
                  </div>
                )}
            </fieldset>
          )}

        </div>
      </div></div>
    </div>
  )
}
