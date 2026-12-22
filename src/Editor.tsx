import { translator } from './i18n'
import { useEffect, useMemo, useRef, useState } from 'react'
import {
  ArrowLeftCircle,
  BookOpen,
  CheckCircle2,
  CircleAlert,
  Copy,
  FileQuestion,
  LockKeyhole,
  Search,
  X,
} from 'lucide-react'
import {
  useLibrary,
  confirm,
  fields,
  open,
  type Detail,
  type Fields,
  type Local,
  type PanelProps,
  type Result,
  type Snapshot,
  type Work,
} from './api'
import { Cover, Modal } from './ui'
import {
  columns,
  workLevel,
  editKeys,
  type Hit,
  candidatesFor,
  missingFields,
  changesFor,
} from './EditorRules'
import './editor.css'

export type EditorTask =
  | { kind: 'import'; paths: string[] }
  | { kind: 'manual'; work?: Work; code?: string }
  | { kind: 'edit'; work: Work; code: string }
  | { kind: 'batch'; works: Work[] }
  | { kind: 'move'; edition: Local }

type ImportRow = Result & {
  path: string
  title?: string
  author?: string
  language?: string
  series?: string
  sha?: string
  previous?: string
  oldFile?: string
}
const unpackName = (path: string) => path.split(/[\\/]/).pop() || path
const fallbackSeries = '(不分系列)'
const pending = (row: ImportRow) => row.status === 'review' || row.status === 'conflict'
const message = (e: unknown) => (e instanceof Error ? e.message : String(e))
const findWorks = (works: Work[], query: string) => {
  const q = query.trim().toLowerCase()
  return q ? works.filter((w) => w.searchable.includes(q) || w.displayTitle.toLowerCase().includes(q)) : works
}

function SeriesOptions({ data }: { data: Snapshot }) {
  const names = new Set([fallbackSeries, ...data.works.map((w) => w.series)])
  return (
    <datalist id="om-series">
      {[...names].map((name) => (
        <option key={name} value={name} />
      ))}
    </datalist>
  )
}

function ModePicker({
  creating,
  onChange,
  t,
}: {
  t: ReturnType<typeof translator>
  creating: boolean
  onChange: (create: boolean) => void
}) {
  return (
    <div className="ed-mode">
      {[false, true].map((create) => (
        <button key={String(create)} aria-pressed={create === creating} onClick={() => onChange(create)}>
          {create ? t('新建本机书目') : t('已有书目')}
        </button>
      ))}
    </div>
  )
}

function Category({
  value,
  change,
  data,
  disabled,
}: {
  value: string
  change: (s: string) => void
  data: Snapshot
  disabled?: boolean
}) {
  const t = translator(data.settings.locale)
  const categories = new Set(['小说', '资料', '漫画', '杂志', ...data.works.map((w) => w.cat)])
  return (
    <select aria-label={t('类别')} value={value} onChange={(e) => change(e.target.value)} disabled={disabled}>
      {[...categories].map((name) => (
        <option key={name} value={name}>
          {t(name)}
        </option>
      ))}
    </select>
  )
}

