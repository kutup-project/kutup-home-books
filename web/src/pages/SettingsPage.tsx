import { useCallback, useEffect, useState, type FormEvent } from 'react'
import { KeyRound, Trash2, Unlink, UserPlus } from 'lucide-react'
import { toast } from 'sonner'
import { useTranslation } from 'react-i18next'
import { useSession } from '../App'
import { api } from '../api'
import { fmtBytes, fmtTime } from '../format'
import type { Library, UserRow } from '../types'
import { Badge } from '../ui/components/badge'
import { Checkbox } from '../ui/components/checkbox'
import { Input } from '../ui/components/input'
import { Label } from '../ui/components/label'
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '../ui/components/alert-dialog'
import { Alert } from '../ui/components/alert'
import { Button } from '../ui/components/button'
import { Card, CardContent } from '../ui/components/card'
import { Field } from '../ui/components/field'
import { PageBody, PageHeader, Section } from '../ui/components/page'
import { PasswordInput } from '../ui/components/password-input'
import { LocaleToggle } from '../ui/components/locale-toggle'
import { ThemeToggle } from '../ui/components/theme-toggle'

export function SettingsPage({ onSignOut }: { onSignOut: () => void }) {
  const me = useSession()
  const { t } = useTranslation()
  const [current, setCurrent] = useState('')
  const [next, setNext] = useState('')
  const [again, setAgain] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  const mismatch = again.length > 0 && next !== again

  const changePassword = async (e: FormEvent) => {
    e.preventDefault()
    if (next !== again) return
    setBusy(true)
    setError(null)
    try {
      await api.changePassword(current, next)
      setCurrent('')
      setNext('')
      setAgain('')
      toast.success(t('settings.changed'))
    } catch (err) {
      setError(err instanceof Error ? err.message : t('settings.changeFailed'))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="px-4 py-6 md:px-8 md:py-8">
      <PageBody width="prose">
        <PageHeader
          title={t('settings.title')}
          description={t('settings.signedInAs', { name: me.user.username })}
        />

        <Section title={t('settings.appearance')} description={t('settings.appearanceDescription')}>
          <ThemeToggle onChrome={false} />
        </Section>

        <Section title={t('settings.language')} description={t('settings.languageDescription')}>
          <LocaleToggle onChrome={false} />
        </Section>

        <Section title={t('settings.passphrase')} description={t('settings.passphraseDescription')}>
          <Card>
            <CardContent className="pt-5">
              <form className="max-w-sm space-y-4" onSubmit={changePassword}>
                <Field label={t('settings.current')} required>
                  {(p) => (
                    <PasswordInput
                      {...p}
                      autoComplete="current-password"
                      value={current}
                      onChange={(e) => setCurrent(e.target.value)}
                      required
                    />
                  )}
                </Field>
                <Field label={t('settings.new')} required>
                  {(p) => (
                    <PasswordInput
                      {...p}
                      autoComplete="new-password"
                      minLength={12}
                      value={next}
                      onChange={(e) => setNext(e.target.value)}
                      required
                    />
                  )}
                </Field>
                <Field label={t('settings.again')} required error={mismatch ? t('settings.mismatch') : undefined}>
                  {(p) => (
                    <PasswordInput
                      {...p}
                      autoComplete="new-password"
                      minLength={12}
                      value={again}
                      onChange={(e) => setAgain(e.target.value)}
                      required
                    />
                  )}
                </Field>
                {error ? <Alert variant="error">{error}</Alert> : null}
                <Button type="submit" disabled={busy || mismatch}>
                  {t('settings.change')}
                </Button>
              </form>
            </CardContent>
          </Card>
        </Section>

        {me.kutup ? <KutupSection label={me.kutup.label} linked={me.kutup.linked} /> : null}

        <LibrarySection />

        {me.user.is_admin ? <UsersSection selfId={me.user.id} /> : null}

        <Section title={t('settings.session')}>
          <Button variant="outline" onClick={onSignOut}>
            {t('shell.signOut')}
          </Button>
        </Section>
      </PageBody>
    </div>
  )
}

/** Linking this account to a Kutup account ("Sign in with Kutup"); the result comes back as `?kutup_link=`. */
function KutupSection({ label, linked }: { label: string; linked: boolean }) {
  const { t } = useTranslation()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    const url = new URL(window.location.href)
    const outcome = url.searchParams.get('kutup_link')
    if (!outcome) return
    url.searchParams.delete('kutup_link')
    window.history.replaceState(null, '', url.pathname + url.search)
    if (outcome === 'linked') toast.success(t('settings.kutupLink_linked'))
    else setError(t(`settings.kutupLink_${outcome}`, { defaultValue: t('settings.kutupLink_failed') }))
  }, [t])
  const link = async () => {
    setBusy(true)
    setError(null)
    try {
      const { url } = await api.startKutupLink()
      window.location.href = url
    } catch (err) {
      setError(err instanceof Error ? err.message : t('settings.kutupLink_failed'))
      setBusy(false)
    }
  }
  return (
    <Section title={t('settings.kutup', { name: label })} description={t('settings.kutupDescription', { name: label })}>
      <p className="text-sm">{linked ? t('settings.kutupLinked', { name: label }) : t('settings.kutupNotLinked')}</p>
      {error ? <Alert variant="error">{error}</Alert> : null}
      {linked ? null : (
        <Button variant="outline" onClick={link} disabled={busy}>
          <KeyRound className="h-4 w-4" aria-hidden />
          {t('settings.kutupLink', { name: label })}
        </Button>
      )}
    </Section>
  )
}

