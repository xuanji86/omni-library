import { PlaybackSlot, stopPlayback } from './Playback'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { createContext, useContext, useEffect, useRef, useState } from 'react'
import { LockKeyhole, File, Film, Music, Images, Download, Trash2, X } from 'lucide-react'
import { open, save } from '@tauri-apps/plugin-dialog'
import { confirm, size } from './api'
import { Components, macPlayer, VideoButton } from './Cinema'
import { useNativeAudio } from './NativeAudio'
import { Modal, clearCoverSession } from './ui'
import type { Asset } from './Hub'

export type PrivateItem = {
  id: string
  title: string
  kind: 'video' | 'audio' | 'file'
  bytes: number
  position: number
  ext: string
  cover: string
}
type Item = PrivateItem
type T = (s: string) => string
const call = <V,>(action: string, data: object = {}) =>
  invoke<V>('private_area', { req: { action, ...data } })

// Keep decrypted entries outside the ordinary library snapshot, cache, and
// IPC dispatcher. Only the active Hub can display the current session.
export function usePrivateSession() {
  const [files, setFiles] = useState<Item[]>()
  const [ready, watch] = useState(false)
  const [busy, wait] = useState(false)
  const [error, fail] = useState('')
  const epoch = useRef(0)
  const [locking, pendingLock] = useState(false)
  const [revision, revise] = useState(0)
  const open = files !== undefined
  function clear() {
    stopPlayback()
    clearCoverSession()
    epoch.current++
    revise(epoch.current)
    setFiles(undefined)
    wait(false)
    fail('')
  }
  function lock() {
    pendingLock(true)
    clear()
    void call('lock').then(
      () => pendingLock(false),
      () => location.reload(),
    )
  }
  useEffect(() => {
    if (!macPlayer) return
    const sub = listen('private-locked', clear)
    void sub.then(() => watch(true)).catch(() => fail('无法监听锁定事件'))
    window.addEventListener('pagehide', lock)
    return () => {
      window.removeEventListener('pagehide', lock)
      void sub.then(
        (off) => off(),
        () => {},
      )
    }
  }, [])
  useEffect(() => {
    if (!open) return
    let last = 0
    function touch() {
      if (Date.now() - last > 3000) {
        last = Date.now()
        void call('touch')
      }
    }
    const names = ['pointermove', 'pointerdown', 'keydown', 'wheel']
    names.forEach((n) => window.addEventListener(n, touch))
    return () => names.forEach((n) => window.removeEventListener(n, touch))
  }, [open])

  const ticket = epoch.current
  async function unlock(create: boolean, password: string) {
    const data = await call<Item[]>(create ? 'create' : 'unlock', { password })
    if (ticket !== epoch.current) {
      await call('lock')
      return
    }
    epoch.current++
    setFiles(data)
    return true
  }
  async function run(fn: () => Promise<void>) {
    if (!open || busy || ticket !== epoch.current) return
    wait(true)
    fail('')
    try {
      await fn()
    } catch (e) {
      if (ticket === epoch.current) fail(String(e))
    } finally {
      if (ticket === epoch.current) wait(false)
    }
  }
  async function change(action: string, data: object) {
    if (!open || ticket !== epoch.current) return
    const next = await call<Item[] | null>(action, data)
    if (ticket === epoch.current && next) setFiles(next)
  }
  function add(paths?: string[]) {
    return run(async () => {
      const files = paths ?? (await chooseFiles())
      for (const path of files) {
        if (ticket !== epoch.current) break
        await change('add', { path })
      }
    })
  }
  function progress(file: Item, position: number) {
    if (!open || ticket !== epoch.current) return
    setFiles((prev) => prev?.map((f) => (f.id === file.id ? { ...f, position } : f)))
    void change('progress', { id: file.id, position }).catch((e) => {
      if (ticket === epoch.current) fail(String(e))
    })
  }
  return {
    files,
    unlocked: open,
    ready,
    locking,
    revision,
    unlock,
    lock,
    add,
    run,
    change,
    progress,
    busy,
    error,
    dismiss: () => fail(''),
  }
}
async function chooseFiles() {
  return (await open({ multiple: true })) ?? []
}
export const PrivateContext = createContext<ReturnType<typeof usePrivateSession> | null>(null)
export const usePrivate = () => useContext(PrivateContext)!

