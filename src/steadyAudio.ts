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
  | 'seeking'
  | 'playbackRate'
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
  /** Playback stopped for the network and goes on by itself (true), or no longer waits. */
  wait?: (on: boolean) => void
  /** A finger on the slider keeps the chapter, even when it plays to its end. */
  held?: () => boolean
  now?: () => number
}
// Sound that starts by itself long after it stopped is a surprise, not a recovery.
const RESUME = 5 * 60_000

export function steadyAudio(
  el: Media,
  { open, offset, show, save, end, fail, wait, held, now = Date.now }: Options,
) {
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
  let waiting = false
  let queued = false // play follows once the seek is done

  // Play starts over when the element stands at its very end. Leave a moment to run out.
  const last = () => (duration > 0 ? Math.max(0, duration - 0.1) : Infinity)
  function expect(on: boolean) {
    if (on === waiting) return
    waiting = on
    wait?.(on)
  }
  const position = () => (phase === 'playing' ? el.currentTime : hold)
  function set(next: Phase) {
    phase = next
    if (Number.isFinite(el.duration) && el.duration > 0) duration = el.duration
    // After the network returns, wait on until there is sound again.
    expect(!dead && (phase === 'lost' || (phase === 'loading' && (waiting || !!down))))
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
    queued = false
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
    hold = Math.max(floor, el.currentTime - (since / 1000) * (el.playbackRate || 1))
    expect(!dead)
    hush()
    set(stalled())
    keep(hold)
  }
  function recover() {
    if (now() - down > RESUME) want = false
    down = 0
    trouble = false
    if (phase === 'paused') return
    if (!want) {
      hush()
      return set('paused')
    }
    if (dead) return load()
    // Still opening: the element goes on by itself.
    if (!ready && !el.paused) return set('loading')
    resume()
  }
  // Play only once the seek has its data. AVFoundation holds a lock while it
  // reads. A play command then blocks WebKit's media process, which blocks the
  // page, which is what the data comes through. Everything freezes for good.
  function resume() {
    if (ready) {
      el.currentTime = hold
      floor = hold
    }
    set('loading')
    if (!el.paused) return
    if (el.seeking) queued = true
    else begin()
  }

  function over() {
    if (closed || !el.ended || phase !== 'playing') return
    if (held?.()) setTimeout(over, 100)
    else end()
  }

  function sounds() {
    // It may have run out already when it began in the last moment.
    if ((el.paused && !el.ended) || !ready) return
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
  }

  const events: Record<string, (e: Event) => void> = {
    loadedmetadata() {
      ready = true
      if (hold > 0 && hold < el.duration) el.currentTime = hold
      set(phase)
    },
    seeking() {
      // Ours lands on hold anyway. The lock screen moves the element directly.
      if (!ready) return
      hold = floor = Math.min(el.currentTime, last())
      if (phase !== 'paused') return
      if (el.currentTime > hold) el.currentTime = hold
      set(phase)
      keep(hold)
    },
    seeked() {
      if (queued && phase === 'loading' && !down && !el.seeking) begin()
    },
    playing: sounds,
    timeupdate() {
      if (el.paused) return
      // After a seek the element may go on without another playing event.
      if (phase === 'loading' && ready && !down && el.currentTime > hold + 0.2) return sounds()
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
    // From the lock screen, headphones or the car.
    pausecommand(e) {
      e.preventDefault()
      if (phase !== 'paused') halt()
    },
    playcommand(e) {
      e.preventDefault()
      if (phase === 'paused') go()
    },
    ended: over,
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

  function halt() {
    if (phase === 'playing') hold = el.currentTime
    want = false
    hush()
    set('paused')
    if (ready) keep(hold)
  }

  function go() {
    want = true
    if (dead) load()
    else if (down) set(stalled())
    else resume()
  }

  return {
    toggle() {
      if (want && phase !== 'paused') halt()
      else go()
    },
    retry() {
      if (phase === 'playing') hold = el.currentTime
      want = true
      load()
    },
    seek(value: number) {
      hold = floor = Math.min(Math.max(0, value), last())
      if (ready && !dead) el.currentTime = hold
      // The chapter ran out while the finger was down.
      if (phase === 'playing' && el.paused) resume()
      else set(phase)
      if (ready) keep(hold)
    },
    link(report: Link) {
      if (closed || report.play !== play) return
      if (report.state === 'refused') {
        // WebKit would run on in silence and keep the lock screen busy.
        hush()
        return fail()
      }
      if (report.state === 'ok') {
        owed--
        if (down && owed <= 0) recover()
        return
      }
      if (report.state === 'late') owed++
      // Its block is here already, only this report took longer.
      if (owed <= 0 && report.state !== 'lost') return
      down ||= now()
      if (report.state !== 'late') trouble = true
      if (report.state === 'lost') dead = true
      lose(report.since)
    },
    /** Stop listening. Returns the place to remember, if anything was loaded. */
    close() {
      const place = ready ? position() : undefined
      closed = true
      expect(false)
      for (const name in events) el.removeEventListener(name, events[name])
      return place
    },
  }
}
