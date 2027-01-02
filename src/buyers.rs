//! Memberi tahu AI WhatsApp (mesin ChatGerCep) siapa yang sedang chat: pesanannya, dan pesan otomatis dari CRM yang tidak dilihat mesin itu.
//! Dikirim hanya saat berubah: trigger database mengisi `ai_changes` (migrasi 0017) dan membangunkan pekerja ini.
use crate::{chat::SHOWN, chatgercep::{self as cg, Rejected}, config::ChatGercep, state::AppState, wa};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, postgres::PgListener, types::{Json, chrono::{DateTime, Utc}}};
use std::time::Duration;

const BATCH: i64 = 200;
/// Impor dan salinan ERP menulis beberapa kali berturut-turut; ditunggu sebentar supaya terkirim sekali.
const SETTLE: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(300);
/// Cadangan bila kabar dari database terlewat.
const IDLE: Duration = Duration::from_secs(6 * 3600);

#[derive(Deserialize)]
struct Order {
    at: i64,
    status: Option<String>,
    items: Vec<String>,
}
/// Pesanan website yang belum dibayar. `payment` dari ERP (lihat `erp::payments`), kosong bila belum sempat ditanyakan.
#[derive(Deserialize)]
struct Bill {
    no: String,
    at: i64,
    total: i64,
    items: Vec<String>,
    payment: Option<Payment>,
}
#[derive(Deserialize)]
struct Payment {
    url: Option<String>,
    until: Option<i64>,
    total: i64,
    items: Vec<PaymentItem>,
}
#[derive(Deserialize)]
struct PaymentItem {
    name: String,
    link: Option<String>,
}
#[derive(sqlx::FromRow)]
struct Buyer {
    phone_key: String,
    at: DateTime<Utc>,
    orders: Json<Vec<Order>>,
    bills: Json<Vec<Bill>>,
    messages: Json<Vec<Value>>,
}

fn status(v: Option<&str>) -> &'static str {
    match v {
        Some("unpaid") => "belum dibayar",
        Some("paid") => "sudah dibayar",
        Some("packed") => "sedang dikemas",
        Some("shipped") => "sudah dikirim",
        Some("completed") => "sudah diterima",
        _ => "",
    }
}
/// Link bayar dan batas waktunya dikirim bersama: mesin AI yang menilai masih berlaku atau tidak, tepat saat menjawab.
fn bill(b: Bill) -> Value {
    let (total, url, until, items) = match b.payment {
        Some(p) => (p.total, p.url, p.until, p.items.into_iter().map(|i| json!({"nama": i.name, "link": i.link})).collect()),
        None => (b.total, None, None, b.items.into_iter().map(|n| json!({"nama": n, "link": null})).collect::<Vec<_>>()),
    };
    json!({"nomor": b.no, "waktu": b.at, "total": total, "produk": items, "bayar": url, "sampai": until})
}
fn context(b: Buyer) -> Value {
    let mut orders = b.orders.0;
    // Kode gudang ("MCT.TB") tidak berarti apa-apa bagi pembeli maupun AI.
    for o in &mut orders {
        o.items.retain(|n| wa::short_name(n).is_some());
    }
    orders.retain(|o| !o.items.is_empty());
    // Yang belum dibayar belum menjadi miliknya, kecuali memang hanya itu.
    if orders.iter().any(|o| o.status.as_deref() != Some("unpaid")) {
        orders.retain(|o| o.status.as_deref() != Some("unpaid"));
    }
    let orders: Vec<Value> = orders.iter().map(|o| json!({"waktu": o.at, "status": status(o.status.as_deref()), "produk": o.items})).collect();
    json!({"telepon": format!("62{}", b.phone_key), "pesanan": orders, "tagihan": b.bills.0.into_iter().map(bill).collect::<Vec<_>>(), "pesan": b.messages.0})
}

