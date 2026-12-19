import { usePlace } from './api'
import { useEffect, useRef, useState } from 'react'
import { Check, ScanSearch } from 'lucide-react'
import { Modal } from './ui'
import {
  automatic,
  querySources,
  request,
  coverArgs,
  Candidates,
  CoverPicker,
  labels,
  type Scan,
  type Match,
  type Movie,
  type T,
  type CoverMode,
} from './MovieCandidates'

export type MovieJob = { asset: string; title: string; importStem?: string; alternates?: string[] }
type Preview = { scan: Scan; rows: Match[]; asset: string }
type Choice = { info: number; art: number; mode: CoverMode; convert: boolean }
type Row = { status: string; preview?: Blob; choice?: Choice; done?: boolean; error?: boolean }
type Props = { jobs: MovieJob[]; auto: boolean; t: T; close: () => void; reload: () => Promise<unknown> }

function proposal(data: Preview, choice: Choice) {
  const { scan, rows } = data
  const preferred = rows[choice.info]
  const movie = { ...scan.before }
  for (const key of Object.keys(labels) as (keyof Movie)[]) {
    if (movie[key] && !(key === 'title' && scan.replaceTitle)) continue
    const value = preferred?.movie[key] || rows.find((entry) => entry.movie[key])?.movie[key]
    if (value) movie[key] = value
  }
  if (rows.length) movie.code = scan.detected
  const changes = (Object.keys(labels) as (keyof Movie)[]).filter((k) => movie[k] !== scan.before[k])
  const photos = choice.convert ? scan.existing : !scan.hasCover ? rows[choice.art] : undefined
  return { movie, changes, photos, changed: !!(changes.length || photos?.cover) }
}
async function save(location: string, job: MovieJob, data: Preview, choice: Choice) {
  const { movie, photos } = proposal(data, choice)
  if (!data.rows.length && choice.convert) {
    await request(location, data.asset, 'switch', { current: data.scan.currentKey, orientation: 'poster' })
    return
  }
  await request(location, data.asset, 'apply', {
    movie,
    fill: true,
    revision: data.scan.revision,
    importStem: job.importStem,
    ...(choice.convert ? { convert: true } : coverArgs(photos, choice.mode)),
  })
}

async function preview(
  location: string,
  job: MovieJob,
  valid: () => boolean,
  convert: boolean,
): Promise<Preview | undefined> {
  let conversion: Preview | undefined
  for (const asset of [job.asset, ...(job.alternates ?? [])]) {
    if (!valid()) return
    let scan: Scan
    try {
      scan = await request<Scan>(location, asset, 'scan', { importStem: job.importStem, convert })
    } catch (e) {
      if (asset === job.alternates?.at(-1) || !job.alternates?.length) throw e
      continue
    }
    const id = scan.detected
    if (!id) {
      if (scan.existing) conversion = { asset, scan, rows: [] }
      continue
    }
    const results = await querySources(location, asset, id, automatic(id), valid)
    if (!valid()) return
    const rows: Match[] = []
    if (scan.source === 'NFO' || scan.cover) {
      rows.push({
        movie: { ...scan.movie, code: id },
        source: scan.source === 'filename' ? '本机封面' : scan.source,
        cover: scan.cover,
        poster: scan.poster,
        native: scan.native,
      })
    }
    rows.push(...results)
    if (!rows.length && !scan.existing) throw Error('未取得匹配资料')
    // Keep the sidecar art once, in the candidate list.
    return { asset, scan: { ...scan, cover: null, poster: null, native: null }, rows }
  }
  return conversion
}

