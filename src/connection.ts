import { invoke } from '@tauri-apps/api/core'
import * as dialog from '@tauri-apps/plugin-dialog'

export const desktop = '__TAURI_INTERNALS__' in window
export let remote: string | null = null
let bearer = ''
let revision = ''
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
export const open = desktop
  ? dialog.open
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
}
async function request(endpoint: string, body?: FormData | string, token = bearer) {
  const response = await fetch('/api/v1/' + endpoint, {
    method: body ? 'POST' : 'GET',
    credentials: 'omit',
    redirect: 'error',
    cache: 'no-store',
    headers: {
      Authorization: 'Bearer ' + token,
      ...(typeof body === 'string' ? { 'Content-Type': 'application/json' } : {}),
    },
    body,
    signal: AbortSignal.timeout(body ? 300000 : 15000),
  })
  if (!response.ok)
    throw Error((await response.json().catch(() => null))?.error || '请求失败 (' + response.status + ')')
  return response
}
export async function connect(address: string, token: string) {
  if (desktop) {
    await server('connect', { address, token })
    location.reload()
    return
  }
  if (location.protocol !== 'https:' && !['localhost', '127.0.0.1', '[::1]'].includes(location.hostname))
    throw Error('远程访问需要 HTTPS')
  if ((await (await request('info', undefined, token)).json()).service !== 'omni')
    throw Error('不兼容的服务端')
  bearer = token
  remote = location.origin
}
export async function disconnect() {
  if (desktop) await server('disconnect')
  bearer = ''
  location.reload()
}
type Args = Record<string, unknown>
async function transfer(kind: 'rpc' | 'upload' | 'download', op: string, args: Args, local?: string) {
  const call = { op, args }
  if (desktop) return server(kind, { address: remote, call, local })
  let body: FormData | string = JSON.stringify(call)
  if (kind === 'upload') {
    const file = files.get(local!)
    if (!file) throw Error('请重新选择文件')
    const form = new FormData()
    form.append('request', body)
    form.append('file', file)
    body = form
  }
  const res = await request(kind, body)
  if (kind !== 'download') return res.json()
  const a = document.createElement('a')
  a.href = URL.createObjectURL(await res.blob())
  a.download = basename(local!)
  a.click()
  setTimeout(() => URL.revokeObjectURL(a.href), 30000)
}
export async function remoteCall(op: string, input: object) {
  if (op === 'busy' || op === 'expand') {
    if (desktop) return invoke('library', { op, args: input })
    if (op === 'expand') return (input as { paths: string[] }).paths.filter((p) => /\.(epub|pdf)$/i.test(p))
    return
  }
  const { path, ...args } = input as Args
  if (op === 'history') {
    const data = await transfer('rpc', op, args.items ? { ...args, revision } : args)
    revision = data.revision
    return data.items.map(({ saved, ...job }: Args) => ({ ...job, needsSave: false }))
  }
  if (typeof path === 'string' && path) {
    if (op === 'save_download' || op === 'preferences_export' || args.action === 'export') {
      await transfer(
        'download',
        op === 'save_download' ? 'ready' : op,
        op === 'save_download' ? { token: args.token } : {},
        path,
      )
      return op === 'mirrors' ? transfer('rpc', op, {}) : {}
    }
    return transfer('upload', op, args, path)
  }
  return transfer('rpc', op, args)
}
export async function remoteFile(action: string, file: string, template: string) {
  if (action === 'external') {
    const url = new URL(template.replace('{md5}', file))
    if (url.protocol !== 'https:' || url.username || url.password || url.hash) throw Error('外部链接无效')
    if (desktop) return invoke<void>('local_file', { action: 'remote_external', file, template })
    window.open(url.href, '_blank', 'noopener,noreferrer')
    return
  }
  const path = await save({ defaultPath: file })
  if (path) await transfer('download', 'book', { file }, path)
}
