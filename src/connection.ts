import { invoke } from '@tauri-apps/api/core'
import * as dialog from '@tauri-apps/plugin-dialog'

export const desktop = '__TAURI_INTERNALS__' in window
// iPadOS WebKit reports a Mac platform; touch points tell it apart.
export const ios =
  desktop &&
  (/iPhone|iPad|iPod/.test(navigator.userAgent) ||
    (/Mac/.test(navigator.platform) && navigator.maxTouchPoints > 1))
export const apple = ios || (desktop && navigator.platform.includes('Mac'))
export const iphone = ios && /iPhone|iPod/.test(navigator.userAgent)
export let remote: string | null = null
export let pairedMac = false
let bearer = ''
let space = 'primary'
export async function cloudSpaces<T>(call: object): Promise<T> {
  if (desktop) return server('spaces', { address: remote, call })
  return (await request('spaces', JSON.stringify(call))).json()
}
export async function selectSpace(id: string) {
  if (space === id) return
  window.dispatchEvent(new Event('omni-stop'))
  if (desktop) await server('select', { address: remote, space: id })
  else if (id !== space) await stream('').catch(() => {})
  space = id
  forgetFiles()
}
const files = new Map<string, File>()
let serial = 0
export function picked(list: FileList) {
  return Array.from(list, (file) => {
    const key = ++serial + '/' + file.name
    files.set(key, file)
    return key
  })
}
export function forgetFiles() {
  files.clear()
}
// The iOS picker imports a sandbox copy but serializes its path as a file URL.
function pickedPath(path: string) {
  if (!path.startsWith('file:')) return path
  const url = new URL(path)
  if (url.host || url.search || url.hash) throw Error('文件位置无效')
  return decodeURIComponent(url.pathname)
}
export const open = desktop
  ? ios
    ? ((async (options: dialog.OpenDialogOptions) => {
        const result = await dialog.open(options)
        return Array.isArray(result) ? result.map(pickedPath) : result && pickedPath(result)
      }) as typeof dialog.open)
    : dialog.open
  : (function (options: dialog.OpenDialogOptions = {}) {
      return new Promise<string | string[] | null>((resolve) => {
        const input = document.createElement('input')
        input.type = 'file'
        input.multiple = !!options.multiple
        input.webkitdirectory = !!options.directory
        input.accept = options.filters?.flatMap((f) => f.extensions.map((e) => '.' + e)).join(',') || ''
        input.oncancel = () => resolve(null)
        input.onchange = () => {
          const paths = picked(input.files!)
          resolve(options.multiple ? paths : paths[0] || null)
        }
        input.click()
      })
    } as typeof dialog.open)
