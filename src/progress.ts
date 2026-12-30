// Listening progress outlives an outage. Writes go out one at a time and in
// order. One that could not reach the Mac or server is sent again until it
// does, so a finished book or minutes heard from memory are not lost.
// lazy: kept in memory only, save it on the device if the app gets closed while offline.
type Write = { key: string; plain: boolean; send: () => Promise<unknown>; refused: (e: unknown) => void }

/** The request may work later. Everything else is an answer, and asking again changes nothing. */
export const unreachable = (e: unknown) =>
  (e instanceof Error && ['TypeError', 'TimeoutError', 'AbortError'].includes(e.name)) ||
  /无法连接|传输中断|\(50[234]\)/.test(String(e))

export function progressLog(later: (run: () => void) => void = (run) => void setTimeout(run, 5000)) {
  const queue: Write[] = []
  let sending: Write | undefined
  let running: Promise<void> | undefined
  let asleep = false
  async function drain() {
    while ((sending = queue[0])) {
      try {
        await sending.send()
      } catch (e) {
        if (unreachable(e)) {
          sending = undefined
          if (!asleep) later(() => ((asleep = false), void flush()))
          asleep = true
          return
        }
        sending.refused(e)
      }
      queue.shift()
    }
  }
  const flush = () => (running ??= drain().finally(() => (running = undefined)))
  /** Resolves when this write was tried, whether or not it got through. */
  return (write: Write) => {
    const last = queue.at(-1)
    // Of plain positions in one chapter only the latest counts.
    if (last && last !== sending && last.plain && last.key === write.key) queue[queue.length - 1] = write
    else queue.push(write)
    return flush()
  }
}
