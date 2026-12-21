import { ToolbarSearch } from './ToolbarSearch'
import { Ellipsis, LockKeyhole } from 'lucide-react'
import { Server as ServerIcon, RefreshCw as RefreshIcon } from 'lucide-react'
import { ios, iphone, remote } from './connection'
import { translator } from './i18n'
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import type { CSSProperties, MouseEvent, PointerEvent, ReactNode } from 'react'
import {
  AlignJustify,
  ArrowDown,
  ArrowLeft,
  ArrowDownToLine,
  ArrowUp,
  BookMarked,
  BookOpen,
  Bookmark,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  CircleArrowDown,
  CircleCheck,
  FilePlus2,
  FolderOpen,
  HardDrive,
  House,
  LayoutGrid,
  LibraryBig,
  List,
  PanelLeft,
  RotateCcw,
  Settings,
  Star,
  Trash2,
  X,
} from 'lucide-react'
import type { Snapshot, Work } from './api'
import { Cover } from './ui'
import {
  all,
  gridPlan,
  homeFilters,
  indexWorks,
  moveSeries,
  ordered,
  query,
  readingNames,
  shelfNames,
  sortNames,
  visibleRows,
} from './query'
import type { Filters, Layout, YearRange } from './query'
import './browser.css'

type Props = {
  locationName: string
  bookName: string
  lock?: () => void
  data: Snapshot
  selected: number | null
  select: (id: number | null) => void
  panel: (name: string) => void
  mark: (kind: string, item: string, value: string) => void
  visible: (works: Work[]) => void
  active: number
  children: ReactNode
  back: () => void
  canBack: boolean
  copyLink: (id: number) => void
  edit: (w: Work) => void
  addVersion?: (w: Work) => void
  saveView: (patch: { layout: string } | { seriesOrder: string[] }) => void
  homeTick: number
}
const onMac = !ios && navigator.platform.includes('Mac')
const key = onMac ? '⌘' : 'Ctrl+'
const shelves = [
  ['', LibraryBig],
  ['local', HardDrive],
  ['books', Star],
  ['want', Bookmark],
  ['reading', BookOpen],
  ['read', CircleCheck],
] as const
const modes = [
  ['grid', '网格', LayoutGrid],
  ['list', '列表', List],
  ['compact', '紧凑', AlignJustify],
] as const
const toggle = (list: string[], key: string) =>
  list.includes(key) ? list.filter((x) => x !== key) : [...list, key]

function bookCount(count: number, t: ReturnType<typeof translator>) {
  return count === 1 ? t('1 部') : count + t(' 部')
}

function YearBar({
  t,
  years,
  counts,
  value,
  change,
}: {
  t: ReturnType<typeof translator>
  years: number[]
  counts: Map<number, number>
  value: Filters['year']
  change: (v: Filters['year']) => void
}) {
  const [preview, show] = useState<YearRange>()
  const drag = useRef<{ a: number; b: number; x: number; side: string } | null>(null)
  const track = useRef<HTMLDivElement>(null)
  const lower = years[0],
    upper = years[years.length - 1],
    span = upper - lower
  const [lo, hi] = preview ?? (Array.isArray(value) ? value : [lower, upper])
  const peak = Math.max(1, ...counts.values())
  const pct = (y: number) => ((y - lower) / span) * 100 + '%'
  function save([a, b]: YearRange) {
    change(a === lower && b === upper ? undefined : [a, b])
  }
  function pointer(e: PointerEvent<HTMLDivElement>): YearRange {
    const bounds = track.current!.getBoundingClientRect()
    const x = ((e.clientX - bounds.left) / bounds.width) * span + lower
    if (!drag.current) {
      const pad = (9 * span) / bounds.width
      const side =
        x > lo + pad && x < hi - pad
          ? 'middle'
          : lo === hi && Math.abs(x - lo) < pad
            ? 'overlap'
            : x <= (hi + lo) / 2
              ? 'left'
              : 'right'
      drag.current = { a: lo, b: hi, x, side }
    }
    const start = drag.current
    const { a, b, side } = start
    if (side === 'middle') {
      const step = Math.max(lower - a, Math.min(upper - b, Math.round(x - start.x)))
      return [a + step, b + step]
    }
    const y = Math.max(lower, Math.min(upper, Math.round(x)))
    return side === 'left' || (side === 'overlap' && y < a) ? [Math.min(b, y), b] : [a, Math.max(a, y)]
  }
  return (
    <>
      {(years.length > 0 || counts.has(0) || value) && <h4>{t('出版年份')}</h4>}
      {years.length > 0 && (
        <div className="ob-year">
          <div className="between">
            <span>{lo}</span>
            {value && <button onClick={() => change(undefined)}>{t('重置')}</button>}
            <span>{hi}</span>
          </div>
          {span > 0 && (
            <div
              className="ob-hist"
              ref={track}
              title={t('拖动两端选择年份，拖动色条平移区间')}
              onPointerDown={(e) => {
                e.currentTarget.setPointerCapture(e.pointerId)
                show(pointer(e))
              }}
              onPointerMove={(e) => {
                if (drag.current) show(pointer(e))
              }}
              onPointerUp={(e) => {
                if (drag.current) {
                  save(pointer(e))
                  drag.current = null
                  show(undefined)
                }
              }}
              onLostPointerCapture={() => {
                drag.current = null
                show(undefined)
              }}
            >
              {years.map((y) => (
                <i
                  key={y}
                  style={{
                    left: pct(y),
                    width: 70 / span + '%',
                    height: Math.max(1, (36 * (counts.get(y) || 0)) / peak),
                    opacity: y >= lo && y <= hi ? 0.84 : 0.3,
                  }}
                />
              ))}
              <span className="ob-rail" />
              <span
                className="ob-rail ob-fill"
                style={{ left: pct(lo), width: (100 * (hi - lo)) / span + '%' }}
              />
              {[lo, hi].map((v, i) => (
                <button
                  key={i}
                  className="ob-knob"
                  role="slider"
                  aria-label={t(i ? '结束年份' : '起始年份')}
                  aria-valuemin={i ? lo : lower}
                  aria-valuemax={i ? upper : hi}
                  aria-valuenow={v}
                  style={{ left: pct(v) }}
                  onKeyDown={(e) => {
                    if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End'].includes(e.key))
                      return
                    e.preventDefault()
                    e.stopPropagation()
                    const n =
                      e.key === 'Home'
                        ? lower
                        : e.key === 'End'
                          ? upper
                          : v + (['ArrowLeft', 'ArrowDown'].includes(e.key) ? -1 : 1)
                    save(i ? [lo, Math.min(upper, Math.max(lo, n))] : [Math.max(lower, Math.min(hi, n)), hi])
                  }}
                />
              ))}
            </div>
          )}
        </div>
      )}
      {(counts.has(0) || value === 'unknown') && (
        <label className="ob-missing-year">
          <input
            type="checkbox"
            checked={value === 'unknown'}
            onChange={(e) => change(e.target.checked ? 'unknown' : undefined)}
          />
          {t('年份未知')} · {counts.get(0) ?? 0}
        </label>
      )}
    </>
  )
}