function McpSettings({ t }: { t: T }) {
  const [enabled, setEnabled] = useState<boolean>()
  const [busy, wait] = useState(false)
  const [error, fail] = useState('')
  async function access(next?: boolean) {
    wait(true)
    fail('')
    try {
      setEnabled(await invoke<boolean>('mcp_access', { enabled: next ?? null }))
    } catch (e) {
      fail(String(e))
    } finally {
      wait(false)
    }
  }
  useEffect(() => {
    void access()
  }, [])
  return (
    <div className="component-panel">
      <label className="between">
        <b>{t('允许 MCP 访问媒体库')}</b>
        <input
          type="checkbox"
          role="switch"
          {...{ switch: '' }}
          aria-describedby="mcp-scope"
          disabled={busy || enabled === undefined}
          checked={enabled ?? false}
          onChange={(e) => void access(e.target.checked)}
        />
      </label>
      <p id="mcp-scope">
        {t('允许这台 Mac 上的 AI 客户端查看、编辑和删除本机普通库及自部署服务器中的内容。')}
        {t('隐藏库和加密库始终排除。关闭后立即阻止新请求，终端 CLI 不受影响。')}
      </p>
      {error && <p role="alert">{error}</p>}
    </div>
  )
}

export function LocalSettings({
  t,
  dirty = false,
  downloading = false,
  onUnlock,
}: {
  t: T
  dirty?: boolean
  downloading?: boolean
  onUnlock?: () => void
}) {
  const [enter, show] = useState(false)
  const session = usePrivate()
  return (
    <>
      <h3>{t('扩展组件')}</h3>
      <Components t={t} />
      <h3>MCP</h3>
      <McpSettings t={t} />
      <h3>{t('本机隐私')}</h3>
      {session.unlocked ? (
        <button type="button" onClick={session.lock}>
          <LockKeyhole />
          {t('立即锁定')}
        </button>
      ) : (
        <button type="button" disabled={dirty || downloading} onClick={() => show(true)}>
          <LockKeyhole />
          {t('密码入口')}
        </button>
      )}
      {downloading && <p>{t('请等待下载完成后再切换')}</p>}
      {dirty && <p>{t('请先保存或取消偏好修改。')}</p>}
      {enter && <Password t={t} close={() => show(false)} onUnlock={onUnlock} />}
    </>
  )
}
export function Password({ t, close, onUnlock }: { t: T; close: () => void; onUnlock?: () => void }) {
  const { ready, unlock, lock, error: monitorError } = usePrivate()
  const [create, mode] = useState(false),
    [busy, wait] = useState(false),
    [error, fail] = useState('')
  const pwd = useRef<HTMLInputElement>(null),
    repeat = useRef<HTMLInputElement>(null)
  const pending = useRef(false)
  function cancel() {
    if (pending.current) lock()
    close()
  }
  useEffect(
    () => () => {
      if (pending.current) lock()
    },
    [],
  )
  async function password() {
    if (pending.current || !ready) return
    const value = pwd.current!.value
    if (create && repeat.current?.value !== value) {
      fail(t('两次密码不一致'))
      return
    }
    pwd.current!.value = ''
    if (repeat.current) repeat.current.value = ''
    pending.current = true
    wait(true)
    fail('')
    try {
      if (await unlock(create, value)) {
        pending.current = false
        close()
        onUnlock?.()
      }
    } catch (e) {
      fail(String(e))
    } finally {
      pending.current = false
      wait(false)
    }
  }
  return (
    <Modal title={create ? t('设置密码') : t('密码入口')} close={cancel}>
      <div className="lock-auth">
        <input
          autoFocus
          type="password"
          autoComplete="off"
          placeholder={t('输入密码')}
          aria-label={t('输入密码')}
          ref={pwd}
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault()
              password()
            }
          }}
        />
        {create && (
          <>
            <input
              type="password"
              autoComplete="new-password"
              placeholder={t('再次输入密码')}
              aria-label={t('再次输入密码')}
              ref={repeat}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault()
                  password()
                }
              }}
            />
            <p>{t('请使用至少 8 个字符。密码只用于本机，遗忘后无法找回。')}</p>
          </>
        )}
        {(error || monitorError) && <p role="alert">{error || monitorError}</p>}
        <div className="between">
          <button
            type="button"
            disabled={busy}
            onClick={() => {
              mode(!create)
              fail('')
            }}
          >
            {create ? t('返回') : t('首次设置密码')}
          </button>
          <button type="button" className="primary" disabled={busy || !ready} onClick={password}>
            {busy ? t('正在处理…') : create ? t('创建并进入') : t('解锁')}
          </button>
        </div>
      </div>
    </Modal>
  )
}