function Resolve({
  row,
  data,
  close,
  refresh,
  replaceRow,
}: Pick<PanelProps, 'data' | 'close' | 'refresh'> & {
  row: ImportRow
  replaceRow?: (next: ImportRow) => void
}) {
  const { api, fileAction } = useLibrary()
  const t = translator(data.settings.locale)
  const moving = row.status === 'move'
  const [creating, create] = useState(!row.workID)
  const [target, select] = useState(row.workID)
  const [title, rename] = useState(row.title || unpackName(row.path).replace(/\.(epub|pdf)$/i, ''))
  const [author, by] = useState(row.author || '')
  const [series, chooseSeries] = useState(row.series || fallbackSeries)
  const [cat, chooseCat] = useState('小说')
  const [language, setLanguage] = useState(row.language || '')
  const [q, query] = useState('')
  const [busy, wait] = useState(false)
  const [error, warn] = useState('')
  const matches = findWorks(data.works, q)
  const conflict =
    !creating && row.status === 'conflict' && target === row.workID && language === row.language
  const invalid =
    !Object.values(data.languages).includes(language) ||
    (creating
      ? !title.trim() || !series.trim()
      : !target ||
        !matches.some((w) => w.id === target) ||
        (moving && row.workID === target && language === row.language))
  const cancel = () => {
    if (!busy) close()
  }

  async function commit(keepBoth = false) {
    if (invalid || busy) return
    wait(true)
    warn('')
    const destination = creating
      ? { newTitle: title.trim(), author: author.trim(), series: series.trim(), category: cat }
      : { workID: target }
    const args = { sha: row.sha, language, ...destination }
    try {
      if (moving) {
        const answer = await api('manage', {
          ...args,
          manage: 'move',
          editionFile: row.path,
          sourceID: row.workID,
        })
        await refresh(answer.workID)
        close()
        return
      }
      if (
        conflict &&
        !keepBoth &&
        !(await confirm(t('原有主版本将先备份再替换。要继续吗？'), {
          title: t('备份并替换'),
          kind: 'warning',
        }))
      )
        return
      const answer = await api<ImportRow>('import', {
        ...args,
        path: row.path,
        keepBoth,
        replace: conflict && !keepBoth ? row.previous : undefined,
      })
      if (answer.status === 'imported') await refresh()
      replaceRow?.({ ...answer, path: row.path })
    } catch (e) {
      warn(message(e))
    } finally {
      wait(false)
    }
  }
  return (
    <Modal title={moving ? t('修改书目归属') : t('核对书目')} close={cancel}>
      <fieldset className="ed-fields ed-resolve" disabled={busy}>
        <b className="ed-name" title={row.path}>
          {unpackName(row.path)}
        </b>
        <ModePicker t={t} creating={creating} onChange={create} />
        {creating ? (
          <>
            <label>
              {t('书名')}
              <input value={title} onChange={(e) => rename(e.target.value)} maxLength={250} />
            </label>
            <label>
              {t('作者')}
              <input value={author} onChange={(e) => by(e.target.value)} />
            </label>
            <label>
              {t('系列')}
              <input list="om-series" value={series} onChange={(e) => chooseSeries(e.target.value)} />
            </label>
            <SeriesOptions data={data} />
            <label>
              {t('类别')}
              <Category data={data} value={cat} change={chooseCat} />
            </label>
          </>
        ) : (
          <>
            <input
              type="search"
              placeholder={t('搜索书名或作者')}
              aria-label={t('搜索书名或作者')}
              value={q}
              onChange={(e) => query(e.target.value)}
            />
            <div className="ed-picks">
              {matches.length === 0 && <p>{t('没有匹配的作品')}</p>}
              {matches
                .slice()
                .sort((a, b) => Number(b.id === row.workID) - Number(a.id === row.workID))
                .map((w) => (
                  <button key={w.id} aria-pressed={target === w.id} onClick={() => select(w.id)}>
                    <b>{w.displayTitle}</b>
                    <small>
                      {[w.title !== w.displayTitle ? w.title : '', w.series, w.author, w.year]
                        .filter(Boolean)
                        .join(' · ')}
                    </small>
                  </button>
                ))}
            </div>
          </>
        )}
        <label>
          {t('版本语言')}
          <select value={language} onChange={(e) => setLanguage(e.target.value)}>
            <option value="">{t('请选择')}</option>
            {Object.values(data.languages).map((name) => (
              <option key={name} value={name}>
                {t(name)}
              </option>
            ))}
          </select>
        </label>
        {moving && <p>{t('已有主版本保持不变，只移动所选文件。')}</p>}
        {conflict && (
          <div>
            <p>
              {t(row.message)} · {t('现有主版本')}
            </p>
            {row.oldFile && (
              <button
                className="ed-name"
                title={row.oldFile}
                onClick={() => fileAction('reveal', row.oldFile!).catch((e) => warn(message(e)))}
              >
                {unpackName(row.oldFile)}
              </button>
            )}
          </div>
        )}
        {error && <p role="alert">{t(error)}</p>}
        <div className="ed-actions">
          <button onClick={cancel}>{t('取消')}</button>
          <span className="grow" />
          {conflict && (
            <>
              <button onClick={() => replaceRow?.({ ...row, status: 'duplicate', message: '已保留现有版' })}>
                {t('保留现有版')}
              </button>
              <button className="primary" onClick={() => commit(true)}>
                {t('同时保留')}
              </button>
            </>
          )}
          <button className={conflict ? 'danger' : 'primary'} disabled={invalid} onClick={() => commit()}>
            {moving ? t('保存更改') : conflict ? t('备份并替换') : t('确认导入')}
          </button>
        </div>
      </fieldset>
    </Modal>
  )
}

