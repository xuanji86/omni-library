import { test } from 'node:test'
import assert from 'node:assert/strict'
import { all, gridPlan, homeFilters, indexWorks, moveSeries, ordered, query, visibleRows } from './query.ts'

const catalog = [
  {
    id: 1,
    title: 'Part 10',
    searchable: 'Lantern 灯火',
    author: 'Adams',
    year: 2011,
    series: 'A',
    cat: '小说',
    cover: '1',
    canon: true,
    no: 10,
    lang: 'eng',
    codes: ['eng', 'chi'],
    local: [{ code: 'eng' }, { code: 'eng' }],
  },
  {
    id: 2,
    title: 'Part 2',
    series: 'A',
    year: 2009,
    cat: '小说',
    canon: true,
    no: 2,
    lang: 'eng',
    codes: ['both'],
    local: [{ code: 'both' }],
  },
  {
    id: 3,
    title: 'Bundle',
    series: 'A',
    sub: '合订本 第 1 册',
    cat: '资料',
    canon: true,
    no: 1,
    codes: [],
    lang: 'eng',
    local: [],
  },
  {
    id: 4,
    title: 'Part 9',
    series: 'B',
    author: 'Adams',
    cat: '小说',
    canon: false,
    no: 9,
    codes: ['eng'],
    lang: 'eng',
    local: [],
  },
]
const shelf = { books: { 1: '1' }, reading: { 2: 'read' }, series: {} }
const index = indexWorks(catalog)
const find = (patch) => query(catalog, index, shelf, { ...all, ...patch })
const ids = (rows) => rows.map((w) => w.id)

test('empty catalog, mixed-case search and search outside current filters', () => {
  assert.equal(query([], indexWorks([]), shelf, all).rows.length, 0)
  assert.equal(homeFilters({ ...all, series: 'removed' }, catalog).series, '')
  assert.deepEqual(ids(find({ q: '  ADams    灯火 ' }).rows), [1])
  const hits = find({ q: 'Adams', canon: true })
  assert.deepEqual(ids(hits.rows), [1])
  assert.equal(hits.matches, 2)
})
test('facet counts exclude only their own restriction and preserve unknown dates', () => {
  const r = find({ series: 'A', cats: ['小说'], year: [2009, 2009] })
  assert.deepEqual(ids(r.rows), [2])
  assert.equal(r.dates.get(2011), 1)
  assert.equal(find({ series: 'A', cats: ['小说'] }).categories.get('资料'), 1)
  assert.equal(find({ series: 'A' }).series.get('B'), 1)
  assert.deepEqual(ids(find({ year: 'unknown' }).rows), [3, 4])
  assert.equal(r.shelves.get('read'), 1)
  assert.equal(r.shelves.get('local'), 2)
  assert.deepEqual(ids(find({ shelf: 'books' }).rows), [1])
  assert.deepEqual(ids(find({ shelf: 'read' }).rows), [2])
})
test('local language filters do not leak remote versions or double count bilingual files', () => {
  assert.deepEqual(ids(find({ shelf: 'local', lang: 'chi' }).rows), [2])
  assert.deepEqual(ids(find({ lang: 'chi' }).rows), [1, 2])
  assert.equal(find({ shelf: 'local' }).languages.get('eng'), 2)
  assert.equal(find({ shelf: 'local' }).languages.get('chi'), 1)
})
test('ordered series exclude omnibus from numbered sequence; undated always finish year sort', () => {
  const sort = (by, desc = false) => ids(ordered(catalog, index, by, desc))
  assert.deepEqual(sort('series'), [2, 1, 3, 4])
  assert.deepEqual(sort('title'), [3, 2, 4, 1])
  // Swift 原版同为未知年时二级排序仍为书名倒序，Part 9 排在 Bundle 前。
  assert.deepEqual(sort('year', true), [1, 2, 4, 3])
  assert.deepEqual(sort('year'), [2, 1, 3, 4])
  assert.deepEqual(ids(catalog), [1, 2, 3, 4])
})
test('drag order affects series only, without changing volume order or hidden slots', () => {
  const works = [...catalog, { ...catalog[3], id: 5, series: 'C' }, { ...catalog[3], id: 6, series: 'D' }]
  const initial = indexWorks(works)
  const group = ['A', 'C', 'D']
  assert.equal(moveSeries(initial, group, 0, -1), undefined)
  assert.equal(moveSeries(initial, group, 1, 1), undefined)
  assert.equal(moveSeries(initial, group, 2, 3), undefined)
  const order = moveSeries(initial, group, 2, 0)
  assert.deepEqual(order, ['D', 'A', 'C'])
  const custom = indexWorks(works, order)
  assert.deepEqual([...custom.ranks.keys()], ['D', 'B', 'A', 'C'])
  assert.deepEqual(ids(ordered(works, custom, 'series', false)), [6, 4, 2, 1, 3, 5])
  assert.deepEqual(ids(ordered(works, custom, 'series', true)), [5, 3, 1, 2, 4, 6])
  for (const key of ['title', 'year', 'author']) {
    assert.deepEqual(ordered(works, custom, key, false), ordered(works, initial, key, false))
  }
  assert.deepEqual(moveSeries(custom, ['D', 'A', 'C'], 0, 2), [])
  assert.deepEqual([...indexWorks(catalog, ['D', 'B', 'A']).ranks.keys()], ['B', 'A'])
  assert.deepEqual([...indexWorks(works).ranks.keys()], ['A', 'B', 'C', 'D'])
})
test('virtual rows account for every result, retain header height and jump directly to end', () => {
  const many = Array.from({ length: 10000 }, (_, i) => ({ series: String(Math.floor(i / 51)) }))
  for (const width of [740, 1080, 1900]) {
    for (const layout of ['grid', 'list', 'compact'])
      for (const group of [false, true]) {
        const p = gridPlan(many, group, width, layout, 158, 26)
        assert.ok(Math.abs(p.tileWidth * p.columns + p.spacing * (p.columns - 1) - width) < 0.01)
        let n = 0
        for (const row of p.rows) {
          assert.equal(row.start, n)
          assert.ok(row.end > n && row.end <= n + p.columns)
          if (group) assert.equal(many[n].series, many[row.end - 1].series)
          n = row.end
        }
        assert.equal(n, many.length)
        assert.equal(visibleRows(p.rows, 0, 720)[0].start, 0)
        const last = visibleRows(p.rows, p.height - 720, 720).at(-1)
        assert.equal(last.end, many.length)
        assert.equal(last.top + (last.label ? p.header : 0) + p.tileHeight, p.height)
        assert.ok(visibleRows(p.rows, p.height / 2, 720).length < 30)
      }
  }
})

test('landscape grid packs mixed spans without overlap or losing items', () => {
  const many = Array.from({ length: 103 }, (_, i) => ({
    series: 's' + Math.floor(i / 12),
    orientation: i % 3 ? 'wide' : 'poster',
  }))
  for (const width of [130, 330, 583, 800, 1210]) {
    const plan = gridPlan(many, true, width, 'grid', 144, 24)
    let index = 0,
      y = 0
    for (const row of plan.rows) {
      assert.equal(row.top, y)
      assert.equal(row.start, index)
      const part = many.slice(row.start, row.end)
      assert(
        part.reduce((v, w) => v + (w.orientation === 'wide' ? Math.min(2, plan.columns) : 1), 0) <=
          plan.columns,
      )
      assert(row.height >= 65)
      index = row.end
      y += row.height + (row.label ? plan.header : 0) + 24
    }
    assert.equal(index, many.length)
    assert.equal(y - 24, plan.height)
  }
})
