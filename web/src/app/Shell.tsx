import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, Outlet, useNavigate, useRouterState } from '@tanstack/react-router'
import { CircleQuestionMark, FileUp, Home, LayoutTemplate, LogOut, Menu, MessageCircle, MessagesSquare, Moon, Search, Sun, UserCog, Users } from 'lucide-react'
import { lazy, type ReactNode, Suspense, useEffect, useState } from 'react'
import { api } from '@/api/client'
import { useMe } from '@/api/me'
import type { Now } from '@/api/types/Now'
import { angka } from '@/lib/format'
import { cx, Skeleton } from '@/ui'
import type { TourMode } from './Tour'

const Tour = lazy(() => import('./Tour'))

export const nowQuery = { queryKey: ['home', 'now'], queryFn: ({ signal }: { signal: AbortSignal }) => api.get<Now>('/home/now', undefined, signal) }

const MENU = [
  { to: '/', label: 'Beranda', icon: Home },
  { to: '/impor', label: 'Impor data customer', icon: FileUp },
  { to: '/customer', label: 'Customer', icon: Users },
  { to: '/whatsapp', label: 'Otomasi WhatsApp', icon: MessageCircle },
  { to: '/chat', label: 'Chat', icon: MessagesSquare },
  { to: '/template', label: 'Template', icon: LayoutTemplate },
  { to: '/pengguna', label: 'Pengguna', icon: UserCog, admin: true },
]

function useTheme() {
  const [dark, setDark] = useState(() => document.documentElement.classList.contains('dark'))
  return [
    dark,
    () => {
      document.documentElement.classList.toggle('dark', !dark)
      try {
        localStorage.setItem('tema', dark ? 'terang' : 'gelap')
      } catch {}
      setDark(!dark)
    },
  ] as const
}

/** Kotak cari customer di header, sama letaknya dengan kotak cari di website. */
function Find() {
  const navigate = useNavigate()
  const loc = useRouterState({ select: (s) => s.location })
  const q = loc.pathname === '/customer' ? ((loc.search as { q?: string }).q ?? '') : ''
  const [text, setText] = useState(q)
  useEffect(() => setText(q), [q])
  return (
    <form
      role="search"
      className="flex h-11 min-w-0 flex-1 rounded-lg border border-(--field) bg-card focus-within:border-brand"
      onSubmit={(e) => {
        e.preventDefault()
        navigate({ to: '/customer', search: { q: text.trim() || undefined } })
      }}
    >
      <Search size={18} className="my-auto ml-3.5 shrink-0 text-muted" />
      <input type="search" aria-label="Cari customer" placeholder="Cari nama atau nomor HP customer" className="min-w-0 flex-1 bg-transparent px-3 outline-none placeholder:text-muted" value={text} onChange={(e) => setText(e.target.value)} />
      <button type="submit" className="-my-px -mr-px rounded-r-lg bg-brand px-5 font-semibold text-(--on-brand) hover:bg-(--brand-hover) sm:px-7">
        Cari
      </button>
    </form>
  )
}

