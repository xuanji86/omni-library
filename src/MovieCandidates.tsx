import { actorNames } from './FilmFilters'
import { usePlace } from './api'
import { invoke } from '@tauri-apps/api/core'
import { useEffect, useState } from 'react'
import { Check, Images } from 'lucide-react'

export const labels = {
  code: '番号',
  title: '片名',
  director: '导演',
  actors: '演员',
  studio: '制作商',
  series: '系列',
  genres: '类型',
  year: '年份',
  summary: '简介',
}
export type T = (s: string) => string
export type Movie = Record<keyof typeof labels, string>
export type Pictures = { cover: string | null; poster?: string | null; native?: string | null }
export type Match = Pictures & { movie: Movie; source: string }
export type CoverMode = 'wide' | 'poster' | 'native'
export type Scan = Match & {
  currentKey?: string
  queryTitle: string
  detected: string
  replaceTitle: boolean
  revision: string
  before: Movie
  hasCover: boolean
  existing?: Pictures
}
export const request = <R,>(location: string, asset: string, action: string, args: object = {}) =>
  invoke<R>('jav_metadata', { location, req: { action, asset, ...args } })

export function automatic(code: string) {
  if (/^FC2/i.test(code)) return ['FC2', 'LibreDMM', 'JavDB']
  if (/^\d{6}_\d{3}$/.test(code)) return ['1Pondo']
  if (/^\d{6}-\d{3}$/.test(code)) return ['Caribbeancom']
  if (/^\d+[A-Z]/.test(code)) return ['LibreDMM', 'MGStage', 'JavDB', 'JAVDatabase']
  return ['LibreDMM', 'R18.dev', 'JavDB', 'JAVDatabase', 'JAV321', 'AV-Channel']
}
export function coverArgs(p: Pictures | undefined, mode: CoverMode) {
  if (!p?.cover) return {}
  return {
    cover: p.cover,
    poster: mode === 'native' ? p.native || p.poster : p.poster,
    orientation: mode === 'wide' ? 'wide' : 'poster',
  }
}
export function picture(p: Pictures, mode: CoverMode) {
  return (mode === 'wide' ? p.cover : mode === 'native' ? p.native : p.poster) || p.cover
}
export function CoverPicker({
  photos,
  mode,
  select,
  t,
}: {
  photos: Pictures
  mode: CoverMode
  select: (v: CoverMode) => void
  t: T
}) {
  const variants: CoverMode[] = photos.native ? ['poster', 'native', 'wide'] : ['poster', 'wide']
  return (
    <div className="movie-picker">
      <img
        className={mode === 'wide' ? 'wide' : ''}
        alt={t('封面预览')}
        src={'data:image/jpeg;base64,' + picture(photos, mode)}
      />
      {photos.poster && (
        <div>
          <div className="line wrap">
            {variants.map((k) => (
              <button key={k} type="button" aria-pressed={mode === k} onClick={() => select(k)}>
                {t(k === 'wide' ? '横版封套' : k === 'native' ? '原生竖版' : '竖版海报')}
              </button>
            ))}
          </div>
          <small>{t('保存后可在影片详情切换横竖版。竖版海报取自完整封套右侧。')}</small>
        </div>
      )}
    </div>
  )
}
export async function querySources(
  location: string,
  asset: string,
  code: string,
  sites: string[],
  valid: () => boolean,
  all = false,
  progress?: (site: string) => void,
  report?: (site: string, status: string) => void,
) {
  const found: Match[] = []
  const started = performance.now()
  for (const site of sites) {
    if (!valid() || (!all && performance.now() - started >= 24000)) break
    progress?.(site)
    try {
      const row = await request<Match>(location, asset, 'direct', { source: site, code })
      if (!valid()) break
      found.push(row)
      report?.(site, row.cover ? '资料及封面' : '仅资料')
      if (!all && row.cover) break
    } catch (e) {
      if (!valid()) break
      report?.(site, String(e))
      if (String(e) === '请核对番号') break
    }
  }
  return found
}

export function Candidates({
  rows,
  info,
  art,
  chooseInfo,
  chooseArt,
  t,
}: {
  rows: Match[]
  info: string
  art: string
  chooseInfo: (entry: Match) => void
  chooseArt?: (entry: Match) => void
  t: T
}) {
  if (!rows.length) return null
  return (
    <div className="movie-candidates" aria-label={t('刮削候选')}>
      {rows.map((row) => (
        <div className="movie-candidate" key={row.source}>
          {row.cover ? (
            <img alt="" loading="lazy" src={'data:image/jpeg;base64,' + picture(row, 'poster')} />
          ) : (
            <Images />
          )}
          <div>
            <b>{row.source}</b>
            <span title={row.movie.title}>{row.movie.title}</span>
            <small>{[row.movie.year, row.movie.studio, row.movie.actors].filter(Boolean).join(' · ')}</small>
          </div>
          <div>
            <button type="button" onClick={() => chooseInfo(row)} aria-pressed={row.source === info}>
              {row.source === info && <Check />}
              {t('采用资料')}
            </button>
            <button
              type="button"
              onClick={() => chooseArt?.(row)}
              disabled={!chooseArt || !row.cover}
              aria-pressed={!!chooseArt && !!row.cover && row.source === art}
            >
              {chooseArt && row.source === art && <Check />}
              {t('采用封面')}
            </button>
          </div>
        </div>
      ))}
    </div>
  )
}

export function CoverSwitch({
  asset,
  cover,
  orientation,
  t,
  reload,
}: {
  asset: string
  cover: string
  orientation?: 'wide' | 'poster'
  t: T
  reload: () => Promise<unknown>
}) {
  const location = usePlace()
  const [wide, available] = useState(false),
    [busy, wait] = useState(false),
    [error, fail] = useState('')
  useEffect(() => {
    let live = true
    available(false)
    if (!orientation)
      void request<Pictures | null>(location, asset, 'saved')
        .then((data) => {
          if (live) available(!!data?.poster)
        })
        .catch(() => {})
    return () => {
      live = false
    }
  }, [asset, cover, orientation])
  if (!orientation && !wide) return null
  async function change(value: 'wide' | 'poster') {
    if (busy || value === (orientation || 'wide')) return
    wait(true)
    fail('')
    try {
      await request(location, asset, 'switch', { orientation: value, current: cover })
      await reload()
    } catch (e) {
      fail(String(e))
    } finally {
      wait(false)
    }
  }
  return (
    <div className="movie-switch">
      <div className="line">
        <small className="grow">{t('封面样式')}</small>
        {(['poster', 'wide'] as const).map((v) => (
          <button
            key={v}
            disabled={busy}
            aria-pressed={(orientation || 'wide') === v}
            onClick={() => change(v)}
          >
            {t(v === 'poster' ? '竖版海报' : '横版封套')}
          </button>
        ))}
      </div>
      {error && <p role="alert">{error}</p>}
    </div>
  )
}
export type Details = Pick<Movie, 'code' | 'actors' | 'studio' | 'genres' | 'summary'>
export function MovieDetails({
  details,
  t,
  actor,
}: {
  details: Details
  t: T
  actor: (name: string) => void
}) {
  return (
    <section className="group movie-info">
      {(['code', 'actors', 'studio', 'genres', 'summary'] as const).map((k) =>
        details[k] ? (
          <p key={k}>
            <strong>{t(labels[k])}</strong>
            {k === 'actors'
              ? actorNames(details.actors).map((name) => (
                  <button key={name} className="actor-link" onClick={() => actor(name)}>
                    {name}
                  </button>
                ))
              : details[k]}
          </p>
        ) : null,
      )}
    </section>
  )
}
