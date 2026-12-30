import { createContext, useContext, useEffect, useRef } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { remote, remoteCall, remoteFile } from './connection'
export { open, save, confirm } from './connection'
export type Fields = Record<string, string>
export interface Local {
  cloudOnly?: boolean
  id: number
  work: string
  language: string
  code: string
  title: string
  version: number
  sha256: string
  file: string
  size?: number
  trashID?: string
  deletedAt?: number
  sourceMD5?: string
  md5?: string
  cover?: string
}
export interface Variant {
  title?: string
  cover?: string
  isbn?: string
  hashes?: string[]
  fields?: Fields
}
export interface Work {
  publisherPreferred?: boolean
  md5?: string
  id: number
  title: string
  displayTitle: string
  cat: string
  series: string
  lang: string
  canon: boolean
  nfiles: number
  author?: string
  stype?: string
  sub?: string
  cover?: string
  pub?: string
  fmts?: string
  year?: number
  no?: number
  sord?: number
  pages?: number
  isbn?: string
  legacy?: number[]
  aliases?: number[]
  withdrawnChoices?: number[]
  local: Local[]
  variants: Record<string, Variant>
  edits: Fields
  languageEdits: Record<string, Fields>
  lockedFields: string[]
  languageLocks: Record<string, string[]>
  searchable: string
  codes: string[]
}
export interface Edition {
  md5: string
  格式: string
  大小: number
  损坏?: string
  下架?: string
  收录时间?: string
}
export interface Detail {
  md5?: string
  files: Edition[]
  meta?: {
    isbn13?: string
    出版社?: string
    出版日期?: string
    装帧?: string
    封面画师?: string
    简介?: string
    页数?: number
    来源?: string
  }
  isbn?: string
}
export interface Shelf {
  books: Fields
  series: Fields
  reading: Fields
}
export interface Settings {
  seriesOrder: string[]
  external: string
  md5Lookup: string
  order: string
  theme: 'dark' | 'light' | 'system'
  card: number
  gap: number
  rad: number
  fit: boolean
  author: boolean
  year: boolean
  number: boolean
  counts: boolean
  showLang: boolean
  summary: boolean
  font: number
  spacing: number
  hideBad: boolean
  sort: string
  descending: boolean
  layout: string
  lang: string
  cat: string
  series: string
  canon: boolean
  cover: boolean
  parallel: number
  timeout: number
  format: string
  mirror: string
  autoCollect: boolean
  directory: string
  locale: string
  hue: number
  sat: number
  motion: boolean
}
export interface Snapshot {
  works: Work[]
  languages: Fields
  trash: Local[]
  shelf: Shelf
  lookupSources: string[]
  active: string
  previous?: string
  empty: boolean
  settings: Settings
}
export interface Result {
  status: string
  message: string
  workID?: number
  localFile?: string
  counts?: number[]
  issues?: string[]
  pathName?: string
}
// A new ticket is issued for every entry, including a return to the
// same folder. Async callbacks capture the ticket that created them.
export const PlaceContext = createContext('')
export const usePlace = () => useContext(PlaceContext)
export const atPlace =
  (location: string) =>
  <T = Result>(op: string, args: object = {}): Promise<T> =>
    remote ? remoteCall(op, args) : invoke<T>('library', { op, args, location })
export const useApi = () => atPlace(usePlace())
// Bind commands to a specific library at render time. Delayed callbacks retain
// their original destination after navigation instead of consulting global state.
export const Library = createContext('main')
export function useLibrary() {
  const library = useContext(Library)
  const location = usePlace()
  const api = atPlace(location)
  return {
    library,
    location,
    api: <T = Result>(op: string, args: object = {}) => api<T>(op, { ...args, library }),
    fileAction: (action: 'open' | 'reveal' | 'external', file: string, template = '') =>
      remote
        ? remoteFile(action, file, template, library)
        : invoke<void>('local_file', { action, file, template, library, location }),
  }
}
export type Command = ReturnType<typeof atPlace>
export const coverUrl = (location: string, key: string, width: number, library: string) =>
  atPlace(location)<string>('cover', { key, width, library })
export type PanelProps = {
  data: Snapshot
  refresh: (focus?: number) => Promise<void>
  close: () => void
  notify: (s: string) => void
}
export type DownloadRequest = { work: Work; code: string; file?: Edition; search?: boolean }
export function size(n?: number) {
  return n === undefined
    ? '—'
    : n < 1024
      ? n + ' B'
      : n < 1048576
        ? Math.round(n / 1024) + ' KB'
        : (n / 1048576).toFixed(1) + ' MB'
}
export function fields(w: Work, d: Detail, code: string): Fields {
  const primary = code === w.lang,
    m = primary ? d.meta : undefined,
    v = w.variants[code]
  const primaryFile = w.local.find((e) => e.code === code)
  const matchingFiles = d.files.filter(
    (f) => (Object.keys(w.variants).find((k) => w.variants[k].hashes?.includes(f.md5)) || w.lang) === code,
  )
  // An ambiguous edition needs an explicit choice; don't send every file hash.
  const hash =
    primaryFile?.md5 ||
    primaryFile?.sourceMD5 ||
    (primary ? d.md5 || w.md5 : '') ||
    (matchingFiles.length === 1 ? matchingFiles[0].md5 : '')
  return {
    title: primary ? w.title : v?.title || w.local.find((l) => l.code === code)?.title || w.title,
    author: w.author || '',
    year: String(w.year || ''),
    series: w.series,
    no: String(w.no || ''),
    cat: w.cat,
    sub: w.sub || '',
    language: code,
    pub: m?.出版社 || (primary ? w.pub : '') || '',
    isbn: m?.isbn13 || (primary ? d.isbn : v?.isbn) || '',
    otherISBN: d.isbn || '',
    pages: String(m?.页数 || ''),
    date: m?.出版日期 || '',
    summary: m?.简介 || '',
    ...(v?.fields || {}),
    ...(primary ? w.edits : w.languageEdits[code] || {}),
    md5: hash,
  }
}

// The CLI, MCP and other clients write to the same library while this window
// is in the background. An open dialog may hold a draft, so it is left alone.
// lazy: a change made while this window stays in front still needs a manual
// refresh, add a change signal to the core if that becomes common.
export function useReturn(reload: () => unknown) {
  const latest = useRef(reload)
  latest.current = reload
  useEffect(() => {
    let away = false
    const leave = () => {
      away = true
    }
    const back = () => {
      if (!away || document.hidden) return
      away = false
      if (!document.querySelector('dialog[open]')) latest.current()
    }
    const change = () => (document.hidden ? leave() : back())
    window.addEventListener('blur', leave)
    window.addEventListener('focus', back)
    document.addEventListener('visibilitychange', change)
    return () => {
      window.removeEventListener('blur', leave)
      window.removeEventListener('focus', back)
      document.removeEventListener('visibilitychange', change)
    }
  }, [])
}
