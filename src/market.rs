//! Chat Shopee dan TikTok di layar Chat. AI, sambungan toko, dan datanya ada di ERP; CRM menarik yang perlu ditampilkan dan meneruskan
//! tindakan admin ke sana. Tidak ada yang diperiksa berkala: ERP mengabari lewat webhook (`chats.changed`, lihat erp.rs).
use crate::{auth::Admin, chat::{ChatMessage, ChatRow, ChatThread}, error::{ApiResult, AppError}, media::ChatMedia, state::AppState};
use axum::{Json, Router, extract::State, routing::get};
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use reqwest::Method;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sqlx::{PgPool, types::Json as Jsonb};
use std::time::Duration;
use ts_rs::TS;

/// Tanpa kabar selama ini, tetap disamakan sekali untuk kabar yang tidak sampai.
const SAFETY: Duration = Duration::from_secs(6 * 3600);
/// Mundur sedikit dari posisi terakhir: dua perubahan yang hampir bersamaan bisa tersimpan terbalik. Menyalin ulang tidak mengubah apa pun.
const OVERLAP_MS: i64 = 5_000;
/// Menunggu admin, dan masih bisa dibalas di marketplace.
const WAITING: &str = "waiting and last_at > now() - interval '7 days'";
const DOWN: &str = "ERP tidak bisa dihubungi, jadi chat Shopee dan TikTok belum bisa dibuka. Coba lagi sebentar.";

#[derive(Debug, Deserialize)]
struct Row {
    id: i64,
    shop: String,
    name: String,
    /// Kosong = pembelinya tidak memasang foto. Tidak ada = ERP versi lama.
    #[serde(default)]
    avatar: String,
    ai: bool,
    reason: Option<String>,
    waiting: bool,
    snippet: String,
    last_by: String,
    last_at: DateTime<Utc>,
    changed: i64,
}
#[derive(Debug, Deserialize)]
struct Page {
    rows: Vec<Row>,
    more: bool,
}
#[derive(Debug, Deserialize)]
struct Message {
    by: String,
    r#type: String,
    text: String,
    quoted: Option<String>,
    image: Option<String>,
    video: Option<String>,
    order: Option<String>,
    #[serde(default)]
    card: Option<MarketCard>,
    at: DateTime<Utc>,
}
/// Isinya sudah dilengkapi ERP; CRM hanya menampilkan.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MarketCard {
    /// "pesanan" | "produk" | "voucher" | "info" (kabar sistem, bukan gelembung)
    pub kind: String,
    pub title: String,
    /// Nomor pesanan atau kode voucher.
    pub r#ref: Option<String>,
    pub status: Option<String>,
    /// Warna status: "ok" | "warn" | "bad" | "info" | "plain"
    pub tone: Option<String>,
    pub items: Vec<MarketItem>,
    pub total: Option<i64>,
    pub lines: Vec<String>,
    /// Halaman produknya di marketplace.
    pub link: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MarketItem {
    pub name: String,
    pub variant: Option<String>,
    pub image: Option<String>,
    pub qty: i64,
    pub price: Option<i64>,
    /// Harga sebelum diskon.
    pub was: Option<i64>,
}
#[derive(Debug, Deserialize)]
struct Thread {
    chat: Row,
    messages: Vec<Message>,
    reply_until: Option<DateTime<Utc>>,
}

pub fn connected(st: &AppState) -> bool {
    st.cfg.erp_api.is_some() && st.cfg.erp_webhook_secret.is_some()
}

async fn call<T: DeserializeOwned>(st: &AppState, method: Method, path: &str, body: Option<Value>) -> ApiResult<T> {
    ask(st, method, format!("/api/crm/chat{path}"), body).await
}
/// Panggil ERP. Tanda tangannya mencakup metode, alamat, dan isi, dengan rahasia yang sama dengan webhook ERP.
pub async fn ask<T: DeserializeOwned>(st: &AppState, method: Method, path: String, body: Option<Value>) -> ApiResult<T> {
    let (Some(base), Some(secret)) = (&st.cfg.erp_api, &st.cfg.erp_webhook_secret) else {
        return Err(AppError::bad("Chat Shopee dan TikTok belum disambungkan ke ERP di server."));
    };
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let t = Utc::now().timestamp();
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).map_err(anyhow::Error::from)?;
    mac.update(format!("{t}.{method} {path}\n{body}").as_bytes());
    let down = |e: reqwest::Error| {
        tracing::warn!("API ERP: {e}");
        AppError::bad(DOWN)
    };
    let r = st.http.request(method, format!("{base}{path}")).timeout(Duration::from_secs(30)).header("accept", "application/json").header("content-type", "application/json")
        .header("x-crm-signature", format!("t={t},v1={}", hex::encode(mac.finalize().into_bytes()))).body(body).send().await.map_err(down)?;
    let status = r.status();
    let bytes = r.bytes().await.map_err(down)?;
    if status.is_success() {
        return serde_json::from_slice(&bytes).map_err(|e| {
            tracing::error!("API ERP: jawaban tidak dikenali: {e}");
            AppError::bad(DOWN)
        });
    }
    if status.as_u16() == 404 {
        return Err(AppError::NotFound);
    }
    // Hanya penjelasan yang memang ditulis ERP untuk pengguna yang diteruskan.
    let told = serde_json::from_slice::<Value>(&bytes).ok().and_then(|j| j["message"].as_str().map(str::to_string)).filter(|m| matches!(status.as_u16(), 422 | 502) && !m.is_empty());
    Err(AppError::bad(told.unwrap_or_else(|| {
        tracing::error!("API ERP: HTTP {status}");
        DOWN.into()
    })))
}

