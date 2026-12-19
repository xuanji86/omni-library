import { desktop, remote, initialize, disconnect, picked, forgetFiles } from './connection'
import { useUpdates, UpdatePrompt } from './Updates'
import { ConnectionPanel } from './ConnectionPanel'
import { listen } from '@tauri-apps/api/event'
import { invoke } from '@tauri-apps/api/core'
import { english } from './i18n'
import { useCallback, useEffect, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { getCurrent, onOpenUrl } from '@tauri-apps/plugin-deep-link'
import { LibraryBig } from 'lucide-react'
import './style.css'
import { api, open, confirm, type Snapshot, type Work, type DownloadRequest, type Shelf } from './api'
import { Modal } from './ui'
import { Browser } from './Browser'
import { Editor, type EditorTask } from './Editor'
import { Downloads } from './Downloads'
import { Preferences } from './Preferences'
import { Inspector, codeOf } from './Detail'
import { DataPanel } from './DataPanels'

function App() {
  const catalogVersion = useRef('')
  const [data, set] = useState<Snapshot>(),
    [error, fail] = useState(''),
    [notice, say] = useState(''),
    [tick, home] = useState(0)
  const [selected, choose] = useState<number | null>(null),
    [rows, visible] = useState<Work[]>([]),
    [panel, show] = useState(''),
    [active, count] = useState(0)
  const [editor, task] = useState<EditorTask>(),
    [path, dropped] = useState(''),
    [request, send] = useState<DownloadRequest | null>(null)
  const [choices, options] = useState<Work[]>([]),
    [url, link] = useState('')
  const [generation, reload] = useState(0)
  const seq = useRef(0),
    previous = useRef<number[]>([])
  const refresh = useCallback(async (focus?: number) => {
    const id = ++seq.current
    const snapshot = await api<Snapshot>('bootstrap')
    if (seq.current !== id) return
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
    navigator.clipboard.writeText((remote ? remote + '/#book/' : 'omni://book/') + id).then(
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
    getCurrent()
      .then((urls) => {
        if (urls?.length) link(urls[0])
      })
      .catch(() => {})
    return () => {
      for (const l of [drop, opened]) l.then((un) => un())
    }
  }, [])
  useEffect(() => {
    if (!data || !url || panel || editor) return
    link('')
    const match = /^omni:\/\/book\/(\d+)(\?legacy=1)?$/.exec(url)
    if (!match) return say('无效的作品链接')
    const id = Number(match[1])
    const exact = data.works.find((w) => w.id === id)
    const hits = match[2]
      ? data.works.filter((w) => w.legacy?.includes(id))
      : exact
        ? [exact]
        : data.works.filter((w) => w.aliases?.includes(id))
    if (hits.length === 1) select(hits[0].id)
    else if (hits.length) options(hits)
    else say('当前书库中没有这部作品')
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
    root.lang = english(s.locale) ? 'en' : 'zh-CN'
    root.style.colorScheme = s.theme === 'system' ? 'light dark' : s.theme
    root.style.setProperty('--accent', 'hsl(' + s.hue + ' ' + s.sat + '% 55%)')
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
            {remote && <button onClick={disconnect}>断开连接</button>}
          </>
        ) : (
          <p>{remote ? '正在打开服务端书库…' : '正在打开本机书库…'}</p>
        )}
      </div>
    )
  const props = { data, close, notify: say, refresh }
  return (
    <>
      <Browser
        data={data}
        selected={work?.id ?? null}
        select={select}
        saveView={saveView}
        panel={panelFor}
        mark={mark}
        visible={visible}
        active={active}
        back={back}
        canBack={!!work}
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
        <Modal title="书库连接" close={close}>
          <ConnectionPanel locale={s?.locale} blocked={!!active} />
        </Modal>
      )}
      {editor && <Editor {...props} task={editor} />}
      {['database', 'catalog', 'trash'].includes(panel) && (
        <DataPanel {...props} path={path} kind={panel} active={active} panel={panelFor} />
      )}
      {(panel === 'settings' || panel === 'zlibrary') && (
        <Preferences
          {...props}
          updates={updates}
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
function Root() {
  const [ready, setReady] = useState(desktop)
  return ready ? (
    <App />
  ) : (
    <main className="start">
      <LibraryBig size={46} />
      <h2>Omni Library</h2>
      <ConnectionPanel ready={() => setReady(true)} />
    </main>
  )
}
const root = createRoot(document.getElementById('root')!)
initialize().then(
  () => root.render(<Root />),
  () => root.render(<div className="start">无法读取连接状态，请重启应用。</div>),
)
