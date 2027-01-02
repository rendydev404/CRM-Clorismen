import { keepPreviousData, useMutation, useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { ArrowLeft, ArrowUp, Bot, BotOff, Check, CheckCheck, CircleAlert, ContactRound, LoaderCircle, SlidersHorizontal } from 'lucide-react'
import { Fragment, lazy, type ReactNode, Suspense, useState } from 'react'
import { toast } from 'sonner'
import { api } from '@/api/client'
import { useMe } from '@/api/me'
import type { ChatMessage } from '@/api/types/ChatMessage'
import type { ChatPage } from '@/api/types/ChatPage'
import type { ChatRow } from '@/api/types/ChatRow'
import type { ChatThread } from '@/api/types/ChatThread'
import { angka, isoDate, jam, rp, tgl, tglJam, tglPendek, today } from '@/lib/format'
import { useLive } from '@/lib/live'
import { chatRoute } from '@/router'
import { Button, cx, Empty, ErrorBox } from '@/ui'
import { Logo, SHOP } from '@/ui/Logo'
import { Search } from '@/ui/Search'
import { Card, Info } from './ChatCard'
import { Media } from './ChatMedia'

/** Dimuat hanya saat aturan sebuah kontak dibuka. */
const ContactForm = lazy(() => import('./Contacts').then((m) => ({ default: m.ContactForm })))
/** Dimuat hanya saat admin membukanya. */
const MarketAi = lazy(() => import('./MarketAi'))

/** Pesan baru dikabari server saat itu juga. Bertanya berkala hanya cadangan, dan baru sering bila sambungannya putus. */
const useEvery = () => (useLive() ? 60_000 : 5_000)
const WHO: Record<string, string> = { ai: 'AI', admin: 'Admin', crm: 'Pesan otomatis' }
const TABS = [undefined, 'whatsapp', 'shopee', 'tiktok'] as const

export default function Chat() {
  const s = chatRoute.useSearch()
  const go = chatRoute.useNavigate()
  const admin = useMe().role === 'admin'
  const [limit, setLimit] = useState(30)
  const [ai, setAi] = useState(false)
  const every = useEvery()
  const q = useQuery({
    queryKey: ['chats', s.shop, s.q, s.waiting, limit],
    queryFn: ({ signal }) => api.get<ChatPage>('/chats', { shop: s.shop, q: s.q, waiting: s.waiting, limit }, signal),
    refetchInterval: every,
    placeholderData: keepPreviousData,
  })
  const d = q.data
  return (
    <div className="chat grid h-[calc(100dvh-68px-var(--dock))] min-h-96 overflow-hidden bg-card lg:grid-cols-[23rem_1fr]">
      <section aria-label="Daftar chat" data-tour="chat-list" className={cx('flex min-h-0 min-w-0 flex-col lg:border-r', !!s.id && 'max-lg:hidden')}>
        <div className="flex items-center gap-1 pt-4 pr-3 pl-5">
          <h1 className="flex-1 text-[22px] tracking-[-0.02em]">Chat</h1>
          {admin && (
            <button type="button" className="icon-btn" title="Pengaturan AI" aria-label="Pengaturan AI" onClick={() => setAi(true)}>
              <Bot size={20} strokeWidth={1.8} />
            </button>
          )}
          <Link to="/chat/kontak" className="icon-btn" title="Kontak" aria-label="Kontak">
            <ContactRound size={20} strokeWidth={1.8} />
          </Link>
          {ai && (
            <Suspense>
              <MarketAi onClose={() => setAi(false)} />
            </Suspense>
          )}
        </div>
        <div className="chat-find flex gap-2 px-4 pt-3">
          <Search full value={s.q} label="Cari chat" onChange={(v) => go({ search: { ...s, q: v }, replace: true })} />
          <Link to="/chat" search={{ ...s, waiting: s.waiting ? undefined : true }} className="wait-tab" data-on={!!s.waiting} aria-current={s.waiting ? 'true' : undefined}>
            {!!d?.waiting && <span className="dot" />} Perlu dibalas {d && <span className="num">{angka(d.waiting)}</span>}
          </Link>
        </div>
        <nav aria-label="Kanal chat" className="mt-2 flex justify-between border-b px-5">
          {TABS.map((shop) => (
            <Link key={shop ?? 'semua'} to="/chat" search={{ ...s, shop, id: undefined }} className="shop-tab" data-on={s.shop === shop} aria-current={s.shop === shop ? 'page' : undefined}>
              {shop && <Logo shop={shop} size={16} />}
              {shop ? SHOP[shop] : 'Semua'}
            </Link>
          ))}
        </nav>
        {s.waiting && (
          <p className="flex items-center justify-between gap-3 px-5 pt-3 text-[12.5px] text-muted">
            Hanya yang perlu dibalas
            <Link to="/chat" search={{ ...s, waiting: undefined }} className="link">
              Tampilkan semua
            </Link>
          </p>
        )}
        {d?.problem && (
          <p role="alert" className="bg-(--warn-soft) px-4 py-2.5 text-[13px] text-warn">
            {d.problem} Yang tampil adalah chat yang sudah tersimpan.
          </p>
        )}
        <div className="chat-scroll min-h-0 flex-1 overflow-y-auto">
          {q.isError && !d ? (
            <ErrorBox error={q.error} retry={() => q.refetch()} />
          ) : !d ? (
            <ListSkeleton />
          ) : d.rows.length === 0 ? (
            !d.connected && s.shop && s.shop !== 'whatsapp' ? (
              <Empty title={`Chat ${SHOP[s.shop]} belum tersambung`}>Sambungan ke ERP belum dipasang di server, jadi chatnya belum bisa ditarik.</Empty>
            ) : !d.connected ? (
              <Empty title="Belum tersambung ke ChatGerCep">Kunci ChatGerCep belum dipasang di server, jadi chat belum bisa diambil.</Empty>
            ) : s.q ? (
              <Empty title="Tidak ada yang cocok" />
            ) : s.waiting ? (
              <Empty title="Semua sudah dibalas">Chat yang belum dijawab AI maupun admin muncul di sini.</Empty>
            ) : s.shop && s.shop !== 'whatsapp' ? (
              <Empty title={`Belum ada chat ${SHOP[s.shop]}`}>Chat muncul di sini begitu pembeli mengirim pesan setelah AI-nya dinyalakan.</Empty>
            ) : (
              <Empty title="Belum ada chat">Pesan otomatis yang terkirim dan balasan customer muncul di sini.</Empty>
            )
          ) : (
            <ul className="grid grid-cols-1 gap-0.5 p-2">
              {d.rows.map((r) => (
                <li key={r.id}>
                  <Link to="/chat" search={{ ...s, id: r.id }} className="chat-row" aria-current={r.id === s.id ? 'true' : undefined}>
                    <Avatar name={r.name} shop={r.shop} photo={r.avatar} />
                    <span className="min-w-0 flex-1">
                      <span className="flex items-baseline gap-2">
                        <span className="truncate text-[14px] font-semibold">{r.name}</span>
                        {r.shop === 'tiktok2' && <span className="shrink-0 text-[12px] text-muted">Toko 2</span>}
                        <time className={cx('num ml-auto shrink-0 text-[12px]', r.waiting ? 'font-semibold text-warn' : 'text-muted')}>{when(r.last_at)}</time>
                      </span>
                      <span className="mt-0.5 flex items-center gap-1.5 text-[13px] text-muted">
                        <Tick status={r.last_status} bare />
                        <span className={cx('min-w-0 flex-1 truncate', r.waiting && 'font-medium text-ink')}>
                          {WHO[r.last_by] && `${WHO[r.last_by]}: `}
                          {r.snippet.replace(r.id < 0 ? /^\[([^\]]+)\]/ : /^\[(Lampiran media|Foto|Stiker|Video|Dokumen|Pesan suara)\]/, '$1')}
                        </span>
                        {r.waiting ? <span className="dot" role="img" aria-label="Perlu dibalas" title="Perlu dibalas" /> : (r.ai_silent || r.ai !== 'on') && <Quiet text={r.ai_silent ? 'Tanpa AI' : r.id < 0 ? 'Ditangani admin' : 'AI dijeda'} />}
                      </span>
                    </span>
                  </Link>
                </li>
              ))}
              {d.more && (
                <li className="p-3 text-center">
                  <Button small busy={q.isPlaceholderData} onClick={() => setLimit(limit + 60)}>
                    Tampilkan lebih banyak
                  </Button>
                </li>
              )}
            </ul>
          )}
        </div>
      </section>
      {s.id ? (
        <Thread key={s.id} id={s.id} />
      ) : (
        <div data-tour="chat-room" className="grid place-items-center bg-(--chat-bg) p-6 text-center text-muted max-lg:hidden">
          <p>Pilih satu chat untuk membaca percakapannya.</p>
        </div>
      )}
    </div>
  )
}

