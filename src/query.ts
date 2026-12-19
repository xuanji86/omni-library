import type { Settings, Shelf, Work } from './api'

export const readingNames: Record<string, string> = { want: '想读', reading: '在读', read: '已读' }
export const sortNames: Record<string, string> = {
  series: '系列',
  title: '书名',
  year: '年份',
  author: '作者',
}
export const shelfNames: Record<string, string> = {
  '': '全部作品',
  local: '本机藏书',
  books: '我的收藏',
  ...readingNames,
}
export type YearRange = [number, number]
export type Filters = {
  q: string
  shelf: string
  series: string
  lang: string
  cats: string[]
  year?: YearRange | 'unknown'
  cover: boolean
  canon: boolean
  sort: string
  descending: boolean
}
export const all: Filters = {
  q: '',
  shelf: '',
  series: '',
  lang: '',
  cats: [],
  cover: false,
  canon: false,
  sort: 'series',
  descending: false,
}
export function homeFilters(p: Settings, works: Work[]): Filters {
  return {
    ...all,
    series: works.some((w) => w.series === p.series) ? p.series : '',
    lang: p.lang,
    cats: p.cat ? [p.cat] : [],
    canon: p.canon,
    cover: p.cover,
    sort: p.sort,
    descending: p.descending,
  }
}

const natural = new Intl.Collator(undefined, { numeric: true })
const seriesGroups = ['剧集', '书系', '事件/迷你系列']
function seriesOrder(w: Work) {
  const rank = seriesGroups.indexOf(w.stype || '')
  return rank < 0 ? seriesGroups.length : rank
}

// Only replace slots belonging to the reordered set. Filtered-out series and
// newly imported series keep their positions in the catalog.
function replaceSlots(names: string[], order: string[]) {
  const moved = new Set(order)
  let next = 0
  return names.map((name) => (moved.has(name) ? order[next++] : name))
}

export function indexWorks(works: Work[], custom: string[] = []) {
  const cats = new Set(['小说', '资料', '漫画', '杂志'])
  const dates = new Set<number>()
  const representatives = new Map<string, Work>()
  const terms = new Map<number, string>()
  for (const w of works) {
    cats.add(w.cat)
    if (w.year) dates.add(w.year)
    if (!representatives.has(w.series)) representatives.set(w.series, w)
    terms.set(
      w.id,
      [w.searchable, w.title, w.displayTitle, w.author, w.series, w.isbn].join(' ').toLowerCase(),
    )
  }
  const series = Array.from(representatives.values()).sort(
    (a, b) =>
      seriesOrder(a) - seriesOrder(b) ||
      (a.sord ?? 999) - (b.sord ?? 999) ||
      natural.compare(a.series, b.series),
  )
  const names = replaceSlots(
    series.map((w) => w.series),
    custom.filter((name) => representatives.has(name)),
  )
  const ranks = new Map(names.map((name, i) => [name, i]))
  return { series, ranks, terms, years: [...dates].sort((a, b) => a - b), categories: [...cats] }
}

type Index = ReturnType<typeof indexWorks>
export function moveSeries(index: Index, visible: string[], from: number, to: number) {
  if (from === to || from < 0 || to < 0 || from >= visible.length || to >= visible.length) return
  const group = [...visible]
  group.splice(to, 0, ...group.splice(from, 1))
  const names = replaceSlots([...index.ranks.keys()], group)
  return names.filter((name, i) => name !== index.series[i].series)
}

export function ordered(works: Work[], index: Index, sort: string, descending: boolean) {
  const compare = (a: Work, b: Work) => {
    if (sort === 'series') {
      const k =
        index.ranks.get(a.series)! - index.ranks.get(b.series)! ||
        Number(b.canon) - Number(a.canon) ||
        Number(!!a.sub?.startsWith('合订本')) - Number(!!b.sub?.startsWith('合订本')) ||
        (a.no ?? 9999) - (b.no ?? 9999)
      if (k) return k
    }
    if (sort === 'author' && a.author !== b.author) return natural.compare(a.author ?? '￿', b.author ?? '￿')
    if (sort !== 'title' && a.year !== b.year) return (a.year ?? 9999) - (b.year ?? 9999)
    return natural.compare(a.title, b.title)
  }
  return [...works].sort((a, b) => {
    // 未知年份在按年排序时始终放在最后，倒序也保持这个约定。
    if (sort === 'year' && !!a.year !== !!b.year) return a.year ? -1 : 1
    return descending ? compare(b, a) : compare(a, b)
  })
}

function count<K>(counts: Map<K, number>, key: K) {
  counts.set(key, (counts.get(key) || 0) + 1)
}

