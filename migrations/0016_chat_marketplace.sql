-- Daftar chat Shopee dan TikTok, ditarik dari ERP saat ERP mengabari ada yang berubah. Isi chatnya tidak disalin: dibaca langsung lewat ERP
-- saat dibuka.
create table market_chats (
    id bigint primary key,                      -- id di ERP. Di alamat dan daftar chat CRM dipakai sebagai angka negatif.
    shop text not null check (shop in ('shopee', 'tiktok', 'tiktok2')),
    name text not null,
    ai boolean not null,                        -- false = AI diam, ditangani admin
    reason text,
    waiting boolean not null,                   -- menunggu dijawab manusia
    snippet text not null,
    last_by text not null check (last_by in ('customer', 'ai', 'admin', 'auto')),
    last_at timestamptz not null
);
create index market_chats_last_idx on market_chats (last_at desc, id desc);
create index market_chats_shop_idx on market_chats (shop, last_at desc, id desc);
create index market_chats_waiting_idx on market_chats (last_at) where waiting;
