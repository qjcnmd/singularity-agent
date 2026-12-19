import { useEffect, useId, useRef, useState, type CSSProperties, type PointerEvent } from 'react'
import { FAR_CLOUD_D, FAR_MOUNTAIN_D, NEAR_CLOUD_D, NEAR_MOUNTAIN_D, SKY_TILE as TILE } from './skyArtwork'

const INSET = 12

const clamp = (value: number) => Math.min(1, Math.max(0, value))
const offsetAlong = (ratio: number) => `calc(${INSET}px + (100% - ${2 * INSET}px) * ${ratio})`

const BASE_STARS_FAR = Array.from({ length: 14 }, (_, i) => ({
  x: (i * 53 + 11) % TILE,
  y: 2.2 + ((i * 31) % 10),
  size: (i % 4 === 0 ? 1.05 : 0.72) * 2,
  delay: -(i * 0.37),
}))

const BASE_STARS_NEAR = Array.from({ length: 12 }, (_, i) => ({
  x: (i * 71 + 19) % TILE,
  y: 2.5 + ((i * 43) % 13),
  size: (i % 3 === 0 ? 1.3 : 0.9) * 2,
  delay: -(i * 0.29),
}))

function sphericalMoonPath(illumination: number, cx = 12, cy = 12, r = 10.6): string {
  const p = clamp(illumination)
  const topY = cy - r
  const botY = cy + r
  const k = 1 - 2 * p
  if (Math.abs(k) < 0.005) return `M ${cx},${topY} A ${r},${r} 0 0,1 ${cx},${botY} L ${cx},${topY} Z`
  const rx = Math.max(0.05, r * Math.abs(k))
  const sweep = p < 0.5 ? 0 : 1
  return `M ${cx},${topY} A ${r},${r} 0 0,1 ${cx},${botY} A ${rx.toFixed(3)},${r} 0 0,${sweep} ${cx},${topY} Z`
}

function useAnimatedRatio(target: number, immediate: boolean): number {
  const [visual, setVisual] = useState(target)
  const currentRef = useRef(target)
  const rafRef = useRef(0)

  useEffect(() => {
    cancelAnimationFrame(rafRef.current)
    const reduced = typeof window !== 'undefined'
      && typeof window.matchMedia === 'function'
      && window.matchMedia('(prefers-reduced-motion: reduce)').matches
    if (immediate || reduced || Math.abs(target - currentRef.current) < 0.0008) {
      currentRef.current = target
      setVisual(target)
      return
    }
    const startVal = currentRef.current
    const delta = target - startVal
    const duration = Math.min(320, Math.max(170, 175 + Math.abs(delta) * 145))
    const startTime = performance.now()
    const tick = (now: number) => {
      const progress = Math.min(1, (now - startTime) / duration)
      const eased = 1 - Math.pow(1 - progress, 3.2)
      const next = startVal + delta * eased
      currentRef.current = next
      setVisual(next)
      if (progress < 1) {
        rafRef.current = requestAnimationFrame(tick)
      } else {
        currentRef.current = target
        setVisual(target)
      }
    }
    rafRef.current = requestAnimationFrame(tick)
    return () => cancelAnimationFrame(rafRef.current)
  }, [target, immediate])

  return immediate ? target : visual
}

