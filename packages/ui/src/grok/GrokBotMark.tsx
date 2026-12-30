import { memo, useEffect, useId, useMemo, useRef, useSyncExternalStore, type CSSProperties } from 'react'
import {
  computeCanvasScale,
  createAppearance,
  createMotionEngine,
  defaultColorForSeed,
  defaultShapeForSeed,
  isGrokShape,
  mapShapeToBody,
  type GrokMotionHandle
} from './grokMotionEngine'

// Ported from BotArk (MIT, see ./LICENSE): src/renderer/src/components/ui/GrokBotMark.tsx. Aide's changes: its own
// status type in place of BotArk's adapters' ConnectionStatus, plain class names in place of Tailwind, the system's
// light/dark in place of a data-theme attribute, and maxFrameRate (lower while the page scrolls) for lists (工单 #83).

/**
 * Official Grok Bot ("Sand") animated 3D character mark (`GrokBotMark`).
 *
 * Driven directly by the extracted Grok Bot 0.78.4 Motion Lab 3D engine
 * (`grokMotionEngine.js`): real 3D meshes, quaternion rotation, keyframe
 * state machine (`idle`, `working`, `streaming`, `thinking`, `blocked`,
 * `sleeping`, `happy`), 3D eye capsule morphing, prop animations (`dots`,
 * `orbit`, `bang`, `pencil`), and `poke('spin' | 'bounce' | 'nod')`.
 */

export const BOT_SHAPES = [
  'blob',
  'pebble',
  'bean',
  'egg',
  'squircle',
  'tablet',
  'capsule',
  'cylinder',
  'hex',
  'gem',
  'crystal',
  'wedge',
  'shield',
  'dome',
  'arch',
  'cloud',
  'teardrop',
  'leaf',
  'square',
  'sparkle',
  'clover',
  'flower',
  'heart',
  'house',
  'star',
  'pumpkin'
] as const

export type BotShape = (typeof BOT_SHAPES)[number]

/**
 * Exact Grok Bot `AHe` (`--sand-bg-*-bright`) + `dr` color table.
 */
export const BOT_COLORS = [
  { id: 'black', label: 'Black', light: '#000000', dark: '#FFFFFF', swatch: '#000000' },
  { id: 'brown', label: 'Brown', light: '#a06b39', dark: '#a16b39', swatch: '#936439' },
  { id: 'red', label: 'Red', light: '#fb2b3e', dark: '#fc2c3e', swatch: '#FF263C' },
  { id: 'orange', label: 'Orange', light: '#fd690f', dark: '#f9670e', swatch: '#FF6700' },
  { id: 'yellow', label: 'Yellow', light: '#f59312', dark: '#f69412', swatch: '#FF9800' },
  { id: 'green', label: 'Green', light: '#14c16f', dark: '#14c370', swatch: '#00C972' },
  { id: 'cyan', label: 'Cyan', light: '#13b7a2', dark: '#13b8a3', swatch: '#00BCA6' },
  { id: 'blue', label: 'Blue', light: '#1e86fc', dark: '#1884fc', swatch: '#1084FE' },
  { id: 'violet', label: 'Violet', light: '#8f59f9', dark: '#905afb', swatch: '#9159FE' },
  { id: 'magenta', label: 'Magenta', light: '#f93498', dark: '#fb3499', swatch: '#FF309B' },
  { id: 'gray', label: 'Gray', light: '#959595', dark: '#777777', swatch: '#777777' }
] as const

export type BotColorId = (typeof BOT_COLORS)[number]['id']

export function resolveBotShape(seed: string, shape?: string | null): BotShape {
  if (shape && isGrokShape(shape)) return shape as BotShape
  if (seed === 'bothub-brand' || seed === 'grok-bot') return 'blob'
  return (defaultShapeForSeed(seed) as BotShape) || 'blob'
}

export function resolveBotColor(seed: string, color?: string | null): BotColorId {
  if (color && BOT_COLORS.some((c) => c.id === color)) return color as BotColorId
  if (seed === 'bothub-brand' || seed === 'grok-bot') return 'black'
  return (defaultColorForSeed(seed) as BotColorId) || 'blue'
}

