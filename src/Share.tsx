// Local network sharing. On the Mac: the switch, paired devices and the
// pairing prompt. On iPhone and iPad: Macs nearby, pairing, and the lock for
// hidden libraries of the Mac this device is browsing.
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { Laptop, LockKeyhole, LockKeyholeOpen, MoreHorizontal, Wifi } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { ios, privacy, remote } from './connection'
import { Modal } from './ui'

type Device = { id: string; name: string; paired: number }
type Request = { id: string; name: string; code: string }
type Status = { enabled: boolean; running: number | null; devices: Device[]; pending: Request[] }
const share = (req: object) => invoke<Status>('share', { req })

export function ShareButton() {
  const [open, show] = useState(false)
  return (
    <>
      <button onClick={() => show(true)} title="局域网共享" aria-label="局域网共享">
        <Wifi />
      </button>
      {open && (
        <Modal title="局域网共享" close={() => show(false)}>
          <ShareSettings />
        </Modal>
      )}
    </>
  )
}

function ShareSettings() {
  const [s, set] = useState<Status>()
  const [error, fail] = useState('')
  const run = (req: object) => {
    fail('')
    return share(req).then(set, (e) => fail(String(e)))
  }
  useEffect(() => {
    void run({ action: 'status' })
  }, [])
  if (!s) return error ? <p role="alert">{error}</p> : null
  return (
    <div className="share-settings">
      <label className="share-switch">
        <input
          type="checkbox"
          checked={s.enabled}
          onChange={() => void run({ action: s.enabled ? 'disable' : 'enable' })}
        />
        在局域网中共享媒体库
      </label>
      <small>仅允许已配对设备浏览、编辑、下载和播放本机库中的内容（含引用原件）。隐藏库需另行解锁。加密存储区和加密配对库不共享。</small>
      {error && <p role="alert">{error}</p>}
      {!!s.devices.length && (
        <ul className="share-devices">
          {s.devices.map((d) => (
            <li key={d.id} className="between">
              <span>
                <Laptop size={15} /> {d.name}
              </span>
              <button onClick={() => void run({ action: 'revoke', id: d.id })}>移除</button>
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}

// Shown wherever the Mac is when a device asks to pair.
export function PairPrompt() {
  const [queue, set] = useState<Request[]>([])
  useEffect(() => {
    void share({ action: 'status' }).then((s) => set(s.pending), () => {})
    const off = listen<Request>('share-pair', (e) =>
      set((q) => (q.some((r) => r.id === e.payload.id) ? q : [...q, e.payload])),
    )
    return () => void off.then((f) => f())
  }, [])
  const r = queue[0]
  if (!r) return null
  const answer = (action: 'approve' | 'deny') => {
    set((q) => q.slice(1))
    void share({ action, id: r.id }).catch(() => {})
  }
  return (
    <Modal title="配对请求" close={() => answer('deny')}>
      <div className="share-pair">
        <p>{r.name} 请求读写这台 Mac 上的媒体库，并下载或播放文件。确认它显示的数字相同：</p>
        <strong className="share-code">{r.code.slice(0, 3) + ' ' + r.code.slice(3)}</strong>
        <div className="line">
          <button onClick={() => answer('deny')}>拒绝</button>
          <button className="primary" onClick={() => answer('approve')}>
            允许
          </button>
        </div>
      </div>
    </Modal>
  )
}

type Mac = { name: string; fingerprint: string; online?: boolean }
type Found = { paired: Mac[]; found: Mac[] }
const nearby = <T,>(req: object) => invoke<T>('nearby', { req })

export function NearbyMacs() {
  const [list, set] = useState<Found>()
  const [error, fail] = useState('')
  const [pairing, show] = useState<{ name: string; code: string }>()
  const [busy, wait] = useState('')
  const [menu, pop] = useState<Mac>()
  const live = useRef(true)
  async function look() {
    try {
      const v = await nearby<Found>({ action: 'list' })
      if (live.current) set(v)
    } catch (e) {
      if (live.current) fail(String(e))
    }
  }
  useEffect(() => {
    live.current = true
    void look()
    const timer = setInterval(() => document.visibilityState === 'visible' && void look(), 8000)
    return () => {
      live.current = false
      clearInterval(timer)
      void nearby({ action: 'cancel' })
    }
  }, [])
  async function connect(m: Mac) {
    wait(m.fingerprint)
    fail('')
    try {
      await nearby({ action: 'connect', fingerprint: m.fingerprint })
      location.reload()
    } catch (e) {
      fail(String(e))
    } finally {
      wait('')
    }
  }
  async function pair(m: Mac) {
    wait(m.fingerprint)
    fail('')
    try {
      const device = /iPhone/.test(navigator.userAgent) ? 'iPhone' : 'iPad'
      show(await nearby<{ name: string; code: string }>({ action: 'pair', fingerprint: m.fingerprint, device }))
      for (;;) {
        const r = await nearby<{ waiting?: boolean }>({ action: 'wait' })
        if (!r?.waiting) break
      }
      location.reload()
    } catch (e) {
      if (live.current) fail(String(e))
      show(undefined)
    } finally {
      wait('')
    }
  }
  const macs = [...(list?.paired ?? []), ...(list?.found ?? [])]
  if (!macs.length && !error) return null
  return (
    <section className="nearby">
      <h2>附近的 Mac</h2>
      {error && <p role="alert">{error}</p>}
      <div className="location-grid">
        {macs.map((m) => {
          const paired = list!.paired.includes(m)
          return (
            <div className="location-slot" key={m.fingerprint}>
              <button
                className="location-card tone-cloud"
                disabled={!!busy || (paired && !m.online)}
                aria-label={m.name}
                onClick={() => void (paired ? connect(m) : pair(m))}
              >
                <span className="place-art">
                  <Laptop />
                </span>
                <strong>{m.name}</strong>
                <small>
                  <i className={!paired || m.online ? 'online' : ''} />
                  {busy === m.fingerprint ? '正在连接…' : paired ? (m.online ? '已配对' : '不在线') : '轻点配对'}
                </small>
              </button>
              {paired && (
                <button className="place-more" aria-label={'管理 ' + m.name} onClick={() => pop(m)}>
                  <MoreHorizontal />
                </button>
              )}
            </div>
          )
        })}
      </div>
      {pairing && (
        <Modal
          title={'与 ' + pairing.name + ' 配对'}
          close={() => {
            show(undefined)
            void nearby({ action: 'cancel' })
          }}
        >
          <div className="share-pair">
            <p>在 Mac 上核对数字并点“允许”。</p>
            <strong className="share-code">{pairing.code.slice(0, 3) + ' ' + pairing.code.slice(3)}</strong>
          </div>
        </Modal>
      )}
      {menu && (
        <Modal title={menu.name} close={() => pop(undefined)}>
          <button
            className="danger"
            onClick={() => {
              pop(undefined)
              void nearby({ action: 'forget', fingerprint: menu.fingerprint }).then(look)
            }}
          >
            取消配对
          </button>
        </Modal>
      )}
    </section>
  )
}

// A device browsing a paired Mac opens its hidden libraries with the Mac's
// password. The Mac locks them again after it sits idle.
export function LanLock({ changed }: { changed: () => void }) {
  const [state, set] = useState<{ configured: boolean; unlocked: boolean }>()
  const [asking, ask] = useState(false)
  const [error, fail] = useState('')
  const [busy, wait] = useState(false)
  const field = useRef<HTMLInputElement>(null)
  useEffect(() => {
    if (lanMac()) void privacy<typeof state>({ action: 'status' }).then(set, () => {})
  }, [])
  if (!state?.configured) return null
  async function unlock() {
    wait(true)
    fail('')
    try {
      set(await privacy({ action: 'unlock', password: field.current!.value }))
      ask(false)
      changed()
    } catch (e) {
      fail(String(e))
    } finally {
      if (field.current) field.current.value = ''
      wait(false)
    }
  }
  return (
    <>
      <button
        aria-label={state.unlocked ? '锁定隐藏库' : '解锁隐藏库'}
        onClick={() =>
          state.unlocked
            ? void privacy<{ configured: boolean; unlocked: boolean }>({ action: 'lock' }).then((v) => {
                window.dispatchEvent(new Event('omni-stop'))
                set(v)
                changed()
              })
            : ask(true)
        }
      >
        {state.unlocked ? <LockKeyholeOpen /> : <LockKeyhole />}
      </button>
      {asking && (
        <Modal title="解锁隐藏库" close={() => ask(false)}>
          <form
            className="share-unlock"
            onSubmit={(e) => {
              e.preventDefault()
              void unlock()
            }}
          >
            <input ref={field} type="password" autoFocus aria-label="Mac 上的密码" placeholder="Mac 上的密码" />
            {error && <p role="alert">{error}</p>}
            <button className="primary" disabled={busy}>
              解锁
            </button>
          </form>
        </Modal>
      )}
    </>
  )
}

// A paired Mac is reached by its Bonjour name; a self-hosted server is not.
export const lanMac = () => ios && !!remote && /\.local:\d+$/.test(remote)
