// Touch conventions for the iOS app: no hover, long press opens the same
// context menu a right click does, and a swipe from the left edge goes back.
export function adoptTouch() {
  const root = document.documentElement
  root.classList.add('ios')
  document
    .querySelector('meta[name=viewport]')
    ?.setAttribute('content', 'width=device-width,initial-scale=1,maximum-scale=1,user-scalable=no,viewport-fit=cover')

  // A tapped control would keep its hover look. Drop hover selectors,
  // including from stylesheets that load later.
  const strip = () => {
    for (const sheet of Array.from(document.styleSheets)) {
      let rules: CSSRuleList
      try {
        rules = sheet.cssRules
      } catch {
        continue
      }
      for (let i = rules.length - 1; i >= 0; i--) {
        const rule = rules[i]
        if (!(rule instanceof CSSStyleRule) || !rule.selectorText.includes(':hover')) continue
        const keep = rule.selectorText.split(',').filter((s) => !s.includes(':hover'))
        if (keep.length) rule.selectorText = keep.join(',')
        else sheet.deleteRule(i)
      }
    }
  }
  strip()
  new MutationObserver(strip).observe(document.head, { childList: true })

  let start: { x: number; y: number; target: Element; timer: number } | undefined
  let swallow = false
  let origin: { x: number; y: number } | undefined
  const cancel = () => {
    if (start) clearTimeout(start.timer)
    start = undefined
  }
  addEventListener(
    'touchstart',
    (e) => {
      cancel()
      origin = undefined
      if (e.touches.length !== 1) return
      const { clientX: x, clientY: y } = e.touches[0]
      origin = { x, y }
      const target = e.target as Element
      if (target.closest('input, textarea, select, [contenteditable], video, audio')) return
      start = {
        x,
        y,
        target,
        timer: window.setTimeout(() => {
          start = undefined
          const opened = !target.dispatchEvent(
            new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: x, clientY: y }),
          )
          // Only a handled long press eats the click that follows the lift.
          swallow = opened
        }, 500),
      }
    },
    { passive: true },
  )
  addEventListener(
    'touchmove',
    (e) => {
      if (!start) return
      const t = e.touches[0]
      if (Math.hypot(t.clientX - start.x, t.clientY - start.y) > 10) cancel()
    },
    { passive: true },
  )
  addEventListener('touchcancel', cancel, { passive: true })
  addEventListener(
    'touchend',
    (e) => {
      // The click a lift produces arrives right away; never hold one longer.
      if (swallow) setTimeout(() => (swallow = false), 400)
      cancel()
      const begin = origin
      origin = undefined
      const t = e.changedTouches[0]
      if (!begin || begin.x > 24 || document.querySelector('dialog[open]')) return
      const dx = t.clientX - begin.x
      if (dx < 80 || Math.abs(t.clientY - begin.y) > dx / 2) return
      const back = Array.from(document.querySelectorAll<HTMLButtonElement>('[data-ios-back]')).find(
        (b) => !b.disabled && b.offsetParent,
      )
      back?.click()
    },
    { passive: true },
  )
  addEventListener(
    'click',
    (e) => {
      if (!swallow) return
      swallow = false
      e.preventDefault()
      e.stopPropagation()
    },
    true,
  )
}
