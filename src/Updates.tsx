import { invoke } from '@tauri-apps/api/core'
import { useEffect, useRef, useState } from 'react'
import { version } from '../package.json'
import { desktop as shell, ios } from './connection'
// iOS updates come from the App Store or TestFlight.
const desktop = shell && !ios
import { translator } from './i18n'
import { Modal } from './ui'

const AUTO = 'omni.update.enabled'
const LAST = 'omni.update.last'
const hour = 3600000

// Update settings belong to this desktop, even when browsing a remote library.
export function useUpdates(ready: boolean) {
  const [auto, enable] = useState(() => desktop && localStorage.getItem(AUTO) !== 'off')
  const [checking, setChecking] = useState(false)
  const [installing, setInstalling] = useState(false)
  const [latest, setLatest] = useState('')
  const [prompt, show] = useState(false)
  const [feedback, status] = useState('')
  const lock = useRef(false)
  async function check(manual: boolean) {
    if (!desktop || lock.current) return
    const elapsed = Date.now() - Number(localStorage.getItem(LAST))
    if (!manual && (localStorage.getItem(AUTO) === 'off' || (elapsed >= 0 && elapsed < 24 * hour))) return
    lock.current = true
    setChecking(true)
    status('')
    try {
      const next = await invoke<string | null>('check_update')
      setLatest(next || '')
      localStorage.setItem(LAST, String(Date.now()))
      if (!next) status('已是最新版本')
      show(!!next && !manual && localStorage.getItem(AUTO) !== 'off')
    } catch (e) {
      if (manual) status(String(e))
    } finally {
      lock.current = false
      setChecking(false)
    }
  }
  useEffect(() => {
    if (!ready || !auto || prompt) return
    void check(false)
    const retry = window.setInterval(() => void check(false), hour)
    return () => window.clearInterval(retry)
  }, [ready, auto, prompt])
  async function install(flush: () => Promise<unknown>) {
    if (lock.current || !latest) return
    lock.current = true
    setInstalling(true)
    status('')
    try {
      await flush()
      await invoke('install_update', { version: latest })
    } catch (e) {
      status(String(e))
      setLatest('')
      setInstalling(false)
      lock.current = false
    }
  }
  function toggle(on: boolean) {
    localStorage.setItem(AUTO, on ? 'on' : 'off')
    enable(on)
    if (!on) show(false)
  }
  return { auto, toggle, latest, checking, installing, check, feedback, prompt, show, install }
}

type Info = { updates: ReturnType<typeof useUpdates>; locale: string }
export function UpdateSettings({
  updates: u,
  locale,
  dirty,
  close,
}: Info & { dirty: boolean; close: () => void }) {
  const t = translator(locale)
  return (
    <>
      <h3>{t('桌面应用更新')}</h3>
      <section>
        <div>
          <span>Omni Library · v{version}</span>
          <button disabled={u.checking} onClick={() => void u.check(true)}>
            {t(u.checking ? '检查中…' : '检查更新')}
          </button>
        </div>
        <label>
          <span>{t('每天自动检查 GitHub 更新')}</span>
          <input type="checkbox" checked={u.auto} onChange={(e) => u.toggle(e.target.checked)} />
        </label>
        {!!u.latest && (
          <button
            disabled={dirty || u.checking}
            onClick={() => {
              close()
              u.show(true)
            }}
          >
            {t('查看更新')} · v{u.latest}
          </button>
        )}
      </section>
      <p role="status">
        {t(dirty && u.latest ? '请先保存当前更改' : u.feedback || '仅对此设备生效。确认后才会下载更新。')}
      </p>
    </>
  )
}

export function UpdatePrompt({ updates: u, locale, flush }: Info & { flush: () => Promise<unknown> }) {
  const t = translator(locale)
  const close = () => {
    if (!u.installing) u.show(false)
  }
  return (
    <Modal title={t('桌面应用更新')} close={close}>
      {u.latest ? (
        <>
          <h3>
            Omni Library · v{version} → v{u.latest}
          </h3>
          <p role="status">
            {t(
              u.installing
                ? '正在下载并验证更新，请不要退出应用…'
                : '确认后将从 GitHub 下载更新，验证签名后安装并重启。远程媒体库需要重新连接。',
            )}
          </p>
          <div className="line">
            <span className="grow" />
            <button disabled={u.installing} onClick={close}>
              {t('稍后提醒')}
            </button>
            <button className="primary" disabled={u.installing} onClick={() => void u.install(flush)}>
              {t('下载并安装')}
            </button>
          </div>
        </>
      ) : (
        <>
          <p role="alert">{t(u.feedback)}</p>
          <button onClick={close}>{t('关闭')}</button>
        </>
      )}
    </Modal>
  )
}
