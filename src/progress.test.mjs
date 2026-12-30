import test from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { progressLog, unreachable } from './progress.ts'

const settle = () => new Promise((done) => setImmediate(done))
function random(seed) {
  return () => {
    seed = (seed * 48271) % 2147483647
    return seed / 2147483647
  }
}

// What the server ends up with, whatever happened to single requests.
function server() {
  const s = { up: true, position: {}, cursor: undefined, finished: false, sent: 0, live: 0 }
  s.write = ({ id, position, next, finished }) => {
    s.position[id] = position
    if (next) s.position[next] = 0
    s.cursor = next ?? id
    s.finished = !!finished
  }
  const timers = []
  s.wake = async () => {
    for (const run of timers.splice(0)) run()
    await settle()
  }
  const log = progressLog((run) => timers.push(run))
  s.timers = timers
  s.refused = []
  s.save = (entry, answer) =>
    log({
      key: entry.id,
      plain: !entry.next && !entry.finished,
      refused: (e) => s.refused.push(e),
      send: async () => {
        assert.equal(++s.live, 1, 'one write at a time')
        s.sent++
        await settle()
        s.live--
        if (!s.up) throw s.sent % 2 ? '传输中断，请检查连接后重试' : new TypeError('Load failed')
        if (answer) throw answer
        s.write(entry)
      },
    })
  return s
}

test('minutes heard offline and a finished book arrive after the outage', async () => {
  const s = server()
  await s.save({ id: 'a', position: 10 })
  s.up = false
  for (const position of [15, 20, 25]) await s.save({ id: 'a', position })
  await s.save({ id: 'a', position: 0, next: 'b' })
  await s.save({ id: 'b', position: 7 })
  await s.save({ id: 'b', position: 0, finished: true })
  assert.deepEqual(s.position, { a: 10 })
  assert.equal(s.timers.length, 1, 'one retry waits, however many writes failed')
  await s.wake()
  s.up = true
  await s.wake()
  for (let i = 0; i < 20; i++) await settle()
  assert.deepEqual([s.position, s.cursor, s.finished], [{ a: 0, b: 0 }, 'b', true])
  assert.deepEqual(s.refused, [])
})

test('an answer is reported once and does not hold up the next write', async () => {
  const s = server()
  await Promise.all([s.save({ id: 'gone', position: 1 }, '未找到章节'), s.save({ id: 'b', position: 2 })])
  assert.deepEqual([s.refused, s.position, s.timers.length], [['未找到章节'], { b: 2 }, 0])
})

test('any order of writes and outages ends in the state of an unbroken link', async () => {
  for (let seed = 1; seed <= 400; seed++) {
    const rand = random(seed)
    const s = server()
    const ideal = server()
    for (let i = 0; i < 25; i++) {
      const id = 'abc'[Math.floor(rand() * 3)]
      const kind = rand()
      const entry =
        kind < 0.7
          ? { id, position: i + 1 }
          : kind < 0.9
            ? { id, position: 0, next: 'abc'[Math.floor(rand() * 3)] }
            : { id, position: 0, finished: true }
      ideal.write(entry)
      const done = s.save(entry)
      if (rand() < 0.5) await done
      if (rand() < 0.3) s.up = !s.up
      if (rand() < 0.3) await s.wake()
    }
    s.up = true
    for (let i = 0; i < 120; i++) await s.wake()
    for (const key of ['position', 'cursor', 'finished'])
      assert.deepEqual(s[key], ideal[key], `seed ${seed} ${key}`)
    assert.equal(s.timers.length, 0)
  }
})

test('the errors of the native connection are told apart from answers', () => {
  const source = ['routes', 'remote'].map((f) => readFileSync(`src-tauri/src/${f}.rs`, 'utf8')).join('')
  for (const text of [
    '无法连接服务端，请检查地址、网络和证书',
    '无法连接这台 Mac，请检查共享、局域网或 Tailscale',
    '传输中断，请检查连接后重试',
    '远程服务请求失败 ({code})',
  ])
    assert(source.includes(text), 'changed in Rust: ' + text)
  for (const e of ['无法连接这台 Mac，请检查共享、局域网或 Tailscale', '远程服务请求失败 (502)'])
    assert(unreachable(e))
  for (const e of [
    '未找到章节',
    '访问令牌无效',
    '服务端已切换，请重新打开',
    '远程服务请求失败 (404)',
    Error('x'),
  ])
    assert(!unreachable(e))
})
