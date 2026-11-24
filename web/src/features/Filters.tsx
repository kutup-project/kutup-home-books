import { useId, useMemo, useState } from 'react'
import { useLocation, useSearchParams } from 'react-router-dom'
import { useTranslation } from 'react-i18next'
import { ChevronDown, Filter, X } from 'lucide-react'
import type { ListParams } from '../api'
import type { Facet, Facets } from '../types'
import { languageOf } from '../languages'
import { Button } from '../ui/components/button'
import { Checkbox } from '../ui/components/checkbox'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '../ui/components/dialog'
import { Input } from '../ui/components/input'
import { cn } from '../ui/lib/cn'

/** The filter groups, as they appear in the URL (`?au=3&au=7&fmt=pdf`). */
export const GROUPS = ['st', 'shelf', 'au', 'se', 'fmt', 'lang'] as const
export type GroupKey = (typeof GROUPS)[number]
export type Selection = Record<GroupKey, string[]>

const FACET_OF: Record<GroupKey, Exclude<keyof Facets, 'category_names'>> = {
  st: 'statuses',
  shelf: 'shelves',
  au: 'authors',
  se: 'series',
  fmt: 'formats',
  lang: 'languages',
}

/** The filter selection lives in the URL: back/forward and shared links show the same view. */
export function useSelection(): [Selection, (next: Selection) => void] {
  const [params, setParams] = useSearchParams()
  const selection = useMemo(() => {
    const s = {} as Selection
    for (const g of GROUPS) s[g] = params.getAll(g)
    return s
  }, [params])
  const set = (next: Selection) => {
    const p = new URLSearchParams(params)
    for (const g of GROUPS) {
      p.delete(g)
      for (const v of next[g]) p.append(g, v)
    }
    setParams(p, { replace: true })
  }
  return [selection, set]
}

export function selectionParams(s: Selection): ListParams {
  return { st: s.st, shelf: s.shelf, au: s.au, se: s.se, fmt: s.fmt, lang: s.lang }
}

export function activeCount(s: Selection): number {
  return GROUPS.reduce((n, g) => n + s[g].length, 0)
}

/** Where an author's name on a card leads: the library with that author added to the filter. */
export function useAuthorFilterHref() {
  const location = useLocation()
  return (authorId: number) => {
    const p = location.pathname === '/' ? new URLSearchParams(location.search) : new URLSearchParams()
    if (!p.getAll('au').includes(String(authorId))) p.append('au', String(authorId))
    return `/?${p.toString()}`
  }
}

/** How a filter value reads: languages by name, formats in capitals, categories in the UI language. */
function useLabel(categoryNames?: Record<string, Record<string, string>>) {
  const { t, i18n } = useTranslation()
  const ui = languageOf(i18n.resolvedLanguage)
  const names = useMemo(() => {
    try {
      return new Intl.DisplayNames([ui.intl], { type: 'language' })
    } catch {
      return null
    }
  }, [ui.intl])
  return (g: GroupKey, f: Pick<Facet, 'value' | 'label'>) => {
    if (g === 'fmt') return f.value.toUpperCase()
    if (g === 'st') return t(`filters.status.${f.value}`)
    if (g === 'lang') return f.value ? (names?.of(f.value) ?? f.value) : t('filters.unknownLanguage')
    if (g === 'shelf' && !f.value) return t('filters.noShelf')
    if (g === 'shelf') return categoryNames?.[ui.code]?.[f.value] ?? f.value
    return f.label
  }
}

/** The values of a group: what the server counted, plus chosen values it no longer counts (0). */
const STATUS_ORDER = ['reading', 'unread', 'finished']

function groupValues(g: GroupKey, facets: Facets | null, chosen: string[]): Facet[] {
  const list = facets ? [...facets[FACET_OF[g]]] : []
  for (const v of chosen) if (!list.some((f) => f.value === v)) list.push({ value: v, label: v, count: 0 })
  if (g === 'st') list.sort((a, b) => STATUS_ORDER.indexOf(a.value) - STATUS_ORDER.indexOf(b.value))
  return list
}