/** Foto profilnya, atau huruf pertama nama bila tidak ada (juga selama fotonya dimuat). Logo kanalnya di sudut. */
function Avatar({ name, shop, photo, small }: { name: string; shop: string; photo: string | null; small?: boolean }) {
  const [broken, setBroken] = useState<string | null>(null)
  return (
    <span className="relative shrink-0">
      <span aria-hidden className={cx('relative grid place-items-center overflow-hidden rounded-[13px] bg-(--plain-soft) font-semibold text-muted', small ? 'size-10 text-[15px]' : 'size-11 text-[16px]')}>
        {(name.match(/[\p{L}\d]/u)?.[0] ?? '?').toUpperCase()}
        {photo && photo !== broken && <img src={photo} alt="" width={96} height={96} loading="lazy" decoding="async" onError={() => setBroken(photo)} className="absolute inset-0 size-full object-cover" />}
      </span>
      <span className="avatar-logo">
        <Logo shop={shop} size={13} label />
      </span>
    </span>
  )
}
const Quiet = ({ text }: { text: string }) => (
  <span title={text} className="shrink-0">
    <BotOff size={15} strokeWidth={1.8} role="img" aria-label={text} />
  </span>
)
const ListSkeleton = () => (
  <div role="status" aria-label="Memuat" className="grid gap-5 p-5">
    {[70, 45, 60, 52, 66, 40].map((w) => (
      <div key={w} className="flex items-center gap-3">
        <span className="skel size-11 rounded-[13px]" />
        <span className="grid flex-1 gap-2">
          <span className="skel h-3.5" style={{ width: `${w}%` }} />
          <span className="skel h-3" style={{ width: `${w + 22}%` }} />
        </span>
      </div>
    ))}
  </div>
)
const ThreadSkeleton = () => (
  <div role="status" aria-label="Memuat" className="mx-auto grid max-w-[54rem] gap-3 p-6">
    {[38, 52, 30, 60, 44].map((w, i) => (
      <span key={w} className={cx('skel h-11 rounded-[18px]', i % 2 === 1 && 'justify-self-end')} style={{ width: `${w}%` }} />
    ))}
  </div>
)

