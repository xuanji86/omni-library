import { useTransport } from './Playback'
import { useScrub } from './useScrub'
import { usePlace } from './api'
import { useLayoutEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { Pause, Play, Volume2 } from 'lucide-react'
import { listen } from '@tauri-apps/api/event'
import { desktop, ios, remote } from './connection'
import type { Asset } from './Hub'

type Status = { loading?: boolean; position: number; duration: number; ended?: boolean }
type Track = {
  session: string
  file: Asset
  paused: boolean
  position: number
  ready: boolean
  timer?: number
  wake?: () => void
  failed?: () => void
  save: (time: number) => void
  end: () => void
  error: () => void
}
const clock = (s: number) => Math.floor(s / 60) + ':' + String(Math.floor(s % 60)).padStart(2, '0')
// Serialize control changes across detail views. Poll responses from an old
// session never select a chapter or write a progress record.
let commands = Promise.resolve()
function sendAt(location: string, session: string, req: object) {
  const result = commands.then(() => invoke<Status | null>('audio', { session, req, location }))
  commands = result.then(
    () => {},
    () => {},
  )
  return result
}

export function useNativeAudio(
  t: (s: string) => string,
  secret = false,
  chapter?: { previous?: () => void; next?: () => void },
) {
  const player = useTransport()
  const location = usePlace()
  const send = (session: string, req: object) => sendAt(location, session, req)
  const current = useRef<Track | undefined>(undefined)
  const [status, show] = useState<Status>()
  const [gain, volume] = useState(1)
  const level = useRef(1)
  const [drag, scrub] = useState<number>()
  function close(save: boolean) {
    const track = current.current
    if (!track) return
    current.current = undefined
    clearTimeout(track.timer)
    if (save && track.ready) track.save(track.position)
    void send(track.session, { action: 'stop' }).catch(() => {})
  }
  useLayoutEffect(() => {
    if (!desktop || ios) return
    const events = listen<string>('audio-state', ({ payload }) => {
      const track = current.current
      if (track?.session === payload) track.wake?.()
    }).catch(() => undefined)
    const stop = () => close(true)
    window.addEventListener('pagehide', stop)
    return () => {
      void events.then((off) => off?.())
      window.removeEventListener('pagehide', stop)
      stop()
    }
  }, [])
  function start(
    file: Asset,
    offset: number,
    save: Track['save'],
    end: Track['end'],
    error: Track['error'],
    paused = false,
    duration = 0,
  ) {
    // A seek replaces the decoder, not the track. Keep the range and
    // target stable and never write the outgoing decoder's old position.
    close(duration === 0)
    player.start()
    const track: Track = {
      session: crypto.randomUUID(),
      file,
      paused,
      position: offset,
      ready: false,
      save,
      end,
      error,
    }
    current.current = track
    let last = -1
    gesture.reset()
    show({ loading: true, position: offset, duration })
    let pending = true
    let notified = false
    track.wake = () => {
      clearTimeout(track.timer)
      if (pending) notified = true
      else void poll().catch(failed)
    }
    async function poll() {
      pending = true
      notified = false
      if (current.current !== track) return
      const data = await send(track.session, { action: 'poll' })
      if (current.current !== track) return
      pending = false
      if (!data) throw Error()
      if (!data.loading) {
        if (data.ended && gesture.active()) {
          track.timer = window.setTimeout(() => void poll().catch(failed), 100)
          return
        }
        track.position = data.position
        track.ready = true
        if (data.ended) {
          close(false)
          show(undefined)
          end()
          if (!current.current) player.end()
          return
        }
        show(data)
        if (last < 0 || Math.abs(last - data.position) >= 5 || track.paused) {
          last = data.position
          save(last)
        }
        if (track.paused) return
      }
      // A ready/end event may have arrived while this older poll was in flight.
      if (notified) track.wake?.()
      else track.timer = window.setTimeout(() => void poll().catch(failed), data.loading ? 100 : 300)
    }
    function failed() {
      if (current.current !== track) return
      close(true)
      show(undefined)
      player.end()
      error()
    }
    track.failed = failed
    void send(track.session, {
      action: 'start',
      id: file.id,
      bytes: file.bytes,
      origin: secret ? null : remote,
      private: secret,
      offset,
      paused,
      volume: level.current,
    })
      .then(poll)
      .catch(failed)
  }
  const track = current.current
  function seek(value: number, paused = track?.paused) {
    if (!track || !status?.duration) return
    // Keep one final fraction of audio to drain so seeking to the end
    // advances naturally on play, even after pausing at the last frame.
    const offset = Math.min(value, Math.max(0, status.duration - 0.1))
    start(track.file, offset, track.save, track.end, track.error, paused, status.duration)
  }
  const gesture = useScrub(scrub, seek)
  function toggle() {
    if (!track || !status) return
    track.paused = !track.paused
    show({ ...status })
    if (track.paused) {
      track.save(track.position)
      void send(track.session, { action: 'pause', paused: true }).catch(track.failed)
    } else {
      void send(track.session, { action: 'pause', paused: false }).catch(track.failed)
      track.wake?.()
    }
  }
  useLayoutEffect(() => {
    if (!track || !status || status.loading) return
    player.publish(
      {
        position: status.position,
        duration: status.duration,
        rate: track.paused ? 0 : 1,
        subtitle: track.file.chapterTitle,
        previous: !!chapter?.previous,
        next: !!chapter?.next,
      },
      ({ action, value }) => {
        if (
          action === 'toggle' ||
          (action === 'play' && track.paused) ||
          (action === 'pause' && !track.paused)
        )
          toggle()
        if (action === 'seek') seek(value)
        if (action === 'back' || action === 'forward')
          seek(Math.max(0, status.position + (action === 'back' ? -15 : 15)))
        if (action === 'previous') chapter?.previous?.()
        if (action === 'next') chapter?.next?.()
      },
    )
  })
  const controls = track && status && (
    <div className="native-audio">
      <button
        aria-label={t(track.paused ? '播放' : '暂停')}
        title={t(track.paused ? '播放' : '暂停')}
        onClick={toggle}
        disabled={status.loading}
      >
        {track.paused ? <Play /> : <Pause />}
      </button>
      <input
        type="range"
        aria-label={t('播放进度')}
        min={0}
        max={status.duration || 1}
        step={0.1}
        disabled={!status.duration}
        value={drag ?? Math.min(status.position, status.duration)}
        {...gesture.events}
      />
      <small>
        {clock(drag ?? status.position)} {status.duration > 0 && ' / ' + clock(status.duration)}
      </small>
      <label>
        <Volume2 />
        <input
          type="range"
          min="0"
          max="1"
          step="0.01"
          aria-label={t('音量')}
          value={gain}
          onChange={(e) => {
            const v = e.target.valueAsNumber
            level.current = v
            volume(v)
            void send(track.session, { action: 'volume', volume: v }).catch(track.failed)
          }}
        />
      </label>
    </div>
  )
  return { start, controls }
}
