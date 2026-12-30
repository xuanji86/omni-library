// Keep WebKit's media element as the only source of playback state and time.
// Register commands once it starts: on iOS the first play installs defaults
// that can otherwise replace the car's next/previous chapter controls.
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
    set('pause', () => {
      if (free('pausecommand')) audio.pause()
    })
    set('seekto', ({ seekTime }) => {
      if (seekTime == null || !Number.isFinite(seekTime) || !Number.isFinite(audio.duration)) return
      if (free('seekcommand', seekTime)) audio.currentTime = Math.max(0, Math.min(seekTime, audio.duration))
    })
  }
  if (audio.readyState < HTMLMediaElement.HAVE_CURRENT_DATA)
    audio.addEventListener('playing', bind, { once: true })
  else bind()
  return () => {
    active = false
    audio.removeEventListener('playing', bind)
    bind()
    session.metadata = null
  }
}
