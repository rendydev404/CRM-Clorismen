//! Membaca pesanan dari MySQL sungguhan yang tabelnya seperti ERP. Dilewati bila ERP_TEST_URL (server MySQL kosong untuk uji) tidak diisi.
use crm::erp;
use sqlx::{MySqlPool, PgPool};

async fn fake(name: &str) -> Option<MySqlPool> {
    let url = std::env::var("ERP_TEST_URL").ok()?;
    let root = MySqlPool::connect(&url).await.expect("MySQL uji");
    for q in [format!("drop database if exists {name}"), format!("create database {name} character set utf8mb4")] {
        sqlx::query(sqlx::AssertSqlSafe(q)).execute(&root).await.unwrap();
    }
    let db = erp::connect(&format!("{}/{name}", url.trim_end_matches('/'))).await.unwrap();
    sqlx::query("create table orders (id bigint unsigned auto_increment primary key, invoice_number varchar(255) unique, channel varchar(255) not null, shop_slot tinyint unsigned null, crm_type varchar(20) null, customer_name varchar(255) not null,
        customer_phone varchar(255) not null, shipping_city varchar(80) null, courier varchar(255) not null default 'J&T Express', tracking_number varchar(255) null, status varchar(255) not null default 'paid', refund_completed_at timestamp null,
        subtotal bigint unsigned not null default 0, ordered_at datetime not null, shipped_at datetime null, updated_at timestamp null, key (updated_at))").execute(&db).await.unwrap();
    sqlx::query("create table order_items (id bigint unsigned auto_increment primary key, order_id bigint unsigned not null, product_name varchar(255) not null, sku varchar(255) null, qty int unsigned not null default 1, key (order_id))").execute(&db).await.unwrap();
    Some(db)
}

