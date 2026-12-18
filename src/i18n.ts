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
const serverLabels: Record<string, string> = {
  本机藏书: '服务端藏书',
  本机版本: '服务端版本',
  '添加本机版本…': '添加服务端版本…',
  偏好仅保存在本机: '偏好保存在服务端',
  新建本机书目: '新建服务端书目',
  本机数据: '服务端数据',
  加入本机藏书: '加入服务端藏书',
  下载完成后自动加入本机藏书: '下载完成后自动加入服务端藏书',
  '立即恢复默认偏好？本机藏书、下载记录和已添加的来源都会保留。':
    '恢复服务端默认偏好？藏书、下载记录和来源都会保留。',
  '将替换本机来源清单。导入的来源均为关闭状态，核对后可逐一启用。':
    '将替换服务端来源清单。新来源默认关闭，核对后可逐一启用。',
  '支持 .omnicatalog 和原版 .stcatalog。导出仅包含公共书目和封面，个人记录、下载源和本机书籍不会导出。':
    '支持 .omnicatalog 和 .stcatalog。仅导出公共书目和封面，不含个人记录、下载源和书籍文件。',
  本地导入: '上传图书',
  '导入图书…': '上传图书…',
  '导入文件夹…': '上传文件夹…',
  '拖入 EPUB、PDF 或文件夹，也可以先导入书目数据包。':
    '选取 EPUB 或 PDF 上传到服务端，也可先导入书目数据包。',
}
export function translator(locale: string) {
  const enabled = english(locale)
  return (key: string) => {
    const label = remote && Object.hasOwn(serverLabels, key) ? serverLabels[key] : key
    return enabled && Object.hasOwn(en, label) ? en[label] : label
  }
}
