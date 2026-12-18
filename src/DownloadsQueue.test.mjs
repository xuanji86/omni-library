// node --test src/DownloadsQueue.test.mjs
import test from 'node:test'
import assert from 'node:assert/strict'
import { active, ready, restartHistory, updateStatuses, history, reconcile } from './DownloadsQueue.ts'

const job = { id: 'a'.repeat(32), file: { md5: 'b'.repeat(32) }, status: { state: 'running' } }
const delivered = { state: 'ready', expires: Date.now() / 1000 + 60, sha256: 'c'.repeat(64) }
const done = { ...job, status: delivered }

test('cancelled and terminal records survive late replies, duplicate replies, and removal', () => {
  const pending = { ...job, status: { state: 'starting' } }
  const cancelled = { ...job, status: { state: 'cancelled' } }
  for (const existing of [pending, cancelled, done]) {
    assert.equal(updateStatuses([existing], { [job.id]: { state: 'running' } })[0], existing)
  }
  const states = { [job.id]: delivered }
  assert.deepEqual(updateStatuses([], states), [])
  const [arrived] = updateStatuses([job], states)
  assert(ready(arrived))
  assert.equal(updateStatuses([arrived], states)[0], arrived)
  assert(!active(arrived))
  assert(!ready({ ...arrived, status: { ...delivered, expires: 0 } }))
})

test('relaunch probes interrupted jobs but never reuses provider search tickets', () => {
  const transfers = [
    { ...job, status: { state: 'starting' } },
    { ...job, status: { state: 'review', candidates: [{ ticket: 'do-not-store' }] } },
    done,
  ]
  const persisted = history(transfers)
  assert(!JSON.stringify(persisted).includes('do-not-store'))
  assert.deepEqual(
    restartHistory(persisted).map((x) => x.status.state),
    ['queued', 'expired', 'ready'],
  )
  assert.deepEqual(persisted[2], done)
})

test('archive tracks exact bytes when a version is trashed, restored or moved', () => {
  const initial = { ...done, localFile: 'x.epub', localSHA: delivered.sha256 }
  const other = { id: 4, code: 'eng', file: 'x.epub', sourceMD5: job.file.md5, sha256: '0'.repeat(64) }
  const [removed] = reconcile([initial], [other])
  assert.equal(removed.localFile, undefined)
  assert.equal(removed.needsImport, false)
  const [restored] = reconcile([removed], [{ id: 8, code: 'chi', file: 'y.epub', sha256: delivered.sha256 }])
  assert.equal(restored.workID, 8)
  assert.equal(restored.localFile, 'y.epub')
  assert.equal(restored.editionCode, 'chi')
})
