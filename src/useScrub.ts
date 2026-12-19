import { useRef, type InputHTMLAttributes, type PointerEvent } from 'react'

const rangeKeys = new Set([
  'Home',
  'End',
  'ArrowLeft',
  'ArrowRight',
  'ArrowUp',
  'ArrowDown',
  'PageUp',
  'PageDown',
])

// WebKit stops native thumb movement when the range captures the pointer.
// Each gesture has exactly one owner. Only that pointer/key may commit it.
export function useScrub(
  preview: (v: number | undefined) => void,
  seek: (v: number) => void,
  restoreFocus?: () => void,
) {
  const owner = useRef<number | string | null>(null)
  function reset() {
    owner.current = null
    preview(undefined)
  }
  function position(e: PointerEvent<HTMLInputElement>) {
    const el = e.currentTarget
    const { left, width } = el.getBoundingClientRect()
    const inset = Math.min(8, width / 4)
    const fraction = (e.clientX - left - inset) / Math.max(1, width - inset * 2)
    return Math.min(1, Math.max(0, fraction)) * Number(el.max)
  }
  function cancel(e: PointerEvent<HTMLInputElement>) {
    if (owner.current !== e.pointerId) return
    reset()
    restoreFocus?.()
  }
  const events: InputHTMLAttributes<HTMLInputElement> = {
    style: { touchAction: 'none' },
    onPointerDown(e) {
      if (owner.current !== null || !e.isPrimary || e.button !== 0 || e.currentTarget.disabled) return
      e.preventDefault()
      e.currentTarget.focus({ preventScroll: true })
      e.currentTarget.setPointerCapture(e.pointerId)
      owner.current = e.pointerId
      preview(position(e))
    },
    onPointerMove(e) {
      if (owner.current === e.pointerId) preview(position(e))
    },
    onPointerUp(e) {
      if (owner.current !== e.pointerId) return
      reset()
      restoreFocus?.()
      seek(position(e))
    },
    onLostPointerCapture: cancel,
    onPointerCancel: cancel,
    onKeyDown(e) {
      if (!rangeKeys.has(e.key)) return
      if (owner.current === null) owner.current = e.key
      else if (owner.current !== e.key) e.preventDefault()
    },
    onKeyUp(e) {
      if (owner.current !== e.key) return
      reset()
      seek(e.currentTarget.valueAsNumber)
    },
    onBlur() {
      if (typeof owner.current === 'string') reset()
    },
    onChange(e) {
      if (typeof owner.current === 'string') preview(e.currentTarget.valueAsNumber)
      else if (owner.current === null) seek(e.currentTarget.valueAsNumber)
    },
  }
  return { events, reset, active: () => owner.current !== null }
}
