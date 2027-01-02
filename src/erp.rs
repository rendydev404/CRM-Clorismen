//! Pesanan dari database ERP Clorismen, dibaca saja dan hanya yang berubah. Nomor yang disensor toko (Shopee, TikTok, Lazada) dilewati di sana,
//! karena tanpa nomor HP orangnya tidak bisa dikenali maupun dihubungi.
use crate::{auth::User, error::{ApiResult, AppError}, imports::parse::{Item, ParsedOrder}, market, phone, rules, state::AppState, wa};
use axum::{Json, Router, body::Bytes, extract::State, http::{HeaderMap, StatusCode}, routing::{get, post}};
use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{AssertSqlSafe, MySqlPool, PgConnection, PgPool, mysql::MySqlPoolOptions, types::Json as Jsonb};
use std::{collections::HashMap, sync::atomic::Ordering, time::{Duration, Instant}};
use ts_rs::TS;

const BATCH: usize = 500;
/// Pesanan dengan nomor HP yang tidak disensor.
const REACHABLE: &str = "o.customer_phone not like '%*%' and o.customer_phone not in ('', '0800000000')";
const START: &str = "2000-01-01 00:00:00";

pub async fn connect(url: &str) -> anyhow::Result<MySqlPool> {
    Ok(MySqlPoolOptions::new().max_connections(2).acquire_timeout(Duration::from_secs(10)).idle_timeout(Duration::from_secs(300)).connect_lazy(url)?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ErpOrder {
    pub id: i64,
    pub invoice: String,
    pub channel: String,
    pub shop: i64,
    pub crm_type: String,
    pub name: String,
    pub phone: String,
    pub city: String,
    pub courier: String,
    pub tracking: String,
    pub status: String,
    pub refunded: i64,
    pub total: i64,
    pub ordered_at: String,
    pub shipped_at: Option<String>,
    pub updated_at: String,
}
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ErpItem {
    pub order_id: i64,
    pub name: String,
    pub sku: String,
    pub qty: i64,
}

/// ERP menulis semua waktu sebagai jam WIB tanpa zona.
fn wib(v: &str) -> Option<DateTime<Utc>> {
    let t = NaiveDateTime::parse_from_str(v, "%Y-%m-%d %H:%M:%S").ok()?;
    Some(FixedOffset::east_opt(7 * 3600)?.from_local_datetime(&t).single()?.with_timezone(&Utc))
}
fn source(o: &ErpOrder) -> &'static str {
    match (o.channel.as_str(), o.crm_type.as_str()) {
        ("crm", "seller") => "seller",
        ("crm", _) => "retail",
        ("website_wa", _) => "website",
        ("shopee", _) => "shopee",
        ("tiktok", _) => if o.shop == 2 { "tiktok2" } else { "tiktok" },
        ("lazada", _) => "lazada",
        ("tokopedia", _) => "tokopedia",
        ("blibli", _) => "blibli",
        _ => "lainnya",
    }
}
fn status(o: &ErpOrder) -> &'static str {
    match o.status.as_str() {
        _ if o.refunded != 0 => "refund",
        "unpaid" => "unpaid",
        "packed" => "packed",
        "shipped" => "shipped",
        "completed" => "completed",
        "cancelled" => "cancelled",
        "refund_requested" => "refund",
        _ => "paid",
    }
}

/// Posisi pembacaan: `updated_at` ERP dan id pesanan terakhir yang sudah disalin.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Cursor {
    at: String,
    id: i64,
}
async fn saved<T: for<'a> Deserialize<'a> + Send + Unpin + 'static>(db: &PgPool, key: &str) -> sqlx::Result<Option<T>> {
    Ok(sqlx::query_scalar::<_, Jsonb<T>>("select value from settings where key = $1").bind(key).fetch_optional(db).await?.map(|j| j.0))
}
async fn keep(conn: &mut PgConnection, key: &str, value: serde_json::Value) -> sqlx::Result<()> {
    sqlx::query("insert into settings (key, value) values ($1, $2) on conflict (key) do update set value = excluded.value, updated_at = now()").bind(key).bind(Jsonb(value)).execute(conn).await.map(|_| ())
}

