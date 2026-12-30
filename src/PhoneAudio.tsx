import { useLayoutEffect, useRef, useState, type RefObject } from 'react'
import { listen } from '@tauri-apps/api/event'
import { Airplay, Pause, Play } from 'lucide-react'
import { usePlace } from './api'
import { ios, mediaURL, pairedMac } from './connection'
import type { Asset } from './Hub'
import { steadyAudio, type Link, type View } from './steadyAudio'
import { useScrub } from './useScrub'

const clock = (s: number) => Math.floor(s / 60) + ':' + String(Math.floor(s % 60)).padStart(2, '0')

// iOS suspends a page that makes no sound, and then nobody hears the network
// come back. Silence keeps it awake while the chapter waits.
let silence: HTMLAudioElement | undefined
function wait(on: boolean) {
  if (!on) return silence?.pause()
  if (!silence) {
    const rate = 8000
    const bytes = new Uint8Array(44 + rate * 10).fill(128)
    const head = new DataView(bytes.buffer)
    const text = (at: number, s: string) => bytes.set(new TextEncoder().encode(s), at)
    text(0, 'RIFF')
    head.setUint32(4, bytes.length - 8, true)
    text(8, 'WAVEfmt ')
    head.setUint32(16, 16, true)
    head.setUint16(20, 1, true)
    head.setUint16(22, 1, true)
    head.setUint32(24, rate, true)
    head.setUint32(28, rate, true)
    head.setUint16(32, 1, true)
    head.setUint16(34, 8, true)
    text(36, 'data')
    head.setUint32(40, bytes.length - 44, true)
    silence = new Audio(URL.createObjectURL(new Blob([bytes], { type: 'audio/wav' })))
    // The loop attribute stops for good after the first round in iOS 27.
    silence.ontimeupdate = () => {
      if (silence!.currentTime > 5) silence!.currentTime = 0
    }
  }
  void silence.play().catch(() => {})
}
type AirPlay = HTMLAudioElement & { webkitShowPlaybackTargetPicker?: () => void }

// The iPhone and iPad player. WebKit's own controls can stay blank when the
// connection stalls, and nothing else on the page could then play or pause.
export function usePhoneAudio(t: (s: string) => string, el: RefObject<HTMLAudioElement | null>) {
  const location = usePlace()
  const player = useRef<ReturnType<typeof steadyAudio> | undefined>(undefined)
  const keep = useRef<(position: number) => void>(() => {})
  const [view, show] = useState<View>()
  const [drag, scrub] = useState<number>()
  const [rate, setRate] = useState(1)
  const [speakers, find] = useState(false)
  function stop() {
    const last = player.current?.close()
    player.current = undefined
    show(undefined)
    if (last !== undefined) keep.current(last)
  }
  useLayoutEffect(() => {
    if (!ios) return
    const link = listen<Link>('audio-link', ({ payload }) => player.current?.link(payload))
    const audio = el.current!
    const targets = (e: Event) => find((e as Event & { availability?: string }).availability === 'available')
    audio.addEventListener('webkitplaybacktargetavailabilitychanged', targets)
    return () => {
      audio.removeEventListener('webkitplaybacktargetavailabilitychanged', targets)
      stop()
      void link.then((off) => off())
    }
  }, [])
  function start(
    file: Asset,
    offset: number,
    secret: boolean,
    save: (position: number) => void,
    end: () => void,
    fail: () => void,
  ) {
    stop()
    gesture.reset()
    keep.current = save
    const finish = (then: () => void) => () => {
      player.current?.close()
      player.current = undefined
      show(undefined)
      then()
    }
    player.current = steadyAudio(el.current!, {
      offset,
      open: () => {
        const url = mediaURL(location, file, secret, true)
        return { url, play: url.split('=')[1] ?? '' }
      },
      show,
      save,
      end: finish(end),
      fail: finish(fail),
      wait,
      held: gesture.active,
    })
  }
  const gesture = useScrub(scrub, (value) => player.current?.seek(value))
  const idle = view?.phase === 'paused'
  const controls = view && (
    <div className="native-audio">
      <button
        aria-label={t(idle ? '播放' : '暂停')}
        title={t(idle ? '播放' : '暂停')}
        onClick={() => player.current?.toggle()}
      >
        {idle ? <Play /> : <Pause />}
      </button>
      <input
        type="range"
        aria-label={t('播放进度')}
        min={0}
        max={view.duration || 1}
        step={0.1}
        disabled={!view.duration}
        value={drag ?? Math.min(view.position, view.duration)}
        {...gesture.events}
      />
      <small>
        {clock(drag ?? view.position)}
        {view.duration > 0 && ' / ' + clock(view.duration)}
      </small>
      <div className="phone-tools">
        {speakers && (
          <button
            aria-label={t('隔空播放')}
            title={t('隔空播放')}
            onClick={() => (el.current as AirPlay).webkitShowPlaybackTargetPicker?.()}
          >
            <Airplay />
          </button>
        )}
        <select
          aria-label={t('倍速')}
          value={rate}
          onChange={(e) => {
            const value = Number(e.target.value)
            setRate(value)
            // The default carries over to the next chapter.
            el.current!.defaultPlaybackRate = el.current!.playbackRate = value
          }}
        >
          {[0.5, 0.75, 1, 1.25, 1.5, 1.75, 2].map((v) => (
            <option key={v} value={v}>
              {v}×
            </option>
          ))}
        </select>
      </div>
    </div>
  )
  const trouble = view?.phase === 'lost' && (
    <p role="status" className="ab-lost">
      {t(
        !view.dead
          ? '连接中断，正在重连…'
          : pairedMac
            ? '无法连接 Mac，请检查共享和 Tailscale。'
            : '无法连接服务端，请检查网络。',
      )}
      <button onClick={() => player.current?.retry()}>{t('重试')}</button>
    </p>
  )
  return { start, controls, trouble }
}
