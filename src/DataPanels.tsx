import { remote } from './connection'
import { translator } from './i18n'
import { useState } from 'react'
import { Database, FolderInput, ArchiveRestore, FileUp, Undo2 } from 'lucide-react'
import { invoke } from '@tauri-apps/api/core'
import { api, open, save, confirm, size, type PanelProps, type Result, type Local } from './api'
import { Modal } from './ui'
import { changeEdition } from './Detail'

type Migration = Result & {
  works: number
  editions: number
  extra: number
  trash: number
  overrides: number
  shelf: number
  bytes: number
  covers: number
}
const catalogFilter = [{ name: '书目包', extensions: ['omnicatalog', 'stcatalog'] }]
export function DataPanel({
  data,
  kind,
  close,
  refresh,
  notify,
  active,
  path,
  panel,
}: PanelProps & { kind: string; active: number; path?: string; panel: (s: string) => void }) {
  const t = translator(data.settings.locale)
  const [busy, wait] = useState(false),
    [error, fail] = useState(''),
    [result, setResult] = useState<Result>(),
    [legacy, setLegacy] = useState<{ src: string; preview: Migration }>()
  const [file, choose] = useState(path || '')
  async function run(fn: () => Promise<void>) {
    if (busy) return
    wait(true)
    fail('')
    setResult(undefined)
    try {
      await fn()
    } catch (e) {
      fail(String(e))
    } finally {
      wait(false)
    }
  }
  const jobs = !!active
  function catalog(action: string) {
    run(async () => {
      if (action === 'export') {
        const path = await save({
          title: t('导出公共书目'),
          defaultPath: 'Omni Library.omnicatalog',
          filters: [{ name: 'Omni Library', extensions: ['omnicatalog'] }],
        })
        if (path) {
          await api('catalog', { action, path })
          notify('公共书目已导出')
          close()
        }
        return
      }
      if (jobs) throw Error('请等待下载和入库完成')
      const path = action === 'install' ? file || (await open({ filters: catalogFilter })) : null
      if (action === 'install' && !path) return
      if (
        !(await confirm(
          action === 'install'
            ? '仅使用可信数据包。导入将切换公共书目，保留已有藏书和上一份公共书目。'
            : '恢复上一版公共书目？已有版本与个人记录将保留。',
          { title: t('切换书目'), kind: 'warning' },
        ))
      )
        return
      await api('catalog', { action, path })
      await refresh()
      notify('公共书目已更新')
      close()
    })
  }
  function migrate() {
    run(async () => {
      if (jobs) throw Error('请先等待下载和入库完成')
      if (!legacy) {
        const src = await open({ directory: true, title: '选择原版的应用数据目录（含 Catalog、Books）' })
        if (src) setLegacy({ src, preview: await api<Migration>('inspect_legacy', { path: src }) })
        return
      }
      if (
        !(await confirm('复制预览中的个人数据到 Omni Library？请确保原应用已退出。不会更改原件。', {
          title: '迁入私人副本',
        }))
      )
        return
      const res = await api<Migration>('import_legacy', { path: legacy.src })
      await refresh()
      notify(res.message)
      close()
    })
  }
  function restore(e: Local) {
    run(async () => {
      await changeEdition(e, 'restore')
      await refresh()
      notify('已恢复图书版本')
    })
  }
  const info = legacy?.preview
  return (
    <Modal
      title={kind === 'trash' ? t('书库回收站') : kind === 'catalog' ? t('书目数据包') : t('数据库管理')}
      close={() => {
        if (!busy) close()
      }}
    >
      <fieldset disabled={busy} className="data-panel">
        {kind === 'trash' ? (
          <>
            {!data.trash.length && (
              <div className="nothing">
                <ArchiveRestore />
                {t('回收站为空')}
              </div>
            )}
            {data.trash.map((e) => (
              <div key={e.trashID} className="line group">
                <div className="grow">
                  <b>{e.title}</b>
                  <p>
                    {e.language} · v{e.version} · {size(e.size)}　
                    {e.deletedAt && new Date(e.deletedAt * 1000).toLocaleDateString()}
                  </p>
                </div>
                <button onClick={() => restore(e)}>{t('恢复')}</button>
              </div>
            ))}
          </>
        ) : kind === 'catalog' ? (
          <>
            <section className="group">
              <h3>{t('公共书目')}</h3>
              <p>
                当前书库共 {data.works.length} 部（含自行新增） · 版本 {data.active.slice(0, 12)}
              </p>
              <p>
                {t(
                  '支持 .omnicatalog 和原版 .stcatalog。导出仅包含公共书目和封面，个人记录、下载源和本机书籍不会导出。',
                )}
              </p>
              {file && (
                <p>
                  {file}
                  <button onClick={() => choose('')}>{t('取消选择')}</button>
                </p>
              )}
              <div className="line wrap">
                <button className="primary" disabled={jobs} onClick={() => catalog('install')}>
                  <FolderInput />
                  {file ? t('导入已选书目包') : t('选择书目包…')}
                </button>
                <button disabled={jobs || !data.previous} onClick={() => catalog('rollback')}>
                  <Undo2 />
                  {t('恢复上一版')}
                </button>
                <button onClick={() => catalog('export')}>
                  <FileUp />
                  {t('导出公共书目…')}
                </button>
              </div>
            </section>
            <section className="group">
              <h3>{t('来源单独管理')}</h3>
              <p>
                {t('不会自动载入或探测下载源。可手动导入原版 mirrors.json 或 .omnisources，经确认后再启用。')}
              </p>
              <button onClick={() => panel('sources')}>{t('管理下载源…')}</button>
            </section>
          </>
        ) : (
          <section className="group">
            <h3>{t('本机数据')}</h3>
            <p>
              {t('检查记录、文件和摘要。备份只覆盖数据库和记录，请另行保存书籍及封面。重建索引会先备份。')}
            </p>
            <div className="line wrap">
              {Object.entries({
                check: t('检查数据库'),
                backup: t('备份数据库'),
                reindex: t('重建索引'),
              }).map(([op, name]) => (
                <button
                  key={op}
                  disabled={jobs}
                  onClick={() =>
                    run(async () => {
                      if (
                        op === 'reindex' &&
                        !(await confirm('重建当前书库索引并重新读取文件？', { title: name }))
                      )
                        return
                      const res = await api('maintenance', { maintenance: op })
                      setResult(res)
                      if (op === 'reindex') await refresh()
                    })
                  }
                >
                  {t(name)}
                </button>
              ))}
              {!remote && (
                <button onClick={() => run(() => invoke('local_file', { action: 'data', file: '' }))}>
                  {t('打开数据目录')}
                </button>
              )}
            </div>
            {result && (
              <>
                <p>
                  {result.message} {result.pathName}
                </p>
                {result.counts && (
                  <p>
                    在库 {result.counts[0]} · 回收站 {result.counts[1]} · 正文指纹 {result.counts[2]} · 异常{' '}
                    {result.issues?.length || 0}
                  </p>
                )}
                {result.issues?.map((x) => (
                  <p key={x}>{x}</p>
                ))}
              </>
            )}
          </section>
        )}
        {!remote && kind !== 'trash' && (
          <section className="group">
            <h3>{t('迁入 Star Trek Library 私人副本')}</h3>
            <p>
              {t(
                '请先导入与原应用相同的 .stcatalog，并退出原应用。选择原版数据目录（通常是 ~/Library/Application Support/Star Trek Library），先预览，再复制。仅支持没有个人记录的目标库。',
              )}
            </p>
            {info && (
              <p>
                {info.works} 部 · {info.editions} 个文件 · 新增作品 {info.extra} · 回收站 {info.trash} · 封面{' '}
                {info.covers} · 编辑 {info.overrides} · 书架记录 {info.shelf} · {size(info.bytes)}
              </p>
            )}
            <p>{t('不读取原版登录凭据，不迁入账号、下载任务或原文件路径。')}</p>
            <div className="line">
              <button disabled={jobs} onClick={migrate}>
                <Database />
                {info ? t('确认迁入…') : t('选择原版数据目录…')}
              </button>
              {info && <button onClick={() => setLegacy(undefined)}>{t('取消预览')}</button>}
            </div>
          </section>
        )}
        {busy && <p aria-live="polite">{t('正在处理，请保持应用打开…')}</p>}
        {error && <p role="alert">{error}</p>}
        <div className="line">
          <small className="grow">{jobs ? t('下载进行中，暂不能切换书库。') : t('原始文件保持不变。')}</small>
          <button onClick={close}>{t('完成')}</button>
        </div>
      </fieldset>
    </Modal>
  )
}
