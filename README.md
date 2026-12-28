# CRM Clorismen

Pelanggan belanja di Shopee, TikTok Shop, atau toko lain → berkas CSV/XLSX diimpor ke CRM → pelanggan baru menerima satu pesan WhatsApp pertama dari nomor resmi Meta di SendWia → balasan dan percakapan selanjutnya ditangani ChatGerCep.

Satu binary Rust (axum, sqlx) yang sudah memuat tampilan React, dan satu PostgreSQL 18.

## Menjalankan di komputer sendiri

Perlu Rust 1.100 (`stable-x86_64-pc-windows-gnu`), GCC MinGW-w64 di `PATH`, Node.js 24, dan pnpm 11. PostgreSQL tidak perlu dipasang.

```powershell
node tools/dev.mjs --contoh
```

Buka http://localhost:8790, masuk dengan `admin@contoh.test` / `contoh-crm-123`. Tanpa `--contoh`, databasenya kosong; buat admin pertama dengan `target/debug/crm buat-admin <email> <nama>`.

Mengubah tampilan: biarkan server menyala, lalu `pnpm dev` di folder `web` dan buka http://localhost:5183.

## Menyalakan WhatsApp

1. Isi `SENDWIA_API_KEY` dan `SENDWIA_ACCOUNT` di `.env` (lihat `.env.example`), lalu nyalakan ulang server. Template diambil otomatis dari SendWia tiap 10 menit, dan admin mengelolanya di menu Template.
2. Di server produksi isi `SENDWIA_KIRIM=true`. Selain itu antrean tidak pernah mengirim, supaya data contoh tidak sampai ke orang sungguhan. "Kirim tes" tetap bisa.
3. Di SendWia, tambahkan webhook `<PUBLIC_URL>/api/webhooks/sendwia` untuk nomor itu dengan event `message.status`, `message.failed`, dan `contact.opted_out`, lalu isi rahasianya di `SENDWIA_WEBHOOK_SECRET`. Tanpa webhook pesan tetap terkirim, tetapi status sampai, dibaca, dan balasan STOP tidak masuk. Webhook ChatGerCep yang sudah ada jangan dihapus.
4. Di menu Pesan pertama: kirim tes ke nomor sendiri, baru nyalakan pengirimannya.

## Layar Chat

Percakapan nomor resmi disalin dari mesin ChatGerCep Clorismen, dan balasan admin dikirim lewat mesin itu supaya AI-nya berhenti dulu di chat tersebut. Isi `CHATGERCEP_*` di `.env`. Untuk mencobanya dengan percakapan fiktif: `node tools/chat-tiruan.mjs`.

## Server produksi

https://crm.clorismen.co.id berjalan dari `deploy/compose.yml` di `/opt/crm-clorismen`. Tiap push ke `main` membangun image `ghcr.io/rendydev404/crm-clorismen`; memasangnya di server:

```sh
cd /opt/crm-clorismen && docker compose pull crm-clorismen && docker compose up -d
```

Admin pertama: `docker compose exec crm-clorismen crm buat-admin <email> "<nama>"` (kata sandi acak ditampilkan sekali).

## Pemeriksaan

```powershell
$env:DATABASE_URL = "postgres://postgres@127.0.0.1:55442/crm_clorismen"; cargo test
```

`cargo test` juga menulis ulang tipe TypeScript di `web/src/api/types`. Untuk tampilan: `pnpm check`, `pnpm lint`, dan `pnpm test` di folder `web`.

| Folder | Isi |
| --- | --- |
| `src/imports` | Membaca berkas, mengenali kolom, menyimpan, membatalkan |
| `src/wa.rs` | Antrean dan pengiriman pesan pertama, webhook status |
| `src/templates.rs`, `src/sendwia.rs` | Template dan sambungan ke SendWia |
| `src/chat.rs`, `src/chatgercep.rs` | Layar Chat dan sambungan ke ChatGerCep |
| `src/customers.rs`, `src/home.rs` | Pelanggan dan Beranda |
| `migrations` | Skema database, dipasang server saat menyala |
| `web/src` | Tampilan React |
| `tests/alur.rs` | Uji alur lewat HTTP dengan SendWia tiruan |