function MoonSphere({ ratio }: { ratio: number }) {
  const id = useId()
  const p = 0.14 + 0.86 * clamp(ratio)
  const litD = sphericalMoonPath(p)
  const craterOpacity = Math.max(0, (p - 0.28) / 0.72) * 0.22
  const glowOpacity = 0.08 + clamp(ratio) * 0.45

  return (
    <svg className="effort-knob-svg" viewBox="0 0 24 24" aria-hidden="true">
      <defs>
        <radialGradient id={`${id}-dark`} cx="35%" cy="32%" r="72%">
          <stop offset="0%" stopColor="#313968" />
          <stop offset="68%" stopColor="#1d2246" />
          <stop offset="100%" stopColor="#131733" />
        </radialGradient>
        <radialGradient id={`${id}-lit`} cx="62%" cy="38%" r="68%">
          <stop offset="0%" stopColor="#fffef8" />
          <stop offset="58%" stopColor="#fff3c6" />
          <stop offset="100%" stopColor="#edd188" />
        </radialGradient>
        <clipPath id={`${id}-clip`}><path d={litD} /></clipPath>
      </defs>
      <g transform="rotate(-18 12 12)">
        <circle cx="12" cy="12" r="10.6" fill={`url(#${id}-dark)`} />
        <circle
          cx="12"
          cy="12"
          r="10.25"
          fill="none"
          stroke={`rgba(220,230,255,${(0.22 + glowOpacity * 0.25).toFixed(3)})`}
          strokeWidth="0.7"
        />
        <path d={litD} fill={`url(#${id}-lit)`} />
        {craterOpacity > 0.01 && (
          <g clipPath={`url(#${id}-clip)`} opacity={craterOpacity.toFixed(3)}>
            <circle cx="9.2" cy="9.4" r="2.7" fill="#c9ab67" />
            <circle cx="15.3" cy="14.6" r="2.2" fill="#c9ab67" />
            <circle cx="14.2" cy="8.1" r="1.4" fill="#c9ab67" />
            <circle cx="8.6" cy="15.2" r="1.3" fill="#c9ab67" />
          </g>
        )}
      </g>
    </svg>
  )
}

function NightTrack() {
  return (
    <div className="effort-horizon">
      <div className="effort-parallax-far">
        <div className="effort-strip effort-drift-stars-far">
          {[0, 1, 2].map(tile => BASE_STARS_FAR.map((s, i) => (
            <em
              key={`${tile}-${i}`}
              style={{
                left: `${tile * TILE + s.x}px`,
                top: `${s.y}px`,
                width: `${s.size}px`,
                height: `${s.size}px`,
                animationDelay: `${s.delay}s`,
              }}
            />
          )))}
        </div>
        <svg className="effort-strip effort-drift-far" viewBox="0 0 660 21" preserveAspectRatio="none">
          <path d={FAR_MOUNTAIN_D} fill="#1f2c5b88" />
        </svg>
      </div>
      <div className="effort-parallax-near">
        <div className="effort-strip effort-drift-stars-near">
          {[0, 1, 2].map(tile => BASE_STARS_NEAR.map((s, i) => (
            <em
              key={`${tile}-${i}`}
              style={{
                left: `${tile * TILE + s.x}px`,
                top: `${s.y}px`,
                width: `${s.size}px`,
                height: `${s.size}px`,
                animationDelay: `${s.delay}s`,
              }}
            />
          )))}
        </div>
        <svg className="effort-strip effort-drift-near" viewBox="0 0 660 21" preserveAspectRatio="none">
          <path d={NEAR_MOUNTAIN_D} fill="#0e1836d6" />
        </svg>
      </div>
    </div>
  )
}

function DayTrack() {
  return (
    <div className="effort-golden-hour">
      <div className="effort-golden-wash" />
      <div className="effort-parallax-far">
        <svg className="effort-strip effort-drift-far effort-cloud-far" viewBox="0 0 660 21" preserveAspectRatio="none">
          <path d={FAR_CLOUD_D} fill="rgba(255,250,242,0.72)" />
        </svg>
      </div>
      <div className="effort-parallax-near">
        <svg className="effort-strip effort-drift-near effort-cloud-near" viewBox="0 0 660 21" preserveAspectRatio="none">
          <path d={NEAR_CLOUD_D} fill="rgba(255,253,248,0.9)" />
        </svg>
      </div>
    </div>
  )
}

