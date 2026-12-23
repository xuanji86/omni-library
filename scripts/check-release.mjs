// Inspect the Git index (including staged content), not local user files.
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import assert from 'node:assert/strict'
const git = (...args) => execFileSync('git', args)
const fixtures = {
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-20x20@1x.png': '0a2f8a15df1d04840893cee33cb39845fc644eb03f073aa9abcbcf9695eeb96b',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-20x20@2x-1.png': '61c54ed78b99400bcdb3804701a1d7cf5dfcbe9664a9e9614577f318cd2f85e9',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-20x20@2x.png': '61c54ed78b99400bcdb3804701a1d7cf5dfcbe9664a9e9614577f318cd2f85e9',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-20x20@3x.png': '31e7f1ad8362172c6cccadc22d179f60184c47e7d1cd5ec1c31c49e8650a17db',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-29x29@1x.png': 'ec8ce8c4149096da48061874d57beced1c01a08488ac1dc78155d593910522a6',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-29x29@2x-1.png': '5a06a031c185e9e74670b2fd11f418c6f60177d8e30d2b5078e2fbc6f83aaf64',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-29x29@2x.png': '5a06a031c185e9e74670b2fd11f418c6f60177d8e30d2b5078e2fbc6f83aaf64',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-29x29@3x.png': '080886240f6445e4a27a958150f95291168e600d844551dffe3a773dae6da4a4',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-40x40@1x.png': '61c54ed78b99400bcdb3804701a1d7cf5dfcbe9664a9e9614577f318cd2f85e9',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-40x40@2x-1.png': 'c2c3ff5df09330a8cff736da0b77fe7fc7a188c9af24864e7a32b8d8a27a7e2b',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-40x40@2x.png': 'c2c3ff5df09330a8cff736da0b77fe7fc7a188c9af24864e7a32b8d8a27a7e2b',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-40x40@3x.png': 'faf6edd5658c4d9f54185183060ed60630da398a775f6754227d3a52bf556cd2',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-512@2x.png': 'df13879bc1e4dfc28f0c76e9c3f90293e22b8f5c4c5d656d9d5d6699d3d56c19',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-60x60@2x.png': 'faf6edd5658c4d9f54185183060ed60630da398a775f6754227d3a52bf556cd2',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-60x60@3x.png': '48b21808b9a0269c7be6bccef998bfa84abfb8edbd9107be4a5f6f9c1666b7b2',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-76x76@1x.png': '6b2c22b01d7c19c1f507e83a71ecd37dc2dd76787d39e7acfcadb7a925a373be',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-76x76@2x.png': '6ec29d802eba35082ad8e794a4793bc57818c7293c37d6f8d81bb82dce9d74a1',
  'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset/AppIcon-83.5x83.5@2x.png': 'f942f5d56601e5b109881f8488a4bcf6e8991eba91efc01df7371f5323bc5a63',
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
  /^scripts\/ios-(?:sim|build)\.sh$/,
  /^src-tauri\/(?:Info\.plist|windows-app-manifest\.xml|icons\/omni-ios\.svg)$/,
  /^src-tauri\/gen\/apple\/(?:\.gitignore|project\.yml|Podfile|ExportOptions\.plist|LaunchScreen\.storyboard)$/,
  /^src-tauri\/gen\/apple\/Assets\.xcassets\/(?:AppIcon\.appiconset\/)?Contents\.json$/,
  /^src-tauri\/gen\/apple\/Sources\/omni-library\/(?:main\.mm|bindings\/bindings\.h)$/,
  /^src-tauri\/gen\/apple\/omni-library_iOS\/(?:Info\.plist|omni-library_iOS\.entitlements)$/,
  /^src-tauri\/gen\/apple\/omni-library\.xcodeproj\/(?:project\.pbxproj|xcshareddata\/xcschemes\/omni-library_iOS\.xcscheme|project\.xcworkspace\/(?:contents\.xcworkspacedata|xcshareddata\/WorkspaceSettings\.xcsettings))$/,

  /^docs\/catalog\/(?:README(?:\.en)?\.md|make_catalog\.py)$/,
  /^(?:\.gitattributes|\.gitignore|\.dockerignore|\.prettierrc|README(?:\.en)?\.md|Cargo\.(?:toml|lock)|rust-toolchain\.toml|package(?:-lock)?\.json|tsconfig\.json|index\.html|Dockerfile|compose\.yaml)$/,
  /^\.github\/workflows\/build\.yml$/,
  /^src\/[\w-]+\.(?:tsx?|css|test\.mjs)$|^src\/(?:[\w-]+-)?en\.json$/,
  /^src-tauri\/(?:src\/\w+\.rs|src\/(?:surface|export)\.m|build\.rs|Cargo\.toml|tauri\.conf\.json|icons\/(?:32x32\.png|128x128(?:@2x)?\.png|icon\.icns|icon\.ico))$/,
  /^crates\/omni-(?:core|server|cli)\/(?:Cargo\.toml|examples\/backend_driver\.rs|src\/(?:\w+\/)*\w+\.rs)$/,
  /^scripts\/(?:(?:check|build)\.sh|(?:(?:check|package)-release|sign-updates)\.mjs)$/,
  /^tests\/(?:(?:ui|web|desktop|media|mac-background|cli|film-packages)\.mjs|fixtures\/(?:\.gitignore|README\.md))$/,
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
  if (file.startsWith('src-tauri/icons/') && !file.endsWith('.svg')) continue
  if (file.startsWith('src-tauri/gen/apple/')) assert(!/DEVELOPMENT_TEAM\s*=\s*[A-Z0-9]{10}|ProvisioningProfileUUID|[A-F0-9]{8}-[A-F0-9]{16}\b/.test(content.toString()), 'Local signing or device data: ' + file)
  assert(!content.includes(0), 'Unexpected binary: ' + file)
  assert(
    !/-----BEGIN [A-Z ]*PRIVATE KEY-----|gh[pousr]_[a-zA-Z0-9]{30,}|github_pat_\w{30,}|(?:\/Users\/|\/home\/)(?!REDACTED\/)\w+\/|OMNI_TOKEN=[a-zA-Z0-9_-]{32,}/.test(
      content.toString(),
    ),
    'Private path or credential in ' + file,
  )
}
console.log('Verified release file list and synthetic fixtures:', entries.length)