function basename(value: string) {
  return (
    value
      .split(/[\\/]/)
      .pop()
      ?.replace(/[<>:"|?*]/g, '_') || 'download'
  )
}
export const save: typeof dialog.save = async (options = {}) => {
  // iOS presents the Files picker only after Rust has finished writing.
  if (ios) return basename(options.defaultPath || 'download')
  if (!remote) return dialog.save(options)
  const defaultPath = basename(options.defaultPath || 'download')
  return desktop ? dialog.save({ ...options, defaultPath }) : defaultPath
}
export const confirm: typeof dialog.confirm = desktop
  ? dialog.confirm
  : async (message) => window.confirm(String(message))
function server<T>(kind: string, req: object = {}) {
  return invoke<T>('server', { kind, req })
}
export async function initialize() {
  if (desktop) remote = await server<string | null>('status')
  if (ios && remote) pairedMac = await server<boolean>('paired_status')
}
async function request(endpoint: string, body?: FormData | string, token = bearer) {
  const response = await fetch('/api/v1/' + endpoint, {
    method: body ? 'POST' : 'GET',
    credentials: endpoint === 'stream' || endpoint === 'grant-file' ? 'same-origin' : 'omit',
    redirect: 'error',
    cache: 'no-store',
    headers: {
      'x-omni-space': space,
      Authorization: 'Bearer ' + token,
      ...(typeof body === 'string' ? { 'Content-Type': 'application/json' } : {}),
    },
    body,
    signal: AbortSignal.timeout(body instanceof FormData ? 3600000 : body ? 300000 : 15000),
  })
  if (!response.ok)
    throw Error((await response.json().catch(() => null))?.error || '请求失败 (' + response.status + ')')
  return response
}
export async function connect(address: string, token: string) {
  window.dispatchEvent(new Event('omni-stop'))
  if (desktop) {
    await server('connect', { address, token })
    location.reload()
    return
  }
  if (location.protocol !== 'https:' && !['localhost', '127.0.0.1', '[::1]'].includes(location.hostname))
    throw Error('远程访问需要 HTTPS')
  const info = await (await request('info', undefined, token)).json()
  if (info.service !== 'omni' || info.mediaApi !== 1) throw Error('不兼容的服务端')
  bearer = token
  remote = location.origin
}
export async function disconnect() {
  window.dispatchEvent(new Event('omni-stop'))
  if (desktop) await server('disconnect')
  if (!desktop) await stream('').catch(() => {})
  bearer = ''
  location.reload()
}
type Args = Record<string, unknown>
async function transfer(kind: 'rpc' | 'upload' | 'download', op: string, args: Args, local?: string) {
  const call = { op, args }
  if (desktop) return server(kind, { address: remote, call, local, space })
  let body: FormData | string = JSON.stringify(call)
  if (kind === 'upload') {
    const file = files.get(local!)
    if (!file) throw Error('请重新选择文件')
    const form = new FormData()
    form.append('request', body)
    form.append('file', file)
    body = form
  }
  if (kind !== 'download') return (await request(kind, body)).json()
  const originSpace = space
  const { ticket } = await (await request('grant-file', body)).json()
  if (space !== originSpace || !/^[a-f0-9]{32}$/.test(ticket)) throw Error('请重新请求下载')
  const a = document.createElement('a')
  a.href = '/fetch/' + ticket + (space === 'primary' ? '' : '?space=' + space)
  a.download = basename(local!)
  a.click()
}
export async function remoteCall(op: string, input: object) {
  if (op === 'busy' || op === 'expand' || op === 'media_expand') {
    if (desktop) return invoke('library', { op, args: input, location: 'remote' })
    if (op === 'expand') return (input as { paths: string[] }).paths.filter((p) => /\.(epub|pdf)$/i.test(p))
    return
  }
  const { path, ...args } = input as Args
  if (typeof path === 'string' && path) {
    if (
      op === 'save_download' ||
      op === 'preferences_export' ||
      args.action === 'export' ||
      (op === 'index' && args.action === 'publish')
    ) {
      await transfer(
        'download',
        op === 'save_download' ? 'ready' : op,
        op === 'save_download'
          ? { token: args.token, library: args.library }
          : op === 'index'
            ? args
            : { library: args.library },
        path,
      )
      return op === 'mirrors' ? transfer('rpc', op, { library: args.library }) : {}
    }
    return transfer('upload', op, args, path)
  }
  return transfer('rpc', op, args)
}
export async function remoteFile(action: string, file: string, template: string, library: string) {
  if (action === 'external') {
    const url = new URL(template.replace('{md5}', file))
    if (url.protocol !== 'https:' || url.username || url.password || url.hash) throw Error('外部链接无效')
    if (desktop)
      return invoke<void>('local_file', { action: 'remote_external', file, template, location: 'remote' })
    window.open(url.href, '_blank', 'noopener,noreferrer')
    return
  }
  const path = await save({ defaultPath: file })
  if (path) await transfer('download', 'book', { file, library }, path)
}

export async function stream(id: string) {
  await request('stream', JSON.stringify({ id }))
  return '/play/' + id + (space === 'primary' ? '' : '?space=' + space)
}
export async function mediaFile(location: string, id: string, filename: string, reveal = false) {
  if (!remote) return invoke('local_file', { action: reveal ? 'media_reveal' : 'media', file: id, location })
  if (!desktop) {
    const a = document.createElement('a')
    a.href = await stream(id)
    a.download = basename(filename)
    a.click()
    return
  }
  const path = await save({ defaultPath: filename })
  if (path) await transfer('download', 'media', { id }, path)
}

// iOS plays through WebKit's own media stack (AirPlay, Picture in Picture,
// lock-screen controls) from the app's range-capable omnimedia scheme.
export function mediaURL(
  location: string,
  file: { id: string; bytes: number },
  secret: boolean,
  book = false,
) {
  if (!remote) return 'omnimedia://localhost/' + encodeURIComponent(location) + '/' + file.id
  // Scope overlapping WebKit probes to one play, including replays of the same chapter.
  // Audiobooks are read ahead and their player hears about the link (play, watch). Music
  // and video fetch each block directly (clip). Hidden libraries keep nothing in memory.
  const kind = book ? (secret ? '?watch=' : '?play=') : secret ? '' : '?clip='
  const play = kind && kind + crypto.getRandomValues(new Uint32Array(4)).join('.')
  return 'omnimedia://localhost/remote-' + file.id + '-' + file.bytes + play
}

// The paired Mac's hidden libraries, unlocked for this device only.
export function privacy<T>(call: object) {
  return server<T>('privacy', { address: remote, call })
}
