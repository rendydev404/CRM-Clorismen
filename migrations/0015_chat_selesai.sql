-- Pesan terakhir customer menutup obrolan ("ok makasih"): AI sengaja tidak membalas, jadi bukan "Perlu dibalas".
alter table chats add column closed boolean not null default false;