export function query(works: Work[], index: Index, shelf: Shelf, f: Filters) {
  const terms = f.q.toLowerCase().trim().split(/\s+/).filter(Boolean)
  const rows: Work[] = []
  const dates = new Map<number, number>()
  const shelves = new Map<string, number>([['', works.length]])
  const series = new Map<string, number>(),
    categories = new Map<string, number>(),
    languages = new Map<string, number>()
  let matches = 0
  for (const w of works) {
    const reading = shelf.reading[w.id],
      favorite = !!shelf.books[w.id],
      local = !!w.local.length
    if (local) count(shelves, 'local')
    if (favorite) count(shelves, 'books')
    if (reading) count(shelves, reading)
    if (!terms.every((term) => index.terms.get(w.id)!.includes(term))) continue
    matches++
    if (f.cover && !w.cover) continue
    if (f.shelf && !(f.shelf === 'local' ? local : f.shelf === 'books' ? favorite : f.shelf === reading))
      continue
    if (f.canon && !w.canon) continue
    const bySeries = !f.series || w.series === f.series
    const byCategory = !f.cats.length || f.cats.includes(w.cat)
    const byYear =
      !f.year || (f.year === 'unknown' ? !w.year : !!w.year && w.year >= f.year[0] && w.year <= f.year[1])
    // 本机书架的语种只取已有文件；远端有译本不能算作本机已有。
    const codes = new Set(
      f.shelf === 'local' ? w.local.map((e) => e.code) : w.codes.length ? w.codes : [w.lang],
    )
    if (codes.has('both')) {
      codes.add('chi')
      codes.add('eng')
    }
    if (bySeries && byCategory && byYear) for (const code of codes) count(languages, code)
    if (f.lang && !codes.has(f.lang)) continue
    // 每个筛选维度都统计其他条件约束下的结果，可直接改选同一维度。
    if (bySeries && byYear) count(categories, w.cat)
    if (!byCategory) continue
    if (bySeries) count(dates, w.year || 0)
    if (byYear) count(series, w.series)
    if (bySeries && byYear) rows.push(w)
  }
  return { rows, matches, shelves, series, categories, dates, languages }
}

export type Layout = 'grid' | 'list' | 'compact'
export type Row = { height?: number; start: number; end: number; top: number; label: string; count: number }

export function gridPlan(
  items: (Pick<Work, 'series'> & { orientation?: string })[],
  grouped: boolean,
  width: number,
  layout: Layout,
  card: number,
  gap: number,
  ratio = 1.5,
) {
  const grid = layout === 'grid',
    spacing = grid ? gap * 0.78 : 0
  const columns = grid ? Math.max(1, Math.floor((width + spacing) / (card + spacing))) : 1
  const tileWidth = (width + spacing) / columns - spacing
  const tileHeight = grid ? Math.ceil(tileWidth * ratio) + 65 : layout === 'list' ? 84 : 32
  const gutter = grid ? gap : 2,
    header = grid ? 54 : 51
  const rows: Row[] = []
  // 给每行预留同样高的封面与两行标题，滚动条总高度不依赖尚未解码的图片。
  let y = 0
  for (let first = 0; first < items.length;) {
    let limit = first + 1
    const series = grouped ? items[first].series : ''
    while (limit < items.length && (!grouped || items[limit].series === series)) limit++
    // Use the same span for layout and virtualization so a wide jacket
    // never overflows into the next row or gets skipped on fast scrolling.
    for (let start = first; start < limit;) {
      let used = 0,
        end = start,
        height = 0
      while (end < limit) {
        const wide = grid && items[end].orientation === 'wide'
        const span = wide ? Math.min(columns, 2) : 1
        if (used + span > columns) break
        const width = span * tileWidth + (span - 1) * spacing
        height = Math.max(height, wide ? Math.ceil((width * 2) / 3) + 65 : tileHeight)
        used += span
        end++
      }
      const label = start === first ? series : ''
      rows.push({ start, end, top: y, label, count: limit - first, height })
      y += height + gutter + (label ? header : 0)
      start = end
    }
    first = limit
  }
  return { rows, height: Math.max(0, y - gutter), columns, spacing, header, tileHeight, tileWidth }
}

export function visibleRows(rows: Row[], scrollTop: number, viewport: number) {
  function at(y: number) {
    let lo = 0,
      hi = rows.length
    while (lo < hi) {
      const mid = Math.floor((lo + hi) / 2)
      if (rows[mid].top <= y) lo = mid + 1
      else hi = mid
    }
    return Math.max(0, lo - 1)
  }
  return rows.slice(Math.max(0, at(scrollTop) - 1), at(scrollTop + viewport) + 2)
}