/** "Filter" button that opens the panel; its width doesn't change with the count. */
export function FilterButton({ count, onClick }: { count: number; onClick: () => void }) {
  const { t } = useTranslation()
  return (
    <Button variant="outline" onClick={onClick} className="min-w-[7.5rem] justify-between" aria-haspopup="dialog">
      <span className="flex items-center gap-2">
        <Filter className="h-4 w-4" aria-hidden />
        {t('filters.button')}
      </span>
      <span
        className={cn(
          'inline-flex h-5 min-w-5 items-center justify-center rounded-full px-1.5 text-[11px] tabular-nums',
          count ? 'bg-primary text-primary-foreground' : 'invisible',
        )}
        aria-label={t('filters.active', { count })}
      >
        {count}
      </span>
    </Button>
  )
}

/** Chosen values as removable chips; the row's height is reserved even when it is empty. */
export function ActiveFilters({
  selection,
  facets,
  onChange,
}: {
  selection: Selection
  facets: Facets | null
  onChange: (s: Selection) => void
}) {
  const { t } = useTranslation()
  const label = useLabel(facets?.category_names)
  // more than three in a group collapse into one chip, so the row stays one line
  const chips = GROUPS.flatMap((g) =>
    selection[g].length > 3
      ? [{ g, v: null as string | null, text: t('filters.chosen', { count: selection[g].length }) }]
      : selection[g].map((v) => {
          const f = facets?.[FACET_OF[g]].find((x) => x.value === v)
          return { g, v: v as string | null, text: label(g, f ?? { value: v, label: v }) }
        }),
  )
  const remove = (g: GroupKey, v: string | null) =>
    onChange({ ...selection, [g]: v == null ? [] : selection[g].filter((x) => x !== v) })
  return (
    <div className="flex h-8 items-center gap-2 overflow-x-auto" aria-label={t('filters.activeLabel')}>
      {chips.length > 1 ? (
        <Button variant="ghost" size="sm" className="h-7 shrink-0 px-2" onClick={() => onChange(empty())}>
          {t('filters.clearAll')}
        </Button>
      ) : null}
      {chips.map((c) => (
        <span
          key={`${c.g}:${c.v ?? '*'}`}
          className="inline-flex h-7 shrink-0 items-center gap-1 rounded-full border border-border bg-secondary pl-3 pr-1 text-xs"
        >
          <span className="text-muted-foreground">{t(`filters.group.${c.g}`)}:</span>
          <span className="max-w-[14rem] truncate">{c.text}</span>
          <button
            type="button"
            className="ml-0.5 inline-flex h-5 w-5 items-center justify-center rounded-full hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            aria-label={t('filters.remove', { value: c.text })}
            onClick={() => remove(c.g, c.v)}
          >
            <X className="h-3 w-3" aria-hidden />
          </button>
        </span>
      ))}
    </div>
  )
}

export function empty(): Selection {
  return { st: [], shelf: [], au: [], se: [], fmt: [], lang: [] }
}

const SHOWN = 8
/** Groups that can grow long (one value per author / series): shortened, with a search box. */
const LONG: GroupKey[] = ['au', 'se']
const COLLAPSED_KEY = 'kutup-books-filters-collapsed'

function readCollapsed(): GroupKey[] {
  try {
    const v = JSON.parse(localStorage.getItem(COLLAPSED_KEY) ?? '[]')
    return Array.isArray(v) ? v.filter((g): g is GroupKey => (GROUPS as readonly string[]).includes(g)) : []
  } catch {
    return [] // storage blocked or garbage: every group open
  }
}

