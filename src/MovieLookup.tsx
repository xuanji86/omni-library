import { usePlace } from './api'
import { useState, useRef, useEffect } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { ScanSearch } from 'lucide-react'
import { Modal } from './ui'
import type { Asset, Item } from './Hub'

import {
  automatic,
  Candidates,
  CoverPicker,
  coverArgs,
  labels,
  querySources,
  type Movie,
  type Scan,
  type Match,
  type CoverMode,
} from './MovieCandidates'
type Props = {
  episode: boolean
  file: Asset
  work: Item
  t: (key: string) => string
  reload: () => Promise<unknown>
}

export default function MovieLookup(props: Props) {
  const [show, open] = useState(false)
  return (
    <>
      <button onClick={() => open(true)}>
        <ScanSearch />
        {props.t('刮削影片…')}
      </button>
      {show && <Lookup {...props} close={() => open(false)} />}
    </>
  )
}
function Lookup({ episode, file, work, t, reload, close }: Props & { close: () => void }) {
  const location = usePlace()
  const [movie, edit] = useState<Movie>({
    code: '',
    title: work.title,
    director: work.creator,
    year: String(work.year || ''),
    series: work.collection,
    actors: '',
    studio: '',
    genres: '',
    summary: '',
    ...work.details,
  })
  const [cover, art] = useState<Match>(),
    [mode, setMode] = useState<CoverMode>('poster'),
    [matches, setMatches] = useState<Match[]>([]),
    [chosen, selectInfo] = useState(''),
    [useCover, check] = useState(!work.cover)
  const [busy, wait] = useState(false),
    [error, fail] = useState(''),
    [source, label] = useState('')
  const [sites, setSites] = useState<string[]>([])
  const [provider, choose] = useState('')
  const [attempts, report] = useState<string[]>([])
  const [current, checking] = useState('')
  const generation = useRef(0)
  const initial = useRef(movie)
  const local = useRef<Scan | undefined>(undefined)
  const [route, routeTo] = useState<'jav' | 'movie' | 'episode'>(episode ? 'episode' : 'movie')
  const [term, search] = useState('')
  const [ordinarySite, site] = useState('')
  const jav = route === 'jav'
  const general = route === 'episode' ? ['TVmaze', 'Cinemeta'] : ['Cinemeta']
  if (/[ぁ-ヿ]/.test(term)) general.unshift('Wikipedia · 日本語')
  else if (/\p{Script=Han}/u.test(term)) general.unshift('Wikipedia · 中文')
  if (/^tt\d{7,10}$/i.test(term)) general.unshift('Cinemeta')
  const catalog = [
    ...new Set([...general, 'Wikipedia · English', 'Wikipedia · 中文', 'Wikipedia · 日本語', 'Bangumi']),
  ]
  const multi = [...new Set([ordinarySite || catalog[0], ...general, 'Wikipedia · English', 'Bangumi'])]
  const code = jav ? movie.code.trim().toUpperCase() : ''
  const order = provider ? [provider] : automatic(code)
  const request = <T,>(action: string, args: object = {}) =>
    invoke<T>('jav_metadata', { location, req: { action, asset: file.id, ...args } })
  function chooseInfo(result: Match) {
    const patch = Object.fromEntries(Object.entries(result.movie).filter(([, value]) => value))
    edit({ ...initial.current, ...patch, code: result.movie.code || '' })
    selectInfo(result.source)
    label(result.source === 'filename' ? t('本机文件名') : result.source)
  }
  function chooseArt(result: Match) {
    art(result)
    setMode('poster')
    check(true)
  }
  function show(result: Match) {
    chooseInfo(result)
    art(result.cover ? result : undefined)
    check(!work.cover)
    setMode('poster')
  }
  function clearResults() {
    fail('')
    report([])
    label('')
    art(undefined)
    setMatches([])
    selectInfo('')
    check(false)
  }
  function changeRoute(next: typeof route) {
    clearResults()
    routeTo(next)
    site('')
    if (local.current) show(local.current)
    edit((prev) => ({ ...prev, code: next === 'jav' ? local.current?.detected || '' : '' }))
  }
  function input(value: string) {
    const next = value.toUpperCase()
    clearResults()
    if (local.current?.movie.code && next.trim() === local.current.movie.code) {
      show(local.current)
    } else {
      edit((prev) => ({ ...(source ? initial.current : prev), code: next }))
    }
  }
  useEffect(() => {
    const ticket = ++generation.current
    wait(true)
    async function prepare() {
      const sources = await request<string[]>('sources')
      if (generation.current !== ticket) return
      setSites(sources)
      const result = await request<Scan>('scan', { episode })
      if (generation.current !== ticket) return
      routeTo(result.detected ? 'jav' : episode ? 'episode' : 'movie')
      search(result.queryTitle)
      local.current = result
      show(result)
    }
    void prepare()
      .catch((e) => {
        if (generation.current === ticket) fail(String(e))
      })
      .finally(() => {
        if (generation.current === ticket) wait(false)
      })
    return () => {
      generation.current++
    }
  }, [])
  async function query(all = false) {
    if (busy || (jav ? !code : !term.trim())) return
    const ticket = ++generation.current
    wait(true)
    fail('')
    report([])
    const valid = () => generation.current === ticket
    try {
      const found: Match[] = []
      if (!jav) {
        const targets = all ? multi : [ordinarySite || catalog[0]]
        for (const name of targets) {
          if (!valid()) return
          checking(name)
          try {
            const results = await request<Match[]>('title_lookup', {
              query: term.trim(),
              episode: route === 'episode',
              source: name,
            })
            if (!valid()) return
            found.push(...results)
            report((lines) => [...lines, name + ' · ' + results.length + ' ' + t('项')])
          } catch (e) {
            if (valid()) report((lines) => [...lines, name + ' · ' + String(e)])
          }
        }
      } else
        found.push(
          ...(await querySources(
            location,
            file.id,
            code,
            all ? automatic(code) : order,
            valid,
            all,
            checking,
            (name, message) => report((rows) => [...rows, name + ' · ' + t(message)]),
          )),
        )
      if (!valid()) return
      if (!found.length) {
        fail(
          t(
            jav ? '未取得匹配资料，请核对番号或选择其他来源。' : '未取得匹配资料，请修改片名或选择其他来源。',
          ),
        )
        return
      }
      const same = local.current?.movie.code === found[0].movie.code ? local.current : undefined
      const rows = [...found]
      if (same && (same.cover || same.source === 'NFO')) rows.push(same)
      // Keep separately selected providers available when adding more results.
      setMatches((prev) => [...rows, ...prev.filter((old) => !rows.some((v) => v.source === old.source))])
      chooseInfo(found[0])
      const image = jav ? rows.find((m) => m.cover) : found[0].cover ? found[0] : undefined
      art(image)
      check(!work.cover)
      setMode('poster')
      if (image && image !== found[0])
        label(found[0].source + ' · ' + t('封面') + ' ' + (image === same ? t('本机封面') : image.source))
    } finally {
      if (valid()) {
        checking('')
        wait(false)
      }
    }
  }
  async function apply() {
    if (busy) return
    wait(true)
    fail('')
    try {
      await request('apply', {
        revision: local.current?.revision,
        ordinary: !jav,
        movie: { ...movie, code },
        ...(useCover ? coverArgs(cover, mode) : {}),
      })
      await reload()
      close()
    } catch (e) {
      fail(String(e))
    } finally {
      wait(false)
    }
  }
  return (
    <Modal title={t('刮削影片')} close={close} wide={matches.length > 0}>
      <div className="mh-form movie-lookup">
        <fieldset disabled={busy}>
          <div className="line movie-switch">
            {(['movie', 'episode', 'jav'] as const).map((k) => (
              <button
                key={k}
                type="button"
                aria-pressed={k === route}
                onClick={() => {
                  if (k !== route) changeRoute(k)
                }}
              >
                {t(k === 'movie' ? '普通电影' : k === 'episode' ? '剧集' : 'JAV 番号')}
              </button>
            ))}
          </div>
          <small>
            {t(
              local.current?.detected
                ? '已识别唯一番号，可手动切换类型。'
                : '没有明确番号。请核对片名，也可手动切换类型。',
            )}
          </small>
          {jav ? (
            <>
              <label>
                {t('番号')}
                <input
                  name="code"
                  value={movie.code}
                  placeholder="ABC-123"
                  onChange={(e) => input(e.target.value)}
                  autoComplete="off"
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                      e.preventDefault()
                      void query()
                    }
                  }}
                />
              </label>
              <div className="movie-query">
                <label>
                  {t('查询来源')}
                  <select
                    aria-label={t('查询来源')}
                    value={provider}
                    onChange={(e) => {
                      choose(e.target.value)
                      report([])
                      fail('')
                    }}
                  >
                    <option value="">{t('自动选择')}</option>
                    {sites.map((site) => (
                      <option key={site} value={site}>
                        {site}
                      </option>
                    ))}
                  </select>
                </label>
                <button
                  type="button"
                  className="primary"
                  disabled={!order.length || !code}
                  onClick={() => query()}
                >
                  <ScanSearch />
                  {current ? t('查询中…') : t('按番号查询')}
                </button>
                <button
                  type="button"
                  disabled={!code}
                  onClick={() => query(true)}
                  title={automatic(code).join(' → ')}
                >
                  {t('多源候选')}
                </button>
              </div>
              <small className="query-note">
                {t('点击查询才会发送番号，不发送文件名或路径。')}
                {order.length > 0 && (
                  <span>
                    {t('多源候选')} · {automatic(code).join(' → ')}
                  </span>
                )}
              </small>
            </>
          ) : (
            <>
              <label>
                {t('查询片名或 IMDb 编号')}
                <input
                  name="query"
                  maxLength={128}
                  autoComplete="off"
                  value={term}
                  onChange={(e) => {
                    search(e.target.value)
                    clearResults()
                    edit({ ...initial.current, code: '' })
                  }}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                      e.preventDefault()
                      void query()
                    }
                  }}
                />
              </label>
              <div className="movie-query">
                <label>
                  {t('查询来源')}
                  <select
                    aria-label={t('查询来源')}
                    value={ordinarySite}
                    onChange={(e) => site(e.target.value)}
                  >
                    <option value="">
                      {t('自动选择')} · {catalog[0]}
                    </option>
                    {catalog.map((s) => (
                      <option value={s} key={s}>
                        {s}
                      </option>
                    ))}
                  </select>
                </label>
                <button className="primary" disabled={!term.trim()} onClick={() => query()}>
                  <ScanSearch />
                  {t('按片名查询')}
                </button>
                <button disabled={!term.trim()} onClick={() => query(true)}>
                  {t('多源候选')}
                </button>
              </div>
              <small className="query-note">
                {t('点击才发送上方查询词。多源候选将依次查询')} {multi.join(' → ')}
                {t('。百科条目会通过 Wikidata 补充演职员。')}
              </small>
            </>
          )}
          {!!attempts.length && (
            <details className="query-result" open={!busy && !!error}>
              <summary>
                {t('查询记录')} · {attempts.length}
              </summary>
              {attempts.map((line) => (
                <small key={line}>{line}</small>
              ))}
            </details>
          )}
          <Candidates
            rows={matches}
            info={chosen}
            art={useCover ? cover?.source || '' : ''}
            chooseInfo={chooseInfo}
            chooseArt={chooseArt}
            t={t}
          />
          {source && (
            <small>
              {t('预览来源')} · {source}
            </small>
          )}
          {cover && (
            <>
              <label className="mh-check">
                <input type="checkbox" checked={useCover} onChange={(e) => check(e.target.checked)} />
                {t('使用此封面')} · {cover.source === 'filename' ? t('本机封面') : cover.source}
              </label>
              <CoverPicker
                photos={cover}
                mode={mode}
                select={(k) => {
                  setMode(k)
                  check(true)
                }}
                t={t}
              />
            </>
          )}
          {(Object.keys(labels) as (keyof Movie)[])
            .filter((k) => k !== 'code')
            .map((k) => {
              const values = new Map<string, string>()
              for (const row of matches) {
                const v = row.movie[k]
                if (v && !values.has(v)) values.set(v, row.source)
              }
              return (
                <div className="movie-field" key={k}>
                  <label>
                    {t(labels[k])}
                    {k === 'summary' ? (
                      <textarea
                        rows={4}
                        value={movie[k]}
                        onChange={(e) => edit({ ...movie, summary: e.target.value })}
                      />
                    ) : (
                      <input value={movie[k]} onChange={(e) => edit({ ...movie, [k]: e.target.value })} />
                    )}
                  </label>
                  {matches.length > 0 && values.size > 0 && (
                    <select
                      aria-label={t(labels[k]) + ' · ' + t('采用字段')}
                      value=""
                      onChange={(e) => {
                        const value = e.target.value
                        if (value) edit({ ...movie, [k]: value })
                      }}
                    >
                      <option value="" disabled>
                        {t('采用字段')}
                      </option>
                      {[...values].map(([value, site]) => (
                        <option key={value} value={value}>
                          {site} · {value.slice(0, 70)}
                        </option>
                      ))}
                    </select>
                  )}
                </div>
              )
            })}
        </fieldset>
        {error && <p role="alert">{error}</p>}
        <div className="line movie-save">
          <small className="grow" role="status">
            {current
              ? t('查询中…') + ' ' + current
              : busy
                ? t('正在处理…')
                : t(jav ? '请核对番号和预览信息' : '请核对片名和预览信息')}
          </small>
          {current && (
            <button
              onClick={() => {
                generation.current++
                checking('')
                wait(false)
              }}
            >
              {t('停止查询')}
            </button>
          )}
          <button onClick={close}>{t('取消')}</button>
          <button
            disabled={busy || !local.current || (jav ? !code : !movie.title.trim())}
            className="primary"
            onClick={apply}
          >
            {t('应用影片信息')}
          </button>
        </div>
      </div>
    </Modal>
  )
}
