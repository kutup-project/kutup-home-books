import i18n, { locale } from './i18n'

/** Unix seconds -> local date/time. */
export function fmtTime(ts: number | null | undefined): string {
  if (!ts) return i18n.t('common.never')
  return new Date(ts * 1000).toLocaleString(locale(), { dateStyle: 'medium', timeStyle: 'short' })
}

/** Unix seconds -> "2 days ago" / "2 gün önce". */
export function fmtAgo(ts: number | null | undefined): string {
  if (!ts) return ''
  const s = Math.round(ts - Date.now() / 1000)
  const rtf = new Intl.RelativeTimeFormat(locale(), { numeric: 'auto' })
  const steps: [Intl.RelativeTimeFormatUnit, number][] = [
    ['year', 31_536_000],
    ['month', 2_592_000],
    ['week', 604_800],
    ['day', 86_400],
    ['hour', 3_600],
    ['minute', 60],
  ]
  for (const [unit, secs] of steps) if (Math.abs(s) >= secs) return rtf.format(Math.round(s / secs), unit)
  return rtf.format(0, 'minute')
}

export function fmtDate(ts: number): string {
  return new Date(ts * 1000).toLocaleDateString(locale(), { dateStyle: 'medium' })
}

export function fmtBytes(n: number): string {
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  let v = n
  let i = 0
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000
    i++
  }
  return `${new Intl.NumberFormat(locale(), { maximumFractionDigits: v < 10 && i > 0 ? 1 : 0 }).format(v)} ${units[i]}`
}

export function fmtPercent(f: number): string {
  return new Intl.NumberFormat(locale(), { style: 'percent', maximumFractionDigits: 0 }).format(f)
}

/** Book descriptions are HTML from the EPUB; we only ever show their text. */
export function plainText(html: string | null): string {
  if (!html) return ''
  const doc = new DOMParser().parseFromString(html, 'text/html')
  return (doc.body.textContent ?? '').replace(/\s+/g, ' ').trim()
}
