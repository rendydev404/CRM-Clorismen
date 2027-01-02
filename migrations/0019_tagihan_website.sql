-- Link bayar pesanan website yang belum dibayar, dari ERP: {"url", "until" (detik epoch), "total", "items": [{"name", "link"}]}. AI WhatsApp memberi link
-- ini selama masih berlaku, dan halaman produknya bila sudah kedaluwarsa. Kedaluwarsanya dinilai mesin AI saat menjawab, jadi tidak ada yang diperiksa berkala.
alter table orders add column payment jsonb;
-- Customer yang pesanannya belum dibayar dikirim ulang ke AI dengan tagihannya.
insert into ai_changes (phone_key) select distinct c.phone_key from orders o join customers c on c.id = o.customer_id
    where o.channel = 'website' and o.status = 'unpaid' and o.ordered_at > now() - interval '30 days' on conflict (phone_key) do update set at = clock_timestamp();