function LibrarySection() {
  const { t } = useTranslation()
  const [lib, setLib] = useState<Library | null>(null)
  useEffect(() => {
    api.library().then(setLib, () => undefined)
  }, [])
  if (!lib) return null
  const s = lib.stats
  return (
    <Section title={t('settings.library')} description={t('settings.libraryDescription', { secs: lib.scan_interval_secs })}>
      <p className="text-sm">
        {t('settings.stats', { books: s.books, authors: s.authors, series: s.series, size: fmtBytes(s.bytes) })}
      </p>
      {lib.last_scan?.errors.length ? (
        <Alert variant="warn">
          <ul className="space-y-1">
            {lib.last_scan.errors.slice(0, 20).map((e) => (
              <li key={e} className="break-all font-mono text-xs">
                {e}
              </li>
            ))}
          </ul>
        </Alert>
      ) : null}
    </Section>
  )
}

function UsersSection({ selfId }: { selfId: number }) {
  const { t } = useTranslation()
  const [users, setUsers] = useState<UserRow[]>([])
  const [username, setUsername] = useState('')
  const [password, setPassword] = useState('')
  const [admin, setAdmin] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [deleting, setDeleting] = useState<UserRow | null>(null)
  const load = useCallback(() => {
    api.users().then(setUsers, () => undefined)
  }, [])
  useEffect(load, [load])

  const create = async (e: FormEvent) => {
    e.preventDefault()
    setBusy(true)
    setError(null)
    try {
      await api.createUser(username.trim(), password, admin)
      setUsername('')
      setPassword('')
      setAdmin(false)
      toast.success(t('settings.userCreated'))
      load()
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setBusy(false)
    }
  }
  const remove = async () => {
    if (!deleting) return
    try {
      await api.deleteUser(deleting.id)
      setDeleting(null)
      load()
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err))
    }
  }

  const unlink = async (u: UserRow) => {
    try {
      await api.unlinkUserKutup(u.id)
      toast.success(t('settings.kutupUnlinked'))
      load()
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err))
    }
  }

  return (
    <Section title={t('settings.users')} description={t('settings.usersDescription')}>
      <Card>
        <ul className="divide-y divide-border">
          {users.map((u) => (
            <li key={u.id} className="flex items-center gap-3 px-4 py-3">
              <div className="min-w-0 flex-1">
                <p className="truncate font-medium">
                  {u.username} {u.is_admin ? <Badge className="ml-1">{t('settings.admin')}</Badge> : null}
                  {u.kutup_linked ? <Badge className="ml-1">{t('settings.kutupBadge')}</Badge> : null}
                </p>
                <p className="text-xs text-muted-foreground">{fmtTime(u.last_login_at)}</p>
              </div>
              {/* fixed slots: the buttons stay in their columns whichever of them a row has */}
              <div className="flex size-9 shrink-0 items-center justify-center">
                {u.kutup_linked ? (
                  <Button variant="ghost" size="icon" aria-label={t('settings.kutupUnlink', { name: u.username })} title={t('settings.kutupUnlink', { name: u.username })} onClick={() => unlink(u)}>
                    <Unlink className="h-4 w-4" aria-hidden />
                  </Button>
                ) : null}
              </div>
              <div className="flex size-9 shrink-0 items-center justify-center">
                {u.id !== selfId ? (
                  <Button variant="ghost" size="icon" aria-label={t('common.delete')} onClick={() => setDeleting(u)}>
                    <Trash2 className="h-4 w-4" aria-hidden />
                  </Button>
                ) : null}
              </div>
            </li>
          ))}
        </ul>
        <CardContent className="border-t border-border pt-5">
          <form className="max-w-sm space-y-4" onSubmit={create}>
            <Field label={t('login.username')} required>
              {(p) => <Input {...p} autoComplete="off" autoCapitalize="none" value={username} onChange={(e) => setUsername(e.target.value)} required />}
            </Field>
            <Field label={t('settings.new')} required>
              {(p) => <PasswordInput {...p} autoComplete="new-password" minLength={12} value={password} onChange={(e) => setPassword(e.target.value)} required />}
            </Field>
            <div className="flex items-center gap-2">
              <Checkbox id="new-admin" checked={admin} onCheckedChange={(v) => setAdmin(v === true)} />
              <Label htmlFor="new-admin">{t('settings.makeAdmin')}</Label>
            </div>
            {error ? <Alert variant="error">{error}</Alert> : null}
            <Button type="submit" loading={busy}>
              <UserPlus className="h-4 w-4" aria-hidden />
              {t('settings.newUser')}
            </Button>
          </form>
        </CardContent>
      </Card>
      <AlertDialog open={deleting !== null} onOpenChange={(o) => !o && setDeleting(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('settings.deleteUser', { name: deleting?.username ?? '' })}</AlertDialogTitle>
            <AlertDialogDescription>{t('settings.deleteUserDescription')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <Button variant="destructive" onClick={remove}>
              {t('common.delete')}
            </Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Section>
  )
}
