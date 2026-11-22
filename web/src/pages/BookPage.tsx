import { useEffect, useState, type FormEvent } from 'react'
import { Link, useLocation, useNavigate, useParams } from 'react-router-dom'
import { ArrowLeft, BookOpen, Download, Layers, Link2, Pencil, RotateCcw, Unlink } from 'lucide-react'
import { toast } from 'sonner'
import { useTranslation } from 'react-i18next'
import { useSession } from '../App'
import { api } from '../api'
import { BookCover, ProgressBar, type BookNavState } from '../features/BookGrid'
import { fmtBytes, fmtDate, fmtPercent, fmtTime, plainText } from '../format'
import type { Book, BookDetail } from '../types'
import { Alert } from '../ui/components/alert'
import { Badge } from '../ui/components/badge'
import { Button } from '../ui/components/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../ui/components/dialog'
import { Field } from '../ui/components/field'
import { Input } from '../ui/components/input'
import { Textarea } from '../ui/components/textarea'
import { Fact, PageBody } from '../ui/components/page'
import { LoadingPanel } from '../ui/components/states'

export function BookPage() {
  const { t } = useTranslation()
  const key = useParams().id ?? ''
  const navigate = useNavigate()
  const location = useLocation()
  const nav = (location.state ?? {}) as BookNavState
  // the list this book was opened from (not "one step back", which may be the reader)
  const backTo = nav.from && nav.from.startsWith('/') && !nav.from.startsWith('/read/') ? nav.from : '/'
  const [book, setBook] = useState<BookDetail | null>(null)
  const [error, setError] = useState<string | null>(null)
  const me = useSession()
  const [editing, setEditing] = useState(false)
  const [linking, setLinking] = useState(false)

  const load = () => {
    api.book(key).then(
      (b) => {
        setBook(b)
        // an old address (renamed title, numeric id): show the current one
        if (b.slug && b.slug !== key) navigate(`/books/${b.slug}`, { replace: true, state: location.state })
      },
      (e: Error) => setError(e.message),
    )
  }
  useEffect(load, [key])

  if (error) {
    return (
      <div className="px-4 py-6 md:px-8 md:py-8">
        <PageBody width="prose">
          <Alert variant="error">{t('book.notFound')}</Alert>
          <Button variant="outline" asChild>
            <Link to="/">{t('common.back')}</Link>
          </Button>
        </PageBody>
      </div>
    )
  }
  if (!book) return <LoadingPanel label={t('common.loading')} />

  const pos = book.position
  const started = pos != null && pos.fraction > 0
  const restart = async () => {
    try {
      await api.clearProgress(book.id)
      toast.success(t('book.restarted'))
      load()
    } catch (e) {
      toast.error(e instanceof Error ? e.message : String(e))
    }
  }
  const description = plainText(book.description)
  const detach = async (target: number) => {
    try {
      await api.detachVersion(target)
      toast.success(t('book.detached'))
      load()
    } catch (e) {
      toast.error(e instanceof Error ? e.message : String(e))
    }
  }

  return (
    <div className="px-4 py-6 md:px-8 md:py-8">
      <PageBody>
        <Button variant="ghost" size="sm" className="-ml-2" onClick={() => navigate(backTo)}>
          <ArrowLeft className="h-4 w-4" aria-hidden />
          {t('common.back')}
        </Button>
        <div className="grid gap-8 md:grid-cols-[minmax(0,240px)_1fr]">
          <div className="mx-auto w-full max-w-[240px]">
            <BookCover book={book} thumb={false} />
          </div>
          <div className="min-w-0 space-y-5">
            <div className="space-y-1">
              <h1 className="font-display text-2xl font-semibold tracking-tight md:text-3xl">{book.title}</h1>
              <p className="text-muted-foreground">
                {book.authors.length
                  ? book.authors.map((name, i) => (
                      <span key={`${name}-${i}`}>
                        {i > 0 ? ', ' : null}
                        {book.author_ids[i] != null ? (
                          <Link to={`/?au=${book.author_ids[i]}`} className="hover:text-foreground hover:underline" title={t('filters.byAuthor', { name })}>
                            {name}
                          </Link>
                        ) : (
                          name
                        )}
                      </span>
                    ))
                  : t('library.unknownAuthor')}
              </p>
              {book.series ? (
                <Link to={`/?${new URLSearchParams({ se: book.series }).toString()}`} className="text-sm text-primary hover:underline">
                  {book.series_index != null ? t('library.seriesNo', { series: book.series, index: book.series_index }) : book.series}
                </Link>
              ) : null}
            </div>

            <div className="flex flex-wrap gap-2">
              <Button asChild>
                <Link to={`/read/${book.slug}`} state={{ from: nav.from, fromBook: true } satisfies BookNavState}>
                  <BookOpen className="h-4 w-4" aria-hidden />
                  {started ? t('book.continue', { percent: fmtPercent(pos.fraction) }) : t('book.read')}
                </Link>
              </Button>
              <Button variant="outline" asChild>
                <a href={book.download_url} download>
                  <Download className="h-4 w-4" aria-hidden />
                  {t('book.download')}
                </a>
              </Button>
              {me.user.is_admin && (book.format === 'epub' || book.format === 'pdf') ? (
                <Button variant="ghost" onClick={() => setEditing(true)}>
                  <Pencil className="h-4 w-4" aria-hidden />
                  {t('book.edit')}
                </Button>
              ) : null}
              {started ? (
                <Button variant="ghost" onClick={restart}>
                  <RotateCcw className="h-4 w-4" aria-hidden />
                  {t('book.restart')}
                </Button>
              ) : null}
            </div>

            {started ? (
              <div className="max-w-md space-y-1.5">
                <ProgressBar value={pos.fraction} className="h-1.5" />
                <p className="text-xs text-muted-foreground">
                  {t('book.lastRead', { time: fmtTime(pos.updated_at), device: pos.device ?? pos.source })}
                </p>
              </div>
            ) : null}

            {description ? <p className="max-w-prose whitespace-pre-line text-sm leading-relaxed">{description}</p> : null}

            {book.subjects.length ? (
              <div className="flex flex-wrap gap-1.5" aria-label={t('book.subjects')}>
                {book.subjects.map((s) => (
                  <Badge key={s}>{s}</Badge>
                ))}
              </div>
            ) : null}

            <div className="grid max-w-2xl gap-4 sm:grid-cols-2">
              <Fact label={t('book.format')}>{book.format.toUpperCase()}</Fact>
              <Fact label={t('book.size')}>{fmtBytes(book.size)}</Fact>
              {book.language ? <Fact label={t('book.language')}>{book.language}</Fact> : null}
              {book.publisher ? <Fact label={t('book.publisher')}>{book.publisher}</Fact> : null}
              {book.published ? <Fact label={t('book.published')}>{book.published.slice(0, 10)}</Fact> : null}
              {book.identifier ? <Fact label={t('book.identifier')}>{book.identifier}</Fact> : null}
              <Fact label={t('book.added')}>{fmtDate(book.added_at)}</Fact>
              <Fact label={t('book.file')}>
                <span className="break-all">{book.file_name}</span>
              </Fact>
            </div>

            <Versions
              book={book}
              from={nav.from}
              admin={me.user.is_admin}
              onLink={() => setLinking(true)}
              onDetach={detach}
            />
          </div>
        </div>
      </PageBody>
      {editing ? <EditMetadata book={book} onClose={() => setEditing(false)} onSaved={() => load()} /> : null}
      {linking ? (
        <LinkVersion
          book={book}
          onClose={() => setLinking(false)}
          onLinked={() => {
            setLinking(false)
            load()
          }}
        />
      ) : null}
    </div>
  )
}

