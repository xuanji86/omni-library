import { FilmPackages } from './FilmPackages'
import { ToolbarSearch } from './ToolbarSearch'
import { PlaybackSlot, useTransport } from './Playback'
import { MediaManager, type Manager } from './MediaManager'
import { CloudFile } from './Pairing'
import { hasActor, filmFacets, FilmFilters, FilterChips, type Filters as FilmSelection } from './FilmFilters'
import type { MovieJob } from './MovieBatch'
import { CoverSwitch, MovieDetails, type Details } from './MovieCandidates'

import { Password, LocalSettings, PrivateArt, PrivateDetail, usePrivate, type PrivateItem } from './Private'
import { macPlayer, VideoButton } from './Cinema'
import { Audiobook } from './Audiobook'
import { lazy, Suspense, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { useNativeAudio } from './NativeAudio'
import { invoke } from '@tauri-apps/api/core'
import {
  Archive,
  BookOpen,
  Check,
  ChevronRight,
  CirclePlay,
  Clapperboard,
  Download,
  Folder,
  Ellipsis,
  Headphones,
  Images,
  LayoutGrid,
  LibraryBig,
  LockKeyhole,
  List,
  Music,
  Pencil,
  Plus,
  RefreshCw,
  Rss,
  ScanSearch,
  Settings2,
  Star,
  Tv,
  X,
} from 'lucide-react'
import { useApi, usePlace, useReturn, confirm, open, save, size, type Snapshot } from './api'
import {
  apple,
  desktop,
  ios,
  iphone,
  mediaFile,
  mediaURL,
  remote,
  stream,
  forgetFiles,
  picked,
} from './connection'
import { Cover, Modal, ToolbarNavigation, useLibrarySidebar } from './ui'
import { gridPlan, visibleRows } from './query'
import { translator } from './i18n'
import './hub.css'

const Actor = lazy(() => import('./Actor'))
const MovieLookup = lazy(() => import('./MovieLookup'))
const MovieBatch = lazy(() => import('./MovieBatch'))
export type BookRoute = { id: string; name: string; url?: string; focus?: number }
export const kinds = {
  book: ['电子书', BookOpen],
  movie: ['电影', Clapperboard],
  episode: ['剧集', Tv],
  music: ['音乐', Music],
  audiobook: ['有声书', Headphones],
  comic: ['漫画', Images],
  index: ['订阅索引', Rss],
} as const
export type Kind = keyof typeof kinds
export const types = Object.keys(kinds) as Kind[]
export type Shelf = {
  count?: number
  id: string
  kind: Kind
  name: string
  archived: boolean
  hidden?: boolean
  seq?: number
  paused?: boolean
  online?: boolean
  pairedCatalog?: boolean
  catalog?: boolean
  rollback?: boolean
}
export type Asset = {
  preferred?: boolean
  cloudOnly?: boolean
  chapter?: string
  chapterNumber?: number
  chapterTitle?: string
  id: string
  ext: string
  bytes: number
  label: string
  managed: boolean
  position: number
  sha: string
}
export type Item = {
  tags?: string[]
  details?: Details
  orientation?: 'poster' | 'wide'
  resume?: string
  finished?: boolean
  id: string
  library: string
  title: string
  creator: string
  collection: string
  year?: number
  season?: number
  number?: number
  cover?: string
  catalogVersions?: Pick<Asset, 'label' | 'ext' | 'bytes' | 'sha'>[]
  sourceMissing?: boolean
  matches?: { id: string; library: string }[]
  assets: Asset[]
  star: boolean
  archived?: boolean
  search?: string
  isbn?: string
  sha?: string
  rights?: string
  language?: string
  format?: string
  bytes?: number
}
export type Data = { libraries: Shelf[]; items: Item[] }
type Preview = {
  id: string
  seq: number
  digest: string
  name: string
  count: number
  added: number
  changed: number
  removed: number
  sample: string[]
  previous?: number
}
const hidden = 'private'
type SecretRow = {
  id: string
  library: typeof hidden
  title: string
  series: string
  privateFile: PrivateItem
}
type Row = (Item & { series: string }) | SecretRow
const idOf = (w: Pick<Item, 'id' | 'library'>) => w.library + ':' + w.id
const audio = (kind: Kind) => kind === 'music' || kind === 'audiobook'
const ext = (kind: Kind) =>
  audio(kind)
    ? ['mp3', 'm4a', 'flac', 'wav', 'aac', 'opus', 'ogg', 'm4b']
    : kind === 'comic'
      ? ['pdf', 'cbz', 'cbr']
      : ['mp4', 'mkv', 'mov', 'webm', 'm4v', 'avi']
const basename = (path: string) =>
  path
    .split(/[\\/]/)
    .pop()!
    .replace(/\.[^.]+$/, '')
const episode = (title: string) => title.match(/\bS(\d{1,3})E(\d{1,4})\b/i)
const compare = new Intl.Collator(undefined, { numeric: true })
type T = (key: string) => string
const labelFor = (k: Kind) =>
  audio(k) ? (k === 'music' ? '专辑' : '书名') : k === 'episode' ? '剧名' : '系列'
const creatorFor = (k: Kind) =>
  k === 'music' ? '艺术家' : k === 'audiobook' ? '朗读者' : k === 'movie' || k === 'episode' ? '导演' : '作者'
const numberFor = (k: Kind) =>
  k === 'music' ? '曲序' : k === 'episode' ? '集数' : k === 'audiobook' ? '章节' : '卷号'
// A decrypted file is only classified for display. Its id is never a
// normal library id and cannot be used by the index or public book routes.
export function privateKind(f: PrivateItem): Kind | undefined {
  if (f.kind === 'video') return episode(f.title) ? 'episode' : 'movie'
  if (f.kind === 'audio') return f.ext === 'm4b' ? 'audiobook' : 'music'
  if (['epub', 'pdf', 'mobi', 'azw3', 'txt'].includes(f.ext)) return 'book'
  if (['cbz', 'cbr'].includes(f.ext)) return 'comic'
}
const clock = (n: number) => [Math.floor(n / 60), String(n % 60).padStart(2, '0')].join(':')
function Art({ w, shelf, big = false }: { w: Item; shelf: Shelf; big?: boolean }) {
  const Icon = kinds[shelf.kind][1]
  const tone = Array.from(w.collection + w.title).reduce((n, c) => (n * 31 + c.charCodeAt(0)) % 360, 0)
  return w.cover ? (
    <Cover
      src={w.cover}
      scope={shelf.kind === 'book' ? shelf.id : macPlayer && !remote ? 'media:' + shelf.id : 'main'}
      width={big || w.orientation === 'wide' ? 320 : 165}
      title={w.title}
    />
  ) : (
    <span className={'mh-art ' + shelf.kind} style={{ '--tone': tone } as React.CSSProperties}>
      <Icon size={big ? 48 : 29} />
      <b>{w.title}</b>
    </span>
  )
}
function Wall({
  items,
  heading,
  shelves,
  square,
  compact,
  selected,
  choose,
  enter,
  menu,
  view,
}: {
  view: HubView
  items: Row[]
  heading: string
  shelves: Map<string, Shelf>
  square: boolean
  compact: boolean
  selected?: string
  choose: (w: Row) => void
  menu: (shelf: Shelf, item: Item) => void
  enter: (w: Row) => void
}) {
  const t = translator(document.documentElement.lang === 'en' ? 'en' : 'zh')
  const pane = useRef<HTMLDivElement>(null)
  const [bounds, measure] = useState([0, 0])
  const [top, scroll] = useState(view.scroll)
  const initialScroll = useRef(view.scroll)
  useLayoutEffect(() => {
    if (pane.current && bounds[0] && initialScroll.current) {
      pane.current.scrollTop = initialScroll.current
      initialScroll.current = 0
    }
  }, [bounds])
  useLayoutEffect(() => {
    const el = pane.current!
    const resize = new ResizeObserver(([e]) => measure([e.contentRect.width, e.contentRect.height]))
    resize.observe(el)
    return () => resize.disconnect()
  }, [])
  const plan = useMemo(() => {
    const grouped = !apple || items.some((w) => w.series !== heading)
    return gridPlan(items, grouped, bounds[0], compact ? 'list' : 'grid', 144, 24, square ? 1 : 1.5)
  }, [items, bounds, compact, square, heading])
  return (
    <div
      ref={pane}
      className="ob-scroll"
      onScroll={(e) => {
        view.scroll = e.currentTarget.scrollTop
        scroll(view.scroll)
      }}
    >
      <div className={'ob-doc ' + (compact ? 'ob-list' : 'ob-grid')} style={{ height: plan.height }}>
        {bounds[0] > 0 &&
          visibleRows(plan.rows, top, bounds[1]).map((r) => (
            <div className="ob-row" key={r.start} style={{ top: r.top }}>
              {r.label && (
                <div className="ob-section" style={{ height: plan.header }}>
                  <strong>{r.label}</strong>
                  <small>{r.count}</small>
                </div>
              )}
              <div
                className="ob-tiles"
                style={{
                  height: r.height ?? plan.tileHeight,
                  // Keep the measured width and virtual row height in sync during a pane resize.
                  gridTemplateColumns: compact
                    ? 'minmax(0,1fr)'
                    : `repeat(${plan.columns},${plan.tileWidth}px)`,
                  gap: plan.spacing,
                }}
              >
                {items.slice(r.start, r.end).map((w) => {
                  const secret = 'privateFile' in w
                  const shelf = shelves.get(w.library)!
                  const name = secret ? t('加密存储区') : shelf.name
                  const chapters =
                    !secret && shelf.kind === 'audiobook' ? new Set(w.assets.map((a) => a.chapter)).size : 0
                  const resumeTitle =
                    ios && !secret && !shelf.hidden && shelf.kind === 'audiobook' && w.resume && !w.finished
                      ? w.assets.find((a) => a.id === w.resume)?.chapterTitle?.trim()
                      : undefined
                  return (
                    <button
                      key={idOf(w)}
                      className="ob-tile"
                      style={
                        !compact && !secret && w.orientation === 'wide'
                          ? { gridColumn: 'span ' + Math.min(plan.columns, 2) }
                          : undefined
                      }
                      aria-label={w.title}
                      title={w.title + ' · ' + name}
                      aria-expanded={selected === idOf(w)}
                      onClick={() => choose(w)}
                      onContextMenu={(e) => {
                        if (!secret && !shelf.catalog && !['book', 'index'].includes(shelf.kind)) {
                          e.preventDefault()
                          menu(shelf, w)
                        }
                      }}
                      onDoubleClick={() => enter(w)}
                    >
                      <span
                        className={
                          'ob-art' +
                          (square ? ' mh-square' : '') +
                          (!secret && w.orientation === 'wide' ? ' full-jacket' : '')
                        }
                      >
                        {secret ? <PrivateArt file={w.privateFile} /> : <Art w={w} shelf={shelf} />}
                        {secret || shelf.hidden ? (
                          <LockKeyhole className="mh-star" />
                        ) : (
                          w.star && <Star className="mh-star" fill="currentColor" />
                        )}
                      </span>
                      <span className="ob-caption">
                        <strong>{secret ? basename(w.title) || w.title : w.title}</strong>
                        <small>
                          {secret
                            ? w.privateFile.ext.toUpperCase() + ' · ' + size(w.privateFile.bytes)
                            : shelf.catalog
                              ? (w.sourceMissing ? '来源已移除' : '仅目录') + (w.year ? ' · ' + w.year : '')
                              : shelf.kind === 'audiobook'
                                ? resumeTitle ||
                                  [
                                    chapters +
                                      ' ' +
                                      (document.documentElement.lang === 'en' && chapters !== 1
                                        ? 'Chapters'
                                        : t('章节')),
                                    w.creator,
                                  ]
                                    .filter(Boolean)
                                    .join(' · ')
                                : [w.creator, w.year].filter(Boolean).join(' · ') || shelf.name}
                        </small>
                      </span>
                    </button>
                  )
                })}
              </div>
            </div>
          ))}
      </div>
    </div>
  )
}

function Player({
  file,
  kind,
  lib,
  t,
  notify,
  progress,
}: {
  progress: (value: number) => void
  file: Asset
  kind: Kind
  lib: string
  t: T
  notify: (s: string) => void
}) {
  const api = useApi()
  const location = usePlace()
  const native = useNativeAudio(t)
  const [url, setURL] = useState('')
  const playhead = useRef<HTMLMediaElement | null>(null)
  const [error, fail] = useState(false)
  const last = useRef(file.position)
  const transport = useTransport()
  function record(second: number) {
    const position = Math.max(0, Math.floor(second))
    if (!Number.isFinite(position) || position === last.current) return
    last.current = position
    void transport
      .save(async () => {
        await api('media', { action: 'progress', id: file.id, shelf: lib, position })
        progress(position)
      })
      .catch((e) => notify(String(e)))
  }
  useLayoutEffect(
    () => () => {
      const player = playhead.current
      if (player && player.readyState > 0 && !player.ended) record(player.currentTime)
    },
    [],
  )
  async function start() {
    try {
      fail(false)
      if (ios) {
        transport.start()
        setURL(mediaURL(location, file, transport.secret))
      } else if (desktop)
        native.start(
          file,
          file.position,
          record,
          () => record(0),
          () => fail(true),
        )
      else {
        transport.start()
        const src = await stream(file.id)
        if (transport.attached || transport.dock.isConnected) setURL(src)
      }
    } catch (e) {
      transport.end()
      notify(String(e))
    }
  }
  const Tag = audio(kind) ? 'audio' : 'video'
  return (
    <>
      {native.controls ??
        (!url ? (
          <button className="primary" onClick={start}>
            <CirclePlay />
            {file.position ? t('继续播放') + ' · ' + clock(file.position) : t('播放')}
          </button>
        ) : (
          <Tag
            ref={(node) => {
              playhead.current = node
            }}
            src={url}
            controls
            autoPlay
            preload="metadata"
            playsInline
            onLoadedMetadata={(e) => {
              if (file.position && file.position < e.currentTarget.duration)
                e.currentTarget.currentTime = file.position
            }}
            onTimeUpdate={(e) => {
              if (Math.abs(e.currentTarget.currentTime - last.current) >= 5)
                record(e.currentTarget.currentTime)
            }}
            onSeeked={(e) => record(e.currentTarget.currentTime)}
            onPause={(e) => record(e.currentTarget.currentTime)}
            onEnded={() => {
              record(0)
              transport.end()
            }}
            onPlay={() => transport.start()}
            onError={() => {
              transport.end()
              fail(true)
            }}
          />
        ))}
      {error && <p role="alert">{t('当前解码器不支持此文件，或文件已移动。请用系统应用打开。')}</p>}
    </>
  )
}

type Dialog = 'create' | 'edit' | 'rename' | 'import' | 'version' | 'index' | 'publish' | 'archive'
export type HubView = {
  focus?: string
  films?: FilmSelection
  shelf: string
  kind: Kind | ''
  query: string
  compact: boolean
  favorites: boolean
  scroll: number
}
export function Hub({
  place,
  paired,
  category,
  back,
  openBook,
  openFilm,
  view,
}: {
  place: string
  paired?: boolean
  category: Kind | ''
  back: () => void
  openBook: (route: BookRoute) => void
  openFilm: (w: Pick<Item, 'id' | 'library'>, k: Kind) => void
  view: HubView
}) {
  const t = translator(document.documentElement.lang === 'en' ? 'en' : 'zh')
  const location = usePlace(),
    api = useApi()
  const [batch, showBatch] = useState<{ jobs: MovieJob[]; auto: boolean }>()
  const [data, set] = useState<Data>({ libraries: [], items: [] })
  const vault = usePrivate()
  const unlocked = vault.unlocked
  const [side, sidebar] = useLibrarySidebar()
  const [more, showMore] = useState(false)
  const [shelf, filter] = useState(view.shelf),
    [kind, byKind] = useState<Kind | ''>(category || view.kind),
    [favorites, starred] = useState(view.favorites)
  const [query, search] = useState(view.query),
    [compact, layout] = useState(view.compact)
  const [actor, person] = useState<{ actor: string; origin: Item }>()
  const [selected, select] = useState(() => view.focus || ''),
    [asset, version] = useState(''),
    [modal, show] = useState<Dialog>()
  const [busy, lock] = useState(false),
    [error, warn] = useState(''),
    [status, report] = useState(''),
    [loading, load] = useState(true)
  const [newKind, type] = useState<Kind>('book'),
    [paths, pick] = useState<string[]>([]),
    [copy, manage] = useState(false)
  const [preview, review] = useState<Preview>(),
    [url, address] = useState(''),
    [refreshID, checking] = useState('')
  const [publishable, entries] = useState<{ title: string; hash: string; info: string }[]>([])
  const [publishSet, check] = useState<Set<string>>(new Set())
  const shelves = useMemo(() => new Map(data.libraries.map((l) => [l.id, l])), [data])
  const scopedShelves = category ? data.libraries.filter((l) => !l.archived && l.kind === category) : []
  const current =
    shelves.get(shelf) ??
    (scopedShelves.length === 1 && !favorites && category !== 'index' ? scopedShelves[0] : undefined)
  const [packages, showPackages] = useState(false)
  const media = current && !current.catalog && current.kind !== 'book' && current.kind !== 'index'
  const [films, pickFilms] = useState<FilmSelection>(view.films || {})
  const filtering = Object.keys(films).length > 0
  const filmPage = ['movie', 'episode'].includes(current?.kind || kind)
  const baseItems = useMemo(() => {
    const words = query.trim().toLowerCase().split(/\s+/)
    return data.items
      .filter((w) => {
        const lib = shelves.get(w.library)!
        if (
          w.archived ||
          (shelf && w.library !== shelf) ||
          (kind && kind !== lib.kind) ||
          (favorites && !w.star)
        )
          return false
        const text = [
          w.title,
          w.creator,
          w.collection,
          w.year,
          w.search,
          ...Object.values(w.details ?? {}),
          ...(w.tags || []),
          w.isbn,
          lib.name,
          w.sha,
          ...w.assets.map((f) => f.sha + ' ' + (f.chapterTitle || '')),
        ]
          .join(' ')
          .toLowerCase()
        return words.every((word) => text.includes(word))
      })
      .map((w) => ({ ...w, series: shelf ? w.collection || current!.name : shelves.get(w.library)!.name }))
      .sort(
        (a, b) =>
          compare.compare(a.series, b.series) ||
          (a.season || 0) - (b.season || 0) ||
          (a.number || 0) - (b.number || 0) ||
          compare.compare(a.title, b.title),
      )
  }, [data, shelves, shelf, kind, favorites, query, current])
  const facets = useMemo(
    () => (filmPage ? filmFacets(baseItems, films) : undefined),
    [baseItems, films, filmPage],
  )
  const items = facets?.visible ?? baseItems
  function applyFilms(v: FilmSelection) {
    view.scroll = 0
    view.films = v
    pickFilms(v)
    select('')
    version('')
  }
  const inPrivate = unlocked && shelf === hidden
  // Never add these rows to data.items: regular actions can publish, export
  // and cache their inputs. Merge only for rendering and local search.
  const privateName = t('加密存储区')
  const privateRows = useMemo<SecretRow[]>(() => {
    if (filtering || !vault.files || favorites || (shelf && shelf !== hidden)) return []
    const words = query.trim().toLowerCase().split(/\s+/)
    return vault.files
      .flatMap((f): SecretRow[] => {
        const type = privateKind(f)
        if (kind && kind !== type) return []
        const label = t(type ? kinds[type][0] : '其他文件')
        const text = [f.title, privateName, label].join(' ').toLowerCase()
        if (!words.every((w) => text.includes(w))) return []
        return [
          {
            id: f.id,
            library: hidden,
            title: f.title,
            series: inPrivate ? label : privateName,
            privateFile: f,
          },
        ]
      })
      .sort((a, b) => compare.compare(a.series, b.series) || compare.compare(a.title, b.title))
  }, [vault.files, shelf, favorites, kind, query, privateName, inPrivate, t, filtering])
  const wall = privateRows.length ? [...privateRows, ...items] : items
  const privateFile = privateRows.find((w) => idOf(w) === selected)?.privateFile
  const work = items.find((w) => idOf(w) === selected)
  const lib = work ? shelves.get(work.library) : undefined
  const [extensions, manageExtensions] = useState(false)
  const [prompt, authorize] = useState<{ then: () => void }>()
  const sequence = useRef(0)
  const local = macPlayer && !remote
  const [autoVideo, auto] = useState('')
  const matches = useMemo(() => {
    if (!work?.catalogVersions?.length) return []
    const hashes = new Set(work.catalogVersions.map((v) => v.sha))
    return data.items.flatMap((w) => {
      const shelf = shelves.get(w.library)
      if (w.archived || !shelf || shelf.hidden || shelf.kind !== lib?.kind) return []
      return w.assets.filter((f) => hashes.has(f.sha)).map((file) => ({ w, file, name: shelf.name }))
    })
  }, [data.items, work, shelves, lib])
  const [manager, panel] = useState<Manager>()
  useLayoutEffect(() => {
    if (!unlocked) panel(undefined)
  }, [unlocked])
  const spoken = lib?.kind === 'audiobook'
  const file = work?.assets.find((f) => f.id === (asset || work.resume)) || work?.assets[0]
  function bookmark(id: string, position: number, next?: string, finished = false) {
    set((prev) => ({
      ...prev,
      items: prev.items.map((w) =>
        w.id !== work?.id || w.library !== work.library
          ? w
          : {
              ...w,
              resume: next || id,
              finished,
              assets: w.assets.map((a) =>
                a.id === id ? { ...a, position } : a.id === next ? { ...a, position: 0 } : a,
              ),
            },
      ),
    }))
  }
  const shownKind = current?.kind || kind
  const canBatch = local && !inPrivate && (!shownKind || shownKind === 'movie' || shownKind === 'episode')
  const movieJobs = useMemo(
    () =>
      canBatch
        ? items.flatMap((w) => {
            const kind = shelves.get(w.library)?.kind
            if (!w.assets.length || (kind !== 'movie' && kind !== 'episode')) return []
            return [{ title: w.title, asset: w.assets[0].id, alternates: w.assets.slice(1).map((v) => v.id) }]
          })
        : [],
    [canBatch, items, shelves],
  )
  const reload = async () => {
    const id = ++sequence.current
    const result = await api<Data>('libraries', { action: 'browse', kind: category || undefined })
    if (id !== sequence.current) return result
    if (category) {
      const ids = new Set(result.libraries.filter((l) => l.kind === category).map((l) => l.id))
      set({
        libraries: result.libraries,
        items: result.items.filter((w) => ids.has(w.library)),
      })
      if (view.shelf && !ids.has(view.shelf)) filter('')
    } else set(result)
    load(false)
    return result
  }
  const previousUnlock = useRef(unlocked)
  useEffect(() => {
    Object.assign(view, { shelf, kind, query, compact, favorites })
  }, [view, shelf, kind, query, compact, favorites])
  useEffect(() => {
    let live = true
    delete view.focus
    const justUnlocked = unlocked && !previousUnlock.current
    previousUnlock.current = unlocked
    if (prompt || active.current) return
    const request = reload()
    const id = sequence.current
    void request
      .then((result) => {
        if (live && id === sequence.current && justUnlocked && !category) {
          const first = result.libraries.find((l) => l.hidden && !l.archived)
          reset(first?.id ?? (vault.files ? hidden : ''))
          sidebar(true)
        }
      })
      .catch((e) => {
        if (live) {
          warn(String(e))
          load(false)
        }
      })
    return () => {
      live = false
    }
  }, [unlocked])
  useEffect(() => {
    if (desktop) void api('busy', { value: busy })
    return () => {
      if (desktop) void api('busy', { value: false })
    }
  }, [busy])
  function reset(s = '', k: Kind | '' = '', fav = false) {
    applyFilms({})
    view.scroll = 0
    filter(s)
    byKind(category || k)
    starred(fav)
    search('')
    select('')
    version('')
    if (iphone || innerWidth <= 850) sidebar(false)
  }
  useLayoutEffect(() => {
    if (unlocked) {
      manageExtensions(false)
      sidebar(true)
      warn('')
      report('')
    }
  }, [unlocked])
  function withAccess(action: () => void) {
    if (unlocked) action()
    else authorize({ then: action })
  }
  function visibility(lib: Shelf) {
    withAccess(
      () =>
        void run(async () => {
          await api('libraries', { action: 'visibility', id: lib.id, hidden: !lib.hidden })
          const result = await reload()
          if (result.libraries.some((l) => l.id === lib.id)) reset(lib.id)
          sidebar(true)
        }),
    )
  }
  function choose(w: Pick<Item, 'id' | 'library'>) {
    auto('')
    select(idOf(w))
    version('')
  }
  function enter(w: Row) {
    if ('privateFile' in w) return choose(w)
    const l = shelves.get(w.library)!
    if (l.kind === 'book') openBook({ id: l.id, name: l.name, focus: Number(w.id) })
    else choose(w)
  }
  function close() {
    show(undefined)
    warn('')
    forgetFiles()
    pick([])
    address('')
    review(undefined)
    checking('')
    check(new Set())
    entries([])
  }
  const active = useRef(false)
  async function run(action: () => Promise<void>) {
    if (active.current) return
    active.current = true
    lock(true)
    warn('')
    report('')
    try {
      await action()
    } catch (e) {
      warn(String(e))
    } finally {
      active.current = false
      lock(false)
    }
  }
  useReturn(() => {
    if (!active.current && !prompt) void reload().catch(() => {})
  })
  function start(kind: Dialog) {
    warn('')
    report('')
    show(kind)
  }
  function add(k: Kind = 'book') {
    if (category === 'index') {
      void inspect()
      return
    }
    type(category || k)
    start('create')
  }
  function change(w: Item, action: string, values: object = {}) {
    void run(async () => {
      if (shelves.get(w.library)?.kind === 'book')
        await api('mark', { library: w.library, kind: 'books', item: w.id, value: w.star ? '' : '1' })
      else await api('media', { action, id: w.id, shelf: w.library, sha: w.sha, ...values })
      await reload()
    })
  }
  function toggleShelf(id: string, archive: boolean) {
    void run(async () => {
      await api('libraries', { id, action: archive ? 'archive' : 'restore' })
      await reload()
      if (id === shelf || current?.id === id) reset()
      if (archive) close()
    })
  }
  function indexArgs() {
    if (refreshID) return { refresh: refreshID }
    return url.trim() ? { url: url.trim() } : { path: paths[0] }
  }
  function inspect(refresh = '') {
    checking(refresh)
    start('index')
    if (refresh) void run(async () => review(await api<Preview>('index', { action: 'preview', refresh })))
  }
  function publish() {
    if (!current) return
    start('publish')
    void run(async () => {
      const snap = await api<Snapshot>('bootstrap', { library: current.id })
      entries(
        snap.works.flatMap((w) =>
          w.local
            .filter((f) => /\.(epub|pdf)$/i.test(f.file) && (f.size || 0) > 0 && (f.size || 0) <= 268435456)
            .map((f) => ({
              title: f.title,
              hash: f.sha256,
              info: [w.author, w.series, f.language, 'v' + f.version, size(f.size)]
                .filter(Boolean)
                .join(' · '),
            })),
        ),
      )
    })
  }
  async function submit(form: FormData) {
    const text = (k: string) => String(form.get(k) || '').trim()
    const num = (k: string) => (text(k) ? Number(text(k)) : null)
    if (modal === 'create' || modal === 'rename') {
      const res = await api<{ id: string }>('libraries', {
        action: modal,
        id: current?.id,
        name: text('name'),
        kind: newKind,
        ...(modal === 'create' && form.has('hidden') ? { hidden: true } : {}),
      })
      await reload()
      reset(res.id)
      if (form.has('hidden')) sidebar(true)
      close()
      return
    }
    if (modal === 'index') {
      if (!preview) {
        if (!paths.length && !url && !refreshID) throw Error(t('请选择索引文件或填写 HTTPS 地址'))
        review(await api<Preview>('index', { ...indexArgs(), action: 'preview' }))
        return
      }
      await api('index', {
        ...indexArgs(),
        action: 'accept',
        pin: preview.id,
        digest: preview.digest,
        previous: preview.previous,
      })
      await reload()
      reset(preview.id)
      close()
      report(t('已验证并载入索引'))
      return
    }
    if (modal === 'publish' && current) {
      const path = await save({
        defaultPath: 'Library.omniindex',
        filters: [{ name: 'Omni Index', extensions: ['omniindex'] }],
      })
      if (!path) return
      const result = await api<{ id?: string }>('index', {
        action: 'publish',
        name: text('name'),
        files: [...publishSet],
        shelf: current.id,
        path,
      })
      const publisher =
        result?.id || (await api<{ id: string }>('index', { action: 'identity', shelf: current.id })).id
      close()
      report(t('已导出签名索引') + ' · ' + publisher)
      return
    }
    const values = {
      ...(form.has('tags')
        ? {
            tags: text('tags')
              .split(/[、，,;；|\n]+/)
              .map((s) => s.trim())
              .filter(Boolean),
          }
        : {}),
      title: text('title'),
      creator: text('creator'),
      collection: text('collection'),
      year: num('year'),
      season: num('season'),
      number: num('number'),
    }
    if (modal === 'edit' && work) {
      await api('media', { action: 'edit', id: work.id, shelf: work.library, ...values })
      await reload()
      close()
      return
    }
    const target = modal === 'version' ? lib : current
    if (!target || !paths.length) throw Error(t('请选择媒体文件'))
    const imported: MovieJob[] = []
    let duplicates = 0,
      added = 0,
      last = '',
      firstError = ''
    for (const [i, path] of paths.entries()) {
      report(t('正在导入') + ' ' + (i + 1) + ' / ' + paths.length)
      const title = basename(path)
      const episodeMatch = target.kind === 'episode' ? episode(title) : null
      try {
        const result = await api<{ status: string; id: string; asset?: string; archived?: boolean }>(
          'media_add',
          {
            ...values,
            ...(paths.length > 1
              ? {
                  title,
                  season: episodeMatch ? Number(episodeMatch[1]) : null,
                  number: episodeMatch
                    ? Number(episodeMatch[2])
                    : target.kind === 'audiobook'
                      ? Number(title.match(/^\s*(\d{1,6})(?:[. _-]|$)/)?.[1] || i + 1)
                      : null,
                }
              : {}),
            shelf: target.id,
            path,
            copy: ios || !!remote || copy,
            sidecars: local,
            work: modal === 'version' ? work?.id : undefined,
            chapter: modal === 'version' && spoken ? file?.chapter : undefined,
            label: text('label'),
          },
        )
        if (result.status === 'duplicate') duplicates++
        else {
          added++
          if (
            result.asset &&
            local &&
            modal === 'import' &&
            (target.kind === 'movie' || target.kind === 'episode') &&
            form.has('autoLookup')
          ) {
            imported.push({
              asset: result.asset,
              title: paths.length > 1 ? title : values.title,
              importStem: title,
            })
          }
        }
        if (!result.archived) last = target.id + ':' + result.id
      } catch (e) {
        firstError ||= String(e)
      }
    }
    await reload()
    const msg =
      t('已导入') +
      ' ' +
      added +
      ' · ' +
      t('重复') +
      ' ' +
      duplicates +
      ' · ' +
      t('失败') +
      ' ' +
      (paths.length - added - duplicates)
    report(msg)
    if (imported.length) showBatch({ jobs: imported, auto: true })
    if (firstError) {
      warn(firstError)
      return
    }
    close()
    reset(target.id)
    select(last)
    if (modal === 'version' && spoken && file) version(file.id)
  }
  async function prepare(paths: string[], dest: Shelf, append = false) {
    const list = desktop
      ? await api<string[]>('media_expand', { paths, kind: dest.kind })
      : paths.filter((path) => ext(dest.kind).includes(path.split('.').pop()!.toLowerCase()))
    if (!list.length) throw Error(t('没有找到适合当前库的媒体文件'))
    if (dest.kind === 'audiobook') list.sort((a, b) => compare.compare(basename(a), basename(b)))
    pick(list)
    manage(ios || !!remote)
    start(append ? 'version' : 'import')
  }
  useEffect(() => {
    const receive = (paths: string[]) => {
      if (!paths.length || active.current || modal || extensions || document.querySelector('dialog[open]'))
        return
      if (inPrivate) {
        void vault.add(paths)
        return
      }
      if ((!category || category === 'index') && paths.length === 1 && /\.omniindex$/i.test(paths[0])) {
        pick(paths)
        inspect()
        return
      }
      if (media && current) void run(() => prepare(paths, current))
      else warn(t('请先在侧栏选择一个媒体库'))
    }
    if (desktop) {
      const drop = getCurrentWebview().onDragDropEvent((e) => {
        if (e.payload.type === 'drop') receive(e.payload.paths)
      })
      return () => {
        drop.then((off) => off())
      }
    }
    const over = (e: DragEvent) => e.preventDefault()
    const drop = (e: DragEvent) => {
      e.preventDefault()
      if (!modal && e.dataTransfer?.files.length) receive(picked(e.dataTransfer.files))
    }
    window.addEventListener('dragover', over)
    window.addEventListener('drop', drop)
    return () => {
      window.removeEventListener('dragover', over)
      window.removeEventListener('drop', drop)
    }
  }, [modal, current, media, inPrivate, extensions, vault.busy])
  function selectFiles(append = false, folder = false) {
    const dest = append ? lib : current
    if (!dest) return
    void run(async () => {
      const paths = await open({
        multiple: true,
        directory: folder,
        ...(folder ? {} : { filters: [{ name: t(kinds[dest.kind][0]), extensions: ext(dest.kind) }] }),
      })
      if (!paths?.length) return
      await prepare(paths, dest, append)
    })
  }
  const target = modal === 'edit' || modal === 'version' ? lib : current
  const titles = {
    create: '新建库',
    rename: '重命名',
    import: '导入媒体',
    version: '添加版本',
    edit: '编辑信息',
    index: '订阅索引',
    publish: '制作索引',
    archive: '已归档',
  }
  const match = paths.length === 1 && target?.kind === 'episode' ? episode(basename(paths[0])) : null
  const group = work?.collection
    ? data.items
        .filter((w) => w.library === work.library && !w.archived && w.collection === work.collection)
        .sort(
          (a, b) =>
            (a.season || 0) - (b.season || 0) ||
            (a.number || 0) - (b.number || 0) ||
            compare.compare(a.title, b.title),
        )
    : []
  const counts = useMemo(() => {
    const sums = new Map<string, number>()
    for (const w of data.items)
      if (!w.archived) {
        for (const k of [w.library, shelves.get(w.library)!.kind, 'all', ...(w.star ? ['star'] : [])])
          sums.set(k, (sums.get(k) || 0) + 1)
      }
    for (const f of vault.files ?? []) {
      const type = privateKind(f)
      if (type) sums.set(type, (sums.get(type) || 0) + 1)
    }
    return sums
  }, [data, shelves, vault.files])
  const remember = () => {
    view.scroll = document.querySelector('.mh .ob-scroll')?.scrollTop ?? 0
  }
  const title = category ? t(kinds[category][0]) : t('全部媒体')
  const heading = inPrivate
    ? privateName
    : current?.name || t(kind ? kinds[kind][0] : favorites ? '我的收藏' : '全部媒体')
  const newShelf = (
    <button
      aria-label={t(inPrivate ? '选择媒体文件…' : '新建库')}
      title={t(inPrivate ? '导入加密副本' : '新建库')}
      disabled={inPrivate && vault.busy}
      onClick={() => (inPrivate ? void vault.add() : add(kind && kind !== 'index' ? kind : 'book'))}
    >
      <Plus />
      {ios && t(inPrivate ? '选择媒体文件…' : '新建库')}
    </button>
  )
  const refreshButton = (
    <button
      aria-label={t('刷新媒体库')}
      title={t('刷新媒体库')}
      disabled={busy}
      onClick={() =>
        run(async () => {
          await reload()
        })
      }
    >
      <RefreshCw />
    </button>
  )
  const management = (
    <>
      {desktop &&
        !remote &&
        !inPrivate &&
        !paired &&
        (!category || category === 'movie' || category === 'episode') && (
          <button disabled={busy} onClick={() => showPackages(true)}>
            {ios && <Clapperboard />}
            {t('影视数据包')}
          </button>
        )}
      {media && current && (
        <button disabled={busy} onClick={() => panel({ shelf: current })}>
          <Settings2 />
          {t('批量管理')}
        </button>
      )}
      {movieJobs.length > 0 && (
        <button onClick={() => showBatch({ jobs: movieJobs, auto: false })} disabled={busy}>
          <ScanSearch />
          {t('批量刮削影片')}
        </button>
      )}
      {current && local && (
        <button
          disabled={busy}
          onClick={() => visibility(current)}
          title={t('隐藏只限制应用内访问，不会移动或加密文件。')}
        >
          <LockKeyhole />
          {t(current.hidden ? '取消隐藏' : '隐藏此库')}
        </button>
      )}
      {current?.kind === 'book' && (
        <>
          <button onClick={publish}>
            <Rss />
            {t('制作索引')}
          </button>
          <button onClick={() => openBook({ id: current.id, name: current.name })}>
            {t('进入媒体库')}
            <ChevronRight />
          </button>
        </>
      )}
    </>
  )
  const shelfActions = (
    <>
      {current?.kind === 'index' && (
        <>
          <small>#{current.seq}</small>
          <button
            onClick={() =>
              run(async () => {
                if (await confirm(t('取消订阅将移除索引条目和地址，已入藏文件不变。仍保留版本检查点。'))) {
                  await api('index', { action: 'unsubscribe', id: shelf })
                  reset()
                  await reload()
                }
              })
            }
          >
            {t('取消订阅')}
          </button>
          <button
            onClick={() =>
              run(async () => {
                await api('index', { action: current.paused ? 'resume' : 'pause', id: shelf })
                await reload()
              })
            }
          >
            {t(current.paused ? '恢复订阅' : '暂停更新')}
          </button>
          {current.online && (
            <button disabled={current.paused} onClick={() => inspect(shelf)}>
              {t('检查索引更新')}
            </button>
          )}
        </>
      )}
      {current && (
        <>
          <button aria-label={t('重命名')} title={t('重命名')} onClick={() => start('rename')}>
            {ios ? <Pencil /> : <Settings2 />}
            {ios && t('重命名')}
          </button>
          {current.id !== 'main' && (
            <button
              className="archive-library"
              aria-label={t('归档此库')}
              title={t('归档此库')}
              onClick={async () => {
                if (await confirm(t('归档会隐藏此库并保留文件和记录。可从已归档中恢复。')))
                  toggleShelf(current.id, true)
              }}
            >
              <Archive />
              {ios && t('归档此库')}
            </button>
          )}
        </>
      )}
    </>
  )
  return (
    <div className={'omni-browser mh' + (side ? ' ob-side' : '') + (work || privateFile ? ' ob-detail' : '')}>
      <header className="ob-toolbar" data-tauri-drag-region>
        <ToolbarNavigation
          t={t}
          side={side}
          toggle={() => sidebar(!side)}
          backLabel={t('返回资源类型')}
          closeDetail={work || privateFile ? () => select('') : undefined}
          busy={busy}
          back={() => {
            remember()
            back()
          }}
          place={place}
          title={title}
        />
        {macPlayer && !remote && (
          <button
            title={t('本机设置')}
            aria-label={t('本机设置')}
            onClick={() => {
              select('')
              manageExtensions(true)
            }}
          >
            <Settings2 />
          </button>
        )}
        {unlocked && (
          <button title={t('立即锁定')} aria-label={t('立即锁定')} onClick={vault.lock}>
            <LockKeyhole />
            {t('立即锁定')}
          </button>
        )}
        {!iphone && (
          <div className="ob-capsule">
            <button aria-pressed={!compact} title={t('网格')} onClick={() => layout(false)}>
              <LayoutGrid />
            </button>
            <button aria-pressed={compact} title={t('列表')} onClick={() => layout(true)}>
              <List />
            </button>
          </div>
        )}
        <div className="ob-capsule">
          {ios ? (
            <button aria-label={t('更多')} aria-expanded={more} onClick={() => showMore(true)}>
              <Ellipsis />
            </button>
          ) : (
            newShelf
          )}
          {!iphone && refreshButton}
        </div>
        <ToolbarSearch
          label={t('跨库搜索')}
          placeholder={category ? t('搜索') + ' ' + title : t(inPrivate ? '搜索加密存储区' : '搜索全部媒体')}
          value={query}
          change={(text) => {
            if (text && !query && !inPrivate && !filmPage) {
              filter('')
              byKind(category)
              starred(false)
            }
            view.scroll = 0
            search(text)
            select('')
          }}
        />
      </header>
      {ios && more && (
        <Modal title={t('更多')} close={() => showMore(false)}>
          <div
            className="library-actions"
            onClick={(e) => {
              if ((e.target as HTMLElement).closest('button')) showMore(false)
            }}
          >
            {newShelf}
            {management}
            {shelfActions}
          </div>
        </Modal>
      )}
      {prompt && <Password t={t} close={() => authorize(undefined)} onUnlock={prompt.then} />}
      {extensions && (
        <Modal title={t('本机设置')} close={() => manageExtensions(false)}>
          <LocalSettings t={t} />
        </Modal>
      )}
      {side && (
        <>
          <button className="ob-backdrop" onClick={() => sidebar(false)} aria-label={t('收起边栏')} />
          <aside className="ob-sidebar">
            <h4>{t('浏览')}</h4>
            <button
              className="ob-shelf"
              aria-current={!shelf && (!kind || !!category) && !favorites ? 'page' : undefined}
              onClick={() => reset()}
            >
              <LibraryBig />
              {title}
              <em>
                {category ? counts.get(category) || 0 : (counts.get('all') || 0) + (vault.files?.length || 0)}
              </em>
            </button>
            <button
              className="ob-shelf"
              aria-current={favorites ? 'page' : undefined}
              onClick={() => reset('', '', true)}
            >
              <Star />
              {t('我的收藏')}
              <em>{counts.get('star') || 0}</em>
            </button>
            <hr />
            {!category && (
              <>
                {' '}
                <h4>{t('媒体类型')}</h4>
                {types.map((k) => {
                  const [title, Icon] = kinds[k]
                  return (
                    <button
                      key={k}
                      className="ob-shelf"
                      aria-current={kind === k ? 'page' : undefined}
                      onClick={() => reset('', k)}
                    >
                      <Icon />
                      {t(title)}
                      <em>{counts.get(k) || 0}</em>
                    </button>
                  )
                })}
                <hr />
              </>
            )}
            {facets && (
              <FilmFilters
                actor={(name) => {
                  const origin = baseItems.find((w) => hasActor(w, name))
                  if (origin) person({ actor: name, origin })
                }}
                options={facets.options}
                value={films}
                change={applyFilms}
              />
            )}
            <h4>{t('我的库')}</h4>
            {vault.files && !category && (
              <button
                className="ob-shelf"
                aria-current={inPrivate ? 'page' : undefined}
                onClick={() => reset(hidden)}
              >
                <LockKeyhole />
                <span>{privateName}</span>
                <em>{vault.files.length}</em>
              </button>
            )}
            {data.libraries
              .filter((l) => !l.archived && (!category || l.kind === category))
              .map((l) => {
                const Icon = kinds[l.kind][1]
                return (
                  <button
                    key={l.id}
                    className="ob-shelf"
                    aria-current={shelf === l.id ? 'page' : undefined}
                    onClick={() => reset(l.id)}
                  >
                    {l.hidden ? <LockKeyhole aria-label={t('隐藏')} /> : <Icon />}
                    <span>{l.name}</span>
                    <em>{counts.get(l.id) || 0}</em>
                  </button>
                )
              })}
            <button className="ob-shelf" onClick={() => add()}>
              <Plus />
              {t(category === 'index' ? '添加索引…' : '新建子库…')}
            </button>
            {!category && (
              <button className="ob-shelf" onClick={() => inspect()}>
                <Rss />
                {t('添加索引…')}
              </button>
            )}
            <button className="ob-shelf" onClick={() => start('archive')}>
              <Archive />
              {t('已归档')}
            </button>
          </aside>
        </>
      )}
      <main className="ob-main">
        <div className="mh-actions">
          {!(iphone && query) && (
            <>
              <b>{heading}</b>
              <small>{wall.length}</small>
            </>
          )}
          {iphone && query && (
            <button
              className="phone-query"
              aria-label={t('移除筛选 ') + query}
              onClick={() => {
                search('')
                view.scroll = 0
              }}
            >
              <span>{query}</span>
              <X />
            </button>
          )}
          <span className="grow" />
          {iphone && (
            <>
              <button aria-label={t(compact ? '网格' : '列表')} onClick={() => layout(!compact)}>
                {compact ? <LayoutGrid /> : <List />}
              </button>
              {refreshButton}
            </>
          )}
          {!ios && management}
          {media && !ios && (
            <button
              onClick={() => selectFiles(false, true)}
              aria-label={t('导入媒体文件夹')}
              title={t('导入媒体文件夹')}
            >
              <Folder />
            </button>
          )}
          {media && (
            <button onClick={() => selectFiles()} aria-label={t('导入媒体')} title={t('导入媒体')}>
              <Plus />
              <span className="import-label">{t('导入媒体')}</span>
            </button>
          )}
          {inPrivate && (
            <button disabled={vault.busy} onClick={() => void vault.add()}>
              <Plus />
              {t(vault.busy ? '正在处理…' : '导入加密副本')}
            </button>
          )}
          {!current && !inPrivate && (
            <button onClick={() => (kind === 'index' ? inspect() : add(kind || 'book'))}>
              <Plus />
              {t(kind === 'index' ? '订阅索引' : '新建库')}
            </button>
          )}
          {!ios && shelfActions}
        </div>
        {filtering && <FilterChips value={films} change={applyFilms} />}
        {current?.kind === 'index' && (
          <small className="mh-pin">
            {t('指纹')} · {current.id}
          </small>
        )}
        {!modal && (status || error) && (
          <div className="mh-status" role={error ? 'alert' : 'status'}>
            {error || status}
            <button
              aria-label={t('关闭')}
              onClick={() => {
                warn('')
                report('')
              }}
            >
              <X />
            </button>
          </div>
        )}
        {vault.error && (
          <div className="mh-status" role="alert">
            {vault.error}
            <button aria-label={t('关闭')} onClick={vault.dismiss}>
              <X />
            </button>
          </div>
        )}
        {inPrivate && (
          <small className="mh-pin">{t('原件仍在原位置。闲置 15 分钟自动锁定，播放时除外。')}</small>
        )}
        {wall.length ? (
          <Wall
            key={shelf + ':' + kind + ':' + query + ':' + favorites + compact + JSON.stringify(films)}
            view={view}
            items={wall}
            heading={heading}
            shelves={shelves}
            square={!!shownKind && audio(shownKind)}
            compact={compact}
            selected={selected}
            choose={choose}
            menu={(shelf, item) => {
              if (!busy) {
                choose(item)
                panel({ shelf, item })
              }
            }}
            enter={enter}
          />
        ) : (
          <div className="mh-empty">
            <LibraryBig size={42} />
            <h2>{t(loading ? '正在载入…' : query || filtering ? '没有匹配结果' : '这里还没有作品')}</h2>
            {!loading && !query && !filtering && (
              <>
                <p>
                  {t(
                    inPrivate
                      ? '导入后，文件与个人记录会加密保存在这台 Mac 上。'
                      : current?.kind === 'book'
                        ? '进入媒体库导入书目包、EPUB 或 PDF。'
                        : current?.kind === 'index'
                          ? '此订阅当前没有条目。'
                          : media
                            ? '选择文件添加到此库。'
                            : '选择媒体类型新建库，或订阅签名索引。',
                  )}
                </p>
                {media && (
                  <button className="primary" onClick={() => selectFiles()}>
                    {t('选择媒体文件…')}
                  </button>
                )}
                {inPrivate && (
                  <button className="primary" disabled={vault.busy} onClick={() => void vault.add()}>
                    {t('选择媒体文件…')}
                  </button>
                )}
                {!current && !inPrivate && (
                  <div className="mh-choices">
                    {types
                      .filter((k) => !kind || k === kind)
                      .map((k) => {
                        const Icon = kinds[k][1]
                        return (
                          <button key={k} onClick={() => (k === 'index' ? inspect() : add(k))}>
                            <Icon />
                            {t(kinds[k][0])}
                          </button>
                        )
                      })}
                  </div>
                )}
              </>
            )}
            {query && (
              <button
                onClick={() => {
                  reset()
                  search(query)
                }}
              >
                {t('跨库搜索')}
              </button>
            )}
          </div>
        )}
      </main>
      {privateFile && (
        <PrivateDetail key={privateFile.id} current={privateFile} t={t} close={() => select('')} />
      )}
      {work && lib && (
        <article className="inspector mh-detail" key={idOf(work)}>
          <div className="line">
            <small className="grow">
              {t(kinds[lib.kind][0])} · {lib.name}
            </small>
            <button
              aria-label={t('关闭详情')}
              title={t('关闭详情')}
              className="close"
              onClick={() => select('')}
            >
              <X />
            </button>
          </div>
          <div className="mh-hero">
            <div
              className={
                'mh-artbox ' +
                (audio(lib.kind) ? 'mh-square' : '') +
                (work.orientation === 'wide' ? ' full-jacket' : '')
              }
            >
              <Art w={work} shelf={lib} big />
            </div>
            <div>
              <h2>{work.title}</h2>
              <p>{work.creator}</p>
              <small>
                {[
                  work.collection,
                  work.year,
                  work.season != null ? 'S' + work.season : '',
                  work.number != null ? '#' + work.number : '',
                ]
                  .filter(Boolean)
                  .join(' · ')}
              </small>
              <button aria-pressed={work.star} onClick={() => change(work, 'star', { value: !work.star })}>
                <Star fill={work.star ? 'currentColor' : 'none'} />
                {t(work.star ? '已收藏' : '收藏')}
              </button>
            </div>
          </div>
          {lib.catalog ? (
            <>
              <section className="group">
                <h3>{work.sourceMissing ? '来源已移除 · 保留本机目录' : '仅目录'}</h3>
                <p>数据包不含视频原件。</p>
                {work.catalogVersions?.map((v) => (
                  <p key={v.sha}>
                    {v.label || v.ext.toUpperCase()} · {size(v.bytes)} · {v.sha.slice(0, 12)}
                    {ios && !remote && lib.pairedCatalog && !work.sourceMissing && (
                      <button
                        disabled={busy}
                        onClick={() =>
                          run(async () => {
                            report('正在从 Mac 获取原件…')
                            try {
                              await invoke('nearby', {
                                req: { action: 'original', location, work: work.id, sha: v.sha },
                              })
                            } finally {
                              report('')
                            }
                          })
                        }
                      >
                        从 Mac 保存原件
                      </button>
                    )}
                  </p>
                ))}
                {matches.map(({ w, file, name }) => (
                  <button
                    className="mh-track"
                    key={file.id}
                    onClick={() => {
                      reset(w.library)
                      choose(w)
                      version(file.id)
                    }}
                  >
                    打开相同文件 · {name} · {file.label || file.ext.toUpperCase()} ›
                  </button>
                ))}
                <button onClick={() => start('edit')}>
                  <Pencil />
                  {t('编辑信息')}
                </button>
              </section>
              {!!work.tags?.length && <p>{work.tags.join(' · ')}</p>}
              {work.details && (
                <MovieDetails
                  actor={(name) => person({ actor: name, origin: work })}
                  details={work.details}
                  t={t}
                />
              )}
            </>
          ) : lib.kind === 'book' ? (
            <button className="primary" onClick={() => enter(work)}>
              {t('在媒体库中查看')}
              <ChevronRight />
            </button>
          ) : lib.kind === 'index' ? (
            <section className="group">
              <h3>{t('签名已验证')}</h3>
              <p>
                {work.format?.toUpperCase()} · {size(work.bytes)} · {work.language}
              </p>
              <p>
                {t('许可')} · {work.rights}
              </p>
              {work.isbn && <p>ISBN · {work.isbn}</p>}
              <code>SHA-256 · {work.sha}</code>
              {work.matches?.map((match) => (
                <button
                  className="mh-track"
                  key={match.library + match.id}
                  onClick={() =>
                    openBook({
                      id: match.library,
                      name: shelves.get(match.library)!.name,
                      focus: Number(match.id),
                    })
                  }
                >
                  {t('已有相同文件')} · {shelves.get(match.library)?.name} ›
                </button>
              ))}
              <p>{t('此索引仅包含描述，没有上传或共享文件。')}</p>
            </section>
          ) : (
            file && (
              <>
                <div className="line wrap">
                  {local && (lib.kind === 'movie' || lib.kind === 'episode') && (
                    <Suspense fallback={null}>
                      <MovieLookup
                        episode={lib.kind === 'episode' || !!episode(work.title)}
                        key={file.id}
                        file={file}
                        work={work}
                        t={t}
                        reload={reload}
                      />
                    </Suspense>
                  )}
                  <button onClick={() => panel({ shelf: lib, item: work })}>
                    <Settings2 />
                    管理作品
                  </button>
                  {spoken && (
                    <button onClick={() => panel({ shelf: lib, item: work, tab: '章节管理' })}>
                      章节管理
                    </button>
                  )}
                  <button onClick={() => start('edit')}>
                    <Pencil />
                    {t('编辑信息')}
                  </button>
                  <button
                    onClick={() =>
                      run(async () => {
                        const path = await open({
                          filters: [{ name: 'Cover', extensions: ['jpg', 'jpeg', 'webp', 'png'] }],
                        })
                        if (path) {
                          const cover = await api<string>('art', { path, shelf: work.library })
                          await api('media', { action: 'art', shelf: work.library, id: work.id, cover })
                          await reload()
                        }
                        forgetFiles()
                      })
                    }
                  >
                    <Images />
                    {t('设置封面')}
                  </button>
                  <button onClick={() => selectFiles(true)}>
                    <Plus />
                    {t(spoken ? '添加本章版本' : '添加版本')}
                  </button>
                </div>
                {local && work.cover && (lib.kind === 'movie' || lib.kind === 'episode') && (
                  <CoverSwitch
                    key={file.id}
                    asset={file.id}
                    cover={work.cover}
                    orientation={work.orientation}
                    t={t}
                    reload={reload}
                  />
                )}
                {!!work.tags?.length && (
                  <div className="line wrap custom-tags">
                    <small>{t('标签')}</small>
                    {work.tags.map((tag) => (
                      <span key={tag}>{tag}</span>
                    ))}
                  </div>
                )}
                {work.details && (
                  <MovieDetails
                    actor={(name) => person({ actor: name, origin: work })}
                    details={work.details}
                    t={t}
                  />
                )}
                {spoken && !manager && (
                  <PlaybackSlot id={work.id} title={work.title} artist={work.creator} secret={lib.hidden}>
                    <Audiobook
                      book={work}
                      file={file}
                      t={t}
                      select={version}
                      notify={warn}
                      change={bookmark}
                    />
                  </PlaybackSlot>
                )}
                <section className="group">
                  {spoken ? (
                    <p>
                      {t('本章文件')} · {file.ext.toUpperCase()} · {size(file.bytes)} ·{' '}
                      {t(file.managed ? '托管副本' : '引用原文件')}
                    </p>
                  ) : (
                    <>
                      <h3>
                        {t('文件版本')} · {work.assets.length}
                      </h3>
                      <select
                        aria-label={t('文件版本')}
                        value={file.id}
                        onChange={(e) => version(e.target.value)}
                      >
                        {work.assets.map((a, i) => (
                          <option key={a.id} value={a.id}>
                            {a.label || 'v' + (i + 1)} · {a.ext.toUpperCase()} · {size(a.bytes)}
                          </option>
                        ))}
                      </select>
                      <p>
                        {t(file.managed ? '托管副本' : '引用原文件')} · SHA-256{' '}
                        <code title={file.sha}>{file.sha.slice(0, 12)}</code>
                      </p>
                      {!manager &&
                        !file.cloudOnly &&
                        lib.kind !== 'comic' &&
                        (!desktop || ios || audio(lib.kind)) && (
                          <PlaybackSlot
                            id={file.id}
                            work={work.id}
                            title={work.title}
                            artist={work.creator}
                            secret={lib.hidden}
                          >
                            <Player
                              key={file.id}
                              file={file}
                              kind={lib.kind}
                              lib={lib.id}
                              t={t}
                              notify={warn}
                              progress={(position) =>
                                set((prev) => ({
                                  ...prev,
                                  items: prev.items.map((w) =>
                                    idOf(w) !== idOf(work)
                                      ? w
                                      : {
                                          ...w,
                                          assets: w.assets.map((a) =>
                                            a.id === file.id ? { ...a, position } : a,
                                          ),
                                        },
                                  ),
                                }))
                              }
                            />
                          </PlaybackSlot>
                        )}
                    </>
                  )}
                  {file.cloudOnly ? (
                    <CloudFile sha={file.sha} refresh={reload} />
                  ) : (
                    <div className="line wrap">
                      {macPlayer && !remote && (lib.kind === 'movie' || lib.kind === 'episode') ? (
                        <PlaybackSlot id={file.id} work={work.id} title={work.title} secret={lib.hidden}>
                          <VideoButton
                            key={file.id}
                            t={t}
                            autoStart={autoVideo === file.id}
                            system={() =>
                              void mediaFile(location, file.id, work.title + '.' + file.ext).catch((e) =>
                                warn(String(e)),
                              )
                            }
                            source={{
                              id: file.id,
                              title: work.title,
                              position: file.position,
                              save: (position) => {
                                bookmark(file.id, position)
                                void api('media', {
                                  action: 'progress',
                                  shelf: work.library,
                                  id: file.id,
                                  position,
                                }).catch((e) => warn(String(e)))
                              },
                              next: (() => {
                                const next = items[items.indexOf(work) + 1]
                                if (
                                  lib.kind === 'episode' &&
                                  next &&
                                  next.library === work.library &&
                                  work.collection &&
                                  next.collection === work.collection &&
                                  next.assets[0] &&
                                  !next.assets[0].cloudOnly
                                ) {
                                  return () => {
                                    choose(next)
                                    auto(next.assets[0].id)
                                  }
                                }
                              })(),
                            }}
                          />
                        </PlaybackSlot>
                      ) : ios && !remote ? null : (
                        <button
                          onClick={() =>
                            mediaFile(
                              location,
                              file.id,
                              (file.chapterTitle || work.title) + '.' + file.ext,
                            ).catch((e) => warn(String(e)))
                          }
                        >
                          {remote ? <Download /> : <CirclePlay />}
                          {t(remote ? '下载到设备' : '用系统应用打开')}
                        </button>
                      )}
                      {desktop &&
                        !ios &&
                        !macPlayer &&
                        !remote &&
                        (lib.kind === 'movie' || lib.kind === 'episode') && (
                          <button
                            onClick={() =>
                              invoke('play_video', { file: file.id, location }).catch((e) => warn(String(e)))
                            }
                          >
                            <Clapperboard />
                            {t('用本机 libmpv 播放')}
                          </button>
                        )}
                      {!remote && !file.managed && (
                        <button
                          title={t('重新定位原文件')}
                          onClick={() =>
                            run(async () => {
                              const path = await open({
                                filters: [{ name: t('原文件'), extensions: [file.ext] }],
                              })
                              if (path) {
                                await api('media_add', {
                                  shelf: work.library,
                                  relink: file.id,
                                  path,
                                  copy: false,
                                })
                                await reload()
                                report(t('原文件已重新定位'))
                              }
                            })
                          }
                        >
                          {t('重新定位')}
                        </button>
                      )}
                      {!remote && !ios && (
                        <button
                          title={t('在文件夹中显示')}
                          onClick={() => mediaFile(location, file.id, '', true).catch((e) => warn(String(e)))}
                        >
                          <Folder />
                        </button>
                      )}
                    </div>
                  )}
                </section>
                {!spoken && group.length > 1 && (
                  <section>
                    <h3>{work.collection}</h3>
                    {group.map((w, i) => (
                      <button
                        key={w.id}
                        className="mh-track"
                        aria-current={work.id === w.id ? 'page' : undefined}
                        onClick={() => choose(w)}
                      >
                        {w.season != null ? 'S' + w.season + ' · ' : ''}
                        {w.number ?? i + 1}　{w.title}
                      </button>
                    ))}
                  </section>
                )}
                <button
                  onClick={async () => {
                    if (await confirm(t('归档此作品？不会移动或删除文件。'))) change(work, 'archive')
                  }}
                >
                  <Archive />
                  {t('归档作品')}
                </button>
              </>
            )
          )}
        </article>
      )}
      {actor && (
        <Suspense fallback={null}>
          <Actor
            {...actor}
            local={local}
            t={t}
            close={() => person(undefined)}
            open={(w, k) => {
              person(undefined)
              if (!category || category === k) {
                reset(w.library)
                choose(w)
              } else openFilm(w, k)
            }}
          />
        </Suspense>
      )}
      {batch && (
        <Suspense fallback={null}>
          <MovieBatch {...batch} t={t} reload={reload} close={() => showBatch(undefined)} />
        </Suspense>
      )}
      {packages && (
        <FilmPackages
          shelves={data.libraries}
          current={current}
          close={() => showPackages(false)}
          done={async (message) => {
            await reload()
            select('')
            showPackages(false)
            report(message)
          }}
        />
      )}
      {manager && (
        <MediaManager
          state={manager}
          items={items}
          shelves={data.libraries}
          current={file}
          trash={local}
          close={() => panel(undefined)}
          edit={() => {
            panel(undefined)
            start('edit')
          }}
          done={async (notice) => {
            await reload()
            if (notice) warn(notice)
            version('')
            panel(undefined)
          }}
          importNew={(paths) => {
            panel(undefined)
            reset(manager.shelf.id)
            void run(() => prepare(paths, manager.shelf))
          }}
        />
      )}
      {modal && (
        <Modal
          title={t(titles[modal])}
          close={() => {
            if (!busy) close()
          }}
        >
          <form
            className="mh-form"
            onSubmit={(e) => {
              e.preventDefault()
              const payload = new FormData(e.currentTarget)
              const apply = () => void run(() => submit(payload))
              if (modal === 'create' && payload.has('hidden')) withAccess(apply)
              else apply()
            }}
          >
            <fieldset disabled={busy}>
              {modal === 'create' && (
                <div className="mh-choices">
                  {types
                    .filter((k) => k !== 'index' && (!category || k === category))
                    .map((k) => {
                      const [label, Icon] = kinds[k]
                      return (
                        <button type="button" key={k} aria-pressed={newKind === k} onClick={() => type(k)}>
                          <Icon />
                          {t(label)}
                        </button>
                      )
                    })}
                </div>
              )}
              {(modal === 'create' || modal === 'rename' || modal === 'publish') && (
                <label>
                  {t(modal === 'publish' ? '索引名称' : '库名称')}
                  <input
                    required
                    maxLength={80}
                    name="name"
                    autoFocus
                    defaultValue={modal === 'create' ? '' : current?.name}
                  />
                </label>
              )}
              {modal === 'create' && local && (
                <>
                  <label className="line">
                    <input type="checkbox" name="hidden" />
                    {t('隐藏此媒体库')}
                  </label>
                  <small>{t('隐藏只限制应用内访问，不会移动或加密文件。')}</small>
                </>
              )}
              {modal === 'create' && (
                <p>
                  {t(
                    newKind === 'book'
                      ? '新媒体库独立保存书目、收藏、阅读状态与下载配置。'
                      : '同一库可整理多个系列或专辑，每部作品可保存多个文件版本。',
                  )}
                </p>
              )}
              {(modal === 'import' || modal === 'version') && target && (
                <>
                  <p>
                    {target.name} · {paths.length} {t('个文件')} ·{' '}
                    {paths.slice(0, 3).map(basename).join('、')}
                    {paths.length > 3 ? '…' : ''}
                  </p>
                  {modal === 'import' && local && (target.kind === 'movie' || target.kind === 'episode') && (
                    <>
                      <label className="mh-check">
                        <input type="checkbox" name="autoLookup" defaultChecked />
                        {t('识别番号并自动刮削影片资料和封面')}
                      </label>
                      <small>{t('匹配到明确番号才联网。仅向匹配来源发送番号，原文件不会上传。')}</small>
                    </>
                  )}
                  {!remote && !ios ? (
                    <label className="mh-check">
                      <input type="checkbox" checked={copy} onChange={(e) => manage(e.target.checked)} />
                      {t('复制到媒体库')}
                    </label>
                  ) : null}
                  <p>
                    {t(
                      remote
                        ? '上传到当前服务器，仅保存上传的副本。'
                        : copy
                          ? '复制文件，原文件保持不变。'
                          : '只记录原文件的位置和摘要，不额外复制。',
                    )}
                  </p>
                  <label>
                    {t('版本名称')}
                    <input name="label" placeholder={t('可选')} maxLength={120} />
                  </label>
                </>
              )}
              {(modal === 'edit' || modal === 'import') && target && (
                <>
                  {paths.length <= 1 && (
                    <label>
                      {t(target.kind === 'audiobook' && modal === 'import' ? '章节标题' : '标题')}
                      <input
                        required
                        name="title"
                        maxLength={256}
                        defaultValue={modal === 'edit' ? work?.title : basename(paths[0])}
                      />
                    </label>
                  )}
                  {(target.kind === 'movie' || target.kind === 'episode') && (
                    <label>
                      {t('自定义标签')}
                      <input
                        name="tags"
                        defaultValue={modal === 'edit' ? work?.tags?.join('、') : ''}
                        placeholder={t('多个标签用逗号或顿号分隔')}
                      />
                    </label>
                  )}
                  <label>
                    {t(creatorFor(target.kind))}
                    <input
                      name="creator"
                      maxLength={256}
                      defaultValue={modal === 'edit' ? work?.creator : ''}
                    />
                  </label>
                  {!(target.kind === 'audiobook' && modal === 'edit') && (
                    <label>
                      {t(labelFor(target.kind))}
                      <input
                        name="collection"
                        required={target.kind === 'audiobook' && paths.length > 1}
                        placeholder={target.kind === 'audiobook' ? t('相同书名和朗读者归为一本') : undefined}
                        maxLength={256}
                        defaultValue={
                          modal === 'edit'
                            ? work?.collection
                            : match
                              ? basename(paths[0]).split(match[0])[0].trim()
                              : ''
                        }
                      />
                    </label>
                  )}
                  <label>
                    {t('年份')}
                    <input
                      name="year"
                      type="number"
                      min={1}
                      max={9999}
                      defaultValue={modal === 'edit' ? (work?.year ?? '') : ''}
                    />
                  </label>
                  {paths.length <= 1 && target.kind === 'episode' && (
                    <label>
                      {t('季数')}
                      <input
                        name="season"
                        type="number"
                        min={0}
                        max={9999}
                        defaultValue={modal === 'edit' ? (work?.season ?? '') : match ? Number(match[1]) : ''}
                      />
                    </label>
                  )}
                  {paths.length <= 1 &&
                    target.kind !== 'movie' &&
                    !(modal === 'edit' && target.kind === 'audiobook') && (
                      <label>
                        {t(numberFor(target.kind))}
                        <input
                          type="number"
                          min={0}
                          max={999999}
                          name="number"
                          defaultValue={
                            modal === 'edit' ? (work?.number ?? '') : match ? Number(match[2]) : ''
                          }
                        />
                      </label>
                    )}
                </>
              )}
              {modal === 'index' && (
                <>
                  {!preview && !refreshID && (
                    <>
                      <button
                        type="button"
                        onClick={() =>
                          run(async () => {
                            const p = await open({
                              filters: [{ name: 'Omni Index', extensions: ['omniindex'] }],
                            })
                            if (p) {
                              pick([p])
                              address('')
                            }
                          })
                        }
                      >
                        <Folder />
                        {paths[0] ? basename(paths[0]) : t('选择 .omniindex 文件…')}
                      </button>
                      <label>
                        {t('或输入订阅地址')}
                        <input
                          value={url}
                          onChange={(e) => {
                            address(e.target.value)
                            pick([])
                          }}
                          placeholder="https://example.org/books.omniindex"
                        />
                      </label>
                    </>
                  )}
                  {preview && (
                    <section className="group">
                      <h3>
                        {preview.name} · #{preview.seq}
                      </h3>
                      <p>
                        {preview.count} {t('条记录')} · {t('新增')} {preview.added} · {t('修改')}{' '}
                        {preview.changed} · {t('移除')} {preview.removed}
                      </p>
                      <p>{preview.sample.join(' · ')}</p>
                      <code>{preview.id}</code>
                      <label className="mh-check">
                        <input type="checkbox" required />
                        {t('已通过独立渠道核对发布者指纹')}
                      </label>
                    </section>
                  )}
                  <p>{t('仅订阅已签名的书目描述。在线检查需手动发起，不提供或共享文件。')}</p>
                </>
              )}
              {modal === 'publish' && (
                <>
                  <p>
                    {t(
                      '仅导出勾选版本的题名、作者、系列、年份、语言、格式、大小和摘要。每库一把签名密钥，新快照替换之前的同库索引。',
                    )}
                  </p>
                  <p>{t('仅列出不超过 256 MiB 的 EPUB 和 PDF。默认不声明分发许可。')}</p>
                  {publishable.map((e) => (
                    <label className="mh-check" key={e.hash}>
                      <input
                        type="checkbox"
                        checked={publishSet.has(e.hash)}
                        onChange={() => {
                          const next = new Set(publishSet)
                          if (next.has(e.hash)) next.delete(e.hash)
                          else next.add(e.hash)
                          check(next)
                        }}
                      />
                      <span>
                        {e.title}
                        <small>
                          {e.info} · {e.hash.slice(0, 10)}
                        </small>
                      </span>
                    </label>
                  ))}
                  {!publishable.length && !busy && <p>{t('没有符合条件的本机版本')}</p>}
                </>
              )}
              {modal === 'archive' && (
                <>
                  <p>{t('归档保留文件与个人记录，不会删除原件。')}</p>
                  {data.libraries
                    .filter((l) => l.archived && (!category || l.kind === category))
                    .map((l) => (
                      <div className="line" key={l.id}>
                        <button type="button" onClick={() => toggleShelf(l.id, false)}>
                          {l.name} · {t('恢复库')}
                        </button>
                        {l.id !== 'main' && l.kind !== 'index' && (
                          <button
                            type="button"
                            onClick={() =>
                              run(async () => {
                                if (
                                  await confirm(
                                    '永久移除子库「' +
                                      l.name +
                                      '」及其目录和记录？保留磁盘文件，无法通过归档恢复。',
                                  )
                                ) {
                                  await api('media', {
                                    action: 'manage',
                                    shelf: l.id,
                                    cmd: 'deleteShelf',
                                    confirm: true,
                                  })
                                  await reload()
                                }
                              })
                            }
                          >
                            永久移除子库
                          </button>
                        )}
                      </div>
                    ))}
                  {data.items
                    .filter((w) => w.archived)
                    .map((w) => (
                      <button type="button" key={idOf(w)} onClick={() => change(w, 'restore')}>
                        {w.title} · {t('恢复作品')}
                      </button>
                    ))}
                </>
              )}
            </fieldset>
            {status && <p role="status">{status}</p>}
            {error && <p role="alert">{error}</p>}
            <div className="line">
              <span className="grow" />
              <button type="button" disabled={busy} onClick={close}>
                {t(modal === 'archive' ? '完成' : '取消')}
              </button>
              {modal !== 'archive' && (
                <button
                  className="primary"
                  disabled={busy || (modal === 'publish' && !publishSet.size)}
                  type="submit"
                >
                  <Check />
                  {t(
                    modal === 'index'
                      ? preview
                        ? '确认订阅'
                        : '验证并预览'
                      : modal === 'create'
                        ? '创建'
                        : modal === 'publish'
                          ? '签名并导出'
                          : modal === 'import' || modal === 'version'
                            ? '确认导入'
                            : '保存',
                  )}
                </button>
              )}
            </div>
          </form>
        </Modal>
      )}
    </div>
  )
}