/// ERP membiarkan pesanan "dikemas" walau resinya sudah terbit; seperti di rules.rs, yang punya resi dianggap sudah dikirim.
/// Kirim satu kelompok. false = antreannya sudah kosong.
pub async fn push(st: &AppState, c: &ChatGercep) -> anyhow::Result<bool> {
    let rows: Vec<Buyer> = sqlx::query_as(AssertSqlSafe(format!("select q.phone_key, q.at,
            coalesce((select json_agg(o) from (select extract(epoch from o.ordered_at)::bigint as at, case when o.status = 'packed' and o.tracking <> '' then 'shipped' else o.status end as status, array(select i.name from order_items i where i.order_id = o.id order by i.id) as items
                from orders o where o.customer_id = c.id and (not o.cancelled or o.status = 'unpaid') order by o.ordered_at desc, o.id desc limit 5) o), '[]') as orders,
            coalesce((select json_agg(o) from (select o.order_no as no, extract(epoch from o.ordered_at)::bigint as at, o.total, o.payment, array(select i.name from order_items i where i.order_id = o.id order by i.id) as items
                from orders o where o.customer_id = c.id and o.channel = 'website' and o.status = 'unpaid' and o.ordered_at > now() - interval '30 days'
                    and not exists (select 1 from orders n where n.customer_id = c.id and not n.cancelled and n.ordered_at >= o.ordered_at) order by o.ordered_at desc, o.id desc limit 3) o), '[]') as bills,
            coalesce((select json_agg(w) from (select external_id as id, extract(epoch from sent_at)::bigint as waktu, body as teks
                from wa_messages where customer_id = c.id and {SHOWN} and status <> 'failed' order by sent_at desc, id desc limit 6) w), '[]') as messages
        from (select phone_key, at from ai_changes order by at limit $1) q left join customers c on c.phone_key = q.phone_key"))).bind(BATCH).fetch_all(&st.db).await?;
    if rows.is_empty() {
        return Ok(false);
    }
    let (keys, times): (Vec<String>, Vec<DateTime<Utc>>) = rows.iter().map(|r| (r.phone_key.clone(), r.at)).unzip();
    cg::save_buyers(&st.http, c, rows.into_iter().map(context).collect()).await.map_err(|Rejected { text, .. }| anyhow::anyhow!(text))?;
    // Yang berubah lagi selagi dikirim tetap di antrean.
    sqlx::query("delete from ai_changes a using unnest($1::text[], $2::timestamptz[]) s(phone_key, at) where a.phone_key = s.phone_key and a.at = s.at").bind(keys).bind(times).execute(&st.db).await?;
    Ok(true)
}

pub async fn worker(st: AppState) {
    let Some(c) = st.cfg.chat.clone() else { return };
    let mut listener = None;
    let mut last = String::new();
    loop {
        if listener.is_none() {
            listener = match PgListener::connect_with(&st.db).await {
                Ok(mut l) => l.listen("ai_changes").await.is_ok().then_some(l),
                Err(_) => None,
            };
        }
        let problem = loop {
            match push(&st, &c).await {
                Ok(true) => {}
                Ok(false) => break String::new(),
                Err(e) => break format!("{e:#}"),
            }
        };
        if problem != last && !problem.is_empty() {
            tracing::warn!("pesanan untuk AI: {problem}");
        }
        let rest = if problem.is_empty() && listener.is_some() { IDLE } else { RETRY };
        last = problem;
        match &mut listener {
            // Gangguan: kabar baru tidak mempercepat percobaan ulang.
            Some(l) if last.is_empty() => {
                if let Ok(Err(_)) = tokio::time::timeout(rest, l.recv()).await {
                    listener = None;
                }
                tokio::time::sleep(SETTLE).await;
            }
            _ => tokio::time::sleep(rest).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn yang_dikirim_hanya_barang_yang_dikenal_pembeli() {
        let order = |at, status: Option<&str>, items: &[&str]| Order { at, status: status.map(String::from), items: items.iter().map(|s| s.to_string()).collect() };
        let send = |orders| context(Buyer { phone_key: "812".into(), at: Utc::now(), orders: Json(orders), bills: Json(vec![]), messages: Json(vec![]) })["pesanan"].clone();
        assert_eq!(send(vec![order(3, Some("unpaid"), &["Body Wash"]), order(2, Some("shipped"), &["Face Wash", "MCT.TB"]), order(1, None, &["CCS.N"])]), json!([{"waktu": 2, "status": "sudah dikirim", "produk": ["Face Wash"]}]));
        assert_eq!(send(vec![order(3, Some("unpaid"), &["Body Wash"])]), json!([{"waktu": 3, "status": "belum dibayar", "produk": ["Body Wash"]}]));
    }
}
