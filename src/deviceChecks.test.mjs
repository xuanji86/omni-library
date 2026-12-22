import test from 'node:test'
import assert from 'node:assert/strict'
import { deviceChecks } from './deviceChecks.ts'

test('offline device does not block other updates, obsolete responses are discarded', async () => {
  const slow = Promise.withResolvers()
  const fast = Promise.withResolvers()
  const seen = []
  let active = true
  const job = deviceChecks(
    ['slow', 'online', 'failed'],
    () => active,
    async (id) => {
      if (id === 'slow') return slow.promise
      if (id === 'failed') throw Error('offline')
      return 'LAN'
    },
    (id, via) => {
      seen.push([id, via])
      if (seen.length === 2) fast.resolve()
    },
  )
  await fast.promise
  active = false
  slow.resolve('old')
  await job
  assert.deepEqual(seen.sort(), [
    ['failed', null],
    ['online', 'LAN'],
  ])
})
