import test from 'node:test'
import assert from 'node:assert/strict'
import { steadyAudio } from './steadyAudio.ts'

const LENGTH = 900
const BLOCK = 4
function random(seed) {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed)
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}

// A media element that lies like WebKit does. It waits for the block it seeks
// to, but once it runs the clock goes on without data, nothing is reported,
// and a block that failed is never requested again.
// The native fetcher retries a block for 300s and reports after 1.5s and 5s.
function world(rand) {
  const w = { time: 0, slept: 0, up: true, queue: [], listeners: {}, unheard: [], actions: 0, blind: 0 }
  const later = (delay, run) => w.queue.push({ at: w.time + delay, run, order: w.queue.length })
  let source = 0
  const element = {
    paused: true,
    ended: false,
    duration: NaN,
    playbackRate: 1,
    position: 0,
    blocks: new Map(),
    get currentTime() {
      return this.position
    },
    set currentTime(v) {
      this.position = Math.min(v, LENGTH)
      if (!this.paused && this.playbackRate && !w.outside && this.duration > 0) w.blind++
      this.ended = false
      emit('seeking')
      this.seeking = this.sought = true
      need()
    },
    set src(url) {
      source++
      this.paused = true
      this.ended = false
      this.duration = NaN
      this.playbackRate = this.defaultPlaybackRate ?? 1
      this.position = 0
      this.seeking = true
      this.sought = false
      this.started = false
      this.blocks = new Map()
      w.play = url
      request('head')
    },
    play() {
      w.played = w.actions
      // WebKit can freeze for good when it is told to play while data is on its way,
      // or at any speed, since that asks for data.
      const asked = [...this.blocks.values()].some((b) => b.state === 'asked')
      if (!w.outside && (asked || this.playbackRate)) w.blind++
      if (this.paused) {
        this.paused = false
        this.started = true
        if (this.position >= LENGTH) this.currentTime = 0
        if (this.duration > 0) emit('playing')
      }
      return Promise.resolve()
    },
    pause() {
      if (this.paused) return
      this.paused = true
      emit('pause')
    },
    addEventListener: (name, fn) => (w.listeners[name] = fn),
    removeEventListener: (name) => delete w.listeners[name],
  }
  // The element's own events are late but in order. Reports about the link may
  // overtake them.
  let last = 0
  function emit(name) {
    const mine = source
    last = Math.max(last, w.time + rand() * 0.2)
    later(last - w.time, () => mine === source && w.listeners[name]?.())
  }
  const report = ({ play, begun }, key, state) =>
    later(rand() * 0.2, () => {
      if (play === w.play && !element.paused) for (const u of w.unheard) u.known ||= u.at >= key * BLOCK
      w.link?.({ play, state, since: (w.time - begun) * 1000 })
    })
  function request(key) {
    if (element.blocks.has(key)) return
    element.blocks.set(key, {
      begun: w.time,
      state: 'asked',
      told: 0,
      wait: 0.05 + rand(),
      play: w.play,
    })
  }
  function need() {
    const at = Math.floor(element.position / BLOCK)
    request(at)
    if (element.position % BLOCK > BLOCK - 1.5) request(at + 1)
  }
  w.step = (dt) => {
    w.time += dt
    for (const [key, b] of element.blocks) {
      if (b.state !== 'asked') continue
      const waited = w.time - b.begun
      if (w.up && (b.wait -= dt) <= 0) {
        b.state = 'here'
        if (b.told) report(b, key, 'ok')
        if (key === 'head') {
          element.duration = LENGTH
          emit('loadedmetadata')
          if (!element.paused) emit('playing')
          need()
        }
      } else if (waited > 300) {
        b.state = 'failed'
        report(b, key, 'lost')
      } else if (waited > [1.5, 5, Infinity][b.told]) {
        report(b, key, ['late', 'waiting'][b.told++])
      }
    }
    // A seek before the first play does not end in WebKit.
    if (element.seeking && element.started && element.duration > 0) {
      need()
      if (
        element.blocks.get(Math.floor(Math.min(element.position, LENGTH - 0.1) / BLOCK))?.state === 'here'
      ) {
        element.seeking = false
        emit('seeked')
      }
    }
    if (!element.paused && element.duration > 0 && !element.ended) {
      const from = element.position
      need()
      const real = element.blocks.get(Math.floor(from / BLOCK))?.state === 'here'
      element.seeking &&= !real
      if (element.seeking) return deliver()
      if (!element.playbackRate) return deliver()
      element.position = Math.min(LENGTH, from + dt)
      if (real) w.unheard = w.unheard.filter((u) => u.at < from || u.at > element.position)
      else w.unheard.push({ at: from, known: false })
      emit('timeupdate')
      if (element.position >= LENGTH) {
        element.ended = element.paused = true
        emit('pause')
        emit('ended')
      }
    }
    deliver()
  }
  function deliver() {
    w.queue.sort((a, b) => a.at - b.at || a.order - b.order)
    while (w.queue.length && w.queue[0].at <= w.time) w.queue.shift().run()
  }
  // Answers once nothing is on its way.
  w.quiet = (play, then) =>
    later(0.2 + rand() * 0.2, () => {
      const calm = play !== w.play || [...element.blocks.values()].every((b) => b.state !== 'asked')
      if (calm) then()
      else w.quiet(play, then)
    })
  w.element = element
  w.later = later
  return w
}

