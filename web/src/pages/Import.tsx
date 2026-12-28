import { useMutation, useQuery } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { FileSpreadsheet } from 'lucide-react'
import { useRef, useState } from 'react'
import { toast } from 'sonner'
import { api } from '@/api/client'
import { useMe } from '@/api/me'
import type { ImportRow } from '@/api/types/ImportRow'
import { PageTitle } from '@/app/Shell'
import { angka, CHANNEL, tglJam } from '@/lib/format'
import { Button, Card, Chip, Confirm, cx, Empty, ErrorBox, Skeleton } from '@/ui'

export default function Import() {
  const navigate = useNavigate()
  const input = useRef<HTMLInputElement>(null)
  const [over, setOver] = useState(false)
  const up = useMutation({
    mutationFn: (file: File) => {
      const f = new FormData()
      f.append('file', file)
      return api.post<string>('/imports', f)
    },
    onSuccess: (token) => navigate({ to: '/impor/$token', params: { token } }),
  })
  const pick = (f?: File | null) => f && !up.isPending && up.mutate(f)
  return (
    <>
      <PageTitle title="Impor data customer" note="Nama, nomor HP, dan riwayat belanja customer diambil dari berkas pesanan Shopee, TikTok Shop, Lazada, website, atau sheet WhatsApp Retail dan Seller." />
      <div className="grid gap-5">
        <div
          data-tour="import"
          onDragOver={(e) => (e.preventDefault(), setOver(true))}
          onDragLeave={() => setOver(false)}
          onDrop={(e) => (e.preventDefault(), setOver(false), pick(e.dataTransfer.files[0]))}
          className={cx('card flex flex-col items-center border-2 border-dashed border-(--field) px-5 py-10 text-center', over && 'border-brand bg-soft')}
        >
          <span className="tile size-14!"><FileSpreadsheet size={26} /></span>
          <p className="mt-3 text-[16px] font-semibold">Tarik berkas data customer ke sini, atau pilih dari komputer</p>
          <p className="mt-0.5 text-[13.5px] text-muted">CSV atau XLSX, paling besar 20 MB. Wajib ada kolom nomor HP customer.</p>
          <input ref={input} type="file" accept=".csv,.xlsx,.txt" className="sr-only" tabIndex={-1} aria-label="Berkas data customer" onChange={(e) => (pick(e.target.files?.[0]), (e.target.value = ''))} />
          <Button tone="main" busy={up.isPending} className="mt-4 min-h-11 px-5" onClick={() => input.current?.click()}>
            {up.isPending ? 'Membaca berkas…' : 'Pilih berkas'}
          </Button>
          {up.isError && (
            <p role="alert" className="mt-3 max-w-lg font-medium text-bad">
              {up.error.message}
            </p>
          )}
        </div>
        <div data-tour="import-history">
          <History />
        </div>
      </div>
    </>
  )
}

function History() {
  const admin = useMe().role === 'admin'
  const [undo, setUndo] = useState<ImportRow>()
  const q = useQuery({ queryKey: ['imports'], queryFn: ({ signal }) => api.get<ImportRow[]>('/imports', undefined, signal) })
  const revert = useMutation({ mutationFn: (id: number) => api.post(`/imports/${id}/revert`), onSuccess: () => toast.success('Impor dibatalkan.'), onError: (e) => toast.error(e.message), onSettled: () => setUndo(undefined) })
  return (
    <Card title="Riwayat impor data customer">
      {q.isError ? (
        <ErrorBox error={q.error} retry={() => q.refetch()} />
      ) : !q.data ? (
        <Skeleton rows={3} />
      ) : q.data.length === 0 ? (
        <Empty title="Belum ada impor">Berkas data customer yang sudah diimpor tercatat di sini dan bisa dibatalkan.</Empty>
      ) : (
        <ul>
          {q.data.map((i) => (
            <li key={i.id} className="flex flex-wrap items-center gap-x-6 gap-y-2 border-t px-4 py-3 sm:px-5">
              <div className="min-w-0 flex-1 basis-60">
                <span className="block truncate font-semibold">{i.file_name}</span>
                <span className="block text-[13px] text-muted">
                  {CHANNEL[i.channel]}, {tglJam(i.created_at)}
                  {i.user_name && ` oleh ${i.user_name}`}
                </span>
              </div>
              <p className="num text-[13.5px] text-muted">
                {angka(i.customers_new)} customer baru, {angka(i.orders_new)} pesanan baru, {angka(i.messages)} pesan dijadwalkan
              </p>
              {i.status === 'reverted' ? (
                <Chip>Dibatalkan</Chip>
              ) : (
                admin && (
                  <Button small tone="bad" onClick={() => setUndo(i)}>
                    Batalkan
                  </Button>
                )
              )}
            </li>
          ))}
        </ul>
      )}
      {undo && (
        <Confirm title="Batalkan impor ini?" ok="Batalkan impor" bad busy={revert.isPending} onOk={() => revert.mutate(undo.id)} onClose={() => setUndo(undefined)}>
          {angka(undo.orders_new)} pesanan dari {undo.file_name} dihapus, dan pesan yang belum terkirim dibuang. Customer yang sudah dikirimi pesan atau punya catatan tetap disimpan.
        </Confirm>
      )}
    </Card>
  )
}
