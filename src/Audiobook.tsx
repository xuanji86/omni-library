import { useTransport } from './Playback'
import { useLayoutEffect, useRef, useState } from 'react'
import { useNativeAudio } from './NativeAudio'
import { CirclePlay, SkipBack, SkipForward, Volume2 } from 'lucide-react'
import { useApi, size } from './api'
import { desktop, ios, stream } from './connection'
import { usePhoneAudio } from './PhoneAudio'
import type { Asset, Item } from './Hub'

// Persist in event order even across a quick close and reopen of the inspector.

let grants = Promise.resolve()
const clock = (seconds: number) => Math.floor(seconds / 60) + ':' + String(seconds % 60).padStart(2, '0')
type Props = {
  book: Item
  file: Asset
  t: (key: string) => string
  select: (id: string) => void
  change: (id: string, position: number, next?: string, finished?: boolean) => void
  notify: (text: string) => void
}

export function Audiobook({ book, file, t, select, change, notify }: Props) {
  const api = useApi()
  const transport = useTransport()
  const latest = useRef({ select, change, notify })
  latest.current = { select, change, notify }
  const [playing, now] = useState<Asset>()
  const player = useRef<HTMLAudioElement>(null)
  const running = useRef<Asset | undefined>(undefined)
  const generation = useRef(0)
  const lastPosition = useRef(-1)
  const lost = useRef(false)
  const [active, activate] = useState(false)
  const [error, fail] = useState('')
  if (playing) file = book.assets.find((a) => a.id === playing.id) ?? playing
  const chapters = book.assets.filter((a, i, files) => i === 0 || a.chapter !== files[i - 1].chapter)
  const index = chapters.findIndex((c) => c.chapter === file.chapter)
  const title = (a: Asset) =>
    a.chapterTitle?.trim() ||
    a.label?.trim() ||
    (a.chapterNumber == null ? book.title : t('章节') + ' ' + a.chapterNumber)
  const currentTitle = title(file)
  const navigation = {
    previous: index > 0 ? () => start(chapters[index - 1]) : undefined,
    next: index + 1 < chapters.length ? () => start(chapters[index + 1]) : undefined,
  }
  const native = useNativeAudio(t, false, navigation)
  const steady = usePhoneAudio(t, player)
  useLayoutEffect(() => {
    if (!ios || !active) return
    const audio = (navigator as Navigator & { audioSession?: { type: string } }).audioSession
    if (!audio) return
    const original = audio.type
    audio.type = 'playback'
    return () => {
      audio.type = original
    }
  }, [active])
  useLayoutEffect(() => {
    if (active && player.current)
      transport.chapter(player.current, currentTitle, navigation.previous, navigation.next)
  }, [active, file.id, currentTitle, index, chapters.length, book.title, book.creator, transport.secret])
  lost.current = !!steady.trouble
  const versions = book.assets.filter((a) => a.chapter === file.chapter)
  const list = useRef<HTMLDivElement>(null)
  const [filter, search] = useState('')
  const visible = chapters.filter((c) =>
    [c.chapterNumber, title(c)].join(' ').toLowerCase().includes(filter.toLowerCase().trim()),
  )
  useLayoutEffect(() => {
    const el = list.current?.querySelector<HTMLButtonElement>('[aria-current=step]')
    if (el && list.current) {
      const box = list.current.getBoundingClientRect()
      const row = el.getBoundingClientRect()
      if (row.bottom > box.bottom || row.top < box.top)
        list.current.scrollTop += row.top - box.top - box.height / 2 + row.height / 2
    }
  }, [file.chapter, filter])

  function save(a: Asset, second: number, next?: string, finished = false) {
    if (!Number.isFinite(second)) return
    const position = Math.max(0, Math.floor(second))
    if (lastPosition.current === position && !next && !finished) return
    lastPosition.current = position
    latest.current.change(a.id, position, next, finished)
    void transport
      .save(async () => {
        await api('media', { action: 'progress', shelf: book.library, id: a.id, position, next, finished })
      })
      .catch((e) => {
        // The player already says that the connection is down, and saves again after.
        if (!lost.current) notify(String(e))
      })
  }
  function snapshot() {
    const el = player.current
    if (el && running.current && el.readyState > 0 && !el.ended && !el.seeking)
      save(running.current, el.currentTime)
  }
  useLayoutEffect(() => {
    const el = player.current!
    window.addEventListener('pagehide', snapshot)
    return () => {
      window.removeEventListener('pagehide', snapshot)
      snapshot()
      generation.current++
      running.current = undefined
      el?.pause()
      el?.removeAttribute('src')
      el?.load()
    }
  }, [])

  // Keep one audio element alive for the entire book so the user's playback
  // gesture carries across chapters. Ignore stale grants after a rapid switch.
  function start(a: Asset, offset = a.position, automatic = false) {
    const el = player.current!
    const ticket = ++generation.current
    if (!automatic) snapshot()
    running.current = undefined
    el?.pause()
    lastPosition.current = -1
    now(a)
    latest.current.select(a.id)
    if (ios || !desktop) transport.start()
    activate(true)
    fail('')
    function failed() {
      if (ticket !== generation.current) return
      running.current = undefined
      fail(t('章节无法播放，请检查文件位置或音频格式。'))
      transport.end()
      activate(false)
    }
    function ended() {
      if (ticket !== generation.current) return
      running.current = undefined
      const i = chapters.findIndex((c) => c.chapter === a.chapter)
      const following = chapters[i + 1]
      save(a, 0, following?.id, !following)
      if (following) start(following, 0, true)
      else {
        transport.end()
        now(undefined)
        activate(false)
      }
    }
    function load(url: string) {
      if (ticket !== generation.current) return
      el.onloadedmetadata = () => {
        if (ticket !== generation.current) return
        if (offset > 0 && offset < el.duration) el.currentTime = offset
        running.current = a
      }
      el.onplaying = () => {
        if (ticket === generation.current && running.current === a) save(a, el.currentTime)
      }
      el.onerror = failed
      el.onended = () => {
        if (el.ended && running.current === a) ended()
      }
      el.src = url
      void el.play().catch(() => {
        if (ticket === generation.current && !el.error) fail(t('请点击播放控件继续收听。'))
      })
    }
    if (ios) {
      steady.start(a, offset, transport.secret, (value) => save(a, value), ended, failed)
      lastPosition.current = -1
    } else if (desktop) {
      native.start(a, offset, (value) => save(a, value), ended, failed)
      lastPosition.current = -1
    } else {
      grants = grants
        .then(async () => {
          if (ticket === generation.current) load(await stream(a.id))
        })
        .catch((e) => {
          if (ticket === generation.current) {
            fail(String(e))
            transport.end()
            activate(false)
          }
        })
    }
  }
  const play = () => (book.finished ? start(chapters[0], 0) : start(file))
  return (
    <section className="ab-book">
      <div className="ab-player" data-active={active || undefined}>
        <small>
          {t('当前章节')} · {index + 1} / {chapters.length}
        </small>
        <h3 aria-live="polite">{currentTitle}</h3>
        {versions.length > 1 && (
          <select
            aria-label={t('本章版本')}
            value={file.id}
            onChange={(e) => start(versions.find((a) => a.id === e.target.value)!)}
          >
            {versions.map((a, i) => (
              <option key={a.id} value={a.id}>
                {a.label || 'v' + (i + 1)} · {a.ext.toUpperCase()} · {size(a.bytes)}
              </option>
            ))}
          </select>
        )}
        <div className="line">
          <button
            title={t('上一章')}
            aria-label={t('上一章')}
            disabled={!navigation.previous}
            onClick={navigation.previous}
          >
            <SkipBack />
          </button>
          {desktop && !ios ? native.controls : steady.controls}
          {(!desktop || ios) && (
            <audio
              ref={player}
              style={{ display: active && !ios ? 'block' : 'none' }}
              controls={!ios}
              preload="metadata"
              aria-label={currentTitle}
              onPause={snapshot}
              onSeeked={snapshot}
              onTimeUpdate={(e) => {
                if (Math.abs(e.currentTarget.currentTime - lastPosition.current) >= 5) snapshot()
              }}
            />
          )}
          {!active && (
            <button className="primary grow" onClick={play}>
              <CirclePlay />
              {book.finished
                ? t('从头再听')
                : file.position
                  ? t('继续收听') + ' · ' + clock(file.position)
                  : t('开始收听')}
            </button>
          )}
          <button
            title={t('下一章')}
            aria-label={t('下一章')}
            disabled={!navigation.next}
            onClick={navigation.next}
          >
            <SkipForward />
          </button>
        </div>
        {steady.trouble}
        {error && <p role="alert">{error}</p>}
      </div>
      <div className="between ab-head">
        <b>
          {t('章节列表')} · {chapters.length}
        </b>
        <input
          type="search"
          placeholder={t('搜索章节')}
          aria-label={t('搜索章节')}
          value={filter}
          onChange={(e) => search(e.target.value)}
        />
      </div>
      <div className="ab-chapters" ref={list}>
        {visible.map((c) => (
          <button
            key={c.chapter}
            className="mh-track"
            aria-current={c.chapter === file.chapter ? 'step' : undefined}
            onClick={() => start(c.chapter === file.chapter ? file : c)}
          >
            <span>{String(c.chapterNumber).padStart(2, '0')}</span>
            <b>{title(c)}</b>
            {c.chapter === file.chapter ? (
              <Volume2 />
            ) : c.position > 0 ? (
              <small>{clock(c.position)}</small>
            ) : null}
          </button>
        ))}
        {!visible.length && <p>{t('没有匹配结果')}</p>}
      </div>
    </section>
  )
}