/** Which groups are folded: remembered in this browser, shared by the column and the sheet. */
function useCollapsed(): [Set<GroupKey>, (g: GroupKey, collapsed: boolean) => void] {
  const [collapsed, setCollapsed] = useState(() => new Set(readCollapsed()))
  const set = (g: GroupKey, c: boolean) => {
    setCollapsed((prev) => {
      const next = new Set(prev)
      if (c) next.add(g)
      else next.delete(g)
      try {
        localStorage.setItem(COLLAPSED_KEY, JSON.stringify([...next]))
      } catch {
        // not remembered; the choice still holds until the page is left
      }
      return next
    })
  }
  return [collapsed, set]
}

/** All groups, one under another: no scroll areas of their own (the page or the sheet scrolls). */
export function FilterGroups({
  selection,
  facets,
  onChange,
}: {
  selection: Selection
  facets: Facets | null
  onChange: (s: Selection) => void
}) {
  const [collapsed, setCollapsed] = useCollapsed()
  return (
    <div className="divide-y divide-border">
      {GROUPS.map((g) => (
        <FilterGroup
          key={g}
          group={g}
          categoryNames={facets?.category_names}
          open={!collapsed.has(g)}
          onOpenChange={(o) => setCollapsed(g, !o)}
          values={groupValues(g, facets, selection[g])}
          chosen={selection[g]}
          onChange={(vals) => onChange({ ...selection, [g]: vals })}
        />
      ))}
    </div>
  )
}

/** Wide screens: filters always beside the books, changes show at once. */
export function FilterSidebar(props: { selection: Selection; facets: Facets | null; onChange: (s: Selection) => void }) {
  const { t } = useTranslation()
  return (
    <aside className="hidden w-72 shrink-0 xl:block" aria-label={t('filters.title')}>
      <div className="mb-1 flex h-8 items-center justify-between">
        <h2 className="text-sm font-semibold">{t('filters.heading')}</h2>
        <Button
          variant="ghost"
          size="sm"
          className={cn('h-7 px-2 text-xs', !activeCount(props.selection) && 'invisible')}
          onClick={() => props.onChange(empty())}
        >
          {t('filters.clearAll')}
        </Button>
      </div>
      <FilterGroups {...props} />
    </aside>
  )
}

/** Narrow screens: a full-screen sheet with one scroll and the result button always in reach. */
export function FilterSheet({
  open,
  onOpenChange,
  selection,
  facets,
  onChange,
  total,
}: {
  open: boolean
  onOpenChange: (o: boolean) => void
  selection: Selection
  facets: Facets | null
  onChange: (s: Selection) => void
  total: number
}) {
  const { t } = useTranslation()
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="inset-0 left-0 top-0 flex h-[100dvh] max-h-none w-full max-w-none translate-x-0 translate-y-0 flex-col gap-0 overflow-hidden rounded-none p-0 sm:inset-y-0 sm:left-auto sm:right-0 sm:w-[28rem] sm:border-l">
        <DialogHeader className="mb-0 border-b border-border px-5 py-4">
          <DialogTitle>{t('filters.title')}</DialogTitle>
          <DialogDescription>{t('filters.hint')}</DialogDescription>
        </DialogHeader>
        <div className="min-h-0 flex-1 overflow-y-auto px-5">
          <FilterGroups selection={selection} facets={facets} onChange={onChange} />
        </div>
        <div className="flex items-center justify-between gap-2 border-t border-border px-5 py-3">
          <Button variant="ghost" onClick={() => onChange(empty())} disabled={!activeCount(selection)}>
            {t('filters.clearAll')}
          </Button>
          <Button onClick={() => onOpenChange(false)}>{t('filters.show', { count: total })}</Button>
        </div>
      </DialogContent>
    </Dialog>
  )
}

