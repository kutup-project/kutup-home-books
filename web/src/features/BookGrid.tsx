import { Link, useLocation } from 'react-router-dom'
import { useTranslation } from 'react-i18next'
import { coverUrl } from '../api'
import { fmtPercent } from '../format'
import type { Book } from '../types'
import { cn } from '../ui/lib/cn'
import { useAuthorFilterHref } from './Filters'

/**
 * The cover, with reading progress drawn on it (as Apple Books and Kavita do) so the text under
 * every card lines up whether a book was started or not.
 */
export function BookCover({
  book,
  className,
  thumb = true,
  progress = null,
}: {
  book: Book
  className?: string
  thumb?: boolean
  progress?: number | null
}) {
  const { t } = useTranslation()
  const image = book.has_cover ? (
    <img src={coverUrl(book.id, book.updated_at, thumb)} alt="" loading="lazy" className="h-full w-full object-cover" />
  ) : (
    // no cover in the file: a plain card with the title
    <div aria-hidden className="flex h-full w-full flex-col justify-between bg-secondary p-3 text-secondary-foreground">
      <span className="line-clamp-5 font-display text-sm font-semibold leading-snug">{book.title}</span>
      <span className="text-[10px] uppercase tracking-wider text-muted-foreground">{book.format}</span>
    </div>
  )
  return (
    <div className={cn('relative aspect-[2/3] w-full overflow-hidden rounded-md border border-border bg-muted', className)}>
      {image}
      {progress != null && progress > 0 ? (
        <>
          <span className="absolute bottom-2 right-1.5 rounded bg-background/90 px-1 text-[10px] font-medium tabular-nums text-foreground shadow-sm">
            {progress >= 0.99 ? t('library.finished') : fmtPercent(progress)}
          </span>
          <div className="absolute inset-x-0 bottom-0 h-1 bg-foreground/20" aria-hidden>
            <div className="h-full bg-primary" style={{ width: `${Math.round(Math.min(1, progress) * 100)}%` }} />
          </div>
        </>
      ) : null}
    </div>
  )
}

export function ProgressBar({ value, className }: { value: number; className?: string }) {
  return (
    <div className={cn('h-1 w-full overflow-hidden rounded-full bg-muted', className)} aria-hidden>
      <div className="h-full rounded-full bg-primary" style={{ width: `${Math.round(Math.min(1, Math.max(0, value)) * 100)}%` }} />
    </div>
  )
}

/** Where a book page's Back returns to: the list the book was opened from. */
export interface BookNavState {
  from?: string
  fromBook?: boolean
}

export function BookCard({ book }: { book: Book }) {
  const { t } = useTranslation()
  const location = useLocation()
  const authorHref = useAuthorFilterHref()
  const state: BookNavState = { from: location.pathname + location.search }
  const href = `/books/${book.slug}`
  const linkCls = 'rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-ring'
  return (
    <div className="group">
      {/* Every text row has a reserved, fixed slot, filled or not: cards in a row never shift. */}
      <Link to={href} state={state} className={cn('block', linkCls)} tabIndex={-1} aria-hidden>
        <BookCover book={book} progress={book.progress} className="transition-shadow group-hover:shadow-md" />
      </Link>
      <Link to={href} state={state} className={cn('mt-2 line-clamp-2 min-h-[2lh] text-sm font-medium leading-snug hover:underline', linkCls)}>
        {book.title}
      </Link>
      <p className="line-clamp-1 min-h-[1lh] text-xs text-muted-foreground">
        {book.authors.length
          ? book.authors.map((name, i) => {
              const id = book.author_ids[i]
              return (
                <span key={`${name}-${i}`}>
                  {i > 0 ? ', ' : null}
                  {id != null ? (
                    <Link to={authorHref(id)} className={cn('hover:text-foreground hover:underline', linkCls)} title={t('filters.byAuthor', { name })}>
                      {name}
                    </Link>
                  ) : (
                    name
                  )}
                </span>
              )
            })
          : t('library.unknownAuthor')}
      </p>
      <p className="line-clamp-1 min-h-[1lh] text-xs text-muted-foreground">
        {book.series ? (book.series_index != null ? t('library.seriesNo', { series: book.series, index: book.series_index }) : book.series) : null}
      </p>
      <p className="line-clamp-1 min-h-[1lh] text-[11px] text-muted-foreground">
        {book.version_count > 0 ? (
          <>
            <span className="uppercase">{book.format}</span> · {t('library.moreVersions', { count: book.version_count })}
          </>
        ) : null}
      </p>
    </div>
  )
}

/** Covers keep about the same size (as in Apple Books and Kavita); a wider window fits more of them. */
export function BookGrid({ books }: { books: Book[] }) {
  return (
    <ul className="grid grid-cols-[repeat(auto-fill,minmax(8.5rem,1fr))] gap-x-4 gap-y-6 sm:grid-cols-[repeat(auto-fill,minmax(9.5rem,1fr))]">
      {books.map((b) => (
        <li key={b.id}>
          <BookCard book={b} />
        </li>
      ))}
    </ul>
  )
}
