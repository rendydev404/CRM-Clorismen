//! Pesan WhatsApp PERTAMA lewat nomor resmi Meta di SendWia (template). Satu pelanggan paling banyak satu pesan, dijaga kunci unik di database.
//! Balasan pembeli dan percakapan selanjutnya ditangani ChatGerCep, bukan aplikasi ini.
use crate::{auth::{Admin, User}, channel, customers::like, error::{ApiResult, AppError, Fields}, phone, sendwia::{self, Sent}, state::AppState, templates::{self, WaTemplate, render}};
use axum::{Json, Router, body::Bytes, extract::{Path, Query, State}, http::{HeaderMap, StatusCode}, routing::{get, post, put}};
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgConnection, PgPool, Postgres, QueryBuilder, types::Json as Jsonb};
use std::time::Duration;
use ts_rs::TS;

/// Jeda antar pesan. Meta membatasi jumlah penerima per hari, bukan kecepatan; jeda ini menjaga kualitas nomor.
const GAP_SECONDS: i32 = 15;
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(default)]
pub struct WaSettings {
    /// Sakelar utama. Mati = pesan hanya mengantre.
    pub enabled: bool,
    /// Template yang dipakai (wa_templates.id). 0 = belum dipilih.
    pub template_id: i64,
    pub daily_limit: i64,
    /// Jam kirim WIB: start_hour <= jam < end_hour.
    pub start_hour: u32,
    pub end_hour: u32,
    /// Alasan pengiriman berhenti sendiri (token habis, template ditolak). Kosong bila normal.
    pub paused_reason: String,
}
impl Default for WaSettings {
    fn default() -> Self {
        Self { enabled: false, template_id: 0, daily_limit: 200, start_hour: 8, end_hour: 20, paused_reason: String::new() }
    }
}

pub async fn settings(db: &PgPool) -> sqlx::Result<WaSettings> {
    Ok(sqlx::query_scalar::<_, Jsonb<WaSettings>>("select value from settings where key = 'wa'").fetch_optional(db).await?.map(|j| j.0).unwrap_or_default())
}
/// Hanya isian yang dikirim yang berubah. Sakelar dan pengaturan disimpan terpisah, jadi dialog pengaturan yang sudah lama terbuka
/// tidak bisa menyalakan lagi pengiriman yang baru dimatikan.
pub async fn merge(db: &PgPool, patch: Value) -> sqlx::Result<()> {
    sqlx::query("insert into settings (key, value) values ('wa', $1) on conflict (key) do update set value = settings.value || excluded.value, updated_at = now()").bind(Jsonb(patch)).execute(db).await.map(|_| ())
}
async fn stop(db: &PgPool, reason: &str) -> sqlx::Result<()> {
    tracing::warn!("pengiriman WhatsApp dihentikan: {reason}");
    merge(db, json!({"enabled": false, "paused_reason": reason})).await
}

#[derive(sqlx::FromRow)]
struct Buyer {
    name: String,
    phone: String,
    channel: String,
    city: String,
    order_no: Option<String>,
    summary: Option<String>,
    total: Option<i64>,
}
fn rupiah(n: i64) -> String {
    let d = n.to_string();
    let mut out = String::from("Rp ");
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}
fn vars(params: &[String], b: &Buyer) -> Vec<String> {
    let anon = b.name.is_empty() || b.name == "Pelanggan";
    params.iter().map(|p| {
        let v = match p.as_str() {
            "nama" => if anon { "Kak".into() } else { b.name.split_whitespace().next().unwrap_or("Kak").to_string() },
            "nama_lengkap" => if anon { "Kak".into() } else { b.name.clone() },
            "toko" => channel::public_name(&b.channel).to_string(),
            "produk" => b.summary.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "produk Clorismen".into()),
            "no_pesanan" => b.order_no.clone().filter(|n| !n.starts_with("AUTO-")).unwrap_or_else(|| "-".into()),
            "total" => b.total.filter(|t| *t > 0).map(rupiah).unwrap_or_default(),
            "kota" => b.city.clone(),
            _ => String::new(),
        };
        // Meta menolak isian kosong, baris baru, dan spasi berderet.
        let v: String = v.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
        if v.is_empty() { "-".into() } else { v }
    }).collect()
}