function session(rand, offset = 0) {
  const w = world(rand)
  const s = { w, view: undefined, saved: [], ended: 0, failed: 0, waiting: false, held: false }
  let n = 0
  s.player = steadyAudio(w.element, {
    offset,
    open: () => ({ url: 'p' + ++n, play: 'p' + n }),
    show: (view) => (s.view = view),
    save: (p) => s.saved.push(p),
    end: () => s.ended++,
    fail: () => s.failed++,
    wait: (on) => (s.waiting = on),
    held: () => s.held,
    quiet: w.quiet,
    settle: (then) => w.later(0.1, then),
    now: () => (w.time + w.slept) * 1000,
  })
  w.link = s.player.link
  // Silence that ended or was paused before the first report cannot be known. Whatever was
  // silent when a report came must be heard before the place moves past it.
  s.skipped = () => w.unheard.filter((u) => u.known && u.at < s.view.position - 0.3)
  s.run = (seconds) => {
    for (const end = w.time + seconds; w.time < end;) w.step(0.1)
  }
  return s
}

test('a dead link shows, keeps the place and continues where the sound stopped', () => {
  const s = session(random(1), 100)
  assert.equal(s.view.phase, 'loading', 'controls exist before anything loads')
  s.run(10)
  assert.equal(s.view.phase, 'playing')
  s.w.up = false
  s.run(12)
  assert.equal(s.view.phase, 'lost')
  assert(s.w.element.paused, 'the clock must stop')
  const place = s.view.position
  assert(place > 101 && place <= Math.min(...s.w.unheard.map((u) => u.at)) + 0.1)
  assert.equal(s.saved.at(-1), place)
  s.w.up = true
  s.run(4)
  assert.equal(s.view.phase, 'playing')
  assert.deepEqual(s.skipped(), [])
})

test('only a current, unpaused request can take Now Playing back from background silence', () => {
  const w = world(random(11))
  const pending = []
  const order = []
  const play = w.element.play.bind(w.element)
  w.element.play = () => {
    order.push('chapter')
    return play()
  }
  const player = steadyAudio(w.element, {
    open: () => ({ url: 'book', play: 'book' }),
    offset: 0,
    quiet: (_, then) => pending.push(then),
    beforePlay: () => order.push('stop silence'),
    show() {},
    save() {},
    end: assert.fail,
    fail: assert.fail,
  })
  for (let i = 0; i < 30; i++) w.step(0.1)
  const command = (key) => w.listeners[key]({ preventDefault() {} })
  command('pausecommand')
  pending.shift()()
  assert.deepEqual(order, [])
  command('playcommand')
  player.link({ play: 'book', state: 'late', since: 1500 })
  pending.shift()()
  assert.deepEqual(order, [])
  player.link({ play: 'book', state: 'ok', since: 0 })
  pending.shift()()
  assert.deepEqual(order, ['stop silence', 'chapter'])
  command('pausecommand')
  command('playcommand')
  player.close()
  pending.shift()()
  assert.deepEqual(order, ['stop silence', 'chapter'])
})

