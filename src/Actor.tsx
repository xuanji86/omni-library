import { useState, useEffect, useRef } from 'react'
import { ScanSearch, UserRound, Clapperboard } from 'lucide-react'
import { useApi, usePlace } from './api'
import { request, type T } from './MovieCandidates'

import type { Item, Data, Kind } from './Hub'
import { Modal, Cover } from './ui'

type Credit = Pick<Item, 'id' | 'library' | 'title' | 'cover' | 'year'>
type Page = { libraries: Data['libraries']; items: Credit[]; total: number }
type Profile = { name: string; source: string; bio: string; avatar: string | null }
function Portrait({ p }: { p?: Profile }) {
  return p?.avatar ? (
    <img className="actor-photo" src={'data:image/jpeg;base64,' + p.avatar} alt={p.name} />
  ) : (
    <span className="actor-photo">
      <UserRound />
    </span>
  )
}
export default function Actor({
  actor,
  origin,
  close,
  open,
  t,
  local,
}: {
  actor: string
  origin: Item
  close: () => void
  open: (w: Credit, k: Kind) => void
  t: T
  local: boolean
}) {
  const api = useApi(),
    location = usePlace()
  const [data, set] = useState<Page>()
  const [profile, save] = useState<Profile>()
  const [candidates, list] = useState<Profile[]>([])
  const [busy, wait] = useState(false),
    [error, fail] = useState(''),
    [term, search] = useState(actor)
  const [source, choose] = useState(
    origin.details?.code
      ? 'LibreDMM'
      : /\p{Script=Han}/u.test(actor)
        ? 'Wikipedia · 中文'
        : 'Wikipedia · English',
  )
  const call = <R,>(action: string, params: object = {}) =>
    request<R>(location, origin.assets[0].id, action, { actor, ...params })
  useEffect(() => {
    let live = true
    async function load() {
      const page = await api<Page>('libraries', { action: 'actor', actor })
      if (!live) return
      if (local) {
        const saved = await call<Profile>('actor_read').catch((e) => {
          if (live) fail(String(e))
          return undefined
        })
        if (live) save(saved)
      }
      if (live) set(page)
    }
    void load().catch((e) => {
      if (live) fail(String(e))
    })
    return () => {
      live = false
    }
  }, [])
  const sentinel = useRef<HTMLDivElement>(null)
  const [pageError, loadFailed] = useState('')
  useEffect(() => {
    const target = sentinel.current
    if (!target || !data || data.items.length >= data.total || pageError) return
    let live = true
    const observer = new IntersectionObserver(
      ([entry]) => {
        if (!entry.isIntersecting) return
        observer.disconnect()
        void api<Page>('libraries', { action: 'actor', actor, offset: data.items.length }).then(
          (page) => {
            if (!live) return
            const allowed = new Set(page.libraries.filter((l) => !l.archived).map((l) => l.id))
            const items = new Map(data.items.filter((w) => allowed.has(w.library)).map((w) => [w.id, w]))
            for (const w of page.items) items.set(w.id, w)
            if (items.size === data.items.length && items.size < page.total) {
              loadFailed(t('刷新媒体库'))
              return
            }
            set({ ...page, items: [...items.values()] })
          },
          (e) => {
            if (live) loadFailed(String(e))
          },
        )
      },
      { rootMargin: '200px' },
    )
    observer.observe(target)
    return () => {
      live = false
      observer.disconnect()
    }
  }, [data, actor, pageError])
  async function run(action: string, p?: Profile) {
    if (busy) return
    wait(true)
    fail('')
    list([])
    try {
      if (action === 'actor_lookup') {
        const rows = await call<Profile[]>(action, { source, query: term.trim() })
        list(rows)
        if (!rows.length) fail(t('没有匹配结果'))
      } else save(await call<Profile>(action, { profile: p }))
    } catch (e) {
      fail(String(e))
    } finally {
      wait(false)
    }
  }
  return (
    <Modal title={t('演员资料')} close={close} wide>
      <div className="actor-page">
        <section className="actor-bio">
          <Portrait p={profile} />
          <div>
            <h2>{actor}</h2>
            <small>
              {profile &&
                [profile.name === actor ? '' : profile.name, profile.source].filter(Boolean).join(' · ')}
            </small>
            <p>{profile?.bio || t('暂未保存演员简介')}</p>
            {profile && (
              <button disabled={busy} onClick={() => run('actor_remove')}>
                {t('移除已保存资料')}
              </button>
            )}
          </div>
        </section>
        {local && (
          <>
            <form
              className="line wrap actor-query"
              onSubmit={(e) => {
                e.preventDefault()
                void run('actor_lookup')
              }}
            >
              <input
                aria-label={t('演员名')}
                autoComplete="off"
                maxLength={128}
                disabled={busy}
                value={term}
                onChange={(e) => {
                  search(e.target.value)
                  list([])
                }}
              />
              <select
                aria-label={t('演员来源')}
                value={source}
                disabled={busy}
                onChange={(e) => {
                  choose(e.target.value)
                  list([])
                }}
              >
                {['LibreDMM', 'Wikipedia · 日本語', 'Wikipedia · 中文', 'Wikipedia · English', 'TVmaze'].map(
                  (s) => (
                    <option key={s}>{s}</option>
                  ),
                )}
              </select>
              <button className="primary" disabled={busy || !term.trim() || !data}>
                <ScanSearch />
                {t(busy ? '正在处理…' : '查询演员资料')}
              </button>
            </form>
            <small>{t('仅点击查询时向所选来源发送上方名字。请核对同名演员，确认后保存到当前子库。')}</small>
            {candidates.map((p, i) => (
              <section key={i} className="actor-bio group">
                <Portrait p={p} />
                <div>
                  <b>{p.name}</b> · {p.source}
                  <p>{p.bio}</p>
                </div>
                <aside>
                  <button disabled={busy} onClick={() => run('actor_save', p)}>
                    {t('采用资料')}
                  </button>
                  {p.avatar && (
                    <button
                      disabled={busy}
                      onClick={() =>
                        run('actor_save', {
                          ...p,
                          avatar: p.avatar,
                          bio: profile?.bio || '',
                          source: [...new Set([profile?.source, p.source].filter(Boolean))].join(' + '),
                        })
                      }
                    >
                      {t('仅用头像')}
                    </button>
                  )}
                  {p.bio && (
                    <button
                      disabled={busy}
                      onClick={() =>
                        run('actor_save', {
                          ...p,
                          avatar: profile?.avatar || null,
                          source: [...new Set([profile?.source, p.source].filter(Boolean))].join(' + '),
                        })
                      }
                    >
                      {t('仅用简介')}
                    </button>
                  )}
                </aside>
              </section>
            ))}
          </>
        )}
        {error && <p role="alert">{error}</p>}
        <div className="between">
          <h3>
            {t('已入库作品')} · {data?.total ?? '…'}
          </h3>
          <small>{t('当前媒体库 · 可见电影与剧集 · 按演员名匹配')}</small>
        </div>
        <div className="actor-films">
          {data?.items.map((w) => {
            const lib = data.libraries.find((l) => l.id === w.library)!
            return (
              <button key={w.library + w.id} onClick={() => open(w, lib.kind)}>
                <span>
                  {w.cover ? (
                    <Cover
                      title={w.title}
                      src={w.cover}
                      width={165}
                      scope={local ? 'media:' + lib.id : 'main'}
                    />
                  ) : (
                    <Clapperboard />
                  )}
                </span>
                <strong>{w.title}</strong>
                <small>
                  {lib.name} {w.year}
                </small>
              </button>
            )
          })}
        </div>
        {data &&
          data.items.length < data.total &&
          (pageError ? (
            <button title={pageError} onClick={() => loadFailed('')}>
              {t('加载更多')}
            </button>
          ) : (
            <div ref={sentinel} aria-hidden="true" />
          ))}
      </div>
    </Modal>
  )
}
