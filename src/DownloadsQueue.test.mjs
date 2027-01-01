// node --test src/DownloadsQueue.test.mjs
import test from 'node:test'
import assert from 'node:assert/strict'
import {
  active,
  pending,
  ready,
  restartHistory,
  updateStatuses,
  history,
  reconcile,
  fallbackNotice,
  downloadMessage,
} from './DownloadsQueue.ts'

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

test('waiting reuses the original token, survives restart and does not block quitting', () => {
  const delayed = {
    state: 'retrying',
    retryAt: Date.now() / 1000 + 120,
    retry: 1,
    failures: [{ name: 'Example', reason: '镜像返回 HTTP 504' }],
  }
  const [waiting] = restartHistory(history(updateStatuses([job], { [job.id]: delayed })))
  assert.equal(waiting.id, job.id)
  assert.deepEqual(waiting.status, delayed)
  assert(pending(waiting))
  assert(!active(waiting))
  const restored = { state: 'retrying', retryAt: delayed.retryAt, retry: delayed.retry }
  assert.deepEqual(updateStatuses([waiting], { [job.id]: restored })[0].status.failures, delayed.failures)
  const later = { ...restored, retryAt: delayed.retryAt + 600, retry: 2 }
  assert.equal(updateStatuses([waiting], { [job.id]: later })[0].status.failures, undefined)
  const [awake] = updateStatuses([waiting], { [job.id]: { state: 'queued' } })
  assert(active(awake))
  const stale = new Map([[job.id, waiting.status]])
  assert.equal(updateStatuses([awake], { [job.id]: delayed }, stale)[0], awake)
  const [finished] = updateStatuses([waiting], { [job.id]: delivered })
  assert(ready(finished))
  const cancelled = { ...waiting, status: { state: 'cancelled' } }
  assert(!pending(cancelled))
  assert.equal(updateStatuses([cancelled], { [job.id]: delayed })[0], cancelled)
})

test('keep failure details across locales without persisting stale provider progress', () => {
  const transferring = { state: 'running', fallbackStatus: '正在从备用来源取件' }
  assert.equal(fallbackNotice(transferring), transferring.fallbackStatus)
  assert.equal(history([{ ...job, status: transferring }])[0].status.fallbackStatus, undefined)
  const failed = { ...transferring, state: 'failed', error: '镜像返回 HTTP 504' }
  assert.equal(fallbackNotice(failed), undefined)
  assert.equal(
    downloadMessage(failed.error, (k) => (k === '镜像返回 HTTP ' ? 'Mirror returned HTTP ' : k)),
    'Mirror returned HTTP 504',
  )
  assert.equal(
    downloadMessage(failed.error, (k) => k),
    failed.error,
  )
  assert.equal(fallbackNotice({ state: 'failed', fallbackStatus: '备用来源搜索失败' }), '备用来源搜索失败')
})

test('an uncertain charge survives a restart as a live task warning or recovery error', () => {
  const warning = '备用来源可能已扣除配额，请先核对后再试'
  for (const status of [
    { state: 'failed', error: '连接来源失败', fallbackStatus: warning },
    { state: 'failed', error: warning },
  ]) {
    const [after] = restartHistory(history([{ ...job, status }]))
    assert.deepEqual(after.status, status)
    assert.equal(fallbackNotice(after.status) ?? after.status.error, warning)
  }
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
