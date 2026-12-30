import assert from 'node:assert/strict'
import { spawn, execFileSync, execFile } from 'node:child_process'
import { createInterface } from 'node:readline'
import { promisify } from 'node:util'
import { once } from 'node:events'
import { randomBytes } from 'node:crypto'
import {
  mkdtempSync,
  rmSync,
  writeFileSync,
  readFileSync,
  existsSync,
  mkdirSync,
  copyFileSync,
} from 'node:fs'
import path from 'node:path'
import { tmpdir } from 'node:os'

const tmp = mkdtempSync(path.join(tmpdir(), 'omni-cli-'))
const home = path.join(tmp, 'desktop'),
  inbox = path.join(tmp, 'input')
mkdirSync(inbox)
copyFileSync('tests/fixtures/note.pdf', path.join(inbox, 'note.pdf'))
writeFileSync(path.join(inbox, 'chapter.flac'), Buffer.from('fLaC-synthetic'))
writeFileSync(path.join(inbox, 'other.flac'), Buffer.from('fLaC-second'))
const exe = path.resolve('target/release/omni')
const token = randomBytes(32).toString('hex')
const env = {
  ...process.env,
  HOME: tmp,
  APPDATA: tmp,
  XDG_DATA_HOME: tmp,
  OMNI_TOKEN: token,
  OMNI_TOKEN_FILE: undefined,
}
const app = path.join(
  tmp,
  process.platform === 'darwin' ? 'Library/Application Support' : '',
  'org.omnilibrary.desktop',
)
mkdirSync(app, { recursive: true })
const policy = path.join(app, 'mcp-enabled.json')
const server = spawn(path.resolve('target/release/omni-server'), [], {
  env: {
    ...env,
    OMNI_DATA: path.join(tmp, 'server'),
    OMNI_BIND: '127.0.0.1:0',
    OMNI_WEB: path.resolve('dist'),
  },
  stdio: ['ignore', 'pipe', 'inherit'],
})
const exit = once(server, 'exit')
async function mcp(args, run) {
  const proc = spawn(exe, [...args, 'mcp'], { env, stdio: ['pipe', 'pipe', 'inherit'] })
  const done = once(proc, 'exit')
  const lines = createInterface({ input: proc.stdout })[Symbol.asyncIterator]()
  let id = 0
  function send(msg) {
    proc.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...msg }) + '\n')
  }
  async function request(method, params = {}) {
    send({ id: ++id, method, params })
    const item = await lines.next()
    assert(!item.done)
    const reply = JSON.parse(item.value)
    assert.equal(reply.id, id)
    return reply
  }
  try {
    assert.equal((await request('tools/list')).error.code, -32002)
    const handshake = await request('initialize', {
      protocolVersion: '2025-11-25',
      capabilities: {},
      clientInfo: { name: 'test', version: '1' },
    })
    assert(handshake.result.capabilities.tools)
    send({ method: 'notifications/initialized' })
    const tools = (await request('tools/list')).result.tools
    assert.equal(new Set(tools.map((t) => t.name)).size, tools.length)
    assert(tools.every((t) => t.inputSchema.additionalProperties === false))
    await run(tools, async (name, args = {}) => request('tools/call', { name, arguments: args }), request)
  } finally {
    proc.stdin.end()
    assert.equal((await done)[0], 0)
  }
}
try {
  const url =
    'http://' +
    (await once(server.stdout, 'data', { signal: AbortSignal.timeout(15000) }))[0]
      .toString()
      .trim()
      .split(' ')
      .at(-1)
  const encrypted = randomBytes(16).toString('hex')
  const createSpace = await fetch(url + '/api/v1/spaces', {
    method: 'POST',
    headers: { Authorization: 'Bearer ' + token, 'Content-Type': 'application/json' },
    body: JSON.stringify({ action: 'create', id: encrypted, name: 'Encrypted', encrypted: true }),
  })
  assert(createSpace.ok)
  const local = ['--home', home]
  const cli = (args, ...command) =>
    JSON.parse(execFileSync(exe, [...args, ...command], { env, stdio: ['ignore', 'pipe', 'pipe'] }))
  cli(local, 'init')
  assert.throws(() => cli(local, 'init'))
  assert.throws(() => cli(['--server', 'http://example.com'], 'shelves'))
  for (const base of [local, ['--server', url]]) {
    const options = base
    const call = (name, a) => cli(options, name, '--json', JSON.stringify(a))
    assert.equal(cli(base, 'spaces').length, 1)
    assert.equal(cli(base, 'shelves')[0].id, 'main')
    if (base !== local) assert.throws(() => call('shelves', { space: encrypted }))
    const { id: shelf } = cli(base, 'shelf-create', '--name', '海上故事', '--kind', 'audiobook')
    const chapter = call('import', {
      shelf,
      path: path.join(inbox, 'chapter.flac'),
      title: '灯塔',
      creator: 'Lin',
      collection: '群岛',
    })
    const { id, asset } = chapter
    assert(asset && id)
    assert.equal(call('search', { query: '灯塔', shelf }).items[0].id, id)
    assert.throws(() => call('delete', { shelf, id, confirm: 'wrong' }))
    assert.throws(() => call('edit', { shelf, id, hidden: true }))
    call('favorite', { shelf, id, value: true })
    call('progress', { shelf, asset, position: 32 })
    call('edit', { shelf, id, title: '群岛修订' })
    const item = call('detail', { shelf, id })
    assert.equal(item.creator, 'Lin')
    assert(item.star)
    assert.equal(item.title, '群岛修订')
    assert.equal(item.assets.items[0].position, 32)
    assert.equal(item.assets.items[0].managed, base !== local)
    const c = item.assets.items[0].chapter
    call('chapters', { shelf, id, before: [c], rows: [{ id: c, title: '灯塔修订', number: 1 }] })
    assert.equal(call('detail', { shelf, id }).assets.items[0].chapterTitle, '灯塔修订')
    const next = call('import', {
      shelf,
      title: '雾',
      collection: '群岛修订',
      creator: 'Lin',
      path: path.join(inbox, 'other.flac'),
    })
    assert.equal(next.id, id)
    const other = call('detail', { shelf, id }).assets.items.find((f) => f.id === next.asset).chapter
    const split = call('split-chapters', { shelf, id, chapters: [other], title: '新卷' }).created[0]
    assert.equal(call('search', { shelf }).total, 2)
    call('merge-books', { shelf, id, source: split, confirm: split })
    assert.equal(call('detail', { shelf, id }).assets.total, 2)
    call('delete-chapter', { shelf, id, chapter: other, confirm: other })
    assert.equal(call('detail', { shelf, id }).assets.total, 1)
    call('archive', { shelf, id })
    assert.equal(call('search', { shelf }).total, 0)
    call('restore', { shelf, id })
    const imported = call('import', {
      shelf: 'main',
      path: path.join(inbox, 'note.pdf'),
      title: '海上笔记',
      language: '英语',
    })
    const book = { shelf: 'main', id: String(imported.workID) }
    call('edit', { ...book, creator: 'Tan' })
    call('reading', { ...book, state: 'reading' })
    const entry = call('detail', book)
    assert.equal(entry.author, 'Tan')
    assert.equal(entry.reading, 'reading')
    const sha = entry.editions.items[0].sha256
    call('trash-edition', { shelf: 'main', sha, confirm: sha })
    const trash = call('trash', { shelf: 'main' }).items
    assert.equal(trash.length, 1)
    call('restore-edition', { shelf: 'main', trash_id: trash[0].trashID })
    assert.equal(call('detail', book).editions.total, 1)
    await mcp(options, async (tools, invoke, request) => {
      writeFileSync(policy, 'false')
      assert.equal((await request('tools/list')).error.code, -32001)
      assert.equal((await invoke('search', {})).error.code, -32001)
      assert.equal((await invoke('delete', { shelf, id, confirm: id })).error.code, -32001)
      assert.throws(() => cli(options, 'mcp'), /MCP 已关闭/)
      assert.equal(cli(options, 'spaces').length, 1)
      writeFileSync(policy, 'invalid')
      assert.equal((await invoke('spaces')).error.code, -32001)
      writeFileSync(policy, 'true')
      assert(tools.find((t) => t.name === 'delete').annotations.destructiveHint)
      assert(
        !tools.some((t) => t.name === 'import' || t.name === 'new_book' || t.inputSchema.properties.path),
      )
      for (const path of ['../input/../../does-not-exist', 'note.pdf']) {
        assert.equal((await invoke('import', { shelf, path })).error.code, -32602)
      }
      assert((await invoke('edit', { shelf, id, path: 'note.pdf', title: 'Injected' })).result.isError)
      assert((await invoke('delete', { shelf, id })).result.isError)
      const result = await invoke('search', { query: '群岛修订' })
      assert.equal(result.result.structuredContent.items[0].id, id)
      assert(!JSON.stringify(result).includes(token))
      assert.equal((await invoke('delete', { shelf, id, confirm: id })).result.isError, false)
      assert.equal((await invoke('search', { shelf })).result.structuredContent.total, 0)
      assert.equal((await invoke('shelf_delete', { shelf, confirm: shelf })).result.isError, false)
    })
    assert(existsSync(path.join(inbox, 'chapter.flac')))
    await mcp([...options, '--read-only'], async (tools, invoke) => {
      assert(tools.every((t) => t.annotations.readOnlyHint))
      assert.equal((await invoke('shelf_create', { name: 'unsafe', kind: 'movie' })).error.code, -32602)
    })
    // The reason for a refusal must reach the user in both modes.
    assert.throws(() => call('favorite', { ...book, id: '999999999', value: true }), /作品已不存在/)
    if (base !== local) {
      const wrong = { env: { ...env, OMNI_TOKEN: '0'.repeat(64) }, stdio: ['ignore', 'pipe', 'pipe'] }
      assert.throws(() => execFileSync(exe, [...base, 'shelves'], wrong), /访问令牌无效/)
    }
    writeFileSync(
      path.join(inbox, 'newer.pdf'),
      readFileSync('tests/fixtures/note.pdf', 'latin1') + '\n% newer\n',
      'latin1',
    )
    const newer = call('import', { shelf: 'main', path: path.join(inbox, 'newer.pdf'), replace: sha })
    assert.equal(newer.status, 'replaced')
    assert.equal(newer.version, 2)
    const kept = call('detail', book).editions.items
    assert.deepEqual(
      kept.map((e) => e.sha256),
      [newer.sha256],
    )
    assert.equal(call('trash', { shelf: 'main' }).items[0].sha256, sha)
    await mcp(options, async (tools, invoke) => {
      const result = async (name, args) => (await invoke(name, args)).result.structuredContent
      const made = await result('shelf_create', { name: '回执', kind: 'music' })
      assert.equal(made.ok, true)
      assert.deepEqual(await result('shelf_archive', { shelf: made.id }), { ok: true, shelf: made.id })
      const marked = await result('reading', { ...book, state: 'read' })
      assert.equal(marked.id, book.id)
      assert.equal(marked.state, 'read')
      const refused = (await invoke('search', { kind: 'ebook' })).result
      assert(refused.isError && refused.content[0].text.includes('audiobook'))
      await result('shelf_restore', { shelf: made.id })
      await result('shelf_delete', { shelf: made.id, confirm: made.id })
    })
    console.log(
      'PASS',
      base === local ? 'local' : 'server',
      'CLI, MCP, upload, progress, edit, recovery, deletion guards and privacy',
    )
  }
  // JSON-RPC batches exist only in protocol 2025-03-26.
  for (const [version, batched] of [
    ['2025-03-26', true],
    ['2025-11-25', false],
  ]) {
    const proc = spawn(exe, [...local, 'mcp'], { env, stdio: ['pipe', 'pipe', 'inherit'] })
    const done = once(proc, 'exit')
    const lines = createInterface({ input: proc.stdout })[Symbol.asyncIterator]()
    const send = (msg) => proc.stdin.write(JSON.stringify(msg) + '\n')
    const read = async () => JSON.parse((await lines.next()).value)
    const ping = (id) => ({ jsonrpc: '2.0', id, method: 'ping' })
    const ready = { jsonrpc: '2.0', method: 'notifications/initialized' }
    const params = { protocolVersion: version, capabilities: {}, clientInfo: { name: 'test', version: '1' } }
    send({ jsonrpc: '2.0', id: 1, method: 'initialize', params })
    const hello = (await read()).result
    assert.equal(hello.protocolVersion, version)
    assert(hello.instructions.includes('omni help import'))
    send(ready)
    // Notifications get no reply, so an all-notification batch stays silent.
    if (batched) send([ready])
    send([ping(2), ready, ping(3)])
    const reply = await read()
    if (batched)
      assert.deepEqual(
        reply.map((r) => r.id),
        [2, 3],
      )
    else assert.equal(reply.error.code, -32600)
    send([])
    assert.equal((await read()).error.code, -32600)
    proc.stdin.end()
    assert.equal((await done)[0], 0)
  }
  console.log('PASS edition replacement, refusal reasons, MCP receipts and protocol batches')
  await Promise.all(
    Array.from({ length: 5 }, (_, n) =>
      promisify(execFile)(exe, [
        ...local,
        'new-book',
        '--shelf',
        'main',
        '--language',
        '英语',
        '--title',
        'concurrent ' + n,
      ]),
    ),
  )
  assert.equal(cli(local, 'search', '--query', 'concurrent').total, 5)
  console.log('PASS concurrent local catalog writes')
} finally {
  server.kill('SIGINT')
  await exit
  rmSync(tmp, { recursive: true, force: true })
}