test('pause wins over a system resume whose playing event is still queued', () => {
  const s = session(random(12))
  s.run(5)
  s.player.toggle()
  s.run(1)
  const place = s.view.position
  void s.w.element.play()
  s.w.listeners.pausecommand({ preventDefault() {} })
  s.run(3)
  assert.deepEqual([s.view.phase, s.w.element.paused, s.view.position], ['paused', true, place])
})

test('sound never starts by itself after a long outage', () => {
  for (const [minutes, phase] of [
    [4, 'playing'],
    [7, 'lost'],
  ]) {
    const s = session(random(2))
    s.run(10)
    s.w.up = false
    s.run(minutes * 60)
    s.w.up = true
    s.run(20)
    assert.equal(s.view.phase, phase, minutes + ' minutes')
    if (phase === 'playing') continue
    assert(s.view.dead)
    s.player.retry()
    s.run(5)
    assert.equal(s.view.phase, 'playing')
    assert.deepEqual(s.skipped(), [])
  }
})

test('a phone that slept through the outage stays silent until asked', () => {
  const s = session(random(4))
  s.run(10)
  s.w.up = false
  s.run(8)
  const place = s.view.position
  // Only the wall clock moves while the phone sleeps, the fetcher sees nothing.
  s.w.slept = 3600
  s.w.up = true
  s.run(5)
  assert.deepEqual([s.view.phase, s.view.position, s.w.element.paused], ['paused', place, true])
  s.player.toggle()
  s.run(3)
  assert.equal(s.view.phase, 'playing')
  assert.deepEqual(s.skipped(), [])
})

test('a refused or broken file is an error, not a lost connection', () => {
  for (const act of [
    (s) => s.player.link({ play: s.w.play, state: 'refused', since: 0 }),
    (s) => s.w.listeners.error(),
  ]) {
    const s = session(random(3))
    s.run(3)
    act(s)
    assert.equal(s.failed, 1)
  }
})

test('a refused chapter does not run on in silence', () => {
  const s = session(random(5))
  s.run(3)
  s.player.link({ play: s.w.play, state: 'refused', since: 0 })
  assert(s.w.element.paused)
})

test('the end of the slider leads on to the next chapter, also from a pause', () => {
  const page = [(s) => s.player.seek(LENGTH), (s) => s.player.toggle()]
  const lock = [
    (s) => s.w.listeners.seekcommand({ preventDefault() {}, detail: LENGTH }),
    (s) => s.w.listeners.playcommand({ preventDefault() {} }),
  ]
  const interruption = (s) => void s.w.element.play()
  for (const [move, press] of [page, lock, [lock[0], page[1]], [page[0], lock[1]], [lock[0], interruption]]) {
    const s = session(random(6))
    s.run(5)
    s.player.toggle()
    s.run(1)
    move(s)
    s.run(1)
    assert.equal(s.view.phase, 'paused')
    assert(s.view.position > LENGTH - 1)
    press(s)
    s.run(4)
    assert.equal(s.ended, 1)
    assert(s.saved.at(-1) > LENGTH - 1, 'the place must not jump back to the start')
  }
})

test('a chapter that runs out under the finger waits for it', async (context) => {
  context.mock.timers.enable({ apis: ['setTimeout'] })
  const near = () => {
    const s = session(random(7), LENGTH - 10)
    s.run(4)
    s.held = true
    s.run(12)
    context.mock.timers.tick(1000)
    assert.deepEqual([s.ended, s.w.element.ended], [0, true])
    return s
  }
  const back = near()
  back.held = false
  back.player.seek(300)
  back.run(5)
  context.mock.timers.tick(1000)
  assert.deepEqual([back.ended, back.view.phase], [0, 'playing'])
  assert(back.view.position > 300 && back.view.position < 310)
  const dropped = near()
  dropped.held = false
  context.mock.timers.tick(100)
  assert.equal(dropped.ended, 1)
})

