import { ios, remote } from './connection'
import { translator } from './i18n'
import { useEffect, useRef, useState } from 'react'
import {
  ArrowDownToLine,
  ArrowUpFromLine,
  CircleCheck,
  Folder,
  Gauge,
  Plus,
  Search,
  Trash2,
} from 'lucide-react'
import { useLibrary, confirm, open, save, size } from './api'
import type { PanelProps, Settings } from './api'
import type { Hit } from './DownloadsQueue'
import { downloadMessage } from './DownloadsQueue'

type Mirror = {
  id: string
  name: string
  kind: 'mapped' | 'ipfs' | 'dl'
  enabled: boolean
  coverage: number
  url?: string
  paused: boolean
  skipped?: boolean
  testing: boolean
  ok?: boolean
  at?: number
  ms?: number
  bps?: number
  reason?: string
  until?: number
  successes?: number
  attempts?: number
  missingFile?: boolean
}
type Sources = { mirrors: Mirror[]; revision: string; warning?: string }
type Account = {
  host: string
  enabled: boolean
  connected: boolean
  fallback: boolean
  used?: number
  limit?: number
  canRemember?: boolean
  remembered?: boolean
  warning?: string
}
export interface SearchTarget {
  title: string
  wid: number
  code: string
  format?: string
  candidates?: Hit[]
  previous?: string
}
const formats = ['epub', 'pdf', 'mobi', 'azw3', 'txt', 'fb2', 'djvu', 'cbz']

function testStatus(m: Mirror, t: ReturnType<typeof translator>) {
  if (!m.enabled) return t('已关闭')
  if (m.testing) return t('测速中…')
  if (m.paused && m.until) return t('暂停至') + ' ' + new Date(m.until * 1000).toLocaleTimeString()
  if (m.skipped || ['目录中没有适合测速的小文件', '样本压缩包过大，跳过测速'].includes(m.reason || ''))
    return t('无合适样本，已跳过测速')
  if (m.missingFile) return t('未找到该文件')
  if (m.ok === false) return downloadMessage(m.reason || '测速失败', t)
  if (m.bps && m.ms !== undefined) return size(m.bps) + '/s · ' + (m.ms / 1000).toFixed(1) + ' ' + t('秒')
  return t('未测速')
}

