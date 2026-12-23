import { CloudFile } from './Pairing'
import { ios, remote } from './connection'
import { translator, english } from './i18n'
import { useEffect, useState } from 'react'
import {
  ArrowDownCircle,
  BookOpen,
  ChevronLeft,
  ChevronRight,
  Copy,
  Ellipsis,
  Folder,
  Languages,
  Link,
  Plus,
  SquarePen,
  Star,
  X,
} from 'lucide-react'
import {
  useLibrary,
  confirm,
  fields,
  size,
  type DownloadRequest,
  type Local,
  type PanelProps,
  type Work,
  type Edition,
  type Detail,
} from './api'
import { Cover, Modal } from './ui'
import type { EditorTask } from './Editor'
import { readingNames } from './query'

export function codeOf(w: Work, locale: string) {
  return (!english(locale) && w.codes.includes('chi') ? 'chi' : w.local[0]?.code) || w.lang
}
type Props = PanelProps & {
  work: Work
  next?: Work
  prev?: Work
  select: (id: number | null) => void
  edit: (task: EditorTask) => void
  download: (req: DownloadRequest) => void
  copy: () => void
  mark: (kind: string, item: string, value: string) => void
  busy: boolean
}
export function changeEdition(api: import('./api').Command, e: Local, manage: string) {
  return api('manage', { manage, sourceID: e.id, editionFile: e.file, sha: e.sha256, trashID: e.trashID })
}
const blocked = (f: Edition) =>
  !f.大小 ||
  f.损坏 === 'Y' ||
  ['del', 'no'].includes(f.下架 || '') ||
  ['exe', 'bat', 'cmd', 'msi', 'app'].includes(f.格式.toLowerCase())
