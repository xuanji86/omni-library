import { useEffect, useRef, useState, type ReactNode } from 'react'
import { X, BookOpen } from 'lucide-react'
import { coverUrl } from './api'

export function Modal({
  title,
  close,
  children,
  wide = false,
}: {
  title: string
  close: () => void
  children: ReactNode
  wide?: boolean
}) {
  const ref = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const el = ref.current!
    el.showModal()
    return () => el.close()
  }, [])
  return (
    <dialog
      ref={ref}
      className={'modal' + (wide ? ' wide' : '')}
      aria-label={title}
      onCancel={(e) => {
        e.preventDefault()
        close()
      }}
    >
      <header className="between modal-head">
        <h2>{title}</h2>
        <button type="button" className="close" onClick={close} aria-label="关闭">
          <X size={15} />
        </button>
      </header>
      {children}
    </dialog>
  )
}

const cache = new Map<string, string>()
const pending = new Map<string, Promise<string>>()
const waiting: (() => void)[] = []
let bytes = 0,
  running = 0
function next() {
  while (running < 4 && waiting.length) waiting.shift()!()
}
function image(key: string, w: number) {
  const k = key + '@' + w
  const hit = cache.get(k)
  if (hit) {
    cache.delete(k)
    cache.set(k, hit)
    return Promise.resolve(hit)
  }
  if (pending.has(k)) return pending.get(k)!
  const p = new Promise<string>((resolve, reject) => {
    waiting.push(() => {
      running++
      coverUrl(key, w)
        .then((src) => {
          cache.set(k, src)
          bytes += src.length
          while (bytes > 40 * 1024 * 1024 && cache.size) {
            const first = cache.keys().next().value!
            bytes -= cache.get(first)!.length
            cache.delete(first)
          }
          resolve(src)
        }, reject)
        .finally(() => {
          running--
          pending.delete(k)
          next()
        })
    })
    next()
  })
  pending.set(k, p)
  return p
}
export function Cover({ src, width, title }: { src?: string | null; width: number; title: string }) {
  const [loaded, set] = useState<{ key: string; value: string }>()
  const w = width <= 64 ? 128 : width <= 196 ? 392 : width <= 320 ? 640 : 1200
  useEffect(() => {
    let current = true
    if (src)
      image(src, w).then(
        (value) => {
          if (current) set({ key: src, value })
        },
        () => {
          if (current) set(undefined)
        },
      )
    return () => {
      current = false
    }
  }, [src, w])
  return src && loaded?.key === src ? (
    <img className="omni-cover" alt="" src={loaded.value} draggable={false} />
  ) : (
    <span className="no-cover">
      <BookOpen size={23} />
      <b>{title}</b>
    </span>
  )
}