export function SourceSettings({
  data,
  refresh,
  notify,
  close,
  openAccount,
}: PanelProps & { openAccount: () => void }) {
  const { api } = useLibrary()
  const t = translator(data.settings.locale)
  const { directory, format, mirror, parallel, timeout, autoCollect, external } = data.settings
  const [draft, edit] = useState({ directory, format, mirror, parallel, timeout, autoCollect, external })
  const [list, setList] = useState<Sources>()
  const [busy, lock] = useState(false)
  const [error, warn] = useState('')
  const [name, setName] = useState('')
  const [url, setURL] = useState('')
  const testing = list?.mirrors.some((m) => m.testing)
  const enabled = list?.mirrors.filter((m) => m.enabled) ?? []
  const seq = useRef(0)
  function patch(changes: Partial<Settings>) {
    edit((old) => ({ ...old, ...changes }))
  }
  async function update(action = '', id?: string) {
    const version = ++seq.current
    try {
      lock(!!action)
      warn('')
      const args: Record<string, unknown> = { action, id, revision: list?.revision }
      if (action === 'add') Object.assign(args, { name: name.trim(), url: url.trim() })
      if (action === 'import') {
        const path = await open({ filters: [{ name: t('来源清单'), extensions: ['omnisources', 'json'] }] })
        if (
          !path ||
          !(await confirm(t('将替换本机来源清单。导入的来源均为关闭状态，核对后可逐一启用。'), {
            title: t('导入下载来源'),
            okLabel: t('替换'),
            cancelLabel: t('取消'),
          }))
        )
          return
        args.path = path
      }
      if (action === 'export') {
        const path = await save({
          defaultPath: 'sources.omnisources',
          filters: [{ name: t('Omni 来源清单'), extensions: ['omnisources'] }],
        })
        if (!path) return
        args.path = path
      }
      if (
        action === 'delete' &&
        !(await confirm(
          t('移除「{name}」？已下载文件不受影响。').replace(
            '{name}',
            () => list?.mirrors.find((m) => m.id === id)?.name || '',
          ),
          { title: t('移除镜像'), kind: 'warning' },
        ))
      )
        return
      if (
        action === 'reset' &&
        !(await confirm(t('清空全部镜像？默认媒体库没有下载来源。'), {
          title: t('清空镜像'),
          kind: 'warning',
        }))
      )
        return
      if (
        action === 'test' &&
        !(await confirm(t('会向选择的已启用来源发送参考文件的 MD5，传输并校验样本后立即丢弃。'), {
          title: t('测试速度'),
          okLabel: t('开始测速'),
          cancelLabel: t('取消'),
        }))
      )
        return
      const next = await api<Sources>('mirrors', action ? args : {})
      if (version !== seq.current) return
      setList(next)
      if (action === 'add') {
        setName('')
        setURL('')
      }
      if (draft.mirror !== 'auto' && !next.mirrors.some((m) => m.enabled && m.id === draft.mirror))
        patch({ mirror: 'auto' })
      if (action && mirror !== 'auto' && !next.mirrors.some((m) => m.enabled && m.id === mirror)) {
        await api('settings', { mirror: 'auto' })
        await refresh()
      }
    } catch (e) {
      if (version === seq.current) warn(String(e))
    } finally {
      if (version === seq.current) lock(false)
    }
  }
  useEffect(() => {
    void update()
    return () => {
      seq.current++
    }
  }, [])
  useEffect(() => {
    if (!testing || busy || error) return
    const timer = setTimeout(() => void update(), 1000)
    return () => clearTimeout(timer)
  }, [list, busy, error])
  async function apply() {
    lock(true)
    try {
      await api('settings', draft)
      await refresh()
      close()
      notify(t('下载设置已保存'))
    } catch (e) {
      warn(String(e))
    } finally {
      lock(false)
    }
  }
  async function chooseDirectory() {
    try {
      const path = await open({ directory: true, title: t('选择下载文件夹') })
      if (path) patch({ directory: path })
    } catch (e) {
      warn(String(e))
    }
  }
  async function accountSettings() {
    const changed = (Object.keys(draft) as (keyof typeof draft)[]).some((k) => draft[k] !== data.settings[k])
    if (
      (changed || name || url) &&
      !(await confirm(t('本次修改尚未保存，要丢弃这些更改吗？'), {
        title: t('未保存的更改'),
        kind: 'warning',
      }))
    )
      return
    openAccount()
  }
  return (
    <div className="dl">
      <fieldset disabled={busy}>
        <div className="dl-fields">
          <label>{t('下载位置')}</label>
          {remote || ios ? (
            <span>{t('按需保存到设备')}</span>
          ) : (
            <div className="line">
              <span className="dl-clip grow" title={draft.directory}>
                {draft.directory || t('系统下载文件夹')}
              </span>
              <button onClick={chooseDirectory}>
                <Folder />
                {t('选择…')}
              </button>
              <button onClick={() => patch({ directory: '' })} disabled={!draft.directory}>
                {t('默认')}
              </button>
            </div>
          )}
          <label htmlFor="dl-mirror">{t('下载镜像')}</label>
          <select id="dl-mirror" value={draft.mirror} onChange={(e) => patch({ mirror: e.target.value })}>
            <option value="auto">{t('自动 · 优先使用匹配的来源')}</option>
            {enabled.map((m) => (
              <option key={m.id} value={m.id}>
                {m.name}
              </option>
            ))}
          </select>
          <label htmlFor="external-url">{t('自定义外部链接')}</label>
          <input
            id="external-url"
            placeholder={t('仅手动打开 · https://example.org/book/{md5}')}
            value={draft.external}
            onChange={(e) => patch({ external: e.target.value.trim() })}
          />
          <label htmlFor="dl-format">{t('首选格式')}</label>
          <div className="line dl-wrap">
            <select id="dl-format" value={draft.format} onChange={(e) => patch({ format: e.target.value })}>
              {formats.map((f) => (
                <option key={f} value={f}>
                  {f.toUpperCase()}
                </option>
              ))}
            </select>
            <label>
              {t('并发')}
              <select value={draft.parallel} onChange={(e) => patch({ parallel: +e.target.value })}>
                {[1, 2, 3].map((n) => (
                  <option key={n} value={n}>
                    {n} {t('路')}
                  </option>
                ))}
              </select>
            </label>
            <label>
              {t('超时')}{' '}
              <input
                type="number"
                min={15}
                max={1800}
                value={draft.timeout || ''}
                onChange={(e) => patch({ timeout: +e.target.value })}
              />{' '}
              {t('秒')}
            </label>
          </div>
          <span />
          <label>
            <input
              type="checkbox"
              checked={draft.autoCollect}
              onChange={(e) => patch({ autoCollect: e.target.checked })}
            />
            {t('下载完成后自动加入本机藏书')}
          </label>
        </div>
        <div className="line dl-heading">
          <b className="grow">
            {t('管理镜像 ·')} {enabled.length} {t('个已启用')}
          </b>
          <button disabled={testing || !enabled.length} onClick={() => update('test')}>
            <Gauge />
            {t('全部测速')}
          </button>
          <button onClick={() => update('import')}>
            <ArrowDownToLine />
            {t('导入…')}
          </button>
          <button onClick={() => update('export')} disabled={!list}>
            <ArrowUpFromLine />
            {t('导出…')}
          </button>
        </div>
        <p>
          {t('镜像更改即时生效。下载时会向来源发送文件标识。连续失败三次后自动模式暂停使用该来源 30 分钟。')}{' '}
          {t('成功率统计最近 32 次下载和测速，不计缺失的文件。')}
        </p>
        <div className="dl-mirrors">
          {list?.mirrors.map((m) => (
            <div className="dl-row line" key={m.id}>
              <input
                aria-label={t('启用') + ' ' + m.name}
                type="checkbox"
                checked={m.enabled}
                onChange={() => update('toggle', m.id)}
              />
              <div className="grow">
                <b>{m.name}</b>
                <small title={m.url ?? ''} className="dl-clip">
                  {m.coverage ? m.coverage + ' ' + t('个指定文件') : m.url}
                </small>
              </div>
              <small className="dl-test" title={m.reason ? downloadMessage(m.reason, t) : undefined}>
                {testStatus(m, t)}
                {!!m.attempts && m.successes != null && (
                  <>
                    <br />
                    {t('成功率')} {Math.round((m.successes / m.attempts) * 100)}% ({m.successes}/{m.attempts})
                  </>
                )}
                {m.at ? <br /> : null}
                {m.at ? new Date(m.at * 1000).toLocaleString() : ''}
              </small>
              <button disabled={!m.enabled || testing} onClick={() => update('test', m.id)}>
                {t('测速')}
              </button>
              <button
                aria-label={t('移除') + ' ' + m.name}
                title={t('移除镜像')}
                onClick={() => update('delete', m.id)}
              >
                <Trash2 />
              </button>
            </div>
          ))}
          {!list?.mirrors.length && (
            <p className="dl-empty">
              {list
                ? t('没有镜像。导入 .omnisources 或 JSON 清单，或手动添加 HTTPS 来源。')
                : t('正在读取镜像配置…')}
            </p>
          )}
        </div>
        <form
          className="line dl-add"
          onSubmit={(e) => {
            e.preventDefault()
            void update('add')
          }}
        >
          <input
            aria-label={t('镜像名称')}
            value={name}
            maxLength={80}
            onChange={(e) => setName(e.target.value)}
            placeholder={t('名称（可选）')}
          />
          <input
            className="grow"
            aria-label={t('镜像地址')}
            value={url}
            onChange={(e) => setURL(e.target.value)}
            placeholder="https://example.org/books/{md5}"
          />
          <button disabled={!url.trim() || !list}>
            <Plus />
            {t('添加并启用')}
          </button>
        </form>
        <small>{t('请使用包含一个 {md5} 的公开 HTTPS 模板，勿填写账号、令牌或密码。')}</small>
        {(error || list?.warning) && (
          <p className="dl-error" role="alert">
            {t(error || list?.warning || '')}
          </p>
        )}
        <div className="line dl-footer">
          <button disabled={!list?.mirrors.length} onClick={() => update('reset')}>
            {t('清空镜像')}
          </button>
          <button onClick={accountSettings}>{t('Z-Library 设置…')}</button>
          <span className="grow" />
          <button onClick={close}>{t('关闭')}</button>
          <button
            className="primary"
            disabled={!list || draft.timeout < 15 || draft.timeout > 1800 || !Number.isInteger(draft.timeout)}
            onClick={apply}
          >
            {t('保存并应用')}
          </button>
        </div>
      </fieldset>
    </div>
  )
}

