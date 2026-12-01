import { useEffect, useRef, useState } from 'react'
import { ChevronRight } from 'lucide-react'
import { animate, motion, useMotionValue, useMotionValueEvent, useReducedMotion, useTransform } from 'motion/react'

const thumbSize = 28
const trackHeight = 26
const edge = trackHeight / 2
const sliderSpring = { type: 'spring', stiffness: 520, damping: 36, mass: 0.7 } as const
const instantTransition = { duration: 0 } as const
const clamp = (value: number) => Math.min(1, Math.max(0, value))
const along = (ratio: number) => `calc((100% - ${trackHeight}px) * ${ratio} + ${edge}px)`

export function EffortSlider({ variants, selectedIndex, modelLabel, disabled, switchDisabled, onOpenModels, onCommit }: {
  variants: string[]
  selectedIndex: number
  modelLabel: string
  disabled?: boolean
  switchDisabled?: boolean
  onOpenModels: () => void
  onCommit: (index: number) => void
}) {
  const last = Math.max(1, variants.length - 1)
  const clampedIndex = Math.min(variants.length - 1, Math.max(0, selectedIndex))
  const reduced = useReducedMotion()
  const transition = reduced ? instantTransition : sliderSpring
  const track = useRef<HTMLDivElement>(null)
  const drag = useRef<{ grabOffset: number } | null>(null)
  const ratio = useMotionValue(clampedIndex / last)
  const [liveIndex, setLiveIndex] = useState(clampedIndex)
  const [pressed, setPressed] = useState(false)

  useMotionValueEvent(ratio, 'change', value => setLiveIndex(Math.round(clamp(value) * last)))
  useEffect(() => {
    if (!drag.current) {
      setLiveIndex(clampedIndex)
      animate(ratio, clampedIndex / last, transition)
    }
  }, [clampedIndex, last, ratio, transition])

  const fillWidth = useTransform(ratio, r => `calc((100% - ${trackHeight}px) * ${clamp(r)} + ${edge}px)`)
  const thumbLeft = useTransform(ratio, r => `calc((100% - ${trackHeight}px) * ${clamp(r)} - 1px)`)

  const ratioAt = (clientX: number, grabOffset: number) => {
    const rect = track.current!.getBoundingClientRect()
    return clamp((clientX - grabOffset - rect.left - edge) / Math.max(1, rect.width - trackHeight))
  }

  const press = (event: React.PointerEvent) => {
    if (disabled || event.button !== 0 || event.currentTarget.closest('fieldset:disabled')) return
    event.currentTarget.setPointerCapture(event.pointerId)
    const rect = track.current!.getBoundingClientRect()
    const thumbCenter = rect.left + edge + (rect.width - trackHeight) * ratio.get()
    const onThumb = Math.abs(event.clientX - thumbCenter) <= thumbSize / 2 + 2
    drag.current = { grabOffset: onThumb ? event.clientX - thumbCenter : 0 }
    setPressed(true)
    const next = ratioAt(event.clientX, drag.current.grabOffset)
    setLiveIndex(Math.round(next * last))
    if (onThumb) {
      ratio.stop()
      ratio.set(next)
    } else {
      animate(ratio, next, transition)
    }
  }

  const move = (event: React.PointerEvent) => {
    if (!drag.current) return
    const next = ratioAt(event.clientX, drag.current.grabOffset)
    ratio.stop()
    ratio.set(next)
    setLiveIndex(Math.round(next * last))
  }

  const release = (event: React.PointerEvent) => {
    if (!drag.current) return
    const current = event.type === 'pointercancel' ? ratio.get() : ratioAt(event.clientX, drag.current.grabOffset)
    const index = Math.min(variants.length - 1, Math.round(current * last))
    drag.current = null
    setPressed(false)
    setLiveIndex(index)
    animate(ratio, index / last, transition)
    onCommit(index)
  }

  const safeIndex = Math.min(variants.length - 1, Math.max(0, liveIndex))
  const effortLabel = variants[safeIndex]

  return (
    <div className="effort">
      <button type="button" className="effort-switch" disabled={switchDisabled} onClick={onOpenModels} aria-label={`切换模型，当前 ${modelLabel}`}>
        <span className="effort-title">{effortLabel}</span>
        <span className="effort-model">
          <span>{modelLabel}</span>
          <ChevronRight size={13} strokeWidth={1.8} aria-hidden="true" />
        </span>
      </button>
      <fieldset className="effort-field" disabled={disabled}>
        <div className="track-wrap">
          <div ref={track} className="track" onPointerDown={press} onPointerMove={move} onPointerUp={release} onPointerCancel={release}>
            <div className="track-clip" aria-hidden="true">
              <motion.div className="track-fill" style={{ width: fillWidth }} />
            </div>
            <div className="track-stops" aria-hidden="true">
              {variants.map((variant, index) => (
                <span
                  key={variant}
                  className="track-stop"
                  data-covered={index < safeIndex}
                  style={{ left: along(index / last) }}
                />
              ))}
            </div>
            <motion.div className="track-thumb" style={{ left: thumbLeft }} data-pressed={pressed} />
            <input
              type="range"
              min={0}
              max={variants.length - 1}
              step={1}
              disabled={disabled}
              value={clampedIndex}
              aria-label="思考程度"
              aria-valuetext={effortLabel}
              onChange={event => onCommit(Number(event.target.value))}
            />
          </div>
        </div>
      </fieldset>
    </div>
  )
}
