export interface User {
  id: number
  username: string
  is_admin: boolean
}

export interface Me {
  user: User
  version: string
  opds_url: string
  kosync_url: string
  /** "Sign in with Kutup", when the server has it: its name, and whether this account is linked */
  kutup: { label: string; linked: boolean } | null
}

export interface Book {
  id: number
  uuid: string
  /** the book's address: /books/<slug> */
  slug: string
  title: string
  authors: string[]
  author_ids: number[]
  series: string | null
  series_index: number | null
  format: 'epub' | 'pdf' | 'cbz'
  size: number
  language: string | null
  publisher: string | null
  published: string | null
  identifier: string | null
  subjects: string[]
  description: string | null
  has_cover: boolean
  spine_count: number | null
  file_name: string
  added_at: number
  updated_at: number
  progress: number | null
  read_at: number | null
  /** other versions of the same work (formats, editions, translations) */
  version_count: number
}

export interface Position {
  cfi: string | null
  fraction: number
  spine_index: number | null
  source: 'web' | 'kosync'
  device: string | null
  updated_at: number
}

export interface BookDetail extends Book {
  position: Position | null
  download_url: string
  versions: Book[]
  /** kept apart from its automatic group by an admin */
  detached: boolean
}

export interface Facet {
  value: string
  label: string
  count: number
}

export interface Facets {
  shelves: Facet[]
  authors: Facet[]
  series: Facet[]
  formats: Facet[]
  languages: Facet[]
  statuses: Facet[]
  /** category (top folder) → its name, per interface language (server config) */
  category_names?: Record<string, Record<string, string>>
}

export interface BookPage {
  total: number
  items: Book[]
}

export type SortKey = 'recent' | 'title' | 'author' | 'series' | 'read'

export interface AuthorCount {
  id: number
  name: string
  books: number
}

export interface SeriesCount {
  name: string
  books: number
}

export interface ScanReport {
  added: number
  updated: number
  moved: number
  missing: number
  errors: string[]
  duration_ms: number
  finished_at: number
}

export interface Library {
  stats: { books: number; authors: number; series: number; bytes: number }
  scanning: boolean
  last_scan: ScanReport | null
  scan_interval_secs: number
}

export interface AppPassword {
  id: number
  name: string
  hint: string
  created_at: number
  last_used_at: number | null
}

export interface NewAppPassword {
  id: number
  name: string
  password: string
  username: string
}

export interface UserRow extends User {
  kutup_linked: boolean
  disabled: boolean
  created_at: number
  last_login_at: number | null
}