export function getBotColorHex(colorId: BotColorId, isDark = false): string {
  const found = BOT_COLORS.find((c) => c.id === colorId) ?? BOT_COLORS[0]
  return isDark ? found.dark : found.light
}

const DEFAULT_APPEARANCE = createAppearance('var(--grok-bot-ink)')
const DEFAULT_FILL = 0.92
const CANVAS_PCT = `${computeCanvasScale(DEFAULT_FILL) * 100}%`

const darkQuery = '(prefers-color-scheme: dark)'

function subscribeTheme(onStoreChange: () => void): () => void {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return () => undefined
  const media = window.matchMedia(darkQuery)
  media.addEventListener('change', onStoreChange)
  return () => media.removeEventListener('change', onStoreChange)
}

/** The app's motion switch, on the page as <html data-motion>; none there, the engine goes by the system's own. */
function subscribeStill(onStoreChange: () => void): () => void {
  if (typeof MutationObserver === 'undefined') return () => undefined
  const seen = new MutationObserver(onStoreChange)
  seen.observe(document.documentElement, { attributes: true, attributeFilter: ['data-motion'] })
  return () => seen.disconnect()
}

function getStillSnapshot(): boolean {
  return typeof document !== 'undefined' && document.documentElement.dataset.motion === 'off'
}

function getIsDarkSnapshot(): boolean {
  return typeof window !== 'undefined' && typeof window.matchMedia === 'function' && window.matchMedia(darkQuery).matches
}

/** Whether the page is scrolling now (any scroller), and for a moment after: lists draw fewer frames meanwhile. */
let scrolling = false
let scrollTimer: ReturnType<typeof setTimeout> | undefined
const scrollSubs = new Set<() => void>()
function onScroll() {
  if (!scrolling) {
    scrolling = true
    scrollSubs.forEach((f) => f())
  }
  clearTimeout(scrollTimer)
  scrollTimer = setTimeout(() => {
    scrolling = false
    scrollSubs.forEach((f) => f())
  }, 160)
}

function subscribeScroll(onStoreChange: () => void): () => void {
  if (scrollSubs.size === 0 && typeof window !== 'undefined') window.addEventListener('scroll', onScroll, { capture: true, passive: true })
  scrollSubs.add(onStoreChange)
  return () => {
    scrollSubs.delete(onStoreChange)
    if (scrollSubs.size === 0 && typeof window !== 'undefined') window.removeEventListener('scroll', onScroll, { capture: true })
  }
}

/** The connection a bot is drawn for (BotArk's ConnectionStatus). */
export type GrokStatus = 'online' | 'busy' | 'attention' | 'error' | 'offline'

/** The frame rate a mark drops to while the page scrolls, when it was given a lower one than 60 (a list's). */
const SCROLL_FRAME_RATE = 8

export interface GrokBotMarkProps {
  seed: string
  shape?: string | null
  color?: string | null
  status?: GrokStatus
  /** True when the bot is actively streaming / working. */
  isWorking?: boolean
  /** Explicit Grok state override (`idle`, `working`, `streaming`, `thinking`, `happy`, `blocked`, `sleeping`, …). */
  grokState?: string
  /** Pause continuous idle animation (like picker grid cells in Grok Bot). */
  isPaused?: boolean
  /** Emphasize motion (e.g. when selected). */
  isEmphasized?: boolean
  /** Normalized gaze [-1..1, -1..1] from row hover. */
  gaze?: [number, number] | null
  /** Follow window pointer automatically (used in hero / intro / editor). */
  followPointer?: boolean
  /** Trigger a spin/bounce animation when bumped. */
  pokeSignal?: number
  sizePx?: number
  /** At most this many frames a second (60); a list's marks, below 60, draw fewer still while the page scrolls. */
  maxFrameRate?: number
  className?: string
}

