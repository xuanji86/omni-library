import test from 'node:test'
import assert from 'node:assert/strict'
import { changesFor, missingFields, candidatesFor } from './EditorRules.ts'

test('translated drafts have no authority over work-level fields', () => {
  const base = {
    title: 'River',
    year: '1976',
    cat: '小说',
    series: 'Field',
    no: '2',
    language: 'eng',
    pub: 'P',
  }
  const alternate = {
    ...base,
    title: '河流',
    year: '2026',
    cat: '资料',
    series: 'A',
    no: '3',
    language: 'chi',
    source: 'untrusted',
    path: '/tmp',
  }
  assert.deepEqual(changesFor(alternate, base, true), { title: '河流' })
  assert.deepEqual(changesFor(alternate, base, false), {
    title: '河流',
    year: '2026',
    cat: '资料',
    series: 'A',
    no: '3',
  })
  assert.throws(() => changesFor({ ...base, year: '89' }, base, false), /年份/)
  assert.throws(() => changesFor({ ...base, pages: 'abc' }, base, true), /页数/)
  assert.throws(() => changesFor({ ...base, title: '' }, base, true), /清空/)
})
test('batch fill requires one confident edition and preserves edits and artwork', () => {
  const hit = {
    source: 'A',
    strong: true,
    fields: {
      author: 'T',
      isbn: '1',
      pages: '109',
      cover: 'https://example.invalid/art',
      year: '2000',
      no: '2',
    },
  }
  const current = { isbn: '2' }
  const work = { local: [], lockedFields: ['author', 'cover'] }
  assert.equal(missingFields([{ ...hit, strong: false }], work, current), undefined)
  assert.equal(missingFields([hit, { ...hit, source: 'B' }], work, current), undefined)
  const candidate = missingFields([hit], work, current)
  assert.deepEqual(candidate.patch, { pages: '109' })
  assert.equal(candidate.cover, undefined)
  assert.equal(missingFields([hit], { local: [{}], lockedFields: [] }, {}).cover, undefined)
  assert.equal(missingFields([hit], { local: [], lockedFields: [] }, {}).cover, hit.fields.cover)
})
test('compare saved and fresh metadata by source and ISBN without degrading precise publication dates', () => {
  const local = { source: 'A', strong: true, fields: { isbn: '1', date: '1987-02-19' } }
  const newer = { source: 'A', strong: false, fields: { isbn: '1', date: '1987', pages: '84' } }
  const other = { source: 'A', strong: false, fields: { isbn: '2', date: '1989' } }
  const result = candidatesFor([local], [newer, other], ['A'], ['A', 'B'])
  assert.equal(result.length, 2)
  assert.deepEqual(result[0], { ...local, fields: { ...local.fields, pages: '84' } })
  assert.deepEqual(candidatesFor([local], [newer, other], ['B'], ['A', 'B']), [])
})