/// Tarik daftar yang berubah sejak terakhir. Hasilnya jumlah chat yang berbeda dari yang tersimpan.
pub async fn pull(st: &AppState) -> ApiResult<u64> {
    let start: Option<Jsonb<i64>> = sqlx::query_scalar("select value from settings where key = 'market_cursor'").fetch_optional(&st.db).await?;
    let (mut at, mut id) = (start.map_or(0, |j| (j.0 - OVERLAP_MS).max(0)), 0);
    let mut changed = 0;
    loop {
        let page: Page = call(st, Method::GET, &format!("?at={at}&id={id}"), None).await?;
        if let Some(l) = page.rows.last() {
            (at, id) = (l.changed, l.id);
        }
        let mut tx = st.db.begin().await?;
        for r in &page.rows {
            changed += save(&mut *tx, r).await?;
        }
        if !page.rows.is_empty() {
            sqlx::query("insert into settings (key, value) values ('market_cursor', $1) on conflict (key) do update set value = excluded.value, updated_at = now()").bind(Jsonb(at)).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        if !page.more {
            return Ok(changed);
        }
    }
}
async fn save(db: impl sqlx::PgExecutor<'_>, r: &Row) -> sqlx::Result<u64> {
    Ok(sqlx::query("insert into market_chats as m (id, shop, name, ai, reason, waiting, snippet, last_by, last_at, avatar) values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        on conflict (id) do update set name = excluded.name, ai = excluded.ai, reason = excluded.reason, waiting = excluded.waiting, snippet = excluded.snippet, last_by = excluded.last_by, last_at = excluded.last_at, avatar = excluded.avatar
            where (m.name, m.ai, m.reason, m.waiting, m.snippet, m.last_by, m.last_at, m.avatar) is distinct from (excluded.name, excluded.ai, excluded.reason, excluded.waiting, excluded.snippet, excluded.last_by, excluded.last_at, excluded.avatar)")
        .bind(r.id).bind(&r.shop).bind(&r.name).bind(r.ai).bind(&r.reason).bind(r.waiting).bind(&r.snippet).bind(&r.last_by).bind(r.last_at).bind(&r.avatar).execute(db).await?.rows_affected())
}

/// Menarik begitu ERP mengabari. Yang gagal dicoba lagi semenit kemudian.
pub async fn worker(st: AppState) {
    if !connected(&st) {
        return;
    }
    loop {
        let rest = match pull(&st).await {
            Ok(n) => {
                if n > 0 {
                    st.tell("chat");
                }
                // Chatnya tampil dulu, fotonya menyusul.
                match crate::avatar::copy(&st).await {
                    Ok(0) => {}
                    Ok(_) => st.tell("chat"),
                    Err(e) => tracing::warn!("foto profil: {e:#}"),
                }
                SAFETY
            }
            Err(e) => {
                tracing::warn!("chat Shopee/TikTok: {e}");
                Duration::from_secs(60)
            }
        };
        let _ = tokio::time::timeout(rest, st.market_wake.notified()).await;
    }
}

pub async fn waiting(db: &PgPool) -> sqlx::Result<i64> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("select count(*) from market_chats where {WAITING}"))).fetch_one(db).await
}

/// Bentuknya sama dengan chat WhatsApp. Id negatif membedakannya.
fn columns() -> String {
    format!("-id as id, shop, name, '' as phone, null::bigint as customer_id, snippet, last_by, last_at, null::text as last_status, ({WAITING}) as waiting, true as started, case when ai then 'on' else 'paused' end as ai,
        null::timestamptz as paused_until, null::text as contact_rule, false as ai_silent, reason, {avatar} as avatar", avatar = crate::avatar::PATH)
}
/// Daftar terbaru dulu. `shop`: "shopee" atau "tiktok" (kedua tokonya); kosong = semua.
pub async fn list(db: &PgPool, shop: &str, waiting: bool, text: &str, limit: i64) -> sqlx::Result<Vec<ChatRow>> {
    let shops: &[&str] = match shop { "shopee" => &["shopee"], "tiktok" => &["tiktok", "tiktok2"], _ => &["shopee", "tiktok", "tiktok2"] };
    sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from market_chats m where shop = any($1) and (not $2 or {WAITING}) and ($3 = '' or name ilike $4) order by last_at desc, id desc limit $5", columns())))
        .bind(shops).bind(waiting).bind(text).bind(crate::customers::like(text)).bind(limit).fetch_all(db).await
}
async fn row(db: &PgPool, id: i64) -> sqlx::Result<ChatRow> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from market_chats m where id = $1", columns()))).bind(id).fetch_one(db).await
}

