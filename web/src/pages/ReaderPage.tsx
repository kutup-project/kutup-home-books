import { useCallback, useEffect, useRef, useState } from 'react'
import { useLocation, useNavigate, useParams } from 'react-router-dom'
import { ChevronLeft, ChevronRight, List, Minus, Plus, Settings2, X } from 'lucide-react'
import { useTheme } from 'next-themes'
import { useTranslation } from 'react-i18next'
import { api } from '../api'
import { fmtPercent } from '../format'
import type { BookNavState } from '../features/BookGrid'
import type { BookDetail } from '../types'
import { Alert } from '../ui/components/alert'
import { Button } from '../ui/components/button'
import { Popover, PopoverContent, PopoverTrigger } from '../ui/components/popover'
import { LoadingPanel } from '../ui/components/states'
import { cn } from '../ui/lib/cn'

// --- foliate-js (vendored in public/foliate-js, loaded as native ES modules) ---

interface TocItem {
  label: string
  href: string
  subitems?: TocItem[]
}

interface RelocateDetail {
  fraction: number
  cfi?: string
  section?: { current: number; total: number }
  tocItem?: { label?: string; href?: string }
}

interface FoliateBook {
  toc?: TocItem[]
  dir?: string
  rendition?: { layout?: string; spread?: string }
}

interface FoliateModule {
  makeBook(file: File): Promise<FoliateBook>
}

interface FoliateView extends HTMLElement {
  open(book: File | Blob | FoliateBook): Promise<void>
  init(opts: { lastLocation?: string | null; showTextStart?: boolean }): Promise<void>
  goTo(target: string | number): Promise<void>
  goToFraction(f: number): Promise<void>
  goLeft(): Promise<void>
  goRight(): Promise<void>
  /** in reading order (right-to-left books turn the other way on screen) */
  next(): Promise<void>
  prev(): Promise<void>
  close?(): void
  book: FoliateBook
  renderer: HTMLElement & { setStyles?(css: string): void }
}

let foliateLoaded: Promise<FoliateModule> | null = null
function loadFoliate(): Promise<FoliateModule> {
  const path = '/foliate-js/view.js'
  foliateLoaded ??= import(/* @vite-ignore */ path) as Promise<FoliateModule>
  return foliateLoaded
}

// --- turning pages with the mouse (paginated layout), as in Kindle and Apple Books ---

/**
 * The book is shown in sandboxed iframes (one per section), so its mouse events never reach this
 * page: each section document gets these listeners when it loads, and the reader stage gets the
 * same ones for its margins.
 *
 * - wheel / trackpad: down = next page, up = previous. A mouse notch turns one page; a trackpad
 *   swipe (a stream of small deltas with inertia) turns one page per gesture.
 * - click near the left / right edge (outer 20%) turns the page, unless it hits a link or ends a
 *   text selection.
 */
function createPageTurning(opts: { view: () => FoliateView | null; stage: () => HTMLElement | null; paginated: () => boolean }) {
  const wheel = { last: 0, acc: 0, locked: false }
  const quietGap = 220 // ms without wheel events that ends a gesture

  const onWheel = (e: WheelEvent) => {
    const v = opts.view()
    if (!v || !opts.paginated() || e.ctrlKey) return // ctrl + wheel stays browser zoom
    e.preventDefault()
    const now = performance.now()
    const gap = now - wheel.last
    wheel.last = now
    if (wheel.locked) {
      if (gap < quietGap) return
      wheel.locked = false
    }
    if (gap > quietGap) wheel.acc = 0
    const d = Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY
    wheel.acc += e.deltaMode === 1 ? d * 40 : e.deltaMode === 2 ? d * 800 : d
    if (Math.abs(wheel.acc) < 40) return
    const forward = wheel.acc > 0
    wheel.acc = 0
    wheel.locked = true
    void (forward ? v.next() : v.prev())
  }

  const onClick = (e: MouseEvent) => {
    const v = opts.view()
    const stage = opts.stage()
    if (!v || !stage || !opts.paginated() || e.button !== 0 || e.defaultPrevented) return
    const target = e.target as Element | null
    if (target?.closest?.('a, button, input, select, textarea, label, audio, video, summary')) return
    const doc = target?.ownerDocument
    if (doc && !doc.getSelection()?.isCollapsed) return // ending a selection, not turning
    // where on the reader the click was, in this page's coordinates
    const frame = doc?.defaultView?.frameElement?.getBoundingClientRect()
    const scale = frame && doc?.documentElement.clientWidth ? frame.width / doc.documentElement.clientWidth : 1
    const x = frame ? frame.left + e.clientX * scale : e.clientX
    const r = stage.getBoundingClientRect()
    const rel = (x - r.left) / r.width
    if (rel < 0.2) void v.goLeft()
    else if (rel > 0.8) void v.goRight()
  }

  /** Listen on a section document (called on foliate's 'load'). */
  const attach = (doc: Document) => {
    doc.addEventListener('wheel', onWheel, { passive: false })
    doc.addEventListener('click', onClick)
  }
  return { onWheel, attach }
}

