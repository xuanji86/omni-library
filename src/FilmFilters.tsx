import { useState } from 'react'
import { Check, ChevronDown, X, CircleUserRound } from 'lucide-react'
import type { Item } from './Hub'
import { translator } from './i18n'

export const fields = { actors: '演员', genres: '类型', tags: '标签', studio: '制作商' } as const
export type Axis = keyof typeof fields
export const axes = Object.keys(fields) as Axis[]
export type Filters = Partial<Record<Axis, string[]>>
function norm(s: string) {
  return s.normalize('NFKC').trim().replace(/\s+/g, ' ').toLowerCase()
}

function split(raw: string) {
  return raw
    .split(/[、，,;；|\n]+/)
    .map((s) => s.trim())
    .filter(Boolean)
}
export function actorNames(s: string) {
  return [...new Set(split(s))]
}
export function hasActor(w: Item, actor: string) {
  return terms(w, 'actors').has(norm(actor))
}
function terms(w: Item, axis: Axis) {
  const raw = axis === 'tags' ? (w.tags || []).join('、') : (w.details?.[axis] ?? '')
  return new Map(split(raw).map((s) => [norm(s), s]))
}

// Hub replaces the immutable result array on search, metadata or library
// changes. Keep the parsed terms only for the lifetime of that result.
const indexes = new WeakMap<Item[], Map<string, string>[][]>()
function filmIndex<T extends Item>(works: T[]) {
  let groups = indexes.get(works)
  if (!groups) {
    groups = works.map((work) => axes.map((axis) => terms(work, axis)))
    indexes.set(works, groups)
  }
  return groups
}
// Count each work once per value. Compute each option against the other
// dimensions so selecting one actor still lets you add a second one.
export function filmFacets<T extends Item>(works: T[], filters: Filters) {
  const options: Record<Axis, Map<string, { label: string; count: number }>> = {
    actors: new Map(),
    genres: new Map(),
    tags: new Map(),
    studio: new Map(),
  }
  const wanted = axes.map((axis) => filters[axis]?.map(norm) ?? [])
  const visible: T[] = []
  const all = filmIndex(works)
  for (let row = 0; row < works.length; row++) {
    const groups = all[row],
      work = works[row]
    let missed = -1
    for (let i = 0; i < axes.length; i++) {
      if (!wanted[i].length || wanted[i].some((k) => groups[i].has(k))) continue
      if (missed !== -1) {
        missed = -2
        break
      }
      missed = i
    }
    if (missed === -2) continue
    if (missed === -1) visible.push(work)
    for (let i = 0; i < axes.length; i++) {
      if (missed !== -1 && missed !== i) continue
      const counts = options[axes[i]]
      for (const [key, label] of groups[i]) {
        const entry = counts.get(key)
        if (entry) entry.count++
        else counts.set(key, { label, count: 1 })
      }
    }
  }
  for (const axis of axes)
    for (const label of filters[axis] ?? []) {
      if (!options[axis].has(norm(label))) options[axis].set(norm(label), { label, count: 0 })
    }
  return { visible, options }
}
type Options = ReturnType<typeof filmFacets>['options']
export function FilmFilters({
  options,
  actor,
  value,
  change,
}: {
  actor: (name: string) => void
  options: Options
  value: Filters
  change: (f: Filters) => void
}) {
  const t = translator(document.documentElement.lang === 'en' ? 'en' : 'zh')
  const [term, search] = useState('')
  const [collapsed, toggle] = useState<Partial<Record<Axis, boolean>>>({})
  return (
    <div className="film-filters">
      <div className="between">
        <h4>{t('影片筛选')}</h4>
        <button
          onClick={() => {
            change({})
            search('')
          }}
          disabled={!term && !Object.keys(value).length}
        >
          {t('清除筛选')}
        </button>
      </div>
      <input
        type="search"
        placeholder={t('查找筛选项')}
        aria-label={t('查找筛选项')}
        value={term}
        onChange={(e) => search(e.target.value)}
        autoComplete="off"
      />
      {axes.map((axis) => {
        const list = [...options[axis].values()]
          .filter((o) => norm(o.label).includes(norm(term)))
          .sort((a, b) => b.count - a.count || a.label.localeCompare(b.label))
        const selected = value[axis] || []
        const open = !collapsed[axis] || !!term
        return (
          <section key={axis}>
            <button
              className="film-toggle"
              aria-expanded={open}
              onClick={() => toggle({ ...collapsed, [axis]: open })}
            >
              <ChevronDown />
              {t(fields[axis])}
              <em>{selected.length || ''}</em>
            </button>
            {open && (
              <div className="film-values">
                {!list.length && <small>{t(term ? '没有匹配结果' : '暂无资料')}</small>}
                {list.map((o) => {
                  const on = selected.some((s) => norm(s) === norm(o.label))
                  return (
                    <div className="actor-row" key={o.label}>
                      {axis === 'actors' && (
                        <button
                          className="actor-open"
                          aria-label={t('演员资料') + ' · ' + o.label}
                          title={t('演员资料')}
                          onClick={() => actor(o.label)}
                        >
                          <CircleUserRound />
                        </button>
                      )}
                      <button
                        title={o.label}
                        aria-pressed={on}
                        onClick={() => {
                          const next = { ...value }
                          const labels = on
                            ? selected.filter((s) => norm(s) !== norm(o.label))
                            : [...selected, o.label]
                          if (labels.length) next[axis] = labels
                          else delete next[axis]
                          change(next)
                        }}
                      >
                        {on && <Check />}
                        <span>{o.label}</span>
                        <em>{o.count}</em>
                      </button>
                    </div>
                  )
                })}
              </div>
            )}
          </section>
        )
      })}
    </div>
  )
}
export function FilterChips({ value, change }: { value: Filters; change: (f: Filters) => void }) {
  const t = translator(document.documentElement.lang === 'en' ? 'en' : 'zh')
  return (
    <div className="film-chips">
      {axes.flatMap(
        (axis) =>
          value[axis]?.map((label) => (
            <button
              key={axis + label}
              title={label}
              onClick={() => {
                const next = { ...value }
                const labels = value[axis]!.filter((s) => s !== label)
                if (labels.length) next[axis] = labels
                else delete next[axis]
                change(next)
              }}
            >
              {t(fields[axis])} · {label}
              <X />
            </button>
          )) ?? [],
      )}
      <button onClick={() => change({})}>{t('清除全部')}</button>
    </div>
  )
}