export function Shell() {
  const me = useMe()
  const client = useQueryClient()
  const [dark, toggle] = useTheme()
  const n = useQuery({ ...nowQuery, refetchInterval: 60_000 }).data
  const logout = useMutation({
    mutationFn: () => api.post('/auth/logout'),
    meta: { quiet: true },
    // ['me'] tidak dibuang: Gate sedang mengamatinya, dan layar masuk harus tetap bereaksi setelah ini.
    onSuccess: () => {
      client.setQueryData(['me'], null)
      client.removeQueries({ predicate: (q) => q.queryKey[0] !== 'me' })
    },
  })
  const badge: Record<string, [number, string] | undefined> = { '/whatsapp': [n?.wa.failed ?? 0, 'pesan gagal'], '/chat': [n?.chat_waiting ?? 0, 'chat perlu dibalas'] }
  const [menu, setMenu] = useState(false)
  const [tour, setTour] = useState<TourMode>(me.toured ? undefined : 'hello')
  const href = useRouterState({ select: (x) => x.location.href })
  // Pindah halaman atau Esc menutup menu di HP.
  useEffect(() => setMenu(false), [href])
  useEffect(() => {
    const esc = (e: KeyboardEvent) => e.key === 'Escape' && setMenu(false)
    document.addEventListener('keydown', esc)
    return () => document.removeEventListener('keydown', esc)
  }, [])
  const status = !n ? '' : n.wa_paused ? 'Pengiriman berhenti' : n.wa_enabled ? 'Pengiriman menyala' : 'Pengiriman mati'
  return (
    <div className="min-h-dvh">
      {menu && <div className="fixed inset-0 z-40 bg-[#081e2e]/50 lg:hidden" onClick={() => setMenu(false)} />}
      <aside className={cx('fixed inset-y-0 left-0 z-50 flex w-62 flex-col border-r bg-card transition-transform duration-150 lg:visible lg:translate-x-0', menu ? 'visible' : 'invisible -translate-x-full')}>
        <Link to="/" className="flex h-[68px] shrink-0 items-center gap-2 px-5" aria-label="CRM Clorismen, ke beranda">
          <img src="/logo.png" alt="" className="h-9 w-auto dark:hidden" />
          <img src="/logo-putih.png" alt="" className="hidden h-9 w-auto dark:block" />
          <span className="rounded bg-soft px-1.5 py-0.5 text-[11.5px] font-bold text-brand-ink">CRM</span>
        </Link>
        <nav aria-label="Menu utama" data-tour="menu" className="grid flex-1 content-start gap-1 overflow-y-auto px-3 py-2">
          {MENU.filter((m) => !m.admin || me.role === 'admin').map((m) => (
            <Link key={m.to} to={m.to} className="side-link" activeOptions={{ exact: m.to === '/', includeSearch: false }}>
              <m.icon size={19} strokeWidth={1.9} />
              {m.label}
              {!!badge[m.to]?.[0] && (
                <span className="num ml-auto rounded-full bg-(--bad) px-1.5 text-[11.5px] font-bold text-(--card)" title={`${angka(badge[m.to]![0])} ${badge[m.to]![1]}`}>
                  {angka(badge[m.to]![0])}
                </span>
              )}
            </Link>
          ))}
        </nav>
        {n && (
          <Link to="/whatsapp" className="mx-3 mb-3 block rounded-xl bg-linear-to-br from-(--bar-from) to-(--bar-to) p-4 text-white">
            <span className="flex items-center gap-2 font-semibold">
              <i className={cx('size-2 rounded-full', n.wa_enabled ? 'bg-[#8df0b8]' : 'bg-white/50')} />
              {status}
            </span>
            <span className="num mt-0.5 block text-[13px] text-white/90">
              {angka(n.wa.today)} terkirim hari ini, {angka(n.wa.scheduled)} menunggu
            </span>
          </Link>
        )}
        <div className="flex items-center gap-1 border-t p-3">
          <Link to="/profil" className="flex min-w-0 flex-1 items-center gap-2.5 rounded-lg p-1.5 hover:bg-(--softer)" activeProps={{ className: 'bg-soft' }}>
            <span className="grid size-8 shrink-0 place-items-center rounded-full bg-soft text-[13px] font-bold text-brand-ink">{me.name.slice(0, 1).toUpperCase()}</span>
            <span className="truncate text-[13.5px] font-semibold">{me.name}</span>
          </Link>
          <button type="button" disabled={logout.isPending} onClick={() => logout.mutate()} aria-label="Keluar" title="Keluar" className="grid size-10 place-items-center rounded-lg text-muted hover:bg-(--softer) hover:text-ink">
            <LogOut size={18} />
          </button>
        </div>
      </aside>

      <div className="lg:pl-62">
        <header className="sticky top-0 z-30 flex h-[68px] items-center gap-2 border-b bg-card px-3 sm:gap-3 sm:px-6">
          <button type="button" onClick={() => setMenu(true)} aria-label="Buka menu" data-tour="menu-button" className="grid size-10 shrink-0 place-items-center rounded-lg text-ink hover:bg-soft lg:hidden">
            <Menu size={22} />
          </button>
          <div className="flex min-w-0 max-w-2xl flex-1" data-tour="find">
            <Find />
          </div>
          <button type="button" onClick={() => setTour('help')} aria-label="Panduan" title="Panduan" data-tour="help" className="grid size-10 shrink-0 place-items-center rounded-lg text-muted hover:bg-soft hover:text-ink sm:ml-auto">
            <CircleQuestionMark size={20} />
          </button>
          <button type="button" onClick={toggle} aria-label={dark ? 'Pakai tampilan terang' : 'Pakai tampilan gelap'} className="-ml-1 grid size-10 shrink-0 place-items-center rounded-lg text-muted hover:bg-soft hover:text-ink sm:-ml-2">
            {dark ? <Sun size={20} /> : <Moon size={20} />}
          </button>
          <Link to="/impor" className="btn btn-main h-11 px-5 max-md:hidden">
            Impor data customer
          </Link>
        </header>
        <main className="mx-auto max-w-[1360px] p-4 sm:p-6">
          <Suspense fallback={<Skeleton />}>
            <Outlet />
          </Suspense>
        </main>
      </div>
      {tour && (
        <Suspense>
          <Tour mode={tour} setMode={setTour} />
        </Suspense>
      )}
    </div>
  )
}

/** Judul halaman + tombol di kanannya. */
export const PageTitle = ({ title, note, children }: { title: ReactNode; note?: ReactNode; children?: ReactNode }) => (
  <div className="mb-4 flex flex-wrap items-center justify-between gap-3 sm:mb-5 print:hidden">
    <div className="min-w-0">
      <h1 className="text-[22px]">{title}</h1>
      {note && <p className="text-[13.5px] text-muted">{note}</p>}
    </div>
    {children && <div className="flex flex-wrap items-center gap-2">{children}</div>}
  </div>
)
