import { desktopDriver } from './desktop.mjs'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { randomBytes } from 'node:crypto'
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import assert from 'node:assert/strict'
import { chromium } from 'playwright'
const tmp = mkdtempSync(path.join(tmpdir(), 'omni-hub-'))
const token = randomBytes(32).toString('hex')
const svc = spawn(path.resolve('target/release/omni-server'), [], {
  env: {
    ...process.env,
    OMNI_TOKEN: token,
    OMNI_TOKEN_FILE: undefined,
    OMNI_DATA: path.join(tmp, 'data'),
    OMNI_BIND: '127.0.0.1:0',
    OMNI_WEB: path.resolve('dist'),
  },
  stdio: ['ignore', 'pipe', 'inherit'],
})
const exit = once(svc, 'exit')
const out = path.resolve('.build/verification')
mkdirSync(out, { recursive: true })
let browser, p
function wav(hz) {
  const rate = 16000
  const b = Buffer.alloc(44 + rate * 2 * 12)
  b.write('RIFF')
  b.writeUInt32LE(b.length - 8, 4)
  b.write('WAVEfmt ', 8)
  b.writeUInt32LE(16, 16)
  b.writeUInt16LE(1, 20)
  b.writeUInt16LE(1, 22)
  b.writeUInt32LE(rate, 24)
  b.writeUInt32LE(rate * 2, 28)
  b.writeUInt16LE(2, 32)
  b.writeUInt16LE(16, 34)
  b.write('data', 36)
  b.writeUInt32LE(b.length - 44, 40)
  for (let i = 44; i < b.length; i += 2) b.writeInt16LE(1000 * Math.sin((i * hz * Math.PI) / rate), i)
  return b
}
try {
  const base =
    'http://' +
    (await once(svc.stdout, 'data', { signal: AbortSignal.timeout(15000) }))[0]
      .toString()
      .trim()
      .split(' ')
      .at(-1)
  const headers = { Authorization: 'Bearer ' + token, 'Content-Type': 'application/json' }
  const send = (op, args, endpoint = 'rpc') =>
    fetch(base + '/api/v1/' + endpoint, { method: 'POST', headers, body: JSON.stringify({ op, args }) })
  async function rpc(op, args) {
    const res = await send(op, args)
    const json = await res.json()
    assert.equal(res.status, 200, JSON.stringify(json).slice(0, 110))
    return json
  }
  async function upload(op, args, name, bytes) {
    const body = new FormData()
    body.append('request', JSON.stringify({ op, args }))
    body.append('file', new Blob([bytes]), name)
    const res = await fetch(base + '/api/v1/upload', {
      method: 'POST',
      headers: { Authorization: headers.Authorization },
      body,
    })
    const answer = await res.json()
    assert.equal(res.status, 200, JSON.stringify(answer).slice(0, 100))
    return answer
  }
  const create = (name, kind) => rpc('libraries', { name, kind, action: 'create' }).then((v) => v.id)
  const other = await create('阅读计划', 'book')
  for (const library of ['main', other]) {
    await rpc('import', {
      library,
      manual: true,
      language: '中文',
      category: '小说',
      newTitle: '白昼航线',
      series: '航线',
    })
  }
  await rpc('mark', { kind: 'books', item: 900001, value: '1', library: other })
  assert.equal((await rpc('bootstrap', {})).shelf.books['900001'], undefined)
  const a = await rpc('history', { library: other })
  assert.equal((await send('history', { library: 'main', items: [], revision: a.revision })).status, 409)
  assert.equal((await send('media_add', { path: '/etc/passwd', copy: false })).status, 400)
  assert.equal((await send('index', { action: 'preview', path: '/etc/passwd' })).status, 400)
  assert.equal((await send('bootstrap', { library: '../escape' })).status, 400)
  const music = await create('录音室', 'music')
  const song = wav(220)
  const first = await upload(
    'media_add',
    { shelf: music, copy: false, title: '月光电台', creator: '白石', collection: '夜间航行', number: 1 },
    'moon.wav',
    song,
  )
  await upload(
    'media_add',
    { shelf: music, work: first.id, label: '现场版', copy: false },
    'live.wav',
    wav(233),
  )
  for (const [n, title] of [
    '橘色海岸',
    '群山之间',
    '薄暮',
    '北纬三十度',
    '回声',
    '夜航',
    '浮冰',
    '夜雨',
    '树影',
    '潮汐',
    '微光',
  ].entries()) {
    await upload(
      'media_add',
      {
        shelf: music,
        copy: false,
        title,
        creator: n % 2 ? '白石' : '林溪',
        collection: n < 5 ? '夜间航行' : '晨光',
        number: n + 2,
        year: 2024,
      },
      n + '.wav',
      wav(310 + n),
    )
  }
  const initial = await rpc('libraries', { action: 'browse' })
  assert(!JSON.stringify(initial).includes(tmp))
  const record = initial.items.find((w) => w.id === first.id)
  assert.equal(record.assets.length, 2)
  assert(record.assets.every((a) => a.managed))
  const sample = readFileSync('tests/fixtures/sample.omniindex')
  const index = await upload('index', { action: 'preview' }, 'books.omniindex', sample)
  assert.equal(index.count, 2)
  assert.equal((await fetch(base + '/play/' + first.asset)).status, 401)
  const download = await send('media', { id: first.asset }, 'download')
  assert.deepEqual(Buffer.from(await download.arrayBuffer()), song)
  const grant = await fetch(base + '/api/v1/stream', {
    method: 'POST',
    headers,
    body: JSON.stringify({ id: first.asset }),
  })
  assert.equal(grant.status, 200)
  const cookie = grant.headers.get('set-cookie').split(';')[0]
  const sampleRange = await fetch(base + '/play/' + first.asset, {
    headers: { cookie, Range: 'bytes=400-499' },
  })
  assert.equal(sampleRange.status, 206)
  assert.deepEqual(Buffer.from(await sampleRange.arrayBuffer()), song.subarray(400, 500))
  assert.equal((await fetch(base + '/play/' + record.assets[1].id, { headers: { cookie } })).status, 401)
  const shelf = await create('有声演示', 'audiobook')
  const trilogy = []
  for (const n of [3, 1, 2]) {
    const created = await upload(
      'media_add',
      { shelf, collection: '听见群岛', creator: '林笙', title: ['序曲', '潮声', '归途'][n - 1], number: n },
      n + '.wav',
      wav(n * 100 + 300),
    )
    trilogy[n - 1] = created
  }
  assert.equal(new Set(trilogy.map((a) => a.id)).size, 1)
  const bookState = async () =>
    (await rpc('libraries', { action: 'browse' })).items.find((w) => w.id === trilogy[0].id)
  const tracks = (await bookState()).assets
  assert.deepEqual(
    tracks.map((a) => a.chapterNumber),
    [1, 2, 3],
  )
  assert.equal((await fetch(base + '/api/v1/media/' + tracks[1].id)).status, 401)
  const ranged = await fetch(base + '/api/v1/media/' + tracks[1].id, {
    headers: { ...headers, Range: 'bytes=0-43' },
  })
  assert.equal(ranged.status, 206)
  assert.deepEqual(Buffer.from(await ranged.arrayBuffer()), wav(500).subarray(0, 44))
  browser = await chromium.launch({ executablePath: process.env.CHROME_PATH })
  p = await browser.newPage({ viewport: { width: 1370, height: 840 }, colorScheme: 'dark' })
  p.setDefaultTimeout(6000)
  const errors = []
  p.on('pageerror', (e) => errors.push(e.message))
  await p.route('**/*', (route) =>
    new URL(route.request().url()).origin === base ? route.continue() : route.abort(),
  )
  const btn = (name) => p.getByRole('button', { name, exact: true })
  const click = (name) => btn(name).click()
  // A real audio device is only required for this opt-in desktop smoke test.
  // The Rust fixture mutes its own output without touching system volume.
  if (process.env.OMNI_AUDIO_SMOKE) {
    const driver = desktopDriver()
    try {
      const { dispatch } = driver
      const local = await dispatch('libraries', { action: 'create', name: '试音', kind: 'audiobook' })
      for (const n of [1, 2]) {
        const file = path.join(tmp, n + '.wav')
        writeFileSync(file, wav(n * 60 + 220))
        await dispatch('media_add', {
          shelf: local.id,
          collection: '合成音',
          title: '音轨' + n,
          number: n,
          path: file,
        })
      }
      await driver.attach(p, errors)
      const openBook = async (name) => {
        await p.goto(base)
        if (name !== '听见群岛') await click('本机媒体库')
        await click('有声书')
        if (name === '听见群岛')
          await p.locator('.mh .ob-sidebar button').filter({ hasText: '有声演示' }).click()
        await click(name)
        await click('开始收听')
        await p.waitForFunction(() => Number(document.querySelector('.native-audio input')?.value) > 0.1)
        assert.equal(await p.locator('audio').count(), 0)
      }
      await dispatch('locations', { req: { action: 'create', name: '独立播放测试' } })
      await openBook('合成音')
      const aligned = async () => {
        const centers = await p.locator('.ab-player .line').evaluate((row) =>
          Array.from(row.querySelectorAll('button,.native-audio>input'), (e) => {
            const b = e.getBoundingClientRect()
            return b.y + b.height / 2
          }),
        )
        assert.equal(centers.length, 4)
        assert(Math.max(...centers) - Math.min(...centers) < 1, JSON.stringify(centers))
        console.log('PASS audio control centers', centers)
      }
      await aligned()
      if (process.platform === 'darwin') {
        await p.waitForFunction(() => window.nowPlaying?.title === '音轨1' && window.nowPlaying.next)
        await p.evaluate(() => {
          window.oldTicket = window.nowPlaying.ticket
          window.mediaCommand('next')
        })
        await p.waitForFunction(() => window.nowPlaying?.title === '音轨2')
        await p.evaluate(() => window.mediaCommand('previous'))
        await p.waitForFunction(() => window.nowPlaying?.title === '音轨1')
        await p.evaluate(() => window.mediaCommand('pause'))
        await p.waitForFunction(() => window.nowPlaying?.rate === 0)
        await p.evaluate(() => window.mediaCommand('seek', 3))
        await p.waitForFunction(() => Math.abs(window.nowPlaying?.position - 3) < 0.2)
        await p.evaluate(() => {
          window.mediaCommand('next', 0, window.oldTicket)
          window.mediaCommand('play')
        })
        await p.waitForFunction(() => window.nowPlaying?.position > 3.1 && window.nowPlaying.rate === 1)
        assert.equal(await p.evaluate(() => window.nowPlaying.title), '音轨1')
        console.log(
          'PASS simulated macOS events with real decoder: next, previous, pause, seek, play and stale event',
        )
      }
      await click('暂停')
      const slider = p.getByLabel('播放进度')
      const bar = await slider.boundingBox()
      await p.mouse.move(bar.x + 10, bar.y + bar.height / 2)
      await p.mouse.down()
      await p.mouse.move(bar.x + bar.width / 2, bar.y + bar.height / 2, { steps: 8 })
      assert(Math.abs(Number(await slider.inputValue()) - 6) < 0.2)
      await p.mouse.up()
      await p.waitForFunction(
        () => Math.abs(document.querySelector('.native-audio input:enabled')?.valueAsNumber - 6) < 0.2,
      )
      await p.locator('.native-audio button[aria-label="播放"]:enabled').waitFor()
      console.log('PASS paused audiobook drag to 6s with native audio')
      await slider.focus()
      await slider.press('Home')
      await p.waitForFunction(() => document.querySelector('.native-audio input:enabled')?.value === '0')
      await slider.press('End')
      await p.waitForFunction(
        () => document.querySelector('.native-audio input:enabled')?.valueAsNumber > 11.8,
      )
      await slider.press('Home')
      await p.waitForFunction(() => document.querySelector('.native-audio input:enabled')?.value === '0')
      await click('播放')
      await p.waitForFunction(() => Number(document.querySelector('.native-audio input')?.value) > 0.1)
      const skip = async (fraction) => {
        const box = await slider.boundingBox()
        await p.mouse.click(box.x + 8 + (box.width - 16) * fraction, box.y + box.height / 2)
      }
      // Let the actual decoder reach EOF while a backwards scrub is held.
      await skip(0.9)
      await p.waitForFunction(
        () =>
          document.querySelector('.native-audio button:enabled') &&
          document.querySelector('.native-audio input').valueAsNumber > 10,
      )
      await p.evaluate(() => {
        const orig = window.__TAURI_INTERNALS__.invoke
        window.endPolls = 0
        window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
          const s = await orig(cmd, args)
          if (cmd === 'audio' && s?.ended) window.endPolls++
          return s
        }
      })
      await p.mouse.move(bar.x + bar.width * 0.3, bar.y + bar.height / 2)
      await p.mouse.down()
      await p.waitForFunction(() => window.endPolls >= 2)
      assert.match(await p.locator('.ab-player h3').innerText(), /音轨1/)
      await p.mouse.up()
      await p.waitForFunction(() => document.querySelector('.native-audio input').valueAsNumber < 6)
      assert.match(await p.locator('.ab-player h3').innerText(), /音轨1/)
      console.log('PASS held scrub across real audio EOF, stayed on chapter one')
      await skip(0.92)
      await click('返回资源类型')
      await click('切换媒体库')
      await click('独立播放测试')
      await click('电子书')
      await btn('返回上一级').waitFor()
      await p.locator('.playback-dock .ab-player h3').filter({ hasText: '音轨2' }).waitFor()
      await p.waitForFunction(
        () => document.querySelector('.playback-dock .native-audio input')?.valueAsNumber > 0.3,
      )
      await aligned()
      await p.screenshot({ path: path.join(out, 'background-audio.png') })
      await click('返回上一级')
      await click('切换媒体库')
      await click('本机媒体库')
      await click('有声书')
      await click('合成音')
      await p.locator('.mh-detail .native-audio').waitFor()
      assert.equal(await p.locator('.native-audio').count(), 1)
      assert.equal(
        (await dispatch('libraries', { action: 'browse' })).items[0].resume,
        (await dispatch('libraries', { action: 'browse' })).items[0].assets[1].id,
      )
      console.log(
        'PASS native chapter advance and source bookmark across home, other library, ebook and return',
      )
      await p.locator('.ab-player h3').filter({ hasText: '音轨2' }).waitFor()
      await p.waitForFunction(() => Number(document.querySelector('.native-audio input')?.value) > 0.3)
      await click('暂停')
      // The slider must never collapse to a one-second range, even for
      // one render while the replacement decoder is still starting.
      await slider.evaluate((el) => {
        window.seekRanges = []
        new MutationObserver(() => window.seekRanges.push([el.max, el.disabled])).observe(el, {
          attributes: true,
          attributeFilter: ['max', 'disabled'],
        })
      })
      const box = await slider.boundingBox()
      await p.mouse.move(box.x + 9, box.y + box.height / 2)
      await p.mouse.down()
      await p.mouse.move(box.x + 8 + (box.width - 16) * 0.62, box.y + box.height / 2, { steps: 12 })
      await p.mouse.up()
      await p.waitForFunction(() => document.querySelector('.native-audio input')?.valueAsNumber >= 7)
      await p.locator('.native-audio button:enabled').waitFor()
      assert.deepEqual(
        await slider.evaluate(() =>
          window.seekRanges.filter(([max, disabled]) => Number(max) < 11.9 || disabled),
        ),
        [],
      )
      await skip(0.62)
      await p.waitForFunction(() => document.querySelector('.native-audio input:enabled')?.valueAsNumber >= 7)
      await p.locator('.native-audio button:enabled').waitFor()
      await p.screenshot({ path: path.join(out, 'native-audio.png') })
      await p.reload()
      await click('本机媒体库')
      await click('有声书')
      await click('合成音')
      await click('继续收听 · 0:07')
      await p.waitForFunction(() => document.querySelector('.native-audio input:enabled')?.valueAsNumber > 7)
      await skip(0.94)
      await btn('从头再听').waitFor()
      const saved = (await dispatch('libraries', { action: 'browse' })).items[0]
      assert.equal(saved.finished, true)
      const music = await dispatch('libraries', { action: 'create', name: '音乐试音', kind: 'music' })
      await dispatch('media_add', { shelf: music.id, title: '试音曲', path: path.join(tmp, '1.wav') })
      await p.reload()
      await click('本机媒体库')
      await click('音乐')
      await click('试音曲')
      await click('播放')
      await p.waitForFunction(
        () => document.querySelector('.native-audio input:enabled')?.valueAsNumber > 0.1,
      )
      await click('返回资源类型')
      await click('电影')
      await p.waitForFunction(
        () => document.querySelector('.playback-dock .native-audio input')?.valueAsNumber > 0.7,
      )
      await click('暂停')
      if (process.platform === 'darwin') {
        await p.waitForFunction(() => window.nowPlaying?.title === '试音曲' && window.nowPlaying.rate === 0)
        await p.evaluate(() => window.lockPlayback())
        await p.waitForFunction(() => window.nowPlaying === null && !document.querySelector('.playback-dock'))
        console.log(
          'PASS music across categories, simulated lock stopped session and cleared system metadata',
        )
      } else await click('停止播放')
      await click('返回资源类型')
      await click('音乐')
      await click('试音曲')
      await click('批量管理')
      await click('文件维护')
      await click('检查失效引用')
      await p.getByText(/异常 0/).waitFor()
      await click('关闭')
      await click('管理作品')
      await click('文件版本')
      await click('复制为托管')
      await p.locator('dialog').waitFor({ state: 'hidden' })
      await click('批量管理')
      await click('全选当前结果')
      await click('从媒体库移除')
      await btn('试音曲').waitFor({ state: 'hidden' })
      assert.deepEqual(readFileSync(path.join(tmp, '1.wav')), wav(280))
      await click('批量管理')
      await click('文件维护')
      await click('检查未使用副本')
      await btn('移至废纸篓').waitFor()
      await click('关闭')
      console.log(
        'PASS desktop audit, convert, bulk removal, external bytes intact and managed orphan listed',
      )
      await dispatch('server', { kind: 'connect', req: { address: base, token } })
      await openBook('听见群岛')
      await click('暂停')
      await p.close()
      console.log(
        'PASS CoreAudio muted, seek, pause, auto-advance, restore, natural EOF and authenticated remote audio',
      )
    } finally {
      await driver.close()
    }
    p = await browser.newPage({ viewport: { width: 1370, height: 840 }, colorScheme: 'dark' })
    p.setDefaultTimeout(6000)
    p.on('pageerror', (e) => errors.push(e.message))
    await p.route('**/*', (route) =>
      new URL(route.request().url()).origin === base ? route.continue() : route.abort(),
    )
  }
  // Keep Chromium's real MediaSession and capture only the hardware callbacks.
  await p.addInitScript(() => {
    const session = navigator.mediaSession
    const bind = session.setActionHandler.bind(session)
    window.commands = {}
    session.setActionHandler = (action, handler) => {
      bind(action, handler)
      window.commands[action] = handler
    }
  })
  await p.goto(base)
  await p.getByLabel('访问令牌').fill(token)
  await click('连接服务端')
  await click('全部媒体')
  await p.locator('.mh .ob-tile').first().waitFor()
  await p.getByLabel('跨库搜索').fill('白昼航线')
  await p.getByRole('button', { name: '白昼航线', exact: true }).nth(1).waitFor()
  assert.equal(await btn('白昼航线').count(), 2)
  await p.locator('.mh .ob-sidebar button').filter({ hasText: '录音室' }).click()
  await click('月光电台')
  await click('播放')
  await p.waitForFunction(() => document.querySelector('audio')?.currentTime > 0)
  await p.locator('audio').evaluate((a) => {
    a.pause()
    a.currentTime = 7
  })
  await p.waitForFunction(() => document.querySelector('audio').currentTime >= 7)
  await p.screenshot({ path: path.join(out, 'music.png') })
  await p.getByLabel('文件版本', { exact: true }).selectOption({ index: 1 })
  await btn('播放').waitFor()
  const results = await rpc('libraries', { action: 'browse' })
  const editions = results.items.find((w) => w.id === first.id).assets
  assert.equal(editions[0].position, 7)
  assert.equal(editions[1].position, 0)
  const listen = async () => {
    await p.locator('.mh .ob-sidebar button').filter({ hasText: '有声演示' }).click()
    await btn('听见群岛').waitFor()
    assert.equal(await p.locator('.mh .ob-tile').count(), 1)
    assert.equal(await p.locator('.ab-chapters').count(), 0)
    await click('听见群岛')
    assert.equal(await p.locator('.ab-chapters button').count(), 3)
  }
  await listen()
  await click('开始收听')
  const playing = async (n, seconds = 0) =>
    p.waitForFunction(
      ([n, s]) => {
        const el = document.querySelector('.ab-player audio')
        return el?.src.endsWith(n) && !el.paused && el.currentTime > s
      },
      [tracks[n - 1].id, seconds],
    )
  const chapter = async (title) => {
    assert.equal(await p.locator('.ab-player h3').innerText(), title)
    assert.deepEqual(
      await p.evaluate(() => {
        const { title, artist } = navigator.mediaSession.metadata
        return [title, artist]
      }),
      [title, '听见群岛'],
    )
  }
  await playing(1)
  await chapter('序曲')
  // Check the iOS stylesheet without switching away from the real HTTP audio stream.
  const originalViewport = p.viewportSize()
  await p.evaluate(() => document.documentElement.classList.add('ios'))
  await p.setViewportSize({ width: 852, height: 393 })
  for (const control of [p.locator('.ab-player h3'), btn('下一章')]) {
    assert(
      await control.evaluate((el) => {
        const r = el.getBoundingClientRect()
        const center = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)
        return r.top >= 0 && r.bottom <= innerHeight && el.contains(center)
      }),
      'Landscape must show the chapter and controls above the cover and editing tools',
    )
  }
  await p.setViewportSize(originalViewport)
  await p.evaluate(() => document.documentElement.classList.remove('ios'))
  await click('返回资源类型')
  await p.locator('.playback-dock audio').waitFor()
  await playing(1, 0.4)
  await p.evaluate(() => {
    if (window.commands.previoustrack) throw Error('Unexpected previous chapter')
    window.oldNext = window.commands.nexttrack
    window.oldNext()
  })
  await playing(2)
  await chapter('潮声')
  await p.evaluate(() => {
    window.commands.pause()
    window.commands.seekto({ seekTime: 2 })
  })
  assert(await p.locator('.ab-player audio').evaluate((a) => a.paused && a.currentTime === 2))
  await p.evaluate(() => window.commands.play())
  await playing(2, 2)
  await p.evaluate(() => window.commands.previoustrack())
  await playing(1)
  await p.evaluate(() => window.oldNext())
  await chapter('序曲')
  await click('全部媒体')
  await p.locator('.mh .ob-sidebar button').filter({ hasText: '有声演示' }).click()
  await click('听见群岛')
  await playing(1, 0.5)
  assert.equal(await p.locator('audio').count(), 1)
  console.log('PASS web audio stays playing across navigation')
  const end = () =>
    p.locator('.ab-player audio').evaluate((a) => {
      a.currentTime = a.duration - 0.2
      return a.play()
    })
  await end()
  await playing(2)
  await chapter('潮声')
  const saved = p.waitForResponse((res) => {
    if (!res.url().endsWith('/rpc')) return false
    const value = res.request().postDataJSON()
    return value.op === 'media' && value.args.id === tracks[1].id && value.args.position === 7
  })
  await p.locator('.ab-player audio').evaluate((a) => {
    a.pause()
    a.currentTime = 7
  })
  await saved
  assert.equal((await bookState()).resume, tracks[1].id)
  await p.reload()
  await p.getByLabel('访问令牌').fill(token)
  await click('连接服务端')
  await click('全部媒体')
  await listen()
  await btn('继续收听 · 0:07').waitFor()
  await p.screenshot({ path: path.join(out, 'audiobook.png') })
  await click('继续收听 · 0:07')
  await playing(2, 6.9)
  await end()
  await playing(3)
  await chapter('归途')
  await end()
  await p.waitForFunction(() => navigator.mediaSession.metadata === null)
  assert(await p.evaluate(() => Object.values(window.commands).every((handler) => handler === null)))
  await btn('从头再听').waitFor()
  assert.equal((await bookState()).finished, true)
  await click('从头再听')
  await playing(1)
  await click('下一章')
  await playing(2)
  await click('上一章')
  await playing(1)
  await p.locator('.ab-player audio').evaluate((a) => a.pause())
  await p.getByLabel('搜索章节').fill('归途')
  await p.locator('.ab-chapters button').click()
  await playing(3)
  await p.locator('.ab-player audio').evaluate((a) => a.pause())
  console.log(
    'PASS one cover, chapter ordering, real audio auto-advance, page reload resume, end-of-book, replay, next/previous and chapter search',
  )
  await click('章节管理')
  const titles = p.getByLabel('章节标题')
  await titles.first().fill('序曲修订')
  const grip = p.getByRole('button', { name: '拖动排序' })
  await grip.first().dragTo(grip.nth(1))
  assert.equal(await titles.nth(1).inputValue(), '序曲修订')
  await p.screenshot({ path: path.join(out, 'chapters.png') })
  await click('保存章节')
  await p.locator('dialog').waitFor({ state: 'hidden' })
  assert.equal((await bookState()).assets[1].chapterTitle, '序曲修订')
  // Another client renames a chapter while this editor is open.
  await click('章节管理')
  const listed = (await bookState()).assets.map((a) => ({
    id: a.chapter,
    number: a.chapterNumber,
    title: a.chapterTitle,
  }))
  const ids = listed.map((r) => r.id)
  await rpc('media', {
    action: 'manage',
    cmd: 'chapters',
    shelf: (await bookState()).library,
    ids: [trilogy[0].id],
    before: ids,
    chapters: ids,
    rows: listed.map((r, i) => (i === 2 ? { ...r, title: '他处修订' } : r)),
  })
  await titles.first().fill('过期修改')
  await click('保存章节')
  await p.getByRole('alert').filter({ hasText: '章节内容已变化，请刷新' }).waitFor()
  assert.deepEqual(
    (await bookState()).assets.map((a) => a.chapterTitle),
    [listed[0].title, '序曲修订', '他处修订'],
  )
  p.once('dialog', (d) => d.accept())
  await click('关闭')
  await p.locator('dialog').waitFor({ state: 'hidden' })
  // Coming back to the window shows that edit without pressing refresh.
  const renamed = p.locator('.ab-chapters button').filter({ hasText: '他处修订' })
  assert.equal(await renamed.count(), 0)
  await p.evaluate(() => {
    window.dispatchEvent(new Event('blur'))
    window.dispatchEvent(new Event('focus'))
  })
  await renamed.waitFor()
  await btn('听见群岛').click({ button: 'right' })
  await p.screenshot({ path: path.join(out, 'management.png') })
  p.once('dialog', (d) => d.dismiss())
  await click('从媒体库移除')
  await click('关闭')
  assert.ok(await bookState())
  await click('管理作品')
  p.once('dialog', (d) => d.accept())
  await click('从媒体库移除')
  await btn('听见群岛').waitFor({ state: 'hidden' })
  assert.equal(await bookState(), undefined)
  console.log('PASS chapter drag/save, right-click management, cancel then remove audiobook')
  await click('添加索引…')
  const chooser = p.waitForEvent('filechooser')
  await click('选择 .omniindex 文件…')
  await (await chooser).setFiles('tests/fixtures/sample.omniindex')
  await click('验证并预览')
  await p.getByText(/已通过独立渠道/).click()
  await click('确认订阅')
  await btn('海岸植物手记').waitFor()
  await click('海岸植物手记')
  await p.screenshot({ path: path.join(out, 'index.png') })
  await click('暂停更新')
  await btn('恢复订阅').waitFor()
  await click('恢复订阅')
  await click('新建库')
  await p.locator('dialog').getByRole('button', { name: '电影', exact: true }).click()
  await p.getByLabel('库名称').fill('家庭电影')
  await click('创建')
  await btn('导入媒体').waitFor()
  await p.locator('.mh .ob-sidebar button').filter({ hasText: '阅读计划' }).click()
  await click('进入媒体库')
  await p.locator('.ob-tile').filter({ hasText: '白昼航线' }).first().click()
  await btn('已收藏').waitFor()
  await click('已收藏')
  await btn('收藏').waitFor()
  assert.equal((await rpc('bootstrap', { library: other })).shelf.books['900001'], undefined)
  assert.deepEqual(errors, [])
  console.log(
    'PASS independent books, authenticated streaming, version progress, signed subscription, media hub and book switching',
  )
} catch (e) {
  if (p) {
    await p.screenshot({ path: path.join(out, 'media-error.png') })
    console.error((await p.locator('body').innerText()).slice(-480))
  }
  throw e
} finally {
  await browser?.close()
  svc.kill('SIGINT')
  await exit
  rmSync(tmp, { recursive: true, force: true })
}