export function EffortSlider({ variants, selectedIndex, disabled, sky, onCommit }: {
  variants: string[]
  selectedIndex: number
  disabled?: boolean
  sky: 'day' | 'night'
  onCommit: (index: number) => void
}) {
  const gesture = useRef<{ left: number; width: number; shift: number; origin: number } | null>(null)
  const [preview, setPreview] = useState<number | null>(null)
  const [moving, setMoving] = useState(false)
  const [kbdFocus, setKbdFocus] = useState(false)

  const noEffort = variants.length === 0
  const singleTier = variants.length === 1
  const lockedFull = noEffort || singleTier
  const lastIndex = Math.max(1, variants.length - 1)
  const safeSelected = noEffort ? 0 : Math.min(variants.length - 1, Math.max(0, selectedIndex))
  const targetRatio = lockedFull ? 1 : (preview ?? (safeSelected / lastIndex))
  const visualRatio = useAnimatedRatio(targetRatio, moving)
  const index = lockedFull ? 0 : Math.min(variants.length - 1, Math.max(0, Math.round(targetRatio * lastIndex)))
  const isMax = lockedFull || (!moving && preview === null && safeSelected === variants.length - 1) || visualRatio >= 0.995
  const isDisabled = Boolean(disabled) || lockedFull

  const readRatio = (event: PointerEvent) => {
    const active = gesture.current
    if (!active) return visualRatio
    return clamp((event.clientX - active.left - active.shift) / active.width)
  }

  const start = (event: PointerEvent<HTMLDivElement>) => {
    if (isDisabled || !event.isPrimary || event.button !== 0) return
    event.preventDefault()
    setKbdFocus(false)
    const node = event.currentTarget
    node.setPointerCapture(event.pointerId)
    node.querySelector<HTMLInputElement>('input')?.focus({ preventScroll: true })
    const rect = node.getBoundingClientRect()
    const width = Math.max(1, rect.width - 2 * INSET)
    const left = rect.left + INSET
    const delta = event.clientX - left - width * visualRatio
    const onThumb = Math.abs(delta) <= INSET + 4
    gesture.current = { left, width, shift: onThumb ? delta : 0, origin: event.clientX }
    if (onThumb) {
      setPreview(visualRatio)
    } else {
      setPreview(Math.round(readRatio(event) * lastIndex) / lastIndex)
    }
  }

  const reset = () => {
    gesture.current = null
    setMoving(false)
    setPreview(null)
  }

  const finish = (event: PointerEvent) => {
    if (!gesture.current) return
    const next = Math.min(variants.length - 1, Math.max(0, Math.round(readRatio(event) * lastIndex)))
    reset()
    if (!isDisabled && next !== safeSelected) onCommit(next)
  }

  const sliderStyle = {
    '--x': offsetAlong(visualRatio),
    '--ratio': visualRatio,
  } as CSSProperties

  return (
    <div
      className="effort"
      data-sky={sky}
      data-kbd={kbdFocus}
      data-max={isMax}
      data-locked={lockedFull}
      data-no-effort={noEffort}
    >
      <div className="effort-head">
        <span className="effort-caption">{noEffort ? '无档位' : '推理强度'}</span>
        {!noEffort && <span key={variants[index]} className="effort-title">{variants[index]}</span>}
      </div>
      <div
        className="effort-slider"
        data-down={preview !== null}
        data-drag={moving}
        data-disabled={isDisabled}
        style={sliderStyle}
        onPointerDown={start}
        onPointerMove={event => {
          if (!gesture.current || !event.currentTarget.hasPointerCapture(event.pointerId)) return
          if (!moving && Math.abs(event.clientX - gesture.current.origin) < 2) return
          setMoving(true)
          setPreview(readRatio(event))
        }}
        onPointerUp={finish}
        onLostPointerCapture={reset}
        onPointerCancel={reset}
        onKeyDown={event => {
          setKbdFocus(true)
          if (event.key === 'Escape') reset()
        }}
        onBlur={() => setKbdFocus(false)}
      >
        {!noEffort && (
          <input
            type="range"
            min={0}
            max={variants.length - 1}
            value={index}
            disabled={isDisabled}
            aria-label="推理强度"
            aria-valuetext={variants[index]}
            onKeyUp={() => setKbdFocus(true)}
            onChange={event => onCommit(Number(event.target.value))}
          />
        )}
        <div className="effort-lane" aria-hidden="true">
          <div className="effort-paint">
            {sky === 'night' ? <NightTrack /> : <DayTrack />}
          </div>
        </div>
        {!noEffort && variants.map((label, i) => {
          const tickRatio = singleTier ? 1 : i / lastIndex
          return (
            <span
              key={label}
              className="effort-tick"
              aria-hidden="true"
              data-past={tickRatio < visualRatio - 0.02}
              data-current={i === index}
              style={{ left: offsetAlong(tickRatio) }}
            />
          )
        })}
        <div className="effort-knob" aria-hidden="true">
          {sky === 'night' ? <MoonSphere ratio={visualRatio} /> : null}
        </div>
      </div>
    </div>
  )
}
