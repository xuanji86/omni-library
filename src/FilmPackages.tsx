import { useState } from 'react'
import { Clapperboard, FolderInput, PackageOpen, Tv } from 'lucide-react'
import { confirm, open, save, useApi } from './api'
import type { Shelf } from './Hub'
import { Modal } from './ui'
import './film-packages.css'

export type FilmPlan = {
  stamp: string
  shelves: {
    source: string
    name: string
    kind: 'movie' | 'episode'
    target: string
    count: number
    added: number
    changed: number
    missing: number
    sample: string[]
    conflicts: { id: string; local: string; incoming: string; fields: string[] }[]
  }[]
}
export type Decisions = Record<string, string[]>
const fields: Record<string, string> = {
  title: '片名',
  creator: '导演',
  collection: '系列',
  year: '年份',
  season: '季',
  number: '集',
  tags: '标签',
  details: '演职员及简介',
  cover: '封面',
  wide: '横版图',
  poster: '海报',
  versions: '文件版本',
}
const filters = [{ name: 'Omni Media', extensions: ['omnimedia'] }]

export function FilmPreview({
  plan,
  take,
  change,
}: {
  plan: FilmPlan
  take: Decisions
  change: (v: Decisions) => void
}) {
  return (
    <div className="fp-preview">
      {plan.shelves.map((s) => {
        const choices = take[s.source] || []
        return (
          <section key={s.source}>
            <div className="line">
              {s.kind === 'movie' ? <Clapperboard /> : <Tv />}
              <b className="grow">{s.name}</b>
              <small>{s.target ? '更新已有目录' : '新建独立子库'}</small>
            </div>
            <p>
              {s.count} 部 · 新增 {s.added} · 变更 {s.changed} · 来源移除 {s.missing}
            </p>
            {!!s.sample.length && (
              <p>
                {s.sample.join('、')}
                {s.added + s.changed > s.sample.length ? '…' : ''}
              </p>
            )}
            {!!s.conflicts.length && (
              <fieldset>
                <legend>{s.conflicts.length} 项本机修改 · 勾选改用包内信息</legend>
                {s.conflicts.map((c) => (
                  <label key={c.id}>
                    <input
                      type="checkbox"
                      checked={choices.includes(c.id)}
                      onChange={(e) =>
                        change({
                          ...take,
                          [s.source]: e.target.checked
                            ? [...choices, c.id]
                            : choices.filter((id) => id !== c.id),
                        })
                      }
                    />
                    <span>
                      {c.local}
                      {c.local !== c.incoming && ' → ' + c.incoming} ·{' '}
                      {c.fields.map((k) => fields[k]).join('、')}
                    </span>
                  </label>
                ))}
              </fieldset>
            )}
          </section>
        )
      })}
      <small>
        不导入视频原件。保留收藏和未勾选的本机修改，来源移除的作品会标记为缺失。每个子库可恢复上一版。
      </small>
    </div>
  )
}

export function FilmPackages({
  shelves,
  current,
  close,
  done,
}: {
  shelves: Shelf[]
  current?: Shelf
  close: () => void
  done: (message: string) => Promise<void>
}) {
  const api = useApi()
  const sources = shelves.filter(
    (s) => !s.archived && !s.hidden && !s.catalog && ['movie', 'episode'].includes(s.kind),
  )
  const [selected, pick] = useState(current && sources.includes(current) ? [current.id] : [])
  const [preview, review] = useState<{ path: string; plan: FilmPlan }>()
  const [take, change] = useState<Decisions>({})
  const [busy, wait] = useState(false)
  const [error, fail] = useState('')
  async function run(fn: () => Promise<void>) {
    wait(true)
    fail('')
    try {
      await fn()
    } catch (e) {
      fail(String(e))
    } finally {
      wait(false)
    }
  }
  async function inspect() {
    const path = await open({ filters })
    if (!path) return
    change({})
    review({ path, plan: await api<FilmPlan>('media_bundle', { action: 'preview', path }) })
  }
  async function write() {
    const path = await save({ defaultPath: '影视目录.omnimedia', filters })
    if (!path) return
    const result = await api<{ works: number }>('media_bundle', { action: 'export', path, shelves: selected })
    await done('已导出 ' + selected.length + ' 个子库，共 ' + result.works + ' 部作品')
  }
  async function install() {
    if (!preview) return
    await api('media_bundle', { action: 'install', path: preview.path, stamp: preview.plan.stamp, take })
    await done('影视目录已导入，可从对应媒体类型的侧栏打开')
  }
  async function rollback(s: Shelf) {
    if (!(await confirm('恢复「' + s.name + '」的上一版目录？本机收藏会保留。'))) return
    await api('media_bundle', { action: 'rollback', shelf: s.id })
    await done('已恢复「' + s.name + '」的上一版目录')
  }
  return (
    <Modal
      title={preview ? '预览影视目录' : '影视数据包'}
      close={() => {
        if (!busy) close()
      }}
    >
      <fieldset className="fp-panel" disabled={busy}>
        {preview ? (
          <>
            <FilmPreview plan={preview.plan} take={take} change={change} />
            <div className="between">
              <button
                onClick={() => {
                  review(undefined)
                  fail('')
                }}
              >
                返回
              </button>
              <button className="primary" onClick={() => run(install)}>
                确认导入
              </button>
            </div>
          </>
        ) : (
          <>
            <button className="fp-open" onClick={() => run(inspect)}>
              <FolderInput />
              <span>
                选择 .omnimedia 文件<small>先预览变更，再确认导入</small>
              </span>
            </button>
            {!!sources.length && (
              <section>
                <h3>导出电影与剧集</h3>
                <p>包含目录、演职员、标签、季集、文件版本和海报。不会导出视频、字幕、路径或个人记录。</p>
                {sources.map((s) => (
                  <label key={s.id}>
                    <input
                      type="checkbox"
                      checked={selected.includes(s.id)}
                      onChange={(e) =>
                        pick(e.target.checked ? [...selected, s.id] : selected.filter((id) => id !== s.id))
                      }
                    />
                    {s.kind === 'movie' ? <Clapperboard /> : <Tv />}
                    <span>{s.name}</span>
                  </label>
                ))}
                <button className="primary" disabled={!selected.length} onClick={() => run(write)}>
                  <PackageOpen />
                  导出所选子库（{selected.length}）
                </button>
              </section>
            )}
            {shelves
              .filter((s) => s.catalog && s.rollback && !s.archived && !s.hidden)
              .map((s) => (
                <div className="between" key={s.id}>
                  <b>{s.name}</b>
                  <button onClick={() => run(() => rollback(s))}>恢复上一版</button>
                </div>
              ))}
          </>
        )}
        {busy && <small role="status">正在处理影视数据包…</small>}
        {error && <p role="alert">{error}</p>}
      </fieldset>
    </Modal>
  )
}
