// Keep WebKit's media element as the only source of playback state and time.
// Accept pause even while the next chapter loads. Rebind on first play because
// iOS installs defaults that can replace the car's next/previous controls.
export function chapterSession(
  audio: HTMLAudioElement,
  metadata: MediaMetadataInit,
  previous?: () => void,
  next?: () => void,
) {
  const session = navigator.mediaSession
  if (!session || typeof MediaMetadata === 'undefined') return
  session.metadata = new MediaMetadata(metadata)
  let active = true
  function set(action: MediaSessionAction, handler?: MediaSessionActionHandler) {
    const run = (e: MediaSessionActionDetails) => {
      if (active) handler?.(e)
    }
    try {
      session.setActionHandler(action, active && handler ? run : null)
    } catch {
      // Older WebViews support only a subset of media commands.
    }
  }
  function bind() {
    set('previoustrack', previous)
    set('nexttrack', next)
    // The iPhone player takes over (steadyAudio): an element that waits for the
    // network is paused already, and one that seeks must not play yet.
    const free = (command: string, detail?: number) =>
      audio.dispatchEvent(new CustomEvent(command, { cancelable: true, detail }))
    set('play', () => {
      if (free('playcommand')) void audio.play().catch(() => {})
    })
    const pause = () => {
      if (free('pausecommand')) audio.pause()
    }
    set('pause', pause)
    set('stop', pause)
    set('seekto', ({ seekTime }) => {
      if (seekTime == null || !Number.isFinite(seekTime) || !Number.isFinite(audio.duration)) return
      if (free('seekcommand', seekTime)) audio.currentTime = Math.max(0, Math.min(seekTime, audio.duration))
    })
  }
  bind()
  if (audio.readyState < HTMLMediaElement.HAVE_CURRENT_DATA)
    audio.addEventListener('playing', bind, { once: true })
  return () => {
    active = false
    audio.removeEventListener('playing', bind)
    bind()
    session.metadata = null
  }
}
