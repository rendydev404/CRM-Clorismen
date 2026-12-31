import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { toast } from 'sonner'
import { api } from '@/api/client'
import type { MarketAi as Ai } from '@/api/types/MarketAi'
import type { MarketAiInput } from '@/api/types/MarketAiInput'
import { angka, isoDate, jam, tgl } from '@/lib/format'
import { cx, Dialog, ErrorBox, Field, Input, Skeleton } from '@/ui'
import { Logo } from '@/ui/Logo'

const NAME: Record<string, string> = { shopee: 'Shopee', tiktok: 'TikTok toko 1', tiktok2: 'TikTok toko 2' }
const MODE: [string, string, string][] = [
  ['mati', 'Mati', 'bg-(--muted) text-(--card)'],
  ['uji', 'Uji', 'bg-(--warn) text-(--card)'],
  ['otomatis', 'Otomatis', 'bg-(--ok) text-(--card)'],
]
const DONE: Record<string, string> = { mati: 'AI dimatikan', uji: 'AI hanya membalas akun uji', otomatis: 'AI membalas semua pembeli' }

/** AI yang menjawab chat Shopee dan TikTok: nyala per toko, dan apa yang sudah dipelajarinya. */
export default function MarketAi({ onClose }: { onClose: () => void }) {
  const client = useQueryClient()
  const q = useQuery({ queryKey: ['market-ai'], queryFn: ({ signal }) => api.get<Ai>('/market/ai', {}, signal) })
  const d = q.data
  const [typed, setTyped] = useState<string>()
  const testers = typed ?? d?.testers ?? ''
  const save = useMutation({
    mutationFn: (v: MarketAiInput) => api.put<Ai>('/market/ai', v),
    onSuccess: (now, v) => {
      client.setQueryData(['market-ai'], now)
      toast.success(`${NAME[v.shop]}: ${DONE[v.mode]}.`)
    },
    onError: (e) => toast.error(e.message, { duration: 9000 }),
  })
  return (
    <Dialog wide title="AI untuk chat Shopee dan TikTok" onClose={onClose}>
      {q.isError && !d ? (
        <ErrorBox error={q.error} retry={() => q.refetch()} />
      ) : !d ? (
        <Skeleton rows={4} />
      ) : (
        <div className="grid max-h-[70dvh] gap-5 overflow-y-auto">
          <section className="grid gap-3">
            <p className="text-[13.5px] text-muted">Komplain dan refund selalu diserahkan ke admin. AI untuk WhatsApp diatur terpisah.</p>
            {d.shops.map((s) => (
              <div key={s.key} className="flex flex-wrap items-center justify-between gap-2">
                <span className="flex items-center gap-2 font-semibold">
                  <Logo shop={s.key} /> {NAME[s.key]}
                </span>
                {s.connected ? (
                  <div role="radiogroup" aria-label={`AI ${NAME[s.key]}`} className="flex rounded-lg bg-(--softer) p-1">
                    {MODE.map(([mode, label, on]) => (
                      // biome-ignore lint/a11y/useSemanticElements: tombol yang langsung menyimpan
                      <button
                        key={mode}
                        type="button"
                        role="radio"
                        aria-checked={s.mode === mode}
                        disabled={save.isPending}
                        onClick={() => s.mode !== mode && save.mutate({ shop: s.key, mode, testers })}
                        className={cx('min-h-9 rounded-md px-3.5 text-[13px] font-semibold', s.mode === mode ? on : 'text-muted hover:text-ink')}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                ) : (
                  <span className="text-[13px] text-muted">Toko belum terhubung di ERP</span>
                )}
              </div>
            ))}
            <Field label="Akun untuk mode Uji" hint="Username Shopee atau nama akun TikTok, pisahkan dengan koma. Isi dulu, lalu pilih Uji.">
              {(p) => <Input {...p} value={testers} maxLength={1000} onChange={(e) => setTyped(e.target.value)} />}
            </Field>
            <p className="text-[13px] text-muted">
              Mati: AI hanya belajar dari balasan admin. Uji: hanya membalas akun di atas. Otomatis: membalas semua pembeli. Matikan chatbot bawaan TikTok di Seller Center saat memakai Otomatis, karena yang sudah dijawab chatbot itu tidak dijawab lagi.
            </p>
          </section>
          <section className="border-t pt-4">
            <h3 className="text-[15px]">Tujuh hari terakhir</h3>
            <p className="num mt-1 text-[14px]">
              {angka(d.answered)} dijawab AI{d.seconds > 0 && `, rata-rata ${d.seconds.toLocaleString('id-ID')} detik`}. {angka(d.handed)} diserahkan ke admin. {angka(d.good)} disambut baik, {angka(d.fixed)} dikoreksi admin.
            </p>
          </section>
          <section className="border-t pt-4">
            <h3 className="text-[15px]">Yang sudah dipelajari AI</h3>
            <p className="num mt-1 text-[13.5px] text-muted">
              {angka(d.from_admin)} contoh dari balasan admin, {angka(d.from_ai)} dari jawabannya sendiri yang disambut baik. Harga, stok, dan status pesanan tidak dihafal, selalu dibaca dari data toko. Model: {d.model}.
            </p>
            {d.guide ? (
              <>
                <p className="mt-3 text-[13px] font-semibold">Panduan gaya dan kebiasaan toko{d.guide_at && `, disusun ${tgl(isoDate(d.guide_at))} pukul ${jam(d.guide_at)}`}</p>
                <div className="mt-1.5 max-h-72 overflow-y-auto rounded-lg border bg-(--strip) px-3.5 py-3 text-[13.5px] whitespace-pre-line [overflow-wrap:anywhere]">{d.guide}</div>
              </>
            ) : (
              <p className="mt-3 rounded-lg border border-dashed px-3 py-5 text-center text-[13.5px] text-muted">Panduan disusun otomatis setelah ada cukup balasan admin.</p>
            )}
          </section>
        </div>
      )}
    </Dialog>
  )
}
