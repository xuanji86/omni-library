import { PairForm, PairTools, pair, type Paired } from './Pairing'
import { listen } from '@tauri-apps/api/event'
import { useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import {
  ArrowLeft,
  ArrowUpRight,
  Check,
  ChevronRight,
  Cloud,
  FolderOpen,
  HardDrive,
  LibraryBig,
  LockKeyhole,
  MoreHorizontal,
  Monitor,
  Plus,
  RefreshCw,
  Search,
  Settings2,
  Unplug,
} from 'lucide-react'
import logo from '../src-tauri/icons/128x128.png'
import { ConnectionPanel } from './ConnectionPanel'
import { desktop, open, remote } from './connection'
import { Modal } from './ui'
import { macPlayer } from './Cinema'
import { usePrivate, Password, LocalSettings } from './Private'
import { privateKind, kinds, types, type Kind, type Data, type BookRoute } from './Hub'
import { translator } from './i18n'
import './places.css'

export type Place = {
  paired?: boolean
  id: string
  name: string
  managed: boolean
  online: boolean
  path?: string
}
export type Visit = { session: string; place: Place }
export const locations = <R,>(action: string, args: object = {}) =>
  invoke<R>('locations', { req: { action, ...args } })
const tr = () => translator(document.documentElement.lang === 'en' ? 'en' : 'zh')
export function Privacy({ onUnlock }: { onUnlock?: () => void }) {
  const t = tr(),
    vault = usePrivate()
  const [prompt, ask] = useState(false),
    [settings, show] = useState(false)
  if (!macPlayer || remote) return null
  return (
    <>
      <button
        onClick={() => (vault.unlocked ? vault.lock() : ask(true))}
        title={t(vault.unlocked ? '立即锁定' : '密码入口')}
      >
        <LockKeyhole />
        {t(vault.unlocked ? '立即锁定' : '解锁')}
      </button>
      <button onClick={() => show(true)} aria-label={t('本机设置')} title={t('本机设置')}>
        <Settings2 />
      </button>
      {prompt && <Password t={t} close={() => ask(false)} onUnlock={onUnlock} />}
      {settings && (
        <Modal title={t('本机设置')} close={() => show(false)}>
          <LocalSettings
            t={t}
            onUnlock={() => {
              show(false)
              onUnlock?.()
            }}
          />
        </Modal>
      )}
    </>
  )
}
function Brand() {
  return (
    <div className="place-brand" data-tauri-drag-region>
      <img src={logo} alt="" />
      Omni Library
    </div>
  )
}
export function Start({ enter }: { enter: (visit: Visit) => void }) {
  const t = tr()
  const [pairs, setPairs] = useState<Paired[]>([]),
    [unlock, ask] = useState<Paired>()
  const [pairing, startPair] = useState<{ source?: Place; initial?: string; path?: string }>()
  const [both, link] = useState(false)
  const [places, list] = useState<Place[]>(),
    [error, fail] = useState(''),
    [busy, wait] = useState(false)
  const [form, edit] = useState<Place | 'new' | 'server'>(),
    [path, folder] = useState<string>(),
    [issue, status] = useState('')
  async function refresh() {
    fail('')
    try {
      list(await locations<Place[]>('list'))
      if (macPlayer) setPairs(await pair<Paired[]>('list'))
    } catch (e) {
      fail(String(e))
    }
  }
  useEffect(() => {
    void refresh()
    if (macPlayer) {
      const sub = listen('pair-status', () => void refresh())
      return () => {
        void sub.then((off) => off())
      }
    }
  }, [])
  function close() {
    link(false)
    edit(undefined)
    folder(undefined)
    status('')
  }
  async function save(name: string) {
    if (busy || !form || form === 'server') return
    if (form === 'new' && both) {
      startPair({ initial: name, path })
      close()
      return
    }
    wait(true)
    status('')
    try {
      if (form === 'new') await locations('create', { name, path })
      else await locations('rename', { id: form.id, name })
      await refresh()
      close()
    } catch (e) {
      status(String(e))
    } finally {
      wait(false)
    }
  }
  async function start(p: Place) {
    if (busy) return
    wait(true)
    fail('')
    try {
      enter(await locations<Visit>('enter', { id: p.id }))
    } catch (e) {
      await refresh()
      fail(String(e))
    } finally {
      wait(false)
    }
  }
  return (
    <div className="place-page">
      <header className="place-bar" data-tauri-drag-region>
        <Brand />
        <span className="grow" data-tauri-drag-region />
        <button disabled={busy} title={t('刷新')} aria-label={t('刷新')} onClick={refresh}>
          <RefreshCw />
        </button>
        <Privacy />
      </header>
      <main className="place-body">
        <div className="place-heading">
          <div>
            <h1>{t('选择媒体库')}</h1>
            <p>{t('打开这台电脑上的资料，或连接自己的服务器。')}</p>
          </div>
        </div>
        {error && <p role="alert">{error}</p>}
        <div className="location-grid">
          {places?.map((p, i) => {
            const Icon = p.online ? (p.managed ? Monitor : HardDrive) : Unplug
            return (
              <div className="location-slot" key={p.id}>
                <button
                  disabled={busy}
                  className={'location-card tone-' + (p.online ? i % 4 : 'offline')}
                  data-ready="true"
                  aria-label={p.name}
                  onClick={() => start(p)}
                >
                  <span className="place-art">
                    <Icon />
                  </span>
                  <strong>{p.name}</strong>
                  <small>
                    <i className={p.online ? 'online' : ''} />
                    {p.online ? (p.managed ? t('本机 · 离线可用') : p.path) : t('不可用 · 接入原存储后重试')}
                  </small>
                </button>
                <button
                  className="place-more"
                  aria-label={t('重命名') + ' ' + p.name}
                  title={t('重命名')}
                  onClick={() => edit(p)}
                >
                  <MoreHorizontal />
                </button>
              </div>
            )
          })}
          {pairs.map((p) => (
            <button
              key={p.id}
              className="location-card tone-cloud"
              onClick={() => {
                status('')
                if (p.pending) {
                  void pair('detach', { id: p.id }).then(refresh, (e) => fail(String(e)))
                  return
                }
                ask(p)
              }}
            >
              <span className="place-art">
                <LockKeyhole />
              </span>
              <strong>
                {p.name}
                {p.pending ? ' · 重试卸载' : ''}
              </strong>
              <small>加密配对 · {p.status || '输入密码打开'}</small>
            </button>
          ))}
          {places && (
            <>
              <button
                className="location-card tone-cloud"
                onClick={() => edit('server')}
                aria-label={t('自部署服务器')}
              >
                <span className="place-art">
                  <Cloud />
                </span>
                <ArrowUpRight className="place-arrow" />
                <strong>{t('自部署服务器')}</strong>
                <small>{t('通过地址和访问令牌连接')}</small>
              </button>
              <button
                className="location-card place-new"
                onClick={() => edit('new')}
                aria-label={t('新建本机媒体库')}
              >
                <span className="place-art">
                  <Plus />
                </span>
                <strong>{t('新建本机媒体库')}</strong>
                <small>{t('独立保存媒体、记录与下载配置')}</small>
              </button>
            </>
          )}
        </div>
        {!places && !error && <small>{t('正在载入…')}</small>}
      </main>
      {pairing && (
        <PairForm
          {...pairing}
          close={() => startPair(undefined)}
          done={() => {
            startPair(undefined)
            void refresh()
          }}
        />
      )}
      {unlock && (
        <Modal
          title="解锁配对库"
          close={() => {
            if (!busy) ask(undefined)
          }}
        >
          <form
            className="place-form"
            onSubmit={async (e) => {
              e.preventDefault()
              wait(true)
              status('')
              try {
                enter(
                  await pair<Visit>('open', {
                    id: unlock.id,
                    password: new FormData(e.currentTarget).get('password'),
                    token: new FormData(e.currentTarget).get('token'),
                  }),
                )
              } catch (e) {
                status(String(e))
              } finally {
                wait(false)
              }
            }}
          >
            <strong>{unlock.name}</strong>
            <label>
              备份密码
              <input name="password" type="password" autoFocus required autoComplete="off" />
            </label>
            <details>
              <summary>重新授权云端连接</summary>
              <small>{unlock.address}</small>
              <label>
                更新访问令牌（可选）
                <input type="password" name="token" autoComplete="off" />
              </label>
            </details>
            {issue && <p role="alert">{issue}</p>}
            <button className="primary" disabled={busy}>
              {busy ? '正在打开…' : '解锁并打开'}
            </button>
          </form>
        </Modal>
      )}
      {form === 'server' ? (
        <Modal title={t('自部署服务器')} close={close}>
          <ConnectionPanel locale={document.documentElement.lang} />
        </Modal>
      ) : (
        form && (
          <Modal
            title={t(form === 'new' ? '新建本机媒体库' : '重命名')}
            close={() => {
              if (!busy) close()
            }}
          >
            <form
              className="place-form"
              onSubmit={(e) => {
                e.preventDefault()
                void save(String(new FormData(e.currentTarget).get('name')).trim())
              }}
            >
              <label>
                {t('媒体库名称')}
                <input
                  name="name"
                  autoFocus
                  required
                  maxLength={80}
                  defaultValue={form === 'new' ? '' : form.name}
                />
              </label>
              {macPlayer &&
                (form === 'new' ? (
                  <label className="pair-agree">
                    <input type="checkbox" checked={both} onChange={(e) => link(e.target.checked)} />
                    同时在云端创建 · 端到端加密
                  </label>
                ) : (
                  <button
                    type="button"
                    onClick={() => {
                      startPair({ source: form, initial: form.name })
                      close()
                    }}
                  >
                    整库备份到云端…
                  </button>
                ))}
              {form === 'new' && (
                <>
                  <label>
                    {t('存储位置')}
                    <output>{path || t('默认 · 应用数据目录')}</output>
                  </label>
                  <div className="line">
                    <button
                      type="button"
                      onClick={async () => {
                        try {
                          const choice = await open({ directory: true, multiple: false })
                          if (choice) folder(choice)
                        } catch (e) {
                          status(String(e))
                        }
                      }}
                    >
                      <FolderOpen />
                      {t('选择空目录…')}
                    </button>
                    {path && (
                      <button type="button" onClick={() => folder(undefined)}>
                        {t('恢复默认')}
                      </button>
                    )}
                  </div>
                  <small>{t('可选择外置硬盘上的空目录。请保持该位置可用。')}</small>
                </>
              )}
              {issue && <p role="alert">{issue}</p>}
              <div className="line">
                <span className="grow" />
                <button type="button" onClick={close} disabled={busy}>
                  {t('取消')}
                </button>
                <button className="primary" disabled={busy}>
                  <Check />
                  {t(form === 'new' ? (both ? '继续配对' : '创建') : '保存')}
                </button>
              </div>
            </form>
          </Modal>
        )
      )}
    </div>
  )
}

export function Categories({
  visit,
  data,
  back,
  choose,
  book,
  picker,
  manage,
  retry,
  error,
}: {
  visit: Visit
  data?: Data
  back: () => void
  choose: (kind: Kind | '') => void
  book: (b: BookRoute) => void
  picker: boolean
  manage: () => void
  retry: () => void
  error: string
}) {
  const t = tr()
  const active = data?.libraries.filter((l) => !l.archived) ?? []
  const vault = usePrivate()
  const totals = new Map(active.map((l) => [l.id, l.count ?? 0]))
  for (const w of data?.items ?? []) if (!w.archived) totals.set(w.library, (totals.get(w.library) || 0) + 1)
  const books = active.filter((l) => l.kind === 'book')
  const exit = picker
    ? t('返回资源类型')
    : visit.place.paired
      ? '锁定并返回'
      : remote
        ? '切换云端库'
        : t('切换媒体库')
  return (
    <div className="place-page">
      <header className="place-bar" data-tauri-drag-region>
        <button onClick={back} aria-label={exit} title={exit}>
          <ArrowLeft />
          {exit}
        </button>
        <span className="place-current">{visit.place.name}</span>
        {visit.place.paired && <PairTools visit={visit} reload={retry} />}
        <span className="grow" data-tauri-drag-region />
        <button onClick={retry} title={t('刷新')} aria-label={t('刷新')}>
          <RefreshCw />
        </button>
        <Privacy />
      </header>
      <main className="place-body">
        <div className="place-heading">
          <div>
            <h1>{t(picker ? '选择书库' : '资源类型')}</h1>
            <p>{t(picker ? '打开独立的电子书架' : '浏览当前媒体库中的资源')}</p>
          </div>
          {data && (
            <button onClick={manage} aria-label={t(picker ? '管理书库' : '全部媒体')}>
              <Search />
              {t(picker ? '管理书库' : '全部媒体')}
              <ChevronRight />
            </button>
          )}
        </div>
        {error ? (
          <p role="alert">{error}</p>
        ) : !data ? (
          <p>{t('正在载入…')}</p>
        ) : picker ? (
          <div className="location-grid">
            {books.map((b, i) => (
              <button
                key={b.id}
                className={'location-card tone-' + (i % 4)}
                aria-label={b.name}
                onClick={() => book({ id: b.id, name: b.name })}
              >
                <span className="place-art">
                  <LibraryBig />
                </span>
                <strong>{b.name}</strong>
                <small>
                  {b.hidden && <LockKeyhole />}
                  {(totals.get(b.id) || 0).toLocaleString()} {t('部')}
                </small>
              </button>
            ))}
          </div>
        ) : (
          <div className="type-grid">
            {types.map((k, i) => {
              const [name, Icon] = kinds[k]
              const shelves = active.filter((l) => l.kind === k)
              const count =
                shelves.reduce((n, s) => n + (totals.get(s.id) || 0), 0) +
                (k === 'book' ? 0 : (vault.files?.filter((f) => privateKind(f) === k).length ?? 0))
              return (
                <button
                  key={k}
                  className={'type-card tone-' + i}
                  onClick={() => choose(k)}
                  aria-label={t(name)}
                >
                  <span className="place-art">
                    <Icon />
                  </span>
                  <span>
                    <strong>{t(name)}</strong>
                    <small>
                      {count.toLocaleString()} {t('项')}
                    </small>
                  </span>
                  <ChevronRight className="type-next" />
                </button>
              )
            })}
          </div>
        )}
      </main>
    </div>
  )
}