function Imports({ data, paths, close, refresh }: PanelProps & { paths: string[] }) {
  const { api } = useLibrary()
  const t = translator(data.settings.locale)
  const [rows, show] = useState<ImportRow[]>([])
  const [total, count] = useState(0)
  const [busy, wait] = useState(true)
  const [selected, review] = useState<number>()
  const [error, warn] = useState('')
  const stop = useRef(false)
  const mounted = useRef(false)
  useEffect(() => {
    // Begin only once for this panel even when React probes mount effects.
    if (mounted.current) return
    mounted.current = true
    async function run() {
      let changed = false
      try {
        const files = await api<string[]>('expand', { paths })
        count(files.length)
        for (const path of files) {
          if (stop.current) break
          let row: ImportRow
          try {
            row = { ...(await api<ImportRow>('import', { path })), path }
          } catch (e) {
            row = { status: 'error', message: message(e), path }
          }
          if (row.status === 'imported') changed = true
          show((old) => [...old, row])
        }
        if (changed) await refresh()
      } catch (e) {
        warn(message(e))
      } finally {
        wait(false)
      }
    }
    void run()
  }, [paths, refresh])
  if (selected !== undefined)
    return (
      <Resolve
        data={data}
        refresh={refresh}
        row={rows[selected]}
        close={() => review(undefined)}
        replaceRow={(r) => {
          show((old) => old.map((item, i) => (i === selected ? r : item)))
          review(undefined)
        }}
      />
    )
  return (
    <Modal
      title={t('本地导入')}
      close={() => {
        if (!busy) close()
      }}
    >
      <div className="ed-import">
        {busy ? (
          <p role="status">
            {t('正在识别书目')}　{rows.length} / {total}
          </p>
        ) : (
          <p>
            {t('已导入')} {rows.filter((r) => r.status === 'imported').length}　{t('重复')}{' '}
            {rows.filter((r) => r.status === 'duplicate').length}　{t('待确认')} {rows.filter(pending).length}
            　{t('失败')} {rows.filter((r) => r.status === 'error').length}
            {stop.current ? t('　已停止') : ''}
          </p>
        )}
        <div className="ed-rows">
          {!busy && !rows.length && !error && <p>{t('未找到 EPUB 或 PDF')}</p>}
          {rows.map((row, i) => {
            const Icon = pending(row)
              ? FileQuestion
              : row.status === 'duplicate'
                ? Copy
                : row.status === 'error'
                  ? CircleAlert
                  : CheckCircle2
            return (
              <div className="ed-row" key={i}>
                <Icon size={16} />
                <div className="grow">
                  <strong title={row.path}>{unpackName(row.path)}</strong>
                  <small>
                    {[t(row.message), row.title, row.language && t(row.language)].filter(Boolean).join(' · ')}
                  </small>
                </div>
                {pending(row) ? (
                  <button disabled={busy} onClick={() => review(i)}>
                    {t('核对')}
                  </button>
                ) : (
                  !!row.workID &&
                  row.status !== 'error' && (
                    <button
                      disabled={busy}
                      onClick={async () => {
                        try {
                          await refresh(row.workID)
                          close()
                        } catch (e) {
                          warn(message(e))
                        }
                      }}
                    >
                      {t('查看详情')}
                    </button>
                  )
                )}
              </div>
            )
          })}
        </div>
        {error && <p role="alert">{t(error)}</p>}
        <div className="ed-actions">
          <small className="grow">{t('未确认的文件不会入库，原件保持不变。')}</small>
          {busy ? (
            <button
              onClick={() => {
                stop.current = true
              }}
            >
              {t('处理完本项后停止')}
            </button>
          ) : (
            <button className="primary" onClick={close}>
              {t('完成')}
            </button>
          )}
        </div>
      </div>
    </Modal>
  )
}

type Lookup = { candidates: Hit[]; unavailable: string[]; identifierConflict?: boolean }
type BookData = Detail & { savedHits?: Record<string, Hit[]> }
const artworkKey = (file: string) => 'Books/.library/art/' + file

function lookup(api: import('./api').Command, values: Fields, sources: string[], md5Lookup?: string) {
  const allowed = ['title', 'author', 'isbn', 'otherISBN', 'series', 'no', 'language', 'cat', 'sub']
  return api<Lookup>('lookup', {
    ...Object.fromEntries(allowed.map((k) => [k, values[k] || ''])),
    sources,
    md5: values.md5?.trim() || '',
    ...(sources.includes('MD5') ? { md5Lookup } : {}),
  })
}

