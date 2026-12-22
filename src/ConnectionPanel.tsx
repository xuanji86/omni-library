import { useState } from 'react'
import { connect, desktop, disconnect, remote } from './connection'
import { translator } from './i18n'

export function ConnectionPanel({
  ready,
  blocked,
  locale = 'zh',
}: {
  ready?: () => void
  blocked?: boolean
  locale?: string
}) {
  const t = translator(locale)
  const [busy, setBusy] = useState(false)
  const [error, report] = useState('')
  async function run(action: () => Promise<void>) {
    setBusy(true)
    report('')
    try {
      await action()
    } catch (e) {
      report(String(e))
      setBusy(false)
    }
  }
  return (
    <form
      className="group connection"
      onSubmit={(e) => {
        e.preventDefault()
        if (blocked || busy || remote) return
        const values = new FormData(e.currentTarget)
        e.currentTarget.querySelector<HTMLInputElement>('input[name=token]')!.value = ''
        void run(async () => {
          await connect(String(values.get('address') || ''), String(values.get('token')).trim())
          ready?.()
        })
      }}
    >
      <h3>{t(remote ? '服务端媒体库' : desktop ? '本机媒体库 · 离线模式' : '连接媒体库')}</h3>
      {remote ? (
        <>
          <p>{remote}</p>
          <p>{t('更改将保存到共享媒体库。断开不会删除数据。')}</p>
          <button disabled={busy || blocked} type="button" onClick={() => run(disconnect)}>
            {t(desktop ? '断开并返回首页' : '退出登录')}
          </button>
        </>
      ) : (
        <>
          {desktop && (
            <>
              <p>{t('连接后使用独立的服务端媒体库，不自动同步本机数据。重启后可重新选择媒体库。')}</p>
              <label>
                {t('服务端地址')}
                <input
                  required
                  name="address"
                  type="url"
                  placeholder="https://library.example.org"
                  autoComplete="off"
                />
              </label>
            </>
          )}
          <label>
            {t('访问令牌')}
            <input required type="password" name="token" minLength={32} maxLength={256} autoComplete="off" />
          </label>
          <p>{t('仅在本次会话中保留令牌。')}</p>
          <button type="submit" disabled={busy || blocked}>
            {t(busy ? '正在连接…' : '连接服务端')}
          </button>
        </>
      )}
      {blocked && <p>{t('请等待下载任务完成后再切换。')}</p>}
      {error && <p role="alert">{error}</p>}
    </form>
  )
}