/** Writes title/authors/language/date into the book file (EPUB OPF, PDF info + XMP). */
function EditMetadata({ book, onClose, onSaved }: { book: BookDetail; onClose: () => void; onSaved: (b: BookDetail) => void }) {
  const { t } = useTranslation()
  const [title, setTitle] = useState(book.title)
  const [authors, setAuthors] = useState(book.authors.join('\n'))
  const [series, setSeries] = useState(book.series ?? '')
  const [seriesIndex, setSeriesIndex] = useState(book.series_index != null ? String(book.series_index) : '')
  const [language, setLanguage] = useState(book.language ?? '')
  const [published, setPublished] = useState(book.published?.slice(0, 10) ?? '')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const save = async (e: FormEvent) => {
    e.preventDefault()
    setBusy(true)
    setError(null)
    try {
      const fresh = await api.updateMetadata(book.id, {
        title: title.trim(),
        authors: authors.split(/\n|;/).map((a) => a.trim()).filter(Boolean),
        series: series.trim(),
        series_index: series.trim() && seriesIndex.trim() ? Number(seriesIndex.replace(',', '.')) : null,
        language: language.trim(),
        published: published.trim(),
      })
      onSaved({ ...book, ...fresh })
      toast.success(t('book.saved'))
      onClose()
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <form onSubmit={save} className="space-y-4">
          <DialogHeader>
            <DialogTitle>{t('book.edit')}</DialogTitle>
            <DialogDescription>{t('book.editHint')}</DialogDescription>
          </DialogHeader>
          <Field label={t('book.title')} required>
            {(p) => <Input {...p} value={title} maxLength={300} onChange={(e) => setTitle(e.target.value)} required autoFocus />}
          </Field>
          <Field label={t('book.authors')} description={t('book.authorsHint')}>
            {(p) => <Textarea {...p} rows={3} value={authors} onChange={(e) => setAuthors(e.target.value)} />}
          </Field>
          <div className="grid gap-4 sm:grid-cols-[1fr_8rem]">
            <Field label={t('book.series')}>
              {(p) => <Input {...p} value={series} maxLength={200} onChange={(e) => setSeries(e.target.value)} />}
            </Field>
            <Field label={t('book.seriesIndex')}>
              {(p) => (
                <Input {...p} value={seriesIndex} inputMode="decimal" maxLength={8} disabled={!series.trim()} onChange={(e) => setSeriesIndex(e.target.value)} />
              )}
            </Field>
          </div>
          <div className="grid gap-4 sm:grid-cols-2">
            <Field label={t('book.language')} description="tr, en, en-GB…">
              {(p) => <Input {...p} value={language} maxLength={35} onChange={(e) => setLanguage(e.target.value)} />}
            </Field>
            <Field label={t('book.published')} description="YYYY, YYYY-MM, YYYY-MM-DD">
              {(p) => <Input {...p} value={published} maxLength={10} onChange={(e) => setPublished(e.target.value)} />}
            </Field>
          </div>
          {error ? <Alert variant="error">{error}</Alert> : null}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              {t('common.cancel')}
            </Button>
            <Button type="submit" loading={busy}>
              {t('common.save')}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

/** The same work in other formats, editions, translations or languages. */
function Versions({
  book,
  from,
  admin,
  onLink,
  onDetach,
}: {
  book: BookDetail
  from?: string
  admin: boolean
  onLink: () => void
  onDetach: (id: number) => void
}) {
  const { t } = useTranslation()
  if (!book.versions.length && !admin) return null
  return (
    <section className="max-w-2xl space-y-3" aria-labelledby="versions-title">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div>
          <h2 id="versions-title" className="flex items-center gap-2 font-display text-lg font-semibold">
            <Layers className="h-4 w-4" aria-hidden />
            {t('book.versions')}
          </h2>
          <p className="text-xs text-muted-foreground">{t('book.versionsHint')}</p>
        </div>
        {admin ? (
          <div className="flex gap-1">
            <Button variant="outline" size="sm" onClick={onLink}>
              <Link2 className="h-4 w-4" aria-hidden />
              {t('book.linkVersion')}
            </Button>
            {book.versions.length ? (
              <Button variant="ghost" size="sm" onClick={() => onDetach(book.id)}>
                <Unlink className="h-4 w-4" aria-hidden />
                {t('book.detachThis')}
              </Button>
            ) : null}
          </div>
        ) : null}
      </div>
      {book.detached && admin ? <p className="text-xs text-muted-foreground">{t('book.detachedNote')}</p> : null}
      {book.versions.length ? (
        <ul className="divide-y divide-border rounded-lg border border-border">
          {book.versions.map((v) => (
            <VersionRow key={v.id} v={v} from={from} admin={admin} onDetach={onDetach} />
          ))}
        </ul>
      ) : null}
    </section>
  )
}

function VersionRow({ v, from, admin, onDetach }: { v: Book; from?: string; admin: boolean; onDetach: (id: number) => void }) {
  const { t } = useTranslation()
  const facts = [v.language, v.published?.slice(0, 4), v.publisher].filter(Boolean).join(' · ')
  return (
    <li className="flex items-center gap-3 p-3">
      <Link to={`/books/${v.slug}`} state={{ from } satisfies BookNavState} className="flex min-w-0 flex-1 items-center gap-3 hover:underline">
        <BookCover book={v} className="w-10 shrink-0" />
        <div className="min-w-0">
          <p className="line-clamp-1 text-sm font-medium">{v.title}</p>
          <p className="line-clamp-1 text-xs text-muted-foreground">{v.authors.join(', ')}</p>
          <p className="mt-0.5 flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
            <Badge>{v.format.toUpperCase()}</Badge>
            {facts}
          </p>
        </div>
      </Link>
      <span className="w-10 shrink-0 text-right text-xs tabular-nums text-muted-foreground">{v.progress != null ? fmtPercent(v.progress) : null}</span>
      {admin ? (
        <Button variant="ghost" size="sm" onClick={() => onDetach(v.id)} aria-label={`${t('book.detach')}: ${v.title}`}>
          <Unlink className="h-4 w-4" aria-hidden />
          {t('book.detach')}
        </Button>
      ) : null}
    </li>
  )
}

/** Admins: say which book this one is another version of. */
function LinkVersion({ book, onClose, onLinked }: { book: BookDetail; onClose: () => void; onLinked: () => void }) {
  const { t } = useTranslation()
  const [q, setQ] = useState('')
  const [results, setResults] = useState<Book[]>([])
  const [busy, setBusy] = useState(false)
  useEffect(() => {
    const term = q.trim()
    if (term.length < 2) {
      setResults([])
      return
    }
    const timer = setTimeout(() => {
      api.books({ q: term, limit: 20 }).then((r) => setResults(r.items), () => setResults([]))
    }, 200)
    return () => clearTimeout(timer)
  }, [q])
  const known = new Set([book.id, ...book.versions.map((v) => v.id)])
  const link = async (target: Book) => {
    setBusy(true)
    try {
      await api.linkVersion(book.id, target.id)
      toast.success(t('book.linked'))
      onLinked()
    } catch (e) {
      toast.error(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t('book.linkVersion')}</DialogTitle>
          <DialogDescription>{t('book.linkVersionHint')}</DialogDescription>
        </DialogHeader>
        <Input value={q} onChange={(e) => setQ(e.target.value)} placeholder={t('book.linkSearch')} aria-label={t('book.linkSearch')} autoFocus />
        <ul className="max-h-80 divide-y divide-border overflow-y-auto rounded-md border border-border empty:hidden">
          {results
            .filter((r) => !known.has(r.id))
            .map((r) => (
              <li key={r.id} className="flex items-center gap-3 p-2">
                <BookCover book={r} className="w-8 shrink-0" />
                <div className="min-w-0 flex-1">
                  <p className="line-clamp-1 text-sm font-medium">{r.title}</p>
                  <p className="line-clamp-1 text-xs text-muted-foreground">
                    {r.authors.join(', ')} · {r.format.toUpperCase()}
                    {r.language ? ` · ${r.language}` : ''}
                  </p>
                </div>
                <Button size="sm" variant="outline" disabled={busy} onClick={() => link(r)}>
                  {t('book.link')}
                </Button>
              </li>
            ))}
        </ul>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            {t('common.cancel')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
