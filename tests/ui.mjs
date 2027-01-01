import { chromium } from 'playwright'
import { desktopDriver } from './desktop.mjs'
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
const driver = desktopDriver()
const { dispatch } = driver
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
let checks = 0
const installs = []
await driver.attach(p, errors, () => picked, undefined, {
  check() {
    checks++
    return '1.2.3'
  },
  install(version) {
    installs.push(version)
    throw Error('更新包下载或签名验证失败')
  },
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
  await btn('本机媒体库').waitFor()
  assert.equal(await p.locator('.ob-tile,.ob-sidebar').count(), 0)
  await snap('start')
  await click('本机媒体库')
  await btn('电子书').waitFor()
  assert.equal(await p.locator('.type-card').count(), 7)
  await snap('types')
  await click('电子书')
  await p.getByText('媒体库为空').waitFor()
  await btn('稍后提醒').waitFor()
  assert.equal(checks, 1)
  assert.deepEqual(installs, [])
  await snap('update-confirm')
  await click('稍后提醒')
  await hidden()
  const navigation = () =>
    p.evaluate(() =>
      ['.ob-leading button', '[data-ios-back]', '.place-path', '.ob-sidebar h4', '.ob-shelf'].map(
        (selector) => {
          const { x, y } = document.querySelector(selector).getBoundingClientRect()
          return [x, y]
        },
      ),
    )
  const bookNav = await navigation()
  assert.equal(await btn('媒体库').count(), 0)
  await click('隐藏边栏')
  await click('显示边栏')
  assert.deepEqual(await navigation(), bookNav)
  const search = p.locator('.ob-toolbar input')
  await search.fill('first')
  await click('书目管理')
  await click('返回')
  assert.equal(await search.inputValue(), '')
  await search.fill('second')
  await click('书目管理')
  await click('首页')
  assert.equal(await search.inputValue(), '')
  await click('返回上一级')
  for (const type of ['电影', '剧集', '音乐', '有声书', '漫画', '订阅索引', '全部媒体']) {
    await click(type)
    await btn('刷新媒体库').waitFor()
    assert.deepEqual(await navigation(), bookNav, type)
    await p.keyboard.press('Control+f')
    assert(await search.evaluate((e) => e === document.activeElement), type)
    await click('返回资源类型')
  }
  // Location switching must be exercised by the desktop bridge, not a
  // simulated list in JS. Use an isolated external directory and synthetic data.
  await click('切换媒体库')
  await click('新建本机媒体库')
  await p.getByLabel('媒体库名称').fill('临时工作室')
  await click('创建')
  await btn('临时工作室').waitFor()
  const external = path.join(tmp, '移动硬盘')
  fs.mkdirSync(external)
  picked = external
  await click('新建本机媒体库')
  await p.getByLabel('媒体库名称').fill('外接资料')
  await click('选择空目录…')
  await p.locator('output').filter({ hasText: external }).waitFor()
  await click('创建')
  await btn('外接资料').waitFor()
  await snap('locations')
  fs.renameSync(external, external + '.gone')
  await click('刷新')
  await p.getByText('不可用 · 接入原存储后重试').waitFor()
  await click('外接资料')
  await p.getByRole('alert').filter({ hasText: '接入原存储设备' }).waitFor()
  assert(!fs.existsSync(external))
  fs.renameSync(external + '.gone', external)
  await click('外接资料')
  await btn('电子书').waitFor()
  await click('切换媒体库')
  await click('临时工作室')
  await click('电子书')
  await p.getByText('媒体库为空').waitFor()
  await click('返回上一级')
  await click('全部媒体')
  const addShelf = async (kind, name) => {
    await click('新建子库…')
    await p.locator('.mh-form').getByRole('button', { name: kind, exact: true }).click()
    await p.locator('.mh-form input[name=name]').fill(name)
    await click('创建')
    await hidden()
  }
  await addShelf('电子书', '旅行阅读')
  for (const [i, name] of ['家庭电影', '旅途影像'].entries()) {
    await addShelf('电影', name)
    const src = path.join(tmp, '片段' + i + '.mkv')
    fs.writeFileSync(src, Buffer.from([0x1a, 0x45, 0xdf, 0xa3, i]))
    picked = [src]
    await click('导入媒体')
    const lookup = p.getByLabel('识别番号并自动刮削影片资料和封面')
    if (process.platform === 'darwin') await lookup.uncheck()
    else assert.equal(await lookup.count(), 0)
    await p.locator('.mh-form input[name=title]').fill('晨光片段')
    await click('确认导入')
    await hidden()
  }
  await click('返回资源类型')
  await p.locator('.type-card').filter({ hasText: '电影' }).getByText('2 项').waitFor()
  await snap('types')
  await click('电子书')
  await p.getByRole('heading', { name: '选择电子书媒体库' }).waitFor()
  await snap('books-picker')
  await click('旅行阅读')
  await btn('返回上一级').click()
  await p.getByRole('heading', { name: '选择电子书媒体库' }).waitFor()
  await click('旅行阅读')
  await p.getByText('媒体库为空').waitFor()
  await click('返回上一级')
  await p.getByRole('heading', { name: '选择电子书媒体库' }).waitFor()
  await click('返回资源类型')
  await click('电影')
  await btn('晨光片段').nth(1).waitFor()
  assert.equal(await btn('晨光片段').count(), 2)
  assert.equal(await p.getByText('旅行阅读').count(), 0)
  await snap('movies')
  await p.locator('.ob-sidebar button').filter({ hasText: '家庭电影' }).click()
  await btn('晨光片段').first().waitFor()
  assert.equal(await btn('晨光片段').count(), 1)
  await click('返回资源类型')
  await click('电影')
  await btn('晨光片段').first().waitFor()
  assert.equal(await btn('晨光片段').count(), 1)
  await click('返回资源类型')
  await click('切换媒体库')
  await click('本机媒体库')
  await click('电影')
  await p.locator('.mh-empty').waitFor()
  assert.equal(await btn('晨光片段').count(), 0)
  await click('返回资源类型')
  await click('电子书')
  await btn('媒体库设置').waitFor()
  picked = undefined
  console.log(
    'PASS multiple roots, offline and reattached directory, book picker, category counts, movie filtering and return path',
  )
  if (process.platform === 'darwin') {
    // Use the same Rust vault with a temporary profile. No personal password,
    // existing catalogue or installed video plugin enters this test.
    const privateShelf = p.locator('.ob-sidebar button').filter({ hasText: '加密存储区' })
    const currentPrivate = p.locator('.ob-sidebar [aria-current="page"]').filter({ hasText: '加密存储区' })
    const field = p.getByLabel('输入密码', { exact: true })
    const phrase = 'Temporary vault test 68'
    const expectContrast = async (button) => {
      await button.waitFor()
      const contrast = await button.evaluate((el) => {
        const css = getComputedStyle(el)
        function luminance(color) {
          // CSS color-mix serializes as color(srgb …) with channels from 0 to 1.
          const ctx = document.createElement('canvas').getContext('2d')
          ctx.fillStyle = color
          ctx.fillRect(0, 0, 1, 1)
          const pixel = ctx.getImageData(0, 0, 1, 1).data
          if (pixel[3] !== 255) throw Error('Expected an opaque primary button, got ' + color)
          const [r, g, b] = Array.from(pixel)
            .slice(0, 3)
            .map((s) => s / 255)
            .map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4))
          return 0.2126 * r + 0.7152 * g + 0.0722 * b
        }
        const a = luminance(css.color),
          b = luminance(css.backgroundColor)
        return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05)
      })
      assert(contrast >= 4.5, 'Low button contrast: ' + contrast)
    }
    await click('返回上一级')
    await click('本机设置')
    await expectContrast(btn('安装'))
    const mcp = dialog.getByRole('switch', { name: '允许 MCP 访问媒体库' })
    await p.waitForSelector('[role=switch]:enabled:checked')
    await mcp.click()
    await p.waitForSelector('[role=switch]:enabled:not(:checked)')
    assert.equal(await dispatch('mcp_access'), false)
    await click('关闭')
    await hidden()
    await click('全部媒体')
    await click('本机设置')
    await p.waitForSelector('[role=switch]:enabled:not(:checked)')
    await mcp.click()
    await p.waitForSelector('[role=switch]:enabled:checked')
    assert.equal(await dispatch('mcp_access'), true)
    const original = await p.locator('html').evaluate((el) => el.style.colorScheme)
    for (const scheme of ['light', 'dark']) {
      await p.locator('html').evaluate((el, s) => (el.style.colorScheme = s), scheme)
      const root = p.locator('html')
      const originalAccent = await root.evaluate((el) => el.style.getPropertyValue('--accent'))
      const colors = new Set()
      for (const accent of [originalAccent, '#ffff00', '#0000ff']) {
        await root.evaluate((el, value) => el.style.setProperty('--accent', value), accent)
        await expectContrast(btn('安装'))
        colors.add(await btn('安装').evaluate((el) => getComputedStyle(el).backgroundColor))
      }
      assert.equal(colors.size, 3, 'The primary button must follow the library accent')
      await root.evaluate((el, value) => el.style.setProperty('--accent', value), originalAccent)
    }
    await p.locator('dialog[open]').screenshot({ path: path.join(out, 'components-dark.png') })
    await p.locator('html').evaluate((el, s) => (el.style.colorScheme = s), original)
    await click('密码入口')
    await click('首次设置密码')
    await field.fill(phrase)
    await p.getByLabel('再次输入密码').fill(phrase)
    await expectContrast(btn('创建并进入'))
    await click('创建并进入')
    await currentPrivate.waitFor()
    await hidden()
    picked = [pdf, book]
    await click('导入加密副本')
    await btn('note.pdf').waitFor()
    await btn('example.epub').waitFor()
    assert.equal((await dispatch('libraries', { action: 'browse' })).items.length, 0)
    await btn('note.pdf').click()
    await btn('导出未加密副本').waitFor()
    await snap('hidden-library')
    const booksButton = p.locator('.ob-sidebar button').filter({ hasText: '电子书' })
    assert.equal(await booksButton.locator('em').innerText(), '2')
    await booksButton.click()
    await btn('example.epub').waitFor()
    await privateShelf.click()
    await click('列表')
    await p.locator('.ob-list .ob-tile').first().waitFor()
    await click('网格')
    await click(/^全部媒体/)
    const search = p.getByLabel('跨库搜索', { exact: true })
    await search.fill('note.pdf')
    await btn('note.pdf').click()
    await click('立即锁定')
    await privateShelf.waitFor({ state: 'detached' })
    await click('全部媒体')
    assert.equal(await search.inputValue(), '')
    assert.equal(await booksButton.locator('em').innerText(), '0')
    assert.equal(
      await p
        .locator('body')
        .getByText(/note\.pdf|example\.epub|加密存储区/)
        .count(),
      0,
    )
    await search.fill('note.pdf')
    assert.equal(await btn('note.pdf').count(), 0)
    await click('返回资源类型')
    await click('电子书')
    await click('媒体库设置')
    await click('配置')
    await click('密码入口')
    await field.fill('wrong-password')
    await field.press('Enter')
    await p.getByText('密码不正确或加密目录损坏').waitFor()
    assert.equal(await privateShelf.count(), 0)
    await field.fill(phrase)
    await field.press('Enter')
    await click('全部媒体')
    await privateShelf.click()
    await currentPrivate.waitFor()
    await hidden()
    await btn('note.pdf').waitFor()
    // The encrypted copy area remains independent of ordinary shelves.
    const shelf = (name) => p.locator('.ob-sidebar .ob-shelf').filter({ hasText: name })
    async function unlock() {
      await field.fill(phrase)
      await field.press('Enter')
      // Both the create dialog and password dialog must close.
      await p.waitForFunction(() => !document.querySelector('dialog[open]'))
    }
    await shelf('我的媒体库').click()
    await click('隐藏此库')
    await btn('取消隐藏').waitFor()
    await click('立即锁定')
    await privateShelf.waitFor({ state: 'detached' })
    await p.reload()
    await click('本机媒体库')
    await click('全部媒体')
    await btn('本机设置').waitFor()
    assert.equal(await shelf('我的媒体库').count(), 0)
    // The back action now leads to type selection, never into a hidden book.
    assert.equal(await btn('返回媒体库').count(), 0)
    assert.equal(await btn('进入媒体库').count(), 0)
    await click('返回资源类型')
    await click('电子书')
    await p.locator('.mh-empty').waitFor()
    assert.equal(await p.locator('.ob-tile').count(), 0)
    await click('返回资源类型')
    await click('全部媒体')
    await click('新建子库…')
    const form = p.locator('.mh-form')
    await form.getByRole('button', { name: '音乐', exact: true }).click()
    await form.locator('input[name=name]').fill('试音室')
    await form.getByLabel('隐藏此媒体库').check()
    await form.locator('button[type=submit], button.primary').last().click()
    await unlock()
    await shelf('试音室').waitFor()
    await shelf('我的媒体库').waitFor()
    await shelf('试音室').click()
    await btn('导入媒体').waitFor()
    await btn('取消隐藏').waitFor()
    const movieLib = await dispatch('libraries', {
      action: 'create',
      kind: 'movie',
      name: '测试电影',
      hidden: true,
    })
    const fixture = path.join(tmp, 'DEMO-123.mkv')
    fs.writeFileSync(fixture, Buffer.from([0x1a, 0x45, 0xdf, 0xa3]))
    fs.writeFileSync(
      path.join(tmp, 'DEMO-123.nfo'),
      '<movie><title>清晨样片</title><actor><name>模拟演员</name></actor><studio>合成影业</studio><year>2024</year></movie>',
    )
    await dispatch('media_add', { shelf: movieLib.id, path: fixture, title: '测试样片' })
    await click('刷新媒体库')
    await shelf('测试电影').click()
    await click('测试样片')
    await click('刮削影片…')
    await p.getByText('预览来源 · NFO').waitFor()
    assert.equal(await p.locator('input[name=code]').inputValue(), 'DEMO-123')
    await snap('movie-lookup')
    await click('应用影片信息')
    await hidden()
    await btn('清晨样片').waitFor()
    assert((await p.locator('.movie-info').innerText()).includes('模拟演员'))
    // Provider HTML/JSON is exercised by Rust's parser tests. Replay a miss,
    // metadata-only hit and cover hit without letting this WebView test send
    // data to an actual provider. Nothing should persist before Apply.
    await p.evaluate(() => {
      const prev = window.__TAURI_INTERNALS__.invoke
      window.lookups = []
      window.__TAURI_INTERNALS__.invoke = async (cmd, payload) => {
        if (cmd === 'jav_metadata' && ['title_lookup', 'actor_lookup'].includes(payload.req.action)) {
          const { query, source, action } = payload.req
          ;(window.general ??= []).push([query, source])
          if (action === 'actor_lookup')
            return [{ name: query, bio: '仅供界面测试的演员简介', source, avatar: jacket(64, 78, '#477868') }]
          return [
            {
              source: source + ' · 1',
              movie: { code: '', title: '影片候选', actors: '模拟演员', genres: '示例' },
              cover: null,
            },
          ]
        }
        if (cmd !== 'jav_metadata' || payload.req.action !== 'direct') return prev(cmd, payload)
        const req = payload.req
        window.lookups.push(Object.keys(req).sort().join(',') + ' ' + req.source)
        if (req.source === 'LibreDMM') throw Error('未找到匹配番号')
        const movie = {
          code: req.code,
          title: req.code === 'DEMO-217' ? '导入样片' : '预览样片',
          actors: '模拟演员',
          year: '2025',
          director: '示例导演',
          studio: '新制片厂',
          genres: '剧情、纪录',
        }
        function jacket(width, height, color) {
          const canvas = document.createElement('canvas')
          canvas.width = width
          canvas.height = height
          const ctx = canvas.getContext('2d')
          ctx.fillStyle = color
          ctx.fillRect(0, 0, width, height)
          ctx.fillStyle = '#ffffffcc'
          ctx.font = 'bold 16px system-ui'
          ctx.fillText(payload.req.source, 10, 34)
          return canvas.toDataURL('image/jpeg').split(',')[1]
        }
        const tone = req.source === 'JavDB' ? '#286f7e' : req.source === 'JAV321' ? '#654276' : '#915638'
        return {
          movie,
          source: req.source,
          cover: req.source === 'R18.dev' ? null : jacket(450, 300, tone),
          poster: req.source === 'R18.dev' ? null : jacket(200, 300, tone),
          native: req.source === 'R18.dev' ? null : jacket(147, 200, '#465a84'),
        }
      }
    })
    await click('刮削影片…')
    await p.getByText('预览来源 · NFO').waitFor()
    const picker = p.getByLabel('查询来源', { exact: true })
    assert.equal(await picker.locator('option').count(), 13)
    assert.equal(
      await p.locator('.movie-lookup input[type=password],.movie-lookup input[type=url]').count(),
      0,
    )
    assert.deepEqual(await p.evaluate(() => window.lookups), [])
    await click('按番号查询')
    await p.getByText('预览来源 · R18.dev · 封面 JavDB').waitFor()
    await p.getByAltText('封面预览').waitFor()
    assert.deepEqual(
      await p.evaluate(() => window.lookups),
      ['LibreDMM', 'R18.dev', 'JavDB'].map((s) => 'action,asset,code,source ' + s),
    )
    await picker.selectOption('JAVDatabase')
    await click('按番号查询')
    await p.getByText('预览来源 · JAVDatabase', { exact: true }).waitFor()
    assert.equal(await p.evaluate(() => window.lookups.length), 4)
    await click('多源候选')
    const candidates = p.locator('.movie-candidate')
    await candidates.filter({ hasText: 'AV-Channel' }).waitFor()
    assert((await candidates.count()) >= 5)
    await candidates.filter({ hasText: 'JAV321' }).getByRole('button', { name: '采用资料' }).click()
    await candidates.filter({ hasText: 'JavDB' }).getByRole('button', { name: '采用封面' }).click()
    assert.equal(
      await candidates
        .filter({ hasText: 'JAV321' })
        .getByRole('button', { name: '采用资料' })
        .getAttribute('aria-pressed'),
      'true',
    )
    assert.equal(
      await candidates
        .filter({ hasText: 'JavDB' })
        .getByRole('button', { name: '采用封面' })
        .getAttribute('aria-pressed'),
      'true',
    )
    await p.getByLabel('片名 · 采用字段', { exact: true }).selectOption('清晨样片')
    assert.equal(
      await p.locator('.movie-field').filter({ hasText: '片名' }).locator('input').inputValue(),
      '清晨样片',
    )
    await click('原生竖版')
    await click('横版封套')
    await click('竖版海报')
    await snap('movie-candidates')
    await p.locator('input[name=code]').fill('DEMO-321')
    assert.equal(await p.getByAltText('封面预览').count(), 0)
    await click('取消')
    await hidden()
    await btn('清晨样片').waitFor()
    assert.equal(await btn('预览样片').count(), 0)
    console.log(
      'PASS 12 built-in sources, no background requests, fallback, single provider, cover reset and cancel',
    )
    // This driver has no AppKit window. Reproduce asynchronous, out-of-date
    // mpv polls and verify the real player keeps the requested position.
    await p.evaluate(() => {
      const prev = window.__TAURI_INTERNALS__.invoke
      let pos = 2,
        target,
        old = 0
      window.__TAURI_INTERNALS__.invoke = async (cmd, payload) => {
        if (cmd !== 'cinema') return prev(cmd, payload)
        if (['pause', 'volume', 'fullscreen'].includes(payload.req.action))
          (window.shortcuts ??= []).push(payload.req.action)
        if (payload.req.action === 'delay') window.delay = payload.req.value
        if (payload.req.action === 'seek') {
          window.forceEnd = false
          window.seekCount = (window.seekCount || 0) + 1
          target = payload.req.value
          old = 3
          return null
        }
        if (payload.req.action !== 'poll') return null
        if (window.forceEnd) window.endPolls++
        if (target !== undefined && old-- <= 0) pos = target
        return {
          position: window.forceEnd ? 60 : pos,
          ended: !!window.forceEnd,
          paused: true,
          volume: 100,
          ready: true,
          duration: 60,
          tracks: [
            { type: 'audio', id: '1', lang: '中文' },
            { type: 'sub', id: '1', title: '简体中文' },
          ],
          aid: '1',
          sid: '1',
          width: 3840,
          height: 2160,
          delay: window.delay || 0,
          hw: 'videotoolbox',
          speed: 1,
          seeking: old > 0,
        }
      }
    })
    await p.evaluate(() => {
      const invoke = window.__TAURI_INTERNALS__.invoke
      window.__TAURI_INTERNALS__.invoke = (cmd, payload) =>
        cmd === 'video_plugin' && payload.action === 'status'
          ? Promise.resolve({ installed: true, present: true })
          : invoke(cmd, payload)
    })
    await click('在 Omni 内播放')
    await p.locator('.cinema input[type=range]:enabled').first().waitFor()
    await click('字幕同步')
    await click('延后 0.1 s')
    await p.locator('.sub-sync strong').filter({ hasText: '+0.1 s' }).waitFor()
    await snap('player')
    await click('字幕同步')
    const videoSlider = p.getByLabel('播放进度')
    await p.waitForFunction(() => document.querySelector('.cinema input')?.valueAsNumber === 2)
    const rect = await videoSlider.boundingBox()
    await p.keyboard.down('Shift')
    await p.mouse.move(rect.x + 8 + (rect.width - 16) / 30, rect.y + rect.height / 2)
    await p.mouse.down()
    await p.mouse.move(rect.x + rect.width * 0.8, rect.y + rect.height / 2, { steps: 12 })
    await p.keyboard.up('Shift')
    await p.evaluate(() => {
      window.endPolls = 0
      window.forceEnd = true
    })
    await p.waitForFunction(() => window.endPolls >= 2)
    assert.equal(await p.evaluate(() => window.seekCount || 0), 0)
    assert.equal(
      await p
        .locator('.cinema input')
        .first()
        .evaluate((el) => el.closest('.cinema').querySelector('.cinema-controls small').textContent),
      '00:00:48',
    )
    assert(Math.abs(Number(await videoSlider.inputValue()) - 48) < 1)
    await p.mouse.up()
    assert.equal(await p.evaluate(() => window.seekCount), 1)
    for (const k of ['m', 'Space', 'f']) await p.keyboard.press(k)
    assert.deepEqual(await p.evaluate(() => window.shortcuts), ['volume', 'pause', 'fullscreen'])
    const samples = await videoSlider.evaluate(async (el) => {
      const values = []
      for (let i = 0; i < 50; i++) {
        await new Promise((resolve) => requestAnimationFrame(resolve))
        values.push(el.valueAsNumber)
      }
      return values
    })
    assert(
      samples.every((v) => v > 45 && v < 51),
      JSON.stringify(samples),
    )
    // Drag from the track rather than the thumb, release outside the control.
    await p.mouse.move(rect.x + rect.width / 2, rect.y + rect.height / 2)
    await p.mouse.down()
    await p.mouse.move(rect.x - 12, rect.y - 20, { steps: 6 })
    assert.equal(Number(await videoSlider.inputValue()), 0)
    await p.mouse.up()
    assert.equal(await p.evaluate(() => window.seekCount), 2)
    console.log('PASS timeline previews during drag, commits once and clamps outside the bar')
    await click('返回')
    await p.locator('.cinema-mini').waitFor()
    await click('展开播放器')
    await p.locator('.cinema[open]').waitFor()
    await click('停止播放')
    await hidden()
    // Exercise a real import and its asynchronous queue in a locked-capable
    // library. The network seam above supplies only synthetic film data.
    const inputs = ['DEMO-217', 'Holiday.S01E04.1080p', 'ABC-791+XYZ-510']
    picked = inputs.map((title, i) => {
      const file = path.join(tmp, title + '.mkv')
      fs.writeFileSync(file, Buffer.from([0x1a, 0x45, 0xdf, 0xa3, i]))
      return file
    })
    await p.evaluate(() => {
      window.lookups = []
    })
    await click('导入媒体')
    assert(await p.getByLabel('识别番号并自动刮削影片资料和封面').isChecked())
    await click('确认导入')
    await btn('完成').waitFor()
    assert.equal(await p.locator('.batch-file').filter({ hasText: '未识别唯一番号' }).count(), 2)
    await click('完成')
    await hidden()
    const savedFilm = async (title) =>
      (await dispatch('libraries', { action: 'browse' })).items.find((x) => x.title === title)
    assert.equal((await savedFilm('导入样片')).orientation, 'poster')
    assert.equal((await savedFilm('导入样片')).details.code, 'DEMO-217')
    assert.equal(await p.evaluate(() => window.lookups.length), 3)
    await click('导入样片')
    await click('横版封套')
    await p.locator('.movie-switch button[aria-pressed=true]').filter({ hasText: '横版封套' }).waitFor()
    assert.equal((await savedFilm('导入样片')).orientation, 'wide')
    const wide = p.locator('.ob-grid .full-jacket')
    await wide.waitFor()
    const box = await wide.boundingBox()
    assert(Math.abs(box.width / box.height - 1.5) < 0.02, 'landscape frame should be 3:2')
    const portraitBox = await p.locator('.ob-grid .ob-art:not(.full-jacket)').first().boundingBox()
    assert(Math.abs(portraitBox.width / portraitBox.height - 2 / 3) < 0.02)
    await click('编辑信息')
    const labels = p.getByLabel('自定义标签', { exact: true })
    await labels.fill('收藏、经典,经典')
    await click('保存')
    await hidden()
    assert.deepEqual((await savedFilm('导入样片')).tags, ['收藏', '经典'])
    await click('刷新媒体库')
    const facet = (name) => p.locator('.film-values button').filter({ hasText: name })
    await facet('经典').waitFor()
    async function checkWallRows() {
      await p.evaluate(
        () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))),
      )
      const bounds = await p.locator('.mh .ob-grid .ob-row').evaluateAll((rows) =>
        rows.map((row) => ({
          top: row.getBoundingClientRect().top,
          bottom: Math.max(
            ...[...row.querySelectorAll('.ob-tile')].map((tile) => tile.getBoundingClientRect().bottom),
          ),
        })),
      )
      for (let i = 1; i < bounds.length; i++)
        assert(bounds[i].top >= bounds[i - 1].bottom, 'overlapping media rows after resize')
      return bounds.length
    }
    assert((await checkWallRows()) >= 2)
    await click('关闭详情')
    await checkWallRows()
    await snap('mixed-jackets')
    await facet('合成影业').click()
    await btn('清晨样片').waitFor()
    assert.equal(await btn('导入样片').count(), 0)
    await facet('新制片厂').click()
    await btn('导入样片').waitFor()
    assert.equal(await btn('清晨样片').count(), 1)
    await click('清除筛选')
    await facet('模拟演员').click()
    await facet('剧情').click()
    await facet('经典').click()
    await facet('新制片厂').click()
    await btn('导入样片').waitFor()
    assert.equal(await p.locator('.mh .ob-tile').count(), 1)
    assert.equal(await p.locator('.film-chips button').count(), 5)
    await snap('film-filters')
    await click('清除筛选')
    await btn('清晨样片').waitFor()
    await click('导入样片')
    await click('编辑信息')
    await labels.fill('经典、重看')
    await click('保存')
    await hidden()
    assert.deepEqual((await savedFilm('导入样片')).tags, ['经典', '重看'])
    console.log('PASS 3:2 full jacket and 2:3 portrait, custom tag deduplication and four-way film facets')
    await click('竖版海报')
    await p.locator('.movie-switch button[aria-pressed=true]').filter({ hasText: '竖版海报' }).waitFor()
    assert.equal((await savedFilm('导入样片')).orientation, 'poster')
    assert.equal(await p.evaluate(() => window.lookups.length), 3)
    await click('导入媒体')
    await click('确认导入')
    await hidden()
    assert.equal(await p.evaluate(() => window.lookups.length), 3)
    for (const apply of [false, true]) {
      await click('批量刮削影片')
      await click(/^开始预览/)
      const accept = btn(/^应用所选/)
      await accept.waitFor()
      assert.equal((await savedFilm('清晨样片')).cover, null)
      await p.locator('.batch-file button').filter({ hasText: '清晨样片' }).click()
      await p.locator('.batch-review .movie-candidate').first().waitFor()
      await snap('movie-batch')
      if (apply) {
        await accept.click()
        await btn('完成').waitFor()
        await click('完成')
      } else await click('取消')
      await hidden()
    }
    const updatedFilm = await savedFilm('清晨样片')
    assert.equal(updatedFilm.orientation, 'poster')
    assert.equal(updatedFilm.details.studio, '合成影业')
    assert.equal(updatedFilm.details.actors, '模拟演员')
    assert.deepEqual((await savedFilm('导入样片')).tags, ['经典', '重看'])
    await snap('movie-wall')
    // A managed copy loses its source filename. Detection must use the
    // import-time stem while preserving edits, season and episode numbers.
    await dispatch('libraries', { action: 'create', kind: 'episode', name: '分集演示', hidden: true })
    await click('刷新媒体库')
    await shelf('分集演示').click()
    const episodeFile = path.join(tmp, 'DEMO-821 S02E04.mkv')
    fs.writeFileSync(episodeFile, Buffer.from([0x1a, 0x45, 0xdf, 0xa3, 0x33]))
    picked = [episodeFile]
    await click('导入媒体')
    await p.getByLabel('复制到媒体库', { exact: true }).check()
    await p.locator('.mh-form input[name=title]').fill('手动分集标题')
    await p.locator('.mh-form input[name=creator]').fill('手动导演')
    await snap('movie-import')
    await click('确认导入')
    await click('完成')
    await hidden()
    const ep = await savedFilm('手动分集标题')
    assert.equal(ep.details.code, 'DEMO-821')
    assert.equal(ep.creator, '手动导演')
    assert.equal(ep.season, 2)
    assert.equal(ep.number, 4)
    assert(ep.assets[0].managed)
    const other = path.join(tmp, 'DEMO-822 S02E05.mkv')
    fs.writeFileSync(other, Buffer.from([0x1a, 0x45, 0xdf, 0xa3, 0x34]))
    picked = [other]
    await p.evaluate(() => (window.lookups = []))
    await click('导入媒体')
    await p.getByLabel('识别番号并自动刮削影片资料和封面').uncheck()
    await click('确认导入')
    await hidden()
    assert.equal(await p.evaluate(() => window.lookups.length), 0)
    await click('手动分集标题')
    await p.locator('.actor-link').filter({ hasText: '模拟演员' }).click()
    await p.getByText('已入库作品 · 3').waitFor()
    assert.deepEqual(await p.evaluate(() => window.general || []), [])
    await click('查询演员资料')
    await click('采用资料')
    await btn('移除已保存资料').waitFor()
    await snap('actor')
    await p.locator('.actor-films button').filter({ hasText: '导入样片' }).click()
    await hidden()
    await p.locator('.movie-info').getByText('模拟演员').waitFor()
    await click('Holiday.S01E04.1080p')
    await click('刮削影片…')
    await p.locator('input[name=query]').waitFor()
    await p.waitForFunction(() => document.querySelector('input[name=query]')?.value === 'Holiday')
    assert.equal(await p.evaluate(() => window.general.length), 1)
    assert.equal(
      await dialog.getByRole('button', { name: '剧集', exact: true }).getAttribute('aria-pressed'),
      'true',
    )
    await dialog.getByRole('button', { name: '普通电影', exact: true }).click()
    await click('按片名查询')
    await btn('采用资料').waitFor()
    await snap('ordinary')
    await click('应用影片信息')
    await hidden()
    assert.equal((await savedFilm('影片候选')).details.code, '')
    await shelf('分集演示').click()
    await click('手动分集标题')
    await p.locator('.actor-link').filter({ hasText: '模拟演员' }).click()
    await p.getByText('仅供界面测试的演员简介').waitFor()
    await p.locator('.actor-films button').first().click()
    await hidden()
    assert.equal(await p.evaluate(() => window.general.length), 2)
    console.log(
      'PASS local cast across libraries, manual person search, persistent profile, ordinary title lookup only on click',
    )
    console.log('PASS managed episode auto lookup, hand edits, season/episode protection, per-import opt-out')

    console.log(
      'PASS movie imports, ambiguous identifiers skipped, deduplication, multiple providers, both covers, cancellation, preview and apply',
    )
    picked = undefined
    await shelf('试音室').click()
    console.log(
      'PASS local NFO, user review/apply, hidden movie library, timeline stable across stale mpv responses',
    )
    await click('返回资源类型')
    await click('切换媒体库')
    await click('临时工作室')
    await click('全部媒体')
    assert.equal(await privateShelf.count(), 0)
    assert.equal(await shelf('试音室').count(), 0)
    await shelf('家庭电影').click()
    await click('隐藏此库')
    await btn('取消隐藏').waitFor()
    await click('返回资源类型')
    await click('切换媒体库')
    await click('本机媒体库')
    await click('全部媒体')
    await shelf('试音室').waitFor()
    assert.equal(await shelf('家庭电影').count(), 0)
    await snap('hidden-shelves')
    await click('立即锁定')
    await shelf('试音室').waitFor({ state: 'detached' })
    await click('全部媒体')
    assert.equal(await shelf('我的媒体库').count(), 0)
    assert.equal(await shelf('测试电影').count(), 0)
    assert.equal(await btn('清晨样片').count(), 0)
    await click('返回资源类型')
    await click('切换媒体库')
    await click('临时工作室')
    await click('电影')
    await btn('晨光片段').waitFor()
    assert.equal(await btn('晨光片段').count(), 1)
    assert.equal(await shelf('家庭电影').count(), 0)
    await click('返回资源类型')
    await click('切换媒体库')
    await click('本机媒体库')
    await click('全部媒体')
    console.log(
      'PASS shared unlock across locations, encrypted area isolated, lock revokes hidden shelves everywhere',
    )
    await click('本机设置')
    await click('密码入口')
    await unlock()
    await shelf('试音室').waitFor()
    await shelf('我的媒体库').click()
    await click('进入媒体库')
    await btn('媒体库设置').waitFor()
    assert.equal(await btn('媒体库').count(), 0)
    await btn('返回上一级').waitFor()
    await click('立即锁定')
    await click('全部媒体')
    await btn('本机设置').waitFor()
    assert.equal(await shelf('我的媒体库').count(), 0)
    await click('本机设置')
    await click('密码入口')
    await unlock()
    await shelf('试音室').waitFor()
    await shelf('我的媒体库').click()
    await click('取消隐藏')
    await btn('隐藏此库').waitFor()
    await click('立即锁定')
    await click('全部媒体')
    await shelf('我的媒体库').waitFor()
    assert.equal(await shelf('试音室').count(), 0)
    console.log(
      'PASS hide and unhide main, locked startup, create hidden music library, single unlock and book routing',
    )
    await click('返回资源类型')
    await click('电子书')
    await p.getByText('媒体库为空').waitFor()
    picked = undefined
    console.log(
      'PASS button contrast in both themes, both password entry points, real encrypted files, selected hidden shelf, wall/list, wrong password, unlock-only search and revocation',
    )
  }
  await p.reload()
  await click('本机媒体库')
  await click('电子书')
  await p.getByText('媒体库为空').waitFor()
  assert.equal(checks, 1)
  assert.deepEqual(installs, [])
  await click('媒体库设置')
  await click('配置')
  await click('检查更新')
  await click('查看更新 · v1.2.3')
  assert.equal(checks, 2)
  assert.deepEqual(installs, [])
  await click('下载并安装')
  await p.getByRole('alert').filter({ hasText: '更新包下载或签名验证失败' }).waitFor()
  assert.deepEqual(installs, ['1.2.3'])
  await dialog.getByRole('button', { name: '关闭', exact: true }).last().click()
  await hidden()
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
  for (const [name, layout] of [
    ['列表', 'list'],
    ['紧凑', 'compact'],
    ['网格', 'grid'],
  ]) {
    await click(name)
    const rows = p.locator('.ob-doc.ob-' + layout + ' .ob-tile:visible')
    await rows.filter({ hasText: 'Stone Roads' }).waitFor()
    assert.equal(await rows.count(), after.works.length)
    assert.equal(await rows.locator('.ob-art').count(), layout === 'compact' ? 0 : after.works.length)
  }
  const tile = p.locator('.ob-tile').filter({ hasText: 'Stone Roads' }).first()
  await tile.click()
  // Another program changes the library while this window is in the background.
  const stone = after.works.find((w) => w.title === 'Stone Roads').id
  const heading = p.locator('article h2')
  await p.evaluate(() => window.dispatchEvent(new Event('blur')))
  await dispatch('metadata', { metadata: 'edit', workID: stone, fields: { title: 'Paper Roads' } })
  await p.evaluate(() => window.dispatchEvent(new Event('focus')))
  await heading.getByText('Paper Roads').waitFor()
  // The click that brings the window back must not be undone by the refresh it causes.
  await p.evaluate(() => window.dispatchEvent(new Event('blur')))
  await dispatch('metadata', { metadata: 'reset', workID: stone })
  await btn('收藏').evaluate((button) => {
    window.dispatchEvent(new Event('focus'))
    button.click()
  })
  await heading.getByText('Stone Roads').waitFor()
  await btn('已收藏').waitFor()
  await click('已收藏')
  await btn('收藏').waitFor()
  await p.getByLabel('管理版本').click()
  await click('移入回收站')
  await p.locator('.inspector .local').waitFor({ state: 'hidden' })
  await click(/^媒体库回收站/)
  await click('恢复')
  await p.getByText('回收站为空').waitFor()
  await click('完成')
  await click('媒体库设置')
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
  // Replay a signed-in session and a failed refresh without sending credentials to a provider.
  await dialog.getByRole('button', { name: '首页', exact: true }).click()
  const unavailable = 'Z-Library 服务暂时不可用（HTTP 502），请稍后重试'
  await p.evaluate((message) => {
    const invoke = window.__TAURI_INTERNALS__.invoke
    const account = { host: 'account.example.org', enabled: true, fallback: true, connected: true, limit: 10 }
    let attempts = 0
    window.__TAURI_INTERNALS__.invoke = async (cmd, payload) => {
      if (cmd !== 'library' || payload.op !== 'provider') return invoke(cmd, payload)
      const action = payload.args.action ?? 'status'
      if (action === 'status') return { ...account, used: 0 }
      if (action !== 'profile') throw Error('Unexpected provider action ' + action)
      if (++attempts === 1) throw message
      return { ...account, used: 2 }
    }
  }, unavailable)
  await click('Z-Library')
  await dialog.getByText('今日剩余 10 / 10').waitFor()
  const checkmark = dialog.locator('.dl-heading .lucide-circle-check')
  await click('刷新配额')
  await dialog.getByText('配额未知').waitFor()
  assert.equal(await dialog.getByRole('alert').innerText(), unavailable)
  assert.equal(await dialog.getByText(/今日剩余/).count(), 0)
  assert.equal(await checkmark.count(), 0)
  assert(await btn('退出并清除会话').isEnabled())
  await snap('z-library-unavailable')
  await click('刷新配额')
  await dialog.getByText('今日剩余 8 / 10').waitFor()
  assert.equal(await checkmark.count(), 1)
  assert.equal(await dialog.getByRole('alert').count(), 0)
  await click('完成')
  await hidden()
  await p.reload()
  // Replay an interrupted queue with no download, login or network access.
  await p.evaluate(() => {
    const invoke = window.__TAURI_INTERNALS__.invoke
    const id = 'a'.repeat(32)
    const actions = (window.queueActions = [])
    const job = {
      id,
      title: 'Stone Roads',
      created: Date.now(),
      workID: 1,
      editionCode: 'eng',
      file: { md5: 'd'.repeat(32), 格式: 'epub', 大小: 320000 },
    }
    const failure = {
      error: '镜像返回 HTTP 504',
      failures: [
        { name: 'Example A', reason: '镜像返回 HTTP 504' },
        { name: 'Example B', reason: '镜像返回 HTTP 404' },
      ],
    }
    let status = {
      ...failure,
      state: 'retrying',
      retry: 1,
      retryAt: Date.now() / 1000 + 120,
      fallbackStatus: '仅重试普通镜像，不消耗账号配额',
    }
    const warning = '备用来源可能已扣除配额，请先核对后再试'
    window.__TAURI_INTERNALS__.invoke = async (cmd, payload) => {
      if (cmd !== 'library') return invoke(cmd, payload)
      const { op, args } = payload
      if (op === 'history')
        return args.items
          ? {}
          : [
              { ...job, status },
              { ...job, id: 'b'.repeat(32), status: { ...failure, state: 'failed' } },
              {
                ...job,
                id: 'c'.repeat(32),
                title: 'Ocean Notes',
                file: { ...job.file, md5: 'e'.repeat(32) },
                status: { state: 'failed', error: '连接来源失败', fallbackStatus: warning },
              },
            ]
      if (op === 'enqueue') {
        actions.push(['retry', args.md5, args.mirrorsOnly, 'ticket' in args])
        throw '镜像连接失败或超时'
      }
      if (op === 'jobs') {
        if (args.retryNow || args.cancel) {
          actions.push([args.retryNow ? 'wake' : 'cancel', ...args.tokens])
          status = { state: args.retryNow ? 'running' : 'cancelled' }
        }
        return { jobs: { [id]: status } }
      }
      if (op === 'provider' && !args.action)
        return { host: 'account.example.org', enabled: true, connected: false }
      return invoke(cmd, payload)
    }
  })
  await click('本机媒体库')
  await click('电子书')
  await click('下载中心')
  await dialog.getByText(/第 1\/3 次重试/).waitFor()
  await dialog
    .getByText(/来源失败详情/)
    .first()
    .click()
  await dialog.getByText('镜像返回 HTTP 404', { exact: true }).first().waitFor()
  await snap('download-retry')
  await click('重试')
  await p.getByText('此文件已在下载队列中。').waitFor()
  await click('立即重试')
  await dialog.getByText('正在下载并校验').waitFor()
  await click('取消下载')
  await dialog.getByText('已取消').waitFor()
  await dialog.getByText('备用来源可能已扣除配额，请先核对后再试').waitFor()
  await click('仅重试普通镜像')
  await dialog.getByText('镜像连接失败或超时', { exact: true }).waitFor()
  assert.deepEqual(await p.evaluate(() => window.queueActions), [
    ['wake', 'a'.repeat(32)],
    ['cancel', 'a'.repeat(32)],
    ['retry', 'e'.repeat(32), true, false],
  ])
  await dialog
    .locator('section')
    .filter({ hasText: 'Stone Roads' })
    .getByRole('button', { name: '在 Z-Library 查找版本' })
    .click()
  await dialog.getByText('Stone Roads', { exact: true }).waitFor()
  await click('完成')
  await hidden()
  await p.reload()
  await click('本机媒体库')
  await click('电子书')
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
  await click('数据库管理…')
  await btn('检查数据库').waitFor()
  assert.equal(await dialog.getByText(/Star Trek Library|选择原版数据目录/).count(), 0)
  await click('完成')
  await hidden()
  await click('书目管理')
  await click('书目数据包…')
  await btn('选择书目包…').waitFor()
  assert.equal(await dialog.getByText(/Star Trek Library|选择原版数据目录/).count(), 0)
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
    await click('本机媒体库')
    await click('电子书')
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
    await click('本机媒体库')
    await click('电子书')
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
  await click('本机媒体库')
  await click('电子书')
  await p.locator('.ob-tile').first().waitFor()
  await snap('books')
  await click('媒体库设置')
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
  assert.equal(await driver.close(), 0)
  fs.rmSync(tmp, { recursive: true })
}
