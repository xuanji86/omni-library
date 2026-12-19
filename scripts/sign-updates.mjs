// Run only in the protected tag release step. Signing keys never enter build jobs.
import { execFileSync } from 'node:child_process'
import { readFileSync, unlinkSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { createHash } from 'node:crypto'
import assert from 'node:assert/strict'

const [tag, dir] = process.argv.slice(2)
const config = JSON.parse(readFileSync('src-tauri/tauri.conf.json', 'utf8'))
const version = config.version
assert.equal(tag, 'v' + version)
assert(process.env.TAURI_SIGNING_PRIVATE_KEY && process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD)
const targets = {
  'darwin-aarch64': 'macOS-arm64.app.tar.gz',
  'darwin-x86_64': 'macOS-x64.app.tar.gz',
  'windows-x86_64-nsis': 'Windows-x64.exe',
  'windows-x86_64-msi': 'Windows-x64.msi',
  'linux-x86_64-appimage': 'Linux-x64.AppImage',
  'linux-x86_64-deb': 'Linux-x64.deb',
  'linux-x86_64-rpm': 'Linux-x64.rpm',
}
const platforms = {}
const base = `https://github.com/xuanji86/omni-library/releases/download/${tag}/`
for (const [target, suffix] of Object.entries(targets)) {
  const name = 'Omni-Library-' + suffix
  const path = join(dir, name)
  execFileSync('node_modules/.bin/tauri', ['signer', 'sign', '--app-version', version, path], {
    stdio: 'ignore',
  })
  const signature = readFileSync(path + '.sig', 'utf8').trim()
  assert(signature.length > 0)
  platforms[target] = { url: base + name, signature }
  unlinkSync(path + '.sig')
}
const manifest = JSON.stringify({ version, pub_date: new Date().toISOString(), platforms }, null, 2) + '\n'
writeFileSync(join(dir, 'latest.json'), manifest, { flag: 'wx' })
writeFileSync(
  join(dir, 'SHA256SUMS'),
  createHash('sha256').update(manifest).digest('hex') + '  latest.json\n',
  { flag: 'a' },
)