#[sqlx::test]
async fn pesanan_erp_disalin_bertahap(pool: PgPool) {
    let Some(my) = fake("crm_uji_erp").await else { return };
    let run = async |q: &'static str| { sqlx::query(q).execute(&my).await.unwrap(); };
    let count = async |q: &'static str| sqlx::query_scalar::<_, i64>(q).fetch_one(&pool).await.unwrap();
    // 700 pesanan di detik yang sama (dua putaran), dan nomor tersensor yang harus dilewati.
    for from in [1, 351] {
        let values = (from..from + 350).map(|i| format!("('CRM-{i}', 'crm', 'retail', 'Orang {i}', '62812{i:08}', 'completed', {i}000, '2026-12-01 09:00:00', '2026-12-01 10:00:00')")).collect::<Vec<_>>().join(",");
        sqlx::query(sqlx::AssertSqlSafe(format!("insert into orders (invoice_number, channel, crm_type, customer_name, customer_phone, status, subtotal, ordered_at, updated_at) values {values}"))).execute(&my).await.unwrap();
    }
    run("insert into orders (invoice_number, channel, shop_slot, crm_type, customer_name, customer_phone, status, subtotal, ordered_at, updated_at) values
        ('SP1', 'shopee', null, null, 'b***i', '62812****90', 'completed', 1, '2026-12-01 09:00:00', '2026-12-05 10:00:00'), ('TT1', 'tiktok', 2, null, 'x', '0800000000', 'completed', 1, '2026-12-01 09:00:00', '2026-12-05 10:00:00'),
        ('TT2', 'tiktok', 2, null, 'Sinta', '(+62)81299990001', 'shipped', 5, '2026-12-01 09:00:00', '2026-12-05 09:00:00'), ('WEB1', 'website_wa', null, null, 'Wati', '081299990002', 'unpaid', 7, '2026-12-04 09:00:00', '2026-12-04 09:00:00'),
        ('CRM-S1', 'crm', null, 'seller', 'Toko A', '081299990003', 'packed', 9, '2026-12-04 09:00:00', '2026-12-04 09:00:00')").await;
    run("insert into order_items (order_id, product_name, sku, qty) select id, 'Serum', 'SR', 2 from orders where invoice_number = 'CRM-S1'").await;
    assert_eq!(erp::pull(&pool, &my).await.unwrap(), 703);
    assert_eq!((count("select count(*) from orders").await, count("select count(*) from customers").await), (703, 703));
    let row: (String, String, bool, String) = sqlx::query_as("select o.channel, o.summary, o.auto, to_char(o.ordered_at at time zone 'Asia/Jakarta', 'YYYY-MM-DD HH24:MI') from orders o where order_no = 'CRM-S1'").fetch_one(&pool).await.unwrap();
    assert_eq!(row, ("seller".into(), "Serum x2".into(), true, "2026-12-04 09:00".into()));
    assert_eq!((count("select count(*) from orders where channel = 'tiktok2'").await, count("select count(*) from orders where channel = 'website' and status = 'unpaid' and cancelled").await), (1, 1));

    // Tidak ada yang berubah: tidak membaca apa-apa. Setelah itu hanya yang berubah.
    assert_eq!(erp::pull(&pool, &my).await.unwrap(), 0);
    run("update orders set status = 'paid', updated_at = '2026-12-05 09:59:30' where invoice_number = 'WEB1'").await;
    assert_eq!(erp::pull(&pool, &my).await.unwrap(), 1, "yang selesai sedikit terlambat tetap terbaca");
    assert_eq!(count("select total_spent from customers where name = 'Wati'").await, 7);
    run("update orders set status = 'shipped', tracking_number = 'JX1', updated_at = '2026-12-06 08:00:00' where invoice_number = 'CRM-1'").await;
    erp::pull(&pool, &my).await.unwrap();
    assert_eq!(count("select count(*) from orders where tracking = 'JX1' and status = 'shipped'").await, 1);

    // Yang dihapus di ERP ikut hilang, kecuali daftarnya kosong (gangguan).
    run("delete from orders where invoice_number = 'CRM-2'").await;
    assert_eq!(erp::prune(&pool, &my).await.unwrap(), 1);
    run("delete from orders").await;
    assert_eq!(erp::prune(&pool, &my).await.unwrap(), 0);
    assert_eq!(count("select count(*) from orders").await, 702);
    run("drop database crm_uji_erp").await;
}

/// Pekerja aslinya: diam selama tidak ada kabar, menyalin begitu dikabari, dan menghapus yang dihapus di ERP.
#[sqlx::test]
async fn erp_dibaca_hanya_saat_ada_kabar(pool: PgPool) {
    let Some(my) = fake("crm_uji_kabar").await else { return };
    let add = async |id: i64| { sqlx::query("insert into orders (id, invoice_number, channel, crm_type, customer_name, customer_phone, status, subtotal, ordered_at, updated_at) values (?, ?, 'crm', 'retail', 'Budi', ?, 'completed', 5, now(), now())").bind(id).bind(format!("CRM-{id}")).bind(format!("62812{id:08}")).execute(&my).await.unwrap(); };
    let st = crm::state::AppState { erp: Some(my.clone()), ..crm::state::AppState::for_test(pool.clone(), crm::config::Config::for_test()).await };
    let copied = async || sqlx::query_scalar::<_, i64>("select count(*) from orders").fetch_one(&pool).await.unwrap();
    let becomes = async |n: i64| { for _ in 0..80 { if copied().await == n { return true } tokio::time::sleep(std::time::Duration::from_millis(100)).await } false };
    add(1).await;
    let job = tokio::spawn(erp::worker(st.clone()));
    assert!(becomes(1).await, "server baru menyala: yang terlewat langsung disalin");
    add(2).await;
    add(3).await;
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    assert_eq!(copied().await, 1, "tanpa kabar ERP tidak ditanya");
    st.erp_wake.notify_one();
    assert!(becomes(3).await);
    sqlx::query("delete from orders where id = 2").execute(&my).await.unwrap();
    st.erp_deleted.store(true, std::sync::atomic::Ordering::Relaxed);
    st.erp_wake.notify_one();
    assert!(becomes(2).await);
    job.abort();
    sqlx::query("drop database crm_uji_kabar").execute(&my).await.unwrap();
}