/** Tanda seperti di WhatsApp: satu centang terkirim, dua centang sampai, dua centang biru dibaca. */
const TICK: Record<string, [typeof Check, string, string]> = {
  sent: [Check, 'Terkirim', ''],
  delivered: [CheckCheck, 'Sampai', ''],
  read: [CheckCheck, 'Dibaca', 'text-brand-ink'],
  failed: [CircleAlert, 'Gagal', 'text-bad'],
}
function Tick({ status, bare }: { status: string | null; bare?: boolean }) {
  const t = TICK[status ?? '']
  if (!t) return null
  const [Icon, label, color] = t
  return (
    <span className={cx('inline-flex shrink-0 items-center gap-1', color)} title={bare ? label : undefined}>
      <Icon size={15} strokeWidth={2.1} role={bare ? 'img' : undefined} aria-label={bare ? label : undefined} aria-hidden={bare ? undefined : true} />
      {!bare && label}
    </span>
  )
}

const when = (at: string) => (isoDate(at) === today() ? jam(at) : tglPendek(isoDate(at)))

function Thread({ id }: { id: number }) {
  const s = chatRoute.useSearch()
  const [limit, setLimit] = useState(50)
  const every = useEvery()
  const q = useQuery({
    queryKey: ['chat', id, limit],
    queryFn: ({ signal }) => api.get<ChatThread>(`/chats/${id}`, { limit }, signal),
    refetchInterval: every,
    placeholderData: keepPreviousData,
  })
  const reply = useMutation({ mutationFn: (text: string) => api.post(`/chats/${id}/reply`, { text }), onError: (e) => toast.error(e.message, { duration: 9000 }) })
  const d = q.data
  const back = (
    <Link to="/chat" search={{ ...s, id: undefined }} aria-label="Kembali ke daftar chat" className="icon-btn -mr-1 -ml-2 lg:hidden">
      <ArrowLeft size={20} />
    </Link>
  )
  if (!d)
    return (
      <section className="min-w-0 p-4">
        {back}
        {q.isError ? <ErrorBox error={q.error} retry={() => q.refetch()} /> : <ThreadSkeleton />}
      </section>
    )
  const c = d.customer
  const market = id < 0
  const rows: Row[] = reply.isPending ? [...d.messages, { id: 0, by: 'admin', text: reply.variables, error: null, status: null, template: false, at: new Date(reply.submittedAt).toISOString(), media: null, quoted: null, card: null, sending: true }] : d.messages
  return (
    <section aria-label={`Chat dengan ${d.chat.name}`} data-tour="chat-thread" className="flex min-h-0 min-w-0 flex-col">
      <header className="flex items-center gap-3 border-b px-4 py-3 sm:px-6">
        {back}
        <Avatar small name={d.chat.name} shop={d.chat.shop} photo={d.chat.avatar} />
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-[15.5px] leading-snug">
            {c ? (
              <Link to="/customer/$id" params={{ id: c.id }} className="hover:underline">
                {d.chat.name}
              </Link>
            ) : (
              d.chat.name
            )}
          </h2>
          <p className="truncate text-[12.5px] text-muted">
            {market ? (d.chat.shop === 'tiktok' ? 'TikTok toko 1' : d.chat.shop === 'tiktok2' ? 'TikTok toko 2' : SHOP[d.chat.shop]) : c ? [`${angka(c.orders_count)} pesanan, ${rp(c.total_spent)}`, c.last_summary && `terakhir ${c.last_summary}`].filter(Boolean).join(', ') : `+${d.chat.phone.replace(/^\+/, '')}, belum ada di data customer`}
          </p>
        </div>
        {d.chat.started && <Ai key={d.chat.id} chat={d.chat} />}
      </header>
      {market && d.chat.waiting && d.chat.reason && (
        <p role="status" className="bg-(--warn-soft) px-4 py-2.5 text-[13px] text-warn sm:px-6">
          <b className="font-semibold">Perlu admin.</b> {d.chat.reason}
        </p>
      )}
      {/* column-reverse: selalu mulai dari pesan terbaru, dan posisi baca tidak melompat saat pesan lama dimuat. */}
      <div className="chat-scroll flex min-h-0 flex-1 flex-col-reverse overflow-y-auto bg-(--chat-bg) px-4 py-5 sm:px-6" tabIndex={0} role="log" aria-label="Isi percakapan">
        <div className="mx-auto grid w-full max-w-[54rem] grid-cols-1">
          {d.more && (
            <Button small className="mb-2 justify-self-center" busy={q.isPlaceholderData} onClick={() => setLimit(limit + 100)}>
              Pesan sebelumnya
            </Button>
          )}
          {rows.map((m, i) => {
            const day = isoDate(m.at)
            const prev = rows[i - 1]
            return (
              <Fragment key={`${m.by}${m.id}`}>
                {(!prev || isoDate(prev.at) !== day) && <p className="mt-6 justify-self-center text-[12px] font-medium text-muted first:mt-0">{day === today() ? 'Hari ini' : tgl(day)}</p>}
                {m.card?.kind === 'info' ? (
                  // Kabar yang sama berturut-turut cukup sekali.
                  prev?.card?.title !== m.card.title && <Info text={m.card.title} at={m.at} />
                ) : (
                  <Bubble m={m} first={!joined(prev, m)} last={!joined(m, rows[i + 1])} />
                )}
              </Fragment>
            )
          })}
        </div>
      </div>
      <Composer id={id} shop={d.chat.shop} until={d.reply_until} replied={d.replied} ai={d.chat.ai_silent ? 'silent' : d.chat.ai} busy={reply.isPending} send={(text, failed) => reply.mutate(text, { onError: failed })} />
    </section>
  )
}

