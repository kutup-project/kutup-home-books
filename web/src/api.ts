import i18n from './i18n'
import type {
  AppPassword,
  AuthorCount,
  BookDetail,
  BookPage,
  Library,
  Me,
  NewAppPassword,
  Position,
  SeriesCount,
  SortKey,
  UserRow,
  Facets,
} from './types'
import type { AppList } from './ui/components/app-switcher'

export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message)
  }
}

// Server messages (English) -> message keys, so they show in the UI language.
const SERVER_ERRORS: Record<string, string> = {
  'not logged in': 'errors.notLoggedIn',
  'wrong passphrase': 'errors.wrongPassphrase',
  'too many attempts, wait a few minutes': 'errors.tooMany',
  'not found': 'errors.notFound',
  'internal error': 'errors.internal',
  'admins only': 'errors.adminsOnly',
  'username is taken': 'errors.usernameTaken',
  'you cannot delete yourself': 'errors.selfDelete',
  'this user is already linked to a Kutup account': 'kutup.errorAlreadyLinked',
  'that Kutup account is linked to another user': 'kutup.errorInUse',
  'the Kutup sign-in service is not reachable': 'kutup.errorUnavailable',
}

async function request<T>(method: string, path: string, body?: unknown, keepalive = false): Promise<T> {
  const res = await fetch(`/api${path}`, {
    method,
    credentials: 'same-origin',
    keepalive,
    headers: body === undefined ? undefined : { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  if (!res.ok) {
    let msg = `HTTP ${res.status}`
    try {
      const data = (await res.json()) as { error?: string }
      if (data.error) msg = data.error
    } catch {
      // not JSON
    }
    const key = SERVER_ERRORS[msg]
    throw new ApiError(res.status, key ? i18n.t(key) : msg)
  }
  if (res.status === 204 || res.status === 202) return undefined as T
  return (await res.json()) as T
}

export interface ListParams {
  q?: string
  sort?: SortKey
  author?: number
  series?: string
  reading?: boolean
  offset?: number
  limit?: number
  /** filter panel groups: any value within a group, every group must match */
  au?: string[]
  se?: string[]
  fmt?: string[]
  lang?: string[]
  shelf?: string[]
  st?: string[]
}

function query(p: ListParams): string {
  const s = new URLSearchParams()
  for (const [k, v] of Object.entries(p)) {
    if (v === undefined || v === '' || v === false) continue
    if (Array.isArray(v)) v.forEach((x) => s.append(k, String(x)))
    else s.set(k, String(v))
  }
  const q = s.toString()
  return q ? `?${q}` : ''
}

export const api = {
  me: () => request<Me>('GET', '/me'),
  login: (username: string, password: string) => request<void>('POST', '/login', { username, password }),
  /** `redirect`: where to go to sign out at the sign-in provider too (sessions that began there) */
  logout: () => request<{ redirect: string | null }>('POST', '/logout'),
  changePassword: (current: string, next: string) => request<void>('POST', '/me/password', { current, new: next }),

  books: (p: ListParams) => request<BookPage>('GET', `/books${query(p)}`),
  facets: (p: ListParams) => request<Facets>('GET', `/books/facets${query(p)}`),
  /** by address (slug; old slugs and numeric ids still resolve) */
  book: (key: string | number) => request<BookDetail>('GET', `/books/${encodeURIComponent(String(key))}`),
  saveProgress: (id: number, body: { cfi: string | null; fraction: number; spine_index: number | null }, keepalive = false) =>
    request<void>('PUT', `/books/${id}/progress`, { ...body, device: 'web' }, keepalive),
  updateMetadata: (id: number, body: {
    title: string
    authors: string[]
    series: string
    series_index: number | null
    language: string
    published: string
  }) =>
    request<BookDetail>('PUT', `/books/${id}/metadata`, body),
  linkVersion: (id: number, bookId: number) => request<void>('POST', `/books/${id}/versions`, { book_id: bookId }),
  detachVersion: (id: number) => request<void>('DELETE', `/books/${id}/versions`),
  clearProgress: (id: number) => request<void>('DELETE', `/books/${id}/progress`),
  progress: (id: number) => request<Position | null>('GET', `/books/${id}/progress`),
  authors: () => request<AuthorCount[]>('GET', '/authors'),
  series: () => request<SeriesCount[]>('GET', '/series'),
  library: () => request<Library>('GET', '/library'),
  rescan: () => request<void>('POST', '/library/scan'),

  appPasswords: () => request<AppPassword[]>('GET', '/app-passwords'),
  createAppPassword: (name: string) => request<NewAppPassword>('POST', '/app-passwords', { name }),
  deleteAppPassword: (id: number) => request<void>('DELETE', `/app-passwords/${id}`),

  users: () => request<UserRow[]>('GET', '/users'),
  createUser: (username: string, password: string, is_admin: boolean) =>
    request<{ id: number }>('POST', '/users', { username, password, is_admin }),
  deleteUser: (id: number) => request<void>('DELETE', `/users/${id}`),
  /** starts linking the signed-in account to a Kutup account; go to the returned address */
  /** The app switcher's list; empty without a linked Kutup account. */
  apps: () => request<AppList>('GET', '/apps'),
  startKutupLink: () => request<{ url: string }>('POST', '/me/kutup-link'),
  /** admins: link a user to the Kutup account with this subject (its stable ID at the provider) */
  linkUserKutup: (id: number, subject: string) => request<void>('PUT', `/users/${id}/kutup-link`, { subject }),
  unlinkUserKutup: (id: number) => request<void>('DELETE', `/users/${id}/kutup-link`),
}

export const coverUrl = (id: number, updatedAt: number, thumb = true) =>
  `/api/books/${id}/${thumb ? 'thumb' : 'cover'}?v=${updatedAt}`
