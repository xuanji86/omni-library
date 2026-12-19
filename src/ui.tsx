import { useContext, useEffect, useRef, useState, type ReactNode } from 'react'
import { X, BookOpen } from 'lucide-react'
import { coverUrl, Library, usePlace } from './api'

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
        e.stopPropagation()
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
let generation = 0
export function clearCoverSession() {
  generation++
  cache.clear()
  pending.clear()
  bytes = 0
}
function next() {
  while (running < 4 && waiting.length) waiting.shift()!()
}
function image(location: string, key: string, w: number, library: string) {
  const ticket = generation
  const k = location + ':' + library + ':' + key + '@' + w
  const hit = cache.get(k)
  if (hit) {
    cache.delete(k)
    cache.set(k, hit)
    return Promise.resolve(hit)
  }
  if (pending.has(k)) return pending.get(k)!
  const p = new Promise<string>((resolve, reject) => {
    waiting.push(() => {
      if (ticket !== generation) {
        reject(new Error('封面会话已结束'))
        return
      }
      running++
      coverUrl(location, key, w, library)
        .then((src) => {
          if (ticket !== generation) {
            reject(new Error('封面会话已结束'))
            return
          }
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
          if (ticket === generation) pending.delete(k)
          next()
        })
    })
    next()
  })
  pending.set(k, p)
  return p
}
export function Cover({
  src,
  width,
  title,
  scope,
}: {
  scope?: string
  src?: string | null
  width: number
  title: string
}) {
  const location = usePlace()
  const currentLibrary = useContext(Library)
  const library = scope || currentLibrary
  const [loaded, set] = useState<{ key: string; value: string }>()
  const w = width <= 64 ? 128 : width <= 196 ? 392 : width <= 320 ? 640 : 1200
  useEffect(() => {
    let current = true
    if (src)
      image(location, src, w, library).then(
        (value) => {
          if (current) set({ key: library + src, value })
        },
        () => {
          if (current) set(undefined)
        },
      )
    return () => {
      current = false
    }
  }, [src, w, library, location])
  return src && loaded?.key === library + src ? (
    <img className="omni-cover" alt="" src={loaded.value} draggable={false} />
  ) : (
    <span className="no-cover">
      <BookOpen size={23} />
      <b>{title}</b>
    </span>
  )
}
