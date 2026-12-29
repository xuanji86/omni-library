// Playback of one chapter through a media element that cannot be trusted
// about the network. WebKit reports bytes it is still waiting for as
// buffered, and its clock runs on through a dead link without an event. The
// native side reports the link instead, and this keeps the listener's place.
export type Link = { play: string; state: 'late' | 'waiting' | 'ok' | 'lost' | 'refused'; since: number }
export type Phase = 'loading' | 'playing' | 'paused' | 'lost'
export type View = { phase: Phase; position: number; duration: number; dead: boolean }
type Media = Pick<
  HTMLMediaElement,
  | 'src'
  | 'currentTime'
  | 'duration'
  | 'paused'
  | 'ended'
  | 'play'
  | 'pause'
  | 'addEventListener'
  | 'removeEventListener'
>
type Options = {
  /** A fresh address for each load, so old blocks and reports can be told apart. */
  open: () => { url: string; play: string }
  offset: number
  show: (view: View) => void
  save: (position: number) => void
  end: () => void
  fail: () => void
  now?: () => number
}
// Sound that starts by itself long after it stopped is a surprise, not a recovery.
const RESUME = 5 * 60_000

export function steadyAudio(el: Media, { open, offset, show, save, end, fail, now = Date.now }: Options) {
  let phase: Phase = 'loading'
  let want = true // what the listener asked for
  let hold = offset // the place to continue from whenever it is not playing
  let floor = offset // where this stretch of sound began
  let ready = false // the element can seek
  let dead = false // this source will never deliver again
  let down = 0 // when the link stopped delivering, 0 while it works
  let trouble = false // it is down for long enough to say so
  let owed = 0 // late blocks that did not arrive yet
  let play = ''
  let turn = 0
  let duration = 0
  let saved = -1
  let ours = false // the next pause event is an echo of our own pause
  let closed = false

  const position = () => (phase === 'playing' ? el.currentTime : hold)
  function set(next: Phase) {
    phase = next
    if (Number.isFinite(el.duration) && el.duration > 0) duration = el.duration
    show({ phase, position: position(), duration, dead })
  }
  function keep(value: number) {
    saved = value
    save(value)
  }
  function hush() {
    if (el.paused) return
    ours = true
    el.pause()
  }
  function begin() {
    const mine = ++turn
    el.play().catch((e) => {
      // Pausing or loading again also rejects the promise.
      if (closed || mine !== turn || !el.paused || phase === 'lost' || e?.name === 'AbortError') return
      want = false
      set('paused')
    })
  }
  function load() {
    ready = dead = ours = trouble = false
    down = owed = 0
    floor = hold
    const source = open()
    play = source.play
    el.src = source.url
    set('loading')
    begin()
  }
  const stalled = () => (trouble || dead ? 'lost' : 'loading')
  function lose(since: number) {
    if (phase === 'paused') return
    if (phase !== 'playing') return set(stalled())
    // The block that never came was first needed `since` ago. Nothing after
    // that moment was heard, whatever the clock says.
    hold = Math.max(floor, el.currentTime - since / 1000)
    hush()
    set(stalled())
    keep(hold)
  }
  function recover() {
    if (now() - down > RESUME) want = false
    down = 0
    trouble = false
    if (!want) {
      hush()
      return set('paused')
    }
    if (dead) return load()
    // Still opening: the element goes on by itself.
    if (!ready && !el.paused) return set('loading')
    resume()
  }
  function resume() {
    if (ready) {
      el.currentTime = hold
      floor = hold
    }
    set('loading')
    if (el.paused) begin()
  }

  const events: Record<string, () => void> = {
    loadedmetadata() {
      ready = true
      if (hold > 0 && hold < el.duration) el.currentTime = hold
      set(phase)
    },
    seeking() {
      // Ours lands on hold anyway. The lock screen moves the element directly.
      if (ready) hold = floor = el.currentTime
    },
    playing() {
      if (el.paused || !ready) return
      // Play was pressed on the lock screen or in the car.
      want = true
      if (dead) return load()
      if (down) {
        hush()
        return set(stalled())
      }
      if (phase !== 'playing') {
        // The clock may have run past the place before the outage was known.
        if (Math.abs(el.currentTime - hold) > 1) el.currentTime = hold
        floor = hold
      }
      set('playing')
      keep(el.currentTime)
    },
    timeupdate() {
      if (el.paused) return
      // After a seek the element may go on without another playing event.
      if (phase === 'loading' && ready && !down && el.currentTime > hold + 0.2) return events.playing()
      if (phase !== 'playing') return
      set('playing')
      if (Math.abs(el.currentTime - saved) >= 5) keep(el.currentTime)
    },
    pause() {
      const echo = ours
      ours = false
      if (echo || !el.paused || el.ended || phase === 'paused') return
      if (phase === 'playing') hold = el.currentTime
      want = false
      set('paused')
      if (ready) keep(hold)
    },
    ended() {
      if (phase === 'playing') end()
    },
    error() {
      if (phase === 'playing') hold = el.currentTime
      if (!down) return fail()
      dead = true
      set(phase === 'paused' ? 'paused' : 'lost')
    },
  }
  for (const name in events) el.addEventListener(name, events[name])
  hold = Math.max(0, offset)
  load()

  return {
    toggle() {
      if (want && phase !== 'paused') {
        if (phase === 'playing') hold = el.currentTime
        want = false
        hush()
        set('paused')
        if (ready) keep(hold)
        return
      }
      want = true
      if (dead) load()
      else if (down) set(stalled())
      else resume()
    },
    retry() {
      if (phase === 'playing') hold = el.currentTime
      want = true
      load()
    },
    seek(value: number) {
      hold = floor = Math.max(0, value)
      if (ready && !dead) el.currentTime = hold
      set(phase)
      if (ready) keep(hold)
    },
    link(report: Link) {
      if (closed || report.play !== play) return
      if (report.state === 'refused') return fail()
      if (report.state === 'ok') {
        owed = Math.max(0, owed - 1)
        if (down && !owed) recover()
        return
      }
      down ||= now()
      if (report.state === 'late') owed++
      else trouble = true
      if (report.state === 'lost') dead = true
      lose(report.since)
    },
    /** Stop listening. Returns the place to remember, if anything was loaded. */
    close() {
      const last = ready ? position() : undefined
      closed = true
      for (const name in events) el.removeEventListener(name, events[name])
      return last
    },
  }
}
