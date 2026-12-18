import type { Edition, Local } from './api'

export interface Hit {
  id: string
  ticket: string
  title: string
  author: string
  language: string
  publisher: string
  year: string
  ext: string
  size: number
  isbn: string[]
  rank: number
  eligible: boolean
  sha256?: string
  md5?: string
}

interface Lane {
  name: string
  received: number
  speed: number
  failed: boolean
}
export interface JobStatus {
  state: 'starting' | 'queued' | 'running' | 'failed' | 'review' | 'ready' | 'cancelled' | 'expired'
  filename?: string
  size?: number
  sha256?: string
  error?: string
  seconds?: number
  expires?: number
  source?: string
  progress?: { total: number; mirrors: Lane[] }
  candidates?: Hit[]
}
export interface Job {
  id: string
  title: string
  file: Edition
  created: number
  workID?: number
  editionCode?: string
  status: JobStatus
  saved?: string
  zDirect?: boolean
  needsImport?: boolean
  needsSave?: boolean
  localFile?: string
  localSHA?: string
  importError?: string
  saveError?: string
}

export function active(job: Job) {
  return ['starting', 'queued', 'running'].includes(job.status.state)
}

export function live(job: Job) {
  return (job.status.expires ?? 0) * 1000 > Date.now()
}

export function ready(job: Job) {
  return job.status.state === 'ready' && live(job)
}

export function restartHistory(jobs: Job[]): Job[] {
  // Review tickets are in-memory and a "starting" token may already be queued.
  return jobs.map((job) => {
    const state = job.status.state
    if (state === 'starting' || state === 'review') {
      return { ...job, status: { state: state === 'starting' ? 'queued' : 'expired' } }
    }
    return job
  })
}

export function history(jobs: Job[]) {
  // Only the pickup token survives a restart. Never persist one-use provider tickets.
  return jobs.map(({ status, ...job }) => {
    const { progress: _progress, candidates: _candidates, ...saved } = status
    return { ...job, status: saved }
  })
}

export function updateStatuses(jobs: Job[], statuses: Record<string, JobStatus>) {
  return jobs.map((job) => {
    const next = statuses[job.id]
    // The response can be older than a local cancellation or completion.
    return next && active(job) && job.status.state !== 'starting' ? { ...job, status: next } : job
  })
}

export function reconcile(jobs: Job[], editions: Local[]) {
  // Version numbers and file names can be reused after a move to Trash.
  const files = new Map(editions.map((e) => [e.sha256, e]))
  const old = new Map(editions.filter((e) => e.sourceMD5).map((e) => [e.sourceMD5, e]))
  return jobs.map((job) => {
    if (!job.localSHA && !job.localFile) return job
    const hash = job.localSHA ?? job.status.sha256
    const file = hash ? files.get(hash) : old.get(job.file.md5)
    if (!file)
      return job.localFile ? { ...job, localSHA: hash, localFile: undefined, needsImport: false } : job
    if (
      job.localSHA === file.sha256 &&
      job.localFile === file.file &&
      job.workID === file.id &&
      job.editionCode === file.code
    )
      return job
    return {
      ...job,
      localFile: file.file,
      localSHA: file.sha256,
      workID: file.id,
      editionCode: file.code,
      needsImport: false,
    }
  })
}
