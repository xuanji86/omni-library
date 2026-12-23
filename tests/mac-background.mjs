// macOS, after scripts/check.sh: node tests/mac-background.mjs
// Use the actual Tauri close event and CoreAudio, not a hidden Chromium tab.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import path from 'node:path'

assert.equal(process.platform, 'darwin')
const dir = mkdtempSync(path.join(tmpdir(), 'omni-bg-'))
const home = mkdtempSync(path.join(homedir(), 'Library/Application Support/org.omnilibrary.bg-'))
const identifier = path.basename(home)
const cli = (...args) => JSON.parse(execFileSync('target/release/omni', ['--home', home, ...args]))

// Runs only in the isolated test bundle. No timers can drive chapter changes
// after the close. The process timeout below also catches a suspended WebView.
async function scenario() {
  const invoke = window.__TAURI_INTERNALS__.invoke
  function until(find) {
    return new Promise((resolve) => {
      const observer = new MutationObserver(check)
      function check() {
        const found = find()
        if (found) {
          observer.disconnect()
          resolve(found)
        }
      }
      observer.observe(document.body, {
        childList: true,
        attributes: true,
        subtree: true,
        characterData: true,
      })
      check()
    })
  }
  for (const label of ['本机媒体库', '有声书', 'HiddenPlaybackTest', '开始收听']) {
    const b = await until(() =>
      Array.from(document.querySelectorAll('button')).find(
        (el) => el.getAttribute('aria-label') === label || el.textContent.trim() === label,
      ),
    )
    b.click()
  }
  await until(() => document.querySelector('.native-audio input')?.valueAsNumber > 0.1)
  const schedule = window.setTimeout.bind(window)
  window.setTimeout = () => 0
  await invoke('plugin:window|close', { label: 'main' })
  for (const name of ['Track 2', 'Track 3']) {
    await until(() => document.querySelector('.ab-player h3')?.textContent === name)
    if (!document.hidden) throw Error('Expected the Mac window to remain hidden')
  }
  await until(() => document.querySelector('.ab-player .primary')?.textContent.includes('从头再听'))
  // The label updates optimistically before the final SQLite write. Don't
  // force-quit in the same microtask. Verify the committed cursor below.
  if (document.hidden) schedule(() => invoke('quit'), 1000)
}
try {
  cli('init')
  const shelf = cli('shelf-create', '--kind', 'audiobook', '--name', 'QA')
  for (const n of [1, 2, 3]) {
    const file = path.join(dir, n + '.wav')
    // Distinct lengths prevent the importer deduplicating identical silent files.
    const wav = Buffer.alloc(44 + 16000 * (n + 3))
    Buffer.from(
      '524946460000000057415645666d74201000000001000100401f0000803e0000020010006461746100000000',
      'hex',
    ).copy(wav)
    wav.writeUInt32LE(wav.length - 8, 4)
    wav.writeUInt32LE(wav.length - 44, 40)
    writeFileSync(file, wav)
    cli(
      'import',
      '--shelf',
      shelf.id,
      '--path',
      file,
      '--title',
      'Track ' + n,
      '--collection',
      'HiddenPlaybackTest',
      '--number',
      String(n),
    )
  }
  const dist = path.join(dir, 'dist')
  cpSync('dist', dist, { recursive: true })
  const index = path.join(dist, 'index.html')
  writeFileSync(
    index,
    readFileSync(index, 'utf8').replace(
      '</body>',
      '<script type="module" src="/background.js"></script></body>',
    ),
  )
  writeFileSync(path.join(dist, 'background.js'), '(' + scenario + ')()')
  const {
    app: { security },
  } = JSON.parse(readFileSync('src-tauri/tauri.conf.json'))
  security.capabilities[0].permissions.push('core:window:allow-close')
  const config = { identifier, build: { frontendDist: dist }, app: { security } }
  const target = 'target/mac-background'
  execFileSync(
    'cargo',
    [
      'build',
      '--target-dir',
      target,
      '--release',
      '--locked',
      '-p',
      'omni-library',
      '--features',
      'custom-protocol',
    ],
    {
      env: { ...process.env, TAURI_CONFIG: JSON.stringify(config) },
      stdio: 'inherit',
    },
  )
  const binary = path.join(target, 'release/omni-library')
  assert(readFileSync(binary).includes(identifier), 'Expected a separate test app identifier')
  execFileSync(binary, [], { timeout: 35000, stdio: 'inherit' })
  const cursor = execFileSync(
    'sqlite3',
    [
      '-readonly',
      path.join(home, 'media.sqlite'),
      'SELECT number,position,finished FROM audio_cursor c JOIN assets a ON c.asset=a.id JOIN audio_chapters h ON h.id=a.chapter',
    ],
    { encoding: 'utf8' },
  )
  assert.equal(cursor.trim(), '3|0|1')
  console.log('PASS hidden Mac window, two automatic chapter changes without JS timers, final bookmark')
} finally {
  rmSync(dir, { recursive: true, force: true })
  rmSync(home, { recursive: true, force: true })
}
