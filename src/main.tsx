import { PlaybackPlace, playingAt, stopPlayback } from './Playback'
import {
  apple,
  desktop,
  ios,
  iphone,
  remote,
  initialize,
  disconnect,
  selectSpace,
  picked,
  forgetFiles,
} from './connection'
import { useUpdates, UpdatePrompt } from './Updates'
import { ConnectionPanel } from './ConnectionPanel'
import { listen } from '@tauri-apps/api/event'
import { invoke } from '@tauri-apps/api/core'
import { english } from './i18n'
import { lazy, Suspense, useCallback, useEffect, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { getCurrent, onOpenUrl } from '@tauri-apps/plugin-deep-link'
import { LibraryBig } from 'lucide-react'
import './style.css'
import './ios.css'
import { adoptTouch } from './ios'
import {
  useLibrary,
  Library,
  open,
  confirm,
  type Snapshot,
  type Settings,
  type Work,
  type DownloadRequest,
  type Shelf,
} from './api'
import { Modal, clearCoverSession } from './ui'
import { Browser } from './Browser'
import type { EditorTask } from './Editor'
const Editor = lazy(() => import('./Editor').then((m) => ({ default: m.Editor })))
import { Downloads } from './Downloads'
import { PrivateContext, usePrivateSession, usePrivate } from './Private'
import { Preferences } from './Preferences'
import { Inspector, codeOf } from './Detail'
import { DataPanel } from './DataPanels'

import { CloudPicker, pair } from './Pairing'
import { CatalogInbox, PairPrompt } from './Share'
import { macPlayer } from './Cinema'
import { Start, Categories, locations, type Visit } from './Places'
import { PlaceContext, useApi, useReturn } from './api'
import { Hub, type HubView, type Kind, type Data, type BookRoute } from './Hub'
import './apple.css'

function applyAppearance({ locale, theme, hue, sat }: Partial<Settings>) {
  const root = document.documentElement
  if (locale) root.lang = english(locale) ? 'en' : 'zh-CN'
  if (theme) root.style.colorScheme = theme === 'system' ? 'light dark' : theme
  // Older appearance caches contain only the language and color scheme.
  if (Number.isFinite(hue) && Number.isFinite(sat))
    root.style.setProperty('--accent', 'hsl(' + hue + ' ' + sat + '% 55%)')
}

function App({ route, visit, browse }: { visit: Visit; route: BookRoute; browse: () => void }) {
  const { api, library } = useLibrary()
  const vault = usePrivate()
  const catalogVersion = useRef('')
  const [data, set] = useState<Snapshot>(),
    [error, fail] = useState(''),
    [notice, say] = useState(''),
    [tick, home] = useState(0)
  const [selected, choose] = useState<number | null>(route.focus ?? null),
    [rows, visible] = useState<Work[]>([]),
    [panel, show] = useState(''),
    [active, count] = useState(0)
  const [editor, task] = useState<EditorTask>(),
    [path, dropped] = useState(''),
    [request, send] = useState<DownloadRequest | null>(null)
  const [choices, options] = useState<Work[]>([]),
    [url, link] = useState(route.url || '')
  const [generation, reload] = useState(0)
  const seq = useRef(0),
    previous = useRef<number[]>([])
  const refresh = useCallback(async (focus?: number, wanted: () => boolean = () => true) => {
    const id = ++seq.current
    const snapshot = await api<Snapshot>('bootstrap')
    if (seq.current !== id || !wanted()) return
    if (catalogVersion.current && catalogVersion.current !== snapshot.active) {
      previous.current = []
      choose(null)
    }
    catalogVersion.current = snapshot.active
    if (english(snapshot.settings.locale)) for (const w of snapshot.works) w.displayTitle = w.title
    set(snapshot)
    if (focus) choose(focus)
    fail('')
  }, [])
  const start = () => {
    fail('')
    refresh().catch((e) => (data ? say(String(e)) : fail(String(e))))
  }
  useEffect(start, [])
  useEffect(() => {
    if (!notice) return
    const t = setTimeout(() => say(''), 3700)
    return () => clearTimeout(t)
  }, [notice])
  const work = data?.works.find((w) => w.id === selected)
  function select(id: number | null) {
    if (id === null) previous.current = []
    else if (work && work.id !== id) previous.current.push(work.id)
    choose(id)
  }
  function back() {
    choose(previous.current.pop() ?? null)
  }
  function close() {
    show('')
    task(undefined)
    dropped('')
    options([])
  }
  function edit(t: EditorTask) {
    close()
    task(t)
  }
  function panelFor(name: string) {
    if (name === 'hub') {
      if (active) return say('请等待下载完成后再切换')
      void Promise.all([markQueue.current, saveQueue.current]).then(browse)
      return
    }
    if (name === 'refresh') {
      void Promise.all([markQueue.current, saveQueue.current])
        .then(() => refresh())
        .then(() => {
          if (!active) reload((n) => n + 1)
        })
        .catch((e) => say(String(e)))
      return
    }
    if (name === 'manual') return edit({ kind: 'manual' })
    if (name === 'batch') return edit({ kind: 'batch', works: rows })
    if (name === 'import' || name === 'folder') {
      const folder = name === 'folder'
      open({
        multiple: true,
        directory: folder,
        ...(folder ? {} : { filters: [{ name: 'EPUB / PDF', extensions: ['epub', 'pdf'] }] }),
      })
        .then((paths) => {
          if (paths?.length) edit({ kind: 'import', paths })
        })
        .catch((e) => say(String(e)))
      return
    }
    close()
    show(name)
  }
  function download(r: DownloadRequest) {
    show(r.search ? 'provider' : 'jobs')
    send(r)
  }
  const menuAction = useRef(panelFor)
  menuAction.current = panelFor
  useEffect(() => {
    if (!desktop) return
    const l = listen<string>('omni-panel', ({ payload }) => {
      if (!document.querySelector('dialog[open]')) menuAction.current(payload)
    })
    return () => {
      l.then((off) => off())
    }
  }, [])
  const markQueue = useRef(Promise.resolve())
  const saveQueue = useRef(Promise.resolve())
  useReturn(() => {
    if (!data) return
    // The click that brings the window back may already change something. Marks
    // wait for this snapshot, and a newer view setting wins over it. Nobody
    // asked for this refresh, so a failure keeps the current view.
    const view = saveQueue.current
    markQueue.current = Promise.all([markQueue.current, view])
      .then(() => refresh(undefined, () => saveQueue.current === view))
      .catch(() => {})
  })
  function saveView(patch: { layout: string } | { seriesOrder: string[] }) {
    set((d) => d && { ...d, settings: { ...d.settings, ...patch } })
    // Rapid keyboard moves must reach disk in the same order as the UI.
    const save = saveQueue.current.then(async () => {
      try {
        await api('settings', patch)
      } catch (e) {
        say(String(e))
        if (saveQueue.current === save) await refresh().catch((err) => say(String(err)))
      }
    })
    saveQueue.current = save
  }
  function mark(kind: string, item: string, value: string) {
    markQueue.current = markQueue.current
      .then(async () => {
        const shelf = await api<Shelf>('mark', { kind, item, value })
        set((d) => d && { ...d, shelf })
      })
      .catch((e) => say(String(e)))
  }
  function copy(id: number) {
    navigator.clipboard
      .writeText(
        (remote ? remote + '/#book/' : 'omni://book/') +
          id +
          (library === 'main' ? '' : '?library=' + library) +
          (visit.place.id === 'primary' ? '' : (library === 'main' ? '?' : '&') + 'place=' + visit.place.id),
      )
      .then(
        () => say('已复制作品链接'),
        () => say('无法访问剪贴板'),
      )
  }
  const index = rows.findIndex((w) => w.id === selected)
  useEffect(() => {
    const listener = (e: KeyboardEvent) => {
      if (document.querySelector('dialog[open]') || e.defaultPrevented) return
      const keys = e.ctrlKey || e.metaKey
      if (keys) {
        const key = e.key.toLowerCase()
        if (!['o', 'j', ',', '['].includes(key) && !(e.shiftKey && key === 'h')) return
        e.preventDefault()
        if (key === 'h') {
          select(null)
          home((t) => t + 1)
        } else if (key === '[') back()
        else panelFor(key === 'o' ? 'import' : key === 'j' ? 'jobs' : 'settings')
        return
      }
      if (e.key === 'Escape') {
        select(null)
        return
      }
      if ((e.target as HTMLElement).matches('input,select,textarea,[role=slider]') || !work || index < 0)
        return
      const next =
        e.key === 'ArrowLeft' ? rows[index - 1] : e.key === 'ArrowRight' ? rows[index + 1] : undefined
      if (next) select(next.id)
    }
    window.addEventListener('keydown', listener)
    return () => window.removeEventListener('keydown', listener)
  })
  useEffect(() => {
    function receive(paths: string[]) {
      if (document.querySelector('dialog[open]')) return
      if (paths.length === 1 && /\.(omnicatalog|stcatalog)$/i.test(paths[0])) {
        dropped(paths[0])
        show('catalog')
      } else if (paths.length) edit({ kind: 'import', paths })
    }
    if (!desktop) {
      const over = (e: DragEvent) => e.preventDefault()
      const drop = (e: DragEvent) => {
        e.preventDefault()
        if (e.dataTransfer?.files.length) receive(picked(e.dataTransfer.files))
      }
      const route = () => {
        if (location.hash.startsWith('#book/')) link('omni://' + location.hash.slice(1))
      }
      route()
      window.addEventListener('hashchange', route)
      window.addEventListener('dragover', over)
      window.addEventListener('drop', drop)
      return () => {
        window.removeEventListener('hashchange', route)
        window.removeEventListener('dragover', over)
        window.removeEventListener('drop', drop)
      }
    }
    const drop = getCurrentWebview().onDragDropEvent((e) => {
      if (e.payload.type === 'drop') receive(e.payload.paths)
    })
    const opened = onOpenUrl((urls) => link(urls[0] || ''))
    return () => {
      for (const l of [drop, opened]) l.then((un) => un())
    }
  }, [])
  useEffect(() => {
    if (!data || !url || panel || editor) return
    link('')
    const scoped = new URLSearchParams(url.split('?')[1] || '')
    if (
      (scoped.get('library') || 'main') !== library ||
      (scoped.get('place') || 'primary') !== visit.place.id
    )
      return say('请先切换到链接所属媒体库')
    const match = /^omni(?:-media-preview)?:\/\/book\/(\d+)$/.exec(url.split('?')[0])
    if (!match) return say('无效的作品链接')
    const id = Number(match[1])
    const exact = data.works.find((w) => w.id === id)
    const hits =
      scoped.get('legacy') === '1'
        ? data.works.filter((w) => w.legacy?.includes(id))
        : exact
          ? [exact]
          : data.works.filter((w) => w.aliases?.includes(id))
    if (hits.length === 1) select(hits[0].id)
    else if (hits.length) options(hits)
    else say('当前媒体库中没有这部作品')
  }, [data, url, panel, editor])
  const updates = useUpdates(!!data)
  const busy = !!active || !!editor || ['database', 'catalog'].includes(panel)
  useEffect(() => {
    if (!desktop) return
    const win = getCurrentWindow()
    void api('busy', { value: busy })
    const quit = listen('omni-quit', async () => {
      if (await confirm('退出会中断当前操作，确定退出？', { title: 'Omni Library', kind: 'warning' }))
        await invoke('quit')
    })
    const event = win.onCloseRequested(async (e) => {
      if (updates.installing) {
        e.preventDefault()
        return
      }
      if (navigator.platform.includes('Mac')) {
        e.preventDefault()
        await win.hide()
        return
      }
      if (!busy) return
      e.preventDefault()
      if (
        await confirm('仍有操作进行中，退出将中断未完成的任务。确定退出？', {
          title: 'Omni Library',
          kind: 'warning',
        })
      )
        await getCurrentWindow().destroy()
    })
    return () => {
      event.then((un) => un())
      quit.then((un) => un())
    }
  }, [busy, updates.installing])
  useEffect(() => {
    if (!panel && !editor) forgetFiles()
  }, [panel, editor])
  const s = data?.settings
  useEffect(() => {
    if (!s) return
    const root = document.documentElement
    const { locale, theme, hue, sat } = s
    const appearance = { locale, theme, hue, sat }
    if (!remote) localStorage.setItem('omni.appearance', JSON.stringify(appearance))
    applyAppearance(appearance)
    root.style.setProperty('--fit', s.fit ? 'cover' : 'contain')
    root.style.setProperty('--radius', s.rad + 'px')
    root.classList.toggle('reduced', s.motion)
  }, [s])
  if (!data)
    return (
      <div className="start" data-tauri-drag-region>
        <LibraryBig size={46} />
        <h2>Omni Library</h2>
        {error ? (
          <>
            <p role="alert">{error}</p>
            <button onClick={start}>重试</button>
            <button onClick={browse}>媒体库</button>
            {remote && <button onClick={disconnect}>断开连接</button>}
          </>
        ) : (
          <p>{remote ? '正在打开服务端媒体库…' : '正在打开本机媒体库…'}</p>
        )}
      </div>
    )
  const props = { data, close, notify: say, refresh }
  return (
    <>
      <Browser
        data={data}
        locationName={visit.place.name}
        bookName={route.name}
        lock={vault.unlocked ? vault.lock : undefined}
        selected={work?.id ?? null}
        select={select}
        saveView={saveView}
        panel={panelFor}
        mark={mark}
        visible={visible}
        active={active}
        back={back}
        copyLink={copy}
        edit={(w) => edit({ kind: 'edit', work: w, code: codeOf(w, data.settings.locale) })}
        addVersion={(w) => edit({ kind: 'manual', work: w, code: codeOf(w, data.settings.locale) })}
        homeTick={tick}
      >
        {work && (
          <Inspector
            {...props}
            key={generation + ':' + work.id}
            work={work}
            busy={busy}
            prev={index > 0 ? rows[index - 1] : undefined}
            next={index >= 0 ? rows[index + 1] : undefined}
            select={select}
            close={() => select(null)}
            edit={edit}
            download={download}
            copy={() => copy(work.id)}
            mark={mark}
          />
        )}
      </Browser>
      {updates.prompt && !busy && !panel && !choices.length && !request && (
        <UpdatePrompt
          updates={updates}
          locale={data.settings.locale}
          flush={() => Promise.all([markQueue.current, saveQueue.current])}
        />
      )}
      {panel === 'connection' && (
        <Modal title="媒体库连接" close={close}>
          <ConnectionPanel locale={s?.locale} blocked={!!active} />
        </Modal>
      )}
      {editor && (
        <Suspense fallback={null}>
          <Editor {...props} task={editor} />
        </Suspense>
      )}
      {['database', 'catalog', 'trash'].includes(panel) && (
        <DataPanel {...props} path={path} kind={panel} active={active} panel={panelFor} />
      )}
      {(panel === 'settings' || panel === 'zlibrary') && (
        <Preferences
          {...props}
          updates={updates}
          downloading={!!active}
          panel={panelFor}
          initialPage={panel === 'zlibrary' ? 'Z-Library' : '首页'}
        />
      )}
      <Downloads
        key={generation}
        {...props}
        panel={panel === 'jobs' || panel === 'sources' || panel === 'provider' ? panel : null}
        request={request}
        clearRequest={() => send(null)}
        openAccount={() => panelFor('zlibrary')}
        active={count}
      />
      {!!choices.length && (
        <Modal title="选择旧链接对应的作品" close={close}>
          {choices.map((w) => (
            <button
              className="group"
              key={w.id}
              onClick={() => {
                close()
                select(w.id)
              }}
            >
              {w.title} · {w.series}
            </button>
          ))}
        </Modal>
      )}
      {notice && (
        <div className="toast" role="status" onClick={() => say('')}>
          {notice}
        </div>
      )}
    </>
  )
}
const freshView = (): HubView => ({
  shelf: '',
  kind: '',
  query: '',
  compact: false,
  favorites: false,
  scroll: 0,
})
type Page = 'types' | 'books' | 'items'
function Workspace({ visit, exit, initialURL }: { visit: Visit; exit: () => void; initialURL: string }) {
  const [page, go] = useState<Page>('types'),
    [category, filter] = useState<Kind | ''>(''),
    [book, read] = useState<BookRoute>()
  const [data, set] = useState<Data>(),
    [error, fail] = useState(''),
    [revision, reload] = useState(0)
  const api = useApi()
  const views = useRef(new Map<string, HubView>())
  const session = usePrivate()
  const pending = useRef(initialURL)
  const unlocked = session.unlocked
  const back = () => {
    go('types')
    filter('')
  }
  const previous = () => {
    read(undefined)
    reload((i) => i + 1)
  }
  const openLink = (raw: string, info?: Data) => {
    if (!raw || book) return
    if (!info) {
      pending.current = raw
      return
    }
    const params = new URLSearchParams(raw.split('?')[1] || '')
    const id = params.get('library') || 'main'
    const found = info.libraries.find((l) => l.kind === 'book' && l.id === id && !l.archived)
    if ((params.get('place') || 'primary') !== visit.place.id || !found) {
      fail('请先选择或解锁链接所属的媒体库')
      return
    }
    read({ id, name: found.name, url: raw })
  }
  useEffect(() => {
    if (book || page === 'items') return
    let live = true
    fail('')
    api<Data>('libraries', { action: remote ? 'browse' : 'overview' })
      .then((v) => {
        if (!live) return
        set(v)
        const raw = pending.current
        pending.current = ''
        if (raw) openLink(raw, v)
      })
      .catch((e) => {
        if (live) fail(String(e))
      })
    return () => {
      live = false
    }
  }, [revision, unlocked, page, book])
  useReturn(() => {
    if (!data || book || page === 'items') return
    void api<Data>('libraries', { action: remote ? 'browse' : 'overview' })
      .then(set)
      .catch(() => {})
  })
  useEffect(() => {
    if (!desktop || book) return
    const events = onOpenUrl((urls) => openLink(urls[0], data))
    return () => {
      void events.then((stop) => stop())
    }
  }, [book, data])
  function choose(k: Kind | '') {
    if (k === 'book') {
      const books = data?.libraries.filter((l) => l.kind === 'book' && !l.archived) || []
      if (books.length === 1) {
        read({ id: books[0].id, name: books[0].name })
        return
      }
      if (books.length > 1) {
        go('books')
        return
      }
    }
    filter(k)
    if (!views.current.has(k)) views.current.set(k, freshView())
    go('items')
  }
  async function leave() {
    if (page === 'books') {
      back()
      return
    }
    try {
      if (visit.place.paired) await stopPlayback()
      if (remote) {
        if (!playingAt('remote')) await selectSpace('primary')
      } else await locations('leave', { session: visit.session, keepPlaying: playingAt(visit.session) })
      clearCoverSession()
      forgetFiles()
      exit()
    } catch (e) {
      fail(String(e))
    }
  }
  if (book)
    return (
      <Library.Provider key={book.id} value={book.id}>
        <App route={book} visit={visit} browse={previous} />
      </Library.Provider>
    )
  if (page === 'items')
    return (
      <Hub
        key={category}
        openFilm={(w, k) => {
          views.current.set(k, { ...freshView(), shelf: w.library, focus: w.library + ':' + w.id })
          choose(k)
        }}
        place={visit.place.name}
        paired={visit.place.paired}
        category={category}
        view={views.current.get(category)!}
        back={back}
        openBook={read}
      />
    )
  return (
    <Categories
      visit={visit}
      data={data}
      picker={page === 'books'}
      error={error}
      back={leave}
      choose={choose}
      book={read}
      retry={() => reload((i) => i + 1)}
      manage={() => choose(page === 'books' ? 'book' : '')}
    />
  )
}

function Root() {
  const [visit, enter] = useState<Visit>()
  const [connected, online] = useState(!!remote)
  const first = useRef(true)
  const [initialURL, url] = useState(() =>
    !desktop && location.hash.startsWith('#book/') ? 'omni://' + location.hash.slice(1) : '',
  )
  const privateSession = usePrivateSession()
  const [problem, fail] = useState('')
  useEffect(() => {
    if (!visit?.place.paired) return
    let last = 0
    const touch = () => {
      if (Date.now() - last > 15000) {
        last = Date.now()
        void pair('touch', { session: visit.session }).catch(() => {})
      }
    }
    const events = ['pointerdown', 'keydown', 'wheel']
    const stop = listen('pair-locked', () => location.reload())
    for (const evt of events) window.addEventListener(evt, touch)
    return () => {
      for (const evt of events) window.removeEventListener(evt, touch)
      void stop.then((off) => off())
    }
  }, [visit])
  const checked = useRef(false)
  useEffect(() => {
    if (!desktop || visit || connected) return
    let live = true
    async function deep(raw: string) {
      if (!live || !/^omni(?:-media-preview)?:\/\/book\/\d+/.test(raw)) return
      const id = new URLSearchParams(raw.split('?')[1] || '').get('place') || 'primary'
      try {
        const next = await locations<Visit>('enter', { id })
        if (live) {
          url(raw)
          enter(next)
        }
      } catch (e) {
        if (live) fail(String(e))
      }
    }
    const stop = onOpenUrl((urls) => void deep(urls[0] || ''))
    if (!checked.current) {
      checked.current = true
      void getCurrent()
        .then((urls) => deep(urls?.[0] || ''))
        .catch(() => {})
    }
    return () => {
      live = false
      void stop.then((off) => off())
    }
  }, [visit, connected])
  const access = visit?.place.id === 'primary' ? privateSession : { ...privateSession, files: undefined }
  if (privateSession.locking)
    return (
      <main className="start">
        <LibraryBig />
      </main>
    )
  return (
    <PrivateContext.Provider value={access}>
      {macPlayer && <PairPrompt />}
      {ios && (!visit || remote) && <CatalogInbox />}
      {visit ? (
        <PlaybackPlace.Provider value={visit.place.id}>
          <PlaceContext.Provider value={visit.session}>
            <Workspace
              key={visit.session + ':' + privateSession.revision}
              visit={visit}
              initialURL={initialURL}
              exit={() => {
                enter(undefined)
                url('')
                fail('')
              }}
            />
          </PlaceContext.Provider>
        </PlaybackPlace.Provider>
      ) : connected ? (
        <CloudPicker
          auto={first.current}
          enter={(v) => {
            first.current = false
            enter(v)
          }}
        />
      ) : desktop ? (
        <>
          <Start
            enter={(v) => {
              url('')
              enter(v)
            }}
          />
          {problem && (
            <p role="alert" className="toast">
              {problem}
            </p>
          )}
        </>
      ) : (
        <main className="start">
          <LibraryBig size={46} />
          <h2>Omni Library</h2>
          <ConnectionPanel ready={() => online(true)} />
        </main>
      )}
    </PrivateContext.Provider>
  )
}
try {
  applyAppearance(JSON.parse(localStorage.getItem('omni.appearance') || '{}'))
} catch {
  /* fall back to the bundled theme */
}
if (apple) document.documentElement.classList.add('apple')
if (iphone) document.documentElement.classList.add('iphone')
if (ios) adoptTouch()
const root = createRoot(document.getElementById('root')!)
initialize().then(
  () => root.render(<Root />),
  () => root.render(<div className="start">无法读取连接状态，请重启应用。</div>),
)
