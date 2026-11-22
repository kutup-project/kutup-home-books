import { useEffect, useRef, useState, type ReactNode } from 'react'
import { Link, useLocation, useNavigate, useSearchParams } from 'react-router-dom'
import { RefreshCw, Search, Smartphone } from 'lucide-react'
import { toast } from 'sonner'
import { api } from '../api'
import { fmtAgo } from '../format'
import type { Library } from '../types'
import { useTranslation } from 'react-i18next'
import { AppSwitcher } from '../ui/components/app-switcher'
import { BrandLockup, KutupLogo } from '../ui/components/brand'
import { DropdownMenuItem } from '../ui/components/dropdown-menu'
import { Input } from '../ui/components/input'
import { UserMenu } from '../ui/components/user-menu'
import { useAppList } from '../ui/lib/use-app-list'

/**
 * The books app's frame: one top bar and the page. Like Apple Books, Kindle and Kavita the
 * library is the home and the only browsing screen; authors, series and reading state are
 * filters there, and the rarely used pages (devices, settings) live in the account menu.
 */
export function BooksShell({
  user,
  admin,
  version,
  onSignOut,
  children,
}: {
  user: string
  admin: boolean
  version: string
  onSignOut: () => void
  children: ReactNode
}) {
  const { t } = useTranslation()
  const apps = useAppList(api.apps)
  return (
    <div className="flex min-h-svh flex-col bg-background">
      <header className="sticky top-0 z-30 border-b border-border bg-background/95 backdrop-blur-sm">
        <div className="mx-auto flex h-14 max-w-[1600px] items-center gap-3 px-4 md:px-8">
          <Link to="/" className="shrink-0 rounded-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring" aria-label={t('nav.library')}>
            <span className="hidden sm:inline-flex">
              <BrandLockup />
            </span>
            <span className="sm:hidden">
              <KutupLogo size={30} />
            </span>
          </Link>
          <div className="mx-auto w-full max-w-xl">
            <HeaderSearch />
          </div>
          <div className="flex shrink-0 items-center gap-1">
            <AppSwitcher list={apps} />
            <UserMenu name={user} address={t('brand.app')} settingsHref="/settings" onSignOut={onSignOut}>
              {admin ? <ScanItem /> : null}
              <DropdownMenuItem asChild>
                <Link to="/devices">
                  <Smartphone />
                  {t('nav.devices')}
                </Link>
              </DropdownMenuItem>
            </UserMenu>
          </div>
        </div>
      </header>
      <main className="mx-auto w-full min-w-0 max-w-[1600px] flex-1 px-4 py-6 md:px-8">{children}</main>
      <footer className="mx-auto flex w-full max-w-[1600px] flex-wrap gap-x-3 px-4 pb-4 text-xs text-muted-foreground md:px-8">
        <span>kutup-home-books {version}</span>
        <a className="underline-offset-2 hover:underline" href="/THIRD-PARTY-LICENSES.txt" target="_blank" rel="noreferrer">
          {t('shell.thirdPartyLicenses')}
        </a>
      </footer>
    </div>
  )
}

/**
 * The search lives in the URL (`/?q=…`) like the filters: on the library it filters as you
 * type; elsewhere Enter takes you to the library with the search.
 */
function HeaderSearch() {
  const { t } = useTranslation()
  const location = useLocation()
  const navigate = useNavigate()
  const [params, setParams] = useSearchParams()
  const onLibrary = location.pathname === '/'
  const urlQ = onLibrary ? (params.get('q') ?? '') : ''
  const [q, setQ] = useState(urlQ)
  const typing = useRef(false)

  // the URL changed elsewhere (a chip removed, back button): follow it
  useEffect(() => {
    if (!typing.current) setQ(urlQ)
  }, [urlQ])

  useEffect(() => {
    if (!onLibrary || !typing.current) return
    const h = setTimeout(() => {
      const p = new URLSearchParams(params)
      if (q.trim()) p.set('q', q.trim())
      else p.delete('q')
      setParams(p, { replace: true })
      typing.current = false
    }, 250)
    return () => clearTimeout(h)
    // params/setParams change with every URL update; only typing should schedule this
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [q, onLibrary])

  return (
    <form
      role="search"
      onSubmit={(e) => {
        e.preventDefault()
        if (!onLibrary) navigate(q.trim() ? `/?q=${encodeURIComponent(q.trim())}` : '/')
      }}
      className="relative"
    >
      <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" aria-hidden />
      <Input
        className="h-9 rounded-full pl-9"
        type="search"
        placeholder={t('library.search')}
        aria-label={t('library.search')}
        value={q}
        onChange={(e) => {
          typing.current = true
          setQ(e.target.value)
        }}
      />
    </form>
  )
}

/** Admins: rescan the library now; when it last ran (rarely needed: it runs on its own). */
function ScanItem() {
  const { t } = useTranslation()
  const [lib, setLib] = useState<Library | null>(null)
  useEffect(() => {
    api.library().then(setLib, () => undefined)
  }, [])
  const errors = lib?.last_scan?.errors.length ?? 0
  const rescan = async () => {
    try {
      await api.rescan()
      toast.success(t('library.scanQueued'))
    } catch (e) {
      toast.error(e instanceof Error ? e.message : String(e))
    }
  }
  return (
    <DropdownMenuItem onSelect={rescan} disabled={lib?.scanning}>
      <RefreshCw />
      <span className="flex flex-col">
        <span>{lib?.scanning ? t('library.scanning') : t('library.rescan')}</span>
        <span className="text-xs text-muted-foreground" title={lib?.last_scan?.errors.join('\n')}>
          {lib?.last_scan ? t('library.lastScanAgo', { ago: fmtAgo(lib.last_scan.finished_at) }) : '\u00a0'}
          {errors ? ` · ${t('library.scanErrors', { count: errors })}` : ''}
        </span>
      </span>
    </DropdownMenuItem>
  )
}
