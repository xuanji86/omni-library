import { desktopDriver } from './desktop.mjs'
import { spawn, spawnSync } from 'node:child_process'
import { once } from 'node:events'
import { randomBytes, createHash } from 'node:crypto'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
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
  const hash = createHash('md5').update(readFileSync('tests/fixtures/example.epub')).digest('hex')
  const csv = path.join(tmp, 'identifiers.csv')
  const bundle = path.join(tmp, 'identifiers.omnicatalog')
  const generateIndex = (ids, columns = ',md5,isbn') => {
    writeFileSync(
      csv,
      'id,title,author,series,language,year,category,cover' +
        columns +
        '\n' +
        ids
          .map(
            (row, i) => (i ? '302,Example Book' : '301,Field Notes') + ',,Series,eng,2021,小说,' + row + '\n',
          )
          .join(''),
    )
    return spawnSync('python3', ['docs/catalog/make_catalog.py', csv, bundle], { encoding: 'utf8' })
  }
  assert.equal(generateIndex([''], '').status, 0)
  rmSync(bundle)
  for (const rows of [
    [',abc,'],
    [',,9780306406150'],
    [',,0306406154'],
    [',' + hash + ',', ',' + hash.toUpperCase() + ','],
  ]) {
    assert.notEqual(generateIndex(rows).status, 0)
  }
  const generated = generateIndex([',' + hash.toUpperCase() + ',0-306-40615-2', ',,0-8044-2957-x'])
  assert.equal(generated.status, 0, generated.stderr)
  form.set('file', new Blob([readFileSync(bundle)]), 'identifiers.omnicatalog')
  const upload = await fetch(api + 'upload', {
    method: 'POST',
    headers: { Authorization: headers.Authorization },
    body: form,
  })
  assert.equal(upload.status, 200, await upload.text())
  const state = await rpc('bootstrap')
  const record = state.works.find((w) => w.id === 301)
  assert.equal(record.isbn, '9780306406157')
  assert.equal(record.md5, hash)
  assert(record.searchable.includes(hash))
  assert.equal(record.nfiles, 0)
  assert.equal(state.works.find((w) => w.id === 302).isbn, '9780804429573')
  const detail = await rpc('detail', { id: 301 })
  assert.equal(detail.md5, hash)
  assert.deepEqual(detail.files, [])
  const result = await rpc('lookup', { md5: hash.toUpperCase(), sources: [] })
  assert.equal(result.candidates[0].fields.isbn, record.isbn)
  assert.equal(result.candidates[0].fields.title, record.title)
  assert.equal(result.candidates[0].strong, false)
  const conflict = await rpc('lookup', { md5: hash, isbn: '9780804429573', sources: [] })
  assert.equal(conflict.identifierConflict, true)
  assert(conflict.candidates.every((h) => !h.strong))
  const exported = await post('catalog', {}, 'download')
  assert.equal(exported.status, 200)
  const reimport = new FormData()
  reimport.append('request', JSON.stringify({ op: 'catalog', args: { action: 'install' } }))
  reimport.append('file', await exported.blob(), 'again.omnicatalog')
  await rpc('catalog', { action: 'rollback' })
  assert.equal(
    (
      await fetch(api + 'upload', {
        method: 'POST',
        headers: { Authorization: headers.Authorization },
        body: reimport,
      })
    ).status,
    200,
  )
  assert.equal((await rpc('detail', { id: 301 })).md5, hash)
  assert.equal((await post('lookup', { md5: 'invalid', sources: [] })).status, 400)
  assert.equal((await post('lookup', { md5: hash, sources: ['MD5'] })).status, 400)
  await rpc('settings', { md5Lookup: 'https://metadata.example.org/books/{md5}' })
  const prefs = await (await post('preferences_export', {}, 'download')).json()
  assert(!Object.hasOwn(prefs.values, 'md5Lookup'))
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
  await btnTypes()
  async function btnTypes() {
    await p.getByRole('heading', { name: '资源类型' }).waitFor()
    assert.equal(await p.locator('.location-card').count(), 0)
    await click('电子书')
  }
  const viewport = p.viewportSize()
  await p.setViewportSize({ width: 390, height: 844 })
  await click('更多')
  const bar = await p.locator('.ob-toolbar').boundingBox()
  const field = await p.locator('.ob-toolbar input').boundingBox()
  assert(field.y + field.height <= bar.y + bar.height, '搜索框不能被侧栏或内容区遮挡')
  await click('首页')
  await p.setViewportSize(viewport)
  await p.locator('.ob-tile').filter({ hasText: 'Field Notes' }).first().click()
  await click('编辑信息与刮削')
  const editor = p.locator('dialog')
  await editor.locator('input[aria-label="MD5"]').waitFor()
  await p.waitForFunction(
    (expected) => document.querySelector('input[aria-label="MD5"]')?.value === expected,
    hash,
  )
  assert.equal(await editor.locator('input[aria-label="ISBN"]').inputValue(), '9780306406157')
  assert.equal(await editor.getByRole('checkbox', { name: 'MD5', exact: true }).isChecked(), false)
  for (const source of state.lookupSources)
    await editor.getByRole('checkbox', { name: source, exact: true }).uncheck()
  await click('匹配当前库')
  await editor.getByText('MD5 候选', { exact: true }).waitFor()
  await p.screenshot({ path: '.build/verification/md5-lookup.png' })
  await editor.getByRole('button', { name: '关闭', exact: true }).last().click()
  await rpc('settings', { md5Lookup: '' })
  await rpc('catalog', { action: 'rollback' })
  await click('刷新媒体库')
  await p.getByText('媒体库为空').waitFor()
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
  assert.equal(snapshot.works[0].local[0].md5, hash)
  const fromLibrary = await rpc('lookup', { md5: hash, sources: [] })
  assert.equal(fromLibrary.candidates[0].fields.title, 'Stone Roads')
  assert.equal(snapshot.works.length, 1)
  assert.equal(snapshot.shelf.books[snapshot.works[0].id], '1')
  assert(!JSON.stringify(snapshot).includes(tmp))
  const grant = await post('book', { file: snapshot.works[0].local[0].file }, 'grant-file')
  assert.equal(grant.status, 200)
  const { ticket } = await grant.json()
  const url = origin + '/fetch/' + ticket
  const cookie = grant.headers.get('set-cookie').split(';')[0]
  assert.equal((await fetch(url)).status, 401)
  const streamResponse = await fetch(url, { headers: { Cookie: cookie } })
  assert.equal(streamResponse.status, 200)
  assert.deepEqual(Buffer.from(await streamResponse.arrayBuffer()), readFileSync(book))
  assert.equal((await fetch(url, { headers: { Cookie: cookie } })).status, 401)
  console.log('PASS cookie-bound download, byte match and single redemption')
  const download = p.waitForEvent('download')
  await click('下载到设备')
  assert.deepEqual(readFileSync(await (await download).path()), readFileSync(book))
  await p.screenshot({ path: '.build/verification/web.png' })
  // Exercise the desktop Rust HTTP client through the actual React switch.
  // Only the native window, file choosers and IPC transport are replaced.
  process.env.OMNI_TEST_ORIGIN = origin
  driver = desktopDriver()
  delete process.env.OMNI_TEST_ORIGIN
  const desktop = await browser.newPage({ viewport: { width: 1280, height: 820 } })
  desktop.setDefaultTimeout(15000)
  const localCopy = path.join(tmp, 'copy.epub')
  const pick = () => [path.resolve('tests/fixtures/note.pdf')]
  await driver.attach(desktop, errors, pick, () => localCopy)
  desktop.on('pageerror', (e) => errors.push(String(e)))
  // Do not charge a cold Cargo build against the UI interaction timeout.
  await driver.dispatch('locations', { req: { action: 'list' } })
  await desktop.goto(origin)
  await desktop.getByRole('button', { name: '本机媒体库', exact: true }).click()
  await desktop.getByRole('button', { name: '电子书', exact: true }).click()
  await desktop.getByText('媒体库为空').waitFor()
  const press = (name) => desktop.getByRole('button', { name, exact: true }).click()
  await press('返回上一级')
  await press('切换媒体库')
  await press('自部署服务器')
  await desktop.getByLabel('服务端地址').fill(origin)
  await desktop.getByLabel('访问令牌').fill(token)
  await press('连接服务端')
  await press('电子书')
  await desktop.locator('.ob-tile').filter({ hasText: 'Stone Roads' }).first().click()
  await press('已收藏')
  await desktop.getByRole('button', { name: '收藏', exact: true }).waitFor()
  await click('刷新媒体库')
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
  // Reuse the connected Rust session with the iPad toolbar and real remote label.
  const pad = await browser.newPage({
    userAgent: 'Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X) AppleWebKit/605.1.15',
    viewport: { width: 1376, height: 1032 },
    hasTouch: true,
    colorScheme: 'dark',
  })
  pad.setDefaultTimeout(8000)
  await driver.attach(pad, errors, pick)
  await pad.goto(origin)
  await pad.getByRole('button', { name: '电子书', exact: true }).tap()
  const connection = pad.locator('html.ios .ob-conn')
  await connection.waitFor()
  assert.equal(await connection.innerText(), '服务端')
  for (const width of [1376, 1101]) {
    await pad.setViewportSize({ width, height: 1032 })
    const refresh = pad.getByRole('button', { name: '刷新媒体库' })
    const box = await connection.boundingBox()
    const next = await refresh.boundingBox()
    await pad.locator('.ob-toolbar').screenshot({ path: '.build/verification/ipad-' + width + '.png' })
    assert.equal(await connection.evaluate((b) => b.scrollWidth <= b.clientWidth), true, '服务端内容溢出按钮')
    assert(box.x + box.width < next.x && next.width >= 44, '刷新媒体库需要独立的触控区域')
  }
  // A split-view resize must not turn a pinned sidebar into an open drawer.
  const sidebar = pad.locator('.ob-sidebar')
  await sidebar.waitFor()
  await pad.setViewportSize({ width: 507, height: 820 })
  await sidebar.waitFor({ state: 'hidden' })
  await pad.getByRole('button', { name: '显示边栏' }).tap()
  await sidebar.waitFor()
  await pad.keyboard.press('Escape')
  await sidebar.waitFor({ state: 'hidden' })
  await pad.setViewportSize({ width: 1101, height: 1032 })
  await sidebar.waitFor()
  await pad.keyboard.press('Control+Meta+s')
  await sidebar.waitFor({ state: 'hidden' })
  await pad.setViewportSize({ width: 390, height: 844 })
  await pad.getByRole('button', { name: '更多', exact: true }).tap()
  await pad.getByRole('button', { name: '紧凑', exact: true }).tap()
  await pad.locator('.ob-doc.ob-compact .ob-tile').filter({ hasText: 'Stone Roads' }).first().tap()
  await pad.locator('.inspector').waitFor()
  await pad.locator('[data-ios-back]').tap()
  await pad.locator('.inspector').waitFor({ state: 'hidden' })
  await pad.setViewportSize({ width: 1101, height: 1032 })
  await connection.waitFor()
  assert.equal(await sidebar.count(), 0, 'A manually hidden sidebar should stay hidden')
  await connection.tap()
  await pad.getByRole('button', { name: '断开并返回首页' }).waitFor()
  await pad.close()
  const phone = await browser.newPage({
    userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15',
    viewport: { width: 320, height: 640 },
    hasTouch: true,
    reducedMotion: 'reduce',
  })
  phone.setDefaultTimeout(8000)
  await driver.attach(phone, errors, pick)
  await phone.goto(origin)
  const tap = (name) => phone.getByRole('button', { name, exact: true }).tap()
  await tap('有声书')
  const pathTitle = phone.locator('.place-path')
  await pathTitle.waitFor()
  assert(await pathTitle.evaluate((el) => el.scrollWidth <= el.clientWidth), 'Phone toolbar clips its title')
  for (const control of await phone.locator('.ob-toolbar button:visible').all()) {
    const rect = await control.boundingBox()
    assert(rect.width >= 44 && rect.height >= 44, 'Phone toolbar target smaller than 44pt')
  }
  await tap('更多')
  const sheet = phone.locator('dialog[open]')
  await sheet.waitFor()
  assert.equal(await sheet.evaluate((el) => getComputedStyle(el).animationName), 'none')
  await sheet.getByRole('button', { name: '新建库', exact: true }).tap()
  await phone.getByRole('dialog', { name: '新建库' }).waitFor()
  await tap('关闭')
  await tap('搜索')
  await phone.locator('.phone-find-open input').fill('demo')
  await tap('完成')
  await phone.locator('.phone-query').waitFor()
  await phone.close()
  console.log('PASS iPad split-view navigation and compact iPhone controls, sheet, search and reduced motion')
  {
    // The iPhone audiobook player on a remote library. WebKit is not available
    // here, so the native reports about the link are sent by hand.
    const shelf = await rpc('libraries', { action: 'create', kind: 'audiobook', name: '路上' })
    const songs = await rpc('libraries', { action: 'create', kind: 'music', name: '随身听' })
    for (const [i, title] of ['出发', '隧道', '晚风'].entries()) {
      const form = new FormData()
      const args =
        i < 2 ? { shelf: shelf.id, title, collection: '远行', number: i + 1 } : { shelf: songs.id, title }
      form.append('request', JSON.stringify({ op: 'media_add', args }))
      form.append('file', new Blob(['fLaC-' + title]), i + '.flac')
      const res = await fetch(origin + '/api/v1/upload', {
        method: 'POST',
        headers: { Authorization: 'Bearer ' + token },
        body: form,
      })
      assert.equal(res.status, 200)
    }
    process.env.OMNI_TEST_ORIGIN = origin
    const road = desktopDriver()
    delete process.env.OMNI_TEST_ORIGIN
    try {
      const p = await browser.newPage({
        userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15',
        viewport: { width: 393, height: 852 },
        hasTouch: true,
        colorScheme: 'dark',
        bypassCSP: true,
      })
      p.setDefaultTimeout(8000)
      p.on('pageerror', (e) => errors.push(String(e)))
      await road.attach(p, errors, () => null)
      await p.addInitScript(() => {
        // One minute of silence stands in for the native media scheme.
        const wav = new DataView(new ArrayBuffer(44 + 8000 * 60))
        const text = (at, s) => [...s].forEach((c, i) => wav.setUint8(at + i, c.charCodeAt(0)))
        text(0, 'RIFF')
        wav.setUint32(4, wav.byteLength - 8, true)
        text(8, 'WAVEfmt ')
        wav.setUint32(16, 16, true)
        wav.setUint16(20, 1, true)
        wav.setUint16(22, 1, true)
        wav.setUint32(24, 8000, true)
        wav.setUint32(28, 8000, true)
        wav.setUint16(32, 1, true)
        wav.setUint16(34, 8, true)
        text(36, 'data')
        wav.setUint32(40, wav.byteLength - 44, true)
        for (let i = 44; i < wav.byteLength; i++) wav.setUint8(i, 128)
        const silence = URL.createObjectURL(new Blob([wav], { type: 'audio/wav' }))
        const { set } = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, 'src')
        window.plays = []
        Object.defineProperty(HTMLMediaElement.prototype, 'src', {
          set(url) {
            window.plays.push(url)
            set.call(this, silence)
          },
        })
        window.report = (state, since = 0) =>
          window.nativeEvent('audio-link', { play: window.plays.at(-1).split('=')[1], state, since })
        const session = navigator.mediaSession
        const bind = session.setActionHandler.bind(session)
        window.commands = {}
        session.setActionHandler = (action, handler) => {
          bind(action, handler)
          window.commands[action] = handler
        }
        // In iOS the last element to play or pause can become Now Playing.
        window.audioOrder = []
        for (const method of ['play', 'pause']) {
          const original = HTMLMediaElement.prototype[method]
          HTMLMediaElement.prototype[method] = function () {
            const chapter = this === document.querySelector('.ab-player audio')
            if (chapter && method === 'play') window.canPauseBeforePlay = !!window.commands.pause
            window.audioOrder.push((chapter ? 'chapter ' : 'silence ') + method)
            return original.call(this)
          }
        }
      })
      await p.goto(origin)
      const btn = (name) => p.getByRole('button', { name, exact: true })
      const tap = (name) => btn(name).tap()
      await tap('自部署服务器')
      await p.getByLabel('服务端地址').fill(origin)
      await p.getByLabel('访问令牌').fill(token)
      await tap('连接服务端')
      await tap('有声书')
      await tap('远行')
      await tap('开始收听')
      const audio = p.locator('.ab-player audio')
      const state = () =>
        audio.evaluate((a) => ({ paused: a.paused, time: a.currentTime, controls: a.controls }))
      const moving = (past) =>
        p.waitForFunction((t) => {
          const a = document.querySelector('.ab-player audio')
          return !a.paused && a.currentTime > t
        }, past)
      const trouble = p.locator('.ab-lost')
      await btn('暂停').waitFor()
      await moving(3)
      assert(await p.evaluate(() => window.canPauseBeforePlay), 'pause must be bound during chapter loading')
      assert.equal((await state()).controls, false, 'WebKit controls can stay blank')
      assert.match(await p.evaluate(() => window.plays[0]), /^omnimedia:\/\/localhost\/remote-\w+-\d+\?play=/)
      for (const name of ['暂停', '上一章', '下一章']) {
        const box = await btn(name).boundingBox()
        assert(box.width >= 44 && box.height >= 44, name + ' is smaller than 44pt')
      }

      // A late block stops the clock where the sound stopped, without a word.
      await p.evaluate(() => {
        Object.defineProperty(document, 'hidden', { configurable: true, value: true })
        window.audioOrder.length = 0
        window.report('late', 1500)
      })
      await p.waitForFunction(() => document.querySelector('.ab-player audio').paused)
      const place = Number(await p.getByLabel('播放进度').inputValue())
      assert(place < (await state()).time - 1.2, 'the place must go back to the last sound')
      assert.equal(await trouble.count(), 0)
      await btn('暂停').waitFor()
      await p.evaluate(() => window.report('waiting', 5000))
      await trouble.getByText('连接中断，正在重连…').waitFor()
      await btn('暂停').waitFor()
      await p.screenshot({ path: '.build/verification/phone-lost.png' })
      await p.evaluate(() => window.report('ok'))
      await trouble.waitFor({ state: 'detached' })
      await moving(place + 0.5)
      assert((await state()).time < place + 4, 'nothing may be skipped')
      assert.deepEqual(
        await p.evaluate(() => window.audioOrder),
        ['chapter pause', 'silence play', 'silence pause', 'chapter play'],
        'the paused keepalive must not replace the playing chapter in Now Playing',
      )
      await p.evaluate(() => {
        window.report('late')
        window.commands.stop()
        window.report('ok')
        delete document.hidden
      })
      await btn('播放').waitFor()
      assert((await state()).paused)
      await p.evaluate(() => window.commands.play())
      await moving(place + 1)
      assert.equal(
        await p.evaluate(() => window.plays.length),
        1,
        'a short outage does not load the chapter again',
      )

      // Pausing during an outage wins over the reconnect.
      await p.evaluate(() => (window.report('late', 0), window.report('waiting', 0)))
      await trouble.waitFor()
      await tap('暂停')
      await trouble.waitFor({ state: 'detached' })
      await p.evaluate(() => window.report('ok'))
      await btn('播放').waitFor()
      await p.waitForTimeout(300)
      assert((await state()).paused)
      await tap('播放')
      await moving((await state()).time)

      // After the native side gave up, retry starts a new play at the same place.
      await p.evaluate(
        () => (window.report('late', 0), window.report('waiting', 0), window.report('lost', 0)),
      )
      await trouble.getByText('无法连接服务端，请检查网络。').waitFor()
      const left = Number(await p.getByLabel('播放进度').inputValue())
      await tap('重试')
      await trouble.waitFor({ state: 'detached' })
      await moving(left)
      assert.equal(await p.evaluate(() => new Set(window.plays).size), 2)
      // Reports about the abandoned play change nothing.
      await p.evaluate(() =>
        window.nativeEvent('audio-link', { play: window.plays[0].split('=')[1], state: 'lost', since: 0 }),
      )
      await p.waitForTimeout(200)
      assert.equal(await trouble.count(), 0)

      // A file the server refuses is an error, and the start button comes back.
      await p.evaluate(() => window.report('refused'))
      await p.getByRole('alert').getByText('章节无法播放，请检查文件位置或音频格式。').waitFor()
      await p.getByRole('button', { name: /^继续收听/ }).waitFor()
      const saved = (await rpc('libraries', { action: 'browse' })).items.find((x) => x.library === shelf.id)
        .assets[0].position
      assert(saved >= Math.floor(place) && saved <= Math.ceil(left) + 3, 'saved ' + saved)
      // Its element must not run on in silence.
      assert.equal(await p.locator('.ab-player audio').evaluate((a) => a.paused), true)

      // The speed holds for the next chapter, and the end of the slider leads there.
      await p.getByRole('button', { name: /^继续收听/ }).tap()
      await btn('暂停').waitFor()
      await moving(saved)
      await p.getByLabel('倍速').selectOption('1.5')
      await tap('暂停')
      const bar = await p.getByLabel('播放进度').boundingBox()
      await p.touchscreen.tap(bar.x + bar.width - 2, bar.y + bar.height / 2)
      await tap('播放')
      await p.locator('.ab-player h3').filter({ hasText: '隧道' }).waitFor()
      await moving(0.5)
      assert.equal(await audio.evaluate((a) => a.playbackRate), 1.5)
      await p.screenshot({ path: '.build/verification/phone-speed.png' })

      // Nothing on the music player hears about the link, so it fetches directly.
      await p.goto(origin)
      await tap('音乐')
      await tap('晚风')
      await tap('播放')
      await p.locator('audio[src*="?clip="]').waitFor({ state: 'attached' })
      console.log('PASS iPhone audiobook controls through late, lost, paused, retried and refused audio')
    } finally {
      await road.close()
    }
  }
  await press('媒体库连接')
  await press('断开并返回首页')
  await press('本机媒体库')
  await press('电子书')
  await desktop.getByText('媒体库为空').waitFor()
  await assert.rejects(bridge('rpc', { address: origin, call: { op: 'bootstrap', args: {} } }), /断开/)
  await click('媒体库连接')
  await click('退出登录')
  await p.getByLabel('访问令牌').waitFor()
  assert.equal(await p.getByLabel('访问令牌').inputValue(), '')
  const spaces = (call) => fetch(api + 'spaces', { method: 'POST', headers, body: JSON.stringify(call) })
  assert.equal((await fetch(api + 'spaces', { method: 'POST' })).status, 401)
  const makeSpace = { id: randomBytes(16).toString('hex'), action: 'create', name: '新工作室' }
  assert.equal((await spaces(makeSpace)).status, 200)
  assert.equal((await spaces(makeSpace)).status, 200)
  assert.equal((await (await spaces({ action: 'list' })).json()).length, 2)
  const encryptedId = randomBytes(16).toString('hex')
  assert.equal(
    (await spaces({ id: encryptedId, action: 'create', name: '加密样本', encrypted: true })).status,
    200,
  )
  const scoped = (id, op, args) =>
    fetch(api + 'rpc', {
      method: 'POST',
      headers: { ...headers, 'x-omni-space': id },
      body: JSON.stringify({ op, args }),
    })
  assert.equal((await scoped(encryptedId, 'bootstrap', {})).status, 400)
  assert.equal((await scoped('../x', 'bootstrap', {})).status, 400)
  assert.equal((await (await scoped(makeSpace.id, 'bootstrap', {})).json()).works.length, 0)
  assert.equal(
    (
      await scoped(makeSpace.id, 'import', {
        manual: true,
        newTitle: '仅在新库',
        series: '系列',
        language: '中文',
        category: '小说',
      })
    ).status,
    200,
  )
  assert.equal((await rpc('bootstrap')).works.length, 2)
  await p.getByLabel('访问令牌').fill(token)
  await click('连接服务端')
  await p.getByRole('heading', { name: '云端媒体库' }).waitFor()
  await p.getByText('新工作室', { exact: true }).waitFor()
  assert(await p.getByRole('button', { name: '加密样本' }).isDisabled())
  await p.screenshot({ path: '.build/verification/cloud-spaces.png' })
  await click('新工作室')
  await click('电子书')
  await p.locator('.ob-tile').filter({ hasText: '仅在新库' }).first().waitFor()
  await click('返回上一级')
  await click('切换云端库')
  await click('云端媒体库')
  await click('电子书')
  await p.locator('.ob-tile').filter({ hasText: 'Stone Roads' }).first().waitFor()
  assert.equal(await p.getByText('仅在新库').count(), 0)
  console.log('PASS cloud roots, idempotency, Web switching, encrypted and invalid scopes rejected')
  if (process.platform === 'darwin') {
    // Both the home and the cloud are temporary, and the credential store is
    // process-local. Use real APFS encryption, HTTP and libgit2 via the fixture.
    await press('返回上一级')
    await press('切换媒体库')
    await press('新建本机媒体库')
    await desktop.getByLabel('媒体库名称').fill('配对试验')
    await desktop.getByLabel(/同时在云端创建/).check()
    await press('继续配对')
    await desktop.getByLabel('服务器地址').fill(origin)
    await desktop.getByLabel('访问令牌').fill(token)
    await desktop.getByLabel('备份密码', { exact: true }).fill('synthetic-password')
    await desktop.getByLabel('确认备份密码').fill('synthetic-password')
    await desktop.getByLabel(/我同意在本机钥匙串/).check()
    await driver.withVolume('create', () => press('创建并配对'))
    const paired = desktop.locator('.location-card').filter({ hasText: '配对试验' })
    await paired.waitFor()
    await paired.click()
    await desktop.getByLabel('备份密码', { exact: true }).fill('wrong-pass')
    await press('解锁并打开')
    await desktop.getByRole('alert').filter({ hasText: '解锁加密卷' }).waitFor()
    await desktop.getByLabel('备份密码', { exact: true }).fill('synthetic-password')
    await desktop.evaluate(() => {
      const prev = window.__TAURI_INTERNALS__.invoke
      window.__TAURI_INTERNALS__.invoke = async (cmd, a) => {
        const r = await prev(cmd, a)
        if (cmd === 'paired' && a.req.action === 'open') window.testSession = r.session
        return r
      }
    })
    await driver.withVolume('open', () => press('解锁并打开'))
    await press('版本历史')
    await desktop.getByText('初始版本', { exact: true }).waitFor()
    const active = await desktop.evaluate(() => window.testSession)
    assert(active)
    const sample = await driver.dispatch(
      'libraries',
      { action: 'create', kind: 'movie', name: '旅行影像' },
      active,
    )
    const sourceVideo = path.join(tmp, '海边.mkv')
    writeFileSync(sourceVideo, Buffer.from([26, 69, 223, 163, 1, 2, 3, 4]))
    writeFileSync(path.join(tmp, '海边.zh.srt'), '1\n00:00:00,000 --> 00:00:10,000\nTEST\n')
    await driver.dispatch('media_add', { title: '海边', path: sourceVideo, shelf: sample.id }, active)
    await press('立即同步')
    await desktop.getByText('更新媒体库', { exact: true }).waitFor()
    await press('比较版本')
    await desktop.getByText(/共 [1-9][0-9]* 项差异/).waitFor()
    await desktop.screenshot({ path: '.build/verification/paired-history.png' })
    await desktop.locator('dialog').getByRole('button', { name: '关闭', exact: true }).click()
    await press('按需下载')
    await desktop.getByText(/已选 0 个/).waitFor()
    await desktop.locator('dialog').getByRole('button', { name: '关闭', exact: true }).click()
    await driver.withVolume('leave', () => press('锁定并返回'))
    await paired.waitFor()
    await assert.rejects(driver.dispatch('libraries', { action: 'list' }, active), /切换/)
    process.env.OMNI_TEST_ORIGIN = origin
    const otherDevice = desktopDriver()
    delete process.env.OMNI_TEST_ORIGIN
    const second = await browser.newPage({ viewport: { width: 1260, height: 860 }, colorScheme: 'dark' })
    second.setDefaultTimeout(15000)
    try {
      await otherDevice.attach(second, errors, pick, () => localCopy)
      const hit = (name) => second.getByRole('button', { name, exact: true }).click()
      await second.goto(origin)
      await hit('自部署服务器')
      await second.getByLabel('服务端地址').fill(origin)
      await second.getByLabel('访问令牌').fill(token)
      await hit('连接服务端')
      await hit('配对试验')
      await second.getByLabel('备份密码', { exact: true }).fill('synthetic-password')
      await second.getByLabel(/我同意在本机钥匙串/).check()
      await otherDevice.withVolume('restore', () => hit('仅重建目录'))
      await second.locator('.location-card').filter({ hasText: '配对试验' }).click()
      await second.getByLabel('备份密码', { exact: true }).fill('synthetic-password')
      await otherDevice.withVolume('open', () => hit('解锁并打开'))
      await hit('按需下载')
      const entries = second.locator('.pair-list label')
      await entries.nth(1).waitFor()
      assert.equal(await entries.filter({ hasText: '仅云端' }).count(), 2)
      assert.equal(await second.locator('.pair-list input:checked').count(), 0)
      await entries.filter({ hasText: '海边.mkv' }).click()
      await second.screenshot({ path: '.build/verification/pair-download.png' })
      await hit('确认下载')
      await second.getByText(/下载完成，校验通过/).waitFor()
      assert.equal(await entries.filter({ hasText: '可离线使用' }).count(), 1)
      await entries.filter({ hasText: '海边.mkv' }).click()
      await hit('移除本机下载')
      await entries.filter({ hasText: '海边.mkv' }).filter({ hasText: '仅云端' }).waitFor()
      await second.locator('dialog').getByRole('button', { name: '关闭', exact: true }).click()
      await hit('电影')
      await hit('海边')
      await hit('仅云端 · 下载此版本')
      await second.getByRole('button', { name: '在 Omni 内播放', exact: true }).waitFor()
      await hit('返回资源类型')
      await otherDevice.withVolume('leave', () => hit('锁定并返回'))
      await second.getByRole('heading', { name: '选择媒体库' }).waitFor()
      console.log(
        'PASS new desktop recovery, no default selection, one download, evict and restore in detail',
      )
    } finally {
      await second.close()
      await otherDevice.close()
    }
    console.log(
      'PASS paired desktop form, native encrypted disk, wrong password, Git timeline and locked exit',
    )
  }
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