export function Inspector({
  work: w,
  data,
  prev,
  next,
  select,
  close,
  edit,
  mark,
  download,
  copy,
  notify,
  refresh,
  busy,
}: Props) {
  const { api, fileAction } = useLibrary()
  const p = data.settings,
    t = translator(p.locale)
  const [code, language] = useState(codeOf(w, p.locale)),
    [detail, show] = useState<Detail>(),
    [err, error] = useState(''),
    [menu, setMenu] = useState(''),
    [saving, setSaving] = useState(false),
    [zoom, preview] = useState(false),
    [fold, toggle] = useState<string[]>([])
  const c = w.codes.includes(code) ? code : codeOf(w, p.locale)
  useEffect(() => {
    let current = true
    show(undefined)
    error('')
    api<Detail>('detail', { id: w.id }).then(
      (r) => {
        if (current) show(r)
      },
      (e) => {
        if (current) error(String(e))
      },
    )
    return () => {
      current = false
    }
  }, [w])
  const local = w.local.filter((e) => e.code === c)
  const m = fields(w, detail || { files: [] }, c),
    v = w.variants[c]
  const label = data.languages[c] || c
  const cover = m.cover
    ? 'Books/.library/art/' + m.cover
    : (c === w.lang && w.publisherPreferred ? w.cover : undefined) || local[0]?.cover || v?.cover || w.cover
  const favorite = !!data.shelf.books[w.id]
  const files = (detail?.files || []).filter(
    (f) =>
      (Object.keys(w.variants).find((k) => w.variants[k].hashes?.includes(f.md5)) || w.lang) === c &&
      (!p.hideBad || !blocked(f)),
  )
  const priorities = Array.from(
    new Set([p.format, 'epub', 'azw3', 'mobi', 'pdf', 'txt', 'cbz', ...files.map((x) => x.格式)]),
  )
  files.sort(
    (a, b) =>
      priorities.indexOf(a.格式) - priorities.indexOf(b.格式) ||
      (p.order === 'new'
        ? (b.收录时间 || '').localeCompare(a.收录时间 || '')
        : p.order === 'small'
          ? a.大小 - b.大小
          : b.大小 - a.大小),
  )
  const best = files.find((f) => !blocked(f))
  async function manage(e: Local, action: string) {
    setMenu('')
    if (action === 'move') return edit({ kind: 'move', edition: e })
    if (
      action === 'trash' &&
      !(await confirm('仅将媒体库内的这个副本移到回收站，原始文件不受影响。', {
        title: t('移入媒体库回收站'),
        kind: 'warning',
      }))
    )
      return
    setSaving(true)
    try {
      await changeEdition(api, e, action)
      await refresh()
    } catch (e) {
      notify(String(e))
    } finally {
      setSaving(false)
    }
  }
  function handleFile(action: 'open' | 'reveal' | 'external', file: string) {
    fileAction(action, file, p.external).catch((e) => notify(String(e)))
  }
  const rows = [
    ['作品年份', m.year],
    ['出版社', m.pub],
    ['版本日期', m.date],
    ['ISBN', m.isbn],
    ['MD5', m.md5],
    ['页数', m.pages],
    ['装帧', c === w.lang && detail?.meta?.装帧],
    ['封面画师', c === w.lang && detail?.meta?.封面画师],
  ]
  return (
    <article className="inspector">
      <div className="pager line">
        <button disabled={!prev} onClick={() => select(prev!.id)}>
          <ChevronLeft />
          {t('上一本')}
        </button>
        <button disabled={!next} onClick={() => select(next!.id)}>
          <ChevronRight />
          {t('下一本')}
        </button>
        <div className="grow" />
        <button className="close" aria-label={t('关闭详情')} title={t('关闭详情')} onClick={close}>
          <X />
        </button>
      </div>
      <div className="info" onClick={() => setMenu('')}>
        {w.codes.length > 1 && (
          <div className="segments">
            {w.codes.map((k) => (
              <button
                aria-pressed={k === c}
                key={k}
                onClick={() => {
                  language(k)
                  toggle([])
                }}
              >
                {t(data.languages[k] || k)}
              </button>
            ))}
          </div>
        )}
        <div className="identity">
          <button className="detail-cover" aria-label={t('查看大图')} onClick={() => preview(true)}>
            <Cover src={cover} width={142} title={m.title} />
          </button>
          <div>
            <h2>{m.title}</h2>
            {m.title !== w.title && <b>{w.title}</b>}
            <span className="muted">{m.author}</span>
            <button
              className="text-button"
              onClick={() => window.dispatchEvent(new CustomEvent('omni:series', { detail: w.series }))}
            >
              {w.series}
            </button>
            <small>{[w.sub, w.no && '#' + w.no, t(w.cat), t(label)].filter(Boolean).join(' · ')}</small>
          </div>
        </div>
        <div className="line">
          <button onClick={() => mark('books', String(w.id), favorite ? '' : '1')}>
            <Star fill={favorite ? 'currentColor' : 'none'} />
            {favorite ? t('已收藏') : t('收藏')}
          </button>
          <select
            aria-label={t('阅读状态')}
            value={data.shelf.reading[w.id] || ''}
            onChange={(e) => mark('reading', String(w.id), e.target.value)}
          >
            <option value="">{t('未标记')}</option>
            {Object.entries(readingNames).map(([k, s]) => (
              <option key={k} value={k}>
                {t(s)}
              </option>
            ))}
          </select>
          <div className="grow" />
          <button title={t('复制作品链接')} onClick={copy}>
            <Link />
          </button>
        </div>
        <div className="line wrap">
          <button onClick={() => edit({ kind: 'edit', work: w, code: c })}>
            <SquarePen />
            {t('编辑信息与刮削')}
          </button>
          <button onClick={() => edit({ kind: 'manual', work: w, code: c })}>
            <Plus />
            {t('本机版本')}
          </button>
        </div>
        {c !== 'both' && (
          <div>
            <button onClick={() => download({ work: w, code: c, search: true })}>
              <Languages />
              {t('在 Z-Library 查找版本')}
            </button>
          </div>
        )}
        {!!local.length && (
          <section className="local">
            <b>
              {t('本机藏书')} · {local.length}
            </b>
            {local.map((e, i) => (
              <div className="local-entry" key={e.sha256}>
                <div className="grow">
                  <b>
                    {t(e.language)}
                    {local.length > 1 && i === 0 ? ' · ' + t('主版本') : ''}
                  </b>
                  <small>
                    v{String(e.version).padStart(2, '0')} · {e.file.split('.').pop()?.toUpperCase()} ·{' '}
                    {size(e.size)} · {(e.sourceMD5 || e.sha256).slice(0, 8)}
                  </small>
                </div>
                {e.cloudOnly ? (
                  <CloudFile sha={e.sha256} refresh={refresh} />
                ) : (
                  <button title={e.file} onClick={() => handleFile('open', e.file)}>
                    <BookOpen />
                    {t(remote ? '下载到设备' : '打开阅读')}
                  </button>
                )}
                {!remote && !ios && !e.cloudOnly && (
                  <button title={t('在文件夹中显示')} onClick={() => handleFile('reveal', e.file)}>
                    <Folder />
                  </button>
                )}
                <button
                  disabled={saving || busy}
                  aria-label={t('管理版本')}
                  onClick={(ev) => {
                    ev.stopPropagation()
                    setMenu(menu === e.sha256 ? '' : e.sha256)
                  }}
                >
                  <Ellipsis />
                </button>
                {menu === e.sha256 && (
                  <div className="edition-menu">
                    {i > 0 && <button onClick={() => manage(e, 'primary')}>{t('设为主版本')}</button>}
                    <button onClick={() => manage(e, 'move')}>{t('修改归属或语言…')}</button>
                    <button className="danger" onClick={() => manage(e, 'trash')}>
                      {t('移入回收站')}
                    </button>
                  </div>
                )}
              </div>
            ))}
          </section>
        )}
        {err && <p role="alert">{err}</p>}
        {!local.length && best && (
          <button className="primary quick" onClick={() => download({ work: w, code: c, file: best })}>
            <ArrowDownCircle />
            {t('下载推荐版本')} · {best.格式.toUpperCase()}
          </button>
        )}
        {!local.length && !files.length && detail && <small>{t('此语言暂无文件')}</small>}
        <div className="meta">
          {rows.map(
            ([k, val]) =>
              !!val && (
                <div key={String(k)}>
                  <span className="muted">{t(String(k))}</span>
                  <span>{val}</span>
                </div>
              ),
          )}
        </div>
        {p.summary && m.summary && (
          <div className="summary" style={{ fontSize: p.font, lineHeight: p.spacing / 100 }}>
            {m.summary}
          </div>
        )}
        {files.length > 0 && (
          <section className="remote">
            <hr />
            <h3>
              {t('远程版本')} · {files.length}
            </h3>
            {[...new Set(files.map((f) => f.格式))].map((fmt) => {
              const rows = files.filter((f) => f.格式 === fmt),
                opened = (fmt === best?.格式) !== fold.includes(fmt)
              return (
                <div key={fmt}>
                  <button
                    className="disclosure"
                    aria-expanded={opened}
                    onClick={() =>
                      toggle(fold.includes(fmt) ? fold.filter((s) => s !== fmt) : [...fold, fmt])
                    }
                  >
                    <ChevronRight style={{ transform: opened ? 'rotate(90deg)' : '' }} />
                    {fmt.toUpperCase()} · {rows.length} {t('个版本')}
                  </button>
                  {opened &&
                    rows.map((f) => (
                      <div key={f.md5} className="line remote-row">
                        <span>{size(f.大小)}</span>
                        <button
                          className="text-button"
                          title={t('复制 MD5')}
                          onClick={() =>
                            navigator.clipboard.writeText(f.md5).then(
                              () => notify('已复制 MD5'),
                              () => notify('无法复制'),
                            )
                          }
                        >
                          {f.md5.slice(0, 8)}
                          <Copy />
                        </button>
                        <div className="grow" />
                        {p.external && !blocked(f) && (
                          <button
                            onClick={async () => {
                              if (
                                await confirm(p.external.replace('{md5}', f.md5), {
                                  title: t('打开外部链接'),
                                })
                              )
                                handleFile('external', f.md5)
                            }}
                          >
                            {t('浏览器')}
                          </button>
                        )}
                        <button disabled={blocked(f)} onClick={() => download({ work: w, code: c, file: f })}>
                          {blocked(f) ? t('不可用') : t('下载')}
                        </button>
                      </div>
                    ))}
                  <hr />
                </div>
              )
            })}
          </section>
        )}
      </div>
      {zoom && (
        <Modal title={m.title} close={() => preview(false)}>
          <div className="zoom">
            <Cover src={cover} width={640} title={m.title} />
          </div>
        </Modal>
      )}
    </article>
  )
}
