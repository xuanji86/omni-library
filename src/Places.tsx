import { confirm, size } from './api'
import { PairForm, PairTools, pair, type Paired } from './Pairing'
import { listen } from '@tauri-apps/api/event'
import { useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import {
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
  Smartphone,
  Tablet,
  Plus,
  RefreshCw,
  Search,
  Settings2,
  Unplug,
} from 'lucide-react'
import logo from '../src-tauri/icons/128x128.png'
import { ConnectionPanel } from './ConnectionPanel'
import { apple, desktop, ios, open, remote } from './connection'
import { BackIcon, Modal } from './ui'
import { LanLock, NearbyMacs, ShareButton } from './Share'
import { macPlayer } from './Cinema'
import { usePrivate, Password, LocalSettings } from './Private'
import { privateKind, kinds, types, type Kind, type Data, type BookRoute } from './Hub'
import { translator } from './i18n'
import './places.css'

export type Place = {
  removed?: boolean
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
const device = !ios ? Monitor : /iPhone|iPod/.test(navigator.userAgent) ? Smartphone : Tablet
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
    stats('')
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
  const [usage, stats] = useState('')
  async function action(cmd: string, p: Place) {
    wait(true)
    status('')
    try {
      if (
        cmd === 'detach' &&
        !(await confirm('从首页移除「' + p.name + '」？保留所有磁盘文件，可重新注册。'))
      )
        return
      const path = cmd === 'relocate' ? await open({ directory: true, multiple: false }) : null
      if (
        cmd === 'relocate' &&
        (!path ||
          !(await confirm(
            '复制并校验到 ' +
              path +
              ' 后切换目录？旧目录和外部引用保留，通用组件和加密存储区留在原处，迁移后下载服务可能需要重新登录。',
          )))
      )
        return
      const info = await locations<{ files: number; bytes: number; path: string }>(cmd, { id: p.id, path })
      if (cmd === 'capacity') {
        stats(info.path + ' · ' + info.files + ' 个文件 · ' + size(info.bytes))
        return
      }
      await refresh()
      close()
    } catch (e) {
      if (cmd === 'reattach') fail(String(e))
      else status(String(e))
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
    <div className="place-page place-start">
      <header className="place-bar" data-tauri-drag-region>
        <Brand />
        <span className="grow" data-tauri-drag-region />
        <button disabled={busy} title={t('刷新')} aria-label={t('刷新')} onClick={refresh}>
          <RefreshCw />
        </button>
        {macPlayer && <ShareButton />}
        <Privacy />
      </header>
      <main className="place-body">
        <div className="place-heading">
          <div>
            {apple && <img className="place-logo" src={logo} alt="" />}
            <h1>{t('选择媒体库')}</h1>
            <p>
              {t(
                ios
                  ? '打开这台设备上的资料，或连接自己的服务器。'
                  : '打开这台电脑上的资料，或连接自己的服务器。',
              )}
            </p>
          </div>
        </div>
        {error && <p role="alert">{error}</p>}
        {places?.some((p) => p.removed) && (
          <details>
            <summary>已移除的媒体库</summary>
            {places
              ?.filter((p) => p.removed)
              .map((p) => (
                <button key={p.id} disabled={busy} onClick={() => void action('reattach', p)}>
                  重新注册 · {p.name}
                </button>
              ))}
          </details>
        )}
        <div className="location-grid">
          {places
            ?.filter((p) => !p.removed)
            .map((p, i) => {
              const Icon = p.online ? (p.managed ? device : HardDrive) : Unplug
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
                      {p.online
                        ? p.managed
                          ? t('本机 · 离线可用')
                          : p.path
                        : t('不可用 · 接入原存储后重试')}
                    </small>
                  </button>
                  <button
                    className="place-more"
                    aria-label={t('重命名') + ' ' + p.name}
                    title={t('管理媒体库')}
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
              <small>
                {p.unpaired ? '本地加密' : p.paused ? '已暂停备份' : '加密配对'} ·{' '}
                {p.status || '输入密码打开'}
              </small>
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
        {ios && <NearbyMacs />}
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
            {!unlock.unpaired && (
              <details>
                <summary>重新授权云端连接</summary>
                <small>{unlock.address}</small>
                <label>
                  更新访问令牌（可选）
                  <input type="password" name="token" autoComplete="off" />
                </label>
              </details>
            )}
            {!unlock.unpaired && (
              <div className="line">
                {[unlock.paused ? 'resume' : 'pause', 'unpair'].map((cmd) => (
                  <button
                    key={cmd}
                    type="button"
                    disabled={busy || unlock.pending}
                    onClick={async (e) => {
                      const input = e.currentTarget.form!
                      if (
                        cmd === 'unpair' &&
                        (!input.reportValidity() ||
                          !(await confirm('解除本机配对并清除同步凭据？本机保留加密库，云端不变。')))
                      )
                        return
                      wait(true)
                      try {
                        await pair(cmd, {
                          id: unlock.id,
                          ...(cmd === 'unpair'
                            ? { password: new FormData(input).get('password'), confirm: true }
                            : {}),
                        })
                        ask(undefined)
                        await refresh()
                      } catch (e) {
                        status(String(e))
                      } finally {
                        wait(false)
                      }
                    }}
                  >
                    {cmd === 'unpair' ? '解除配对' : cmd === 'pause' ? '暂停自动备份' : '恢复自动备份'}
                  </button>
                ))}
              </div>
            )}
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
            title={t(form === 'new' ? '新建本机媒体库' : '管理媒体库')}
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
              {form !== 'new' && (
                <>
                  <div className="line">
                    <button type="button" disabled={busy} onClick={() => action('capacity', form)}>
                      查看占用
                    </button>
                    {!ios && (
                      <button type="button" disabled={busy} onClick={() => action('relocate', form)}>
                        迁移库目录…
                      </button>
                    )}
                    <button type="button" disabled={busy} onClick={() => action('detach', form)}>
                      从首页移除
                    </button>
                  </div>
                  {usage && <small>{usage}</small>}
                </>
              )}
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
              {form === 'new' && !ios && (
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
  const itemCount = (n: number) =>
    n.toLocaleString() + ' ' + (n === 1 && document.documentElement.lang === 'en' ? 'item' : t('项'))
  const categories = types.map((kind, i) => {
    const [label, Icon] = kinds[kind]
    const total = active.reduce((sum, l) => sum + (l.kind === kind ? (totals.get(l.id) ?? 0) : 0), 0)
    const count =
      total + (kind === 'book' ? 0 : (vault.files?.filter((f) => privateKind(f) === kind).length ?? 0))
    return { label: t(label), Icon, count, open: () => choose(kind), style: 'type-card tone-' + i }
  })
  if (apple)
    categories.push({
      label: t('全部媒体'),
      Icon: Search,
      count: categories.reduce((sum, c) => sum + c.count, 0),
      open: manage,
      style: 'all-media',
    })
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
        <button onClick={back} aria-label={exit} title={exit} data-ios-back>
          <BackIcon />
          {exit}
        </button>
        <span className="place-current">{visit.place.name}</span>
        {visit.place.paired && <PairTools visit={visit} reload={retry} />}
        <span className="grow" data-tauri-drag-region />
        <button onClick={retry} title={t('刷新')} aria-label={t('刷新')}>
          <RefreshCw />
        </button>
        {remote && <LanLock changed={retry} />}
        <Privacy />
      </header>
      <main className="place-body">
        <div className="place-heading">
          <div>
            <h1>{t(picker ? '选择电子书媒体库' : '资源类型')}</h1>
            <p>{t(picker ? '打开独立的电子书架' : '浏览当前媒体库中的资源')}</p>
          </div>
          {data && (picker || !apple) && (
            <button onClick={manage} aria-label={t(picker ? '管理电子书媒体库' : '全部媒体')}>
              <Search />
              {t(picker ? '管理电子书媒体库' : '全部媒体')}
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
            {categories.map(({ label, Icon, count, open, style }) => (
              <button
                key={label}
                className={style}
                onClick={open}
                aria-label={label}
                aria-description={itemCount(count)}
              >
                <span className="place-art">
                  <Icon />
                </span>
                <span>
                  <strong>{label}</strong>
                  <small>{itemCount(count)}</small>
                </span>
                <ChevronRight className="type-next" />
              </button>
            ))}
          </div>
        )}
      </main>
    </div>
  )
}
