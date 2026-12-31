import { Download, FileText, ImageOff, LoaderCircle, X } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import type { ChatMedia } from '@/api/types/ChatMedia'
import { cx } from '@/ui'

const NAME: Record<string, string> = { image: 'Foto', sticker: 'Stiker', video: 'Video', audio: 'Pesan suara', document: 'Dokumen' }
const size = (n: number) => (n >= 1e6 ? `${(n / 1e6).toLocaleString('id-ID', { maximumFractionDigits: 1 })} MB` : `${Math.max(1, Math.round(n / 1e3))} KB`)

/** Foto, stiker, video, suara, atau dokumen di dalam gelembung chat. Berkasnya baru diunduh saat terlihat atau diputar. */
export function Media({ m }: { m: ChatMedia }) {
  const [broken, setBroken] = useState(false)
  const [open, setOpen] = useState(false)
  const src = m.url ?? `/media/${m.id}`
  const name = NAME[m.kind] ?? 'Berkas'
  if (m.state !== 'ready' || broken)
    return (
      <p className="flex items-center gap-2.5 rounded-[18px] border border-dashed border-(--field) px-4 py-2.5 text-[13px] text-muted">
        {m.state === 'loading' ? <LoaderCircle size={17} className="animate-spin" aria-hidden /> : <ImageOff size={17} aria-hidden className="shrink-0" />}
        {m.state === 'loading' ? `${name} sedang diambil` : m.state === 'gone' ? `${name} ini tidak tersimpan di server. Lihat di aplikasinya.` : `${name} belum bisa dimuat. Muat ulang halaman ini.`}
      </p>
    )
  if (m.kind === 'image' || m.kind === 'sticker') {
    // Tempatnya sudah pas sebelum gambarnya datang, jadi isi chat tidak melompat.
    const [w, h] = [m.width ?? 240, m.height ?? 240]
    const scale = Math.min(...(m.kind === 'sticker' ? [128 / w, 128 / h] : [280 / w, 340 / h, 1]))
    const img = <img src={src} alt={name} loading="lazy" decoding="async" referrerPolicy="no-referrer" onError={() => setBroken(true)} style={{ width: Math.round(w * scale), aspectRatio: `${w} / ${h}` }} className={cx('max-w-full object-cover', m.kind === 'image' && 'rounded-2xl bg-(--plain-soft)')} />
    if (m.kind === 'sticker') return img
    return (
      <>
        <button type="button" onClick={() => setOpen(true)} aria-label="Lihat foto lebih besar" className="block max-w-full cursor-zoom-in rounded-2xl">
          {img}
        </button>
        {open && <Viewer src={src} onClose={() => setOpen(false)} />}
      </>
    )
  }
  if (m.kind === 'video')
    return (
      // biome-ignore lint/a11y/useMediaCaption: kiriman orang, tidak punya teks
      <video src={src} controls playsInline preload="metadata" onError={() => setBroken(true)} className="max-h-[340px] w-72 max-w-full rounded-2xl bg-black" aria-label={name} />
    )
  // biome-ignore lint/a11y/useMediaCaption: kiriman orang, tidak punya teks
  if (m.kind === 'audio') return <audio src={src} controls preload="none" onError={() => setBroken(true)} className="h-11 w-72 max-w-full" aria-label={name} />
  const pdf = m.mime === 'application/pdf'
  return (
    <a href={src} target="_blank" rel="noopener noreferrer" className="flex min-w-56 items-center gap-3 rounded-2xl border bg-card px-4 py-3 transition-colors hover:bg-(--softer)">
      <FileText size={26} strokeWidth={1.7} aria-hidden className="shrink-0" />
      <span className="min-w-0 flex-1">
        <span className="block font-semibold">{pdf ? 'Dokumen PDF' : name}</span>
        <span className="num block text-[12.5px] text-muted">{pdf ? 'Buka' : 'Unduh'}, {size(m.size)}</span>
      </span>
    </a>
  )
}

function Viewer({ src, onClose }: { src: string; onClose: () => void }) {
  const ref = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const d = ref.current
    if (d && !d.open) d.showModal()
  }, [])
  const btn = 'grid size-11 place-items-center rounded-full bg-black/60 text-white hover:bg-black/80'
  return (
    <dialog ref={ref} aria-label="Foto" onCancel={(e) => (e.preventDefault(), onClose())} onClick={(e) => e.target === e.currentTarget && onClose()} className="m-auto max-h-none max-w-none bg-transparent p-0 backdrop:bg-black/80">
      <img src={src} alt="Foto dari chat" referrerPolicy="no-referrer" className="max-h-[calc(100dvh-2rem)] max-w-[calc(100vw-2rem)] rounded-lg object-contain" />
      <div className="fixed top-3 right-3 flex gap-2">
        <a href={src} download aria-label="Unduh foto" className={btn}>
          <Download size={19} />
        </a>
        <button type="button" onClick={onClose} aria-label="Tutup" className={btn}>
          <X size={20} />
        </button>
      </div>
    </dialog>
  )
}
