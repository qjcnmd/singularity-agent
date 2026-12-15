import { useEffect, useRef, useState } from 'react'

const thumbSize = 24
const trackHeight = 22
const edge = trackHeight / 2
const clamp = (value: number) => Math.min(1, Math.max(0, value))
const along = (ratio: number) => `calc((100% - ${trackHeight}px) * ${ratio} + ${edge}px)`

export function EffortSlider({ variants, selectedIndex, disabled, onCommit }: {
  variants: string[]
  selectedIndex: number
  disabled?: boolean
  onCommit: (index: number) => void
}) {
  const last = Math.max(1, variants.length - 1)
  const clampedIndex = Math.min(variants.length - 1, Math.max(0, selectedIndex))
  const track = useRef<HTMLDivElement>(null)
  const drag = useRef<{ grabOffset: number } | null>(null)
  const [ratio, setRatio] = useState(clampedIndex / last)
  const [liveIndex, setLiveIndex] = useState(clampedIndex)
  const [pressed, setPressed] = useState(false)
  const [dragging, setDragging] = useState(false)

  useEffect(() => {
    if (!drag.current) {
      setLiveIndex(clampedIndex)
      setRatio(clampedIndex / last)
    }
  }, [clampedIndex, last])

  const ratioAt = (clientX: number, grabOffset: number) => {
    const element = track.current
    if (!element) return ratio
    const rect = element.getBoundingClientRect()
    return clamp((clientX - grabOffset - rect.left - edge) / Math.max(1, rect.width - trackHeight))
  }

  const press = (event: React.PointerEvent) => {
    if (disabled || event.button !== 0 || event.currentTarget.closest('fieldset:disabled')) return
    const element = track.current
    if (!element) return
    event.currentTarget.setPointerCapture(event.pointerId)
    const rect = element.getBoundingClientRect()
    const thumbCenter = rect.left + edge + (rect.width - trackHeight) * ratio
    const onThumb = Math.abs(event.clientX - thumbCenter) <= thumbSize / 2 + 2
    drag.current = { grabOffset: onThumb ? event.clientX - thumbCenter : 0 }
    setPressed(true)
    setDragging(onThumb)
    const next = ratioAt(event.clientX, drag.current.grabOffset)
    setRatio(next)
    setLiveIndex(Math.round(next * last))
  }

  const move = (event: React.PointerEvent) => {
    if (!drag.current) return
    const next = ratioAt(event.clientX, drag.current.grabOffset)
    setDragging(true)
    setRatio(next)
    setLiveIndex(Math.round(next * last))
  }

  const release = (event: React.PointerEvent) => {
    if (!drag.current) return
    const current = event.type === 'pointercancel' ? ratio : ratioAt(event.clientX, drag.current.grabOffset)
    const index = Math.min(variants.length - 1, Math.round(current * last))
    drag.current = null
    setPressed(false)
    setDragging(false)
    setLiveIndex(index)
    setRatio(index / last)
    onCommit(index)
  }

  const safeIndex = Math.min(variants.length - 1, Math.max(0, liveIndex))
  const effortLabel = variants[safeIndex]
  const clampedRatio = clamp(ratio)
  const fillWidth = `calc((100% - ${trackHeight}px) * ${clampedRatio} + ${edge}px)`
  const thumbLeft = `calc((100% - ${trackHeight}px) * ${clampedRatio} - 1px)`

  return (
    <div className="effort">
      <div className="effort-head">
        <span className="effort-caption">推理强度</span>
        <span className="effort-title">{effortLabel}</span>
      </div>
      <fieldset className="effort-field" disabled={disabled}>
        <div className="track-wrap">
          <div ref={track} className="track" onPointerDown={press} onPointerMove={move} onPointerUp={release} onPointerCancel={release}>
            <div className="track-clip" aria-hidden="true">
              <div className="track-fill" data-dragging={dragging} style={{ width: fillWidth }} />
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
            <div className="track-thumb" data-dragging={dragging} style={{ left: thumbLeft }} data-pressed={pressed} />
            <input
              type="range"
              min={0}
              max={variants.length - 1}
              step={1}
              disabled={disabled}
              value={clampedIndex}
              aria-label="推理强度"
              aria-valuetext={effortLabel}
              onChange={event => onCommit(Number(event.target.value))}
            />
          </div>
        </div>
      </fieldset>
    </div>
  )
}