export default function MovieBatch({ jobs, auto, t, close, reload }: Props) {
  const location = usePlace()
  const [rows, setRows] = useState<Record<string, Row>>({})
  const [chosen, select] = useState(() => new Set(jobs.map((j) => j.asset)))
  const [focus, show] = useState(jobs[0]?.asset || '')
  const [detail, view] = useState<Preview>()
  const [filter, search] = useState('')
  const [phase, stage] = useState<'ready' | 'scan' | 'review' | 'save' | 'done'>('ready')
  const [progress, report] = useState(''),
    [error, fail] = useState('')
  const [convert, turn] = useState(false)
  const mounted = useRef(true),
    stop = useRef(false),
    running = useRef(false)
  const busy = phase === 'scan' || phase === 'save'
  const valid = () => mounted.current && !stop.current
  const job = jobs.find((j) => j.asset === focus)
  const row = rows[focus],
    choice = row?.choice
  const visible = jobs.filter((j) => j.title.toLowerCase().includes(filter.trim().toLowerCase()))
  const eligible = (j: MovieJob) => phase === 'ready' || (rows[j.asset]?.preview && !rows[j.asset].done)
  const ready = visible.filter((j) => chosen.has(j.asset) && eligible(j))
  const saved = Object.values(rows).filter((r) => r.done).length
  const errors = Object.values(rows).filter((r) => r.error).length
  const skipped = Object.values(rows).filter((r) => !r.preview && !r.error && !r.done).length
  function put(id: string, row: Row) {
    if (mounted.current) setRows((prev) => ({ ...prev, [id]: row }))
  }
  useEffect(() => {
    let live = true
    view(undefined)
    if (row?.preview)
      void row.preview.text().then((raw) => {
        if (live) view(JSON.parse(raw))
      })
    return () => {
      live = false
    }
  }, [row?.preview, focus])
  useEffect(() => {
    mounted.current = true
    if (auto) void processRows(true)
    return () => {
      mounted.current = false
      stop.current = true
    }
  }, [])
  function cancel() {
    if (running.current) {
      stop.current = true
      report(t('正在停止…'))
      return
    }
    close()
  }
  async function processRows(scan: boolean) {
    if (running.current || !ready.length) return
    running.current = true
    stop.current = false
    fail('')
    stage(scan ? 'scan' : 'save')
    let wrote = false,
      first = ''
    const picked = new Set<string>()
    try {
      for (const [index, j] of ready.entries()) {
        if (!valid()) break
        const id = j.asset
        report((scan ? t('正在刮削') : t('正在应用')) + ' · ' + (index + 1) + ' / ' + ready.length)
        if (auto) show(id)
        try {
          let data: Preview, options: Choice
          if (scan) {
            const result = await preview(location, j, valid, convert)
            if (!valid()) break
            if (!result) {
              put(id, { status: t('未识别唯一番号') })
              continue
            }
            data = result
            options = {
              info: 0,
              art: data.rows.findIndex((r) => !!r.cover),
              mode: 'poster',
              convert: !!data.scan.existing,
            }
            if (!proposal(data, options).changed) {
              put(id, { status: t('无需更新') })
              continue
            }
            if (!auto) {
              // Keep large JPEG strings outside React's active state. Decode
              // only the focused preview or the one currently being committed.
              put(id, {
                status: data.scan.detected || t('仅转换封面'),
                preview: new Blob([JSON.stringify(data)]),
                choice: options,
              })
              first ||= id
              picked.add(id)
              continue
            }
          } else {
            data = JSON.parse(await rows[id].preview!.text())
            options = rows[id].choice!
          }
          if (!valid()) break
          if (!proposal(data, options).changed) {
            put(id, { status: t('无需更新') })
            continue
          }
          await save(location, j, data, options)
          wrote = true
          put(id, { status: t('已保存'), done: true })
        } catch (e) {
          put(id, { ...(!scan ? rows[id] : {}), status: t(String(e)), error: true })
        }
      }
      if (!mounted.current) return
      if (scan && !auto) {
        select(picked)
        if (first) show(first)
      }
      if (wrote) await reload()
    } catch (e) {
      if (mounted.current) fail(String(e))
    } finally {
      running.current = false
      if (mounted.current) {
        stage(auto ? 'done' : 'review')
        report(stop.current ? t('已停止') : '')
      }
    }
  }
  async function more() {
    if (!detail || !choice || !row || running.current) return
    running.current = true
    stop.current = false
    fail('')
    stage('scan')
    const id = detail.scan.detected
    try {
      const sources = automatic(id).filter((site) => !detail.rows.some((item) => item.source === site))
      const extras = await querySources(location, detail.asset, id, sources, valid, true, report)
      if (!valid()) return
      if (!extras.length) {
        fail(t('没有更多候选'))
        return
      }
      const data = { ...detail, rows: [...detail.rows, ...extras] }
      put(focus, { ...row, preview: new Blob([JSON.stringify(data)]) })
    } finally {
      running.current = false
      if (mounted.current) {
        stage('review')
        report('')
      }
    }
  }
  function choose(patch: Partial<Choice>) {
    if (choice) put(focus, { ...row, choice: { ...choice, ...patch } })
  }
  const next = detail && choice ? proposal(detail, choice) : undefined
  const all = visible.filter(eligible)
  const checked = all.length > 0 && all.every((j) => chosen.has(j.asset))
  return (
    <Modal wide title={t(auto ? '导入后自动刮削' : '批量刮削影片')} close={cancel}>
      <div className="movie-batch">
        <p>{t('只按明确番号联网，不上传文件名、路径或影片。保留手改内容，补齐空白字段及文件名式标题。')}</p>
        <div className="line wrap">
          {!auto && phase === 'ready' && (
            <label className="mh-check">
              <input type="checkbox" checked={convert} onChange={(e) => turn(e.target.checked)} />
              {t('已有横版封面生成竖版，保留原图')}
            </label>
          )}
          <span className="grow" />
          <small role="status">
            {progress ||
              t('已保存') +
                ' ' +
                saved +
                ' · ' +
                t('跳过') +
                ' ' +
                skipped +
                ' · ' +
                t('失败') +
                ' ' +
                errors}
          </small>
        </div>
        <div className="batch-columns">
          <div className="batch-files">
            <input
              type="search"
              aria-label={t('搜索影片')}
              placeholder={t('搜索影片')}
              value={filter}
              onChange={(e) => search(e.target.value)}
            />
            {!auto && (
              <label className="mh-check">
                <input
                  type="checkbox"
                  disabled={busy || !all.length}
                  checked={checked}
                  onChange={() =>
                    select((prev) => {
                      const set = new Set(prev)
                      for (const j of all) {
                        if (checked) set.delete(j.asset)
                        else set.add(j.asset)
                      }
                      return set
                    })
                  }
                />
                {t('全选当前结果')} · {ready.length} / {jobs.length}
              </label>
            )}
            {visible.map((j) => (
              <div
                className="line batch-file"
                key={j.asset}
                aria-current={focus === j.asset ? 'true' : undefined}
              >
                {!auto && (
                  <input
                    type="checkbox"
                    aria-label={t('选择') + ' ' + j.title}
                    disabled={busy || !eligible(j)}
                    checked={chosen.has(j.asset) && !!eligible(j)}
                    onChange={() =>
                      select((prev) => {
                        const set = new Set(prev)
                        if (set.has(j.asset)) set.delete(j.asset)
                        else set.add(j.asset)
                        return set
                      })
                    }
                  />
                )}
                <button onClick={() => show(j.asset)}>
                  <strong>{j.title}</strong>
                  <small className={rows[j.asset]?.error ? 'danger' : ''}>
                    {rows[j.asset]?.status || t('待处理')}
                  </small>
                </button>
              </div>
            ))}
          </div>
          <div className="batch-review">
            <h3>{job?.title}</h3>
            {detail && choice && next ? (
              <fieldset disabled={busy}>
                <div className="between">
                  <strong>{detail.scan.detected}</strong>
                  <button disabled={!detail.scan.detected} onClick={more}>
                    <ScanSearch />
                    {t('多源候选')}
                  </button>
                </div>
                <Candidates
                  rows={detail.rows}
                  info={detail.rows[choice.info]?.source || ''}
                  art={detail.rows[choice.art]?.source || ''}
                  chooseInfo={(r) => choose({ info: detail.rows.indexOf(r) })}
                  chooseArt={
                    detail.scan.hasCover
                      ? undefined
                      : (r) => choose({ art: detail.rows.indexOf(r), mode: 'poster' })
                  }
                  t={t}
                />
                {next.changes.map((k) => (
                  <div className="batch-diff" key={k}>
                    <b>{t(labels[k])}</b>
                    <div>
                      {detail.scan.before[k] && <del>{detail.scan.before[k]}</del>}
                      <span>{next.movie[k]}</span>
                    </div>
                  </div>
                ))}
                {detail.scan.existing && (
                  <label className="mh-check">
                    <input
                      type="checkbox"
                      checked={choice.convert}
                      onChange={(e) => choose({ convert: e.target.checked })}
                    />
                    {t('从现有横版生成竖版')}
                  </label>
                )}
                {next.photos?.cover &&
                  (choice.convert ? (
                    <img
                      className="batch-poster"
                      alt={t('竖版海报')}
                      src={'data:image/jpeg;base64,' + next.photos.poster}
                    />
                  ) : (
                    <CoverPicker
                      photos={next.photos}
                      mode={choice.mode}
                      select={(mode) => choose({ mode })}
                      t={t}
                    />
                  ))}
                {detail.scan.hasCover && !choice.convert && <small>{t('保留已有封面')}</small>}
              </fieldset>
            ) : (
              <p>{row?.status || t(auto ? '仅处理本次新增的影片。' : '点击开始预览，核对结果后再应用。')}</p>
            )}
          </div>
        </div>
        {error && <p role="alert">{error}</p>}
        <div className="line">
          <small className="grow">{t('原始媒体文件不会修改。')}</small>
          <button onClick={cancel}>{t(busy ? '停止' : saved || auto ? '完成' : '取消')}</button>
          {!busy && !auto && (
            <button
              className="primary"
              disabled={!ready.length}
              onClick={() => processRows(phase === 'ready')}
            >
              {phase === 'ready' ? <ScanSearch /> : <Check />}
              {t(phase === 'ready' ? '开始预览' : '应用所选')} · {ready.length}
            </button>
          )}
        </div>
      </div>
    </Modal>
  )
}
