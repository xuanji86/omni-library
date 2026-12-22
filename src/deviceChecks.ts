// Display each answer as it arrives. Bound work even when many Macs are offline.
export async function deviceChecks<T>(
  ids: string[],
  current: () => boolean,
  check: (id: string) => Promise<T>,
  update: (id: string, result: T | null) => void,
) {
  const queue = ids.values()
  async function worker() {
    for (const id of queue) {
      if (!current()) return
      const value = await check(id).catch(() => null)
      if (current()) update(id, value)
    }
  }
  await Promise.all(Array.from({ length: Math.min(4, ids.length) }, worker))
}