/** Drawn again only when what it shows changed: a roster is worked out anew at every step of a running session. */
export const GrokBotMark = memo(function GrokBotMark({
  seed,
  shape: shapeProp,
  color: colorProp,
  status = 'online',
  isWorking = false,
  grokState,
  isPaused = false,
  isEmphasized = false,
  gaze,
  followPointer = false,
  pokeSignal = 0,
  sizePx = 36,
  maxFrameRate: baseFrameRate = 60,
  className
}: GrokBotMarkProps) {
  const uid = `motion-${useId().replace(/[^a-zA-Z0-9_-]/g, '')}`
  const hostRef = useRef<HTMLSpanElement>(null)
  const canvasRef = useRef<HTMLSpanElement>(null)
  const engineRef = useRef<GrokMotionHandle | null>(null)
  const prevPoke = useRef(pokeSignal)

  const shape = useMemo(() => resolveBotShape(seed, shapeProp), [seed, shapeProp])
  const colorId = useMemo(
    () => (shape === 'pumpkin' && !colorProp ? 'orange' : resolveBotColor(seed, colorProp)),
    [seed, shape, colorProp]
  )
  const body = useMemo(() => mapShapeToBody(shape), [shape])

  const state = useMemo(() => {
    if (grokState) return grokState
    if (isWorking || status === 'busy') return 'working'
    if (status === 'attention') return 'blocked'
    if (status === 'error') return 'failed'
    if (status === 'offline') return 'idle'
    return 'idle'
  }, [grokState, isWorking, status])

  const playing = !isPaused && status !== 'offline'
  const isScrolling = useSyncExternalStore(subscribeScroll, () => scrolling, () => false)
  const isStatic = useSyncExternalStore(subscribeStill, getStillSnapshot, () => false)
  const maxFrameRate = baseFrameRate < 60 && isScrolling ? SCROLL_FRAME_RATE : baseFrameRate

  // Instantiate the official Grok Bot Motion Engine once per component instance
  if (!engineRef.current) {
    engineRef.current = createMotionEngine({
      id: uid,
      seed,
      body,
      appearance: DEFAULT_APPEARANCE,
      state,
      size: sizePx,
      fill: DEFAULT_FILL,
      maxFrameRate,
      isPlaying: playing,
      isEmphasized,
      isFollowingPointer: followPointer,
      isStatic
    })
  }

  // Attach host + canvas DOM elements
  useEffect(() => {
    const host = hostRef.current
    const canvas = canvasRef.current
    const engine = engineRef.current
    if (!host || !canvas || !engine) return
    return engine.attach({ host, canvas })
  }, [])

  // Keep engine options synchronized
  useEffect(() => {
    engineRef.current?.update({
      id: uid,
      body,
      appearance: DEFAULT_APPEARANCE,
      state,
      size: sizePx,
      fill: DEFAULT_FILL,
      maxFrameRate,
      isPlaying: playing,
      isEmphasized,
      isFollowingPointer: followPointer,
      isStatic
    })
  }, [uid, body, state, sizePx, maxFrameRate, playing, isEmphasized, followPointer, isStatic])

  // Forward row-hover gaze vector to the 3D rig
  useEffect(() => {
    if (followPointer) return
    engineRef.current?.gaze(gaze ?? null)
  }, [gaze, followPointer])

  // Trigger official 3D spin / bounce poke on signal bump
  useEffect(() => {
    if (pokeSignal !== prevPoke.current) {
      prevPoke.current = pokeSignal
      engineRef.current?.poke('spin')
      engineRef.current?.poke('bounce')
    }
  }, [pokeSignal])

  const isDark = useSyncExternalStore(subscribeTheme, getIsDarkSnapshot, () => false)
  const inkHex = getBotColorHex(colorId, isDark)

  return (
    <span
      ref={hostRef}
      aria-hidden
      onClick={() => {
        engineRef.current?.poke('bounce')
      }}
      data-grok-state={state}
      data-grok-shape={shape}
      data-grok-color={colorId}
      data-paused={!playing || undefined}
      style={
        {
          position: 'relative',
          display: 'inline-block',
          flexShrink: 0,
          userSelect: 'none',
          lineHeight: 0,
          width: sizePx,
          height: sizePx,
          opacity: status === 'offline' ? 0.4 : undefined,
          '--grok-bot-ink': inkHex
        } as CSSProperties
      }
      className={['sand-grok-bot-mark', className].filter(Boolean).join(' ')}
    >
      <span
        ref={canvasRef}
        style={{
          position: 'absolute',
          left: '50%',
          top: '50%',
          width: CANVAS_PCT,
          height: CANVAS_PCT,
          transform: 'translate(-50%, -50%)',
          pointerEvents: 'none'
        }}
      />
    </span>
  )
})
