import { LocalSettings } from './Private'
import { macPlayer } from './Cinema'
import { UpdateSettings, type useUpdates } from './Updates'
import { desktop, ios, remote } from './connection'
import { translator } from './i18n'
import { useMemo, useState } from 'react'
import {
  ChevronRight,
  LibraryBig,
  Database,
  Download,
  FolderOpen,
  HardDrive,
  House,
  Palette,
  Text,
  User,
  Settings2,
} from 'lucide-react'
import { useLibrary, confirm, open, save, type PanelProps, type Settings } from './api'
import { Modal } from './ui'
import { ProviderPanel } from './DownloadsSources'
import { indexWorks, sortNames } from './query'
import './preferences.css'

const tabs = [
  ['首页', House],
  ['外观', Palette],
  ['卡片与阅读', Text],
  ['下载', Download],
  ['Z-Library', LibraryBig],
  ['配置', Settings2],
] as const
const jsonFilter = [{ name: 'JSON', extensions: ['json'] }]
type KeysOf<T> = { [K in keyof Settings]: Settings[K] extends T ? K : never }[keyof Settings]

export function Preferences({
  data,
  panel,
  close,
  refresh,
  notify,
  updates,
  downloading,
  initialPage = '首页',
}: PanelProps & {
  updates: ReturnType<typeof useUpdates>
  downloading: boolean
  panel: (name: string) => void
  initialPage?: '首页' | 'Z-Library'
}) {
  const { api } = useLibrary()
  const t = translator(data.settings.locale)
  const [page, select] = useState<string>(initialPage)
  const [provider, setProvider] = useState({ busy: false, dirty: false })
  const accountPage = page === 'Z-Library'
  const [draft, edit] = useState(data.settings)
  const [busy, lock] = useState(false)
  const [message, status] = useState('')
  const catalog = useMemo(() => indexWorks(data.works), [data.works])
  const changed = Object.entries(draft).filter(([k, v]) => data.settings[k as keyof Settings] !== v)
  function patch(update: Partial<Settings>) {
    status('')
    edit({ ...draft, ...update })
  }
  function pick(key: KeysOf<string>, label: string, choices: Record<string, string>) {
    const value = draft[key]
    return (
      <label>
        <span>{t(label)}</span>
        <select aria-label={t(label)} value={value} onChange={(e) => patch({ [key]: e.target.value })}>
          {Object.entries(choices).map(([k, v]) => (
            <option key={k} value={k}>
              {key === 'series' && k ? v : t(v)}
            </option>
          ))}
          {value && !Object.hasOwn(choices, value) && (
            <option value={value}>
              {value}
              {t('（当前媒体库未找到）')}
            </option>
          )}
        </select>
      </label>
    )
  }
  function toggle(key: KeysOf<boolean>, label: string) {
    return (
      <label>
        <span>{t(label)}</span>
        <input type="checkbox" checked={draft[key]} onChange={(e) => patch({ [key]: e.target.checked })} />
      </label>
    )
  }
  function range(key: KeysOf<number>, label: string, min: number, max: number, step = 1) {
    return (
      <label>
        <span>{t(label)}</span>
        <input
          type="range"
          aria-label={t(label)}
          min={min}
          max={max}
          step={step}
          value={draft[key]}
          onChange={(e) => patch({ [key]: +e.target.value })}
        />
        <output>{draft[key]}</output>
      </label>
    )
  }
  async function run(action: 'settings' | 'preferences_import' | 'preferences_export' | 'reset_settings') {
    lock(true)
    status('')
    try {
      if (action === 'preferences_export') {
        const path = await save({
          title: t('导出已保存的偏好到新文件'),
          defaultPath: 'omni-preferences.json',
          filters: jsonFilter,
        })
        if (path) {
          await api(action, { path })
          status(t('偏好已导出'))
        }
        return
      }
      if (action === 'preferences_import') {
        const path = await open({ title: t('导入偏好设置'), filters: jsonFilter })
        if (
          !path ||
          !(await confirm(t('将立即应用所选文件的设置。不会导入下载目录或个人记录。'), {
            title: t('导入 JSON'),
          }))
        )
          return
        await api(action, { path })
      } else if (action === 'reset_settings') {
        if (
          !(await confirm(t('立即恢复默认偏好？本机藏书、下载记录和已添加的来源都会保留。'), {
            kind: 'warning',
            title: t('恢复默认值'),
          }))
        )
          return
        await api(action)
      } else if (changed.length) {
        await api(action, Object.fromEntries(changed))
      }
      await refresh()
      close()
      notify(
        t(
          action === 'reset_settings'
            ? '已恢复默认偏好'
            : action === 'preferences_import'
              ? '偏好已导入'
              : '偏好已保存',
        ),
      )
    } catch (error) {
      status(t(String(error)))
    } finally {
      lock(false)
    }
  }
  async function jump(name: string) {
    if (
      changed.length &&
      !(await confirm(t('离开后会放弃尚未保存的偏好。是否继续？'), {
        title: t('离开媒体库设置'),
        kind: 'warning',
      }))
    )
      return
    panel(name)
  }
  async function leave(next?: string) {
    if (busy || next === page || (accountPage && provider.busy)) return
    if (
      accountPage &&
      provider.dirty &&
      !(await confirm(t('放弃尚未应用的 Z-Library 配置？'), { title: 'Z-Library', kind: 'warning' }))
    )
      return
    if (next) select(next)
    else close()
  }
  return (
    <Modal title={t('媒体库设置')} close={() => void leave()}>
      <div className="oprefs">
        <nav>
          {tabs.map(([label, Icon]) => (
            <button
              key={label}
              aria-pressed={page === label}
              disabled={busy || (accountPage && provider.busy)}
              onClick={() => void leave(label)}
            >
              <Icon />
              {t(label)}
            </button>
          ))}
        </nav>
        <fieldset key={page} disabled={busy}>
          {accountPage && <ProviderPanel t={t} format={draft.format} onState={setProvider} />}
          {page === '首页' && (
            <>
              <section>
                {pick('cat', '类别', {
                  '': '全部类别',
                  ...Object.fromEntries(catalog.categories.map((c) => [c, c])),
                })}
                {pick('series', '系列', {
                  '': '全部系列',
                  ...Object.fromEntries(catalog.series.map((w) => [w.series, w.series])),
                })}
                {pick('lang', '语言', { '': '全部语言', ...data.languages })}
                {pick('sort', '排序方式', sortNames)}
                {toggle('descending', '降序排列')}
                {toggle('canon', '仅看规范书目')}
                {toggle('cover', '仅看有封面的书')}
              </section>
              <p>{t('启动或返回首页时应用这些筛选。点击「清除全部」可浏览整个媒体库。')}</p>
            </>
          )}
          {page === '外观' && (
            <>
              <section>
                {pick('locale', '界面语言', { system: '跟随系统', zh: '简体中文', en: 'English' })}
                {pick('theme', '外观', { system: '跟随系统', light: '浅色', dark: '深色' })}
                <div>
                  <span>{t('强调色')}</span>
                  <i
                    className="oprefs-swatch"
                    style={{ background: 'hsl(' + draft.hue + ' ' + draft.sat + '% 58%)' }}
                  />
                  <button onClick={() => patch({ hue: 38, sat: 0 })}>{t('恢复中性灰')}</button>
                </div>
                {range('hue', '色相', 0, 360)}
                {range('sat', '饱和度', 0, 100)}
                {toggle('motion', '减少动画')}
              </section>
              <section>
                {pick('layout', '浏览视图', { grid: '网格', list: '列表', compact: '紧凑' })}
                {range('card', '卡片宽度', 96, 300)}
                {range('gap', '卡片间距', 6, 56)}
                {range('rad', '封面圆角', 0, 32)}
                <label>
                  <span>{t('封面适配')}</span>
                  <select
                    value={draft.fit ? 'cover' : 'contain'}
                    onChange={(e) => patch({ fit: e.target.value === 'cover' })}
                  >
                    <option value="cover">{t('填满卡片')}</option>
                    <option value="contain">{t('完整显示')}</option>
                  </select>
                </label>
              </section>
            </>
          )}
          {page === '卡片与阅读' && (
            <>
              <section>
                {toggle('author', '显示作者')}
                {toggle('year', '显示年份')}
                {toggle('number', '显示卷号')}
                {toggle('counts', '显示文件数量')}
                {toggle('showLang', '显示版本语言')}
              </section>
              <section>
                {toggle('summary', '显示作品简介')}
                {range('font', '简介字号', 10, 32)}
                {range('spacing', '简介行距（%）', 100, 260, 5)}
              </section>
            </>
          )}
          {page === '下载' && (
            <>
              <section>
                <button onClick={() => jump('sources')}>
                  <Download />
                  {t('下载位置、镜像与测速')}
                  <ChevronRight />
                </button>
                <button onClick={() => void leave('Z-Library')}>
                  <User />
                  {t('Z-Library 设置')}
                  <ChevronRight />
                </button>
              </section>
              <section>
                {pick('order', '同格式排序', {
                  large: '大文件优先',
                  small: '小文件优先',
                  new: '最近收录优先',
                })}
                {toggle('hideBad', '隐藏损坏、下架和不可下载的版本')}
              </section>
              <p>
                {t('当前下载位置')} · {remote ? t('按需保存到设备') : draft.directory || t('系统下载文件夹')}
              </p>
              <p>
                {t('并行来源')} {draft.parallel} · {t('超时')} {draft.timeout} {t('秒')} ·{' '}
                {t(draft.autoCollect ? '自动入库' : '手动入库')}
              </p>
            </>
          )}
          {page === '配置' && (
            <>
              {macPlayer && !remote && (
                <LocalSettings
                  t={t}
                  dirty={!!changed.length || provider.dirty}
                  downloading={downloading}
                  onUnlock={() => panel('hub')}
                />
              )}
              {desktop && !ios && (
                <UpdateSettings
                  updates={updates}
                  dirty={!!changed.length}
                  close={close}
                  locale={data.settings.locale}
                />
              )}
              <section>
                <button onClick={() => jump('catalog')}>
                  <FolderOpen />
                  {t('书目数据包')}
                  <ChevronRight />
                </button>
                <button onClick={() => jump('database')}>
                  <Database />
                  {t('数据库管理')}
                  <ChevronRight />
                </button>
                <div>
                  <HardDrive />
                  <span>{t('当前书目版本')}</span>
                  <code>{data.active?.slice(0, 12) || t('空媒体库')}</code>
                </div>
              </section>
              <h3>{t('MD5 元数据服务')}</h3>
              <section>
                <label>
                  <span>{t('查询地址')}</span>
                  <input
                    aria-label={t('MD5 查询地址')}
                    style={{ width: '72%' }}
                    value={draft.md5Lookup || ''}
                    onChange={(e) => patch({ md5Lookup: e.target.value.trim() })}
                    placeholder="https://metadata.example.org/books/{md5}"
                    autoComplete="off"
                    spellCheck={false}
                  />
                </label>
                <p>
                  {t('可选。填写含 {md5} 的 HTTPS 地址，留空关闭。请勿填写密钥。刮削时还需勾选 MD5 并确认。')}
                </p>
              </section>
              <h3>{t('偏好设置')}</h3>
              <section>
                <div>
                  <button disabled={!!changed.length} onClick={() => run('preferences_import')}>
                    {t('导入 JSON…')}
                  </button>
                  <button disabled={!!changed.length} onClick={() => run('preferences_export')}>
                    {t('导出 JSON…')}
                  </button>
                  <span />
                  <button disabled={!!changed.length} onClick={() => run('reset_settings')}>
                    {t('恢复默认值')}
                  </button>
                </div>
              </section>
              <p>
                {t(
                  '偏好配置不包含个人藏书、阅读状态或下载历史。导出时请选择新文件。导入与重置经确认后立即生效。',
                )}
              </p>
            </>
          )}
        </fieldset>
        <footer>
          <small role="status">
            {accountPage
              ? t(
                  provider.busy
                    ? '正在处理…'
                    : provider.dirty
                      ? '请先应用来源配置。'
                      : '切换域名后需要重新登录。',
                )
              : message ||
                t(
                  busy
                    ? '正在处理…'
                    : changed.length
                      ? '有未保存的偏好，请先保存或取消。'
                      : '偏好仅保存在本机',
                )}
          </small>
          {accountPage && !changed.length ? (
            <button onClick={() => void leave()} disabled={provider.busy}>
              {t('完成')}
            </button>
          ) : (
            <>
              <button onClick={() => void leave()} disabled={busy || (accountPage && provider.busy)}>
                {t('取消')}
              </button>
              <button
                className="primary"
                onClick={() => run('settings')}
                disabled={busy || (accountPage && (provider.busy || provider.dirty))}
              >
                {t('保存并应用')}
              </button>
            </>
          )}
        </footer>
      </div>
    </Modal>
  )
}