test('the page is kept awake exactly while the network is awaited', () => {
  const s = session(random(8))
  s.run(10)
  assert(!s.waiting)
  s.w.up = false
  s.run(12)
  assert.deepEqual([s.view.phase, s.waiting], ['lost', true])
  s.w.up = true
  for (let i = 0; i < 60 && s.view.phase !== 'playing'; i++) {
    assert(s.waiting, 'until there is sound again')
    s.run(0.1)
  }
  assert.deepEqual([s.view.phase, s.waiting], ['playing', false])
  // Pausing ends it, from the page and from the lock screen.
  const press = { preventDefault() {} }
  for (const pause of [() => s.player.toggle(), () => s.w.listeners.pausecommand(press)]) {
    s.w.up = false
    s.run(12)
    assert(s.waiting)
    pause()
    assert.deepEqual([s.view.phase, s.waiting], ['paused', false])
    s.w.up = true
    s.run(3)
    s.player.toggle()
    s.run(3)
    assert.equal(s.view.phase, 'playing')
  }
  s.w.up = false
  s.run(330)
  assert.deepEqual([s.view.dead, s.waiting], [true, false])
  s.player.retry()
  s.run(3)
  assert(s.waiting)
  s.player.close()
  assert(!s.waiting)
})

test('any order of outages, taps, seeks, car controls and late events', () => {
  for (let seed = 1; seed <= 3000; seed++) {
    const rand = random(seed)
    const s = session(rand, rand() < 0.5 ? 0 : 200)
    const { w, player } = s
    let want = true
    const context = () => `seed ${seed} at ${w.time.toFixed(1)}s ${JSON.stringify(s.view)}`
    const act = {
      drop: () => (w.up = false),
      restore: () => (w.up = true),
      toggle() {
        want = s.view.phase === 'paused'
        player.toggle()
      },
      seek() {
        w.unheard = []
        player.seek(rand() * 600)
      },
      retry() {
        want = true
        player.retry()
      },
      // The lock screen acts on the element, not on our buttons.
      outsidePause() {
        if (rand() < 0.5) {
          want = false
          return w.listeners.pausecommand({ preventDefault() {} })
        }
        if (w.element.paused) return
        want = false
        w.element.pause()
      },
      outsideSeek() {
        if (!(w.element.duration > 0)) return
        w.unheard = []
        if (rand() < 0.5) return w.listeners.seekcommand({ preventDefault() {}, detail: rand() * 600 })
        w.outside = true
        w.element.currentTime = rand() * 600
        w.outside = false
      },
      outsidePlay() {
        if (!w.element.paused || !(w.element.duration > 0) || s.view.phase !== 'paused') return
        want = true
        if (rand() < 0.5) return w.listeners.playcommand({ preventDefault() {} })
        w.outside = true
        void w.element.play()
        w.outside = false
      },
    }
    for (let i = 0; i < 14; i++) {
      const name = Object.keys(act)[Math.floor(rand() * 8)]
      w.actions++
      act[name]()
      s.run(rand() < 0.3 ? 0.1 : rand() * 25)
      if (name.startsWith('outside')) s.run(0.3) // its event is still on the way
      if (!want) assert.equal(s.view.phase, 'paused', name + ' ' + context())
      if (s.view.phase === 'lost') assert.equal(s.waiting, !s.view.dead, context())
      if (['playing', 'paused'].includes(s.view.phase)) assert(!s.waiting, context())
      assert(s.view.position >= 0 && s.view.position <= LENGTH, context())
      if (s.view.phase === 'lost' || s.view.phase === 'paused') {
        // Just after the link returns, the report is still on the way.
        assert(
          w.up || w.element.paused || !(w.element.duration > 0),
          'clock runs while stopped: ' + context(),
        )
        assert.deepEqual(s.skipped(), [], 'place is past unheard audio: ' + context())
      }
    }
    w.up = true
    s.run(30)
    if (s.view.dead) player.retry()
    s.run(20)
    assert.equal(s.view.phase, want ? 'playing' : 'paused', 'final ' + context())
    assert.equal(s.failed, 0, context())
    assert.equal(w.blind, 0, context())
    assert.deepEqual(s.skipped(), [], 'skipped audio: ' + context())
  }
})
