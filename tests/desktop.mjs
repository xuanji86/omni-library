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
  function dispatch(op, args = {}) {
    return new Promise((ok, fail) => {
      pending.push({ ok, fail })
      helper.stdin.write(JSON.stringify([op, args]) + '\n')
    })
  }

  async function attach(p, errors, pick, save, updates) {
    await p.exposeFunction('invokeOmni', async (cmd, a) => {
      if (cmd === 'check_update') return updates?.check() ?? null
      if (cmd === 'install_update' && updates) return updates.install(a.version)
      if (cmd === 'server') return dispatch(cmd, a)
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
      if (cmd === 'library') return dispatch(a.op, a.args)
      if (cmd === 'thumbnail') return dispatch(cmd, a)
      if (cmd === 'plugin:dialog|open') return pick()
      if (cmd === 'plugin:dialog|save') return save()
      if (cmd === 'plugin:dialog|confirm') return true
      if (cmd === 'plugin:deep-link|get_current') return null
      if (cmd.startsWith('plugin:event|')) return 1
      throw Error('Unexpected command ' + cmd)
    })
    await p.addInitScript(() => {
      window.__TAURI_INTERNALS__ = {
        invoke: window.invokeOmni,
        transformCallback: () => 42,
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
