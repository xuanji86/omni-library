import { useTransport } from './Playback'
import { createPortal } from 'react-dom'
import { useScrub } from './useScrub'
import { usePlace } from './api'
import { invoke } from '@tauri-apps/api/core'
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import {
  ArrowLeft,
  CirclePlay,
  Clapperboard,
  Maximize,
  Pause,
  Play,
  Volume2,
  VolumeX,
  RotateCcw,
  RotateCw,
  Timer,
  FolderPlus,
  Subtitles,
  SkipForward,
} from 'lucide-react'
import { desktop, ios, open } from './connection'
import { Modal } from './ui'
import './cinema.css'

export const macPlayer = desktop && !ios && /Mac/.test(navigator.platform)
type T = (s: string) => string
type Plugin = { installed: boolean; present: boolean; version: string; bytes: number }
const plugin = (action: string) => invoke<Plugin>('video_plugin', { action })
const pref = 'omni.local.video'
const builtin = () => localStorage.getItem(pref) === 'internal'
type Source = {
  id: string
  title: string
  position: number
  secret?: boolean
  save: (position: number) => void
  next?: () => void
}
type Track = { type: 'audio' | 'sub'; id: string; lang: string; title: string; codec: string }
type Status = {
  seeking: boolean
  ready: boolean
  error: boolean
  ended: boolean
  paused: boolean
  delay?: number
  volume: number
  position: number
  duration: number
  speed: number
  hw: string
  frames: number
  width: number
  height: number
  tracks: Track[]
  aid: string
  sid: string
}

export function Components({ t, done }: { t: T; done?: () => void }) {
  const [state, set] = useState<Plugin>(),
    [busy, wait] = useState(false),
    [error, fail] = useState('')
  const [inside, choose] = useState(builtin)
  function prefer(on: boolean) {
    choose(on)
    localStorage.setItem(pref, on ? 'internal' : 'system')
    window.dispatchEvent(new Event('omni-player'))
  }
  async function run(action: string) {
    wait(true)
    fail('')
    try {
      const data = await plugin(action)
      set(data)
      if (action === 'remove') prefer(false)
      if (action === 'install' && data.installed) done?.()
    } catch (e) {
      fail(String(e))
    } finally {
      wait(false)
    }
  }
  useEffect(() => {
    void run('status')
  }, [])
  return (
    <div className="component-panel">
      <div className="between">
        <b>Omni Video{state ? ' · ' + state.version : ''}</b>
        {state?.installed ? (
          <button type="button" disabled={busy} onClick={() => run('remove')}>
            {t('卸载组件')}
          </button>
        ) : (
          <button type="button" disabled={busy || !state} className="primary" onClick={() => run('install')}>
            {busy ? t('正在处理…') : done ? t('安装并播放') : state?.present ? t('重新安装') : t('安装')}
          </button>
        )}
      </div>
      <p>{t('应用内播放 · 4K 硬解、多音轨、字幕')}</p>
      <p>
        libmpv · media-kit / GitHub {state && ' · ' + (state.bytes / 1048576).toFixed(2) + ' MiB'} ·{' '}
        {state?.installed ? t('已安装') : t('下载后校验签名')}
      </p>
      {state?.present && !state.installed && <p role="alert">{t('组件损坏，请重新安装。')}</p>}
      <label>
        <input type="checkbox" checked={inside} onChange={(e) => prefer(e.target.checked)} />
        {t('默认在 Omni 内播放本机视频')}
      </label>
      {error && <p role="alert">{error}</p>}
    </div>
  )
}