type Row = ChatMessage & { sending?: boolean }
const kind = (m: ChatMessage) => (m.by === 'customer' || m.by === 'admin' ? m.by : m.by === 'crm' || m.template ? 'auto' : 'ai')
const BY: Record<string, string> = { admin: 'Admin', ai: 'AI', auto: 'Pesan otomatis' }
/** Pesan berurutan dari orang yang sama dalam 10 menit menjadi satu rangkaian: nama dan jamnya cukup sekali, di ujungnya. */
const joined = (a: Row | undefined, b: Row | undefined) =>
  !!a && !!b && kind(a) === kind(b) && a.card?.kind !== 'info' && b.card?.kind !== 'info' && isoDate(a.at) === isoDate(b.at) && Date.parse(b.at) - Date.parse(a.at) < 600_000

function Bubble({ m, first, last }: { m: Row; first: boolean; last: boolean }) {
  const who = kind(m)
  const mine = who !== 'customer'
  return (
    <div className={cx('grid max-w-[86%] grid-cols-[minmax(0,auto)] gap-[3px] sm:max-w-[34rem]', first ? 'mt-5' : 'mt-1', mine ? 'justify-items-end justify-self-end' : 'justify-items-start justify-self-start', m.sending && 'opacity-60')} title={tglJam(m.at)}>
      {m.media && <Media m={m.media} />}
      {m.card && <Card c={m.card} />}
      {(m.text || m.quoted) && (
        <div className={cx('bubble', `bubble-${who}`, mine ? [!first && 'rounded-tr-md', !last && 'rounded-br-md'].filter(Boolean).join(' ') : [!first && 'rounded-tl-md', !last && 'rounded-bl-md'].filter(Boolean).join(' '))}>
          {m.quoted && <p className="mb-1.5 border-l-2 border-current/40 pl-2.5 text-[12.5px] opacity-75 [overflow-wrap:anywhere]">{m.quoted}</p>}
          <p className="whitespace-pre-line [overflow-wrap:anywhere]">{linked(m.text)}</p>
        </div>
      )}
      {(last || m.status === 'failed') && (
        <p className="num mt-0.5 flex items-center gap-1.5 px-1 text-[11.5px] text-muted">
          {mine && <span className={cx(who === 'admin' && 'font-semibold text-brand-ink')}>{BY[who]}</span>}
          {m.sending ? 'Mengirim…' : jam(m.at)}
          <Tick status={m.status} />
        </p>
      )}
      {m.error && <p className="px-1 text-right text-[12.5px] font-medium text-bad">Tidak terkirim. {m.error}</p>}
    </div>
  )
}
/** Alamat web di dalam pesan bisa dibuka. Tanda baca di ujungnya bukan bagian dari alamat. */
const linked = (text: string): ReactNode[] =>
  text.split(/(https?:\/\/[^\s<>"]+[^\s<>".,!?;:)\]])/g).map((t, i) =>
    i % 2 ? (
      <a key={i} href={t} target="_blank" rel="noopener noreferrer" className="link underline underline-offset-2">
        {t}
      </a>
    ) : (
      t
    ),
  )

