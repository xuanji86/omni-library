// Inspect the Git index (including staged content), not local user files.
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import assert from 'node:assert/strict'
const git = (...args) => execFileSync('git', args)
const fixtures = {
  'tests/fixtures/sample.omniindex': '12bcca6660666888c762170bceb1d3948ac3df53d0ee89aa7fdead0f145643ea',
  'docs/catalog/blank.omnicatalog': 'e22d4652309375af305e61526bf50c726a33eeb552fe4210ffbaa8e7b4021572',
  'docs/catalog/books.csv': '13dfbcad34f4506fa139b81198a74b31f74c72b8baae837bc174fa1b89df969e',
  'docs/library-en.jpg': '627c0c6b578e263b9b5bf96dec5a93b1b54c995eb7b0180ddfca7ea80c9144ff',
  'docs/library-zh.jpg': 'd0975af292dc6e701d8063fc2130c2a7ced34126795284d01eb85c30bc4df118',
  'tests/fixtures/example.epub': '0a5cafc5d5504cea3db9d6b7e97d5a0ee182b84b123b391cf75465432a8c05af',
  'tests/fixtures/note.pdf': '8c80d856d5a250f7a994339e35483d2c9e996a307b68812664f095ae59337b64',
  'tests/fixtures/test.stcatalog': '962f3f64ae743839d17f91fa0dbbed92c22320a3112024e8d32218a693b22726',
}
const allowed = [
  /^docs\/catalog\/(?:README(?:\.en)?\.md|make_catalog\.py)$/,
  /^(?:\.gitattributes|\.gitignore|\.dockerignore|\.prettierrc|README(?:\.en)?\.md|Cargo\.(?:toml|lock)|rust-toolchain\.toml|package(?:-lock)?\.json|tsconfig\.json|index\.html|Dockerfile|compose\.yaml)$/,
  /^\.github\/workflows\/build\.yml$/,
  /^src\/[\w-]+\.(?:tsx?|css|test\.mjs)$|^src\/(?:[\w-]+-)?en\.json$/,
  /^src-tauri\/(?:src\/\w+\.rs|src\/surface\.m|build\.rs|Cargo\.toml|tauri\.conf\.json|icons\/(?:32x32\.png|128x128(?:@2x)?\.png|icon\.icns|icon\.ico))$/,
  /^crates\/omni-(?:core|server)\/(?:Cargo\.toml|examples\/backend_driver\.rs|src\/(?:\w+\/)*\w+\.rs)$/,
  /^scripts\/(?:(?:check|build)\.sh|(?:(?:check|package)-release|sign-updates)\.mjs)$/,
  /^tests\/(?:(?:ui|web|desktop|media)\.mjs|fixtures\/(?:\.gitignore|README\.md))$/,
]
const entries = git('ls-files', '--stage', '-z').toString().split('\0').filter(Boolean)
for (const entry of entries) {
  const [meta, file] = entry.split('\t')
  assert.match(meta, /^100(644|755) [a-f0-9]+ 0$/, 'Only regular files are allowed')
  const content = git('cat-file', 'blob', meta.split(' ')[1])
  if (Object.hasOwn(fixtures, file)) {
    assert.equal(
      createHash('sha256').update(content).digest('hex'),
      fixtures[file],
      'Only verified synthetic fixtures and demo screenshots are permitted',
    )
    continue
  }
  assert(
    allowed.some((re) => re.test(file)),
    'Unapproved path in index: ' + file,
  )
  if (file.startsWith('src-tauri/icons/')) continue
  assert(!content.includes(0), 'Unexpected binary: ' + file)
  assert(
    !/-----BEGIN [A-Z ]*PRIVATE KEY-----|gh[pousr]_[a-zA-Z0-9]{30,}|github_pat_\w{30,}|(?:\/Users\/|\/home\/)(?!REDACTED\/)\w+\/|OMNI_TOKEN=[a-zA-Z0-9_-]{32,}/.test(
      content.toString(),
    ),
    'Private path or credential in ' + file,
  )
}
console.log('Verified release file list and synthetic fixtures:', entries.length)
