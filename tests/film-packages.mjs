import { desktopDriver } from './desktop.mjs'
import { preview } from 'vite'
import { chromium } from 'playwright'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import assert from 'node:assert/strict'
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'omni-film-'))
const driver = desktopDriver()
const server = await preview({ preview: { host: '127.0.0.1', port: 0, open: false } })
const browser = await chromium.launch({ executablePath: process.env.CHROME_PATH })
const p = await browser.newPage({ viewport: { width: 1180, height: 760 }, colorScheme: 'dark' })
const errors = []
p.on('pageerror', (e) => errors.push(e.message))
const btn = (name) => p.getByRole('button', { name, exact: typeof name === 'string' })
const click = (name) => btn(name).click()
let pack = path.join(tmp, '首版.omnimedia')
fs.mkdirSync('.build/verification', { recursive: true })
const snap = async (name) => p.screenshot({ path: '.build/verification/' + name + '.png' })
p.setDefaultTimeout(5000)
try {
  const { dispatch } = driver
  await driver.attach(
    p,
    errors,
    () => pack,
    () => pack,
  )
  let movie, work
  for (const [i, kind, name, title] of [
    [1, 'movie', '家庭放映室', '夜航'],
    [2, 'episode', '周末剧场', '远行笔记'],
  ]) {
    const { id } = await dispatch('libraries', { action: 'create', kind, name })
    const source = path.join(tmp, '影片' + i + '.mkv')
    fs.writeFileSync(source, Buffer.from([26, 69, 223, 163, i]))
    const w = await dispatch('media_add', {
      shelf: id,
      path: source,
      title,
      season: 1,
      number: i,
      tags: ['纪实', '旅行'],
      creator: '黎明',
      year: 2026,
    })
    if (i === 1) {
      movie = id
      work = w.id
    }
  }
  const alternate = path.join(tmp, '加长版.mkv')
  fs.writeFileSync(alternate, Buffer.from([26, 69, 223, 163, 3]))
  const version = await dispatch('media_add', { shelf: movie, work, path: alternate, label: '加长版' })
  const origin = 'http://127.0.0.1:' + server.httpServer.address().port
  await p.route('**/*', (r) => (new URL(r.request().url()).origin === origin ? r.continue() : r.abort()))
  await p.goto(origin)
  await click('本机媒体库')
  await click('全部媒体')
  await click('影视数据包')
  for (const n of ['家庭放映室', '周末剧场']) await p.getByLabel(n, { exact: true }).check()
  await snap('film-export')
  await click(/导出所选子库/)
  await p.locator('dialog').waitFor({ state: 'hidden' })
  assert(fs.statSync(pack).size > 0)
  await click('影视数据包')
  await click(/选择 .omnimedia/)
  await p.getByText('新建独立子库').first().waitFor()
  await snap('film-preview')
  await click('确认导入')
  const shelf = p.locator('.ob-sidebar button').filter({ hasText: '家庭放映室 · 目录' })
  await shelf.click()
  await click('夜航')
  await p.getByText('数据包不含视频原件。').waitFor()
  await btn(/打开相同文件.*加长版/).waitFor()
  await snap('film-installed')
  await click('编辑信息')
  await p.locator('input[name=title]').fill('本机片名')
  await p.locator('.mh-form button.primary').last().click()
  await btn('本机片名').waitFor()
  await dispatch('media', { action: 'edit', shelf: movie, id: work, title: '夜航 · 修复版' })
  pack = path.join(tmp, '新版.omnimedia')
  await dispatch('media_bundle', { action: 'export', shelves: [movie], path: pack })
  await click('影视数据包')
  await click(/选择 .omnimedia/)
  await p.getByText(/项本机修改/).waitFor()
  await snap('film-conflict')
  await p.locator('.fp-preview input').check()
  await click('确认导入')
  await btn('夜航 · 修复版').waitFor()
  await click('影视数据包')
  await click('恢复上一版')
  await btn('本机片名').waitFor()
  await click('本机片名')
  await click(/打开相同文件.*加长版/)
  assert.equal(await p.getByLabel('文件版本', { exact: true }).inputValue(), version.asset)
  assert.deepEqual(errors, [])
  console.log('PASS UI mixed package, preview, SHA match, conflict selection, rollback')
} catch (e) {
  await snap('film-failure')
  console.log((await p.locator('body').innerText()).slice(-450))
  throw e
} finally {
  await browser.close()
  await driver.close()
  await server.close()
  fs.rmSync(tmp, { recursive: true })
}
