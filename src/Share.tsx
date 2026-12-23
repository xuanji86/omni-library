// Local network sharing. On the Mac: the switch, paired devices and the
// pairing prompt. On iPhone and iPad: Macs nearby, pairing, and the lock for
// hidden libraries of the Mac this device is browsing.
import { Channel, invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { Laptop, LockKeyhole, LockKeyholeOpen, MoreHorizontal, Wifi } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { ios, privacy, remote, pairedMac } from './connection'
import { FilmPreview, type FilmPlan, type Decisions } from './FilmPackages'
import { translator } from './i18n'
import { deviceChecks } from './deviceChecks'
import { size } from './api'
import { Modal } from './ui'

type Device = { id: string; name: string; paired: number; code: string; offer?: Offer }
type Request = { id: string; name: string; code: string }
type Status = {
  hosts?: string[]
  enabled: boolean
  running: number | null
  devices: Device[]
  pending: Request[]
}
const share = (req: object) => invoke<Status>('share', { req })

export function ShareButton() {
  const t = translator(document.documentElement.lang)
  const [open, show] = useState(false)
  return (
    <>
      <button onClick={() => show(true)} title={t('局域网共享')} aria-label={t('局域网共享')}>
        <Wifi />
      </button>
      {open && (
        <Modal title={t('局域网共享')} close={() => show(false)}>
          <ShareSettings />
        </Modal>
      )}
    </>
  )
}

function ShareSettings() {
  const [s, set] = useState<Status>()
  const [error, fail] = useState('')
  const [sending, send] = useState('')
  const run = (req: object) => {
    fail('')
    return share(req).then(set, (e) => fail(String(e)))
  }
  useEffect(() => {
    void run({ action: 'status' })
  }, [])
  useEffect(() => {
    if (!s?.devices.some((d) => d.offer) || sending) return
    const timer = window.setTimeout(
      () => void share({ action: 'status' }).then(set, (e) => fail(String(e))),
      3000,
    )
    return () => clearTimeout(timer)
  }, [s, sending])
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
      <small>
        仅允许已配对设备浏览、编辑、下载和播放本机库中的内容（含引用原件）。隐藏库需另行解锁。加密存储区和加密配对库不共享。
      </small>
      {error && <p role="alert">{error}</p>}
      {!!s.running && !!s.hosts?.length && (
        <div className="tail-address">
          <b>Tailscale 连接地址</b>
          {s.hosts.map((h) => (
            <code key={h}>
              {h.includes(':') ? '[' + h + ']' : h}:{s.running}
            </code>
          ))}
          <small>已配对设备会自动记住地址。异地首次连接时，在「我的设备」中输入任一地址。</small>
        </div>
      )}
      {!!s.devices.length && (
        <>
          <small>
            按配对编号选设备，在设备首页的「我的设备」核对编号。每台可暂存一个数据包，接收方打开首页或连接 Mac
            后确认导入。关闭共享或退出应用将清空待接收项。
          </small>
          <ul className="share-devices">
            {s.devices.map((d) => (
              <li key={d.id}>
                <div className="between">
                  <span>
                    <Laptop size={15} /> {d.name} · {d.code}
                  </span>
                  <div className="line">
                    {d.offer ? (
                      <button onClick={() => void run({ action: 'withdraw', id: d.id, offer: d.offer?.id })}>
                        撤回
                      </button>
                    ) : (
                      <button
                        disabled={!s.running || !!sending}
                        onClick={() => {
                          send(d.id)
                          void run({ action: 'sendCatalog', id: d.id }).finally(() => send(''))
                        }}
                      >
                        {sending === d.id ? '校验中…' : '推送数据包…'}
                      </button>
                    )}
                    <button onClick={() => void run({ action: 'revoke', id: d.id })}>移除</button>
                  </div>
                </div>
                {d.offer && (
                  <small>
                    待接收 · {d.offer.name} · {d.offer.works} 部 · {size(d.offer.bytes)}
                  </small>
                )}
              </li>
            ))}
          </ul>
        </>
      )}
    </div>
  )
}

