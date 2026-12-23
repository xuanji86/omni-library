import { flushSync } from 'react-dom'
import { Search, X } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { ios, iphone } from './connection'
import { translator } from './i18n'

export function ToolbarSearch({
  label,
  placeholder = label,
  value,
  change,
}: {
  label: string
  placeholder?: string
  value: string
  change: (text: string) => void
}) {
  const field = useRef<HTMLInputElement>(null)
  const t = translator(document.documentElement.lang === 'en' ? 'en' : 'zh')
  // Keep unfinished Pinyin out of the result list and navigation history.
  const [draft, compose] = useState<string>()
  const text = draft ?? value
  const [open, expand] = useState(false)
  function focus() {
    // WebKit needs focus during the original tap to show the software keyboard.
    if (!field.current) flushSync(() => expand(true))
    field.current?.focus()
    field.current?.select()
  }
  useEffect(() => {
    function find(e: KeyboardEvent) {
      if (!(e.metaKey || e.ctrlKey) || e.key.toLowerCase() !== 'f' || document.querySelector('dialog[open]'))
        return
      e.preventDefault()
      focus()
    }
    window.addEventListener('keydown', find)
    return () => window.removeEventListener('keydown', find)
  }, [])
  function dismiss() {
    field.current?.blur()
    expand(false)
  }
  if (iphone && !open)
    return (
      <button
        type="button"
        className="phone-find"
        aria-label={t('搜索')}
        aria-expanded={false}
        data-filtered={!!value}
        onClick={focus}
      >
        <Search aria-hidden="true" />
      </button>
    )
  const input = (
    <div
      className="ob-search"
      role="search"
      onClick={(e) => {
        if (e.target === e.currentTarget) field.current?.focus()
      }}
    >
      <Search aria-hidden="true" />
      <input
        ref={field}
        type="search"
        aria-label={label}
        placeholder={placeholder}
        value={text}
        autoComplete="off"
        autoCorrect="off"
        autoCapitalize="none"
        spellCheck={false}
        enterKeyHint="search"
        onCompositionStart={(e) => compose(e.currentTarget.value)}
        onCompositionEnd={(e) => {
          compose(undefined)
          if (e.currentTarget.value !== value) change(e.currentTarget.value)
        }}
        onChange={(e) => {
          if ((e.nativeEvent as InputEvent).isComposing) compose(e.target.value)
          else {
            compose(undefined)
            if (value !== e.target.value) change(e.target.value)
          }
        }}
        onKeyDown={(e) => {
          if (!ios || e.nativeEvent.isComposing || e.keyCode === 229) return
          if (e.key === 'Enter' || e.key === 'Escape') {
            e.stopPropagation()
            e.preventDefault()
            dismiss()
          }
        }}
      />
      {ios && text && (
        <button
          type="button"
          className="touch-clear"
          aria-label={t('清空搜索')}
          onPointerDown={(e) => e.preventDefault()}
          onClick={() => {
            compose(undefined)
            change('')
            field.current?.focus()
          }}
        >
          <X />
        </button>
      )}
    </div>
  )
  if (!iphone) return input
  return (
    <div className="phone-find-open">
      {input}
      <button type="button" className="find-done" data-ios-back onClick={dismiss}>
        {t('完成')}
      </button>
    </div>
  )
}