type AccountProps = {
  t: ReturnType<typeof translator>
  query?: SearchTarget | null
  format: string
  onDownload?: (hit: Hit) => Promise<void>
  close?: () => void
  onState?: (state: { busy: boolean; dirty: boolean }) => void
}
export function ProviderPanel({ t, query, format, onDownload, close, onState }: AccountProps) {
  const { api } = useLibrary()
  const [account, setAccount] = useState<Account>()
  const [host, setHost] = useState('')
  const [enabled, setEnabled] = useState(false)
  const [fallback, setFallback] = useState(false)
  const [remember, rememberToken] = useState(false)
  const [email, setEmail] = useState('')
  const [password, setPassword] = useState('')
  const [applied, setApplied] = useState(false)
  const [error, warn] = useState('')
  const [busy, lock] = useState(false)
  const [ext, setExt] = useState(formats.includes(format) ? format : 'epub')
  const [items, results] = useState<Hit[] | undefined>(query?.candidates)
  const changed =
    !account || account.host !== host.trim() || account.enabled !== enabled || account.fallback !== fallback
  const dirty = !!account && changed
  useEffect(() => {
    onState?.({ busy, dirty })
  }, [busy, dirty, onState])
  const quota =
    account?.limit != null && account.used != null
      ? t('今日剩余') + ' ' + Math.max(0, account.limit - account.used) + ' / ' + account.limit
      : null
  function clearQuota() {
    setAccount((current) => current && { ...current, used: undefined, limit: undefined })
  }
  async function run(action: string) {
    setApplied(false)
    warn('')
    lock(true)
    try {
      if (action === 'search' && query) {
        results(undefined)
        const hits = await api<{ items: Hit[] }>('provider', {
          action,
          wid: query.wid,
          code: query.code,
          ext,
        })
        results(hits.items)
        return
      }
      const args: Record<string, unknown> = action ? { action } : {}
      if (action === 'configure')
        Object.assign(args, { enabled, host: host.trim(), fallback: enabled && fallback })
      if (action === 'login') {
        Object.assign(args, { host: account?.host, email: email.trim(), password, remember })
        setPassword('')
      }
      const next = await api<Account>('provider', args)
      setAccount(next)
      setHost(next.host)
      setEnabled(next.enabled)
      setFallback(next.fallback)
      setApplied(action === 'configure')
      if (['login', 'restore', 'logout', 'configure'].includes(action)) {
        setPassword('')
        setEmail('')
        results(undefined)
      }
    } catch (e) {
      if (action === 'profile') clearQuota()
      warn(String(e))
    } finally {
      lock(false)
    }
  }
  useEffect(() => {
    void run('')
  }, [])
  const [measured, measure] = useState('')
  async function speed(hit: Hit) {
    if (
      !(await confirm(t('将取件并校验，随后丢弃文件。可能扣除一次账号配额。'), { title: t('测试一次下载') }))
    )
      return
    lock(true)
    warn('')
    measure('')
    try {
      const r = await api<{ bytes: number; seconds: number; account: Account }>('provider', {
        action: 'test',
        ticket: hit.ticket,
      })
      setAccount(r.account)
      measure(
        size(r.bytes) +
          ' · ' +
          r.seconds.toFixed(2) +
          ' s · ' +
          size(r.bytes / Math.max(0.001, r.seconds)) +
          '/s',
      )
    } catch (e) {
      clearQuota()
      warn(String(e))
    } finally {
      lock(false)
      results((old) => old?.filter((h) => h.ticket !== hit.ticket))
    }
  }
  async function download(hit: Hit) {
    if (!onDownload) return
    lock(true)
    warn('')
    try {
      if (
        await confirm(
          t('将从 {host} 获取「{title}」的 {format} 文件，可能消耗一次账号配额。')
            .replace('{host}', () => account?.host || '')
            .replace('{format}', () => hit.ext.toUpperCase())
            .replace('{title}', () => hit.title),
          { title: t('确认下载'), okLabel: t('下载'), cancelLabel: t('取消') },
        )
      )
        await onDownload(hit)
    } catch (e) {
      warn(String(e))
    } finally {
      lock(false)
    }
  }
  return (
    <div className="dl">
      <fieldset disabled={busy}>
        {(!query || !account?.enabled) && (
          <>
            <p>{t('填写你信任的 Z-Library 服务域名，启用并应用配置后即可登录。')}</p>
            <div className="dl-fields">
              <label htmlFor="dl-host">{t('服务域名')}</label>
              <input
                id="dl-host"
                autoCapitalize="none"
                placeholder={t('仅域名，不含协议、端口或路径')}
                value={host}
                spellCheck={false}
                autoComplete="off"
                onChange={(e) => {
                  setHost(e.target.value)
                  setPassword('')
                  setApplied(false)
                }}
              />
              <span />
              <label>
                <input
                  type="checkbox"
                  checked={enabled}
                  onChange={() => {
                    setEnabled(!enabled)
                    setFallback(false)
                    setPassword('')
                    setApplied(false)
                  }}
                />
                {t('启用 Z-Library 兼容服务')}
              </label>
              <span />
              <label>
                <input
                  type="checkbox"
                  disabled={!enabled}
                  checked={fallback}
                  onChange={() => {
                    setFallback(!fallback)
                    setApplied(false)
                  }}
                />
                {t('自动模式镜像失败后尝试备用来源，可能消耗配额')}
              </label>
              <span />
              <div className="line">
                <button
                  className={dirty ? 'primary' : undefined}
                  disabled={!changed || !account || (enabled && !host.trim())}
                  onClick={() => run('configure')}
                >
                  {t('应用来源配置')}
                </button>
                {applied && <small role="status">{t('已保存')}</small>}
              </div>
            </div>
          </>
        )}
        {account?.enabled && !changed && (
          <>
            <div className="line dl-heading">
              <b className="grow">{account.host}</b>
              {account.connected ? (
                <>
                  {quota && <CircleCheck />}
                  <span>{quota ?? t('配额未知')}</span>
                  <button onClick={() => run('profile')}>{t('刷新配额')}</button>
                  <button onClick={() => run('logout')}>{t('退出并清除会话')}</button>
                </>
              ) : (
                <small>{t('未登录')}</small>
              )}
            </div>
            {!account.connected && (
              <form
                className="dl-fields"
                onSubmit={(e) => {
                  e.preventDefault()
                  void run('login')
                }}
              >
                <label htmlFor="dl-email">{t('邮箱')}</label>
                <input
                  id="dl-email"
                  type="email"
                  autoComplete="username"
                  required
                  value={email}
                  onChange={(e) => setEmail(e.target.value)}
                />
                <label htmlFor="dl-password">{t('密码')}</label>
                <input
                  id="dl-password"
                  type="password"
                  autoComplete="off"
                  required
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                />
                {account.canRemember && (
                  <>
                    <span />
                    <label>
                      <input type="checkbox" checked={remember} onChange={() => rememberToken(!remember)} />
                      {t('在本机钥匙串保存登录会话')}
                    </label>
                  </>
                )}
                <span />
                <div className="line dl-wrap">
                  <button className="primary" disabled={!email.trim() || !password}>
                    {t('登录')}
                  </button>
                  {account.canRemember && (
                    <>
                      <button type="button" disabled={!account.remembered} onClick={() => run('restore')}>
                        {t('恢复已保存会话')}
                      </button>
                      {account.remembered && (
                        <button type="button" onClick={() => run('logout')}>
                          {t('清除会话')}
                        </button>
                      )}
                    </>
                  )}
                </div>
                <span />
                <small>
                  {t(
                    remote
                      ? '凭据经当前服务端转交，登录会话由使用该令牌的客户端共享。'
                      : '密码只发送给上述域名。',
                  )}{' '}
                  {query ? t('未登录时可先搜索，登录后需重新搜索。') : ''}
                </small>
              </form>
            )}
            {query && (
              <>
                <div className="line dl-heading">
                  <b className="grow">{query.title}</b>
                  <select
                    aria-label={t('首选格式')}
                    value={ext}
                    onChange={(e) => {
                      setExt(e.target.value)
                      results(undefined)
                    }}
                  >
                    {formats.map((fmt) => (
                      <option key={fmt} value={fmt}>
                        {fmt.toUpperCase()}
                      </option>
                    ))}
                  </select>
                  <button onClick={() => run('search')}>
                    <Search />
                    {t('搜索版本')}
                  </button>
                </div>
                <small>
                  {t(
                    '搜索将向 {host} 发送书名、ISBN、语言和格式。候选有效期 15 分钟，下载前请核对版本。',
                  ).replace('{host}', () => account.host)}
                </small>
                <div className="dl-results">
                  {items?.map((h) => (
                    <div className="line dl-row" key={h.ticket}>
                      <div className="grow">
                        <b>{h.title}</b>
                        <p>{[h.author, h.year, h.publisher].filter(Boolean).join(' · ')}</p>
                        <small>
                          {[
                            h.ext.toUpperCase(),
                            h.language,
                            size(h.size),
                            h.isbn[0],
                            h.rank === 2 ? t('文件一致') : h.rank === 1 ? t('书目匹配') : t('需核对'),
                          ]
                            .filter(Boolean)
                            .join(' · ')}
                        </small>
                      </div>
                      <button disabled={!account.connected} onClick={() => speed(h)}>
                        {t('测速')}
                      </button>
                      <button disabled={!account.connected} onClick={() => download(h)}>
                        {t('下载')}
                      </button>
                    </div>
                  ))}
                  {items?.length === 0 && <p>{t('没有匹配版本。')}</p>}
                </div>
              </>
            )}
          </>
        )}
        {account?.remembered && !account.enabled && (
          <button className="dl-heading" onClick={() => run('logout')}>
            {t('从钥匙串清除已保存的会话')}
          </button>
        )}
        {measured && <p>{measured}</p>}
        {(error || account?.warning) && (
          <p role="alert" className="dl-error">
            {t(error || account?.warning || '')}
          </p>
        )}
        {close && (
          <div className="line dl-footer">
            <small className="grow">
              {busy
                ? t('正在处理…')
                : query
                  ? t('选择已核对的版本后再下载。')
                  : t('切换域名后需要重新登录。')}
            </small>
            <button onClick={close}>{t('完成')}</button>
          </div>
        )}
      </fieldset>
    </div>
  )
}