// Shown wherever the Mac is when a device asks to pair.
export function PairPrompt() {
  const [queue, set] = useState<Request[]>([])
  useEffect(() => {
    void share({ action: 'status' }).then(
      (s) => set(s.pending),
      () => {},
    )
    const off = listen<Request>('share-pair', (e) =>
      set((q) => (q.some((r) => r.id === e.payload.id) ? q : [...q, e.payload])),
    )
    const cancelled = listen<string>('share-pair-cancelled', (e) =>
      set((q) => q.filter((r) => r.id !== e.payload)),
    )
    return () => {
      void off.then((f) => f())
      void cancelled.then((f) => f())
    }
  }, [])
  const r = queue[0]
  if (!r) return null
  const answer = (action: 'approve' | 'deny') => {
    set((q) => q.filter((item) => item.id !== r.id))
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

type Mac = { name: string; fingerprint: string; via?: '局域网' | 'Tailscale' | null; code?: string }
type Found = { paired: Mac[]; found: Mac[]; searching: boolean }
const nearby = <T,>(req: object) => invoke<T>('nearby', { req })

type Offer = { format?: 'omnimedia'; id: string; name: string; works: number; bytes: number; sha: string }
type Delivery = { mac: string; fingerprint: string; info: Offer }
type Target = { place: string; location?: string; library?: string; name: string }

export function CatalogInbox() {
  const [offers, set] = useState<Delivery[]>([])
  const [current, select] = useState<Delivery>()
  const [plan, preview] = useState<FilmPlan>()
  const [take, change] = useState<Decisions>({})
  const films = current?.info.format === 'omnimedia'
  function clearPlan() {
    preview(undefined)
    change({})
    if (plan) void nearby({ action: 'clearPreview' }).catch(() => {})
  }
  const [targets, list] = useState<Target[]>([])
  const [choice, choose] = useState('')
  const [busy, wait] = useState(false)
  const [message, show] = useState('')
  const [error, fail] = useState('')
  useEffect(() => {
    if (current || message) return
    let stopped = false
    let timer: number
    async function check() {
      if (document.visibilityState === 'visible') {
        const ids: string[] = await nearby<string[]>({ action: 'peers' }).catch(() => [])
        if (!stopped) set((rows) => rows.filter((r) => ids.includes(r.fingerprint)))
        await deviceChecks(
          ids,
          () => !stopped,
          (fingerprint) => nearby<Delivery | null>({ action: 'inbox', fingerprint }),
          (id, offer) => {
            set((rows) => {
              const others = rows.filter((r) => r.fingerprint !== id)
              return offer ? [...others, offer] : others
            })
          },
        )
      }
      if (!stopped) timer = window.setTimeout(check, 10000)
    }
    void check()
    return () => {
      stopped = true
      clearTimeout(timer)
    }
  }, [current, message])
  async function review(d: Delivery) {
    choose('')
    list([])
    fail('')
    select(d)
    wait(true)
    try {
      const choices = await nearby<Target[]>({ action: 'targets', films: d.info.format === 'omnimedia' })
      list(choices)
      if (!choices.length) fail('请先在本机创建一个可用媒体库。')
    } catch (e) {
      fail(String(e))
    } finally {
      wait(false)
    }
  }
  async function finish(d: Delivery, target?: Target) {
    wait(true)
    fail('')
    try {
      if (target && films && !plan) {
        preview(
          await nearby<FilmPlan>({
            action: 'previewMedia',
            fingerprint: d.fingerprint,
            id: d.info.id,
            sha: d.info.sha,
            place: target.place,
          }),
        )
        return
      }
      const result = await nearby<{ ack: boolean } | null>({
        stamp: plan?.stamp,
        take,
        action: target ? 'receive' : 'decline',
        fingerprint: d.fingerprint,
        id: d.info.id,
        sha: d.info.sha,
        place: target?.place,
        library: target?.library,
      })
      clearPlan()
      set(offers.filter((o) => o !== d))
      select(undefined)
      if (target)
        show(
          '已导入「' +
            target.name +
            '」' +
            (result?.ack ? '' : '。Mac 未收到回执，请在 Mac 上撤回待接收项。'),
        )
    } catch (e) {
      clearPlan()
      fail(String(e))
    } finally {
      wait(false)
    }
  }
  return (
    <>
      {!current && (
        <div className="catalog-inbox">
          {message ? (
            <button onClick={() => show('')}>{message}　关闭</button>
          ) : (
            offers.map((d) => (
              <button key={d.info.id} onClick={() => void review(d)}>
                {d.mac} 发来{d.info.format ? '影视数据包' : '书目包'} · {d.info.name}
              </button>
            ))
          )}
        </div>
      )}
      {current && (
        <Modal
          title={films ? '接收影视数据包' : '接收书目数据包'}
          close={() => {
            if (!busy) {
              clearPlan()
              select(undefined)
            }
          }}
        >
          <div className="share-settings">
            <strong>
              {current.mac} · {current.info.name}
            </strong>
            <span>
              {current.info.works} 部作品 · {size(current.info.bytes)}
            </span>
            <label>
              接收媒体库
              <select
                disabled={busy}
                value={choice}
                onChange={(e) => {
                  clearPlan()
                  choose(e.target.value)
                }}
              >
                <option value="">{films ? '请选择本机媒体库' : '请选择本机电子书媒体库'}</option>
                {targets.map((b, i) => (
                  <option key={i} value={String(i)}>
                    {b.location && b.location + ' / '}
                    {b.name}
                  </option>
                ))}
              </select>
            </label>
            {films ? (
              plan ? (
                <FilmPreview plan={plan} take={take} change={change} />
              ) : (
                <small>预览后再确认导入，不会下载视频。</small>
              )
            ) : (
              <small>
                仅切换所选媒体库的公共书目和封面。保留本机藏书及个人记录，可在「书目数据包」中恢复上一版。
              </small>
            )}
            {error && <p role="alert">{error}</p>}
            <div className="between">
              <button disabled={busy} onClick={() => void finish(current)}>
                拒绝
              </button>
              <button
                className="primary"
                disabled={busy || !choice}
                onClick={() => void finish(current, targets[Number(choice)])}
              >
                {busy ? '处理中…' : films && !plan ? '预览目录' : '确认导入'}
              </button>
            </div>
          </div>
        </Modal>
      )}
    </>
  )
}

export function NearbyMacs() {
  const t = translator(document.documentElement.lang)
  const [list, set] = useState<Found>()
  const [error, fail] = useState('')
  const [pairing, show] = useState<{ name: string; code: string; request: string }>()
  const pending = useRef<string | undefined>(undefined)
  const [busy, wait] = useState('')
  const [menu, pop] = useState<Mac>()
  const [manual, edit] = useState(false)
  const [notice, report] = useState('')
  const scanning = useRef(0)
  const live = useRef(true)
  const generation = useRef(0)
  async function look(force = false) {
    if (scanning.current && !force) return
    const turn = ++generation.current
    const current = () => live.current && generation.current === turn
    scanning.current = turn
    try {
      const paired = await nearby<Mac[]>({ action: 'list' })
      if (!current()) return
      const known = new Set(paired.map((m) => m.fingerprint))
      set((old) => ({
        searching: !old,
        found: old?.found.filter((m) => !known.has(m.fingerprint)) ?? [],
        paired: paired.map((m) => ({
          ...m,
          via: old?.paired.find((p) => p.fingerprint === m.fingerprint)?.via,
        })),
      }))
      const updates = new Channel<Mac>()
      updates.onmessage = (mac) => {
        if (!current() || known.has(mac.fingerprint)) return
        set((old) =>
          !old || old.found.some((m) => m.fingerprint === mac.fingerprint)
            ? old
            : { ...old, found: [...old.found, mac] },
        )
      }
      const scan = invoke<Mac[]>('nearby_scan', { updates }).then(
        (devices) => {
          if (current())
            set(
              (old) =>
                old && { ...old, searching: false, found: devices.filter((m) => !known.has(m.fingerprint)) },
            )
        },
        (e) => {
          if (!current()) return
          set((old) => old && { ...old, searching: false, found: [] })
          if (!paired.length) fail(String(e))
        },
      )
      await Promise.all([
        scan,
        deviceChecks(
          [...known],
          current,
          (fingerprint) => nearby<Mac['via']>({ action: 'probe', fingerprint }),
          (id, via) =>
            set(
              (old) =>
                old && { ...old, paired: old.paired.map((m) => (m.fingerprint === id ? { ...m, via } : m)) },
            ),
        ),
      ])
    } catch (e) {
      if (current()) fail(String(e))
    } finally {
      if (scanning.current === turn) scanning.current = 0
    }
  }
  function cancel() {
    const request = pending.current
    pending.current = undefined
    if (request) void nearby({ action: 'cancel', request })
  }
  useEffect(() => {
    live.current = true
    void look()
    const timer = setInterval(() => document.visibilityState === 'visible' && void look(), 8000)
    return () => {
      live.current = false
      clearInterval(timer)
      cancel()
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
  async function pair(m?: Mac, address?: string) {
    wait(m?.fingerprint || 'manual')
    report('')
    fail('')
    try {
      const device = /iPhone/.test(navigator.userAgent) ? 'iPhone' : 'iPad'
      const result = await nearby<{ name: string; code: string; request: string; existing?: boolean }>({
        action: 'pair',
        fingerprint: m?.fingerprint,
        device,
        address,
      })
      if (!live.current) {
        if (result.request) void nearby({ action: 'cancel', request: result.request })
        return
      }
      edit(false)
      pop(undefined)
      if (result.existing) {
        report('已验证 Tailscale 地址，原配对继续有效。')
        void look(true)
        return
      }
      pending.current = result.request
      show(result)
      for (;;) {
        const r = await nearby<{ waiting?: boolean }>({ action: 'wait', request: result.request })
        if (pending.current !== result.request || !live.current) return
        if (!r?.waiting) break
      }
      pending.current = undefined
      location.reload()
    } catch (e) {
      if (live.current && String(e) !== '配对已取消') fail(String(e))
      cancel()
      show(undefined)
    } finally {
      wait('')
    }
  }
  const macs = [...(list?.paired ?? []), ...(list?.found ?? [])]

  return (
    <section className="nearby">
      <div className="between device-head">
        <h2>{t('我的设备')}</h2>
        <button
          disabled={!!busy}
          onClick={() => {
            fail('')
            edit(true)
          }}
        >
          {t('添加 Tailscale 设备')}
        </button>
      </div>
      {notice && <p role="status">{notice}</p>}
      {!manual && !menu && error && <p role="alert">{error}</p>}
      {!macs.length && !error && (
        <small>
          {t(
            !list || list.searching
              ? '正在查找设备…'
              : '未发现设备。请开启 Mac 共享，或通过 Tailscale 添加。',
          )}
        </small>
      )}
      <div className="location-grid">
        {macs.map((m) => {
          const paired = list!.paired.includes(m)
          const status =
            busy === m.fingerprint
              ? t('正在连接…')
              : !paired
                ? t('轻点配对')
                : m.via
                  ? t('已配对') + ' · ' + t(m.via)
                  : t(m.via === undefined ? '正在检测…' : '离线 · 轻点重试')
          return (
            <div className="location-slot" key={m.fingerprint}>
              <button
                className="location-card tone-cloud"
                disabled={!!busy}
                aria-label={m.name}
                aria-description={status}
                onClick={() => void (paired ? connect(m) : pair(m))}
              >
                <span className="place-art">
                  <Laptop />
                </span>
                <strong>
                  {m.name}
                  {m.code && ' · ' + m.code}
                </strong>
                <small>
                  <i className={!paired || m.via ? 'online' : ''} />
                  {status}
                </small>
              </button>
              {paired && (
                <button
                  className="place-more"
                  aria-label={t('管理') + ' ' + m.name}
                  disabled={!!busy}
                  onClick={() => {
                    fail('')
                    pop(m)
                  }}
                >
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
            cancel()
          }}
        >
          <div className="share-pair">
            <p>在 Mac 上核对数字并点“允许”。</p>
            <strong className="share-code">{pairing.code.slice(0, 3) + ' ' + pairing.code.slice(3)}</strong>
          </div>
        </Modal>
      )}
      {(menu || manual) && (
        <Modal
          title={menu?.name || '添加 Tailscale 设备'}
          close={() => {
            if (!busy) {
              pop(undefined)
              edit(false)
              fail('')
            }
          }}
        >
          <form
            className="share-settings"
            onSubmit={(e) => {
              e.preventDefault()
              void pair(menu, String(new FormData(e.currentTarget).get('address')))
            }}
          >
            <small>
              填写 Mac「局域网共享」中显示的 IP 或 MagicDNS 名称和端口。
              {menu ? '仅允许原配对设备，验证后保留原配对。' : '已配对的设备会直接更新地址。'}
            </small>
            <input
              name="address"
              aria-label="Tailscale 地址"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              required
              placeholder="mac.example.ts.net:53359"
            />
            {error && <p role="alert">{error}</p>}
            <button className="primary" disabled={!!busy}>
              {busy ? '正在验证…' : menu ? '更新 Tailscale 地址' : '连接'}
            </button>
          </form>
          {menu && (
            <button
              disabled={!!busy}
              className="danger"
              onClick={() => {
                pop(undefined)
                void nearby({ action: 'forget', fingerprint: menu.fingerprint }).then(() => look(true))
              }}
            >
              取消配对
            </button>
          )}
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
            <input
              ref={field}
              type="password"
              autoFocus
              aria-label="Mac 上的密码"
              placeholder="Mac 上的密码"
            />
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

// A paired Mac may use Bonjour, MagicDNS or a Tailscale IP.
export const lanMac = () => ios && !!remote && pairedMac
