import { ios, remote } from './connection'
import { translator } from './i18n'
import { useEffect, useRef, useState } from 'react'
import { ArrowDownCircle, Check, Folder, Trash2 } from 'lucide-react'
import { useLibrary, save, size } from './api'
import type { DownloadRequest, Edition, PanelProps } from './api'
import { Modal } from './ui'
import { ProviderPanel, SourceSettings } from './DownloadsSources'
import type { SearchTarget } from './DownloadsSources'
import {
  active,
  downloadMessage,
  fallbackNotice,
  history,
  live,
  pending,
  quotaWarning,
  ready,
  reconcile,
  restartHistory,
  updateStatuses,
} from './DownloadsQueue'
import type { Hit, Job, JobStatus } from './DownloadsQueue'
import './downloads.css'

type DownloadProps = PanelProps & {
  panel: 'jobs' | 'sources' | 'provider' | null
  request: DownloadRequest | null
  clearRequest: () => void
  openAccount: () => void
  active: (n: number) => void
}

function stateText(job: Job) {
  if (ready(job)) return job.saved ? '已保存' : ios ? '可保存到设备' : '待保存'
  if (job.status.state === 'review' && live(job)) return '请选择备用版本'
  return (
    job.status.error ||
    {
      starting: '正在加入队列',
      queued: '排队中',
      running: '正在下载并校验',
      retrying: '等待重试',
      cancelled: '已取消',
      expired: '已过期或任务中断',
      failed: '下载失败',
      ready: '领取已过期',
      review: '候选已过期',
    }[job.status.state]
  )
}

function createdLabel(created: number) {
  // The original Swift Transfer stored seconds from the Apple reference date.
  const ms = created < 1e11 ? (created + 978307200) * 1000 : created
  return new Date(ms).toLocaleString()
}

function Progress({ status, t }: { status: JobStatus; t: ReturnType<typeof translator> }) {
  const { progress } = status
  if (!progress) return null
  return progress.mirrors.map((m, i) => {
    const percent = progress.total > 0 ? Math.min(100, (m.received / progress.total) * 100) : 0
    return (
      <div className="dl-lane" key={i}>
        <div className="line">
          <small className="dl-clip grow">{m.name}</small>
          <small>
            {m.failed
              ? downloadMessage(m.reason || '失败', t)
              : m.received === 0
                ? t('连接中')
                : size(m.speed) + '/s'}
          </small>
          <small>{percent.toFixed(1)}%</small>
        </div>
        <progress max="100" value={percent} aria-label={m.name} />
      </div>
    )
  })
}

