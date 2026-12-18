import type { Fields, Work } from './api'

export const columns = [
  ['title', '书名'],
  ['author', '作者'],
  ['year', '作品年份'],
  ['no', '卷号'],
  ['pub', '出版社'],
  ['date', '版本日期'],
  ['isbn', 'ISBN'],
  ['pages', '页数'],
  ['summary', '简介'],
] as const
export const workLevel = ['year', 'no', 'series', 'cat']
export const editKeys = [...columns.map(([k]) => k), 'series', 'cat', 'cover']
export type Hit = { fields: Fields; source: string; strong: boolean; reason?: string }
export function candidatesFor(saved: Hit[], fresh: Hit[], enabled: string[], providers: string[]) {
  const index = new Map<string, Hit>()
  for (const hit of [...saved, ...fresh]) {
    if (providers.includes(hit.source) && !enabled.includes(hit.source)) continue
    const id = JSON.stringify([hit.source, hit.fields.isbn, hit.reason === 'cover' ? hit.fields.cover : ''])
    const prev = index.get(id)
    const merged = { ...prev?.fields, ...hit.fields }
    if (prev?.fields.date?.length === 10) merged.date = prev.fields.date
    index.set(id, { ...hit, fields: merged, strong: hit.strong || !!prev?.strong })
  }
  return Array.from(index.values())
}

export function missingFields(hits: Hit[], work: Work, current: Fields) {
  const certain = hits.filter((h) => h.strong)
  if (certain.length !== 1) return
  const hit = certain[0]
  const patch: Fields = {}
  for (const k of ['title', 'author', 'date', 'pub', 'isbn', 'pages', 'summary']) {
    if (hit.fields[k] && !current[k] && !work.lockedFields.includes(k)) patch[k] = hit.fields[k]
  }
  const cover =
    !work.cover && !work.local.length && !work.lockedFields.includes('cover') ? hit.fields.cover : undefined
  return { patch, cover, source: hit.source }
}

export function changesFor(draft: Fields, base: Fields, localized: boolean) {
  const changes: Fields = {}
  for (const k of editKeys) {
    const value = (draft[k] || '').trim()
    if (value === (base[k] || '').trim() || (localized && workLevel.includes(k))) continue
    if (!value) throw new Error('字段不能直接清空。要撤回手工修改，请使用“恢复本语言信息”。')
    if (k === 'year' && !/^[12]\d{3}$/.test(value)) throw new Error('作品年份需为四位数字。')
    if (['no', 'pages'].includes(k) && !/^\d{1,6}$/.test(value))
      throw new Error('卷号和页数需为 1 至 6 位数字。')
    changes[k] = value
  }
  return changes
}
