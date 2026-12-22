import { createContext, useContext, useLayoutEffect, useRef, type ReactNode } from 'react'
import { createRoot } from 'react-dom/client'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { PlaceContext, usePlace } from './api'
import { desktop, ios } from './connection'
import { chapterSession } from './chapterSession'
import './playback.css'

type Command = { ticket: string; action: string; value: number }
type Info = {
  position: number
  duration: number
  rate: number
  subtitle?: string
  previous?: boolean
  next?: boolean
  video?: boolean
}
const mac = desktop && !ios && /Mac/.test(navigator.platform)
export const PlaybackPlace = createContext('')
const Context = createContext<Transport | null>(null)
let owner: Transport | undefined
const announce = (info: object | null) => {
  if (mac) void invoke('now_playing', { info }).catch(() => {})
}
export async function stopPlayback() {
  const previous = owner
  if (!previous) return
  previous.stop()
  await Promise.resolve()
  await previous.pending.catch(() => {})
}
export const stopItems = async (place: string, ids: string[]) => {
  if (owner && owner.place === place && ids.includes(owner.work)) await stopPlayback()
}
export const playingAt = (session: string) => owner?.session === session
export const useTransport = () => useContext(Context)!
if (mac) {
  void listen<Command>('media-command', ({ payload: e }) => {
    if (owner?.ticket !== e.ticket) return
    if (e.action === 'stop') stopPlayback()
    else owner?.command?.(e)
  }).catch(() => {})
  void listen('playback-lock', stopPlayback).catch(() => {})
}
window.addEventListener('omni-stop', () => void stopPlayback())

// The detail panel lends the transport a display slot. Navigation moves its
// existing DOM (including the media element) without remounting the decoder.
class Transport {
  node = document.createElement('div')
  root = createRoot(this.node)
  ticket = ''
  clearChapter?: () => void
  command?: (e: Command) => void
  attached = false
  revision = 0
  children: ReactNode
  title = ''
  artist = ''
  secret = false
  dock = document.createElement('aside')
  label = document.createElement('strong')
  last = ''
  pending = Promise.resolve()
  constructor(
    readonly key: string,
    readonly session: string,
    readonly place: string,
    readonly work: string,
  ) {
    this.node.className = 'playback-content'
    this.dock.className = 'playback-dock'
    const close = document.createElement('button')
    close.setAttribute('aria-label', document.documentElement.lang === 'en' ? 'Stop playback' : '停止播放')
    close.textContent = '×'
    close.onclick = () => this.stop()
    this.dock.append(this.label, close)
  }
  render() {
    this.root.render(
      <PlaceContext.Provider value={this.session}>
        <Context.Provider key={this.revision} value={this}>
          {this.children}
        </Context.Provider>
      </PlaceContext.Provider>,
    )
  }
  start() {
    if (owner !== this) {
      stopPlayback()
      owner = this
    }
    this.command = undefined
    this.ticket = mac ? crypto.randomUUID() : 'local'
    this.last = ''
    this.label.textContent = this.title
  }
  chapter(audio: HTMLAudioElement, title: string, previous?: () => void, next?: () => void) {
    if (owner !== this) return
    this.clearChapter?.()
    this.clearChapter = chapterSession(
      audio,
      this.secret ? { title: 'Omni Library' } : { title, artist: this.title, album: this.artist },
      previous,
      next,
    )
  }
  save(write: () => Promise<void>) {
    this.pending = this.pending.then(write, write)
    return this.pending
  }
  publish(info: Info, fn: (e: Command) => void) {
    if (owner !== this) return
    this.command = fn
    if (!mac) return
    const title = this.secret ? 'Omni Library' : info.subtitle || this.title
    const artist = this.secret ? '' : info.subtitle ? this.title : this.artist
    const { duration, position, rate, video, previous, next } = info
    const stamp = JSON.stringify([title, artist, duration, Math.floor(position), rate, previous, next])
    if (this.last === stamp) return
    this.last = stamp
    announce({ ticket: this.ticket, title, artist, duration, position, rate, previous, next, video })
  }
  end() {
    if (owner !== this) return
    owner = undefined
    this.clearChapter?.()
    this.clearChapter = undefined
    this.command = undefined
    announce(null)
    if (!this.attached) this.dispose()
  }
  stop() {
    this.end()
    if (this.attached) {
      this.revision++
      this.render()
    }
  }
  dispose() {
    queueMicrotask(() => {
      if (this.attached || owner === this) return
      this.dock.remove()
      this.root.unmount()
      this.release()
    })
  }
  release() {
    if (!this.ticket || !desktop || this.session === 'remote') return
    void this.pending
      .catch(() => {})
      .finally(() => {
        if (!playingAt(this.session))
          void invoke('locations', { req: { action: 'releasePlayback', session: this.session } }).catch(
            () => {},
          )
      })
  }
  move(parent: HTMLElement) {
    const media = this.node.querySelector('video,audio') as HTMLMediaElement | null
    const resume = media && !media.paused && !media.ended
    if (
      this.node.isConnected &&
      parent.isConnected &&
      'moveBefore' in parent &&
      typeof parent.moveBefore === 'function'
    )
      parent.moveBefore(this.node, null)
    else parent.append(this.node)
    if (resume && media.paused) void media.play().catch(() => {})
  }
}
export function PlaybackSlot({
  id,
  work = id,
  title,
  artist = '',
  secret = false,
  children,
}: {
  id: string
  work?: string
  title: string
  artist?: string
  secret?: boolean
  children: ReactNode
}) {
  const place = useContext(PlaybackPlace),
    session = usePlace()
  const key = JSON.stringify([place, id])
  const slot = useRef<HTMLDivElement>(null),
    entry = useRef<Transport | null>(null)
  useLayoutEffect(() => {
    const item = owner?.key === key ? owner : new Transport(key, session, place, work)
    entry.current = item
    item.attached = true
    item.move(slot.current!)
    item.dock.remove()
    return () => {
      item.attached = false
      if (item === owner) {
        document.body.append(item.dock)
        item.move(item.dock)
      } else item.dispose()
    }
  }, [key, session])
  useLayoutEffect(() => {
    const item = entry.current!
    item.title = title
    item.artist = artist
    item.secret = secret
    item.children = children
    item.render()
  })
  return <div style={{ display: 'contents' }} ref={slot} />
}
