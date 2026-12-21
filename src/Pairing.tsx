import { invoke } from '@tauri-apps/api/core'
import { useEffect, useState, useRef } from 'react'
import { ArrowLeft, Cloud, CloudDownload, LockKeyhole, GitBranch, RefreshCw, Plus, Check } from 'lucide-react'
import { cloudSpaces, selectSpace, remote, desktop, disconnect, open, confirm } from './connection'
import { macPlayer } from './Cinema'
import { Modal } from './ui'
import { lanMac } from './Share'
import type { Visit, Place } from './Places'
import { size, usePlace } from './api'
import './pairing.css'
type CloudSpace = { id: string; name: string; encrypted: boolean; head: string }
export type Paired = {
  paused?: boolean
  unpaired?: boolean
  pending?: boolean
  id: string
  name: string
  status: string
  address: string
}
export const pair = <T,>(action: string, args: object = {}) =>
  invoke<T>('paired', { req: { action, ...args } })
const newId = () => crypto.randomUUID().replaceAll('-', '')
export function CloudPicker({ enter, auto }: { enter: (v: Visit) => void; auto: boolean }) {
  const [list, set] = useState<CloudSpace[]>(),
    [error, fail] = useState(''),
    [busy, wait] = useState(false)
  const [dialog, show] = useState<CloudSpace | 'new'>()
  const key = useRef(newId())
  async function choose(s: CloudSpace) {
    if (s.encrypted) {
      show(s)
      return
    }
    await selectSpace(s.id)
    enter({ session: 'remote', place: { id: s.id, name: s.name, managed: false, online: true } })
  }
  async function load(first = false) {
    wait(true)
    fail('')
    try {
      const v = await cloudSpaces<CloudSpace[]>({ action: 'list' })
      set(v)
      if (first && auto && v.length === 1 && !v[0].encrypted) await choose(v[0])
    } catch (e) {
      fail(String(e))
    } finally {
      wait(false)
    }
  }
  useEffect(() => {
    void load(true)
  }, [])
  return (
    <div className="place-page">
      <header className="place-bar">
        <button onClick={disconnect} data-ios-back>
          <ArrowLeft />
          {desktop ? '断开并返回首页' : '退出登录'}
        </button>
        <span className="place-current">{lanMac() ? remote!.replace(/^https:\/\/|\.local:\d+$/g, '') : remote}</span>
        <span className="grow" />
        <button onClick={() => load()} disabled={busy} aria-label="刷新">
          <RefreshCw />
        </button>
      </header>
      <main className="place-body">
        <div className="place-heading">
          <div>
            <h1>{lanMac() ? '选择媒体库' : '云端媒体库'}</h1>
            {!lanMac() && <p>普通库可直接浏览。配对库需要桌面端解锁。</p>}
          </div>
        </div>
        {error && <p role="alert">{error}</p>}
        <div className="location-grid">
          {list?.map((s) => (
            <button
              key={s.id}
              aria-label={s.name}
              disabled={busy || (s.encrypted && (!macPlayer || !s.head))}
              className="location-card tone-cloud"
              onClick={() => choose(s).catch((e) => fail(String(e)))}
            >
              <span className="place-art">{s.encrypted ? <LockKeyhole /> : <Cloud />}</span>
              <strong>{s.name}</strong>
              <small>
                {s.encrypted
                  ? s.head
                    ? macPlayer
                      ? '加密配对 · 在本机重建'
                      : '加密配对 · 请用桌面端打开'
                    : '首次备份未完成'
                  : lanMac()
                    ? 'Mac 上的媒体库'
                    : '普通云端库'}
              </small>
            </button>
          ))}
          {list && !lanMac() && (
            <button
              className="location-card place-new"
              onClick={() => {
                key.current = newId()
                show('new')
              }}
            >
              <span className="place-art">
                <Plus />
              </span>
              <strong>新建云端媒体库</strong>
              <small>在这台服务器上独立保存</small>
            </button>
          )}
        </div>
      </main>
      {dialog === 'new' ? (
        <Modal title="新建云端媒体库" close={() => show(undefined)}>
          <form
            className="place-form"
            onSubmit={async (e) => {
              e.preventDefault()
              const name = String(new FormData(e.currentTarget).get('name') || '').trim()
              wait(true)
              fail('')
              try {
                await cloudSpaces({ action: 'create', id: key.current, name })
                show(undefined)
                await load()
              } catch (e) {
                fail(String(e))
              } finally {
                wait(false)
              }
            }}
          >
            <label>
              媒体库名称
              <input required maxLength={80} name="name" autoFocus />
            </label>
            <small>普通云端库支持网页浏览，服务器可读取内容。需要端到端加密请从本机创建配对库。</small>
            {error && <p role="alert">{error}</p>}
            <button className="primary" disabled={busy}>
              创建
            </button>
          </form>
        </Modal>
      ) : (
        dialog && <PairForm cloud={dialog} close={() => show(undefined)} done={disconnect} />
      )}
    </div>
  )
}
export function PairForm({
  cloud,
  source,
  initial,
  path,
  close,
  done,
}: {
  cloud?: CloudSpace
  source?: Place
  initial?: string
  path?: string
  close: () => void
  done: () => void
}) {
  const [busy, wait] = useState(false),
    [error, fail] = useState(''),
    [folder, pick] = useState(path)
  const [report, set] = useState<{
    hidden: boolean
    files: number
    records: number
    size: number
    revision: string
  }>()
  const id = useRef(cloud?.id || newId())
  const title = cloud ? '在本机重建' : source ? '整库备份到云端' : '新建加密配对库'
  useEffect(() => {
    if (source)
      pair<NonNullable<typeof report>>('preflight', { source: source.id }).then(set, (e) => fail(String(e)))
  }, [])
  return (
    <Modal
      title={title}
      close={() => {
        if (!busy) close()
      }}
    >
      <form
        className="place-form pairing"
        onSubmit={async (e) => {
          e.preventDefault()
          const f = new FormData(e.currentTarget)
          if (!cloud && f.get('password') !== f.get('repeat')) {
            fail('两次密码不一致')
            return
          }
          wait(true)
          fail('')
          try {
            await pair(cloud ? 'restore' : 'create', {
              id: id.current,
              name: cloud?.name || f.get('name'),
              address: cloud ? remote : f.get('address'),
              token: f.get('token'),
              password: f.get('password'),
              path: folder,
              source: source?.id,
              revision: report?.revision,
              confirm: true,
            })
            done()
          } catch (e) {
            fail(String(e))
          } finally {
            wait(false)
          }
        }}
      >
        {cloud ? (
          <div className="group">
            <b>{cloud.name}</b>
            <p>仅重建目录 · 默认下载 0 个文件</p>
            <small>可以立刻搜索作品，原件、封面、字幕和完整历史等你选择后再下载。</small>
          </div>
        ) : (
          <>
            <label>
              云端库名
              <input name="name" required maxLength={80} defaultValue={initial || source?.name} />
            </label>
            <label>
              服务器地址
              <input
                type="url"
                name="address"
                required
                placeholder="https://library.example.org"
                autoComplete="off"
              />
            </label>
            <label>
              访问令牌
              <input
                type="password"
                name="token"
                required
                minLength={32}
                maxLength={256}
                autoComplete="off"
              />
            </label>
          </>
        )}
        {source && (
          <div className="group">
            {report ? (
              <>
                <b>
                  {report.files} 个文件 · {size(report.size)}
                </b>
                <p>
                  {report.records} 条版本记录{report.hidden ? ' · 含隐藏内容' : ''}
                </p>
                <small>
                  加密上传这份库的资料和所有关联原件，创建独立配对副本。原库保留，不再跟随配对副本同步。
                </small>
              </>
            ) : (
              '正在本机预检…'
            )}
          </div>
        )}
        <label>
          备份密码
          <input
            name="password"
            type="password"
            autoComplete="new-password"
            required
            minLength={10}
            placeholder="至少 10 位，请另行保管"
          />
        </label>
        {!cloud && (
          <label>
            确认备份密码
            <input name="repeat" type="password" autoComplete="new-password" required minLength={10} />
          </label>
        )}
        <button
          type="button"
          onClick={async () => {
            const p = await open({ directory: true, multiple: false })
            if (p) pick(p)
          }}
        >
          {folder || '默认存储位置 · 选择空文件夹…'}
        </button>
        <small>内容和历史在本机加密。服务器可见库名与传输量。请妥善保管密码，丢失后服务器无法找回。</small>
        <label className="pair-agree">
          <input type="checkbox" required />
          我同意在本机钥匙串保存令牌和备份密码，启动时自动同步此库{!cloud ? '，含隐藏内容和引用原件' : ''}。
        </label>
        {error && <p role="alert">{error}</p>}
        <button disabled={busy || (!!source && !report)} className="primary">
          {busy ? '处理中，请勿退出…' : cloud ? '仅重建目录' : source ? '确认整库加密上传' : '创建并配对'}
        </button>
      </form>
    </Modal>
  )
}
type Item = {
  sha: string
  id: string
  title: string
  kind: string
  group: string
  local: boolean
  size: number
}
type Version = { commit: string; head: string; time: number; message: string; local?: boolean }
const fieldLabel: Record<string, string> = {
  title: '标题',
  name: '名称',
  labels: '自定义标签',
  file: '文件路径',
  kind: '类别',
  metadata: '影片资料',
  sha: '内容摘要',
  size: '文件大小',
  bytes: '文件大小',
  year: '年份',
  creator: '创作者',
  collection: '系列',
  language: '语言',
  star: '收藏',
  position: '进度',
  archived: '归档',
  season: '季',
  number: '集',
  ext: '文件格式',
  profile: '演员资料',
  data: '书目信息',
  value: '记录',
  library: '所属子库',
  digest: '目录摘要',
  cover: '封面',
  id: '编号',
  work: '作品编号',
  actor: '演员',
  manual: '手动选择',
  label: '版本名称',
  version: '版本',
  finished: '已完成',
}
function describe(field: string, v: unknown) {
  if (v == null) return '无'
  if (['size', 'bytes'].includes(field) && typeof v === 'number') return size(v)
  if (['star', 'archived', 'finished', 'manual'].includes(field)) return v ? '是' : '否'
  const text = typeof v === 'string' ? v : JSON.stringify(v)
  if (field === 'labels') {
    try {
      const tags = JSON.parse(text)
      if (Array.isArray(tags)) return tags.join('、')
    } catch {
      /* older labels were stored as text */
    }
  }
  if (field === 'kind')
    return (
      (
        {
          book: '电子书',
          movie: '电影',
          episode: '剧集',
          comic: '漫画',
          avatar: '头像',
          media: '影音',
          music: '音乐',
          audiobook: '有声书',
          subtitle: '字幕',
          cover: '封面',
        } as Record<string, string>
      )[text] || text
    )
  return text.replace(/[a-f0-9]{32,64}/gi, (id) => id.slice(0, 10) + '…')
}
export function PairTools({ visit, reload }: { visit: Visit; reload: () => void }) {
  const [panel, show] = useState<'files' | 'history'>(),
    [error, fail] = useState(''),
    [busy, wait] = useState(false),
    [note, say] = useState('')
  const [files, list] = useState<Item[]>([]),
    [selected, set] = useState(new Set<string>()),
    [term, search] = useState(''),
    [kind, filter] = useState('all')
  const [rows, versions] = useState<Version[]>([]),
    [missing, more] = useState(false),
    [branches, forks] = useState<Version[]>([])
  const [from, left] = useState(''),
    [to, right] = useState(''),
    [delta, diff] = useState<{ field: string; before: unknown; after: unknown; title: string }[]>([])
  const call = <T,>(action: string, arg: object = {}) => pair<T>(action, { ...arg, session: visit.session })
  async function run(f: () => Promise<void>) {
    if (busy) return
    wait(true)
    fail('')
    say('')
    try {
      await f()
    } catch (e) {
      fail(String(e))
    } finally {
      wait(false)
    }
  }
  async function history(deep = false) {
    const h = await call<{ rows: Version[]; missing: boolean }>(deep ? 'deepen' : 'history')
    versions(h.rows)
    more(h.missing)
    if ('draft' in h) say('本机提交待上传')
    diff([])
    left(h.rows.at(-1)?.head || '')
    right(h.rows[0]?.head || '')
  }
  const byTitle = new Map<string, typeof delta>()
  for (const d of delta) {
    if (!byTitle.has(d.title)) byTitle.set(d.title, [])
    byTitle.get(d.title)!.push(d)
  }
  const visible = files.filter(
    (f) =>
      (kind === 'all' || kind === f.kind) &&
      (f.title + ' ' + f.group).toLowerCase().includes(term.toLowerCase()),
  )
  const picked = files.filter((f) => selected.has(f.id))
  const count = picked.reduce((n, f) => n + f.size, 0)
  const kinds: Record<string, string> = {
    media: '影音',
    book: '电子书',
    subtitle: '字幕',
    cover: '封面',
    avatar: '头像',
    private: '加密副本',
  }
  const restore = (v: Version) =>
    run(async () => {
      if (!(await confirm('将选定版本作为新提交，保留旧历史并锁定媒体库。未下载的原件仍需手动下载。'))) return
      const r = await call<{ closed: boolean; error?: string }>('resolve', { target: v.head })
      if (r.error) window.alert(r.error)
      if (r.closed) location.reload()
    })
  return (
    <>
      <button
        onClick={() => {
          show('files')
          set(new Set())
          void run(async () => list(await call('files')))
        }}
      >
        <CloudDownload />
        按需下载
      </button>
      <button
        onClick={() => {
          show('history')
          forks([])
          void run(() => history())
        }}
      >
        <GitBranch />
        版本历史
      </button>
      {panel && (
        <Modal
          wide
          title={panel === 'files' ? '按需下载' : '版本历史 · Git'}
          close={() => {
            if (!busy) {
              show(undefined)
              reload()
            }
          }}
        >
          <div className="pair-tools">
            <div className="between">
              <span>
                {visit.place.name}
                {busy ? ' · 正在处理…' : note ? ' · ' + note : ''}
              </span>
              <button
                disabled={busy}
                onClick={() =>
                  run(async () => {
                    const v = await call<{ status: string; conflict: boolean }>('sync')
                    say(v.status)
                    if (panel === 'history') {
                      await history()
                      if (v.conflict) forks(await call('compare'))
                    } else list(await call('files'))
                  })
                }
              >
                <RefreshCw />
                立即同步
              </button>
            </div>
            {error && <p role="alert">{error}</p>}
            {panel === 'files' ? (
              <>
                <p>只下载勾选的文件。原件、封面和字幕分开选择。</p>
                <div className="line wrap">
                  <input
                    placeholder="搜索作品、子库或系列"
                    value={term}
                    onChange={(e) => search(e.target.value)}
                  />
                  <select aria-label="文件类别" value={kind} onChange={(e) => filter(e.target.value)}>
                    <option value="all">全部类别</option>
                    {Object.entries(kinds).map(([k, v]) => (
                      <option value={k} key={k}>
                        {v}
                      </option>
                    ))}
                  </select>
                  <button onClick={() => set(new Set(visible.filter((f) => !f.local).map((f) => f.id)))}>
                    选择当前结果
                  </button>
                  <button onClick={() => set(new Set())}>清空选择</button>
                </div>
                <div className="pair-list">
                  {visible.map((f) => (
                    <label key={f.id}>
                      <input
                        type="checkbox"
                        disabled={busy}
                        checked={selected.has(f.id)}
                        onChange={() => {
                          const n = new Set(selected)
                          if (n.has(f.id)) n.delete(f.id)
                          else n.add(f.id)
                          set(n)
                        }}
                      />
                      <span>
                        {f.title}
                        <small>
                          {kinds[f.kind]} · {f.group.replace(/ \/ $/, '')}
                        </small>
                      </span>
                      <small>
                        {size(f.size)} · {f.local ? '可离线使用' : '仅云端'}
                      </small>
                    </label>
                  ))}
                </div>
                <div className="between">
                  <b>
                    已选 {selected.size} 个 · {size(count)}
                  </b>
                  <button
                    disabled={busy || !picked.length || picked.some((f) => !f.local)}
                    onClick={() =>
                      run(async () => {
                        if (await confirm('仅移除所选本机托管副本？云端原件仍会保留。')) {
                          list(await call('evict', { ids: [...selected] }))
                          set(new Set())
                        }
                      })
                    }
                  >
                    移除本机下载
                  </button>
                  <button
                    className="primary"
                    disabled={busy || !picked.length || picked.some((f) => f.local)}
                    onClick={() =>
                      run(async () => {
                        list(await call('download', { ids: [...selected] }))
                        set(new Set())
                        say('下载完成，校验通过')
                      })
                    }
                  >
                    <Check />
                    确认下载
                  </button>
                </div>
              </>
            ) : (
              <>
                <small>历史只包含资料与文件清单，恢复时新增版本。可在下方选择两个版本比较。</small>
                <div className="line wrap">
                  <button
                    disabled={busy}
                    onClick={() =>
                      run(async () => {
                        forks(await call('compare'))
                        say('已获取云端可选版本')
                      })
                    }
                  >
                    检查冲突
                  </button>
                  {missing && (
                    <button disabled={busy} onClick={() => run(() => history(true))}>
                      加载完整版本历史
                    </button>
                  )}
                </div>
                {branches.length > 1 && (
                  <div className="group">
                    <b>版本冲突 · 自动覆盖已暂停</b>
                    {branches.map((v) => (
                      <div className="between" key={v.head}>
                        <span>
                          {v.commit.slice(0, 9)} · {v.local ? '本机' : '其他设备'} ·{' '}
                          {new Date(v.time * 1000).toLocaleString()}
                        </span>
                        <button disabled={busy} onClick={() => restore(v)}>
                          采用此版本
                        </button>
                      </div>
                    ))}
                  </div>
                )}
                <div className="pair-list">
                  {rows.map((v) => (
                    <div key={v.head}>
                      <GitBranch />
                      <span>
                        <strong>{v.message}</strong>
                        <small>
                          {new Date(v.time * 1000).toLocaleString()} · {v.commit.slice(0, 10)}
                        </small>
                      </span>
                      <button disabled={busy} onClick={() => restore(v)}>
                        恢复到此版本
                      </button>
                    </div>
                  ))}
                </div>
                <div className="line wrap">
                  {[from, to].map((val, i) => (
                    <select
                      key={i}
                      aria-label={i ? '目标版本' : '起始版本'}
                      value={val}
                      onChange={(e) => (i ? right : left)(e.target.value)}
                    >
                      {[...new Map([...rows, ...branches].map((r) => [r.head, r])).values()].map((v) => (
                        <option key={v.head} value={v.head}>
                          {v.commit.slice(0, 9)} · {v.message || '冲突版本'}
                        </option>
                      ))}
                    </select>
                  ))}
                  <button
                    disabled={busy || !from || !to || from === to}
                    onClick={() =>
                      run(async () => {
                        const d = await call<typeof delta>('diff', { from, to })
                        diff(d)
                        say('共 ' + d.length + ' 项差异')
                      })
                    }
                  >
                    比较版本
                  </button>
                </div>
                <div className="pair-list">
                  {Array.from(byTitle).map(([title, changes]) => {
                    const added = changes.every((d) => d.before == null)
                    const removed = changes.every((d) => d.after == null)
                    const fields = changes.filter(
                      (d) => !['id', 'sha', 'digest', 'library', 'work', 'file'].includes(d.field),
                    )
                    return (
                      <details key={title} className="version-change">
                        <summary>
                          <b>{added ? '新增' : removed ? '移除' : '修改'}</b>
                          {title}
                          <small>
                            {[...new Set(fields.map((d) => fieldLabel[d.field] || d.field))]
                              .slice(0, 4)
                              .join(' · ')}
                            　{changes.length} 项
                          </small>
                        </summary>
                        {changes.map((d, i) => (
                          <p key={i}>
                            <strong>{fieldLabel[d.field] || d.field}</strong>　{describe(d.field, d.before)} →{' '}
                            {describe(d.field, d.after)}
                          </p>
                        ))}
                      </details>
                    )
                  })}
                </div>
              </>
            )}
          </div>
        </Modal>
      )}
    </>
  )
}

export function CloudFile({ sha, refresh }: { sha: string; refresh: () => Promise<unknown> }) {
  const session = usePlace()
  const [busy, wait] = useState(false),
    [error, fail] = useState('')
  return (
    <>
      <button
        disabled={busy}
        className="primary"
        onClick={async () => {
          wait(true)
          fail('')
          try {
            const items = await pair<Item[]>('files', { session })
            const item = items.find((i) => i.sha === sha && !i.local)
            if (!item) throw Error('请返回资源类型页，在「按需下载」中选择文件。')
            if (await confirm('下载 ' + item.title + ' · ' + size(item.size) + '？')) {
              await pair('download', { session, ids: [item.id] })
              await refresh()
            }
          } catch (e) {
            fail(String(e))
          } finally {
            wait(false)
          }
        }}
      >
        <CloudDownload />
        {busy ? '正在处理…' : '仅云端 · 下载此版本'}
      </button>
      {error && <small role="alert">{error}</small>}
    </>
  )
}
