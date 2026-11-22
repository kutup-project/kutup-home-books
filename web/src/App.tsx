import { createContext, useCallback, useContext, useEffect, useState } from 'react'
import { Navigate, Route, Routes, useNavigate, useParams } from 'react-router-dom'
import { api } from './api'
import { BookPage } from './pages/BookPage'
import { DevicesPage } from './pages/DevicesPage'
import { LibraryPage } from './pages/LibraryPage'
import { LoginPage } from './pages/LoginPage'
import { ReaderPage } from './pages/ReaderPage'
import { SettingsPage } from './pages/SettingsPage'
import type { Me } from './types'
import { BooksShell } from './features/Shell'
import { LoadingPanel } from './ui/components/states'

const SessionContext = createContext<Me | null>(null)

export function useSession(): Me {
  const me = useContext(SessionContext)
  if (!me) throw new Error('useSession outside a signed-in shell')
  return me
}

export function App() {
  const [me, setMe] = useState<Me | null | undefined>(undefined)
  const loadMe = useCallback(() => {
    api.me().then(setMe, () => setMe(null))
  }, [])
  useEffect(loadMe, [loadMe])

  if (me === undefined) return <LoadingPanel label="…" />
  if (me === null) return <LoginPage onSignedIn={loadMe} />
  return (
    <SessionContext.Provider value={me}>
      <Routes>
        {/* the reader takes the whole screen */}
        <Route path="/read/:id" element={<ReaderPage />} />
        <Route path="*" element={<Shell onSignedOut={() => setMe(null)} />} />
      </Routes>
    </SessionContext.Provider>
  )
}

function Shell({ onSignedOut }: { onSignedOut: () => void }) {
  const me = useSession()
  const navigate = useNavigate()
  const signOut = () => {
    void api
      .logout()
      .catch(() => null)
      .then((r) => {
        // a session that began with Kutup sign-in: sign out there too; it sends the browser back
        if (r?.redirect) {
          window.location.href = r.redirect
          return
        }
        navigate('/', { replace: true })
        onSignedOut()
      })
  }
  return (
    <BooksShell user={me.user.username} admin={me.user.is_admin} version={me.version} onSignOut={signOut}>
      <Routes>
        <Route path="/" element={<LibraryPage />} />
        <Route path="/books/:id" element={<BookPage />} />
        <Route path="/devices" element={<DevicesPage />} />
        <Route path="/settings" element={<SettingsPage onSignOut={signOut} />} />
        {/* pages that became filters on the library: old links keep working */}
        <Route path="/reading" element={<Navigate to="/?st=reading" replace />} />
        <Route path="/authors" element={<Navigate to="/" replace />} />
        <Route path="/authors/:id" element={<ToFilter param="au" />} />
        <Route path="/series" element={<Navigate to="/" replace />} />
        <Route path="/series/:name" element={<ToFilter param="se" from="name" />} />
        <Route path="*" element={<Navigate to="/" replace />} />
      </Routes>
    </BooksShell>
  )
}

function ToFilter({ param, from = 'id' }: { param: string; from?: string }) {
  const value = useParams()[from] ?? ''
  return <Navigate to={`/?${new URLSearchParams({ [param]: value }).toString()}`} replace />
}