function Ai({ chat }: { chat: ChatRow }) {
  const on = chat.ai === 'on'
  const market = chat.id < 0
  const [open, setOpen] = useState(false)
  const m = useMutation({
    mutationFn: () => api.put(`/chats/${chat.id}/ai`, { on: !on }),
    onSuccess: () => toast.success(on ? (market ? 'AI berhenti di chat ini. Silakan dibalas.' : 'AI berhenti di chat ini selama 24 jam. Silakan dibalas.') : 'AI menjawab lagi di chat ini.'),
    onError: (e) => toast.error(e.message),
  })
  return (
    <div className="flex shrink-0 items-center gap-2">
      <span className={cx('mr-1 items-center gap-1.5 text-[12.5px] font-medium', on && !chat.ai_silent ? 'text-(--ok)' : 'text-muted', chat.ai_silent ? 'flex' : 'hidden md:flex')}>
        {on && !chat.ai_silent ? <span className="size-1.5 rounded-full bg-current" /> : <BotOff size={15} strokeWidth={1.8} aria-hidden />}
        {chat.ai_silent ? 'Tanpa AI' : on ? 'AI menjawab' : chat.ai === 'muted' ? 'AI diam' : market ? 'Ditangani admin' : `AI dijeda${chat.paused_until ? ` sampai ${isoDate(chat.paused_until) === today() ? '' : `${tglPendek(isoDate(chat.paused_until))}, `}${jam(chat.paused_until)}` : ''}`}
      </span>
      {!chat.ai_silent && (
        <Button small busy={m.isPending} onClick={() => m.mutate()} className="rounded-[10px]">
          {on ? 'Ambil alih' : 'Serahkan ke AI'}
        </Button>
      )}
      {!market && (
        <button type="button" className="icon-btn" title="Aturan AI" aria-label="Aturan AI" onClick={() => setOpen(true)}>
          <SlidersHorizontal size={18} strokeWidth={1.8} />
        </button>
      )}
      {open && (
        <Suspense>
          <ContactForm phone={chat.phone} name={chat.name === chat.phone ? '' : chat.name} rule={chat.contact_rule} onClose={() => setOpen(false)} />
        </Suspense>
      )}
    </div>
  )
}

