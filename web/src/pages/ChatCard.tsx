import { ChevronDown, ExternalLink, ImageOff, Info as InfoIcon, Package, ShoppingBag, TicketPercent } from 'lucide-react'
import { useState } from 'react'
import type { MarketCard } from '@/api/types/MarketCard'
import type { MarketItem } from '@/api/types/MarketItem'
import { angka, jam, rp } from '@/lib/format'
import { Chip, cx } from '@/ui'

const ICON: Record<string, typeof Package> = { pesanan: Package, produk: ShoppingBag, voucher: TicketPercent }
const SHOWN = 2

/** Kartu pesanan, produk, atau voucher di dalam gelembung chat Shopee dan TikTok, seperti di aplikasinya. */
export function Card({ c }: { c: MarketCard }) {
  const [all, setAll] = useState(false)
  const Icon = ICON[c.kind] ?? Package
  const items = all ? c.items : c.items.slice(0, SHOWN)
  const more = c.items.length - items.length
  return (
    // Warnanya sendiri, jadi tetap terbaca di gelembung admin yang gelap.
    <div className="chat-card w-80 max-w-full overflow-hidden rounded-lg">
      <div className="flex items-center gap-2 px-3 pt-2.5 pb-2">
        <Icon size={17} strokeWidth={2} aria-hidden className="shrink-0 text-brand-ink" />
        <p className="min-w-0 flex-1 text-[13.5px] font-semibold">{c.title}</p>
        {c.status && <Chip tone={tone(c.tone)}>{c.status}</Chip>}
      </div>
      {c.ref && (
        <p className="px-3 pb-2 text-[12.5px] text-muted">
          {c.kind === 'voucher' ? 'Kode' : 'No.'} <span className={cx('num select-all [overflow-wrap:anywhere]', c.kind === 'voucher' && 'font-semibold text-ink')}>{c.ref}</span>
        </p>
      )}
      {items.map((i, n) => (
        <Item key={`${n}${i.name}`} i={i} />
      ))}
      {more > 0 && (
        <button type="button" onClick={() => setAll(true)} className="flex w-full items-center justify-center gap-1 border-t px-3 py-2 text-[12.5px] font-semibold text-brand-ink hover:bg-(--softer)">
          {angka(more)} produk lagi <ChevronDown size={15} aria-hidden />
        </button>
      )}
      {(c.lines.length > 0 || c.total !== null) && (
        <div className="grid gap-1 border-t px-3 py-2 text-[12.5px] text-muted">
          {c.lines.map((l) => (
            <p key={l} className="[overflow-wrap:anywhere]">
              {l}
            </p>
          ))}
          {c.total !== null && (
            <p className="flex justify-between gap-3 text-[13.5px]">
              Total pesanan <span className="num font-semibold text-ink">{rp(c.total)}</span>
            </p>
          )}
        </div>
      )}
      {c.link && (
        <a href={c.link} target="_blank" rel="noopener noreferrer" className="flex items-center justify-center gap-1.5 border-t px-3 py-2 text-[12.5px] font-semibold text-brand-ink hover:bg-(--softer)">
          Lihat produk <ExternalLink size={14} aria-hidden />
        </a>
      )}
    </div>
  )
}
const tone = (t: string | null) => (t === 'ok' || t === 'warn' || t === 'bad' || t === 'info' ? t : undefined)

function Item({ i }: { i: MarketItem }) {
  const [broken, setBroken] = useState(false)
  return (
    <div className="flex gap-3 border-t px-3 py-2.5">
      {i.image && !broken ? (
        <img src={i.image} alt="" width={56} height={56} loading="lazy" decoding="async" referrerPolicy="no-referrer" onError={() => setBroken(true)} className="size-14 shrink-0 rounded-md bg-soft object-cover" />
      ) : (
        <span className="grid size-14 shrink-0 place-items-center rounded-md bg-soft text-muted">
          <ImageOff size={18} aria-hidden />
        </span>
      )}
      <div className="min-w-0 flex-1 text-[13px]">
        <p className="line-clamp-2 leading-snug" title={i.name}>
          {i.name}
        </p>
        {i.variant && <p className="mt-0.5 truncate text-[12.5px] text-muted">{i.variant}</p>}
        <p className="num mt-1 flex flex-wrap items-baseline gap-x-2">
          {i.price !== null && <span className="font-semibold">{rp(i.price)}</span>}
          {i.was !== null && <s className="text-[12px] text-muted">{rp(i.was)}</s>}
          {i.qty > 1 && <span className="ml-auto text-muted">x{angka(i.qty)}</span>}
        </p>
      </div>
    </div>
  )
}

/** Kabar sistem di tengah percakapan, bukan pesan orang. */
export function Info({ text, at }: { text: string; at: string }) {
  return (
    <p className="my-1 flex max-w-[92%] items-center gap-1.5 justify-self-center text-center text-[12.5px] text-muted">
      <InfoIcon size={14} aria-hidden className="shrink-0" /> <span>{text}</span> <time className="num shrink-0 opacity-80">{jam(at)}</time>
    </p>
  )
}