const OPTED_OUT: &str = "Pelanggan minta tidak dihubungi.";
const ORDER_CANCELLED: &str = "Pesanannya dibatalkan.";
/// Pesan yang batal terkirim hanya karena pesanannya batal boleh dijadwalkan lagi saat orangnya belanja lagi. Syarat SQL untuk alias `w`.
pub const REOPEN: &str = "w.status = 'skipped' and w.error = 'Pesanannya dibatalkan.'";

/// Masukkan pelanggan ke antrean pesan pertama. Yang sudah pernah dikirimi atau minta tidak dihubungi dilewati.
pub async fn schedule(conn: &mut PgConnection, customers: &[i64]) -> sqlx::Result<u64> {
    Ok(sqlx::query(AssertSqlSafe(format!("insert into wa_messages as w (customer_id) select id from customers where id = any($1) and not opted_out order by id
        on conflict (customer_id) do update set status = 'scheduled', error = null, send_at = now() where {REOPEN}"))).bind(customers).execute(conn).await?.rows_affected())
}
/// Pesan yang masih menunggu untuk orang yang semua pesanannya sudah batal.
pub async fn skip_cancelled(conn: &mut PgConnection, customers: &[i64]) -> sqlx::Result<()> {
    sqlx::query("update wa_messages w set status = 'skipped', error = $2 where w.customer_id = any($1) and w.status = 'scheduled' and not exists (select 1 from orders o where o.customer_id = w.customer_id and not o.cancelled)")
        .bind(customers).bind(ORDER_CANCELLED).execute(conn).await.map(|_| ())
}
pub async fn skip_opted_out(conn: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query("update wa_messages w set status = 'skipped', error = $1 from customers c where c.id = w.customer_id and c.opted_out and w.status = 'scheduled'").bind(OPTED_OUT).execute(conn).await.map(|_| ())
}

/// Percobaan ulang otomatis (tiap 10 menit) sebelum dianggap gagal.
const MAX_ATTEMPTS: i32 = 12;
/// Sekian kegagalan berturut-turut yang bukan salah nomor tujuan: ada yang salah di akun atau template, jadi berhenti.
const FAILED_IN_ROW: i64 = 5;

/// Satu putaran: kirim paling banyak satu pesan bila sekarang waktunya. true = ada yang diproses.
pub async fn tick(st: &AppState) -> anyhow::Result<bool> {
    let s = settings(&st.db).await?;
    let Some(sw) = st.cfg.wa.as_ref().filter(|w| w.live && s.enabled) else { return Ok(false) };
    let template = templates::find(&st.db, s.template_id).await?;
    let template = match template.as_ref().map(|t| (t, t.problem())) {
        Some((t, None)) => t,
        // Dihapus atau dijeda Meta sesudah dipilih.
        other => {
            stop(&st.db, other.and_then(|(_, p)| p).unwrap_or("Template yang dipakai sudah tidak ada. Pilih template lain.")).await?;
            return Ok(false);
        }
    };
    let mut tx = st.db.begin().await?;
    // Satu pengirim saja walau aplikasi berjalan di dua server.
    let mine: bool = sqlx::query_scalar("select pg_try_advisory_xact_lock(77010)").fetch_one(&mut *tx).await?;
    let due: bool = mine && sqlx::query_scalar(
        "select extract(hour from now())::int >= $1 and extract(hour from now())::int < $2
            and (select count(*) from wa_messages where sent_at >= current_date) < $3
            and not exists (select 1 from wa_messages where sent_at > now() - make_interval(secs => $4))")
        .bind(s.start_hour as i32).bind(s.end_hour as i32).bind(s.daily_limit).bind(GAP_SECONDS as f64).fetch_one(&mut *tx).await?;
    if !due {
        return Ok(false);
    }
    skip_opted_out(&mut tx).await?;
    // Ditandai "sending" dan disimpan SEBELUM memanggil SendWia: bila server mati di tengah jalan, pesannya tidak terkirim dua kali.
    let next: Option<(i64, i64, i32, i32)> = sqlx::query_as("update wa_messages set status = 'sending', attempts = attempts + 1, sent_at = now(), template = $1 where id = (
        select id from wa_messages where status = 'scheduled' and send_at <= now() order by send_at, id limit 1 for update skip locked) returning id, customer_id, attempts, round").bind(&template.name).fetch_optional(&mut *tx).await?;
    tx.commit().await?;
    let Some((id, customer, attempts, round)) = next else { return Ok(false) };

    let buyer: Buyer = sqlx::query_as("select c.name, c.phone, coalesce(o.channel, c.channel) as channel, c.city, o.order_no, o.summary, o.total from customers c
        left join lateral (select channel, order_no, summary, total from orders where customer_id = c.id and not cancelled order by ordered_at desc, id desc limit 1) o on true where c.id = $1").bind(customer).fetch_one(&st.db).await?;
    let v = vars(&template.params, &buyer);
    let result = match phone::whatsapp(&buyer.phone) {
        Some(to) => {
            // Id database ikut di kunci: database yang dibuat ulang tidak memakai kunci lama.
            let created: i64 = sqlx::query_scalar("select extract(epoch from created_at)::bigint from wa_messages where id = $1").bind(id).fetch_one(&st.db).await?;
            sendwia::send(&st.http, sw, template.sendwia_id, &to, &v, &format!("crm-{id}-{created}-{round}")).await
        }
        None => Sent::Failed { text: "Bukan nomor WhatsApp yang wajar.".into(), recipient: true },
    };
    let update = |status: &'static str, external: Option<String>, error: Option<String>| {
        sqlx::query("update wa_messages set status = $2, external_id = $3, error = $4, body = $5,
            sent_at = case when $2 = 'scheduled' then null else sent_at end, send_at = case when $2 = 'scheduled' then now() + interval '10 minutes' else send_at end where id = $1")
            .bind(id).bind(status).bind(external).bind(error).bind(render(&template.body, &v)).execute(&st.db)
    };
    match result {
        Sent::Ok(ext) => { update("sent", Some(ext), None).await?; }
        Sent::Later(e) if attempts < MAX_ATTEMPTS => { update("scheduled", None, Some(e)).await?; }
        Sent::Later(text) => { update("failed", None, Some(format!("{text} Tidak pasti terkirim, jadi cek di SendWia sebelum mengirim ulang."))).await?; }
        Sent::Failed { text, recipient: true } => { update("failed", None, Some(text)).await?; }
        Sent::Failed { text, .. } => {
            update("failed", None, Some(text.clone())).await?;
            let row: i64 = sqlx::query_scalar("select count(*) from (select status from wa_messages where sent_at is not null order by sent_at desc, id desc limit $1) t where status = 'failed'").bind(FAILED_IN_ROW).fetch_one(&st.db).await?;
            if row == FAILED_IN_ROW {
                stop(&st.db, &format!("{FAILED_IN_ROW} pesan berturut-turut gagal. {text}")).await?;
            }
        }
        Sent::Stop(e) => {
            update("scheduled", None, Some(e.clone())).await?;
            stop(&st.db, &e).await?;
        }
    }
    Ok(true)
}

/// Pekerjaan latar: mengirim antrean, dan membuang unggahan yang tidak jadi diimpor.
pub async fn worker(st: AppState) {
    // Sisa "sending" dari server yang mati di tengah pengiriman: tidak diketahui terkirim atau tidak, jadi tidak dikirim ulang otomatis.
    let stuck = "update wa_messages set status = 'failed', error = 'Server berhenti saat mengirim, jadi tidak pasti terkirim. Cek di WhatsApp sebelum mengirim ulang.' where status = 'sending' and sent_at < now() - interval '2 minutes'";
    let (mut cleaned, mut synced) = (None::<std::time::Instant>, None::<std::time::Instant>);
    loop {
        if cleaned.is_none_or(|t| t.elapsed() > Duration::from_secs(3600)) {
            if let Err(e) = crate::imports::cleanup(&st.db).await {
                tracing::error!("membersihkan unggahan: {e}");
            }
            cleaned = Some(std::time::Instant::now());
        }
        // Daftar template dan persetujuan Meta mengikuti SendWia tanpa perlu ditekan.
        if let Some(sw) = &st.cfg.wa && synced.is_none_or(|t| t.elapsed() > Duration::from_secs(600)) {
            if let Err(e) = templates::sync(&st, sw).await {
                tracing::warn!("sinkron template: {e}");
            }
            synced = Some(std::time::Instant::now());
        }
        if let Err(e) = sqlx::query(stuck).execute(&st.db).await {
            tracing::error!("antrean WhatsApp: {e}");
        }
        if let Err(e) = tick(&st).await {
            tracing::error!("antrean WhatsApp: {e:#}");
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

// ---------------------------------------------------------------------------
// Layar "WhatsApp"

#[derive(Debug, Default, Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct WaCounts {
    pub all: i64,
    pub scheduled: i64,
    /// Diterima Meta (termasuk yang sudah sampai dan dibaca).
    pub sent: i64,
    pub read: i64,
    pub failed: i64,
    pub skipped: i64,
    pub today: i64,
}
#[derive(Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct WaRow {
    pub id: i64,
    pub customer_id: i64,
    pub name: String,
    pub phone: String,
    pub channel: String,
    pub status: String,
    pub body: String,
    pub error: Option<String>,
    pub at: DateTime<Utc>,
}
#[derive(Serialize, TS)]
#[ts(export)]
pub struct WaPage {
    pub settings: WaSettings,
    pub template: Option<WaTemplate>,
    /// API key dan nomor SendWia sudah diisi di server.
    pub connected: bool,
    /// Server ini boleh mengirim ke pelanggan. Di komputer pengembang tidak.
    pub live: bool,
    pub counts: WaCounts,
    pub rows: Vec<WaRow>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}
#[derive(Default, Deserialize)]
pub struct WaQuery {
    #[serde(default)]
    status: String,
    #[serde(default)]
    q: String,
    #[serde(default)]
    page: i64,
}

pub async fn counts(db: &PgPool) -> sqlx::Result<WaCounts> {
    sqlx::query_as("select count(*) as all, count(*) filter (where status in ('scheduled', 'sending')) as scheduled, count(*) filter (where status in ('sent', 'delivered', 'read')) as sent,
        count(*) filter (where status = 'read') as read, count(*) filter (where status = 'failed') as failed, count(*) filter (where status = 'skipped') as skipped, count(*) filter (where sent_at >= current_date and status in ('sent', 'delivered', 'read')) as today from wa_messages").fetch_one(db).await
}

async fn page(_: User, State(st): State<AppState>, Query(q): Query<WaQuery>) -> ApiResult<Json<WaPage>> {
    const PER_PAGE: i64 = 25;
    let filter = |b: &mut QueryBuilder<Postgres>| {
        b.push(" from wa_messages w join customers c on c.id = w.customer_id where true");
        match q.status.as_str() {
            "scheduled" => { b.push(" and w.status in ('scheduled', 'sending')"); }
            "sent" => { b.push(" and w.status in ('sent', 'delivered', 'read')"); }
            s @ ("read" | "failed" | "skipped") => { b.push(" and w.status = ").push_bind(s.to_string()); }
            _ => {}
        }
        let text = q.q.trim();
        if !text.is_empty() {
            b.push(" and (c.name ilike ").push_bind(like(text));
            if let Some(d) = phone::digits(text) {
                b.push(" or c.phone_key like ").push_bind(format!("%{d}%"));
            }
            b.push(")");
        }
    };
    let mut b = QueryBuilder::new("select count(*)");
    filter(&mut b);
    let total: i64 = b.build_query_scalar().fetch_one(&st.db).await?;
    let page = q.page.clamp(1, ((total + PER_PAGE - 1) / PER_PAGE).max(1));
    let mut b = QueryBuilder::new("select w.id, w.customer_id, c.name, c.phone, c.channel, w.status, w.body, w.error, coalesce(w.sent_at, w.send_at) as at");
    filter(&mut b);
    b.push(" order by w.id desc limit ").push_bind(PER_PAGE).push(" offset ").push_bind((page - 1) * PER_PAGE);
    let rows = b.build_query_as().fetch_all(&st.db).await?;
    let (settings, counts) = tokio::try_join!(settings(&st.db), counts(&st.db))?;
    let template = templates::find(&st.db, settings.template_id).await?;
    Ok(Json(WaPage { settings, template, connected: st.cfg.wa.is_some(), live: st.cfg.wa.as_ref().is_some_and(|w| w.live), counts, rows, total, page, per_page: PER_PAGE }))
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WaLimitsInput {
    pub daily_limit: i64,
    pub start_hour: u32,
    pub end_hour: u32,
}
async fn save_limits(_: Admin, State(st): State<AppState>, Json(s): Json<WaLimitsInput>) -> ApiResult<Json<WaSettings>> {
    let mut f = Fields::default();
    f.check((1..=100_000).contains(&s.daily_limit), "daily_limit", "Batas harian minimal 1.");
    f.check(s.start_hour < s.end_hour && s.end_hour <= 24, "end_hour", "Jam selesai harus setelah jam mulai.");
    f.done()?;
    merge(&st.db, serde_json::to_value(&s).map_err(anyhow::Error::from)?).await?;
    Ok(Json(settings(&st.db).await?))
}

/// Nomor pengirim dan saldonya, langsung dari SendWia. Diminta terpisah supaya halamannya tidak menunggu.
#[derive(Serialize, TS)]
#[ts(export)]
pub struct WaSender {
    pub name: String,
    pub phone: String,
    pub online: bool,
    /// Rupiah. None bila SendWia tidak menjawab.
    pub balance: Option<i64>,
}
async fn sender(_: User, State(st): State<AppState>) -> ApiResult<Json<Option<WaSender>>> {
    let Some(sw) = &st.cfg.wa else { return Ok(Json(None)) };
    let get = |path: &'static str| sendwia::call(&st.http, sw, reqwest::Method::GET, path, None, None);
    let (accounts, balance) = tokio::join!(get("/accounts"), get("/balance"));
    let accounts = accounts?;
    let a = accounts["data"].as_array().and_then(|l| l.iter().find(|a| a["id"] == sw.account.as_str())).ok_or_else(|| AppError::bad("Nomor pengirim di pengaturan server tidak ada di akun SendWia ini."))?;
    let text = |k: &str| a[k].as_str().unwrap_or_default().to_string();
    let balance = balance.ok().and_then(|b| b["data"]["spendable"].as_f64().or(b["data"]["amount"].as_f64())).map(|n| n as i64);
    Ok(Json(Some(WaSender { name: text("name"), phone: text("phone_number"), online: a["status"] == "connected", balance })))
}

#[derive(Deserialize, TS)]
#[ts(export)]
pub struct WaSwitchInput {
    pub enabled: bool,
}
async fn switch(_: Admin, State(st): State<AppState>, Json(input): Json<WaSwitchInput>) -> ApiResult<Json<WaSettings>> {
    if input.enabled {
        match &st.cfg.wa {
            None => return Err(AppError::bad("API key SendWia belum dipasang di server, jadi pengiriman belum bisa dinyalakan.")),
            Some(w) if !w.live => return Err(AppError::bad("Pengiriman dikunci di server ini, supaya data contoh tidak terkirim ke orang sungguhan.")),
            _ => {}
        }
        match templates::find(&st.db, settings(&st.db).await?.template_id).await? {
            None => return Err(AppError::bad("Pilih template pesannya dulu sebelum menyalakan pengiriman.")),
            Some(t) => if let Some(p) = t.problem() { return Err(AppError::bad(p)) },
        }
    }
    merge(&st.db, json!({"enabled": input.enabled, "paused_reason": ""})).await?;
    Ok(Json(settings(&st.db).await?))
}

#[derive(Deserialize, TS)]
#[ts(export)]
pub struct WaTestInput {
    pub phone: String,
}
/// Kirim template ke nomor sendiri dengan data contoh. Tidak masuk riwayat pelanggan.
async fn test(_: Admin, State(st): State<AppState>, Json(input): Json<WaTestInput>) -> ApiResult<StatusCode> {
    let sw = st.cfg.wa.as_ref().ok_or_else(|| AppError::bad("API key SendWia belum dipasang di server."))?;
    let t = templates::find(&st.db, settings(&st.db).await?.template_id).await?.ok_or_else(|| AppError::bad("Pilih template pesannya dulu."))?;
    if let Some(p) = t.problem() {
        return Err(AppError::bad(p));
    }
    let to = phone::whatsapp(&input.phone).ok_or_else(|| AppError::field("phone", "Nomor WhatsApp belum benar."))?;
    let b = Buyer { name: "Budi Santoso".into(), phone: String::new(), channel: "shopee".into(), city: "Bandung".into(), order_no: Some("CONTOH123".into()), summary: Some("Brightening Serum".into()), total: Some(149_000) };
    match sendwia::send(&st.http, sw, t.sendwia_id, &to, &vars(&t.params, &b), &format!("crm-tes-{}", uuid::Uuid::new_v4())).await {
        Sent::Ok(_) => Ok(StatusCode::NO_CONTENT),
        Sent::Failed { text: e, .. } | Sent::Later(e) | Sent::Stop(e) => Err(AppError::Bad(e)),
    }
}

/// Kirim ulang pesan yang gagal, atau antrekan lagi yang dilewati.
async fn retry(_: User, State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    let n = sqlx::query("update wa_messages w set status = 'scheduled', error = null, external_id = null, send_at = now(), sent_at = null, attempts = 0, round = round + 1 from customers c where w.id = $1 and c.id = w.customer_id and not c.opted_out and w.status in ('failed', 'skipped')")
        .bind(id).execute(&st.db).await?.rows_affected();
    if n == 0 { Err(AppError::conflict("Pesan ini tidak bisa dikirim ulang.")) } else { Ok(StatusCode::NO_CONTENT) }
}
async fn cancel(_: User, State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    let n = sqlx::query("update wa_messages set status = 'skipped', error = 'Dibatalkan dari CRM.' where id = $1 and status = 'scheduled'").bind(id).execute(&st.db).await?.rows_affected();
    if n == 0 { Err(AppError::conflict("Pesan ini sudah dikirim atau sudah dibatalkan.")) } else { Ok(StatusCode::NO_CONTENT) }
}

// ---------------------------------------------------------------------------
// Webhook SendWia: status pesan dan permintaan berhenti. Pesan masuk dari pembeli sengaja diabaikan (urusan ChatGerCep).

/// "t=<detik>,v1=<hex>": HMAC-SHA256 dari "<t>.<isi>". Kiriman ulang diterima sampai tiga hari.
fn signed(secret: &str, header: &str, body: &[u8], now: i64) -> bool {
    let part = |k: &'static str| header.split(',').filter_map(move |p| p.trim().split_once('=')).filter(move |p| p.0 == k).map(|p| p.1);
    let Some(t) = part("t").next().filter(|t| t.parse::<i64>().is_ok_and(|t| (now - t).abs() < 3 * 86_400)) else { return false };
    part("v1").filter_map(|h| hex::decode(h).ok()).any(|h| {
        let Ok(mut mac) = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()) else { return false };
        mac.update(t.as_bytes());
        mac.update(b".");
        mac.update(body);
        mac.verify_slice(&h).is_ok()
    })
}

async fn webhook(State(st): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult<StatusCode> {
    let secret = st.cfg.wa_webhook_secret.as_deref().ok_or(AppError::Forbidden)?;
    let given = headers.get("x-sendwia-signature").and_then(|h| h.to_str().ok()).ok_or(AppError::Forbidden)?;
    if !signed(secret, given, &body, Utc::now().timestamp()) {
        return Err(AppError::Forbidden);
    }
    let j: Value = serde_json::from_slice(&body).map_err(|_| AppError::bad("Isi webhook bukan JSON."))?;
    let (kind, d) = (j["type"].as_str().unwrap_or_default(), &j["data"]);
    match kind {
        "message.status" | "message.failed" => {
            let (Some(id), Some(status)) = (d["message_id"].as_str(), if kind == "message.failed" { Some("failed") } else { d["status"].as_str() }) else { return Ok(StatusCode::OK) };
            let error = (status == "failed").then(|| d["error"]["message"].as_str().unwrap_or("Pesan gagal terkirim tanpa keterangan dari Meta.").chars().take(400).collect::<String>());
            // Kabar bisa mendahului jawaban kirim: tunggu sebentar bila masih ada pesan yang sedang dikirim.
            for wait in [0, 1500] {
                tokio::time::sleep(Duration::from_millis(wait)).await;
                // Kabar yang datang terlambat tidak memundurkan status: "sampai" setelah "dibaca" diabaikan.
                let known = sqlx::query_scalar::<_, i64>("with u as (update wa_messages set status = $2, error = $3 where external_id = $1 and case $2 when 'delivered' then status = 'sent' when 'read' then status in ('sent', 'delivered') when 'failed' then status = 'sent' else false end)
                    select count(*) from wa_messages where external_id = $1 or status = 'sending'").bind(id).bind(status).bind(&error).fetch_one(&st.db).await?;
                let saved: bool = sqlx::query_scalar("select exists(select 1 from wa_messages where external_id = $1)").bind(id).fetch_one(&st.db).await?;
                if saved || known == 0 {
                    break;
                }
            }
        }
        "contact.opted_out" => {
            if let Some(key) = d["phone"].as_str().and_then(phone::key) {
                sqlx::query("update customers set opted_out = true where phone_key = $1").bind(key).execute(&st.db).await?;
                skip_opted_out(&mut *st.db.acquire().await?).await?;
            }
        }
        _ => {}
    }
    Ok(StatusCode::OK)
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/wa", get(page))
        .route("/wa/limits", put(save_limits))
        .route("/wa/sender", get(sender))
        .route("/wa/enabled", put(switch))
        .route("/wa/test", post(test))
        .route("/wa/{id}/retry", post(retry))
        .route("/wa/{id}/cancel", post(cancel))
        .route("/webhooks/sendwia", post(webhook))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn isi_template_selalu_layak_kirim() {
        let b = Buyer { name: "Pelanggan".into(), phone: String::new(), channel: "tiktok".into(), city: String::new(), order_no: Some("AUTO-ab12".into()), summary: Some("Serum\n  x2".into()), total: None };
        assert_eq!(vars(&templates::FIELDS.map(|f| f.0.to_string()), &b), ["Kak", "Kak", "TikTok Shop", "Serum x2", "-", "-", "-"]);
        assert_eq!([0, 950, 149_000, 1_250_000].map(rupiah), ["Rp 0", "Rp 950", "Rp 149.000", "Rp 1.250.000"]);
    }
}
