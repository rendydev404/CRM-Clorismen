-- Foto profil pembeli Shopee dan TikTok di layar Chat. Alamat dari TikTok hangus dalam 48 jam, jadi fotonya disalin (src/avatar.rs),
-- diperkecil menjadi beberapa KB. Dipisah dari market_chats supaya daftar chat tidak ikut membaca isi fotonya.
alter table market_chats add column avatar text not null default '';   -- alamat terbaru dari ERP. Kosong = pembelinya tidak memasang foto
create table market_avatars (
    chat_id bigint primary key references market_chats on delete cascade,
    url text not null,                                                  -- alamat yang terakhir dicoba
    image bytea,                                                        -- JPEG 96x96. null = tidak bisa diambil
    at timestamptz not null default now()
);
