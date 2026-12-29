import assert from 'node:assert/strict'
import { EventEmitter, once } from 'node:events'
import { spawn } from 'node:child_process'
import { createInterface } from 'node:readline'

export function desktopDriver() {
  const helper = spawn('cargo', ['test', '--release', 'browser_fixture', '--', '--nocapture'], {
    cwd: 'src-tauri',
    env: { ...process.env, OMNI_BROWSER_TEST: '1' },
    stdio: ['pipe', 'pipe', 'inherit'],
  })
  const pending = []
  const volume = new EventEmitter()
  createInterface({ input: helper.stdout }).on('line', (line) => {
    if (line.startsWith('OMNI-APFS:')) {
      const [phase, ms] = line.slice('OMNI-APFS:'.length).split(' ')
      pending[0].disk.push({ phase, ms: Number(ms) })
      return
    }
    if (!line.startsWith('OMNI:')) return
    const r = JSON.parse(line.slice(5)),
      { ok, fail } = pending.shift()
    if (r.error) fail(Error(r.error))
    else ok(r.ok)
  })
  const exited = new Promise((resolve) =>
    helper.on('exit', (n) => {
      for (const p of pending) p.fail(Error('rust driver exited ' + n))
      resolve(n)
    }),
  )
  function dispatch(op, args = {}, location = null) {
    const start = performance.now()
    const disk = []
    const result = new Promise((ok, fail) => {
      pending.push({ ok, fail, disk })
      helper.stdin.write(JSON.stringify([op, args, location]) + '\n')
    })
    if (op === 'paired' || op === 'locations')
      volume.emit(op + '/' + args.req.action, { disk, result, start })
    return result
  }

  // Disk Arbitration can spend over 10s waiting for each eject approval.
  // Account only for actual hdiutil time, never app work or a missing UI update.
  async function withVolume(action, click) {
    const event = action === 'leave' ? 'locations/leave' : 'paired/' + action
    const request = once(volume, event, { signal: AbortSignal.timeout(15000) })
    const [[{ disk, result, start }]] = await Promise.all([request, click()])
    let timer
    try {
      await Promise.race([
        result,
        new Promise((_, reject) => {
          timer = setTimeout(() => reject(Error(event + ' did not finish within 90s')), 90000)
        }),
      ])
    } finally {
      clearTimeout(timer)
    }
    const appMs = Math.round(performance.now() - start) - disk.reduce((sum, d) => sum + d.ms, 0)
    console.log(event, disk, 'app ms', appMs)
    const phases = {
      create: ['create', 'attach', 'detach'],
      restore: ['create', 'attach', 'detach'],
      open: ['attach'],
      leave: ['detach'],
    }
    assert.deepEqual(
      disk.map((d) => d.phase),
      phases[action],
    )
    assert(appMs < 15000, event + ' exceeded 15s outside hdiutil')
  }

  async function attach(p, errors, pick, save, updates) {
    await p.exposeFunction('invokeOmni', async (cmd, a) => {
      if (cmd === 'locations' || cmd === 'paired') return dispatch(cmd, a)
      if (cmd === 'check_update') return updates?.check() ?? null
      if (cmd === 'install_update' && updates) return updates.install(a.version)
      if (['server', 'audio', 'private_area', 'video_plugin', 'mcp_access', 'jav_metadata'].includes(cmd))
        return dispatch(cmd, a, a.location)
      // Browser request interception does not cover requests from the native backend.
      if (
        cmd === 'library' &&
        ((a.op === 'provider' && !['status', 'configure'].includes(a.args?.action ?? 'status')) ||
          (a.op === 'mirrors' && a.args?.action === 'test') ||
          a.op === 'enqueue')
      ) {
        errors.push('unexpected external operation ' + a.op)
        throw Error('Offline UI test')
      }
      if (cmd === 'library') return dispatch(a.op, a.args, a.location)
      if (cmd === 'thumbnail') return dispatch(cmd, a, a.location)
      if (cmd === 'plugin:dialog|open') return pick()
      if (cmd === 'plugin:dialog|save') return save()
      if (cmd === 'plugin:dialog|confirm') return true
      if (cmd === 'plugin:deep-link|get_current') return null
      if (cmd.startsWith('plugin:event|')) return 1
      throw Error('Unexpected command ' + cmd)
    })
    await p.addInitScript(() => {
      const callbacks = new Map()
      const handlers = new Map()
      window.lockPlayback = () => handlers.get('playback-lock')({ payload: null })
      window.nativeEvent = (name, payload) => handlers.get(name)({ payload })
      window.mediaCommand = (action, value = 0, ticket = window.nowPlaying.ticket) =>
        handlers.get('media-command')({ payload: { action, value, ticket } })
      window.__TAURI_INTERNALS__ = {
        invoke: async (cmd, payload) => {
          if (cmd === 'now_playing') {
            window.nowPlaying = payload.info
            return
          }
          if (cmd === 'plugin:event|listen') handlers.set(payload.event, callbacks.get(payload.handler))
          return window.invokeOmni(cmd, payload)
        },
        transformCallback: (fn) => {
          const id = callbacks.size + 1
          callbacks.set(id, fn)
          return id
        },
        unregisterCallback: () => {},
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
      }
      window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} }
    })
  }
  return {
    dispatch,
    withVolume,
    attach,
    close: () => {
      helper.stdin.end()
      return exited
    },
  }
}