/// Media dari marketplace dibuka browser langsung dari alamat aslinya (yang diizinkan ada di CSP, lib.rs).
fn media(kind: &str, url: Option<String>) -> Option<ChatMedia> {
    let url = url.filter(|u| u.starts_with("https://"));
    Some(ChatMedia { id: 0, kind: kind.into(), state: if url.is_some() { "ready" } else { "gone" }.into(), mime: String::new(), size: 0, width: None, height: None, url })
}
pub async fn thread(st: &AppState, id: i64) -> ApiResult<ChatThread> {
    let t: Thread = call(st, Method::GET, &format!("/{id}"), None).await?;
    save(&st.db, &t.chat).await?;
    let messages = t.messages.into_iter().enumerate().map(|(i, m)| {
        let media = match m.r#type.as_str() { "gambar" => media("image", m.image), "video" => media("video", m.video), "stiker" if m.image.is_some() => media("sticker", m.image), _ => None };
        // Tulisan pengganti, hanya bila kartunya tidak ada.
        let label = match m.r#type.as_str() {
            "produk" => "[Kartu produk]".into(),
            "pesanan" => m.order.map_or_else(|| "[Kartu pesanan]".into(), |o| format!("[Kartu pesanan {o}]")),
            "stiker" if media.is_none() => "[Stiker]".into(),
            "lain" => "[Pesan ini hanya bisa dibuka di aplikasinya]".into(),
            _ => String::new(),
        };
        let card = m.card.map(|mut c| {
            c.link = c.link.filter(|u| u.starts_with("https://"));
            c
        });
        let auto = m.by == "auto";
        // Id di marketplace terlalu panjang untuk angka di browser; urutannya sudah cukup.
        ChatMessage { id: i as i64 + 1, by: if auto { "ai".into() } else { m.by }, text: if m.text.is_empty() && card.is_none() { label } else { m.text }, error: None, status: None, template: auto, at: m.at, media, quoted: m.quoted, card }
    }).collect::<Vec<_>>();
    let replied = messages.iter().any(|m| m.by == "customer");
    Ok(ChatThread { chat: row(&st.db, id).await?, customer: None, messages, more: false, reply_until: t.reply_until, replied })
}

pub async fn reply(st: &AppState, id: i64, text: &str) -> ApiResult<()> {
    if text.chars().count() > 600 {
        return Err(AppError::field("text", "Balasan ke Shopee dan TikTok paling panjang 600 huruf."));
    }
    let r: Row = call(st, Method::POST, &format!("/{id}/reply"), Some(json!({"text": text}))).await?;
    save(&st.db, &r).await?;
    st.tell("chat");
    Ok(())
}
pub async fn switch(st: &AppState, id: i64, on: bool) -> ApiResult<()> {
    let r: Row = call(st, Method::PUT, &format!("/{id}/ai"), Some(json!({"on": on}))).await?;
    save(&st.db, &r).await?;
    st.tell("chat");
    Ok(())
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MarketShop {
    /// "shopee" | "tiktok" | "tiktok2"
    pub key: String,
    /// "mati" | "uji" | "otomatis"
    pub mode: String,
    pub connected: bool,
}
#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MarketAi {
    pub shops: Vec<MarketShop>,
    /// Akun yang dibalas saat mode uji, dipisah koma.
    pub testers: String,
    pub model: String,
    /// Tujuh hari terakhir.
    pub answered: i64,
    pub handed: i64,
    pub seconds: f64,
    pub good: i64,
    pub fixed: i64,
    pub from_admin: i64,
    pub from_ai: i64,
    /// Panduan gaya dan kebiasaan toko yang disusun AI dari balasan admin.
    pub guide: String,
    pub guide_at: Option<DateTime<Utc>>,
}
#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MarketAiInput {
    pub shop: String,
    pub mode: String,
    pub testers: String,
}
async fn ai(_: Admin, State(st): State<AppState>) -> ApiResult<Json<MarketAi>> {
    call(&st, Method::GET, "/ai", None).await.map(Json)
}
async fn save_ai(Admin(me): Admin, State(st): State<AppState>, Json(input): Json<MarketAiInput>) -> ApiResult<Json<MarketAi>> {
    let now = call(&st, Method::PUT, "/ai", Some(serde_json::to_value(&input).map_err(anyhow::Error::from)?)).await?;
    tracing::info!("AI {} diubah menjadi {} oleh pengguna {}", input.shop, input.mode, me.id);
    Ok(Json(now))
}

pub fn router() -> Router<AppState> {
    Router::new().route("/market/ai", get(ai).put(save_ai))
}