export function PrivateArt({ file }: { file: Item }) {
  const Icon = file.kind === 'video' ? Film : file.kind === 'audio' ? Music : File
  return file.cover ? (
    <img className="private-cover" src={file.cover} alt="" />
  ) : (
    <span
      className={
        'mh-art private-art ' + (file.kind === 'video' ? 'movie' : file.kind === 'audio' ? 'music' : 'book')
      }
    >
      <Icon />
      <b>{file.title.replace(/\.[^.]+$/, '') || file.title}</b>
    </span>
  )
}

export function PrivateDetail({ current, t, close }: { current: Item; t: T; close: () => void }) {
  const { busy, run, change, progress } = usePrivate()
  return (
    <article className="inspector mh-detail">
      <div className="line">
        <LockKeyhole />
        <small className="grow">{t('加密存储区')}</small>
        <button className="close" aria-label={t('关闭详情')} onClick={close}>
          <X />
        </button>
      </div>
      <div className="mh-hero">
        <div className="mh-artbox">
          <PrivateArt file={current} />
        </div>
        <div>
          <h2>{current.title}</h2>
          <small>
            {current.ext.toUpperCase()} · {size(current.bytes)}
          </small>
        </div>
      </div>
      <PlaybackSlot id={'vault:' + current.id} title={current.title} secret>
        {current.kind === 'video' && (
          <VideoButton source={{ ...current, secret: true, save: (v) => progress(current, v) }} t={t} />
        )}
        {current.kind === 'audio' && <PrivateAudio t={t} file={current} save={(v) => progress(current, v)} />}
      </PlaybackSlot>
      <div className="line wrap">
        <button
          disabled={busy}
          onClick={() =>
            run(async () => {
              const path = await open({
                filters: [{ name: t('封面'), extensions: ['png', 'jpeg', 'jpg'] }],
              })
              if (path) return change('cover', { id: current.id, path })
            })
          }
        >
          <Images />
          {t('设置封面')}
        </button>
        <button
          disabled={busy}
          onClick={() =>
            run(async () => {
              if (!(await confirm(t('导出的文件不会加密。继续保存到存储区之外？')))) return
              const path = await save({ defaultPath: current.title })
              if (path) await change('export', { id: current.id, path })
            })
          }
        >
          <Download />
          {t('导出未加密副本')}
        </button>
        <button
          disabled={busy}
          onClick={() =>
            run(async () => {
              if (await confirm(t('永久移除这份加密副本？外部原件不受影响。'))) {
                await change('remove', { id: current.id })
              }
            })
          }
        >
          <Trash2 />
          {t('移除副本')}
        </button>
      </div>
    </article>
  )
}
function PrivateAudio({ t, file, save }: { t: T; file: Item; save: (n: number) => void }) {
  const native = useNativeAudio(t, true),
    [error, fail] = useState(false)
  return (
    <>
      {native.controls || (
        <button
          onClick={() => {
            fail(false)
            native.start(
              { ...file, label: '', managed: true, sha: '' } satisfies Asset,
              file.position,
              save,
              () => save(0),
              () => fail(true),
            )
          }}
        >
          {file.position ? t('继续播放') : t('播放')}
        </button>
      )}
      {error && <p role="alert">{t('无法播放此文件')}</p>}
    </>
  )
}