/// Salin semua yang berubah sejak terakhir. Hasilnya jumlah pesanan yang dibaca.
pub async fn pull(db: &PgPool, erp: &MySqlPool) -> anyhow::Result<usize> {
    let mut cur = saved::<Cursor>(db, "erp_cursor").await?.unwrap_or(Cursor { at: START.into(), id: 0 });
    let mut read = 0;
    loop {
        let mut c = erp.acquire().await?;
        // Pengaman untuk database ERP: pembacaan yang terlalu lama dihentikan. Gagal diatur (MariaDB) tidak masalah.
        let _ = sqlx::query("set session max_execution_time = 15000").execute(&mut *c).await;
        let newest: Option<String> = sqlx::query_scalar("select cast(max(updated_at) as char) from orders").fetch_one(&mut *c).await?;
        let rows: Vec<ErpOrder> = sqlx::query_as(AssertSqlSafe(format!("select cast(o.id as signed) as id, o.invoice_number as invoice, o.channel, cast(coalesce(o.shop_slot, 0) as signed) as shop, coalesce(o.crm_type, '') as crm_type,
                o.customer_name as name, o.customer_phone as phone, coalesce(o.shipping_city, '') as city, coalesce(o.courier, '') as courier, coalesce(o.tracking_number, '') as tracking, o.status,
                cast(o.refund_completed_at is not null as signed) as refunded, cast(o.subtotal as signed) as total, cast(o.ordered_at as char) as ordered_at, cast(o.shipped_at as char) as shipped_at, cast(o.updated_at as char) as updated_at
            from orders o where o.updated_at >= ? and (o.updated_at > ? or o.id > ?) and {REACHABLE} order by o.updated_at, o.id limit {BATCH}")))
            .bind(&cur.at).bind(&cur.at).bind(cur.id).fetch_all(&mut *c).await?;
        let items: Vec<ErpItem> = if rows.is_empty() { vec![] } else {
            let ids = rows.iter().map(|r| r.id.to_string()).collect::<Vec<_>>().join(",");
            sqlx::query_as(AssertSqlSafe(format!("select cast(order_id as signed) as order_id, product_name as name, coalesce(sku, '') as sku, cast(qty as signed) as qty from order_items where order_id in ({ids}) order by order_id, id"))).fetch_all(&mut *c).await?
        };
        drop(c);
        let full = rows.len() == BATCH;
        read += rows.len();
        if let Some(l) = rows.last() {
            cur = Cursor { at: l.updated_at.clone(), id: l.id };
        }
        // Sudah sampai ujung: lompati pesanan bernomor sensor yang tidak ikut terbaca. Mundur dua menit karena transaksi ERP bisa selesai belakangan;
        // membaca ulang pesanan yang sama tidak mengubah apa pun.
        if !full && let Some(t) = newest.as_deref().and_then(|n| NaiveDateTime::parse_from_str(n, "%Y-%m-%d %H:%M:%S").ok()) {
            let back = (t - chrono::TimeDelta::minutes(2)).format("%Y-%m-%d %H:%M:%S").to_string();
            if back > cur.at || rows.is_empty() && back >= cur.at {
                cur = Cursor { at: back, id: 0 };
            }
        }
        let mut tx = db.begin().await?;
        store(&mut tx, &rows, items).await?;
        keep(&mut tx, "erp_cursor", serde_json::to_value(&cur)?).await?;
        tx.commit().await?;
        if !full {
            return Ok(read);
        }
    }
}

pub async fn store(tx: &mut PgConnection, rows: &[ErpOrder], items: Vec<ErpItem>) -> anyhow::Result<()> {
    let mut by_order: HashMap<i64, Vec<Item>> = HashMap::new();
    for i in items {
        by_order.entry(i.order_id).or_default().push(Item { sku: i.sku, name: i.name, qty: i.qty.clamp(1, i64::from(i32::MAX)) as i32 });
    }
    let mut list: Vec<(&ErpOrder, ParsedOrder)> = rows.iter().filter_map(|r| {
        let name = r.name.trim();
        Some((r, ParsedOrder {
            order_no: Some(r.invoice.clone()), ordered_at: Some(wib(&r.ordered_at)?), total: r.total.max(0), items: by_order.remove(&r.id).unwrap_or_default(), phone_key: phone::key(&r.phone)?, phone: r.phone.trim().to_string(),
            name: if name.is_empty() || name.contains('*') { "Customer".into() } else { name.chars().take(120).collect() }, city: r.city.trim().to_string(), address: String::new(),
        }))
    }).collect();
    if list.is_empty() {
        return Ok(());
    }
    // Data kontak diambil dari pesanan terbaru tiap orang.
    list.sort_by(|a, b| (&a.1.phone_key, a.1.ordered_at).cmp(&(&b.1.phone_key, b.1.ordered_at)));
    let mut buyers: Vec<&(&ErpOrder, ParsedOrder)> = vec![];
    for o in &list {
        match buyers.last_mut() {
            Some(b) if b.1.phone_key == o.1.phone_key => *b = o,
            _ => buyers.push(o),
        }
    }
    let col = |f: fn(&(&ErpOrder, ParsedOrder)) -> String| buyers.iter().map(|b| f(b)).collect::<Vec<_>>();
    let (keys, names, phones, cities) = (col(|b| b.1.phone_key.clone()), col(|b| b.1.name.clone()), col(|b| b.1.phone.clone()), col(|b| b.1.city.clone()));
    sqlx::query("insert into customers (phone_key, name, phone, channel, city) select * from unnest($1::text[], $2::text[], $3::text[], $4::text[], $5::text[]) on conflict (phone_key) do nothing")
        .bind(&keys).bind(&names).bind(&phones).bind(col(|b| source(b.0).into())).bind(&cities).execute(&mut *tx).await?;
    sqlx::query("update customers c set phone = t.p, name = case when c.name_edited or t.n = 'Customer' then c.name else t.n end, city = coalesce(nullif(t.c, ''), c.city)
        from unnest($1::text[], $2::text[], $3::text[], $4::text[], $5::timestamptz[]) t(k, n, p, c, at) where c.phone_key = t.k and (c.last_order_at is null or t.at >= c.last_order_at)
        and (c.phone, c.name, c.city) is distinct from (t.p, case when c.name_edited or t.n = 'Customer' then c.name else t.n end, coalesce(nullif(t.c, ''), c.city))")
        .bind(&keys).bind(&names).bind(&phones).bind(&cities).bind(buyers.iter().map(|b| b.1.ordered_at).collect::<Vec<_>>()).execute(&mut *tx).await?;

    let row = |f: fn(&(&ErpOrder, ParsedOrder)) -> String| list.iter().map(f).collect::<Vec<_>>();
    // Yang tidak berubah tidak ditulis ulang, supaya ringkasan belanja pelanggan tidak dihitung ulang percuma.
    let changed: Vec<(i64, i64)> = sqlx::query_as("insert into orders as o (channel, order_no, customer_id, total, summary, ordered_at, status, cancelled, courier, tracking, shipped_at, erp_id, auto)
        select t.ch, t.no, c.id, t.total, t.s, t.at, t.st, t.st in ('unpaid', 'cancelled', 'refund'), t.co, t.tr, t.sh, t.erp, true
        from unnest($1::text[], $2::text[], $3::text[], $4::bigint[], $5::text[], $6::timestamptz[], $7::text[], $8::text[], $9::text[], $10::timestamptz[], $11::bigint[]) t(ch, no, k, total, s, at, st, co, tr, sh, erp) join customers c on c.phone_key = t.k
        on conflict (channel, order_no) do update set customer_id = excluded.customer_id, total = excluded.total, summary = excluded.summary, ordered_at = excluded.ordered_at, dated = true, status = excluded.status, cancelled = excluded.cancelled,
            courier = excluded.courier, tracking = excluded.tracking, shipped_at = excluded.shipped_at, erp_id = excluded.erp_id, auto = true
        where (o.customer_id, o.total, o.summary, o.ordered_at, o.status, o.courier, o.tracking, o.shipped_at, o.erp_id, o.auto)
            is distinct from (excluded.customer_id, excluded.total, excluded.summary, excluded.ordered_at, excluded.status, excluded.courier, excluded.tracking, excluded.shipped_at, excluded.erp_id, true)
        returning o.id, o.erp_id")
        .bind(row(|o| source(o.0).into())).bind(row(|o| o.0.invoice.clone())).bind(row(|o| o.1.phone_key.clone())).bind(list.iter().map(|o| o.1.total).collect::<Vec<_>>()).bind(row(|o| o.1.summary()))
        .bind(list.iter().map(|o| o.1.ordered_at).collect::<Vec<_>>()).bind(row(|o| status(o.0).into())).bind(row(|o| o.0.courier.trim().into())).bind(row(|o| o.0.tracking.trim().into()))
        .bind(list.iter().map(|o| o.0.shipped_at.as_deref().and_then(wib)).collect::<Vec<_>>()).bind(list.iter().map(|o| o.0.id).collect::<Vec<_>>()).fetch_all(&mut *tx).await?;
    let ids: HashMap<i64, i64> = changed.iter().map(|c| (c.1, c.0)).collect();
    sqlx::query("delete from order_items where order_id = any($1)").bind(changed.iter().map(|c| c.0).collect::<Vec<_>>()).execute(&mut *tx).await?;
    let (mut io, mut sku, mut name, mut qty) = (vec![], vec![], vec![], vec![]);
    for (r, o) in &list {
        let Some(id) = ids.get(&r.id) else { continue };
        for i in &o.items {
            io.push(*id);
            sku.push(i.sku.clone());
            name.push(i.name.clone());
            qty.push(i.qty);
        }
    }
    sqlx::query("insert into order_items (order_id, sku, name, qty) select * from unnest($1::bigint[], $2::text[], $3::text[], $4::int[])").bind(io).bind(sku).bind(name).bind(qty).execute(&mut *tx).await?;
    Ok(())
}

/// Pesanan WhatsApp dan website yang dihapus di ERP ikut dihapus. Daftar kosong dianggap gangguan, bukan semua pesanan hilang.
pub async fn prune(db: &PgPool, erp: &MySqlPool) -> anyhow::Result<u64> {
    let ids: Vec<i64> = sqlx::query_scalar("select cast(id as signed) from orders where channel in ('crm', 'website_wa')").fetch_all(erp).await?;
    if ids.is_empty() {
        return Ok(0);
    }
    Ok(sqlx::query("delete from orders where erp_id is not null and channel in ('retail', 'seller', 'website') and erp_id <> all($1)").bind(ids).execute(db).await?.rows_affected())
}

#[derive(Deserialize)]
struct Bills {
    rows: Vec<Bill>,
}
#[derive(Deserialize)]
struct Bill {
    code: String,
    #[serde(flatten)]
    payment: serde_json::Value,
}
/// Salin link bayar pesanan website yang belum dibayar (untuk `buyers`). Satu permintaan, dan hanya bila memang ada pesanan seperti itu. Hasilnya jumlah
/// pesanan yang tagihannya berubah. Setelah seminggu hanya yang belum pernah tersalin yang ditanyakan: link-nya sudah lama kedaluwarsa, tetapi halaman
/// produknya masih dipakai `buyers` sampai 30 hari.
pub async fn payments(st: &AppState) -> anyhow::Result<u64> {
    if !market::connected(st) {
        return Ok(0);
    }
    let open: Vec<(i64, String, Option<Jsonb<serde_json::Value>>)> = sqlx::query_as("select id, order_no, payment from orders where auto and channel = 'website' and status = 'unpaid' and ordered_at > now() - interval '30 days' and (ordered_at > now() - interval '7 days' or payment is null) order by ordered_at desc, id desc limit 200")
        .fetch_all(&st.db).await?;
    let codes: Vec<&str> = open.iter().map(|o| o.1.as_str()).filter(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).collect();
    if codes.is_empty() {
        return Ok(0);
    }
    let got: Bills = market::ask(st, reqwest::Method::GET, format!("/api/crm/payments?codes={}", codes.join(",")), None).await.map_err(|e| anyhow::anyhow!("tagihan website: {e:?}"))?;
    let new: HashMap<String, serde_json::Value> = got.rows.into_iter().map(|b| (b.code, b.payment)).collect();
    let (ids, bills): (Vec<i64>, Vec<Jsonb<&serde_json::Value>>) = open.iter().filter_map(|(id, code, old)| new.get(code).filter(|n| old.as_ref().map(|o| &o.0) != Some(n)).map(|n| (*id, Jsonb(n)))).unzip();
    if ids.is_empty() {
        return Ok(0);
    }
    Ok(sqlx::query("update orders o set payment = t.p from unnest($1::bigint[], $2::jsonb[]) t(id, p) where o.id = t.id").bind(ids).bind(bills).execute(&st.db).await?.rows_affected())
}

/// Tanpa kabar dari ERP selama ini, tetap disamakan sekali untuk kabar yang tidak sampai.
const SAFETY: Duration = Duration::from_secs(6 * 3600);
/// Aturan pesan juga bergantung waktu (misalnya 30 hari setelah belanja), jadi antrean disusun ulang paling lambat tiap jam. Hanya database sendiri.
const REPLAN: Duration = Duration::from_secs(3600);
/// Satu simpan di ERP bisa menghasilkan beberapa kabar: dikumpulkan dulu.
const SETTLE: Duration = Duration::from_secs(2);

/// Jeda sampai antrean pesan perlu disusun lagi: saat pesanan yang belum dibayar genap dua jam (lihat `rules`), paling lama REPLAN.
async fn until_replan(db: &PgPool) -> Duration {
    let secs: Option<f64> = sqlx::query_scalar("select extract(epoch from min(ordered_at) + interval '2 hours' - now())::float8 from orders where status = 'unpaid' and auto and ordered_at > now() - interval '2 hours'")
        .fetch_one(db).await.unwrap_or_default();
    secs.map_or(REPLAN, |s| Duration::from_secs_f64(s.max(0.0) + 1.0).min(REPLAN))
}

/// Salin yang berubah begitu ERP mengabari, lalu biarkan sistem memilih pesannya. Tanpa rahasia webhook, ERP diperiksa tiap menit.
pub async fn worker(st: AppState) {
    let hook = st.cfg.erp_webhook_secret.is_some();
    let (mut pulled, mut pruned) = (None::<Instant>, None::<Instant>);
    let mut woken = true;
    loop {
        let mut failed = false;
        if let Some(erp) = &st.erp && (woken || !hook || pulled.is_none_or(|t| t.elapsed() > SAFETY)) {
            let deleted = st.erp_deleted.swap(false, Ordering::Relaxed);
            let result = async {
                let n = pull(&st.db, erp).await?;
                if deleted || pruned.is_none_or(|t| t.elapsed() > if hook { SAFETY } else { REPLAN }) {
                    prune(&st.db, erp).await?;
                    pruned = Some(Instant::now());
                }
                anyhow::Ok(n)
            }.await;
            pulled = Some(Instant::now());
            failed = result.is_err();
            if failed && deleted {
                st.erp_deleted.store(true, Ordering::Relaxed);
            }
            let error = result.as_ref().err().map(|e| {
                tracing::warn!("ERP: {e:#}");
                "Database ERP tidak bisa dibaca. Dicoba lagi tiap menit."
            });
            let note = async { keep(&mut *st.db.acquire().await?, "erp_sync", json!({"at": Utc::now(), "error": error})).await }.await;
            if let Err(e) = note {
                tracing::error!("ERP: {e}");
            }
            // Gangguan di sini tidak menahan pesanannya; dicoba lagi bersama pembacaan berikutnya.
            if !failed && let Err(e) = payments(&st).await {
                tracing::warn!("{e:#}");
                failed = true;
            }
            st.tell("erp");
        }
        if let Err(e) = rules::plan(&st).await {
            tracing::error!("memilih pesan otomatis: {e:#}");
        }
        let rest = if failed || !hook && st.erp.is_some() { Duration::from_secs(60) } else { until_replan(&st.db).await };
        // Kabar yang datang selagi menyalin tetap tersimpan, jadi langsung dikerjakan di putaran berikutnya.
        woken = tokio::time::timeout(rest, st.erp_wake.notified()).await.is_ok();
        if woken {
            tokio::time::sleep(SETTLE).await;
        }
        woken |= failed;
    }
}

/// ERP mengabari ada pesanan yang berubah. Isinya hanya tanda, tanpa data customer: pesanannya tetap dibaca dari database ERP.
async fn webhook(State(st): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult<StatusCode> {
    let secret = st.cfg.erp_webhook_secret.as_deref().ok_or(AppError::Forbidden)?;
    let given = headers.get("x-erp-signature").and_then(|h| h.to_str().ok()).ok_or(AppError::Forbidden)?;
    if !wa::signed(secret, given, &body, Utc::now().timestamp()) {
        return Err(AppError::Forbidden);
    }
    let j: serde_json::Value = serde_json::from_slice(&body).map_err(|_| AppError::bad("Isi webhook bukan JSON."))?;
    if j["type"] == "chats.changed" {
        st.market_wake.notify_one();
        return Ok(StatusCode::NO_CONTENT);
    }
    if j["type"] == "orders.deleted" {
        st.erp_deleted.store(true, Ordering::Relaxed);
    }
    st.erp_wake.notify_one();
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct Note {
    at: DateTime<Utc>,
    error: Option<String>,
}
#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct ErpState {
    /// Akses ERP sudah dipasang di server.
    pub connected: bool,
    pub at: Option<DateTime<Utc>>,
    pub error: Option<String>,
    pub orders: i64,
    pub customers: i64,
}
async fn state(_: User, State(st): State<AppState>) -> ApiResult<Json<ErpState>> {
    let note = saved::<Note>(&st.db, "erp_sync").await?;
    let (orders, customers): (i64, i64) = sqlx::query_as("select count(*), count(distinct customer_id) from orders where erp_id is not null").fetch_one(&st.db).await?;
    Ok(Json(ErpState { connected: st.erp.is_some(), at: note.as_ref().map(|n| n.at), error: note.and_then(|n| n.error), orders, customers }))
}
pub fn router() -> Router<AppState> {
    Router::new().route("/erp", get(state)).route("/webhooks/erp", post(webhook))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waktu_erp_adalah_wib() {
        assert_eq!(wib("2026-12-28 14:16:29").unwrap().to_rfc3339(), "2026-12-28T07:16:29+00:00");
        assert_eq!(wib("rusak"), None);
    }
}