function clock(s: number) {
  s = Math.max(0, Math.floor(s))
  return [Math.floor(s / 3600), Math.floor(s / 60) % 60, s % 60]
    .map((v) => String(v).padStart(2, '0'))
    .join(':')
}
export function VideoButton({
  source,
  t,
  system,
  autoStart,
}: {
  source: Source
  t: T
  system?: () => void
  autoStart?: boolean
}) {
  const transport = useTransport()
  const [dialog, show] = useState<'install' | 'play' | undefined>(
      autoStart && transport.revision === 0 ? 'play' : undefined,
    ),
    [error, fail] = useState(''),
    [inside, prefer] = useState(builtin)
  const active = useRef(true)
  useEffect(() => {
    active.current = true
    const sync = () => prefer(builtin())
    window.addEventListener('omni-player', sync)
    return () => {
      active.current = false
      window.removeEventListener('omni-player', sync)
    }
  }, [])
  async function start() {
    fail('')
    try {
      const state = await plugin('status')
      if (active.current) show(state.installed ? 'play' : 'install')
    } catch (e) {
      fail(String(e))
    }
  }
  const primary = inside || !system
  const external = system && (
    <button className={inside ? '' : 'primary'} onClick={system}>
      <CirclePlay />
      {t('用系统应用打开')}
    </button>
  )
  return (
    <>
      {!primary && external}
      <button className={primary ? 'primary' : ''} onClick={start}>
        <Clapperboard />
        {t('在 Omni 内播放')}
      </button>
      {primary && external}
      {error && <small role="alert">{error}</small>}
      {dialog === 'install' && (
        <Modal title={t('安装视频播放组件')} close={() => show(undefined)}>
          <Components t={t} done={() => show('play')} />
        </Modal>
      )}
      {dialog === 'play' &&
        createPortal(<Cinema source={source} t={t} close={() => show(undefined)} />, document.body)}
    </>
  )
}
function Cinema({ source, t, close }: { source: Source; t: T; close: () => void }) {
  const location = usePlace()
  const transport = useTransport()
  const [mini, compact] = useState(false)
  function minimize() {
    const el = dialog.current!
    if (mini) el.showModal()
    else el.close()
    compact(!mini)
  }

  const frame = useRef<HTMLDivElement>(null),
    dialog = useRef<HTMLDialogElement>(null)
  const [status, update] = useState<Status>(),
    [error, fail] = useState(''),
    [drag, scrub] = useState<number>(),
    [notice, notify] = useState('')
  const id = useRef(crypto.randomUUID()),
    live = useRef(false),
    last = useRef(source.position),
    point = useRef(source.position)
  const send = (action: string, args: object = {}) =>
    invoke<Status | null>('cinema', { location, session: id.current, req: { action, ...args } })
  const command = (action: string, args: object = {}) =>
    void send(action, args).catch((e) => notify(String(e)))
  // A poll may have been issued before the latest seek. Never display
  // that old playhead, save it or advance to another episode.
  const seeking = useRef<{ target: number; sent: boolean; at: number } | null>(null)
  const seek = (value: number) => {
    if (!status?.duration) return
    const target = Math.max(0, Math.min(value, status.duration))
    const request = { target, sent: false, at: performance.now() }
    seeking.current = request
    scrub(undefined)
    update({ ...status, position: target, ended: false })
    void send('seek', { value: target })
      .then(() => {
        request.sent = true
      })
      .catch((e) => {
        if (seeking.current === request) {
          seeking.current = null
          notify(String(e))
        }
      })
  }
  useLayoutEffect(() => {
    const el = dialog.current!,
      surface = frame.current!
    transport.start()
    el.showModal()
    surface.focus()
    let disposed = false,
      timer: number,
      started = false,
      ended = false
    const rect = () => {
      const r = surface.getBoundingClientRect()
      const scale = window.innerWidth / document.documentElement.clientWidth
      return {
        x: r.x * scale,
        bottom: (window.innerHeight - r.bottom) * scale,
        w: r.width * scale,
        h: r.height * scale,
      }
    }
    const observer = new ResizeObserver(() => {
      if (started && !disposed) command('resize', { rect: rect() })
    })
    function save(pos: number) {
      if (Number.isFinite(pos) && pos !== last.current) {
        last.current = pos
        source.save(pos)
      }
    }
    function stop() {
      if (started) {
        started = false
        void send('close').catch(() => {})
      }
    }
    const abort = (e: unknown) => {
      stop()
      if (!disposed) fail(String(e))
    }
    const before = performance.now()
    async function poll() {
      if (disposed) return
      const request = seeking.current
      const sent = request?.sent
      const s = await send('poll')
      if (disposed) return
      if (!s || s.error || (!s.ready && performance.now() - before > 20000))
        throw Error(t('无法打开视频，请检查文件或重新安装组件。'))
      // Keep polling while the user decides. Do not persist EOF or auto-advance.
      if (s.ended && gesture.active()) {
        timer = window.setTimeout(() => void poll().catch(abort), 100)
        return
      }
      const pending = seeking.current
      if (pending) {
        const arrived =
          sent &&
          request === pending &&
          !s.seeking &&
          (!s.ended || pending.target >= s.duration) &&
          Math.abs(s.position - pending.target) <= Math.max(0.25, s.speed * 0.5)
        if (!arrived && performance.now() - pending.at < 5000) {
          timer = window.setTimeout(() => void poll().catch(abort), 50)
          return
        }
        seeking.current = null
        if (!arrived) notify(t('未能定位到指定位置'))
      }
      update(s)
      if (s.ready) {
        live.current = true
        point.current = Math.floor(s.position)
        if (s.ended) {
          point.current = 0
          if (!ended) {
            ended = true
            save(0)
            if (source.next) {
              stop()
              close()
              source.next()
              return
            }
          }
        } else {
          ended = false
          if (Math.abs(point.current - last.current) >= 5 || s.paused) save(point.current)
        }
      }
      timer = window.setTimeout(() => void poll().catch(abort), 300)
    }
    void send('open', { file: source.id, private: !!source.secret, start: source.position, rect: rect() })
      .then(() => {
        started = true
        if (disposed) {
          stop()
          return
        }
        observer.observe(surface)
        return poll()
      })
      .catch(abort)
    function cleanup() {
      disposed = true
      observer.disconnect()
      clearTimeout(timer)
      stop()
      if (live.current) save(point.current)
    }
    window.addEventListener('pagehide', cleanup)
    return () => {
      cleanup()
      window.removeEventListener('pagehide', cleanup)
      transport.end()
      el.close()
    }
  }, [])
  const gesture = useScrub(scrub, seek, () => frame.current?.focus({ preventScroll: true }))
  const toggle = () => {
    if (status?.ended) {
      seek(0)
      command('pause')
    } else command('pause')
  }
  useLayoutEffect(() => {
    if (!status?.ready || error) return
    transport.publish(
      {
        duration: status.duration,
        position: status.position,
        rate: status.paused || status.ended ? 0 : status.speed || 1,
        video: true,
        next: !!source.next,
      },
      ({ action, value }) => {
        if (
          action === 'toggle' ||
          (action === 'play' && (status.paused || status.ended)) ||
          (action === 'pause' && !status.paused && !status.ended)
        )
          toggle()
        if (action === 'seek') seek(value)
        if (action === 'forward' || action === 'back')
          seek(status.position + (action === 'forward' ? 15 : -15))
        if (action === 'next' && source.next) {
          close()
          source.next()
        }
      },
    )
  })
  const savedVolume = useRef(100)
  const [adjust, adjustDelay] = useState(false)
  const delay = status?.delay ?? 0
  function volume(value: number) {
    value = Math.min(100, Math.max(0, value))
    if (value > 0) savedVolume.current = value
    if (status) update({ ...status, volume: value })
    command('volume', { value })
  }
  const mute = () => volume(status?.volume === 0 ? savedVolume.current : 0)
  function sync(value: number) {
    const d = Math.max(-30, Math.min(30, Math.round(value * 10) / 10))
    if (status) update({ ...status, delay: d })
    command('delay', { value: d })
  }
  function track(kind: 'aid' | 'sid') {
    const tracks = status?.tracks.filter((x) => x.type === (kind === 'aid' ? 'audio' : 'sub')) || []
    return (
      <select
        aria-label={t(kind === 'aid' ? '音轨' : '字幕')}
        value={status?.[kind] || 'no'}
        onChange={(e) => command('track', { kind, id: e.target.value })}
      >
        <option value="no">{t(kind === 'aid' ? '关闭音轨' : '关闭字幕')}</option>
        {tracks.map((v) => (
          <option key={v.id} value={v.id}>
            {t(kind === 'aid' ? '音轨' : '字幕')} {v.id} · {v.title || v.lang || v.codec}
          </option>
        ))}
      </select>
    )
  }
  return (
    <dialog
      className={'cinema' + (mini ? ' cinema-mini' : '')}
      ref={dialog}
      onCancel={(e) => {
        e.stopPropagation()
        e.preventDefault()
        minimize()
      }}
      onKeyDown={(e) => {
        if (e.key === 'Escape') {
          e.stopPropagation()
          e.preventDefault()
          minimize()
          return
        }
        if (e.metaKey || e.ctrlKey || e.altKey || (e.target as HTMLElement).closest('select,input')) return
        if (
          e.key === ' ' &&
          (e.target as HTMLElement).closest('button') &&
          (e.target as HTMLElement).matches(':focus-visible')
        )
          return
        if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
          e.preventDefault()
          volume((status?.volume ?? 100) + (e.key === 'ArrowUp' ? 5 : -5))
        }
        if (e.key.toLowerCase() === 'f') command('fullscreen')
        if (e.key.toLowerCase() === 'm') mute()
        if (e.key === '[' || e.key === ']') {
          adjustDelay(true)
          sync(delay + (e.key === '[' ? -0.1 : 0.1))
        }
        if (e.key === ' ') {
          e.preventDefault()
          toggle()
        }
        if (e.key === 'ArrowRight' || e.key === 'ArrowLeft')
          seek((status?.position || 0) + (e.key === 'ArrowRight' ? 10 : -10))
      }}
    >
      <div className="cinema-head" data-tauri-drag-region>
        <button onClick={minimize} aria-label={t(mini ? '展开播放器' : '返回')}>
          {mini ? <Maximize /> : <ArrowLeft />}
        </button>
        <button onClick={close} aria-label={t('停止播放')}>
          ×
        </button>
        <strong>{source.title}</strong>
        {source.secret && (
          <button onClick={() => void invoke('private_area', { req: { action: 'lock' } })}>
            {t('立即锁定')}
          </button>
        )}
        <small>
          {status?.ready
            ? `${status.width} × ${status.height} · ${status.hw || t('软件解码')}`
            : t('正在打开…')}
        </small>
        <button aria-label={t('全屏')} onClick={() => command('fullscreen')}>
          <Maximize />
        </button>
      </div>
      <div ref={frame} tabIndex={-1} className="cinema-frame">
        {error ? <p role="alert">{error}</p> : !status?.ready && t('正在打开…')}
      </div>
      <div className="cinema-controls">
        <div className="line">
          <small>{clock(drag ?? status?.position ?? 0)}</small>
          <input
            aria-valuetext={clock(drag ?? status?.position ?? 0)}
            aria-label={t('播放进度')}
            type="range"
            min={0}
            max={status?.duration || 1}
            step="0.1"
            value={drag ?? status?.position ?? 0}
            disabled={!status?.duration}
            {...gesture.events}
          />
          <small>{clock(status?.duration || 0)}</small>
        </div>
        {notice && (
          <button role="status" className="video-notice" onClick={() => notify('')}>
            {notice} ×
          </button>
        )}
        <div className="transport">
          <div className="line sound">
            <button aria-label={t(status?.volume === 0 ? '取消静音' : '静音')} title="M" onClick={mute}>
              {status?.volume === 0 ? <VolumeX /> : <Volume2 />}
            </button>
            <input
              type="range"
              aria-label={t('音量')}
              min={0}
              max={100}
              value={status?.volume ?? 100}
              onChange={(e) => volume(e.target.valueAsNumber)}
            />
            <small>{Math.round(status?.volume ?? 100)}%</small>
          </div>
          <div className="line transport-play">
            <button
              aria-label={t('后退 10 秒')}
              title="← 10s"
              onClick={() => seek((status?.position || 0) - 10)}
            >
              <RotateCcw />
              10
            </button>
            <button
              className="transport-primary"
              disabled={!status?.ready}
              aria-label={t(status?.paused ? '播放' : '暂停')}
              onClick={toggle}
            >
              {status?.paused ? <Play /> : <Pause />}
            </button>
            <button
              aria-label={t('前进 10 秒')}
              title="10s →"
              onClick={() => seek((status?.position || 0) + 10)}
            >
              10
              <RotateCw />
            </button>
            {source.next && (
              <button
                title={t('下一集')}
                onClick={() => {
                  close()
                  source.next?.()
                }}
              >
                <SkipForward />
              </button>
            )}
          </div>
          <div className="line transport-tools">
            <select
              aria-label={t('倍速')}
              value={status?.speed ?? 1}
              onChange={(e) => command('speed', { value: Number(e.target.value) })}
            >
              {[0.5, 0.75, 1, 1.25, 1.5, 1.75, 2, 2.5, 3].map((s) => (
                <option value={s} key={s}>
                  {s}×
                </option>
              ))}
            </select>
            {track('aid')}
            <label className="line sub-track">
              <Subtitles />
              {track('sid')}
            </label>
            <button
              aria-expanded={adjust}
              aria-label={t('字幕同步')}
              title={t('字幕同步')}
              onClick={() => adjustDelay(!adjust)}
            >
              <Timer />
            </button>
            {!source.secret && (
              <button
                title={t('加载外挂字幕')}
                onClick={async () => {
                  const file = await open({
                    filters: [{ name: t('字幕'), extensions: ['srt', 'vtt', 'ass', 'ssa'] }],
                  })
                  if (file)
                    try {
                      await send('subtitle', { file })
                      notify(t('已添加并记住字幕'))
                    } catch (e) {
                      notify(String(e))
                    }
                }}
              >
                <FolderPlus />
              </button>
            )}
          </div>
        </div>
        {adjust && (
          <div className="line sub-sync">
            <span>{t('字幕同步')}</span>
            <button onClick={() => sync(delay - 0.1)}>{t('提前')} 0.1 s</button>
            <strong>
              {delay > 0 ? '+' : ''}
              {delay.toFixed(1)} s
            </strong>
            <button onClick={() => sync(delay + 0.1)}>{t('延后')} 0.1 s</button>
            <button onClick={() => sync(0)}>{t('重置')}</button>
          </div>
        )}
      </div>
    </dialog>
  )
}