type GridProps = Pick<Props, 'data' | 'selected' | 'select'> & {
  works: Work[]
  filters: Filters
  mode: Layout
  section: (s: string) => void
  popup: (e: MouseEvent, book: Work) => void
  empty: ReactNode
}

function Grid({ data, works, filters, mode, selected, select, section, popup, empty }: GridProps) {
  const { settings: p, shelf, languages } = data
  const t = translator(p.locale)
  const pane = useRef<HTMLDivElement>(null),
    doc = useRef<HTMLDivElement>(null)
  const [size, resize] = useState({ width: 0, height: 0 })
  const [y, scroll] = useState(0)
  useLayoutEffect(() => {
    const measure = () => {
      resize({ width: doc.current!.clientWidth, height: pane.current!.clientHeight })
      scroll(pane.current!.scrollTop)
    }
    const observer = new ResizeObserver(measure)
    observer.observe(pane.current!)
    observer.observe(doc.current!)
    measure()
    return () => observer.disconnect()
  }, [])
  const grouped = filters.sort === 'series' && !filters.series
  const plan = useMemo(
    () => gridPlan(works, grouped, size.width, mode, p.card, p.gap),
    [works, grouped, size.width, mode, p.card, p.gap],
  )
  useLayoutEffect(() => {
    pane.current!.scrollTop = 0
    scroll(0)
  }, [filters, mode])
  useLayoutEffect(() => {
    if (!selected || !size.width) return
    const at = works.findIndex((w) => w.id === selected)
    if (at < 0) return
    const row = plan.rows.find((r) => r.start <= at && at < r.end)
    if (!row) return
    const el = pane.current!
    const bottom = row.top + plan.tileHeight + (row.label ? plan.header : 0)
    if (row.top < el.scrollTop) el.scrollTop = row.top
    else if (bottom > el.scrollTop + el.clientHeight)
      el.scrollTop = Math.max(row.top, bottom - el.clientHeight)
    scroll(el.scrollTop)
  }, [selected, plan, works, size.width])
  useEffect(() => {
    const jump = (e: KeyboardEvent) => {
      if (
        (e.key !== 'Home' && e.key !== 'End') ||
        document.querySelector('dialog[open]') ||
        (e.target as HTMLElement).closest('input,textarea,select,[contenteditable],[role=slider]')
      )
        return
      e.preventDefault()
      const el = pane.current!
      el.scrollTop = e.key === 'Home' ? 0 : el.scrollHeight
      scroll(el.scrollTop)
    }
    window.addEventListener('keydown', jump)
    return () => window.removeEventListener('keydown', jump)
  }, [])
  const viewport = visibleRows(plan.rows, y, size.height)
  function onScroll(top: number) {
    // 只在可见范围跨过行边界时重新生成卡片，滚动中的其他帧直接交给浏览器。
    const next = visibleRows(plan.rows, top, size.height)
    if (next[0] !== viewport[0] || next.at(-1) !== viewport.at(-1)) scroll(top)
  }
  const tile = (w: Work) => {
    const local = w.local.length > 0,
      star = !!shelf.books[w.id],
      read = readingNames[shelf.reading[w.id]]
    const badge = [star && '★', local && t(remote ? '服务端' : '本机'), read && t(read)]
      .filter(Boolean)
      .join(' ')
    const parts = [
      w.sub?.startsWith('合订本') && t('合订本'),
      p.author && w.author,
      p.year && w.year,
      p.showLang && w.codes.map((c) => t(languages[c] || c)).join(' / '),
      p.counts && (w.nfiles === 1 ? t('1 个远程版本') : w.nfiles + t(' 个远程版本')),
    ]
    const grid = mode === 'grid'
    const title = w.displayTitle || w.title
    return (
      <button
        className="ob-tile"
        data-id={w.id}
        key={w.id}
        title={w.title}
        aria-label={title}
        aria-expanded={selected === w.id}
        onClick={() => select(w.id)}
        onContextMenu={(e) => popup(e, w)}
      >
        {mode !== 'compact' && (
          <span className="ob-art" style={{ borderRadius: grid ? p.rad : 4 }}>
            <Cover src={w.cover} width={grid ? Math.round(plan.tileWidth) : 48} title={title} />
            {grid && p.number && w.no != null && <span className="ob-number">#{w.no}</span>}
            {grid && badge && <span className="ob-badge">{badge}</span>}
          </span>
        )}
        <span className="ob-caption">
          <strong>{title}</strong>
          {mode === 'list' && <small>{[w.series, w.fmts].filter(Boolean).join(' · ')}</small>}
        </span>
        <small>{parts.filter(Boolean).join(' · ')}</small>
        {!grid && badge && <span className="ob-badge">{badge}</span>}
      </button>
    )
  }
  return (
    <div ref={pane} className="ob-scroll" onScroll={(e) => onScroll(e.currentTarget.scrollTop)}>
      <div
        ref={doc}
        className={'ob-doc ob-' + mode}
        style={{ height: works.length ? plan.height : 'auto', '--ob-radius': p.rad + 'px' } as CSSProperties}
      >
        {!works.length
          ? empty
          : size.width > 0 &&
            viewport.map((row) => (
              <div className="ob-row" key={row.start} style={{ top: row.top }}>
                {row.label && (
                  <div className="ob-section" style={{ height: plan.header }}>
                    <button onClick={() => section(row.label)}>{row.label}</button>
                    <small>{bookCount(row.count, t)}</small>
                  </div>
                )}
                <div
                  className="ob-tiles"
                  style={{
                    height: plan.tileHeight,
                    gridTemplateColumns: 'repeat(' + plan.columns + ', minmax(0, 1fr))',
                    gap: plan.spacing,
                  }}
                >
                  {works.slice(row.start, row.end).map(tile)}
                </div>
              </div>
            ))}
      </div>
    </div>
  )
}

function Splitter({ right = false, t }: { right?: boolean; t: ReturnType<typeof translator> }) {
  const ref = useRef<HTMLDivElement>(null)
  const min = right ? 370 : 246,
    max = right ? 610 : 330
  const name = right ? '--ob-inspector-width' : '--ob-sidebar-width'
  const label = t(right ? '详情栏宽度' : '边栏宽度')
  useLayoutEffect(() => {
    const el = ref.current!
    const pane = el.parentElement!.querySelector<HTMLElement>(right ? ':scope > article' : ':scope > aside')
    if (!pane) return
    const observer = new ResizeObserver(() => el.setAttribute('aria-valuenow', String(pane.offsetWidth)))
    observer.observe(pane)
    return () => observer.disconnect()
  }, [right])
  function resize(x: number) {
    const width = right ? innerWidth - x : x
    ref.current!.parentElement!.style.setProperty(
      name,
      Math.round(Math.min(max, Math.max(min, width))) + 'px',
    )
  }
  return (
    <div
      className={'ob-divider ' + (right ? 'ob-right' : 'ob-left')}
      ref={ref}
      aria-label={label}
      title={label + ' · ' + t('双击还原')}
      tabIndex={0}
      role="separator"
      aria-orientation="vertical"
      aria-valuemin={min}
      aria-valuemax={max}
      onPointerDown={(e) => {
        if (e.button === 0) e.currentTarget.setPointerCapture(e.pointerId)
      }}
      onPointerMove={(e) => {
        if (e.currentTarget.hasPointerCapture(e.pointerId)) resize(e.clientX)
      }}
      onDoubleClick={(e) => e.currentTarget.parentElement!.style.removeProperty(name)}
      onKeyDown={(e) => {
        if (!['ArrowLeft', 'ArrowRight'].includes(e.key)) return
        e.preventDefault()
        e.stopPropagation()
        const box = e.currentTarget.getBoundingClientRect()
        resize(box.x + box.width / 2 + (e.key === 'ArrowLeft' ? -10 : 10))
      }}
    />
  )
}

// Tauri handles native drops for file imports. Keep internal reordering on
// pointer events and wait for a real drag before suppressing a normal click.
function useSeriesDrag() {
  const moved = useRef(false)
  const cancel = useRef<() => void>(() => {})
  useEffect(() => () => cancel.current(), [])
  function start(e: PointerEvent<HTMLButtonElement>, commit?: (to: number) => void) {
    if (!e.isPrimary || e.button !== 0) return
    cancel.current()
    moved.current = false
    if (!commit) return
    const button: HTMLButtonElement = e.currentTarget
    const source = button.closest<HTMLElement>('.ob-series')!
    const sidebar = source.closest<HTMLElement>('.ob-sidebar')!
    const from = Number(source.dataset.position)
    const controller = new AbortController()
    const { signal } = controller
    let target: HTMLElement | null = null
    let to = from
    let frame = 0
    function locate(x: number, y: number) {
      cancelAnimationFrame(frame)
      if (target) delete target.dataset.drop
      target = document.elementFromPoint(x, y)?.closest<HTMLElement>('.ob-series') ?? null
      to = from
      if (!target || target.parentElement !== source.parentElement) return
      const edge = sidebar.getBoundingClientRect()
      const speed = y < edge.top + 30 ? -8 : y > edge.bottom - 30 ? 8 : 0
      if (speed) {
        frame = requestAnimationFrame(() => {
          sidebar.scrollTop += speed
          locate(x, y)
        })
      }
      const box = target.getBoundingClientRect()
      const after = y > box.top + box.height / 2
      const slot = Number(target.dataset.position) + Number(after)
      to = slot > from ? slot - 1 : slot
      if (to !== from) target.dataset.drop = after ? 'after' : 'before'
    }
    function stop() {
      controller.abort()
      cancelAnimationFrame(frame)
      if (target) delete target.dataset.drop
      source.classList.remove('ob-moving')
      if (button.hasPointerCapture(e.pointerId)) button.releasePointerCapture(e.pointerId)
      cancel.current = () => {}
    }
    cancel.current = stop
    button.setPointerCapture(e.pointerId)
    button.addEventListener(
      'pointermove',
      (ev) => {
        if (ev.pointerId !== e.pointerId) return
        if (!moved.current && Math.hypot(ev.clientX - e.clientX, ev.clientY - e.clientY) < 5) return
        moved.current = true
        source.classList.add('ob-moving')
        locate(ev.clientX, ev.clientY)
      },
      { signal },
    )
    button.addEventListener(
      'pointerup',
      (ev) => {
        if (ev.pointerId !== e.pointerId) return
        if (moved.current) locate(ev.clientX, ev.clientY)
        stop()
        if (to !== from) commit(to)
      },
      { signal },
    )
    button.addEventListener('lostpointercapture', stop, { signal })
    button.addEventListener('pointercancel', stop, { signal })
    window.addEventListener('blur', stop, { signal })
    window.addEventListener(
      'keydown',
      (ev) => {
        if (ev.key === 'Escape') {
          ev.preventDefault()
          stop()
        }
      },
      { signal, capture: true },
    )
  }
  return { moved, start }
}

type Menu = 'sort' | 'manage' | 'more' | { x: number; y: number; book: Work }
export function Browser(p: Props) {
  const { works, settings, shelf, trash, languages } = p.data
  const t = translator(settings.locale)
  const [side, showSide] = useState(innerWidth > 850)
  const [menu, pop] = useState<Menu | null>(null)
  const mode = modes.find(([name]) => name === settings.layout)?.[0] || 'grid'
  const [f, set] = useState<Filters>(() => homeFilters(settings, works))
  const [seriesQuery, findSeries] = useState('')
  const [collapsed, collapse] = useState<string[]>([])
  const search = useRef<HTMLInputElement>(null)
  const history = useRef<Filters[]>([])
  const lastSearch = useRef(0)
  const index = useMemo(() => indexWorks(works, settings.seriesOrder), [works, settings.seriesOrder])
  const sorted = useMemo(
    () => ordered(works, index, f.sort, f.descending),
    [works, index, f.sort, f.descending],
  )
  const result = useMemo(() => query(sorted, index, shelf, f), [sorted, index, shelf, f])
  const notify = useRef(p.visible)
  useLayoutEffect(() => {
    notify.current = p.visible
  })
  useLayoutEffect(() => {
    notify.current(result.rows)
  }, [result.rows])
  function choose(id: number | null) {
    if (innerWidth <= 850) showSide(false)
    p.select(id)
  }
  function display(name: string) {
    if (innerWidth <= 850) showSide(false)
    p.panel(name)
  }
  function apply(next: Filters, typing = false) {
    if (JSON.stringify(f) === JSON.stringify(next)) {
      choose(null)
      return
    }
    if (!typing || performance.now() - lastSearch.current > 500 || !lastSearch.current) {
      history.current.push(f)
      if (history.current.length > 100) history.current.shift()
    }
    lastSearch.current = typing ? performance.now() : 0
    set(next)
    choose(null)
  }
  function update(patch: Partial<Filters>) {
    apply({ ...f, ...patch })
  }
  function home() {
    apply(homeFilters(settings, works))
    findSeries('')
  }
  const homeKey = JSON.stringify([
    p.homeTick,
    p.data.active,
    settings.lang,
    settings.cat,
    settings.series,
    settings.canon,
    settings.cover,
    settings.sort,
    settings.descending,
  ])
  useEffect(() => {
    set(homeFilters(settings, works))
    findSeries('')
    history.current = []
  }, [homeKey])
  function back() {
    // iOS navigation always has a parent: the library hub this shelf opened from.
    if (ios && p.selected === null && !history.current.length) return display('hub')
    if (p.selected !== null || !history.current.length) {
      p.back()
      return
    }
    set(history.current.pop()!)
    lastSearch.current = 0
  }
  function section(series: string) {
    if (series === f.series) update({ series: '' })
    else apply({ ...(result.series.has(series) ? f : all), series })
  }
  useEffect(() => {
    const afterClick = (e: Event) => {
      if (!(e.target as Element)?.closest('.ob-menu-trigger')) pop(null)
    }
    const keys = (e: KeyboardEvent) => {
      if (document.querySelector('dialog[open]')) return
      if (e.key === 'Escape' && menu) {
        e.preventDefault()
        e.stopImmediatePropagation()
        pop(null)
        return
      }
      if (!e.metaKey && !e.ctrlKey) return
      if (e.key.toLowerCase() === 'f') {
        e.preventDefault()
        search.current?.focus()
        search.current?.select()
      }
      if (e.key === '[' && p.selected === null && history.current.length) {
        e.preventDefault()
        e.stopImmediatePropagation()
        back()
      }
    }
    const series = (e: Event) => section((e as CustomEvent<string>).detail)
    window.addEventListener('omni:series', series)
    window.addEventListener('keydown', keys, true)
    window.addEventListener('click', afterClick)
    return () => {
      window.removeEventListener('omni:series', series)
      window.removeEventListener('keydown', keys, true)
      window.removeEventListener('click', afterClick)
    }
  })
  const filters: [string, Partial<Filters>][] = []
  if (f.q && (!ios || iphone)) filters.push([f.q, { q: '' }])
  if (f.shelf) filters.push([t(shelfNames[f.shelf]), { shelf: '' }])
  if (f.series) filters.push([f.series, { series: '' }])
  if (f.lang) filters.push([t(languages[f.lang] || f.lang), { lang: '' }])
  if (f.canon) filters.push([t('规范书目'), { canon: false }])
  if (f.cover) filters.push([t('有封面'), { cover: false }])
  if (f.year) filters.push([f.year === 'unknown' ? t('年份未知') : f.year.join('–'), { year: undefined }])
  for (const c of f.cats) filters.push([t(c), { cats: toggle(f.cats, c) }])
  const groups = new Map<string, string[]>()
  for (const w of index.series) {
    const fav = shelf.series[w.series] === '1'
    if (
      seriesQuery
        ? !w.series.toLowerCase().includes(seriesQuery.toLowerCase())
        : !fav && !result.series.has(w.series) && w.series !== f.series
    )
      continue
    const name = fav ? '收藏系列' : w.stype || '其他'
    if (!groups.has(name)) groups.set(name, [])
    groups.get(name)!.push(w.series)
  }
  for (const members of groups.values()) {
    members.sort((a, b) => index.ranks.get(a)! - index.ranks.get(b)!)
  }
  const drag = useSeriesDrag()
  function move(group: string, from: number, to: number) {
    const order = moveSeries(index, groups.get(group)!, from, to)
    if (order) p.saveView({ seriesOrder: order })
  }
  const context = (e: MouseEvent, book: Work) => {
    e.preventDefault()
    pop({
      x: Math.max(4, Math.min(innerWidth - 222, e.clientX)),
      y: Math.max(4, Math.min(innerHeight - 283, e.clientY)),
      book,
    })
  }
  const empty = (
    <div className="ob-empty">
      <LibraryBig size={46} />
      {works.length ? (
        <>
          <h2>{t('没有符合条件的书')}</h2>
          <button onClick={() => apply(all)}>{t('清除全部筛选')}</button>
        </>
      ) : (
        <>
          <h2>{t('书库为空')}</h2>
          <p>
            {t(
              ios
                ? '从“文件”导入 EPUB 或 PDF，也可以先导入书目数据包。'
                : '拖入 EPUB、PDF 或文件夹，也可以先导入书目数据包。',
            )}
          </p>
          <div className="line">
            <button className="primary" onClick={() => display('import')}>
              <ArrowDownToLine />
              {t('导入图书…')}
            </button>
            <button onClick={() => display('catalog')}>
              <FolderOpen />
              {t('导入书目数据包…')}
            </button>
            <button onClick={() => display('manual')}>
              <FilePlus2 />
              {t('手动导入…')}
            </button>
          </div>
        </>
      )}
    </div>
  )
  return (
    <div
      className={
        'omni-browser' +
        (side ? ' ob-side' : '') +
        (p.selected !== null ? ' ob-detail' : '') +
        (onMac ? ' ob-mac' : '')
      }
    >
      <header className="ob-toolbar" data-tauri-drag-region>
        <div className="ob-leading" data-tauri-drag-region>
          <button
            aria-label={t(side ? '隐藏边栏' : '显示边栏')}
            title={t('切换边栏')}
            onClick={() => showSide(!side)}
          >
            <PanelLeft />
          </button>
        </div>
        {!ios && (
          <button
            className="book-up"
            aria-label={t('返回上一级')}
            title={t('返回上一级')}
            onClick={() => display('hub')}
          >
            <ArrowLeft />
          </button>
        )}
        <div className="ob-capsule">
          <button
            title={t('返回')}
            aria-label={t('返回')}
            disabled={!ios && !p.canBack && p.selected === null && !history.current.length}
            data-ios-back
            onClick={back}
          >
            <ChevronLeft />
          </button>
          <button className="ob-home" title={t('首页')} aria-label={t('首页')} onClick={home}>
            <House />
          </button>
        </div>
        <strong data-tauri-drag-region className="place-path" title={p.locationName + ' · ' + p.bookName}>
          <span className="ob-loc">{p.locationName}　/　</span>
          {t(p.bookName)}
        </strong>
        <button
          className="ob-conn"
          title={t('书库连接')}
          aria-label={t('书库连接')}
          onClick={() => display('connection')}
        >
          <ServerIcon />
          {remote && t('服务端')}
        </button>
        {remote && !iphone && (
          <button title={t('刷新书库')} aria-label={t('刷新书库')} onClick={() => display('refresh')}>
            <RefreshIcon />
          </button>
        )}
        <div className="ob-drag" data-tauri-drag-region />
        <div className="ob-capsule ob-views">
          {modes.map(([name, title, Icon]) => (
            <button
              key={name}
              title={t(title)}
              aria-label={t(title)}
              aria-pressed={mode === name}
              onClick={() => p.saveView({ layout: name })}
            >
              <Icon />
            </button>
          ))}
        </div>
        <div className="ob-anchor ob-sort">
          <button
            className="ob-menu-trigger"
            aria-label={t('排序方式')}
            title={t('排序') + ' · ' + t(sortNames[f.sort])}
            aria-expanded={menu === 'sort'}
            onClick={() => pop(menu === 'sort' ? null : 'sort')}
          >
            {f.descending ? <ArrowDown /> : <ArrowUp />}
            <ChevronDown />
          </button>
          {menu === 'sort' && (
            <div className="ob-menu">
              {Object.entries(sortNames).map(([kind, name]) => (
                <button key={kind} onClick={() => update({ sort: kind })}>
                  {f.sort === kind ? <Check /> : <span />}
                  {t(name)}
                </button>
              ))}
              <hr />
              <button onClick={() => update({ descending: !f.descending })}>
                {t(f.descending ? '切换为升序' : '切换为降序')}
              </button>
            </div>
          )}
        </div>
        <div className="ob-capsule ob-tools">
          <div className="ob-anchor">
            <button
              className="ob-menu-trigger"
              title={t('书目管理')}
              aria-label={t('书目管理')}
              aria-expanded={menu === 'manage'}
              onClick={() => pop(menu === 'manage' ? null : 'manage')}
            >
              <BookMarked />
            </button>
            {menu === 'manage' && (
              <div className="ob-menu">
                <button onClick={() => display('hub')}>{t('管理书库与索引…')}</button>
                <button onClick={() => display('manual')}>{t('手动导入…')}</button>
                {!ios && <button onClick={() => display('folder')}>{t('导入文件夹…')}</button>}
                <button disabled={!result.rows.length} onClick={() => display('batch')}>
                  {t('批量刮削…')}
                </button>
                <hr />
                <button onClick={() => display('catalog')}>{t('书目数据包…')}</button>
                <button onClick={() => display('sources')}>{t('管理下载源…')}</button>
                <button onClick={() => display('zlibrary')}>{t('Z-Library 设置…')}</button>
                <button onClick={() => display('database')}>{t('数据库管理…')}</button>
              </div>
            )}
          </div>
          <button
            title={t('导入图书…') + ' ' + key + 'O'}
            aria-label={t('本地导入')}
            onClick={() => display('import')}
          >
            <ArrowDownToLine />
          </button>
          <button
            title={t('下载中心') + ' ' + key + 'J'}
            aria-label={t('下载中心')}
            onClick={() => display('jobs')}
          >
            <CircleArrowDown />
            {p.active > 0 && <sup>{p.active}</sup>}
          </button>
          <button
            title={t('书库设置') + ' ' + key + ','}
            aria-label={t('书库设置')}
            onClick={() => display('settings')}
          >
            <Settings />
          </button>
        </div>
        {ios && (
          <div className="ob-capsule ob-compact">
            {!iphone && (
              <button aria-label={t('本地导入')} onClick={() => display('import')}>
                <ArrowDownToLine />
              </button>
            )}
            <div className="ob-anchor">
              <button
                className="ob-menu-trigger"
                aria-label={t('更多')}
                aria-expanded={menu === 'more'}
                onClick={() => pop(menu === 'more' ? null : 'more')}
              >
                <Ellipsis />
                {p.active > 0 && <sup>{p.active}</sup>}
              </button>
              {menu === 'more' && (
                <div className="ob-menu">
                  {iphone && (
                    <>
                      <button onClick={() => display('import')}>
                        <ArrowDownToLine />
                        {t('本地导入')}
                      </button>
                      {remote && (
                        <button onClick={() => display('refresh')}>
                          <RefreshIcon />
                          {t('刷新书库')}
                        </button>
                      )}
                      <hr />
                    </>
                  )}
                  {modes.map(([name, title]) => (
                    <button key={name} onClick={() => p.saveView({ layout: name })}>
                      {mode === name ? <Check /> : <span />}
                      {t(title)}
                    </button>
                  ))}
                  <hr />
                  {Object.entries(sortNames).map(([kind, name]) => (
                    <button key={kind} onClick={() => update({ sort: kind })}>
                      {f.sort === kind ? <Check /> : <span />}
                      {t(name)}
                    </button>
                  ))}
                  <button onClick={() => update({ descending: !f.descending })}>
                    <span />
                    {t(f.descending ? '切换为升序' : '切换为降序')}
                  </button>
                  <hr />
                  <button onClick={() => display('jobs')}>
                    <span />
                    {t('下载中心')}
                    {p.active > 0 && ' · ' + p.active}
                  </button>
                  <button onClick={() => display('connection')}>
                    <span />
                    {t('书库连接')}
                  </button>
                  <button onClick={() => display('hub')}>
                    <span />
                    {t('管理书库与索引…')}
                  </button>
                  <button onClick={() => display('manual')}>
                    <span />
                    {t('手动导入…')}
                  </button>
                  <button disabled={!result.rows.length} onClick={() => display('batch')}>
                    <span />
                    {t('批量刮削…')}
                  </button>
                  <button onClick={() => display('catalog')}>
                    <span />
                    {t('书目数据包…')}
                  </button>
                  <button onClick={() => display('sources')}>
                    <span />
                    {t('管理下载源…')}
                  </button>
                  <button onClick={() => display('zlibrary')}>
                    <span />
                    {t('Z-Library 设置…')}
                  </button>
                  <button onClick={() => display('database')}>
                    <span />
                    {t('数据库管理…')}
                  </button>
                  <button onClick={() => display('settings')}>
                    <span />
                    {t('书库设置')}
                  </button>
                </div>
              )}
            </div>
          </div>
        )}
        <ToolbarSearch
          className="ob-search"
          inputRef={search}
          label={t('书名、作者或系列')}
          value={f.q}
          change={(q) => apply({ ...f, q }, true)}
        />
      </header>
      {side && (
        <>
          <button className="ob-backdrop" onClick={() => showSide(false)} aria-label={t('收起边栏')} />
          <aside className="ob-sidebar">
            <button
              className="ob-shelf hub-entry"
              title={t('打开媒体库')}
              aria-label={t('媒体库')}
              onClick={() => display('hub')}
            >
              <LibraryBig />
              <span>{t('媒体库')}</span>
              <em>›</em>
            </button>
            {p.lock && (
              <button className="ob-shelf" onClick={p.lock}>
                <LockKeyhole />
                {t('立即锁定')}
              </button>
            )}
            <h4>{t('书架')}</h4>
            {shelves.map(([id, Icon]) => (
              <button
                key={id}
                className="ob-shelf"
                aria-current={id === f.shelf && (id || !filters.length) ? 'page' : undefined}
                onClick={() => apply({ ...all, shelf: id === f.shelf ? '' : id })}
              >
                <Icon fill={id === 'books' ? 'currentColor' : 'none'} />
                {t(shelfNames[id])}
                <em>{result.shelves.get(id) ?? 0}</em>
              </button>
            ))}
            <button className="ob-shelf" onClick={() => display('trash')}>
              <Trash2 />
              {t('书库回收站')}
              <em>{trash.length}</em>
            </button>
            <hr />
            <h4>{t('类别')}</h4>
            <div className="ob-cats">
              {index.categories.map((c) => (
                <button
                  key={c}
                  aria-pressed={f.cats.includes(c)}
                  onClick={() => update({ cats: toggle(f.cats, c) })}
                >
                  {f.cats.includes(c) && <Check />}
                  <span>{t(c)}</span>
                  <em>{result.categories.get(c) ?? 0}</em>
                </button>
              ))}
            </div>
            <label>
              <input type="checkbox" checked={f.canon} onChange={() => update({ canon: !f.canon })} />
              {t('规范书目')}
            </label>
            <label>
              <input type="checkbox" checked={f.cover} onChange={() => update({ cover: !f.cover })} />
              {t('仅有封面')}
            </label>
            <label>
              {t('语言')}
              <select
                aria-label={t('语言筛选')}
                value={f.lang}
                onChange={(e) => update({ lang: e.target.value })}
              >
                <option value="">{t('全部语言')}</option>
                {Object.entries(languages)
                  .filter(([c]) => c === f.lang || result.languages.has(c))
                  .map(([c, name]) => (
                    <option key={c} value={c}>
                      {t(name)} · {result.languages.get(c) ?? 0}
                    </option>
                  ))}
              </select>
            </label>
            <YearBar
              t={t}
              value={f.year}
              years={index.years}
              counts={result.dates}
              change={(year) => update({ year })}
            />
            <hr />
            <h4 className="ob-series-heading">
              {t('系列')}
              {!!settings.seriesOrder.length && (
                <button
                  title={t('恢复默认系列顺序')}
                  aria-label={t('恢复默认系列顺序')}
                  onClick={() => p.saveView({ seriesOrder: [] })}
                >
                  <RotateCcw />
                  {t('恢复默认')}
                </button>
              )}
            </h4>
            <input
              type="search"
              aria-label={t('查找系列')}
              value={seriesQuery}
              placeholder={t('查找系列')}
              onChange={(e) => findSeries(e.target.value)}
            />
            {[...groups.keys()]
              .sort((a, b) => Number(b === '收藏系列') - Number(a === '收藏系列'))
              .map((group) => {
                const open = !!seriesQuery || !collapsed.includes(group)
                return (
                  <div key={group}>
                    <button
                      className="ob-shelf ob-fold"
                      aria-expanded={open}
                      onClick={() => {
                        findSeries('')
                        collapse(open ? [...collapsed, group] : collapsed.filter((c) => c !== group))
                      }}
                    >
                      {open ? <ChevronDown /> : <ChevronRight />}
                      {t(group)}
                    </button>
                    {open &&
                      groups.get(group)!.map((s, i, list) => {
                        const fav = !!shelf.series[s]
                        return (
                          <div
                            className="ob-series"
                            data-position={i}
                            key={s}
                            aria-current={s === f.series ? 'page' : undefined}
                          >
                            <button
                              title={
                                list.length > 1 ? t('拖动调整系列顺序，也可使用 Alt + ↑ / ↓') : undefined
                              }
                              aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown"
                              onPointerDown={(e) =>
                                drag.start(e, list.length > 1 ? (to) => move(group, i, to) : undefined)
                              }
                              onClick={(e) => {
                                if (!e.detail || !drag.moved.current) section(s)
                              }}
                              onKeyDown={(e) => {
                                if (!e.altKey || !['ArrowUp', 'ArrowDown'].includes(e.key)) return
                                e.preventDefault()
                                move(group, i, i + (e.key === 'ArrowUp' ? -1 : 1))
                              }}
                            >
                              <span>{s}</span>
                              <em>{result.series.get(s) ?? 0}</em>
                            </button>
                            <button
                              title={t(fav ? '取消收藏系列' : '收藏系列')}
                              aria-label={t(fav ? '取消收藏系列 ' : '收藏系列 ') + s}
                              onClick={() => p.mark('series', s, fav ? '' : '1')}
                            >
                              <Star fill={fav ? 'currentColor' : 'none'} />
                            </button>
                          </div>
                        )
                      })}
                  </div>
                )
              })}
          </aside>
        </>
      )}
      <main className="ob-main">
        <div className="ob-bar" data-empty={!filters.length && !(f.q && result.matches > result.rows.length)}>
          <div className="ob-chips">
            {f.q && result.matches > result.rows.length && (
              <button className="primary" onClick={() => apply({ ...all, q: f.q })}>
                {t('全库搜索')} · {bookCount(result.matches, t)}
              </button>
            )}
            {filters.map(([s, partial], i) => (
              <button key={i} aria-label={t('移除筛选 ') + s} onClick={() => update(partial)}>
                {s}
                <X />
              </button>
            ))}
          </div>
          {(filters.length > (iphone && f.q ? 1 : 0) || (!ios && !!f.q)) && (
            <button onClick={() => apply(all)}>{t('清除全部')}</button>
          )}
          <span aria-live="polite">{bookCount(result.rows.length, t)}</span>
        </div>
        <Grid
          data={p.data}
          works={result.rows}
          filters={f}
          mode={mode}
          selected={p.selected}
          select={choose}
          section={section}
          popup={context}
          empty={empty}
        />
      </main>
      {side && <Splitter t={t} />}
      {p.children}
      {p.selected !== null && <Splitter t={t} right />}
      {menu && typeof menu === 'object' && (
        <div className="ob-menu ob-context" style={{ left: menu.x, top: menu.y }}>
          <button onClick={() => choose(menu.book.id)}>{t('查看详情')}</button>
          <button onClick={() => p.edit(menu.book)}>{t('编辑信息与刮削…')}</button>
          {p.addVersion && <button onClick={() => p.addVersion?.(menu.book)}>{t('添加本机版本…')}</button>}
          <button onClick={() => p.mark('books', String(menu.book.id), shelf.books[menu.book.id] ? '' : '1')}>
            {t(shelf.books[menu.book.id] ? '取消收藏' : '收藏')}
          </button>
          <hr />
          {Object.entries(readingNames).map(([k, label]) => (
            <button key={k} onClick={() => p.mark('reading', String(menu.book.id), k)}>
              {t(label)}
            </button>
          ))}
          <button onClick={() => p.mark('reading', String(menu.book.id), '')}>{t('清除阅读标记')}</button>
          <hr />
          <button onClick={() => p.copyLink(menu.book.id)}>{t('复制作品链接')}</button>
        </div>
      )}
    </div>
  )
}