export function Downloads(props: DownloadProps) {
  const { data, request, panel, notify, close, refresh } = props
  const { api, fileAction } = useLibrary()
  const t = translator(data.settings.locale)
  const [jobs, render] = useState<Job[]>([])
  const [loaded, setLoaded] = useState(false)
  const [error, setError] = useState('')
  const [query, search] = useState<SearchTarget | null>(null)
  const [showResults, results] = useState(false)
  const [busy, setBusy] = useState<string[]>([])
  const locks = useRef(new Set<string>())
  const current = useRef<Job[]>([])
  // Bind the revision to this queue. A late write from a previous view cannot
  // borrow a newer revision after the user refreshes the server library.
  const revision = useRef('')
  async function remoteHistory(items?: Job[]) {
    const result = await api<{ revision: string; items: Job[] }>(
      'history',
      items ? { revision: revision.current, items } : {},
    )
    revision.current = result.revision
    return result.items.map(({ saved, ...job }) => ({ ...job, needsSave: false }))
  }
  const journal = useRef(Promise.resolve(true))
  const handled = useRef<DownloadRequest | null>(null)
  const activeCount = jobs.filter((j) => active(j) || busy.includes(j.id)).length
  useEffect(() => props.active(activeCount), [activeCount])

  // Keep history writes in submission order, even while save/collect and status calls overlap.
  function commit(next: Job[], persist = true) {
    current.current = next
    render(next)
    if (persist) {
      journal.current = journal.current
        .then(async () => {
          if (remote) await remoteHistory(history(next))
          else await api('history', { items: history(next) })
          setError((old) => (old.startsWith(t('下载历史保存失败：')) ? '' : old))
          return true
        })
        .catch((e) => {
          setError(t('下载历史保存失败：') + e)
          notify(t('下载历史保存失败：') + e)
          return false
        })
    }
    return journal.current
  }
  function update(id: string, patch: Partial<Job>) {
    commit(current.current.map((job) => (job.id === id ? { ...job, ...patch } : job)))
  }

  useEffect(() => {
    let disposed = false
    const load = remote ? remoteHistory() : api<Job[]>('history')
    load
      .then((items) => {
        if (disposed) return
        if (
          !Array.isArray(items) ||
          items.some(
            (item) =>
              !item ||
              !/^[0-9a-f]{32}$/.test(item.id) ||
              typeof item.file?.md5 !== 'string' ||
              typeof item.file?.格式 !== 'string' ||
              typeof item.status?.state !== 'string' ||
              (item.status.failures != null &&
                (!Array.isArray(item.status.failures) ||
                  item.status.failures.some(
                    (f) => typeof f?.name !== 'string' || typeof f?.reason !== 'string',
                  ))),
          )
        )
          throw Error(t('下载记录格式无效，未覆盖历史文件。'))
        commit(
          restartHistory(ios ? items.map((job) => ({ ...job, needsSave: false, saved: undefined })) : items),
          false,
        )
        setLoaded(true)
      })
      .catch((e) => {
        if (!disposed) setError(t('下载历史读取失败，请检查后重新启动。') + e)
      })
    return () => {
      disposed = true
    }
  }, [])

  useEffect(() => {
    if (!loaded) return
    const previous = current.current
    const next = reconcile(
      previous,
      data.works.flatMap((w) => w.local),
    )
    if (next.some((j, i) => j !== previous[i])) commit(next)
  }, [loaded, data.works])

  async function cancel(job: Job, remove = false) {
    if (locks.current.has(job.id)) return
    locks.current.add(job.id)
    setBusy([...locks.current])
    try {
      await api('jobs', { tokens: [job.id], cancel: true })
      if (remove) commit(current.current.filter((j) => j.id !== job.id))
      else update(job.id, { status: { state: 'cancelled' }, needsSave: false, needsImport: false })
    } catch (e) {
      notify(String(e))
    } finally {
      locks.current.delete(job.id)
      setBusy([...locks.current])
    }
  }

  async function retryNow(id: string) {
    if (locks.current.has(id)) return
    locks.current.add(id)
    setBusy([...locks.current])
    try {
      // Wake the existing mirror task. Enqueuing a new one could use provider quota.
      const result = await api<{ jobs: Record<string, JobStatus> }>('jobs', { tokens: [id], retryNow: true })
      if (current.current.some((j) => j.id === id && j.status.state === 'retrying'))
        commit(updateStatuses(current.current, result.jobs))
    } catch (e) {
      notify(String(e))
    } finally {
      locks.current.delete(id)
      setBusy([...locks.current])
    }
  }

  async function enqueue(
    file: Edition,
    title: string,
    workID?: number,
    editionCode?: string,
    source?: { ticket: string } | { mirrorsOnly: true },
  ) {
    const existing = current.current.find((j) => j.file.md5 === file.md5 && (pending(j) || ready(j)))
    if (existing) {
      if (ready(existing)) await finish(existing, 'save')
      else notify(t('此文件已在下载队列中。'))
      return false
    }
    const id = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) =>
      b.toString(16).padStart(2, '0'),
    ).join('')
    const { mirror, parallel, timeout, autoCollect } = data.settings
    const route = source && 'ticket' in source ? source : { md5: file.md5, mirror, ...source }
    const job: Job = {
      id,
      title,
      file,
      workID,
      editionCode,
      zDirect: 'ticket' in route,
      created: Date.now(),
      needsSave: !remote && !ios,
      needsImport: autoCollect,
      status: { state: 'starting' },
    }
    // Persist the recovery token before starting a request that may consume quota.
    const recorded = await commit([job, ...current.current])
    const stillActive = () => current.current.some((j) => j.id === id && active(j))
    if (!stillActive()) return false
    if (!recorded) {
      update(id, { status: { state: 'failed', error: '未能保存领取凭证，下载未启动' } })
      return false
    }
    try {
      await api('enqueue', { ...route, parallel, timeout, token: id })
      if (!stillActive()) {
        await api('jobs', { tokens: [id], cancel: true })
        return false
      }
      update(id, { status: { state: 'queued' } })
      return true
    } catch (e) {
      if (stillActive()) update(id, { status: { state: 'failed', error: String(e) } })
      notify(String(e))
      return false
    }
  }

  useEffect(() => {
    if (!request) {
      handled.current = null
      return
    }
    if (handled.current === request || !loaded) return
    handled.current = request
    props.clearRequest()
    const { work, code, file } = request
    if (request.search) {
      search({ wid: work.id, code, title: work.displayTitle || work.title })
      results(true)
    } else if (file) void enqueue(file, work.displayTitle || work.title, work.id, code)
  }, [request, loaded])

  useEffect(() => {
    if (!panel) {
      search(null)
      results(false)
    }
  }, [panel])

  useEffect(() => {
    if (!loaded) return
    const timed = jobs.filter((j) => ['ready', 'review'].includes(j.status.state))
    if (!timed.length) return
    const next = Math.min(...timed.map((j) => (j.status.expires ?? 0) * 1000))
    const timeout = setTimeout(
      () => {
        commit(
          current.current.map((j) =>
            ['ready', 'review'].includes(j.status.state) && !live(j)
              ? {
                  ...j,
                  status: { ...j.status, state: 'expired', candidates: undefined },
                  needsImport: false,
                  needsSave: false,
                }
              : j,
          ),
        )
      },
      Math.max(0, next - Date.now()),
    )
    return () => clearTimeout(timeout)
  }, [loaded, jobs])

  // Delayed retries run in the backend. Only poll for state, never replay enqueue.
  const polling = jobs.some((j) => active(j) && j.status.state !== 'starting')
  const waiting = jobs.some((j) => j.status.state === 'retrying')
  useEffect(() => {
    if (!polling && !waiting) return
    let stopped = false,
      timer: number
    async function poll() {
      const tracked = current.current.filter((j) => pending(j) && j.status.state !== 'starting').slice(0, 100)
      if (!tracked.length) return
      const observed = new Map(tracked.map((job) => [job.id, job.status]))
      try {
        const reply = await api<{ jobs: Record<string, JobStatus> }>('jobs', { tokens: [...observed.keys()] })
        if (stopped) return
        const previous = current.current
        const next = updateStatuses(previous, reply.jobs, observed)
        const changed = next.some(
          (j, i) =>
            j.status.state !== previous[i].status.state || j.status.retryAt !== previous[i].status.retryAt,
        )
        commit(next, changed)
        if (next.some((j, i) => j.status.state === 'review' && pending(previous[i])))
          notify(t('请在下载中心核对备用版本。'))
        setError((old) => (old.startsWith(t('无法更新进度：')) ? '' : old))
      } catch (e) {
        if (!stopped) setError(t('无法更新进度：') + e)
      }
      if (!stopped) {
        const nextRetry = Math.min(...tracked.map((j) => (j.status.retryAt ?? 0) * 1000))
        timer = window.setTimeout(
          poll,
          polling ? 600 : Math.max(600, Math.min(15000, nextRetry - Date.now())),
        )
      }
    }
    void poll()
    return () => {
      stopped = true
      clearTimeout(timer)
    }
  }, [polling, waiting])

  async function finish(job: Job, mode: 'auto' | 'save' | 'collect') {
    const id = job.id
    if (!ready(job) || locks.current.has(id)) return
    locks.current.add(id)
    setBusy([...locks.current])
    try {
      if (mode === 'save' || (mode === 'auto' && job.needsSave && !job.saveError)) {
        try {
          const path = mode === 'save' ? await save({ defaultPath: job.status.filename }) : null
          if (mode === 'save' && !path) return
          const destination = path
            ? { path }
            : data.settings.directory
              ? { directory: data.settings.directory }
              : {}
          const saved = await api<{ path: string }>('save_download', { token: id, ...destination })
          if (ios) notify(t('已保存到设备'))
          update(id, {
            saved: remote || ios ? undefined : saved.path,
            needsSave: false,
            saveError: undefined,
          })
        } catch (e) {
          if (ios && String(e) === '已取消保存') return
          update(id, { saveError: String(e), needsSave: false })
          notify(t('保存失败：') + e)
        }
      }
      if (mode === 'collect' || (mode === 'auto' && job.needsImport && !job.importError && !job.localFile)) {
        try {
          const response = await api('collect', {
            readyToken: id,
            expectedHash: job.status.sha256 ?? job.file.md5,
            workID: job.workID,
            editionCode: job.editionCode,
          })
          if (!response.localFile) throw Error(response.message || t('未能入库'))
          update(id, {
            localFile: response.localFile,
            localSHA: job.status.sha256,
            needsImport: false,
            importError: undefined,
          })
          await refresh()
        } catch (e) {
          update(id, { importError: String(e), needsImport: false })
          notify(t('自动入库未完成：') + e)
        }
      }
    } finally {
      locks.current.delete(id)
      setBusy([...locks.current])
    }
  }

  // A ready record may be restored on launch. Complete one at a time in queue order.
  useEffect(() => {
    if (!loaded || locks.current.size) return
    const candidate = [...jobs]
      .reverse()
      .find(
        (j) =>
          ready(j) && ((j.needsSave && !j.saveError) || (j.needsImport && !j.localFile && !j.importError)),
      )
    if (candidate) void finish(candidate, 'auto')
  }, [jobs, loaded, busy])

  const searching = showResults && query && panel !== null
  function findEditions(job: Job) {
    if (!job.workID) return
    search({
      wid: job.workID,
      title: job.title,
      code: job.editionCode || 'eng',
      format: job.file.格式,
      candidates: job.status.state === 'review' ? job.status.candidates : undefined,
      previous: job.status.state === 'review' ? job.id : undefined,
    })
    results(true)
  }
  function dismiss() {
    results(false)
    search(null)
    close()
  }
  async function downloadHit(hit: Hit) {
    const hash = hit.md5 ?? hit.sha256
    if (!query || !hash) throw Error(t('候选缺少文件摘要'))
    const file: Edition = { md5: hash, 格式: hit.ext, 大小: hit.size }
    const started = await enqueue(file, hit.title, query.wid, query.code, { ticket: hit.ticket })
    if (started && query.previous) {
      const previous = current.current.find((j) => j.id === query.previous)
      if (previous) await cancel(previous, true)
    }
    if (started) {
      results(false)
      search(null)
      if (panel === 'provider') {
        close()
        notify(t('已加入下载中心。'))
      }
    }
  }

  if (!panel) return null
  if (panel === 'sources')
    return (
      <Modal wide title={t('下载与来源')} close={dismiss}>
        <SourceSettings {...props} close={dismiss} />
      </Modal>
    )
  if (panel === 'provider' || searching)
    return (
      <Modal title={searching ? t('在 Z-Library 查找版本') : t('Z-Library 设置')} close={dismiss}>
        <ProviderPanel
          t={t}
          key={query?.previous || query?.wid || 'account'}
          query={searching ? query : null}
          format={query?.format ?? data.settings.format}
          onDownload={downloadHit}
          close={dismiss}
        />
      </Modal>
    )
  return (
    <Modal title={t('下载中心')} close={dismiss}>
      <div className="dl">
        <div className="line">
          <p className="grow">{t('关闭面板后继续下载。校验通过的文件可在 24 小时内再次保存。')}</p>
          <button onClick={props.openAccount}>{t('Z-Library 设置…')}</button>
        </div>
        {error && (
          <p role="alert" className="dl-error">
            {error}
          </p>
        )}
        {!jobs.length && (
          <div className="dl-empty">
            <ArrowDownCircle size={34} />
            <p>{loaded ? t('还没有下载记录') : error ? t('下载历史不可用') : t('正在读取下载历史…')}</p>
          </div>
        )}
        <div className="dl-history">
          {jobs.map((job) => {
            const { id, title, file, status } = job
            const review = status.state === 'review' && live(job)
            const delayed = status.state === 'retrying'
            const canFind = status.state === 'failed' && !!job.workID
            const fallback = fallbackNotice(status)
            const uncertain = fallback === quotaWarning || status.error === quotaWarning
            const saved = job.saved
            const locked = busy.includes(id)
            return (
              <section key={id} className="dl-row">
                <div className="line">
                  <b className="grow">{title}</b>
                  <small>
                    {file.格式.toUpperCase()} · {size(status.size ?? file.大小)}
                  </small>
                </div>
                <small>
                  {[
                    createdLabel(job.created),
                    status.source,
                    status.seconds != null ? status.seconds.toFixed(1) + ' ' + t('秒') : null,
                  ]
                    .filter(Boolean)
                    .join(' · ')}
                </small>
                {delayed && status.retryAt != null && status.retry != null && (
                  <strong className="dl-retry" role="status">
                    {t('下次重试')} {new Date(status.retryAt * 1000).toLocaleTimeString()}
                    {' · '}
                    {t('第 {n}/3 次重试').replace('{n}', String(status.retry))}
                  </strong>
                )}
                <p className={status.error === quotaWarning ? 'dl-error' : undefined}>
                  {downloadMessage(stateText(job), t)}
                </p>
                {fallback && fallback !== status.error && (
                  <small className={uncertain ? 'dl-error' : undefined}>{t(fallback)}</small>
                )}
                {active(job) && <Progress status={status} t={t} />}
                {!!status.failures?.length && !active(job) && (
                  <details className="dl-failures">
                    <summary>
                      {t('来源失败详情')} ({status.failures.length})
                    </summary>
                    {status.failures.map((failure, i) => (
                      <small className="between" key={i}>
                        <span>{failure.name}</span>
                        <span>{downloadMessage(failure.reason, t)}</span>
                      </small>
                    ))}
                  </details>
                )}
                {job.localFile && (
                  <small className="line" title={job.localFile}>
                    <Check />
                    {t('已入库')}
                  </small>
                )}
                {job.saveError && <p className="dl-error">{t(job.saveError)}</p>}
                {job.importError && <p className="dl-error">{t(job.importError)}</p>}
                <fieldset disabled={locked} className="line dl-wrap">
                  {pending(job) ? (
                    <>
                      {delayed && <button onClick={() => retryNow(id)}>{t('立即重试')}</button>}
                      <button onClick={() => cancel(job)}>{t('取消下载')}</button>
                    </>
                  ) : (
                    <>
                      {review && job.workID ? (
                        <button onClick={() => findEditions(job)}>{t('核对版本')}</button>
                      ) : ready(job) ? (
                        <>
                          <button onClick={() => finish(job, 'save')}>{t('另存为…')}</button>
                          {!job.localFile && (
                            <button onClick={() => finish(job, 'collect')}>{t('加入本机藏书')}</button>
                          )}
                        </>
                      ) : job.zDirect ? (
                        !canFind && <small>{t('请回到书目重新搜索版本')}</small>
                      ) : (
                        <button
                          title={t('仅重试普通镜像，不消耗账号配额')}
                          onClick={() =>
                            enqueue(file, title, job.workID, job.editionCode, { mirrorsOnly: true })
                          }
                        >
                          {t(uncertain ? '仅重试普通镜像' : '重试')}
                        </button>
                      )}
                      {canFind && (
                        <button onClick={() => findEditions(job)}>{t('在 Z-Library 查找版本')}</button>
                      )}
                      {saved && (
                        <button
                          title={saved}
                          onClick={() => fileAction('reveal', saved).catch((e) => notify(String(e)))}
                        >
                          <Folder />
                          {t('显示文件')}
                        </button>
                      )}
                      <span className="grow" />
                      <button
                        title={t('移除记录和暂存，不影响已保存的文件')}
                        aria-label={t('移除记录')}
                        onClick={() => cancel(job, true)}
                      >
                        <Trash2 />
                      </button>
                    </>
                  )}
                </fieldset>
              </section>
            )
          })}
        </div>
      </div>
    </Modal>
  )
}
