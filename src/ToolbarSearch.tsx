import { flushSync } from 'react-dom'
import { Search, X } from 'lucide-react'
import { useRef, useState, type RefObject } from 'react'
import { ios, iphone } from './connection'
import { translator } from './i18n'

export function ToolbarSearch({
  className,
  label,
  placeholder = label,
  value,
  change,
  inputRef,
}: {
  className: 'ob-search' | 'mh-search'
  label: string
  placeholder?: string
  value: string
  change: (text: string) => void
  inputRef?: RefObject<HTMLInputElement | null>
}) {
  const own = useRef<HTMLInputElement>(null)
  const field = inputRef ?? own
  const t = translator(document.documentElement.lang === 'en' ? 'en' : 'zh')
  // Keep unfinished Pinyin out of the result list and navigation history.
  const [draft, compose] = useState<string>()
  const text = draft ?? value
  const [open, expand] = useState(false)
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
        onClick={() => {
          // WebKit only opens the software keyboard during the original tap.
          flushSync(() => expand(true))
          field.current?.focus()
          field.current?.select()
        }}
      >
        <Search aria-hidden="true" />
      </button>
    )
  const input = (
    <div
      className={className}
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
      <button type="button" className="find-done" onClick={dismiss}>
        {t('完成')}
      </button>
    </div>
  )
}
