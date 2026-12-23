import { useContext, useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from 'react'
import { ArrowLeft, BookOpen, ChevronLeft, PanelLeft, X } from 'lucide-react'
import { apple, ios, iphone } from './connection'
import { translator } from './i18n'
import { coverUrl, Library, usePlace } from './api'

export const BackIcon = ios ? ChevronLeft : ArrowLeft

// iPhones use an overlay even in wide landscape. Keep these breakpoints
// aligned with the sidebar and inspector rules in browser.css and ios.css.
function breakpoint(width: number) {
  const query = matchMedia(`(max-width: ${width}px)`)
  const initial = query.matches
  function subscribe(update: () => void) {
    if (!apple || iphone) return () => {}
    query.addEventListener('change', update)
    return () => query.removeEventListener('change', update)
  }
  return () => useSyncExternalStore(subscribe, () => iphone || (apple ? query.matches : initial))
}
const useDrawer = breakpoint(850)
const useOverlayDetail = breakpoint(980)

// A drawer must not open on resize or overwrite the wide-window preference.
export function useLibrarySidebar() {
  const narrow = useDrawer()
  const pinned = useState(true)
  const overlay = useState(false)
  const [, show] = overlay
  useEffect(() => {
    if (!narrow) show(false)
  }, [narrow, show])
  return narrow ? overlay : pinned
}

export function ToolbarNavigation({
  t,
  side,
  toggle,
  back,
  backLabel,
  closeDetail,
  busy,
  place,
  title,
}: {
  t: (key: string) => string
  side: boolean
  toggle: () => void
  back: () => void
  backLabel: string
  closeDetail?: () => void
  busy?: boolean
  place: string
  title: string
}) {
  // On compact screens Back dismisses the top overlay before leaving the library.
  const compact = useOverlayDetail()
  const drawer = useDrawer() && side
  const dismiss = ios && (drawer ? toggle : compact && closeDetail)
  const label = dismiss ? t('返回') : backLabel
  useEffect(() => {
    if (!apple) return
    function key(e: KeyboardEvent) {
      if (e.defaultPrevented || document.querySelector('dialog[open]')) return
      if (e.metaKey && e.ctrlKey && e.key.toLowerCase() === 's') {
        e.preventDefault()
        toggle()
      } else if (e.key === 'Escape' && drawer) {
        e.preventDefault()
        toggle()
      } else if (
        e.key === 'Escape' &&
        closeDetail &&
        !(e.target as HTMLElement).closest?.('input, textarea, select')
      ) {
        e.preventDefault()
        closeDetail()
      }
    }
    window.addEventListener('keydown', key)
    return () => window.removeEventListener('keydown', key)
  }, [drawer, toggle, closeDetail])
  return (
    <>
      <div className="ob-leading" data-tauri-drag-region>
        <button
          aria-label={t(side ? '隐藏边栏' : '显示边栏')}
          title={t('切换边栏') + (apple ? '  ⌃⌘S' : '')}
          aria-expanded={side}
          aria-keyshortcuts={apple ? 'Control+Meta+S' : undefined}
          onClick={toggle}
        >
          <PanelLeft />
        </button>
      </div>
      <div className="ob-capsule">
        <button aria-label={label} title={label} disabled={busy} data-ios-back onClick={dismiss || back}>
          <BackIcon />
        </button>
      </div>
      <strong className="place-path" data-tauri-drag-region title={place + ' · ' + title}>
        <span className="ob-loc">{place}　/　</span>
        {title}
      </strong>
      <div className="ob-drag" data-tauri-drag-region />
    </>
  )
}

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
  const t = translator(document.documentElement.lang === 'en' ? 'en' : 'zh')
  const ref = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const el = ref.current!
    el.showModal()
    if (ios && document.activeElement?.classList.contains('close')) el.focus()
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
        <button type="button" className="close" onClick={close} aria-label={t('关闭')}>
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
