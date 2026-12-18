import { chromium } from 'playwright'
import { spawn } from 'node:child_process'
import { createInterface } from 'node:readline'
import path from 'node:path'
import fs from 'node:fs'
import os from 'node:os'
import assert from 'node:assert/strict'
import { preview } from 'vite'
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'omni-test-')),
  book = path.join(tmp, 'example.epub'),
  pdf = path.join(tmp, 'note.pdf')
const out = path.resolve('.build/verification')
fs.mkdirSync(out, { recursive: true })
for (const name of ['example.epub', 'note.pdf', 'test.stcatalog']) {
  fs.copyFileSync(path.join('tests/fixtures', name), path.join(tmp, name))
}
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
const server = await preview({ preview: { host: '127.0.0.1', port: 0, open: false } })
const origin = 'http://127.0.0.1:' + server.httpServer.address().port
const b = await chromium.launch({ executablePath: process.env.CHROME_PATH })
const p = await b.newPage({ viewport: { width: 1440, height: 920 }, colorScheme: 'dark' })
p.setDefaultTimeout(8000)
const errors = []
p.on('pageerror', (e) => {
  console.error(e)
  errors.push(e.message)
})
p.on('console', (m) => {
  if (m.type() === 'error') console.error(m.text().slice(0, 200))
})
await p.route('**/*', (r) => {
  if (new URL(r.request().url()).origin !== origin) {
    errors.push('external request')
    return r.abort()
  }
  return r.continue()
})
let picked
await p.exposeFunction('invokeOmni', async (cmd, a) => {
  if (cmd === 'server' && a.kind === 'status') return null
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
  if (cmd === 'plugin:dialog|open') return picked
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
const btn = (name) => p.getByRole('button', { name, exact: typeof name === 'string' })
const click = (name) => btn(name).click()
const snap = (name) => p.screenshot({ path: path.join(out, name + '.png') })
const dialog = p.locator('dialog')
const hidden = () => dialog.waitFor({ state: 'hidden' })
try {
  const s = await dispatch('bootstrap')
  assert(s.empty)
  await p.goto(origin)
  await p.getByText('书库为空').waitFor()
  await snap('empty')
  await click('手动导入…')
  await p.getByLabel('书名', { exact: true }).fill('田野日记')
  await p.getByLabel('系列', { exact: true }).fill('自然观察')
  await p.getByLabel('版本语言', { exact: true }).selectOption('chi')
  await p.getByLabel('作品年份', { exact: true }).fill('2026')
  await click('确认导入')
  await hidden()
  await p.locator('article h2').getByText('田野日记').waitFor()
  await click('收藏')
  await btn('已收藏').waitFor()
  await p.getByLabel('阅读状态').selectOption('reading')
  await p.locator('article [title="关闭详情"]').click()
  for (const file of [book, pdf]) {
    picked = [file]
    await click('本地导入')
    await click('核对')
    if (file === pdf) {
      // The test PDF has no text or language tags. Require a choice.
      assert(await btn('确认导入').isDisabled())
      await dialog.getByLabel('版本语言').selectOption({ label: '英语' })
    }
    await click('确认导入')
    await p.getByText(/已导入 1/).waitFor()
    await click('完成')
    await hidden()
  }
  const after = await dispatch('bootstrap')
  assert.equal(after.works.length, 3)
  assert.equal(after.works.filter((w) => w.local.length).length, 2)
  assert.equal(after.shelf.reading['900001'], 'reading')
  assert.equal(after.shelf.books['900001'], '1')
  const tile = p.locator('.ob-tile').filter({ hasText: 'Stone Roads' }).first()
  await tile.click()
  await p.getByLabel('管理版本').click()
  await click('移入回收站')
  await p.locator('.inspector .local').waitFor({ state: 'hidden' })
  await click(/^书库回收站/)
  await click('恢复')
  await p.getByText('回收站为空').waitFor()
  await click('完成')
  await click('书库设置')
  await snap('settings')
  const host = dialog.getByLabel('服务域名', { exact: true })
  const enable = dialog.getByLabel('启用 Z-Library 兼容服务')
  const fallback = dialog.getByLabel(/自动模式镜像失败/)
  const waitDomain = async (value) => {
    await p.waitForFunction((value) => {
      const input = document.querySelector('#dl-host')
      return input && !input.matches(':disabled') && input.value === value
    }, value)
    assert.equal(await btn('Z-Library').getAttribute('aria-pressed'), 'true')
  }
  const mirrorList = (await dispatch('mirrors')).mirrors
  await click('Z-Library')
  await waitDomain('')
  assert(!(await enable.isChecked()))
  assert(await fallback.isDisabled())
  await snap('z-library')
  await host.fill('account.example.org')
  await enable.check()
  await fallback.check()
  await click('应用来源配置')
  await dialog.getByLabel('密码', { exact: true }).waitFor()
  await snap('z-library-login')
  await click('完成')
  await hidden()
  await p.reload()
  await p.locator('.ob-tile').first().waitFor()
  await click('书目管理')
  await click('Z-Library 设置…')
  await waitDomain('account.example.org')
  assert(await enable.isChecked())
  assert(await fallback.isChecked())
  await enable.uncheck()
  assert(await fallback.isDisabled())
  assert(!(await fallback.isChecked()))
  await click('应用来源配置')
  await p.waitForFunction(() => !document.querySelector('#dl-host').matches(':disabled'))
  await click('下载')
  await click('Z-Library 设置')
  await waitDomain('account.example.org')
  assert(!(await enable.isChecked()))
  assert.deepEqual((await dispatch('mirrors')).mirrors, mirrorList)
  await dialog.getByRole('button', { name: '首页', exact: true }).click()
  await click('取消')
  await click('下载中心')
  await p.getByText('还没有下载记录').waitFor()
  await click('Z-Library 设置…')
  await waitDomain('account.example.org')
  await click('完成')
  await hidden()
  await click('下载中心')
  await click('关闭')
  await click('书目管理')
  await click('管理下载源…')
  await snap('sources')
  await click('Z-Library 设置…')
  await waitDomain('account.example.org')
  await click('完成')
  await hidden()
  await click('书目管理')
  await click('管理下载源…')
  await dialog.getByText('关闭', { exact: true }).click()
  await click('书目管理')
  await click('书目数据包…')
  picked = process.env.OMNI_TEST_CATALOG || path.join(tmp, 'test.stcatalog')
  await click('选择书目包…')
  await hidden()
  await p.locator('.ob-tile').first().waitFor()
  const snapshot = await dispatch('bootstrap')
  assert(snapshot.works.length >= 4)
  assert.equal(snapshot.works.filter((w) => w.local.length).length, 2)
  if (process.env.OMNI_TEST_CATALOG) {
    assert(snapshot.works.length > 1000)
    await p.locator('.ob-tile img').first().waitFor()
    const wall = p.locator('.ob-scroll')
    const withArt = snapshot.works.filter((w) => w.cover).map((w) => String(w.id))
    async function checkWall(position, first = [], expected = 0) {
      const result = await p.waitForFunction(
        ({ position, first, expected, withArt }) => {
          const pane = document.querySelector('.ob-scroll')
          const box = pane.getBoundingClientRect()
          const rows = [...pane.querySelectorAll('.ob-row')]
          if (!rows.length) return false
          const tracks = getComputedStyle(pane.querySelector('.ob-tiles')).gridTemplateColumns
          const columns = tracks.split(' ').length
          if (expected && (position === 'home' ? columns !== expected : columns >= expected)) return false
          if (
            position === 'home' &&
            (pane.scrollTop || Math.abs(rows[0].getBoundingClientRect().top - box.top - 13) > 1)
          )
            return false
          if (
            position === 'end' &&
            (pane.scrollTop + pane.clientHeight < pane.scrollHeight - 1 ||
              Math.abs(box.bottom - rows.at(-1).getBoundingClientRect().bottom - 25) > 1)
          )
            return false
          const visible = [...pane.querySelectorAll('.ob-tile')].filter((tile) => {
            const { x, y, width, height } = tile.getBoundingClientRect()
            return tile.contains(document.elementFromPoint(x + width / 2, y + height / 2))
          })
          if (!visible.length) return false
          const ids = visible.map((tile) => tile.dataset.id)
          if (ids.some((id) => first.includes(id))) return false
          if (
            visible.some(
              (tile) => withArt.includes(tile.dataset.id) && !tile.querySelector('img')?.naturalWidth,
            )
          )
            return false
          if (position !== 'end' && !visible.some((tile) => tile.querySelector('img')?.naturalWidth > 0))
            return false
          const rowHeight = Math.min(...rows.map((row) => row.offsetHeight))
          return { ids, columns, count: rows.length, fit: Math.ceil(box.height / rowHeight) }
        },
        { position, first, expected, withArt },
      )
      const { ids, columns, count, fit } = await result.jsonValue()
      // Allow two partial edge rows and one preloaded row on each side.
      assert(count <= fit + 3, `Rendered ${count} rows for a ${fit}-row viewport`)
      return { ids, columns }
    }
    const top = await checkWall('home')
    const nextId = await wall.evaluate((pane) => {
      const buttons = [...pane.querySelectorAll('.ob-row button')]
      const bottom = pane.getBoundingClientRect().bottom
      const i = buttons.findIndex((b) => b.matches('.ob-tile') && b.getBoundingClientRect().bottom > bottom)
      if (i < 1) throw Error('Expected a preloaded tile below the first viewport')
      buttons[i - 1].focus({ preventScroll: true })
      return buttons[i].dataset.id
    })
    await p.keyboard.press('Tab')
    await p.waitForFunction((id) => {
      const el = document.activeElement
      const pane = document.querySelector('.ob-scroll').getBoundingClientRect()
      const rect = el.getBoundingClientRect()
      return el.dataset.id === id && rect.top >= pane.top && rect.bottom <= pane.bottom
    }, nextId)
    await wall.evaluate((el) => (el.scrollTop = el.scrollHeight / 2))
    await checkWall('middle', top.ids)
    await snap('grid-scroll')
    const viewport = p.viewportSize()
    await p.setViewportSize({ width: 1100, height: 720 })
    await checkWall('middle', top.ids, top.columns)
    await p.keyboard.press('End')
    await checkWall('end')
    await p.setViewportSize(viewport)
    await p.keyboard.press('Home')
    assert.deepEqual(await checkWall('home', [], top.columns), top)
    await p.locator('.ob-tile').first().click()
    await p.locator('.remote').waitFor()
    await p.waitForFunction(
      () =>
        [...document.querySelectorAll('.ob-art img')].filter((i) => i.complete && i.naturalWidth > 0)
          .length >= 9,
    )
    await snap('catalog')
    await click('编辑信息与刮削')
    await p.getByLabel('作品年份', { exact: true }).waitFor()
    await snap('editor')
    await dialog.getByText('关闭', { exact: true }).click()
    await hidden()

    await p.reload()
    await p.locator('.ob-tile img').first().waitFor()
    const shows = p.locator('.ob-sidebar > div').filter({ has: p.locator('.ob-fold', { hasText: '剧集' }) })
    const rows = shows.locator('.ob-series button:first-child')
    const names = rows.locator('span')
    await rows.nth(1).waitFor()
    const original = await names.allTextContents()
    const moved = [original[1], original[0], ...original.slice(2)]
    async function checkSeries(expected) {
      // 封面墙按可见行加载，当前视口可能只包含两个剧集中的第一个标题。
      await p.waitForFunction(
        ([a, b]) =>
          [...document.querySelectorAll('.ob-section button')]
            .map((el) => el.textContent)
            .find((s) => s === a || s === b) === a,
        expected.slice(0, 2),
      )
      assert.deepEqual(await names.allTextContents(), expected)
      assert.equal(await p.locator('.ob-series[aria-current="page"]').count(), 0)
      assert.deepEqual((await dispatch('bootstrap')).shelf.series, snapshot.shelf.series)
    }
    await checkSeries(original)
    await rows.first().evaluate((el) => el.scrollIntoView({ block: 'center' }))
    const first = await rows.first().boundingBox()
    const second = await rows.nth(1).boundingBox()
    await p.mouse.move(second.x + second.width / 2, second.y + second.height / 2)
    await p.mouse.down()
    await p.mouse.move(first.x + first.width / 2, first.y + first.height / 4, { steps: 8 })
    await snap('series-drag')
    await p.mouse.up()
    await checkSeries(moved)
    await snap('series-sorted')
    await p.reload()
    await checkSeries(moved)
    await click('恢复默认系列顺序')
    await checkSeries(original)
    await rows.first().focus()
    await p.keyboard.press('Alt+ArrowDown')
    await checkSeries(moved)
    await p.keyboard.press('Alt+ArrowUp')
    await checkSeries(original)
    await rows.first().evaluate((el) => el.scrollIntoView({ block: 'center' }))
    await p.mouse.move(second.x + 20, second.y + second.height / 2)
    await p.mouse.down()
    await p.mouse.move(first.x + 20, first.y + first.height / 4, { steps: 6 })
    assert.equal(await shows.locator('[data-drop]').count(), 1)
    await p.keyboard.press('Escape')
    await p.mouse.up()
    await checkSeries(original)
    await rows.first().click()
    await shows.locator('.ob-series[aria-current="page"]').waitFor()
    await rows.first().click()
    await checkSeries(original)
  }
  await p.reload()
  await p.locator('.ob-tile').first().waitFor()
  await click('书库设置')
  await click('外观')
  await p.getByLabel('界面语言').selectOption('en')
  await click('保存并应用')
  await hidden()
  await p.locator('html[lang=en]').waitFor()
  await snap('english')
  assert.deepEqual(errors, [])
  console.log(`PASS: React + Rust, ${snapshot.works.length} works; no external connections from page`)
} catch (e) {
  await snap('failure')
  console.error((await p.locator('body').innerText()).slice(-510))
  throw e
} finally {
  await b.close()
  await server.close()
  helper.stdin.end()
  assert.equal(await exited, 0)
  fs.rmSync(tmp, { recursive: true })
}