/** Tulisan yang belum dikirim tetap ada saat berpindah chat. */
const drafts = new Map<number, string>()

function Composer({ id, shop, until, replied, ai, busy, send }: { id: number; shop: string; until: string | null; replied: boolean; ai: string; busy: boolean; send: (text: string, failed: () => void) => void }) {
  const admin = useMe().role === 'admin'
  const [text, setText] = useState(drafts.get(id) ?? '')
  const write = (v: string) => (drafts.set(id, v), setText(v))
  const market = id < 0
  if (!until)
    return (
      <p className="border-t px-4 py-4 text-[13px] text-muted sm:px-6">
        {market ? `Pembeli sudah diam lebih dari 7 hari, jadi ${SHOP[shop]} tidak menerima balasan.` : replied ? 'Sudah lebih dari 24 jam sejak customer terakhir chat, jadi WhatsApp tidak menerima balasan biasa.' : 'Customer ini belum pernah membalas, jadi WhatsApp belum menerima balasan biasa.'} Kotak balas muncul begitu customer mengirim pesan.
      </p>
    )
  const submit = () => {
    const t = text.trim()
    if (!t || busy) return
    write('')
    // Gagal: tulisannya dikembalikan, kecuali sudah mulai menulis yang baru.
    send(t, () => !drafts.get(id) && write(t))
  }
  return (
    <form
      className="bg-(--chat-bg) px-3 pb-3 sm:px-6 sm:pb-4"
      onSubmit={(e) => {
        e.preventDefault()
        submit()
      }}
    >
      <div className="composer mx-auto max-w-[54rem]">
        <textarea
          aria-label="Tulis balasan"
          placeholder="Tulis balasan"
          rows={1}
          maxLength={market ? 600 : 4000}
          value={text}
          onChange={(e) => write(e.target.value)}
          onKeyDown={(e) => {
            // Di HP, Enter tetap membuat baris baru.
            if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && matchMedia('(pointer: fine)').matches) {
              e.preventDefault()
              submit()
            }
          }}
        />
        <button type="submit" className="send" aria-label="Kirim" title="Kirim" disabled={!text.trim() || busy}>
          {busy ? <LoaderCircle size={19} className="animate-spin" /> : <ArrowUp size={20} strokeWidth={2.2} />}
        </button>
      </div>
      <p className="mx-auto mt-2 max-w-[54rem] px-1 text-[12px] text-muted">
        {market ? `Dikirim ke chat ${SHOP[shop]}` : 'Dikirim dari nomor resmi Clorismen'}, bisa sampai {isoDate(until) === today() ? '' : `${tglPendek(isoDate(until))}, `}pukul {jam(until)}.{ai === 'on' && ' AI berhenti dulu di chat ini setelah Anda membalas.'}
        {admin && ai === 'muted' && ' Chat ini dibisukan penyaring ChatGerCep.'}
      </p>
    </form>
  )
}
