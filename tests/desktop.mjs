import { spawn } from 'node:child_process'
import { createInterface } from 'node:readline'

export function desktopDriver() {
  const helper = spawn('cargo', ['test', '--release', 'browser_fixture', '--', '--nocapture'], {
    cwd: 'src-tauri',
    env: { ...process.env, OMNI_BROWSER_TEST: '1' },
    stdio: ['pipe', 'pipe', 'inherit'],
  })
  const pending = []
  createInterface({ input: helper.stdout }).on('line', (line) => {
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
    return new Promise((ok, fail) => {
      pending.push({ ok, fail })
      helper.stdin.write(JSON.stringify([op, args, location]) + '\n')
    })
  }

  async function attach(p, errors, pick, save, updates) {
    await p.exposeFunction('invokeOmni', async (cmd, a) => {
      if (cmd === 'locations' || cmd === 'paired') return dispatch(cmd, a)
      if (cmd === 'check_update') return updates?.check() ?? null
      if (cmd === 'install_update' && updates) return updates.install(a.version)
      if (['server', 'audio', 'private_area', 'video_plugin', 'jav_metadata'].includes(cmd))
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
    attach,
    close: () => {
      helper.stdin.end()
      return exited
    },
  }
}
