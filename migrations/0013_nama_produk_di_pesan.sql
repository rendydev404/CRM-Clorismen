-- Pembeli mengenali barangnya, bukan nomor pesanan CRM: penanda "pesanan" di pesan otomatis diisi nama produk.
-- Teks template tidak berubah, jadi tidak perlu disetujui ulang oleh Meta.
update wa_templates set params = (select jsonb_agg(case when p = '"no_pesanan"' then '"produk"' else p end order by n) from jsonb_array_elements(params) with ordinality t(p, n))
    where params ? 'no_pesanan' and name in ('ajakan_beli_lagi_clorismen', 'ajakan_beli_lagi_clorismen_v2', 'pesanan_belum_selesai_clorismen', 'resi_pesanan_clorismen');
