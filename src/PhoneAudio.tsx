import { useLayoutEffect, useRef, useState, type RefObject } from 'react'
import { listen } from '@tauri-apps/api/event'
import { Pause, Play } from 'lucide-react'
import { usePlace } from './api'
import { ios, mediaURL, pairedMac } from './connection'
import type { Asset } from './Hub'
import { steadyAudio, type Link, type View } from './steadyAudio'
import { useScrub } from './useScrub'

const clock = (s: number) => Math.floor(s / 60) + ':' + String(Math.floor(s % 60)).padStart(2, '0')

// The iPhone and iPad player. WebKit's own controls can stay blank when the
// connection stalls, and nothing else on the page could then play or pause.
export function usePhoneAudio(t: (s: string) => string, el: RefObject<HTMLAudioElement | null>) {
  const location = usePlace()
  const player = useRef<ReturnType<typeof steadyAudio> | undefined>(undefined)
  const keep = useRef<(position: number) => void>(() => {})
  const [view, show] = useState<View>()
  const [drag, scrub] = useState<number>()
  function stop() {
    const last = player.current?.close()
    player.current = undefined
    show(undefined)
    if (last !== undefined) keep.current(last)
  }
  useLayoutEffect(() => {
    if (!ios) return
    const link = listen<Link>('audio-link', ({ payload }) => player.current?.link(payload))
    return () => {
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
        const url = mediaURL(location, file, secret)
        return { url, play: url.split('=')[1] ?? '' }
      },
      show,
      save,
      end: finish(end),
      fail: finish(fail),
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
