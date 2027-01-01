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
  reason?: string
}
export interface JobStatus {
  state:
    'starting' | 'queued' | 'running' | 'retrying' | 'failed' | 'review' | 'ready' | 'cancelled' | 'expired'
  retry?: number
  retryAt?: number
  failures?: { name: string; reason: string }[]
  fallbackStatus?: string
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

// A delayed job still owns its file and token, but need not block quitting.
export function pending(job: Job) {
  return active(job) || job.status.state === 'retrying'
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
    if (!fallbackNotice(status, false)) delete saved.fallbackStatus
    return { ...job, status: saved }
  })
}

// A lost response can leave a charge in doubt. Recovery reports the same
// warning in "error" because the in-memory provider status is gone.
export const quotaWarning = '备用来源可能已扣除配额，请先核对后再试'

// A completed search or a restart ends any in-progress provider message.
export function fallbackNotice(status: JobStatus, live = true) {
  if (live && (status.state === 'running' || status.state === 'queued')) return status.fallbackStatus
  if (
    status.state === 'retrying' ||
    status.fallbackStatus === quotaWarning ||
    status.fallbackStatus === '备用来源未登录，请恢复会话' ||
    status.fallbackStatus === '备用来源搜索失败'
  )
    return status.fallbackStatus
}

export function updateStatuses(
  jobs: Job[],
  statuses: Record<string, JobStatus>,
  observed?: Map<string, JobStatus>,
) {
  return jobs.map((job) => {
    // A response issued before "Retry now" must not restore an old deadline.
    if (observed && observed.get(job.id) !== job.status) return job
    const next = statuses[job.id]
    // The response can be older than a local cancellation or completion.
    if (!next || !pending(job) || job.status.state === 'starting') return job
    if (
      next.state === 'retrying' &&
      next.retryAt === job.status.retryAt &&
      !next.failures &&
      job.status.failures
    )
      return { ...job, status: { ...next, failures: job.status.failures } }
    return { ...job, status: next }
  })
}

export function downloadMessage(message: string, t: (key: string) => string) {
  const code = /^镜像返回 HTTP (\d{3})$/.exec(message)
  return code ? t('镜像返回 HTTP ') + code[1] : t(message)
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