// --- reader settings (per browser) ---

type ReaderTheme = 'auto' | 'light' | 'sepia' | 'dark'
interface ReaderPrefs {
  fontSize: number
  theme: ReaderTheme
  flow: 'paginated' | 'scrolled'
  /** 'auto': two pages/columns side by side on wide screens; 'single': always one */
  pages: 'auto' | 'single'
}
const PREFS_KEY = 'kutup-books-reader'
const DEFAULT_PREFS: ReaderPrefs = { fontSize: 100, theme: 'auto', flow: 'paginated', pages: 'auto' }

function loadPrefs(): ReaderPrefs {
  try {
    return { ...DEFAULT_PREFS, ...(JSON.parse(localStorage.getItem(PREFS_KEY) ?? '{}') as Partial<ReaderPrefs>) }
  } catch {
    return DEFAULT_PREFS
  }
}
function savePrefs(p: ReaderPrefs) {
  try {
    localStorage.setItem(PREFS_KEY, JSON.stringify(p))
  } catch {
    // private mode: settings just don't persist
  }
}

const PALETTES: Record<Exclude<ReaderTheme, 'auto'>, { bg: string; fg: string; link: string }> = {
  light: { bg: '#ffffff', fg: '#1b1b1b', link: '#1d4ed8' },
  sepia: { bg: '#f4ecd8', fg: '#4b3a2a', link: '#8a4b14' },
  dark: { bg: '#15181c', fg: '#dcdcdc', link: '#93c5fd' },
}

function bookCSS(p: ReaderPrefs, palette: { bg: string; fg: string; link: string }) {
  return `
    html { color-scheme: ${palette === PALETTES.dark ? 'dark' : 'light'}; font-size: ${p.fontSize}% !important; }
    html, body { background: ${palette.bg} !important; color: ${palette.fg} !important; }
    a:link, a:visited { color: ${palette.link} !important; }
    p, li, blockquote, dd { line-height: 1.5; hanging-punctuation: allow-end last; widows: 2; orphans: 2; }
    pre { white-space: pre-wrap !important; }
    img, svg { max-width: 100%; }
  `
}

