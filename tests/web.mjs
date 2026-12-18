import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { randomBytes } from 'node:crypto'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import assert from 'node:assert/strict'
import { chromium } from 'playwright'

const tmp = mkdtempSync(path.join(tmpdir(), 'omni-web-'))
const token = randomBytes(32).toString('hex')
const svc = spawn(path.resolve('target/release/omni-server'), [], {
  env: {
    ...process.env,
    OMNI_BIND: '127.0.0.1:0',
    OMNI_DATA: tmp,
    OMNI_TOKEN: token,
    OMNI_TOKEN_FILE: undefined,
    OMNI_WEB: path.resolve('dist'),
  },
  stdio: ['ignore', 'pipe', 'inherit'],
})
const exit = once(svc, 'exit')
let browser
try {
  const origin = await Promise.race([
    once(svc.stdout, 'data', { signal: AbortSignal.timeout(15000) }).then(
      ([line]) => 'http://' + line.toString().trim().split(' ').at(-1),
    ),
    exit.then(() => {
      throw Error('server failed to start')
    }),
  ])
  const api = origin + '/api/v1/'
  const headers = { Authorization: 'Bearer ' + token, 'Content-Type': 'application/json' }
  const post = (op, args = {}, kind = 'rpc') =>
    fetch(api + kind, { method: 'POST', headers, body: JSON.stringify({ op, args }) })
  const rpc = async (op, args) => {
    const r = await post(op, args)
    assert.equal(r.status, 200, op)
    return r.json()
  }
  for (const endpoint of ['rpc', 'download', 'upload', 'info']) {
    const r = await fetch(api + endpoint, { method: endpoint === 'info' ? 'GET' : 'POST' })
    assert.equal(r.status, 401)
  }
  assert.equal(
    (await fetch(api + 'info', { headers: { Authorization: 'Bearer ' + token + 'x' } })).status,
    401,
  )
  assert.equal((await fetch(origin + '/library.sqlite')).status, 404)
  assert.equal((await post('inspect_legacy', { path: tmp })).status, 400)
  assert.equal((await post('import', { path: 'example.epub' })).status, 400)
  assert.equal((await post('book', { file: '../library.sqlite' }, 'download')).status, 400)
  assert.equal((await post('provider', { action: 'restore' })).status, 400)
  const { revision } = await rpc('history')
  assert.equal((await post('history', { items: [], revision: 'stale' })).status, 409)
  assert.equal((await rpc('history', { items: [], revision })).revision, revision)
  assert.deepEqual((await rpc('mirrors')).mirrors, [])
  assert.equal((await rpc('bootstrap')).works.length, 0)
  browser = await chromium.launch({ executablePath: process.env.CHROME_PATH })
  const p = await browser.newPage({ viewport: { width: 1280, height: 820 }, colorScheme: 'dark' })
  p.setDefaultTimeout(9000)
  const errors = []
  p.on('pageerror', (e) => errors.push(String(e)))
  await p.route('**/*', (route) => {
    const url = new URL(route.request().url())
    if (url.origin !== origin || url.search || url.href.includes(token)) {
      errors.push('unsafe browser request')
      return route.abort()
    }
    return route.continue()
  })
  const click = (name) => p.getByRole('button', { name, exact: true }).click()
  await p.goto(origin)
  await p.getByLabel('访问令牌').fill(token)
  await click('连接服务端')
  await p.getByText('书库为空').waitFor()
  assert.equal(await p.evaluate(() => sessionStorage.length + localStorage.length), 0)
  const picker = p.waitForEvent('filechooser')
  await click('导入图书…')
  const book = 'tests/fixtures/example.epub'
  await (await picker).setFiles(book)
  await click('核对')
  await click('确认导入')
  await p.getByText(/已导入 1/).waitFor()
  await click('完成')
  await p.locator('.ob-tile').filter({ hasText: 'Stone Roads' }).first().click()
  await click('收藏')
  await p.getByRole('button', { name: '已收藏', exact: true }).waitFor()
  const snapshot = await rpc('bootstrap')
  assert.equal(snapshot.works.length, 1)
  assert.equal(snapshot.shelf.books[snapshot.works[0].id], '1')
  assert(!JSON.stringify(snapshot).includes(tmp))
  const download = p.waitForEvent('download')
  await click('下载到设备')
  assert.deepEqual(readFileSync(await (await download).path()), readFileSync(book))
  await p.screenshot({ path: '.build/verification/web.png' })
  await click('书库连接')
  await click('退出登录')
  await p.getByLabel('访问令牌').waitFor()
  assert.equal(await p.getByLabel('访问令牌').inputValue(), '')
  assert.deepEqual(errors, [])
  console.log('PASS Web authentication, isolation, shared state, EPUB upload/download, logout')
} finally {
  await browser?.close()
  svc.kill('SIGINT')
  await exit
  rmSync(tmp, { recursive: true, force: true })
}
