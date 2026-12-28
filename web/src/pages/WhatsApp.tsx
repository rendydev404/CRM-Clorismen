import { keepPreviousData, useMutation, useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { toast } from 'sonner'
import { ApiError, api } from '@/api/client'
import { useMe } from '@/api/me'
import type { WaLimitsInput } from '@/api/types/WaLimitsInput'
import type { WaPage } from '@/api/types/WaPage'
import type { WaRow } from '@/api/types/WaRow'
import type { WaSender } from '@/api/types/WaSender'
import type { WaSettings } from '@/api/types/WaSettings'
import { PageTitle } from '@/app/Shell'
import { angka, CHANNEL, rp, tglJam } from '@/lib/format'
import { waRoute } from '@/router'
import { Button, Card, cx, Dialog, Empty, ErrorBox, Field, Input, Pager, Skeleton, WaChip } from '@/ui'
import { Search } from '@/ui/Search'
import { Bubble } from './Templates'

const TABS = [
  [undefined, 'Semua', 'all'],
  ['scheduled', 'Menunggu', 'scheduled'],
  ['sent', 'Terkirim', 'sent'],
  ['read', 'Dibaca', 'read'],
  ['failed', 'Gagal', 'failed'],
  ['skipped', 'Tidak dikirim', 'skipped'],
] as const

export default function WhatsApp() {
  const s = waRoute.useSearch()
  const navigate = waRoute.useNavigate()
  const q = useQuery({ queryKey: ['wa', s], queryFn: ({ signal }) => api.get<WaPage>('/wa', s, signal), placeholderData: keepPreviousData, refetchInterval: 15_000 })
  const d = q.data
  if (q.isError && !d) return <ErrorBox error={q.error} retry={() => q.refetch()} />
  if (!d) return <Skeleton />
  return (
    <>
      <PageTitle title="Pesan pertama" note="Satu pesan WhatsApp resmi per customer. Setelah customer membalas, ChatGerCep yang melanjutkan." />
      <div className="grid gap-5">
        <State d={d} />
        <Card>
          <div className="flex flex-col gap-3 p-3 xl:flex-row xl:items-center xl:justify-between">
            <nav aria-label="Status pesan" data-tour="wa-list" className="flex gap-1 overflow-x-auto [scrollbar-width:none]">
              {TABS.map(([k, label, c]) => (
                <Link key={label} to="/whatsapp" search={{ ...s, status: k, page: undefined }} className="tab" data-on={s.status === k} aria-current={s.status === k ? 'page' : undefined}>
                  {label} <span>{angka(d.counts[c])}</span>
                </Link>
              ))}
            </nav>
            <Search value={s.q} onChange={(v) => navigate({ search: { ...s, q: v, page: undefined }, replace: true })} label="Cari nama atau nomor HP" />
          </div>
          {d.rows.length === 0 ? (
            <Empty title={s.q ? 'Tidak ada yang cocok' : 'Belum ada pesan di sini'}>{!s.q && 'Pesan dijadwalkan saat data diimpor, bila pilihan kirimnya dicentang.'}</Empty>
          ) : (
            <ul className={cx(q.isPlaceholderData && 'opacity-60')}>
              {d.rows.map((r) => (
                <Message key={r.id} r={r} />
              ))}
            </ul>
          )}
          <Pager page={d.page} perPage={d.per_page} total={d.total} onPage={(p) => navigate({ search: { ...s, page: p } })} />
        </Card>
      </div>
    </>
  )
}

function Message({ r }: { r: WaRow }) {
  const act = useMutation({ mutationFn: (a: 'retry' | 'cancel') => api.post(`/wa/${r.id}/${a}`), onError: (e) => toast.error(e.message) })
  const can = r.status === 'scheduled' ? 'cancel' : r.status === 'failed' || r.status === 'skipped' ? 'retry' : null
  return (
    <li className="grid gap-x-6 gap-y-1.5 border-t px-4 py-3.5 sm:px-5 md:grid-cols-[15rem_1fr_auto] md:items-start">
      <div className="min-w-0">
        <Link to="/customer/$id" params={{ id: r.customer_id }} className="block truncate font-semibold hover:underline">
          {r.name}
        </Link>
        <span className="text-[13px] text-muted">
          {r.phone}, {CHANNEL[r.channel] ?? r.channel}
        </span>
      </div>
      <div className="min-w-0 text-[13.5px]">
        {r.body && <p className="line-clamp-2">{r.body}</p>}
        {r.error && <p className="text-bad">{r.error}</p>}
      </div>
      <div className="flex items-center gap-3 md:justify-end">
        <div className="md:text-right">
          <WaChip status={r.status} />
          {r.status !== 'scheduled' && <span className="ml-2 text-[13px] whitespace-nowrap text-muted md:ml-0 md:block">{tglJam(r.at)}</span>}
        </div>
        {can && (
          <Button small busy={act.isPending} className="ml-auto" onClick={() => act.mutate(can)}>
            {can === 'cancel' ? 'Jangan kirim' : 'Kirim lagi'}
          </Button>
        )}
      </div>
    </li>
  )
}

function State({ d }: { d: WaPage }) {
  const s = d.settings
  const admin = useMe().role === 'admin'
  const [limits, setLimits] = useState(false)
  const [test, setTest] = useState(false)
  const toggle = useMutation({ mutationFn: () => api.put<WaSettings>('/wa/enabled', { enabled: !s.enabled }), onSuccess: (r) => toast.success(r.enabled ? 'Pengiriman dinyalakan.' : 'Pengiriman dimatikan.'), onError: (e) => toast.error(e.message) })
  const sender = useQuery({ queryKey: ['wa-sender'], queryFn: ({ signal }) => api.get<WaSender | null>('/wa/sender', undefined, signal), enabled: d.connected, staleTime: 60_000, retry: false }).data
  const todo = !d.connected ? 'API key SendWia belum dipasang di server.' : !d.template ? 'Pilih template pesannya dulu.' : null
  return (
    <section className="card grid lg:grid-cols-[1fr_1.15fr]" data-tour="wa">
      <div className="flex flex-col items-start gap-3 p-4 sm:p-5">
        <h2 className="flex items-center gap-2.5 text-[17px]">
          <i className={cx('size-2.5 rounded-full', s.enabled ? 'bg-(--ok)' : 'bg-muted/50')} />
          Pengiriman {s.enabled ? 'menyala' : 'mati'}
        </h2>
        {s.paused_reason && <p className="rounded-lg bg-(--bad-soft) px-3.5 py-2.5 text-[13.5px] text-bad">Berhenti sendiri: {s.paused_reason}</p>}
        <p className="text-muted">
          {todo ?? `Pukul ${String(s.start_hour).padStart(2, '0')}.00 sampai ${String(s.end_hour).padStart(2, '0')}.00 WIB, paling banyak ${angka(s.daily_limit)} pesan per hari. Hari ini terkirim ${angka(d.counts.today)}.`}
        </p>
        {d.connected && !d.live && <p className="rounded-lg bg-(--warn-soft) px-3.5 py-2.5 text-[13.5px] text-warn">Pengiriman ke customer dikunci di server ini, supaya data contoh tidak terkirim ke orang sungguhan.</p>}
        {sender && (
          <p className="num text-[13.5px]">
            Dikirim dari <strong>{sender.name}</strong>, {sender.phone}
            {!sender.online && <span className="text-bad"> (terputus di SendWia)</span>}
            {sender.balance !== null && (
              <>
                . Saldo SendWia <strong>{rp(sender.balance)}</strong>
              </>
            )}
          </p>
        )}
        {admin && (
          <div className="mt-auto flex flex-wrap gap-2 pt-1">
            {(s.enabled || (!todo && d.live)) && (
              <Button tone={s.enabled ? undefined : 'main'} busy={toggle.isPending} onClick={() => toggle.mutate()}>
                {s.enabled ? 'Matikan' : 'Nyalakan pengiriman'}
              </Button>
            )}
            <Link to="/template" className={cx('btn', !d.template && 'btn-main')}>
              {d.template ? 'Ganti template' : 'Pilih template'}
            </Link>
            <Button onClick={() => setLimits(true)}>Jam dan batas</Button>
            {!todo && <Button onClick={() => setTest(true)}>Kirim tes</Button>}
          </div>
        )}
      </div>
      <div className="border-t p-4 sm:p-5 lg:border-t-0 lg:border-l">
        <h3 className="mb-2 text-[13.5px] font-semibold text-muted">{d.template ? `Contoh pesan, template ${d.template.name}` : 'Contoh pesan'}</h3>
        {d.template ? <Bubble body={d.template.body} footer={d.template.footer} params={d.template.params} /> : <p className="text-muted">Belum ada template yang dipilih.</p>}
      </div>
      {limits && <Limits s={s} onClose={() => setLimits(false)} />}
      {test && <Test onClose={() => setTest(false)} />}
    </section>
  )
}

function Limits({ s, onClose }: { s: WaSettings; onClose: () => void }) {
  const [f, setF] = useState<WaLimitsInput>({ daily_limit: s.daily_limit, start_hour: s.start_hour, end_hour: s.end_hour })
  const save = useMutation({ mutationFn: () => api.put('/wa/limits', f), onSuccess: () => (toast.success('Jam dan batas disimpan.'), onClose()) })
  const err = save.error instanceof ApiError ? save.error.fields : {}
  const num = (k: keyof WaLimitsInput) => ({ type: 'number', value: f[k], onChange: (e: { target: { value: string } }) => setF({ ...f, [k]: Math.max(0, Math.trunc(Number(e.target.value) || 0)) }) })
  return (
    <Dialog title="Jam dan batas kirim" onClose={onClose}>
      <form
        className="grid gap-4"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <div className="grid grid-cols-2 gap-3">
          <Field label="Mulai jam" error={err.start_hour}>{(x) => <Input min={0} max={23} {...num('start_hour')} {...x} />}</Field>
          <Field label="Sampai jam" error={err.end_hour}>{(x) => <Input min={1} max={24} {...num('end_hour')} {...x} />}</Field>
        </div>
        <Field label="Pesan per hari" error={err.daily_limit}>{(x) => <Input min={1} max={100000} {...num('daily_limit')} {...x} />}</Field>
        {save.isError && Object.keys(err).length === 0 && (
          <p role="alert" className="font-medium text-bad">
            {save.error.message}
          </p>
        )}
        <div className="flex justify-end gap-2">
          <Button onClick={onClose}>Kembali</Button>
          <Button type="submit" tone="main" busy={save.isPending}>
            Simpan
          </Button>
        </div>
      </form>
    </Dialog>
  )
}

function Test({ onClose }: { onClose: () => void }) {
  const [phone, setPhone] = useState('')
  const send = useMutation({ mutationFn: () => api.post('/wa/test', { phone }), onSuccess: () => (toast.success('Pesan tes terkirim. Cek WhatsApp Anda.'), onClose()) })
  return (
    <Dialog title="Kirim tes ke nomor sendiri" onClose={onClose}>
      <form
        className="grid gap-4"
        onSubmit={(e) => {
          e.preventDefault()
          send.mutate()
        }}
      >
        <Field label="Nomor WhatsApp" error={send.error?.message} hint="Memakai data contoh dan tidak masuk riwayat customer. Biayanya tetap dipotong dari saldo SendWia.">
          {(x) => <Input required inputMode="tel" placeholder="0812…" value={phone} onChange={(e) => setPhone(e.target.value)} {...x} />}
        </Field>
        <div className="flex justify-end">
          <Button type="submit" tone="main" busy={send.isPending}>
            Kirim tes
          </Button>
        </div>
      </form>
    </Dialog>
  )
}
