import { useContext } from 'react'
import { PlaybackPlace, stopItems } from './Playback'
import { useMemo, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { GripVertical } from 'lucide-react'
import { useApi, usePlace, open, save, confirm, size } from './api'
import { desktop, ios, remote, forgetFiles } from './connection'
import { Modal } from './ui'
import type { Item, Shelf, Asset } from './Hub'
import './management.css'

type Scan = {
  missing: { id: string; title: string; path: string }[]
  new: string[]
  links: { id: string; path: string }[]
  same: number
  managed: number
  references: number
}
type Part = { id: string; title: string; number: number }
export type Manager = { shelf: Shelf; item?: Item; tab?: '章节管理' | '文件版本' }
const toggle = (values: string[], id: string) =>
  values.includes(id) ? values.filter((v) => v !== id) : [...values, id]
const renumber = (rows: Part[]) => rows.map((v, i) => ({ ...v, number: i + 1 }))
function diagnose(rows: Part[]) {
  const counts = new Map<string | number, number>()
  for (const r of rows) for (const k of [r.number, r.title.trim()]) counts.set(k, (counts.get(k) || 0) + 1)
  const repeated = rows.filter((r) => counts.get(r.number)! > 1 || counts.get(r.title.trim())! > 1)
  const gaps: string[] = []
  let prev = 0
  for (const n of rows.map((r) => r.number).sort((a, b) => a - b)) {
    if (n > prev + 1) gaps.push(n === prev + 2 ? String(n - 1) : [prev + 1, n - 1].join('–'))
    prev = n
  }
  return { repeated, gaps }
}
export function MediaManager({
  state,
  items,
  shelves,
  current,
  close,
  done,
  edit,
  importNew,
  trash,
}: {
  state: Manager
  items: Item[]
  shelves: Shelf[]
  current?: Asset
  close: () => void
  done: (notice?: string) => Promise<void>
  edit: () => void
  importNew: (paths: string[]) => void
  trash: boolean
}) {
  const place = useContext(PlaybackPlace)
  const { item: w, shelf: l } = state,
    shelf = l.id,
    audio = l.kind === 'audiobook',
    local = desktop && !ios && !remote,
    api = useApi(),
    location = usePlace()
  const [tab, page] = useState<string>(state.tab || (w ? '作品管理' : '批量管理'))
  const [busy, wait] = useState(false),
    [error, fail] = useState(''),
    [ids, pick] = useState(w ? [w.id] : []),
    [dest, target] = useState('')
  const [scan, result] = useState<Scan>(),
    [free, loose] = useState<{ key: string; bytes: number }[]>([])
  const [copy, mode] = useState(false),
    [message, say] = useState('')
  const original = useMemo(
    () =>
      Array.from(
        new Map(
          (w?.assets || [])
            .filter((f) => f.chapter)
            .map((f) => [f.chapter!, { id: f.chapter!, number: f.chapterNumber!, title: f.chapterTitle! }]),
        ).values(),
      ),
    [w],
  )
  const [rows, set] = useState(original),
    [chosen, mark] = useState<string[]>([]),
    [name, title] = useState(''),
    [query, search] = useState(''),
    [offset, scroll] = useState(0),
    [dupes, only] = useState(false)
  const { repeated, gaps } = useMemo(() => diagnose(rows), [rows])
  const filtered = (dupes ? repeated : rows).filter((r) =>
    (r.number + ' ' + r.title).toLowerCase().includes(query.toLowerCase()),
  )
  const batch = items.filter((i) => i.library === shelf)
  const options = shelves.filter((s) => s.kind === l.kind && s.id !== shelf && !s.archived && !s.catalog)
  const files = (w?.assets || []).filter((a) => !audio || a.chapter === (current || w?.assets[0])?.chapter)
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
  function apply(cmd: string, args: object = {}, ask = '') {
    void run(async () => {
      if (ask && !(await confirm(ask))) return
      if (!['star', 'edit', 'copy', 'renameVersion'].includes(cmd)) await stopItems(place, ids)
      await api('media', { action: 'manage', cmd, shelf, ids, ...args })
      await done()
    })
  }
  function audit(folder: boolean) {
    void run(async () => {
      const path = folder ? await open({ directory: true, multiple: false }) : null
      if (folder && !path) return
      result(await api<Scan>('media_files', { shelf, action: folder ? 'scan' : 'audit', path }))
    })
  }
  function reorder(id: string, to: string) {
    const a = rows.findIndex((r) => r.id === id),
      b = rows.findIndex((r) => r.id === to)
    if (a < 0 || b < 0 || a === b) return
    const next = rows.slice()
    next.splice(b, 0, ...next.splice(a, 1))
    set(renumber(next))
  }
  const tabs = w
    ? ['作品管理', ...(audio ? ['章节管理'] : []), '文件版本']
    : ['批量管理', ...(local ? ['文件维护'] : [])]
  return (
    <Modal
      wide
      title={w?.title || l.name}
      close={async () => {
        if (!busy && (rows === original || (await confirm('章节修改尚未保存，放弃修改并关闭？')))) close()
      }}
    >
      <fieldset className="mg" disabled={busy}>
        <div className="mg-line">
          {tabs.map((t) => (
            <button
              key={t}
              disabled={rows !== original && t !== tab}
              aria-pressed={tab === t}
              onClick={() => {
                page(t)
                fail('')
                say('')
              }}
            >
              {t}
            </button>
          ))}
          <span className="grow" />
          <small>{w ? l.name : '已选 ' + ids.length + ' 项'}</small>
        </div>
        {tab === '批量管理' && (
          <>
            <div className="mg-line">
              <button onClick={() => pick(batch.map((i) => i.id))}>全选当前结果</button>
              <button onClick={() => pick([])}>取消全选</button>
            </div>
            <div className="mg-scroll">
              {batch.map((i) => (
                <label key={i.id}>
                  <input
                    type="checkbox"
                    checked={ids.includes(i.id)}
                    onChange={() => pick(toggle(ids, i.id))}
                  />
                  {i.title}
                </label>
              ))}
            </div>
            <details>
              <summary>批量编辑资料</summary>
              <form
                className="mg-line"
                onSubmit={(e) => {
                  e.preventDefault()
                  const fields = Object.fromEntries(
                    [...new FormData(e.currentTarget)].filter(([, v]) => String(v).trim()),
                  )
                  if (fields.year) Object.assign(fields, { year: Number(fields.year) })
                  if (fields.tags)
                    Object.assign(fields, {
                      tags: String(fields.tags)
                        .split(/[,，、]+/)
                        .map((x) => x.trim())
                        .filter(Boolean),
                    })
                  if (Object.keys(fields).length)
                    apply('edit', fields, '覆盖所选作品填写的字段？未填字段保持不变。')
                }}
              >
                <input name="creator" placeholder="创作者" />
                {!audio && <input name="collection" placeholder="系列" />}
                <input name="year" type="number" min="0" max="9999" placeholder="年份" />
                {['movie', 'episode'].includes(l.kind) && (
                  <input name="tags" placeholder="标签，用逗号分隔" />
                )}
                <button disabled={!ids.length}>应用资料</button>
              </form>
            </details>
          </>
        )}
        {['批量管理', '作品管理'].includes(tab) && (
          <fieldset disabled={!ids.length}>
            <div className="mg-line">
              {w && <button onClick={edit}>编辑信息</button>}
              {!w?.star && <button onClick={() => apply('star', { value: true })}>收藏</button>}
              {(!w || w.star) && <button onClick={() => apply('star', { value: false })}>取消收藏</button>}
              <button onClick={() => apply('reset', {}, '清除所选作品的进度？')}>重置进度</button>
              {audio && (
                <button onClick={() => apply('finish', {}, '标记为已听完并清除断点？')}>标记已听完</button>
              )}
              {audio && !w && (
                <button
                  disabled={ids.length < 2}
                  onClick={() =>
                    apply(
                      'merge',
                      {},
                      '按勾选顺序合并到「' +
                        batch.find((i) => i.id === ids[0])?.title +
                        '」并连续编号，保留第一本的资料。',
                    )
                  }
                >
                  合并有声书
                </button>
              )}
            </div>
            {options.length > 0 && (
              <div className="mg-line">
                <select value={dest} onChange={(e) => target(e.target.value)}>
                  <option value="">选择同类型子库</option>
                  {options.map((s) => (
                    <option value={s.id} key={s.id}>
                      {s.name}
                      {s.hidden ? ' · 隐藏' : ''}
                    </option>
                  ))}
                </select>
                {['move', 'copy'].map((cmd, i) => (
                  <button
                    key={cmd}
                    disabled={!dest}
                    onClick={() =>
                      apply(cmd, { target: dest }, (i ? '复制' : '移动') + '到所选子库？文件位置保持不变。')
                    }
                  >
                    {i ? '复制到' : '移动到'}
                  </button>
                ))}
              </div>
            )}
            <div className="mg-line">
              <button onClick={() => apply('archive', {}, '归档所选作品？可在已归档中恢复。')}>归档</button>
              <button
                className="mg-remove"
                onClick={() =>
                  apply(
                    'remove',
                    {},
                    '从媒体库移除 ' +
                      (w ? '「' + w.title + '」' : ids.length + ' 项') +
                      '及其所有版本和记录？保留原文件与托管副本。',
                  )
                }
              >
                从媒体库移除
              </button>
            </div>
          </fieldset>
        )}
        {tab === '章节管理' && w && (
          <>
            <div className="mg-line">
              <input
                placeholder="搜索章节"
                value={query}
                onChange={(e) => {
                  search(e.target.value)
                  scroll(0)
                }}
              />
              <button
                aria-pressed={dupes}
                onClick={() => {
                  only(!dupes)
                  scroll(0)
                }}
              >
                同号或同名 · {repeated.length}
              </button>
              <button onClick={() => set(renumber(rows))}>连续编号</button>
              <button onClick={() => mark(filtered.map((r) => r.id))}>全选匹配</button>
              <button onClick={() => mark([])}>清空选择</button>
            </div>
            <small>
              共 {rows.length} 章 · 拖动后自动连续编号 · 缺号 {gaps.length ? gaps.join('、') : '无'}
            </small>
            <div className="mg-scroll" key={offset}>
              {filtered.slice(offset, offset + 80).map((r) => (
                <div className="mg-part" data-part={r.id} key={r.id}>
                  <input
                    aria-label={'选择 ' + r.title}
                    type="checkbox"
                    checked={chosen.includes(r.id)}
                    onChange={() => mark(toggle(chosen, r.id))}
                  />
                  <button
                    aria-label="拖动排序"
                    onPointerDown={(e) => e.currentTarget.setPointerCapture(e.pointerId)}
                    onPointerUp={(e) =>
                      reorder(
                        r.id,
                        document.elementFromPoint(e.clientX, e.clientY)?.closest<HTMLElement>('[data-part]')
                          ?.dataset.part || '',
                      )
                    }
                  >
                    <GripVertical />
                  </button>
                  <input
                    aria-label="章节编号"
                    type="number"
                    min="0"
                    max="999999"
                    value={r.number}
                    onChange={(e) =>
                      set(rows.map((v) => (v === r ? { ...r, number: Number(e.target.value) } : v)))
                    }
                  />
                  <input
                    aria-label="章节标题"
                    value={r.title}
                    onChange={(e) => set(rows.map((v) => (v === r ? { ...r, title: e.target.value } : v)))}
                  />
                </div>
              ))}
            </div>
            <div className="mg-line">
              <button disabled={!offset} onClick={() => scroll(offset - 80)}>
                上一页
              </button>
              {filtered.length ? offset + 1 : 0}–{Math.min(offset + 80, filtered.length)} / {filtered.length}
              <button disabled={offset + 80 >= filtered.length} onClick={() => scroll(offset + 80)}>
                下一页
              </button>
              <span className="grow" />
              <button
                className="primary"
                disabled={rows === original}
                onClick={() =>
                  apply('chapters', {
                    rows,
                    before: original.map((r) => r.id),
                    expected: original,
                    chapters: rows.map((r) => r.id),
                  })
                }
              >
                保存章节
              </button>
            </div>
            <fieldset disabled={rows !== original}>
              {rows !== original && <small>请先保存章节修改再进行其他操作</small>}
              <div className="mg-line">
                <input placeholder="新书名" value={name} onChange={(e) => title(e.target.value)} />
                <button
                  disabled={!name.trim() || !chosen.length || chosen.length === rows.length}
                  onClick={() => apply('split', { chapters: chosen, title: name }, '将所选章节拆分为新书？')}
                >
                  拆分为新书
                </button>
                <button
                  className="mg-remove"
                  disabled={!chosen.length}
                  onClick={() =>
                    apply(
                      'removeChapters',
                      { chapters: chosen },
                      '移除 ' + chosen.length + ' 章和相关记录？空书将一并移除，文件保留。',
                    )
                  }
                >
                  移除所选章节 ({chosen.length})
                </button>
              </div>
              <div className="mg-line">
                <button
                  onClick={() =>
                    run(async () => {
                      const paths = await open({
                        multiple: true,
                        filters: [
                          {
                            name: '音频',
                            extensions: ['mp3', 'm4a', 'flac', 'wav', 'aac', 'opus', 'ogg', 'm4b'],
                          },
                        ],
                      })
                      if (!paths?.length) return
                      let added = 0
                      try {
                        for (const path of paths.sort((a, b) =>
                          a.localeCompare(b, undefined, { numeric: true }),
                        )) {
                          const response = await api<{ status: string }>('media_add', {
                            shelf,
                            appendTo: w.id,
                            path,
                            title: path
                              .split(/[\\/]/)
                              .pop()!
                              .replace(/\.[^.]+$/, ''),
                            copy: ios || copy || !!remote,
                          })
                          if (response.status !== 'duplicate') added++
                          say('已追加 ' + added + ' 章')
                        }
                      } catch (e) {
                        if (!added) throw e
                        await done('已追加 ' + added + ' 章，后续文件未导入。' + String(e))
                        return
                      } finally {
                        forgetFiles()
                      }
                      if (!added) throw Error('所选文件已存在')
                      await done()
                    })
                  }
                >
                  追加章节…
                </button>
                {!remote && !ios && (
                  <label>
                    <input type="checkbox" checked={copy} onChange={() => mode(!copy)} />
                    复制到媒体库
                  </label>
                )}
              </div>
            </fieldset>
          </>
        )}
        {tab === '文件版本' &&
          files.map((f) => (
            <form
              className="mg-line"
              key={f.id}
              onSubmit={(e) => {
                e.preventDefault()
                apply('renameVersion', { asset: f.id, label: new FormData(e.currentTarget).get('label') })
              }}
            >
              <small>
                {f.chapterTitle && f.chapterTitle + ' · '}
                {f.ext} · {size(f.bytes)} · {f.managed ? '托管' : '引用'}
              </small>
              <input name="label" aria-label="版本名称" defaultValue={f.label} />
              <button>改名</button>
              <button
                type="button"
                disabled={f.preferred}
                onClick={() => apply('preferred', { asset: f.id })}
              >
                {f.preferred ? '首选' : '设为首选'}
              </button>
              {local && !f.cloudOnly && (
                <button
                  type="button"
                  onClick={() =>
                    run(async () => {
                      const path = f.managed ? await save({ defaultPath: '导出副本.' + f.ext }) : null
                      if (f.managed && !path) return
                      await api('media_files', {
                        action: 'convert',
                        asset: f.id,
                        shelf,
                        path,
                        copy: !f.managed,
                      })
                      await done()
                    })
                  }
                >
                  {f.managed ? '导出并改为引用…' : '复制为托管'}
                </button>
              )}
              <button
                type="button"
                className="mg-remove"
                onClick={() =>
                  apply(
                    'removeVersion',
                    { asset: f.id },
                    '移除此版本？若无其他版本，将同时移除空章节或作品。保留文件。',
                  )
                }
              >
                移除版本
              </button>
            </form>
          ))}
        {tab === '文件维护' && (
          <>
            <div className="mg-line">
              <button onClick={() => audit(false)}>检查失效引用</button>
              <button onClick={() => audit(true)}>增量扫描文件夹…</button>
              {trash && (
                <button
                  onClick={() =>
                    run(async () => {
                      const list = await api<typeof free>('media_files', { action: 'detached' })
                      loose(list)
                      say('当前媒体库可清理的托管副本 · ' + list.length)
                    })
                  }
                >
                  检查未使用副本
                </button>
              )}
            </div>
            {scan && (
              <>
                <small>
                  托管 {size(scan.managed)} · 引用 {size(scan.references)} · 异常 {scan.missing.length} · 重复{' '}
                  {scan.same}
                </small>
                <div className="mg-scroll">
                  {scan.missing.map((v) => (
                    <p key={v.id}>
                      {v.title} · {v.path}
                    </p>
                  ))}
                  {scan.new.map((p) => (
                    <p key={p}>新增 · {p}</p>
                  ))}
                </div>
                <div className="mg-line">
                  <button
                    disabled={!scan.links.length}
                    onClick={() =>
                      run(async () => {
                        await api('media_files', { shelf, action: 'repair', links: scan.links })
                        await done()
                      })
                    }
                  >
                    按内容重新定位 ({scan.links.length})
                  </button>
                  <button disabled={!scan.new.length} onClick={() => importNew(scan.new)}>
                    导入新增 ({scan.new.length})
                  </button>
                </div>
              </>
            )}
            {free.map((v) => (
              <div key={v.key} className="mg-line">
                <small>
                  {v.key} · {size(v.bytes)}
                </small>
                <button
                  className="mg-remove"
                  onClick={() =>
                    run(async () => {
                      if (await confirm('将此未使用托管副本移至系统废纸篓？\n' + v.key)) {
                        await invoke('trash_managed', { key: v.key, location, confirmed: true })
                        loose(free.filter((x) => x !== v))
                        say('已移至废纸篓')
                      }
                    })
                  }
                >
                  移至废纸篓
                </button>
              </div>
            ))}
          </>
        )}
      </fieldset>
      {(busy || error || message) && (
        <p role={error ? 'alert' : 'status'}>{error || message || '正在处理…'}</p>
      )}
    </Modal>
  )
}
