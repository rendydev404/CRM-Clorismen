-- Foto, video, suara, dan dokumen di chat nomor resmi. ChatGerCep hanya mencatat "[Lampiran media]"; berkasnya ada di SendWia dan
-- dihapus di sana setelah 30 hari, jadi disalin ke MEDIA_DIR. Dicocokkan dengan isi chat lewat nomor dan waktunya.
create table chat_media (
    id bigint generated always as identity primary key,
    message_id text not null unique,            -- id WhatsApp
    phone_key text not null,
    inbound boolean not null,
    kind text not null,                         -- image | sticker | video | audio | document
    caption text not null default '',
    url text not null,                          -- salinan di SendWia
    at timestamptz not null,
    chat_message_id bigint unique references chat_messages on delete set null,
    file text,                                  -- nama berkas di MEDIA_DIR. Kosong = belum tersalin
    mime text not null default '',
    size bigint not null default 0,
    width integer,
    height integer,
    tries smallint not null default 0,
    gone boolean not null default false         -- sudah tidak ada di SendWia, tidak dicoba lagi
);
create index chat_media_loose_idx on chat_media (phone_key, at) where chat_message_id is null;
create index chat_media_todo_idx on chat_media (at) where file is null and not gone;
