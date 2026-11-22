import { useCallback, useEffect, useRef, useState } from 'react'
import { Link, useSearchParams } from 'react-router-dom'
import { ChevronRight } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { api } from '../api'
import { BookCover, BookGrid, ProgressBar, type BookNavState } from '../features/BookGrid'
import { ActiveFilters, FilterButton, FilterSheet, FilterSidebar, activeCount, empty, selectionParams, useSelection } from '../features/Filters'
import { fmtAgo, fmtPercent } from '../format'
import type { Book, Facets, SortKey } from '../types'
import { Alert } from '../ui/components/alert'
import { Button } from '../ui/components/button'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '../ui/components/select'
import { EmptyState, LoadingPanel } from '../ui/components/states'

const PAGE = 60
const SORTS: SortKey[] = ['recent', 'read', 'title', 'author', 'series']

/**
 * The one browsing screen (Apple Books' Library, Kindle's library, Kavita's library): "continue
 * reading" on top, filters beside the books, search in the top bar. Search, sort and filters all
 * live in the URL, so back/forward and shared links show the same view.
 */
export function LibraryPage() {
  const { t } = useTranslation()
  const [params, setParams] = useSearchParams()
  const [selection, setSelection] = useSelection()
  const q = params.get('q')?.trim() ?? ''
  // one series chosen: its reading order unless another sort was picked (as Kavita does)
  const sortParam = params.get('sort') as SortKey | null
  const sort: SortKey = sortParam && SORTS.includes(sortParam) ? sortParam : selection.se.length === 1 ? 'series' : 'recent'
  const setSort = (s: SortKey) => {
    const p = new URLSearchParams(params)
    p.set('sort', s)
    setParams(p, { replace: true })
  }
  const filtered = !!q || activeCount(selection) > 0

  const [books, setBooks] = useState<Book[] | null>(null)
  const [total, setTotal] = useState(0)
  const [facets, setFacets] = useState<Facets | null>(null)
  const [reading, setReading] = useState<Book[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [loadingMore, setLoadingMore] = useState(false)
  const [sheet, setSheet] = useState(false)
  const key = JSON.stringify({ ...selectionParams(selection), q, sort })

  const seq = useRef(0)
  const load = useCallback(
    async (offset: number) => {
      const my = ++seq.current
      try {
        const page = await api.books({ ...JSON.parse(key), offset, limit: PAGE })
        if (my !== seq.current) return
        setTotal(page.total)
        setBooks((prev) => (offset === 0 || !prev ? page.items : [...prev, ...page.items]))
        setError(null)
      } catch (e) {
        if (my === seq.current) setError(e instanceof Error ? e.message : String(e))
      }
    },
    [key],
  )
  useEffect(() => {
    void load(0)
  }, [load])

  useEffect(() => {
    let live = true
    const { sort: _sort, ...p } = JSON.parse(key) as Record<string, unknown>
    void _sort
    api.facets(p).then(
      (f) => live && setFacets(f),
      () => undefined,
    )
    return () => {
      live = false
    }
  }, [key])

  // "continue reading": the books in progress, last read first
  useEffect(() => {
    api.books({ st: ['reading'], sort: 'read', limit: 20 }).then(
      (r) => setReading(r.items),
      () => setReading([]),
    )
  }, [])

  const more = async () => {
    setLoadingMore(true)
    await load(books?.length ?? 0)
    setLoadingMore(false)
  }

  // first paint waits for both lists, so the strip doesn't push the grid down afterwards
  if ((books === null || reading === null) && !error) return <LoadingPanel label={t('common.loading')} />

  return (
    <div className="space-y-6">
      <h1 className="sr-only">{t('library.title')}</h1>
      <div className="flex gap-8">
        <FilterSidebar selection={selection} facets={facets} onChange={setSelection} />
        <div className="min-w-0 flex-1 space-y-4">
          {/* always there while something is being read: choosing a filter must not move the page */}
          {reading?.length ? (
            <ContinueReading books={reading} onAll={() => setSelection({ ...empty(), st: ['reading'] })} />
          ) : null}
          {/* count · chosen filters · filter + sort: one line on wide screens; the chips get a line of
              their own (always reserved) on narrow ones */}
          <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
            <span className="min-w-[4rem] text-sm tabular-nums text-muted-foreground">{t('library.count', { count: total })}</span>
            <div className="order-last w-full min-w-0 xl:order-none xl:w-auto xl:flex-1">
              <ActiveFilters selection={selection} facets={facets} onChange={setSelection} />
            </div>
            <div className="ml-auto flex items-center gap-2">
              <div className="xl:hidden">
                <FilterButton count={activeCount(selection)} onClick={() => setSheet(true)} />
              </div>
              <Select value={sort} onValueChange={(v) => setSort(v as SortKey)}>
                <SelectTrigger className="w-36 sm:w-44" aria-label={t('library.sort')}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="recent">{t('library.sortRecent')}</SelectItem>
                  <SelectItem value="read">{t('library.sortRead')}</SelectItem>
                  <SelectItem value="title">{t('library.sortTitle')}</SelectItem>
                  <SelectItem value="author">{t('library.sortAuthor')}</SelectItem>
                  <SelectItem value="series">{t('library.sortSeries')}</SelectItem>
                </SelectContent>
              </Select>
            </div>
          </div>
          <FilterSheet open={sheet} onOpenChange={setSheet} selection={selection} facets={facets} onChange={setSelection} total={total} />
          {error ? <Alert variant="error">{error}</Alert> : null}
          {books && books.length === 0 ? (
            filtered ? (
              <EmptyState title={t('library.noMatchTitle')} description={q ? t('library.noMatchDescription', { q }) : t('filters.noMatch')} />
            ) : (
              <EmptyState title={t('library.emptyTitle')} description={t('library.emptyDescription')} />
            )
          ) : books ? (
            <>
              <BookGrid books={books} />
              {books.length < total ? (
                <div className="flex justify-center">
                  <Button variant="outline" onClick={more} loading={loadingMore}>
                    {t('library.loadMore')}
                  </Button>
                </div>
              ) : null}
            </>
          ) : null}
        </div>
      </div>
    </div>
  )
}

/**
 * The books in progress as wide cards (Kindle's "Continue reading", Apple Books' "Currently
 * Reading"): cover, title, author, how far and when, straight into the reader. One row; more
 * books scroll sideways.
 */
function ContinueReading({ books, onAll }: { books: Book[]; onAll: () => void }) {
  const { t } = useTranslation()
  const state: BookNavState = { from: '/' }
  return (
    <section aria-labelledby="continue-h" className="space-y-2">
      <div className="flex h-8 items-center justify-between">
        <h2 id="continue-h" className="text-sm font-semibold">
          {t('library.reading')}
        </h2>
        <Button variant="ghost" size="sm" className="h-7" onClick={onAll}>
          {t('library.seeAll')}
          <ChevronRight className="h-4 w-4" aria-hidden />
        </Button>
      </div>
      <ul className="flex gap-3 overflow-x-auto pb-1">
        {books.map((b) => (
          <li key={b.id} className="w-72 shrink-0">
            <Link
              to={`/read/${b.slug}`}
              state={state}
              className="flex h-full gap-3 rounded-lg border border-border bg-card p-2.5 transition-colors hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              <BookCover book={b} className="w-14 shrink-0" />
              <div className="flex min-w-0 flex-1 flex-col">
                <p className="line-clamp-2 text-sm font-medium leading-snug">{b.title}</p>
                <p className="line-clamp-1 text-xs text-muted-foreground">{b.authors.join(', ') || t('library.unknownAuthor')}</p>
                <div className="mt-auto space-y-1 pt-2">
                  <ProgressBar value={b.progress ?? 0} />
                  <p className="text-[11px] tabular-nums text-muted-foreground">
                    {fmtPercent(b.progress ?? 0)}
                    {b.read_at ? ` · ${fmtAgo(b.read_at)}` : ''}
                  </p>
                </div>
              </div>
            </Link>
          </li>
        ))}
      </ul>
    </section>
  )
}