export function ReaderPage() {
  const { t } = useTranslation()
  const key = useParams().id ?? ''
  // the numeric id (for saving progress) comes with the book; the address is its slug
  const idRef = useRef<number | null>(null)
  const { resolvedTheme } = useTheme()
  const navigate = useNavigate()
  const location = useLocation()
  const nav = (location.state ?? {}) as BookNavState
  // opened from the book page: go back to it (no extra history entry); else replace with it
  const closeReader = () => {
    if (nav.fromBook && window.history.length > 1) navigate(-1)
    else navigate(`/books/${book?.slug ?? key}`, { replace: true, state: { from: nav.from } satisfies BookNavState })
  }
  const host = useRef<HTMLDivElement>(null)
  const viewRef = useRef<FoliateView | null>(null)
  const [book, setBook] = useState<BookDetail | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [ready, setReady] = useState(false)
  const [where, setWhere] = useState<{ fraction: number; chapter?: string }>({ fraction: 0 })
  const [toc, setToc] = useState<TocItem[]>([])
  const [tocOpen, setTocOpen] = useState(false)
  const [prefs, setPrefs] = useState<ReaderPrefs>(loadPrefs)
  const [saveError, setSaveError] = useState(false)
  /** PDF, CBZ, fixed EPUB: pages, not reflowable text (the layout choice doesn't apply) */
  const [fixed, setFixed] = useState(false)
  const fixedLayout = useRef(false)
  const openedPages = useRef(prefs.pages)
  const stage = useRef<HTMLDivElement>(null)
  const flowRef = useRef(prefs.flow)
  flowRef.current = prefs.flow
  const turning = useRef<ReturnType<typeof createPageTurning> | null>(null)
  turning.current ??= createPageTurning({
    view: () => viewRef.current,
    stage: () => stage.current,
    // fixed-layout books (PDF, CBZ, fixed EPUB) are always shown page by page, whatever the layout setting
    paginated: () => flowRef.current === 'paginated' || fixedLayout.current,
  })
  // the reader's own margins and buttons (outside the book's iframes)
  useEffect(() => {
    const el = stage.current
    const onWheel = turning.current!.onWheel
    el?.addEventListener('wheel', onWheel, { passive: false })
    return () => el?.removeEventListener('wheel', onWheel)
  }, [])

  const palette = PALETTES[prefs.theme === 'auto' ? (resolvedTheme === 'dark' ? 'dark' : 'light') : prefs.theme]

  // --- saving the position: debounced while reading, immediately when leaving ---
  const pending = useRef<{ cfi: string | null; fraction: number; spine_index: number | null } | null>(null)
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const flush = useCallback(
    (keepalive = false) => {
      if (timer.current) clearTimeout(timer.current)
      timer.current = null
      const p = pending.current
      const id = idRef.current
      if (!p || id == null) return
      pending.current = null
      api.saveProgress(id, p, keepalive).then(
        () => setSaveError(false),
        () => setSaveError(true),
      )
    },
    [],
  )
  useEffect(() => {
    const onHide = () => {
      if (document.visibilityState === 'hidden') flush(true)
    }
    document.addEventListener('visibilitychange', onHide)
    window.addEventListener('pagehide', onHide)
    return () => {
      document.removeEventListener('visibilitychange', onHide)
      window.removeEventListener('pagehide', onHide)
      flush(true)
    }
  }, [flush])

  // --- open the book ---
  useEffect(() => {
    let cancelled = false
    const el = host.current
    ;(async () => {
      try {
        const detail = await api.book(key)
        if (cancelled) return
        idRef.current = detail.id
        setBook(detail)
        const [res, foliate] = await Promise.all([fetch(detail.download_url, { credentials: 'same-origin' }), loadFoliate()])
        if (!res.ok) throw new Error(`HTTP ${res.status}`)
        const blob = await res.blob()
        if (cancelled || !el) return
        // foliate detects the format from the name / type, so keep the real extension
        const file = new File([blob], detail.file_name, { type: blob.type })
        const view = document.createElement('foliate-view') as FoliateView
        view.style.cssText = 'display:block;width:100%;height:100%'
        el.replaceChildren(view)
        viewRef.current = view
        const p = loadPrefs()
        const book = await foliate.makeBook(file)
        // fixed-layout books (PDF, CBZ, fixed EPUB) decide their page spreads when opened
        if (p.pages === 'single') book.rendition = { ...(book.rendition ?? {}), spread: 'none' }
        fixedLayout.current = book.rendition?.layout === 'pre-paginated'
        setFixed(fixedLayout.current)
        await view.open(book)
        if (cancelled) return
        view.renderer.setAttribute('flow', p.flow)
        view.renderer.setAttribute('max-column-count', p.pages === 'single' ? '1' : '2')
        view.renderer.setAttribute('max-inline-size', '720px')
        view.renderer.setAttribute('gap', '6%')
        view.addEventListener('relocate', (e) => {
          const d = (e as CustomEvent<RelocateDetail>).detail
          setWhere({ fraction: d.fraction, chapter: d.tocItem?.label?.trim() })
          pending.current = { cfi: d.cfi ?? null, fraction: Math.min(1, Math.max(0, d.fraction)), spine_index: d.section?.current ?? null }
          if (timer.current) clearTimeout(timer.current)
          timer.current = setTimeout(() => flush(), 1500)
        })
        view.addEventListener('load', (e) => {
          const doc = (e as CustomEvent<{ doc: Document }>).detail.doc
          doc.addEventListener('keydown', onKey)
          turning.current?.attach(doc)
        })
        setToc(view.book.toc ?? [])
        const pos = detail.position
        if (pos?.cfi) await view.init({ lastLocation: pos.cfi })
        else if (pos && pos.fraction > 0) {
          await view.init({ showTextStart: false })
          await view.goToFraction(pos.fraction)
        } else await view.init({ showTextStart: true })
        if (!cancelled) setReady(true)
      } catch (e) {
        if (!cancelled) setError(e instanceof Error ? e.message : String(e))
      }
    })()
    return () => {
      cancelled = true
      viewRef.current?.close?.()
      viewRef.current = null
      el?.replaceChildren()
    }
    // onKey is stable (refs only)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, flush])

  // --- styles follow the settings ---
  useEffect(() => {
    const v = viewRef.current
    if (!v || !ready) return
    v.renderer.setStyles?.(bookCSS(prefs, palette))
    v.renderer.setAttribute('flow', prefs.flow)
    v.renderer.setAttribute('max-column-count', prefs.pages === 'single' ? '1' : '2')
    savePrefs(prefs)
    // a fixed-layout book has to be opened again to change its spreads (position is saved first)
    if (fixedLayout.current && prefs.pages !== openedPages.current) {
      openedPages.current = prefs.pages
      flush(true)
      setTimeout(() => window.location.reload(), 300)
    }
  }, [prefs, palette, ready, flush])

  const onKey = (e: KeyboardEvent) => {
    const v = viewRef.current
    if (!v) return
    if (e.key === 'ArrowLeft' || e.key === 'PageUp') void v.goLeft()
    else if (e.key === 'ArrowRight' || e.key === 'PageDown' || e.key === ' ') {
      e.preventDefault()
      void v.goRight()
    }
  }
  useEffect(() => {
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  }, [])

  const go = (href: string) => {
    void viewRef.current?.goTo(href)
    setTocOpen(false)
  }

  return (
    <div className="fixed inset-0 flex flex-col" style={{ background: palette.bg, color: palette.fg }}>
      <header className="flex h-12 shrink-0 items-center gap-1 px-2 sm:px-4">
        <Button variant="ghost" size="icon" onClick={closeReader} aria-label={t('reader.close')} title={t('reader.close')}>
          <X className="h-5 w-5" aria-hidden />
        </Button>
        <Button variant="ghost" size="icon" onClick={() => setTocOpen((o) => !o)} aria-label={t('reader.contents')} title={t('reader.contents')} disabled={!toc.length}>
          <List className="h-5 w-5" aria-hidden />
        </Button>
        <div className="min-w-0 flex-1 truncate text-center text-sm opacity-80">
          {book ? <span className="font-medium">{book.title}</span> : null}
          {where.chapter ? <span className="hidden sm:inline"> · {where.chapter}</span> : null}
        </div>
        <Popover>
          <PopoverTrigger asChild>
            <Button variant="ghost" size="icon" aria-label={t('reader.settings')} title={t('reader.settings')}>
              <Settings2 className="h-5 w-5" aria-hidden />
            </Button>
          </PopoverTrigger>
          <PopoverContent align="end" className="w-72 space-y-4">
            <div className="space-y-2">
              <p className="text-sm font-medium">{t('reader.fontSize')}</p>
              <div className="flex items-center gap-2">
                <Button variant="outline" size="icon" aria-label={t('reader.smaller')} onClick={() => setPrefs((p) => ({ ...p, fontSize: Math.max(70, p.fontSize - 10) }))}>
                  <Minus className="h-4 w-4" aria-hidden />
                </Button>
                <span className="w-14 text-center tabular-nums">{prefs.fontSize}%</span>
                <Button variant="outline" size="icon" aria-label={t('reader.larger')} onClick={() => setPrefs((p) => ({ ...p, fontSize: Math.min(220, p.fontSize + 10) }))}>
                  <Plus className="h-4 w-4" aria-hidden />
                </Button>
              </div>
            </div>
            <Choice
              label={t('reader.themeLabel')}
              value={prefs.theme}
              options={[
                ['auto', t('reader.themeAuto')],
                ['light', t('reader.themeLight')],
                ['sepia', t('reader.themeSepia')],
                ['dark', t('reader.themeDark')],
              ]}
              onChange={(theme) => setPrefs((p) => ({ ...p, theme }))}
            />
            <Choice
              label={t('reader.pages')}
              value={prefs.pages}
              options={[
                ['auto', t('reader.pagesAuto')],
                ['single', t('reader.pagesSingle')],
              ]}
              onChange={(pages) => setPrefs((p) => ({ ...p, pages }))}
            />
            {fixed ? null : (
              <Choice
                label={t('reader.layout')}
                value={prefs.flow}
                options={[
                  ['paginated', t('reader.paginated')],
                  ['scrolled', t('reader.scrolled')],
                ]}
                onChange={(flow) => setPrefs((p) => ({ ...p, flow }))}
              />
            )}
          </PopoverContent>
        </Popover>
      </header>

      <div ref={stage} className="relative min-h-0 flex-1">
        <div ref={host} className="absolute inset-0" />
        {!ready && !error ? (
          <div className="absolute inset-0 flex items-center justify-center">
            <LoadingPanel label={t('reader.loading')} />
          </div>
        ) : null}
        {error ? (
          <div className="absolute inset-0 flex items-center justify-center p-6">
            <Alert variant="error">
              {t('reader.failed')} ({error})
            </Alert>
          </div>
        ) : null}
        {ready && (prefs.flow === 'paginated' || fixed) ? (
          <>
            <button
              type="button"
              className="absolute inset-y-0 left-0 hidden w-14 items-center justify-center opacity-30 transition-opacity hover:opacity-80 focus-visible:opacity-80 sm:flex"
              aria-label={t('reader.previous')}
              onClick={() => void viewRef.current?.goLeft()}
            >
              <ChevronLeft className="h-7 w-7" aria-hidden />
            </button>
            <button
              type="button"
              className="absolute inset-y-0 right-0 hidden w-14 items-center justify-center opacity-30 transition-opacity hover:opacity-80 focus-visible:opacity-80 sm:flex"
              aria-label={t('reader.next')}
              onClick={() => void viewRef.current?.goRight()}
            >
              <ChevronRight className="h-7 w-7" aria-hidden />
            </button>
          </>
        ) : null}
        {tocOpen ? (
          <nav
            aria-label={t('reader.contents')}
            className="absolute inset-y-0 left-0 z-10 w-80 max-w-[85vw] overflow-y-auto border-r border-border bg-background p-3 text-foreground shadow-lg"
          >
            <TocList items={toc} onGo={go} />
          </nav>
        ) : null}
      </div>

      <footer className="flex h-10 shrink-0 items-center gap-2 px-2 text-xs sm:px-4">
        <Button
          variant="ghost"
          size="icon"
          className="h-8 w-8 shrink-0 opacity-70 hover:opacity-100"
          aria-label={t('reader.previous')}
          title={t('reader.previous')}
          disabled={!ready}
          onClick={() => void viewRef.current?.goLeft()}
        >
          <ChevronLeft className="h-4 w-4" aria-hidden />
        </Button>
        <input
          type="range"
          min={0}
          max={1}
          step={0.001}
          value={where.fraction}
          onChange={(e) => void viewRef.current?.goToFraction(Number(e.target.value))}
          className="min-w-0 flex-1 accent-current opacity-70"
          aria-label={t('reader.progress', { percent: fmtPercent(where.fraction) })}
          disabled={!ready}
        />
        <Button
          variant="ghost"
          size="icon"
          className="h-8 w-8 shrink-0 opacity-70 hover:opacity-100"
          aria-label={t('reader.next')}
          title={t('reader.next')}
          disabled={!ready}
          onClick={() => void viewRef.current?.goRight()}
        >
          <ChevronRight className="h-4 w-4" aria-hidden />
        </Button>
        <span className="w-10 shrink-0 text-right tabular-nums opacity-70">{fmtPercent(where.fraction)}</span>
        {saveError ? <span className="shrink-0 text-destructive" title={t('reader.saveFailed')}>!</span> : null}
      </footer>
    </div>
  )
}

function Choice<T extends string>({
  label,
  value,
  options,
  onChange,
}: {
  label: string
  value: T
  options: [T, string][]
  onChange: (v: T) => void
}) {
  return (
    <div className="space-y-2">
      <p className="text-sm font-medium">{label}</p>
      <div className="flex flex-wrap gap-1.5" role="radiogroup" aria-label={label}>
        {options.map(([v, l]) => (
          <Button key={v} size="sm" variant={v === value ? 'default' : 'outline'} role="radio" aria-checked={v === value} onClick={() => onChange(v)}>
            {l}
          </Button>
        ))}
      </div>
    </div>
  )
}

function TocList({ items, onGo, depth = 0 }: { items: TocItem[]; onGo: (href: string) => void; depth?: number }) {
  return (
    <ul className={cn(depth > 0 && 'ml-3 border-l border-border pl-2')}>
      {items.map((item, i) => (
        <li key={`${item.href}-${i}`}>
          <button type="button" className="w-full rounded px-2 py-1.5 text-left text-sm hover:bg-accent" onClick={() => onGo(item.href)}>
            {item.label?.trim() || '…'}
          </button>
          {item.subitems?.length ? <TocList items={item.subitems} onGo={onGo} depth={depth + 1} /> : null}
        </li>
      ))}
    </ul>
  )
}