function Comparison({
  t,
  hit,
  values,
  locked,
  use,
  notify,
  art,
  preview,
}: {
  t: ReturnType<typeof translator>
  hit: Hit
  values: Fields
  locked: string[]
  use: (f: Fields) => void
  notify: (msg: string) => void
  art?: string
  preview: (s: string) => void
}) {
  const { api } = useLibrary()
  const [loading, wait] = useState(false)
  const [failure, fail] = useState('')
  const differences: Fields = {}
  for (const [key] of columns) {
    if (
      hit.reason !== 'cover' &&
      hit.fields[key] &&
      hit.fields[key] !== values[key] &&
      !locked.includes(key) &&
      !workLevel.includes(key)
    )
      differences[key] = hit.fields[key]
  }
  async function getArt() {
    wait(true)
    fail('')
    try {
      const name = await api<string>('art', { url: hit.fields.cover })
      notify(name)
    } catch (e) {
      fail(message(e))
    } finally {
      wait(false)
    }
  }
  return (
    <div className="ed-candidate">
      <div className="between">
        <b>{t(hit.source)}</b>
        <small>
          {hit.reason === 'md5'
            ? t('MD5 候选')
            : hit.reason === 'cover'
              ? t('仅封面')
              : hit.strong
                ? t('版次匹配')
                : t('同作品')}
        </small>
      </div>
      <div className="ed-cover">
        {art ? (
          <button title={t('放大封面')} onClick={() => preview(artworkKey(art))}>
            <Cover src={artworkKey(art)} width={90} title={hit.fields.title} />
          </button>
        ) : hit.fields.cover ? (
          <button disabled={loading} onClick={getArt}>
            {loading ? t('获取中…') : t('联网预览封面')}
          </button>
        ) : (
          <small>{t('无封面')}</small>
        )}
      </div>
      <div className="ed-tools">
        {failure ? (
          <small role="alert" title={t(failure)}>
            {t(failure)}
          </small>
        ) : (
          <button onClick={() => art && use({ cover: art })} disabled={!art}>
            {t('采用封面')}
          </button>
        )}
        <button disabled={!Object.keys(differences).length} onClick={() => use(differences)}>
          {t('采用差异字段')}
        </button>
      </div>
      {columns.map(([key, label]) => (
        <div className={'ed-difference ' + (differences[key] ? 'diff ' : '') + key} key={key}>
          <span title={hit.fields[key]}>{hit.fields[key] || '—'}</span>
          {differences[key] && (
            <button
              title={t('采用此字段 · ') + t(label)}
              aria-label={t('采用') + t(label)}
              onClick={() => use({ [key]: differences[key] })}
            >
              <ArrowLeftCircle size={16} />
            </button>
          )}
        </div>
      ))}
    </div>
  )
}

type FormTask = Exclude<EditorTask, { kind: 'import' | 'move' }>
const editTitles = { manual: '手动导入', edit: '编辑信息与刮削', batch: '批量刮削' }
const initialValues: Fields = { title: '', series: fallbackSeries, cat: '小说' }
const isCode = (data: Snapshot, code?: string) =>
  code && Object.hasOwn(data.languages, code) ? code : undefined

