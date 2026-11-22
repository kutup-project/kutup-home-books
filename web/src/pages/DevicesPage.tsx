import { useCallback, useEffect, useState, type FormEvent } from 'react'
import { Copy, KeyRound, Plus, Trash2 } from 'lucide-react'
import { toast } from 'sonner'
import { useTranslation } from 'react-i18next'
import { useSession } from '../App'
import { api } from '../api'
import { fmtTime } from '../format'
import type { AppPassword, NewAppPassword } from '../types'
import { Alert } from '../ui/components/alert'
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '../ui/components/alert-dialog'
import { Button } from '../ui/components/button'
import { Card, CardContent } from '../ui/components/card'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../ui/components/dialog'
import { Field } from '../ui/components/field'
import { Input } from '../ui/components/input'
import { PageBody, PageHeader, Section } from '../ui/components/page'
import { LoadingPanel } from '../ui/components/states'
import { copyText } from '../ui/lib/clipboard'

function CopyRow({ label, value }: { label: string; value: string }) {
  const { t } = useTranslation()
  return (
    <div className="space-y-1">
      <p className="text-xs font-medium text-muted-foreground">{label}</p>
      <div className="flex items-center gap-2">
        <code className="min-w-0 flex-1 truncate rounded-md border border-border bg-muted px-3 py-2 font-mono text-sm">{value}</code>
        <Button
          variant="outline"
          size="icon"
          aria-label={t('common.copy')}
          title={t('common.copy')}
          onClick={() => void copyText(value).then(() => toast.success(t('common.copied')))}
        >
          <Copy className="h-4 w-4" aria-hidden />
        </Button>
      </div>
    </div>
  )
}

export function DevicesPage() {
  const me = useSession()
  const { t } = useTranslation()
  const [rows, setRows] = useState<AppPassword[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [creating, setCreating] = useState(false)
  const [name, setName] = useState('')
  const [busy, setBusy] = useState(false)
  const [created, setCreated] = useState<NewAppPassword | null>(null)
  const [revoking, setRevoking] = useState<AppPassword | null>(null)

  const load = useCallback(() => {
    api.appPasswords().then(setRows, (e: Error) => setError(e.message))
  }, [])
  useEffect(load, [load])

  const create = async (e: FormEvent) => {
    e.preventDefault()
    setBusy(true)
    try {
      const r = await api.createAppPassword(name.trim())
      setCreating(false)
      setName('')
      setCreated(r)
      load()
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err))
    } finally {
      setBusy(false)
    }
  }

  const revoke = async () => {
    if (!revoking) return
    try {
      await api.deleteAppPassword(revoking.id)
      toast.success(t('devices.revoked'))
      setRevoking(null)
      load()
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err))
    }
  }

  return (
    <div className="px-4 py-6 md:px-8 md:py-8">
      <PageBody width="prose">
        <PageHeader
          title={t('devices.title')}
          description={t('devices.description')}
          actions={
            <Button onClick={() => setCreating(true)}>
              <Plus className="h-4 w-4" aria-hidden />
              {t('devices.create')}
            </Button>
          }
        />

        {error ? <Alert variant="error">{error}</Alert> : null}
        {rows === null ? (
          error ? null : <LoadingPanel label={t('common.loading')} />
        ) : rows.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t('devices.empty')}</p>
        ) : (
          <Card>
            <ul className="divide-y divide-border">
              {rows.map((r) => (
                <li key={r.id} className="flex items-center gap-3 px-4 py-3">
                  <KeyRound className="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden />
                  <div className="min-w-0 flex-1">
                    <p className="truncate font-medium">{r.name}</p>
                    <p className="text-xs text-muted-foreground">
                      ••••{r.hint} · {r.last_used_at ? t('devices.lastUsed', { time: fmtTime(r.last_used_at) }) : t('devices.neverUsed')}
                    </p>
                  </div>
                  <Button variant="ghost" size="sm" onClick={() => setRevoking(r)}>
                    <Trash2 className="h-4 w-4" aria-hidden />
                    {t('devices.revoke')}
                  </Button>
                </li>
              ))}
            </ul>
          </Card>
        )}

        <Section title={t('devices.opdsTitle')} description={t('devices.opdsDescription')}>
          <Card>
            <CardContent className="space-y-3 pt-5">
              <CopyRow label={t('devices.address')} value={me.opds_url} />
              <CopyRow label={t('devices.username')} value={me.user.username} />
            </CardContent>
          </Card>
        </Section>

        <Section title={t('devices.kosyncTitle')} description={t('devices.kosyncDescription')}>
          <Card>
            <CardContent className="space-y-3 pt-5">
              <CopyRow label={t('devices.address')} value={me.kosync_url} />
              <CopyRow label={t('devices.username')} value={me.user.username} />
            </CardContent>
          </Card>
        </Section>
      </PageBody>

      <Dialog open={creating} onOpenChange={setCreating}>
        <DialogContent>
          <form onSubmit={create} className="space-y-4">
            <DialogHeader>
              <DialogTitle>{t('devices.create')}</DialogTitle>
            </DialogHeader>
            <Field label={t('devices.name')} required>
              {(p) => (
                <Input {...p} value={name} maxLength={60} placeholder={t('devices.namePlaceholder')} onChange={(e) => setName(e.target.value)} required autoFocus />
              )}
            </Field>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setCreating(false)}>
                {t('common.cancel')}
              </Button>
              <Button type="submit" loading={busy} disabled={!name.trim()}>
                {t('devices.createSubmit')}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      <Dialog open={created !== null} onOpenChange={(o) => !o && setCreated(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t('devices.created', { name: created?.name ?? '' })}</DialogTitle>
            <DialogDescription>{t('devices.createdHint')}</DialogDescription>
          </DialogHeader>
          {created ? (
            <div className="space-y-3">
              <CopyRow label={t('devices.username')} value={created.username} />
              <CopyRow label={t('devices.password')} value={created.password} />
            </div>
          ) : null}
          <DialogFooter>
            <Button onClick={() => setCreated(null)}>{t('common.close')}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <AlertDialog open={revoking !== null} onOpenChange={(o) => !o && setRevoking(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('devices.revokeTitle', { name: revoking?.name ?? '' })}</AlertDialogTitle>
            <AlertDialogDescription>{t('devices.revokeDescription')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <Button variant="destructive" onClick={revoke}>
              {t('devices.revoke')}
            </Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  )
}
