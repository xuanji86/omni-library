// Give Release downloads stable names without wrapping installers in artifact ZIPs.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { copyFileSync, lstatSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

const [tag, input, output] = process.argv.slice(2)
const version = JSON.parse(readFileSync('src-tauri/tauri.conf.json', 'utf8')).version
assert.match(version, /^\d+\.\d+\.\d+$/)
assert.equal(tag, 'v' + version, 'Tag must match the desktop version')
assert.equal(version, JSON.parse(readFileSync('package.json', 'utf8')).version)
const win = 'desktop-x86_64-pc-windows-msvc'
const linux = 'desktop-x86_64-unknown-linux-gnu'
const files = {
  'iOS-arm64-unsigned.ipa': 'ios-arm64/Omni-Library-iOS-arm64-unsigned.ipa',
  'Catalog-Kit.zip': 'catalog-kit/Omni-Library-Catalog-Kit.zip',
  'Windows-x64.exe': `${win}/nsis/Omni Library_${version}_x64-setup.exe`,
  'Windows-x64.msi': `${win}/msi/Omni Library_${version}_x64_en-US.msi`,
  'Linux-x64.AppImage': `${linux}/appimage/Omni Library_${version}_amd64.AppImage`,
  'Linux-x64.deb': `${linux}/deb/Omni Library_${version}_amd64.deb`,
  'Linux-x64.rpm': `${linux}/rpm/Omni Library-${version}-1.x86_64.rpm`,
  'Server-Linux-x64.tar.gz': 'web-linux-amd64/omni-server-linux-amd64.tar.gz',
}
for (const [cpu, rust] of [
  ['arm64', 'aarch64'],
  ['x64', 'x86_64'],
]) {
  const target = rust + '-apple-darwin'
  files[`macOS-${cpu}.dmg`] =
    `desktop-${target}/dmg/Omni Library_${version}_${cpu === 'arm64' ? 'aarch64' : 'x64'}.dmg`
  files[`macOS-${cpu}.app.tar.gz`] = `desktop-${target}/macos/Omni-Library-${target}.app.tar.gz`
  files[`macOS-${cpu}.zip`] = `desktop-${target}/macos/Omni-Library-${target}.zip`
}

// Never publish a partial build or unrelated artifacts, including Docker logs.
mkdirSync(output)
const sums = []
for (const [suffix, relative] of Object.entries(files)) {
  const source = join(input, relative)
  const stat = lstatSync(source)
  assert(stat.isFile() && stat.size > 0, 'Missing installer: ' + relative)
  const name = 'Omni-Library-' + suffix
  const destination = join(output, name)
  copyFileSync(source, destination)
  sums.push(createHash('sha256').update(readFileSync(destination)).digest('hex') + '  ' + name)
}
writeFileSync(join(output, 'SHA256SUMS'), sums.sort().join('\n') + '\n')
