import { desktopDriver } from './desktop.mjs'
import { spawn, spawnSync } from 'node:child_process'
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
    OMNI_DATA: path.join(tmp, 'data'),
    OMNI_TOKEN: token,
    OMNI_TOKEN_FILE: undefined,
    OMNI_WEB: path.resolve('dist'),
  },
  stdio: ['ignore', 'pipe', 'inherit'],
})
const exit = once(svc, 'exit')
let browser, driver
try {
  const origin = await Promise.race([
    once(svc.stdout, 'data', { signal: AbortSignal.timeout(15000) }).then(
      ([line]) => 'http://' + line.toString().trim().split(' ').at(-1),
    ),
    exit.then(() => {
      throw Error('server failed to start')
    }),
  ])
  for (const [dir, key, reason] of [
    ['data', token, 'already in use'],
    ['', 'short', 'OMNI_TOKEN'],
    ['', token, 'separate server data directory'],
  ]) {
    const bad = spawnSync(path.resolve('target/release/omni-server'), [], {
      timeout: 5000,
      encoding: 'utf8',
      env: {
        ...process.env,
        OMNI_DATA: path.join(tmp, dir),
        OMNI_WEB: path.resolve('dist'),
        OMNI_TOKEN: key,
        OMNI_TOKEN_FILE: undefined,
        OMNI_BIND: '127.0.0.1:0',
      },
    })
    assert.equal(bad.status, 1)
    assert(bad.stderr.includes(reason))
    assert(!bad.stderr.includes(token))
  }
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
  const config = await post('preferences_export', {}, 'download')
  assert.equal(config.status, 200)
  assert(!Object.hasOwn((await config.json()).values, 'directory'))
  assert.equal((await post('catalog', {}, 'download')).status, 200)
  assert.deepEqual((await (await post('mirrors', {}, 'download')).json()).sources, [])
  const { revision } = await rpc('history')
  assert.equal((await post('history', { items: [], revision: 'stale' })).status, 409)
  assert.equal((await rpc('history', { items: [], revision })).revision, revision)
  assert.deepEqual((await rpc('mirrors')).mirrors, [])
  assert.equal((await rpc('bootstrap')).works.length, 0)
  // Build the documented example as a user would, then exercise the real importer.
  const example = path.join(tmp, '示例 书目.omnicatalog')
  const generate = () =>
    spawnSync('python3', ['docs/catalog/make_catalog.py', 'docs/catalog/books.csv', example], {
      encoding: 'utf8',
    })
  const built = generate()
  assert.equal(built.status, 0, built.stderr)
  const bytes = readFileSync(example)
  assert.notEqual(generate().status, 0, 'must not replace a pre-existing package')
  assert.deepEqual(readFileSync(example), bytes)
  const form = new FormData()
  form.append('request', JSON.stringify({ op: 'catalog', args: { action: 'install' } }))
  form.append('file', new Blob([bytes]), 'sample.omnicatalog')
  const install = await fetch(api + 'upload', {
    method: 'POST',
    headers: { Authorization: headers.Authorization },
    body: form,
  })
  assert.equal(install.status, 200, await install.text())
  const books = (await rpc('bootstrap')).works
  assert.deepEqual(books.map((w) => w.title).sort(), ['Islands at Dawn', '山河手记'])
  assert(books.every((w) => w.nfiles === 0 && !w.local.length))
  await rpc('catalog', { action: 'rollback' })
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
  await click('上传图书…')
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
  // Exercise the desktop Rust HTTP client through the actual React switch.
  // Only the native window, file choosers and IPC transport are replaced.
  driver = desktopDriver()
  const desktop = await browser.newPage({ viewport: { width: 1280, height: 820 } })
  desktop.setDefaultTimeout(15000)
  const localCopy = path.join(tmp, 'copy.epub')
  const pick = () => [path.resolve('tests/fixtures/note.pdf')]
  await driver.attach(desktop, errors, pick, () => localCopy)
  desktop.on('pageerror', (e) => errors.push(String(e)))
  await desktop.goto(origin)
  await desktop.getByText('书库为空').waitFor()
  const press = (name) => desktop.getByRole('button', { name, exact: true }).click()
  await press('书库连接')
  await desktop.getByLabel('服务端地址').fill(origin)
  await desktop.getByLabel('访问令牌').fill(token)
  await press('连接服务端')
  await desktop.locator('.ob-tile').filter({ hasText: 'Stone Roads' }).first().click()
  await press('已收藏')
  await desktop.getByRole('button', { name: '收藏', exact: true }).waitFor()
  await click('刷新书库')
  await p.getByRole('button', { name: '收藏', exact: true }).waitFor()
  await press('下载到设备')
  const bridge = (kind, req) => driver.dispatch('server', { kind, req })
  // A second download to the same path must not overwrite the first copy.
  await press('上传图书')
  await press('核对')
  await desktop.locator('dialog').getByLabel('版本语言').selectOption({ label: '英语' })
  await press('确认导入')
  await desktop.getByText(/已导入 1/).waitFor()
  await press('完成')
  assert.deepEqual(readFileSync(localCopy), readFileSync(book))
  await assert.rejects(
    bridge('download', { address: origin, local: localCopy, call: { op: 'preferences_export', args: {} } }),
    /无法保存/,
  )
  assert.deepEqual(readFileSync(localCopy), readFileSync(book))
  assert.equal((await rpc('bootstrap')).works.length, 2)
  assert.equal((await driver.dispatch('bootstrap')).works.length, 0)
  await press('书库连接')
  await press('断开并返回本机书库')
  await desktop.getByText('书库为空').waitFor()
  await assert.rejects(bridge('rpc', { address: origin, call: { op: 'bootstrap', args: {} } }), /断开/)
  await click('书库连接')
  await click('退出登录')
  await p.getByLabel('访问令牌').waitFor()
  assert.equal(await p.getByLabel('访问令牌').inputValue(), '')
  assert.deepEqual(errors, [])
  console.log(
    'PASS Web authentication, isolation, shared state, desktop Rust bridge, EPUB/PDF transfers, no-clobber, disconnect and logout',
  )
} finally {
  await browser?.close()
  if (driver) assert.equal(await driver.close(), 0)
  svc.kill('SIGINT')
  await exit
  rmSync(tmp, { recursive: true, force: true })
}