function FilterGroup({
  group,
  categoryNames,
  open,
  onOpenChange,
  values,
  chosen,
  onChange,
}: {
  group: GroupKey
  categoryNames?: Record<string, Record<string, string>>
  open: boolean
  onOpenChange: (open: boolean) => void
  values: Facet[]
  chosen: string[]
  onChange: (v: string[]) => void
}) {
  const { t } = useTranslation()
  const label = useLabel(categoryNames)
  const id = useId()
  const [all, setAll] = useState(false)
  const [find, setFind] = useState('')
  const needle = find.trim().toLocaleLowerCase()
  // categories in the order of their names in this language (the server sorts by folder name)
  const ordered = group === 'shelf' ? [...values].sort((a, b) => (a.value ? 1 : 0) - (b.value ? 1 : 0) || label(group, a).localeCompare(label(group, b))) : values
  const matching = needle ? ordered.filter((f) => label(group, f).toLocaleLowerCase().includes(needle)) : ordered
  const set = new Set(chosen)
  // short list: the first values plus anything chosen; the rest opens in place ("show more")
  const long = LONG.includes(group)
  const shown = !long || all || needle ? matching : matching.filter((f, i) => i < SHOWN || set.has(f.value))
  const hidden = matching.length - shown.length
  const toggle = (v: string, on: boolean) => onChange(on ? [...chosen, v] : chosen.filter((x) => x !== v))
  // "select all" takes what the search box matches, keeping earlier choices
  const selectAll = () => onChange([...new Set([...chosen, ...matching.map((f) => f.value)])])
  return (
    <section aria-labelledby={`${id}-h`} className="py-3">
      <div className="flex items-center justify-between gap-2">
        <h3 id={`${id}-h`} className="min-w-0 flex-1">
          <button
            type="button"
            className="flex w-full items-center gap-1.5 rounded-sm text-left text-sm font-semibold focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            aria-expanded={open}
            aria-controls={`${id}-body`}
            onClick={() => onOpenChange(!open)}
          >
            <ChevronDown className={cn('h-4 w-4 shrink-0 transition-transform', !open && '-rotate-90')} aria-hidden />
            {t(`filters.group.${group}`)}
            <span className="font-normal tabular-nums text-muted-foreground">
              {chosen.length ? t('filters.chosen', { count: chosen.length }) : ''}
            </span>
          </button>
        </h3>
        <div className="flex shrink-0 gap-0.5">
          <Button variant="ghost" size="sm" className="h-7 px-2 text-xs" onClick={selectAll} disabled={!matching.length}>
            {t('filters.selectAll')}
          </Button>
          <Button variant="ghost" size="sm" className="h-7 px-2 text-xs" onClick={() => onChange([])} disabled={!chosen.length}>
            {t('filters.clear')}
          </Button>
        </div>
      </div>
      {open ? (
        <div id={`${id}-body`} className="mt-2">
          {long && values.length > SHOWN ? (
            <Input
              className="mb-2 h-8"
              type="search"
              value={find}
              onChange={(e) => setFind(e.target.value)}
              placeholder={t('filters.find', { group: t(`filters.group.${group}`) })}
              aria-label={t('filters.find', { group: t(`filters.group.${group}`) })}
            />
          ) : null}
          <ul className="space-y-0.5">
            {shown.map((f) => {
              const cid = `${id}-${f.value}`
              return (
                <li key={f.value} className="flex items-center gap-2 rounded px-1 py-1 hover:bg-muted">
                  <Checkbox id={cid} checked={set.has(f.value)} onCheckedChange={(c) => toggle(f.value, c === true)} />
                  <label htmlFor={cid} className="min-w-0 flex-1 cursor-pointer truncate text-sm" title={label(group, f)}>
                    {label(group, f)}
                  </label>
                  <span className="w-8 shrink-0 text-right text-xs tabular-nums text-muted-foreground">{f.count}</span>
                </li>
              )
            })}
            {!matching.length ? <li className="px-1 py-1 text-xs text-muted-foreground">{t('filters.none')}</li> : null}
          </ul>
          {long && !needle && (hidden > 0 || all) && matching.length > SHOWN ? (
            <Button variant="link" size="sm" className="mt-1 h-7 px-1 text-xs" onClick={() => setAll(!all)} aria-controls={`${id}-body`}>
              {all ? t('filters.showLess') : t('filters.showMore', { count: hidden })}
            </Button>
          ) : null}
        </div>
      ) : null}
    </section>
  )
}
