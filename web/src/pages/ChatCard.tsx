import { ArrowUpRight, ImageOff, TicketPercent } from 'lucide-react'
import { type ReactNode, useState } from 'react'
import type { MarketCard } from '@/api/types/MarketCard'
import type { MarketItem } from '@/api/types/MarketItem'
import { angka, jam, rp } from '@/lib/format'
import { cx } from '@/ui'

const SHOWN = 2
const TONE: Record<string, string> = { ok: 'text-(--ok)', warn: 'text-warn', bad: 'text-bad', info: 'text-(--info)' }

/** Kartu pesanan, produk, atau voucher di chat Shopee dan TikTok. */
export function Card({ c }: { c: MarketCard }) {
  if (c.kind === 'voucher') return <Voucher c={c} />
  if (c.kind === 'produk' && c.items.length === 1) return <Product c={c} i={c.items[0]!} />
  return <Order c={c} />
}

function Order({ c }: { c: MarketCard }) {
  const [all, setAll] = useState(false)
  const more = all ? 0 : c.items.length - SHOWN
  return (
    <article className="chat-card">
      <header className="px-4 pt-3.5">
        <p className="flex items-baseline justify-between gap-3">
          <span className="text-[14px] font-semibold">{c.title}</span>
          {c.status && <span className={cx('shrink-0 text-[12.5px] font-semibold', TONE[c.tone ?? ''] ?? 'text-muted')}>{c.status}</span>}
        </p>
        {c.ref && <p className="num text-[12px] text-muted select-all [overflow-wrap:anywhere]">{c.ref}</p>}
      </header>
      {c.items.length > 0 && (
        <ul className="grid grid-cols-1 gap-3 px-4 pt-3">
          {(all ? c.items : c.items.slice(0, SHOWN)).map((i, n) => (
            <li key={`${n}${i.name}`} className="flex items-center gap-3">
              <Photo src={i.image} className="size-11 rounded-[10px]" />
              <div className="min-w-0 flex-1 text-[13px]">
                <p className="truncate" title={i.name}>
                  {i.name}
                </p>
                <p className="num flex items-baseline gap-2 text-[12.5px] text-muted">
                  <span className="truncate">{i.variant}</span>
                  {i.qty > 1 && <span className="shrink-0 font-semibold text-ink">x{angka(i.qty)}</span>}
                  {i.price !== null && <span className="ml-auto shrink-0">{rp(i.price)}</span>}
                </p>
              </div>
            </li>
          ))}
        </ul>
      )}
      {more > 0 && (
        <button type="button" onClick={() => setAll(true)} className="link mt-2.5 ml-[4.5rem] text-[12.5px]">
          {angka(more)} produk lagi
        </button>
      )}
      {c.lines.length > 0 || c.total !== null ? (
        <footer className="mt-3.5 flex items-end justify-between gap-4 bg-(--softer) px-4 py-3">
          <Lines c={c} />
          {c.total !== null && (
            <p className="ml-auto shrink-0 text-right text-[12px] text-muted">
              Total
              <span className="num block text-[14.5px] leading-tight font-semibold text-ink">{rp(c.total)}</span>
            </p>
          )}
        </footer>
      ) : (
        <div className="h-3.5" />
      )}
    </article>
  )
}

function Product({ c, i }: { c: MarketCard; i: MarketItem }) {
  const body: ReactNode = (
    <>
      <Photo src={i.image} className="size-[88px] rounded-xl" />
      <span className="min-w-0 flex-1 self-center">
        {c.title !== 'Produk' && <span className="mb-0.5 block text-[12px] text-muted">{c.title}</span>}
        <span className="line-clamp-2 text-[13.5px] leading-snug font-medium" title={i.name}>
          {i.name}
        </span>
        {i.variant && <span className="block truncate text-[12.5px] text-muted">{i.variant}</span>}
        {i.price !== null && (
          <span className="num mt-1 flex flex-wrap items-baseline gap-x-2">
            <span className="text-[14.5px] font-semibold">{rp(i.price)}</span>
            {i.was !== null && <s className="text-[12px] text-muted">{rp(i.was)}</s>}
          </span>
        )}
        <Lines c={c} />
      </span>
    </>
  )
  if (!c.link) return <article className="chat-card flex gap-3 p-2.5 pr-4">{body}</article>
  return (
    <a href={c.link} target="_blank" rel="noopener noreferrer" className="chat-card group flex gap-3 p-2.5">
      {body}
      <ArrowUpRight size={17} strokeWidth={1.9} aria-label="Buka halaman produk" className="mt-0.5 mr-0.5 shrink-0 text-muted transition-colors group-hover:text-brand-ink" />
    </a>
  )
}

function Voucher({ c }: { c: MarketCard }) {
  return (
    <article className="voucher">
      <span className="grid place-items-center text-brand-ink">
        <TicketPercent size={26} strokeWidth={1.6} aria-hidden />
      </span>
      <div className="min-w-0 border-l border-dashed border-(--field) py-3.5 pr-4 pl-4">
        <p className="text-[15px] leading-snug font-semibold">{c.title}</p>
        {c.ref && (
          <p className="num text-[13px]">
            <span className="text-muted">Kode</span> <span className="font-medium select-all">{c.ref}</span>
            {c.status && <span className="text-muted">, {c.status.toLowerCase()}</span>}
          </p>
        )}
        <Lines c={c} />
      </div>
    </article>
  )
}

const Lines = ({ c }: { c: MarketCard }) =>
  c.lines.length > 0 && (
    <span className="block min-w-0 text-[12px] leading-[1.45] text-muted">
      {c.lines.map((l) => (
        <span key={l} className="block [overflow-wrap:anywhere]">
          {l}
        </span>
      ))}
    </span>
  )

function Photo({ src, className }: { src: string | null; className: string }) {
  const [broken, setBroken] = useState(false)
  if (!src || broken)
    return (
      <span className={cx('grid shrink-0 place-items-center bg-(--plain-soft) text-muted', className)}>
        <ImageOff size={17} strokeWidth={1.7} aria-hidden />
      </span>
    )
  return <img src={src} alt="" loading="lazy" decoding="async" referrerPolicy="no-referrer" onError={() => setBroken(true)} className={cx('shrink-0 bg-(--plain-soft) object-cover', className)} />
}

/** Kabar sistem di tengah percakapan, bukan pesan orang. */
export const Info = ({ text, at }: { text: string; at: string }) => (
  <p className="mt-5 max-w-[88%] justify-self-center text-center text-[12px] text-balance text-muted">
    {text} <time className="num">{jam(at)}</time>
  </p>
)