function BookForm({ task, data, refresh, close, notify }: PanelProps & { task: FormTask }) {
  const { api } = useLibrary()
  const t = translator(data.settings.locale)
  const manual = task.kind === 'manual',
    batch = task.kind === 'batch'
  const [scope] = useState(() => new Set((task.kind === 'batch' ? task.works : data.works).map((w) => w.id)))
  const [chosen, choose] = useState(() => new Set(scope))
  const [selected, select] = useState(task.kind === 'batch' ? task.works[0]?.id : task.work?.id)
  const [creating, create] = useState(manual && !selected)
  const [code, setCode] = useState(
    () =>
      isCode(data, task.kind === 'batch' ? task.works[0]?.lang : task.code || task.work?.lang) ||
      isCode(data, 'eng') ||
      Object.keys(data.languages)[0],
  )
  const [query, search] = useState('')
  const md5Lookup = data.settings.md5Lookup || ''
  const providers = md5Lookup ? [...data.lookupSources, 'MD5'] : data.lookupSources
  const [enabled, enable] = useState(data.lookupSources)
  const [lookupByKey, setResult] = useState<Record<string, Lookup>>({})
  const [images, image] = useState<Record<string, string>>({})
  const [saved, setSaved] = useState<Hit[]>([])
  const [base, initialize] = useState<Fields>(initialValues)
  const [draft, setDraft] = useState<Fields>(initialValues)
  const [file, attach] = useState('')
  const [error, warn] = useState('')
  const [busy, wait] = useState(false)
  const [loading, load] = useState(!creating)
  const [failLoad, bad] = useState(false)
  const [progress, report] = useState('')
  const [preview, zoom] = useState('')
  const [reload, reloadData] = useState(0)
  const stop = useRef(false)
  const work = creating ? undefined : data.works.find((w) => w.id === selected)
  const key = (work?.id ?? 'new') + ':' + code
  const localized = !!work && code !== work.lang
  const locked = work ? (localized ? work.languageLocks[code] || [] : work.lockedFields) : []
  const currentResult = lookupByKey[key]
  const hits = candidatesFor(saved, currentResult?.candidates || [], enabled, providers)
  const matches = useMemo(
    () =>
      findWorks(
        data.works.filter((w) => scope.has(w.id)),
        query,
      ),
    [scope, data.works, query],
  )
  const available = !failLoad && (creating || matches.some((w) => w.id === selected))
  const ready = available && !busy && !loading && !!draft.title?.trim()
  const canSearch =
    available &&
    !busy &&
    !loading &&
    (ready || !!draft.isbn?.trim() || !!draft.md5?.trim()) &&
    (enabled.some((s) => s !== 'MD5') || !!draft.md5?.trim())
  const dirty = editKeys.some((k) => (draft[k] || '') !== (base[k] || ''))
  const cover = draft.cover
    ? artworkKey(draft.cover)
    : (work?.lang === code && work.publisherPreferred ? work.cover : undefined) ||
      work?.local.find((e) => e.code === code)?.cover ||
      work?.variants[code]?.cover ||
      work?.cover
  const patch = (changes: Fields) => setDraft((old) => ({ ...old, ...changes }))

  useEffect(() => {
    let stale = false
    load(true)
    bad(false)
    setSaved([])
    if (!work) {
      initialize(initialValues)
      setDraft(initialValues)
      load(false)
      return
    }
    api<BookData>('detail', { id: work.id })
      .then((detail) => {
        if (stale) return
        const current = fields(work, detail, code)
        if (work.lang !== code) {
          // A fallback display name is not a translated title.
          current.title =
            work.languageEdits[code]?.title ||
            work.variants[code]?.fields?.title ||
            work.local.find((e) => e.code === code)?.title ||
            work.variants[code]?.title ||
            ''
          current.otherISBN = ''
        }
        setSaved(detail.savedHits?.[code] || [])
        initialize(current)
        setDraft(current)
      })
      .catch((e) => {
        if (!stale) {
          bad(true)
          warn(message(e))
        }
      })
      .finally(() => {
        if (!stale) load(false)
      })
    return () => {
      stale = true
    }
    // Unrelated downloads can refresh the entire snapshot; preserve in-progress edits.
  }, [work?.id, creating, creating ? '' : code, reload])

  async function discard() {
    if (busy) return false
    if (!dirty) return true
    wait(true)
    try {
      return await confirm(t('本次修改尚未保存，要丢弃这些更改吗？'), {
        title: t('未保存的更改'),
        kind: 'warning',
      })
    } catch (e) {
      warn(message(e))
      return false
    } finally {
      wait(false)
    }
  }
  async function cancel() {
    if (preview) {
      zoom('')
      return
    }
    if (await discard()) close()
  }
  async function pickWork(w?: Work) {
    if ((w && work?.id === w.id) || (!w && creating) || !(await discard())) return
    warn('')
    report('')
    if (creating || !w) search('')
    create(!w)
    select(w?.id)
    if (w) setCode(w.lang)
  }
  async function pickLanguage(next: string) {
    if (next === code || busy) return
    if (creating || (await discard())) {
      setCode(next)
      warn('')
      report('')
    }
  }
  async function pickFile(coverFile: boolean) {
    wait(true)
    warn('')
    try {
      const path = await open({
        multiple: false,
        filters: [
          coverFile
            ? { name: t('封面'), extensions: ['jpg', 'jpeg', 'png', 'webp'] }
            : { name: t('电子书'), extensions: ['epub', 'pdf'] },
        ],
      })
      if (!path) return
      if (coverFile) patch({ cover: await api<string>('art', { path }) })
      else {
        attach(path)
        if (creating && !draft.title) patch({ title: unpackName(path).replace(/\.(epub|pdf)$/i, '') })
      }
    } catch (e) {
      warn(message(e))
    } finally {
      wait(false)
    }
  }
  async function save(reset = false) {
    if (!available || busy) return
    wait(true)
    warn('')
    report('')
    let done = false
    try {
      let id = work?.id
      if (reset) {
        if (
          !work ||
          !(await confirm(t('将移除本语言的书目修改和自选封面，丢弃未保存的更改。已导入的文件保持不变。'), {
            title: t('恢复当前语言的原始信息？'),
            kind: 'warning',
          }))
        )
          return
        await api('metadata', { metadata: 'reset', workID: id, editionCode: code })
      } else {
        const changes = changesFor(draft, base, localized)
        if (manual) {
          const target = creating
            ? {
                newTitle: draft.title.trim(),
                author: draft.author?.trim() || '',
                series: draft.series.trim(),
                year: draft.year ? Number(draft.year) : undefined,
              }
            : { workID: id }
          if (creating) for (const k of ['title', 'author', 'series', 'year', 'cat']) delete changes[k]
          const row = await api<ImportRow>('import', {
            manual: true,
            path: file,
            ...target,
            language: data.languages[code],
            category: draft.cat,
            editionCode: code,
            fields: changes,
          })
          if (row.status !== 'imported') throw new Error(row.message)
          id = row.workID
        } else if (Object.keys(changes).length) {
          await api('metadata', { metadata: 'edit', workID: id, editionCode: code, fields: changes })
        }
      }
      done = true
      await refresh(batch || reset ? undefined : id)
      if (batch || reset) {
        reloadData((n) => n + 1)
        report(reset ? t('已恢复') : t('已保存'))
      } else {
        close()
        notify(manual ? t('已导入') : t('已保存更改'))
      }
    } catch (e) {
      if (manual && !done) await refresh().catch((reason) => notify(t('刷新失败：') + t(message(reason))))
      warn((done ? t('已写入，刷新失败，请重新载入媒体库。') : '') + t(message(e)))
    } finally {
      wait(false)
    }
  }

  async function scrape(multiple: boolean) {
    const targets = multiple ? data.works.filter((w) => chosen.has(w.id)) : [work]
    if (!targets.length || busy) return
    if (!multiple && draft.md5?.trim() && !/^[a-f0-9]{32}$/i.test(draft.md5.trim())) {
      warn(t('MD5 应为 32 位十六进制字符'))
      return
    }
    wait(true)
    stop.current = false
    warn('')
    report('')
    let added = 0,
      failed = 0,
      skipped = 0
    try {
      if (
        enabled.length > 0 &&
        !(await confirm(
          (multiple
            ? t('将查询 {n} 部作品，唯一高置信结果会补全缺失信息和封面。').replace(
                '{n}',
                String(targets.length),
              )
            : t('将查询当前作品，不会直接修改书目。')) +
            '\n' +
            t('所选服务可看到查询用的标题、作者或 ISBN 及你的公网 IP。') +
            (enabled.includes('MD5') ? '\n' + t('所选版本的 MD5 将发送至 ') + new URL(md5Lookup).origin : ''),
          { title: t('确认联网刮削') },
        ))
      )
        return
      for (const [i, item] of targets.entries()) {
        if (stop.current) break
        report(t('正在查询 ') + (i + 1) + ' / ' + targets.length)
        try {
          const values =
            multiple && item
              ? fields(item, await api<Detail>('detail', { id: item.id }), item.lang)
              : { ...draft, language: code }
          if (stop.current) break
          const answer = await lookup(api, values, enabled, md5Lookup)
          if (stop.current) break
          const resultKey = multiple && item ? item.id + ':' + item.lang : key
          setResult((prev) => ({ ...prev, [resultKey]: answer }))
          if (!multiple && answer.identifierConflict) warn(t('MD5 对应的 ISBN 与其他信息冲突，请核对版次。'))
          if (enabled.length && answer.unavailable.length === enabled.length && !answer.candidates.length)
            failed++
          else if (multiple && item) {
            const match = missingFields(answer.candidates, item, values)
            if (!match) {
              skipped++
              continue
            }
            if (match.cover) {
              try {
                match.patch.cover = await api<string>('art', { url: match.cover })
              } catch (e) {
                warn(t('封面获取失败。') + t(message(e)))
              }
            }
            if (!stop.current && Object.keys(match.patch).length) {
              await api('metadata', {
                metadata: 'fill',
                workID: item.id,
                editionCode: item.lang,
                fields: { ...match.patch, source: match.source },
              })
              added++
            }
          }
        } catch (e) {
          failed++
          warn(message(e))
        } finally {
          if (i + 1 < targets.length && !stop.current)
            await new Promise((resolve) => setTimeout(resolve, 3000))
        }
      }
      report(
        multiple
          ? (stop.current ? t('已停止') : t('完成')) +
              t(' · 补全 ') +
              added +
              t(' · 待核对 ') +
              skipped +
              t(' · 失败 ') +
              failed
          : '',
      )
      if (added) {
        await refresh()
        reloadData((n) => n + 1)
      }
    } catch (e) {
      warn(message(e))
    } finally {
      wait(false)
    }
  }

  return (
    <Modal title={t(editTitles[task.kind])} close={cancel} wide>
      <div className="ed-form" style={{ maxHeight: 'calc(92dvh - 92px)' }}>
        <fieldset className="ed-fields ed-toolbar" style={{ flexShrink: 0 }} disabled={busy || loading}>
          <div className="line grow">
            {providers.map((name) => (
              <label key={name}>
                <input
                  type="checkbox"
                  checked={enabled.includes(name)}
                  onChange={(e) =>
                    enable(e.target.checked ? [...enabled, name] : enabled.filter((s) => s !== name))
                  }
                />
                {name}
              </label>
            ))}
            {!data.lookupSources.length && <small>{t('没有可用的刮削源')}</small>}
          </div>
          <button disabled={!canSearch} onClick={() => scrape(false)}>
            <Search size={14} />
            {t(enabled.length ? '重新刮削' : '匹配当前库')}
          </button>
          {batch && (
            <button
              disabled={!enabled.length || !chosen.size || dirty}
              title={dirty ? t('请先保存当前更改') : t('按主语言依次处理')}
              onClick={() => scrape(true)}
            >
              {t('刮削所选并补缺')}
            </button>
          )}
        </fieldset>
        <small>
          {batch
            ? t('仅自动补齐主语言中的空白字段，不覆盖手动值。')
            : t('联网查询前会请求确认，原书不会上传。')}{' '}
          {t('色块标明差异，点箭头逐项采用。')}
        </small>
        <fieldset className="ed-fields ed-main" disabled={busy || loading}>
          {(batch || manual) && (
            <div className="ed-side">
              {manual && (
                <ModePicker
                  t={t}
                  creating={creating}
                  onChange={async (c) => {
                    if (c) return pickWork()
                    const first = data.works[0]
                    if (first) await pickWork(first)
                    else warn(t('媒体库为空，请先新建书目。'))
                  }}
                />
              )}
              {!creating && (
                <>
                  <input
                    type="search"
                    placeholder={t('搜索书名或作者')}
                    aria-label={t('搜索书名或作者')}
                    value={query}
                    onChange={(e) => search(e.target.value)}
                  />
                  {batch && (
                    <div className="line">
                      <button onClick={() => choose(new Set(matches.map((w) => w.id)))}>{t('全选')}</button>
                      <button onClick={() => choose(new Set())}>{t('取消全选')}</button>
                      <small>
                        {chosen.size}/{scope.size}
                      </small>
                    </div>
                  )}
                  <div className="ed-picks">
                    {matches.map((w) => (
                      <div key={w.id}>
                        {batch && (
                          <input
                            type="checkbox"
                            aria-label={t('刮削 ') + w.displayTitle}
                            checked={chosen.has(w.id)}
                            onChange={() =>
                              choose((old) => {
                                const next = new Set(old)
                                if (next.has(w.id)) next.delete(w.id)
                                else next.add(w.id)
                                return next
                              })
                            }
                          />
                        )}
                        <button aria-pressed={selected === w.id} onClick={() => pickWork(w)}>
                          <b>{w.displayTitle}</b>
                          <small>{w.author || w.series}</small>
                        </button>
                      </div>
                    ))}
                    {!matches.length && <small>{t('没有匹配的作品')}</small>}
                  </div>
                </>
              )}
              {manual && (
                <>
                  <small>
                    {creating
                      ? t('不选文件可先创建书目，随时添加版本。')
                      : t('已有语言的其他版本会同时保留。')}
                  </small>
                  <button onClick={() => pickFile(false)}>{t('选择 EPUB 或 PDF…')}</button>
                  {file && (
                    <div className="line">
                      <span className="ed-name" title={file}>
                        {unpackName(file)}
                      </span>
                      <button aria-label={t('移除选择')} onClick={() => attach('')}>
                        <X size={14} />
                      </button>
                    </div>
                  )}
                </>
              )}
            </div>
          )}
          {!available ? (
            <div className="ed-empty">{failLoad ? t('书目读取失败') : t('请选择作品')}</div>
          ) : (
            <div key={key} className="ed-compare">
              <div className="ed-current">
                <div className="between">
                  <b>{t('当前书目')}</b>
                  <select
                    aria-label={t('版本语言')}
                    value={code}
                    onChange={(e) => pickLanguage(e.target.value)}
                  >
                    {Object.entries(data.languages).map(([c, name]) => (
                      <option value={c} key={c}>
                        {work && c !== work.lang && !work.codes.includes(c) ? t('添加译名 · ') : ''}
                        {t(name)}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="ed-cover">
                  {cover ? (
                    <button title={t('放大当前封面')} onClick={() => zoom(cover)}>
                      <Cover src={cover} width={90} title={draft.title} />
                    </button>
                  ) : (
                    <BookOpen size={32} />
                  )}
                </div>
                <div className="ed-tools">
                  <div className="line">
                    <button onClick={() => pickFile(true)}>{t('选择封面…')}</button>
                    {draft.cover !== base.cover && (
                      <button onClick={() => patch({ cover: base.cover })}>{t('撤销选择')}</button>
                    )}
                    {locked.includes('cover') && <LockKeyhole size={13} />}
                  </div>
                  {!manual && <button onClick={() => save(true)}>{t('恢复本语言信息…')}</button>}
                </div>
                <label className="ed-entry">
                  <span title={t('仅用于查询，不修改文件指纹')}>MD5</span>
                  <input
                    aria-label="MD5"
                    placeholder={t('仅用于查询，不修改文件指纹')}
                    value={draft.md5 || ''}
                    spellCheck={false}
                    autoComplete="off"
                    onChange={(e) => {
                      patch({ md5: e.target.value })
                      setResult((old) => {
                        const next = { ...old }
                        delete next[key]
                        return next
                      })
                    }}
                  />
                </label>
                {columns.map(([k, label]) => {
                  const val = draft[k] || ''
                  const name = k === 'title' && localized ? t('译名') : t(label)
                  return (
                    <label key={k} className={'ed-entry ' + k}>
                      <span>
                        {name}
                        {locked.includes(k) && <LockKeyhole size={11} />}
                      </span>
                      {k === 'summary' ? (
                        <textarea
                          aria-label={name}
                          value={val}
                          onChange={(e) => patch({ [k]: e.target.value })}
                          maxLength={16000}
                        />
                      ) : (
                        <input
                          type="text"
                          aria-label={name}
                          value={val}
                          maxLength={k === 'title' ? 250 : 600}
                          disabled={localized && workLevel.includes(k)}
                          onChange={(e) => patch({ [k]: e.target.value })}
                          placeholder={k === 'title' && localized ? work?.title : undefined}
                        />
                      )}
                    </label>
                  )
                })}
                <label className="ed-entry">
                  <span>{t('系列')}</span>
                  <input
                    list="om-series"
                    value={draft.series || ''}
                    disabled={localized}
                    onChange={(e) => patch({ series: e.target.value })}
                  />
                </label>
                <SeriesOptions data={data} />
                <label className="ed-entry">
                  <span>{t('类别')}</span>
                  <Category
                    data={data}
                    value={draft.cat}
                    change={(s) => patch({ cat: s })}
                    disabled={localized}
                  />
                </label>
              </div>
              {hits.map((hit, i) => {
                const url = hit.fields.cover
                return (
                  <Comparison
                    t={t}
                    key={key + ':' + i + ':' + url}
                    hit={hit}
                    values={draft}
                    locked={locked}
                    use={patch}
                    art={images[url]}
                    notify={(name) => image((old) => ({ ...old, [url]: name }))}
                    preview={zoom}
                  />
                )
              })}
              {!hits.length && (
                <div className="ed-empty">
                  <Search size={26} />
                  {currentResult ? t('无可靠匹配') : t('选择来源并重新刮削')}
                </div>
              )}
            </div>
          )}
        </fieldset>
        <div className="ed-actions">
          <div className="grow" role="status">
            {error && <div role="alert">{t(error)}</div>}
            {loading
              ? t('正在读取书目…')
              : progress ||
                (!busy && currentResult?.unavailable.length
                  ? t('暂不可用 · ') + currentResult.unavailable.join('、')
                  : t('匹配来源 · ') + hits.length)}
          </div>
          {busy && batch && (
            <button
              onClick={() => {
                stop.current = true
                report(t('正在停止…'))
              }}
            >
              {t('停止')}
            </button>
          )}
          <button disabled={busy} onClick={cancel}>
            {t('关闭')}
          </button>
          <button
            className="primary"
            disabled={
              !ready || !draft.series?.trim() || (manual && !creating && !file) || (!manual && !dirty)
            }
            onClick={() => save()}
          >
            {manual ? t('确认导入') : t('保存更改')}
          </button>
        </div>
        {preview && (
          <button className="ed-preview" aria-label={t('关闭封面预览')} onClick={() => zoom('')}>
            <Cover src={preview} width={280} title={draft.title} />
          </button>
        )}
      </div>
    </Modal>
  )
}

export function Editor({ task, ...props }: PanelProps & { task: EditorTask }) {
  if (task.kind === 'import') return <Imports {...props} paths={task.paths} />
  if (task.kind === 'move') {
    const e = task.edition
    const current = props.data.works.find((w) => w.id === e.id)
    return (
      <Resolve
        {...props}
        row={{
          status: 'move',
          message: '',
          workID: e.id,
          path: e.file,
          sha: e.sha256,
          title: e.title,
          author: current?.author,
          series: current?.series,
          language: e.language,
        }}
      />
    )
  }
  return <BookForm {...props} task={task} />
}
