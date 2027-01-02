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
  | 'preload'
  | 'currentTime'
  | 'duration'
  | 'paused'
  | 'ended'
  | 'seeking'
  | 'playbackRate'
  | 'defaultPlaybackRate'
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
  /** There is no sound yet, but it will start by itself (true), or no longer so. */
  wait?: (on: boolean) => void
  /** A finger on the slider keeps the chapter, even when it plays to its end. */
  held?: () => boolean
  /** Calls back when everything the element asked for has arrived. */
  quiet?: (play: string, then: () => void) => void
  /** Synchronous handoff from background silence to this chapter. */
  beforePlay?: () => void
  /** Calls back when WebKit is done with its part of a play command. */
  settle?: (then: () => void) => void
  rate?: () => number
  now?: () => number
}
// Sound that starts by itself long after it stopped is a surprise, not a recovery.
const RESUME = 5 * 60_000

export function steadyAudio(
  el: Media,
  {
    open,
    offset,
    show,
    save,
    end,
    fail,
    wait,
    held,
    quiet = (_, then) => then(),
    beforePlay,
    settle = (then) => void setTimeout(then, 100),
    rate = () => 1,
    now = Date.now,
  }: Options,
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

  // Play starts over when the element stands at its very end. Leave a moment to run out.
  const last = () => (duration > 0 ? Math.max(0, duration - 0.1) : Infinity)
  function stay(on: boolean) {
    if (on === waiting) return
    waiting = on
    wait?.(on)
  }
  const position = () => (phase === 'playing' ? el.currentTime : hold)
  function set(next: Phase) {
    phase = next
    if (Number.isFinite(el.duration) && el.duration > 0) duration = el.duration
    stay(!dead && (phase === 'lost' || phase === 'loading'))
    show({ phase, position: position(), duration, dead })
  }
  function keep(value: number) {
    saved = value
    save(value)
  }
  function hush() {
    el.playbackRate = 0
    if (el.paused) return
    ours = true
    el.pause()
  }
  function run() {
    const mine = ++turn
    settle(() => {
      if (closed || mine !== turn || el.paused || el.seeking || phase !== 'loading') return
      el.playbackRate = rate()
      floor = hold
      set('playing')
      keep(hold)
    })
  }
  // WebKit's media process blocks on a lock when it starts or jumps while the
  // data is not there yet. That is fine as long as the page can pass the data
  // on. But after each play command the page waits for the media process, and
  // then everything freezes for good. So the element is told to play at speed
  // zero, which reads nothing, and gets its speed when that is over (run).
  function begin() {
    const mine = ++turn
    quiet(play, () => {
      if (closed || mine !== turn || phase !== 'loading' || down || !el.paused) return
      beforePlay?.()
      el.play().catch((e) => {
        // Pausing or loading again also rejects the promise.
        if (closed || mine !== turn || !el.paused || phase === 'lost' || e?.name === 'AbortError') return
        want = false
        set('paused')
      })
    })
  }
  function load() {
    ready = dead = ours = trouble = false
    down = owed = 0
    floor = hold
    turn++
    const source = open()
    play = source.play
    el.preload = 'auto'
    el.defaultPlaybackRate = 0
    el.src = source.url
    set('loading')
  }
  const stalled = () => (trouble || dead ? 'lost' : 'loading')
  function lose(since: number) {
    if (phase === 'paused') return
    if (phase !== 'playing') {
      hush()
      return set(stalled())
    }
    // The block that never came was first needed `since` ago. Nothing after
    // that moment was heard, whatever the clock says.
    hold = Math.max(floor, el.currentTime - (since / 1000) * (el.playbackRate || 1))
    stay(!dead)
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
    resume()
  }
  // Never while it runs, for the same reason (see begin).
  function jump() {
    if (Math.abs(el.currentTime - hold) <= 0.01) return
    el.playbackRate = 0
    el.currentTime = hold
  }
  function resume() {
    set('loading')
    if (!ready) return // loadedmetadata goes on from here
    floor = hold
    // An element that never played does not finish a seek, so play comes first.
    if (el.paused) return begin() // playing goes on from here
    jump()
    if (!el.seeking) run() // or seeked does
  }

  function over() {
    if (closed || !el.ended || phase !== 'playing') return
    if (held?.()) setTimeout(over, 100)
    else end()
  }

  function sounds() {
    if (el.paused || !ready) return
    // Play was pressed on the lock screen or in the car.
    want = true
    if (dead) return load()
    if (down) {
      hush()
      return set(stalled())
    }
    if (phase === 'playing') return
    resume()
  }

  const events: Record<string, (e: Event) => void> = {
    loadedmetadata() {
      ready = true
      if (hold >= el.duration) hold = 0
      set(phase)
      if (phase === 'loading' && !down) resume()
      // The system may have started it meanwhile, such as after a call.
      else if (phase === 'paused' && !el.paused) go()
    },
    seeking() {
      // Ours lands on hold anyway. The lock screen moves the element directly.
      if (!ready) return
      hold = floor = Math.min(el.currentTime, last())
      if (phase !== 'paused') return
      set(phase)
      keep(hold)
    },
    seeked() {
      if (phase === 'loading' && !down && !el.seeking && !el.paused) run()
    },
    playing: sounds,
    timeupdate() {
      if (el.paused || phase !== 'playing') return
      set('playing')
      if (Math.abs(el.currentTime - saved) >= 5) keep(el.currentTime)
    },
    pause() {
      const echo = ours
      ours = false
      if (echo || !el.paused || el.ended || phase === 'paused') return
      el.playbackRate = 0 // whoever starts it again
      if (phase === 'playing') hold = el.currentTime
      want = false
      set('paused')
      if (ready) keep(hold)
    },
    // From the lock screen, headphones or the car.
    pausecommand(e) {
      e.preventDefault()
      // A system resume can unpause the element before its playing event.
      if (phase !== 'paused' || !el.paused) halt()
    },
    seekcommand(e) {
      e.preventDefault()
      seek((e as CustomEvent<number>).detail)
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

  function seek(value: number) {
    hold = floor = Math.min(Math.max(0, value), last())
    if (phase === 'playing') {
      // It ended under the finger. From there, play would start over.
      if (el.paused) jump()
      resume()
    } else {
      if (ready && !dead && (phase === 'paused' || !el.paused)) jump()
      set(phase)
    }
    if (ready) keep(hold)
  }

  return {
    /** The rate changed. */
    adjust() {
      if (phase === 'playing') el.playbackRate = rate()
    },
    toggle() {
      if (want && phase !== 'paused') halt()
      else go()
    },
    retry() {
      if (phase === 'playing') hold = el.currentTime
      want = true
      load()
    },
    seek,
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
      stay(false)
      for (const name in events) el.removeEventListener(name, events[name])
      return place
    },
  }
}
