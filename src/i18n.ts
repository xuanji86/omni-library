import { remote } from './connection'
import base from './en.json'
const dictionaries = import.meta.glob<Record<string, string>>('./*-en.json', {
  eager: true,
  import: 'default',
})
const en: Record<string, string> = Object.assign({}, base, ...Object.values(dictionaries))
export function english(locale: string) {
  return locale === 'en' || (locale === 'system' && !navigator.language.startsWith('zh'))
}
export function translator(locale: string) {
  const enabled = english(locale)
  return (key: string) => {
    const label = enabled ? (en[key] ?? key) : key
    return remote
      ? label
          .replaceAll('本机', '服务端')
          .replace(/On (This Device|My Mac)/g, 'On Server')
          .replace(/\bLocal\b/g, 'Server')
      : label
  }
}
