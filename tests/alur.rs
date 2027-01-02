//! Uji lewat HTTP terhadap PostgreSQL sungguhan. SendWia diganti server tiruan, jadi tidak ada pesan yang benar-benar keluar.
use axum::{Json, Router, body::Body, extract::{Path, Query, State}, http::{Request, StatusCode, header}, response::IntoResponse, routing::{get, post}};
use crm::{app, auth, config::{ChatGercep, Config, SendWia}, state::AppState, wa};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

struct Uji {
    st: AppState,
    app: Router,
    cookie: String,
}

async fn send(app: &Router, method: &str, path: &str, cookie: &str, body: Option<Value>) -> (StatusCode, Value, Option<String>) {
    let mut r = Request::builder().method(method).uri(format!("/api{path}")).header(header::COOKIE, cookie).header("x-crm", "1");
    if body.is_some() {
        r = r.header(header::CONTENT_TYPE, "application/json");
    }
    let res = app.clone().oneshot(r.body(body.map_or(Body::empty(), |b| Body::from(b.to_string()))).unwrap()).await.unwrap();
    let set = res.headers().get(header::SET_COOKIE).map(|c| c.to_str().unwrap().split(';').next().unwrap().to_string());
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 50 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), set)
}

impl Uji {
    async fn new(pool: PgPool, cfg: Config) -> Self {
        let st = AppState::for_test(pool, cfg).await;
        for (email, role) in [("admin@uji.test", "admin"), ("cs@uji.test", "cs")] {
            auth::insert_user(&st.db, auth::UserInput { name: role.into(), email: email.into(), role: role.into(), active: true, password: "kata-sandi-uji".into() }).await.unwrap();
        }
        let app = app(st.clone());
        let mut u = Uji { st, app, cookie: String::new() };
        u.cookie = u.login("admin@uji.test").await;
        u
    }
    /// Server lain di atas database yang sama; penggunanya sudah ada.
    async fn login_only(pool: PgPool, cfg: Config) -> Self {
        let st = AppState::for_test(pool, cfg).await;
        let app = app(st.clone());
        let mut u = Uji { st, app, cookie: String::new() };
        u.cookie = u.login("admin@uji.test").await;
        u
    }
    async fn login(&self, email: &str) -> String {
        let (s, _, c) = send(&self.app, "POST", "/auth/login", "", Some(json!({"email": email, "password": "kata-sandi-uji"}))).await;
        assert_eq!(s, StatusCode::OK);
        c.unwrap()
    }
    async fn get(&self, path: &str) -> Value {
        let (s, v, _) = send(&self.app, "GET", path, &self.cookie, None).await;
        assert_eq!(s, StatusCode::OK, "{path}: {v}");
        v
    }
    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let (s, v, _) = send(&self.app, method, path, &self.cookie, Some(body)).await;
        (s, v)
    }
    async fn upload(&self, name: &str, bytes: &[u8]) -> (StatusCode, Value) {
        let mut b = format!("--X\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\r\n").into_bytes();
        b.extend_from_slice(bytes);
        b.extend_from_slice(b"\r\n--X--\r\n");
        let r = Request::builder().method("POST").uri("/api/imports").header(header::COOKIE, &self.cookie).header("x-crm", "1").header(header::CONTENT_TYPE, "multipart/form-data; boundary=X").body(Body::from(b)).unwrap();
        let res = self.app.clone().oneshot(r).await.unwrap();
        let s = res.status();
        (s, serde_json::from_slice(&axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null))
    }
    /// Unggah lalu terapkan dengan tebakan kolom bawaan.
    async fn import(&self, name: &str, text: &str, send: bool) -> Value {
        let (s, token) = self.upload(name, text.as_bytes()).await;
        assert_eq!(s, StatusCode::OK, "{token}");
        let token = token.as_str().unwrap();
        let info = self.get(&format!("/uploads/{token}")).await;
        let (s, v) = self.call("POST", &format!("/uploads/{token}/apply"), json!({"channel": info["channel"], "mapping": info["mapping"], "send": send, "consent": send})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }
    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.st.db).await.unwrap()
    }
    /// Ambil template dari SendWia tiruan, isi penandanya, lalu pakai.
    async fn template(&self) -> i64 {
        assert_eq!(self.call("POST", "/wa/templates/sync", json!({})).await.0, StatusCode::OK);
        let list = self.get("/wa/templates").await;
        let t = list.as_array().unwrap().iter().find(|t| t["name"] == "halo_pelanggan").unwrap().clone();
        let id = t["id"].as_i64().unwrap();
        let (s, v) = self.call("PUT", &format!("/wa/templates/{id}"), json!({"name": "", "category": t["category"], "body": t["body"], "footer": t["footer"], "params": ["nama", "produk", "toko"]})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(self.call("PUT", "/wa/rules/thanks", json!({"template_id": id})).await.0, StatusCode::NO_CONTENT);
        id
    }
    async fn limits(&self, extra: Value) -> (StatusCode, Value) {
        let mut s = json!({"daily_limit": 100, "start_hour": 0, "end_hour": 24});
        for (k, v) in extra.as_object().unwrap() {
            s[k] = v.clone();
        }
        self.call("PUT", "/wa/limits", s).await
    }
    /// Kabar dari SendWia, bertanda tangan benar kecuali rahasianya diganti.
    async fn hook(&self, kind: &str, data: Value, secret: &str) -> StatusCode {
        let body = json!({"type": kind, "data": data}).to_string();
        let t = chrono::Utc::now().timestamp();
        let mut m = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        m.update(format!("{t}.{body}").as_bytes());
        let r = Request::builder().method("POST").uri("/api/webhooks/sendwia").header("x-sendwia-signature", format!("t={t},v1={}", hex::encode(m.finalize().into_bytes()))).body(Body::from(body)).unwrap();
        self.app.clone().oneshot(r).await.unwrap().status()
    }
    async fn switch(&self, on: bool) -> StatusCode {
        self.call("PUT", "/wa/enabled", json!({"enabled": on})).await.0
    }
    async fn settings(&self, extra: Value) {
        self.template().await;
        assert_eq!(self.limits(extra).await.0, StatusCode::OK);
        assert_eq!(self.switch(true).await, StatusCode::OK);
    }
    /// Lewati jeda antar pesan.
    async fn tick(&self) -> bool {
        sqlx::query("update wa_messages set sent_at = sent_at - interval '1 minute' where sent_at is not null").execute(&self.st.db).await.unwrap();
        wa::tick(&self.st).await.unwrap()
    }
}

const SHOPEE: &str = "No. Pesanan,Status Pesanan,Waktu Pesanan Dibuat,Nama Produk,Jumlah,Total Pembayaran,Nama Penerima,No. Telepon,Kota/Kabupaten
S1,Selesai,2026-11-02 10:00,Brightening Serum,2,150.000,Budi Santoso,6281234567890,KOTA BANDUNG
S1,Selesai,2026-11-02 10:00,Charcoal Soap,1,150.000,Budi Santoso,6281234567890,KOTA BANDUNG
S2,Selesai,2026-11-20 10:00,SC Serum,1,99.000,Budi S,0812-3456-7890,KOTA BANDUNG
S3,Selesai,2026-11-21 10:00,SC Serum,1,99.000,Tini,081200002222,KOTA DEPOK
S4,Dibatalkan,2026-11-21 10:00,SC Serum,1,99.000,Batal,081200009999,KOTA DEPOK
S5,Selesai,2026-11-21 10:00,SC Serum,1,99.000,S***i,62812****22,KOTA DEPOK
";

/// SHOPEE dengan tanggal beberapa hari terakhir, supaya masih pantas dikirimi ucapan terima kasih.
fn shopee() -> String {
    let day = |n: i64| (crm::period::today() - chrono::Duration::days(n)).to_string();
    SHOPEE.replace("2026-11-02", &day(6)).replace("2026-11-20", &day(3)).replace("2026-11-21", &day(2))
}
/// "Nama,08…" per baris menjadi pesanan kemarin.
fn yesterday(rows: &str) -> String {
    let day = crm::period::today() - chrono::Duration::days(1);
    let lines: String = rows.lines().map(|l| format!("O-{},{day} 10:00,{l}\n", l.split(',').next_back().unwrap())).collect();
    format!("No. Pesanan,Waktu Pesanan Dibuat,Nama,No HP\n{lines}")
}

type Seen = Arc<Mutex<Vec<Value>>>;
/// SendWia tiruan: mencatat kiriman, menjawab sesuai nomor tujuannya, dan menyimpan template.
async fn sendwia() -> (SendWia, Seen) {
    type Db = Arc<Mutex<Vec<Value>>>;
    type S = (Seen, Db);
    let err = |status: u16, code: &str, m: &str| (StatusCode::from_u16(status).unwrap(), Json(json!({"error": {"code": code, "message": m}}))).into_response();
    let messages = move |State((seen, _)): State<S>, Json(b): Json<Value>| async move {
        let to = b["to"].as_str().unwrap().to_string();
        let n = { let mut s = seen.lock().unwrap(); s.push(b); s.len() };
        match &to[to.len() - 4..] {
            "0131" => err(422, "recipient_not_on_whatsapp", "Nomor ini tidak bisa menerima pesan"),
            "0429" => err(429, "rate_limited", "Terlalu cepat"),
            t if t.ends_with("777") => err(422, "unknown_error", "Tidak dikenal"),
            "0132" => err(422, "insufficient_balance", "x"),
            _ => Json(json!({"data": {"message_id": format!("wamid.{n}"), "charge": {"total": 666}}})).into_response(),
        }
    };
    let list = |State((_, db)): State<S>| async move { Json(json!({"data": {"object": "list", "data": *db.lock().unwrap()}})) };
    let create = |State((_, db)): State<S>, Json(b): Json<Value>| async move {
        let mut db = db.lock().unwrap();
        let t = json!({"id": 100 + db.len(), "name": b["name"], "meta_name": b["meta_name"], "language": "id", "category": b["category"], "status": "PENDING", "type": "text", "body": b["body"], "footer": b["footer"], "variables": []});
        db.push(t.clone());
        Json(json!({"data": t}))
    };
    let one = |State((_, db)): State<S>, Path(id): Path<i64>| async move { Json(json!({"data": db.lock().unwrap().iter().find(|t| t["id"] == id)})) };
    let drop = |State((_, db)): State<S>, Path(id): Path<i64>| async move { db.lock().unwrap().retain(|t| t["id"] != id); Json(json!({"data": {}})) };
    let first = json!([
        {"id": 1, "name": "Halo", "meta_name": "halo_pelanggan", "language": "id", "category": "MARKETING", "status": "APPROVED", "type": "text", "body": "Halo {{var1}}, terima kasih sudah beli {{var2}} di {{var3}}.", "footer": null, "variables": [{"example": "Rina"}, {"example": "Serum"}, {"example": "Shopee"}]},
        {"id": 2, "name": "gambar", "meta_name": "gambar", "language": "id", "category": "MARKETING", "status": "APPROVED", "type": "image", "body": "Halo semua", "variables": []},
    ]);
    let seen = Seen::default();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let r = Router::new().route("/api/v2/messages", post(messages)).route("/api/v2/templates", get(list).post(create)).route("/api/v2/templates/{id}", get(one).delete(drop))
        .with_state((seen.clone(), Arc::new(Mutex::new(first.as_array().unwrap().clone()))));
    tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
    (SendWia { base, key: "key-uji".into(), account: "acc_uji".into(), live: true }, seen)
}
async fn with_meta(pool: PgPool) -> (Uji, Seen) {
    let (m, seen) = sendwia().await;
    (Uji::new(pool, Config { wa: Some(m), ..Config::for_test() }).await, seen)
}

#[sqlx::test]
async fn login_sesi_dan_hak_akses(pool: PgPool) {
    let u = Uji::new(pool, Config::for_test()).await;
    for path in ["/home/now", "/home/growth", "/customers", "/customers/1", "/imports", "/wa", "/users", "/chats", "/chats/1", "/erp", "/search?q=bu"] {
        assert_eq!(send(&u.app, "GET", path, "", None).await.0, StatusCode::UNAUTHORIZED, "{path}");
    }
    // Tur panduan ditawarkan sampai dilihat, per akun.
    assert_eq!(u.get("/auth/me").await["toured"], false);
    assert_eq!(u.call("POST", "/auth/toured", json!({})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(u.get("/auth/me").await["toured"], true);
    let other = u.login("cs@uji.test").await;
    assert_eq!(send(&u.app, "GET", "/auth/me", &other, None).await.1["toured"], false);
    let cs = u.login("cs@uji.test").await;
    for (m, path, body) in [("GET", "/users", None), ("POST", "/users", Some(json!({"name": "x", "email": "x@x.id", "role": "admin", "active": true, "password": "12345678"}))), ("POST", "/imports/1/revert", None), ("POST", "/wa/test", Some(json!({"phone": "0812"}))), ("PUT", "/wa/enabled", Some(json!({"enabled": false}))), ("PUT", "/wa/limits", Some(json!({"daily_limit": 1, "start_hour": 1, "end_hour": 2})))] {
        assert_eq!(send(&u.app, m, path, &cs, body).await.0, StatusCode::FORBIDDEN, "{m} {path}");
    }
    // Tanpa header X-CRM permintaan dari situs lain ditolak.
    let r = Request::builder().method("POST").uri("/api/auth/logout").header(header::COOKIE, &u.cookie).body(Body::empty()).unwrap();
    assert_eq!(u.app.clone().oneshot(r).await.unwrap().status(), StatusCode::FORBIDDEN);
    // Akun dinonaktifkan: sesinya langsung mati.
    let id = u.count("select id from users where role = 'cs'").await;
    assert_eq!(u.call("PUT", &format!("/users/{id}"), json!({"name": "cs", "email": "cs@uji.test", "role": "cs", "active": false, "password": ""})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(send(&u.app, "GET", "/customers", &cs, None).await.0, StatusCode::UNAUTHORIZED);
    // Admin tidak bisa mengunci diri sendiri.
    let me = u.get("/auth/me").await["id"].clone();
    assert_eq!(u.call("PUT", &format!("/users/{me}"), json!({"name": "a", "email": "admin@uji.test", "role": "cs", "active": true, "password": ""})).await.0, StatusCode::BAD_REQUEST);
    // Salah kata sandi berkali-kali: dikunci, juga untuk kata sandi yang benar.
    for _ in 0..8 {
        assert_eq!(send(&u.app, "POST", "/auth/login", "", Some(json!({"email": "admin@uji.test", "password": "salah"}))).await.0, StatusCode::BAD_REQUEST);
    }
    assert_eq!(send(&u.app, "POST", "/auth/login", "", Some(json!({"email": "admin@uji.test", "password": "kata-sandi-uji"}))).await.0, StatusCode::TOO_MANY_REQUESTS);
    // Ganti kata sandi mengeluarkan perangkat lain, bukan perangkat ini.
    assert_eq!(u.call("POST", "/auth/password", json!({"current": "salah", "new": "sandi-baru-1"})).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(u.call("POST", "/auth/password", json!({"current": "kata-sandi-uji", "new": "sandi-baru-1"})).await.0, StatusCode::NO_CONTENT);
    u.get("/customers").await;
    assert_eq!(u.call("POST", "/auth/logout", json!({})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(send(&u.app, "GET", "/customers", &u.cookie, None).await.0, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn impor_dari_pratinjau_sampai_dibatalkan(pool: PgPool) {
    let (u, _) = with_meta(pool).await;
    u.template().await;
    let file = shopee();
    let (_, token) = u.upload("Order.shopee.csv", file.as_bytes()).await;
    let token = token.as_str().unwrap().to_string();
    let info = u.get(&format!("/uploads/{token}")).await;
    assert_eq!((info["channel"].as_str(), info["rows"].as_i64()), (Some("shopee"), Some(6)));
    let (s, p) = u.call("POST", &format!("/uploads/{token}/preview"), json!({"channel": "shopee", "mapping": info["mapping"]})).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!((p["orders_new"].as_i64(), p["customers_new"].as_i64(), p["messages"].as_i64(), p["cancelled"].as_i64(), p["skipped"]["masked"].as_i64()), (Some(3), Some(2), Some(2), Some(1), Some(1)));
    assert_eq!(u.count("select count(*) from customers").await, 0, "pratinjau tidak menulis apa pun");

    // CS lain tidak bisa membuka unggahan ini; kirim tanpa persetujuan ditolak dan tidak ada yang tersimpan.
    let cs = u.login("cs@uji.test").await;
    assert_eq!(send(&u.app, "GET", &format!("/uploads/{token}"), &cs, None).await.0, StatusCode::BAD_REQUEST);
    let path = format!("/uploads/{token}/apply");
    assert_eq!(u.call("POST", &path, json!({"channel": "shopee", "mapping": info["mapping"], "send": true, "consent": false})).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    let body = json!({"channel": "shopee", "mapping": info["mapping"], "send": true, "consent": true});
    // Tombol ditekan dua kali bersamaan: hanya satu yang masuk.
    let (a, b) = tokio::join!(u.call("POST", &path, body.clone()), u.call("POST", &path, body.clone()));
    assert_eq!([a.0, b.0].iter().filter(|s| **s == StatusCode::OK).count(), 1, "{a:?} {b:?}");
    assert_eq!(u.count("select count(*) from imports").await, 1);

    let c = u.get("/customers?sort=belanja").await;
    assert_eq!(c["counts"]["all"], 2);
    let budi = &c["rows"][0];
    assert_eq!((budi["name"].as_str(), budi["phone"].as_str(), budi["orders_count"].as_i64(), budi["total_spent"].as_i64(), budi["wa_status"].as_str()), (Some("Budi S"), Some("081234567890"), Some(2), Some(249_000), Some("scheduled")));
    let d = u.get(&format!("/customers/{}", budi["id"])).await;
    assert_eq!((d["orders_total"].as_i64(), d["orders"][1]["summary"].as_str(), d["favourites"][0]["name"].as_str()), (Some(2), Some("Brightening Serum x2, Charcoal Soap"), Some("Brightening Serum")));

    // Berkas yang sama lagi, kini S3 dibatalkan pembeli: tidak ada yang dobel, tidak ada pesan kedua.
    let again = u.import("shopee.csv", &file.replace("S3,Selesai", "S3,Dibatalkan"), true).await;
    assert_eq!((again["orders_new"].as_i64(), again["orders_updated"].as_i64(), again["customers_new"].as_i64(), again["messages"].as_i64()), (Some(0), Some(3), Some(0), Some(0)));
    // S3 satu-satunya pesanan Tini: pesannya yang masih menunggu tidak jadi dikirim.
    assert_eq!((u.count("select count(*) from orders").await, u.count("select count(*) from order_items").await, u.count("select count(*) from wa_messages").await), (3, 4, 1));
    assert_eq!(u.count("select total_spent from customers where name = 'Tini'").await, 0);

    // Membatalkan impor pertama tidak menyentuh yang juga dibawa impor kedua.
    let first = u.count("select min(id) from imports").await;
    assert_eq!(u.call("POST", &format!("/imports/{first}/revert"), json!({})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(u.call("POST", &format!("/imports/{first}/revert"), json!({})).await.0, StatusCode::CONFLICT);
    // S1 dan S2 dibawa keduanya; S3 di impor kedua sudah batal, jadi hanya milik impor pertama. Tini tidak punya apa-apa lagi.
    assert_eq!((u.count("select count(*) from orders").await, u.count("select count(*) from customers").await, u.count("select count(*) from wa_messages where status = 'scheduled'").await), (2, 1, 1));

    // Impor kedua ikut dibatalkan: pelanggan yang diberi catatan tetap ada.
    let id = budi["id"].clone();
    assert_eq!(u.call("PUT", &format!("/customers/{id}"), json!({"note": "Kulit berminyak"})).await.0, StatusCode::NO_CONTENT);
    let second = again["id"].clone();
    assert_eq!(u.call("POST", &format!("/imports/{second}/revert"), json!({})).await.0, StatusCode::NO_CONTENT);
    assert_eq!((u.count("select count(*) from orders").await, u.count("select count(*) from wa_messages where status = 'scheduled'").await, u.count("select count(*) from customers where note <> ''").await), (0, 0, 1));
    assert_eq!(u.count("select sum(total_spent)::bigint from customers").await, 0);
}

#[sqlx::test]
async fn impor_ulang_menjaga_data_yang_lebih_baik(pool: PgPool) {
    let u = Uji::new(pool, Config::for_test()).await;
    let head = "No. Pesanan,Status Pesanan,Waktu Pesanan Dibuat,Nama Produk,Total Pembayaran,Nama Penerima,No. Telepon,Kota/Kabupaten\n";
    u.import("shopee.csv", &format!("{head}N1,Selesai,2026-12-01 10:00,Serum,100.000,budi_shop88,081200000001,KOTA DEPOK\n"), true).await;
    let id = u.count("select id from customers").await;
    // Arsip yang lebih tua tidak mengganti kontak terbaru.
    u.import("arsip.csv", &format!("{head}N0,Selesai,2026-10-01 10:00,Serum,50.000,Budi Lama,081200000001,KOTA LAMA\n"), true).await;
    let c = u.get(&format!("/customers/{id}")).await["profile"].clone();
    assert_eq!((c["name"].as_str(), c["city"].as_str(), c["total_spent"].as_i64()), (Some("budi_shop88"), Some("KOTA DEPOK"), Some(150_000)));
    // Nama yang diperbaiki CS bertahan; isian yang tidak dikirim tidak berubah.
    assert_eq!(u.call("PUT", &format!("/customers/{id}"), json!({"name": "Budi Santoso", "opted_out": true})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(u.call("PUT", &format!("/customers/{id}"), json!({"note": "VIP"})).await.0, StatusCode::NO_CONTENT);
    u.import("baru.csv", &format!("{head}N2,Selesai,2026-12-20 10:00,Serum,70.000,budi_shop88,081200000001,KOTA BOGOR\n"), true).await;
    let c = u.get(&format!("/customers/{id}")).await["profile"].clone();
    assert_eq!((c["name"].as_str(), c["city"].as_str(), c["note"].as_str(), c["opted_out"].as_bool()), (Some("Budi Santoso"), Some("KOTA BOGOR"), Some("VIP"), Some(true)));
    // Pesanan batal dengan nomor HP yang sudah disensor tetap menandai pesanannya.
    u.import("batal.csv", &format!("{head}N2,Dibatalkan,2026-12-20 10:00,Serum,70.000,b***8,62812****01,KOTA BOGOR\n"), false).await;
    assert_eq!(u.count("select total_spent from customers").await, 150_000);

    // Tanpa tanggal: pratinjau memberi tahu, dan tanggal yang sudah benar tidak tertimpa.
    let (_, token) = u.upload("shopee.csv", b"No. Pesanan,Total Pembayaran,No. Telepon\nN1,120.000,081200000001\nN9,10.000,081200000002\n").await;
    let path = format!("/uploads/{}", token.as_str().unwrap());
    let info = u.get(&path).await;
    let (_, p) = u.call("POST", &format!("{path}/preview"), json!({"channel": "shopee", "mapping": info["mapping"]})).await;
    assert_eq!(p["undated"], 2);
    let (s, _) = u.call("POST", &format!("{path}/apply"), json!({"channel": "shopee", "mapping": info["mapping"], "send": false, "consent": false})).await;
    assert_eq!(s, StatusCode::OK);
    let row: (String, i64) = sqlx::query_as("select ordered_at::date::text, total from orders where order_no = 'N1'").fetch_one(&u.st.db).await.unwrap();
    assert_eq!(row, ("2026-12-01".into(), 120_000));
}

#[sqlx::test]
async fn berkas_excel_dan_berkas_yang_salah(pool: PgPool) {
    let u = Uji::new(pool, Config::for_test()).await;
    let mut book = rust_xlsxwriter::Workbook::new();
    book.add_worksheet().write(0, 0, "Petunjuk").unwrap();
    let s = book.add_worksheet();
    for (i, h) in ["Laporan pelanggan"].iter().enumerate() {
        s.write(0, i as u16, *h).unwrap();
    }
    for (i, h) in ["Nama", "No HP", "Tanggal", "Produk", "Total"].iter().enumerate() {
        s.write(1, i as u16, *h).unwrap();
    }
    let date = rust_xlsxwriter::Format::new().set_num_format("dd/mm/yyyy");
    s.write(2, 0, "Rudi").unwrap();
    s.write(2, 1, 6281200003333_f64).unwrap();
    s.write_with_format(2, 2, rust_xlsxwriter::ExcelDateTime::from_ymd(2026, 11, 5).unwrap(), &date).unwrap();
    s.write(2, 3, "Serum").unwrap();
    s.write(2, 4, 85000).unwrap();
    s.write(5000, 16383, "sel nyasar").unwrap();
    let bytes = book.save_to_buffer().unwrap();
    let (code, token) = u.upload("Pelanggan.XLSX", &bytes).await;
    assert_eq!(code, StatusCode::OK, "{token}");
    let info = u.get(&format!("/uploads/{}", token.as_str().unwrap())).await;
    let (code, v) = u.call("POST", &format!("/uploads/{}/apply", token.as_str().unwrap()), json!({"channel": "tokopedia", "mapping": info["mapping"], "send": false, "consent": false})).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let row: (String, i64, String) = sqlx::query_as("select c.phone, o.total, o.ordered_at::date::text from customers c join orders o on o.customer_id = c.id").fetch_one(&u.st.db).await.unwrap();
    assert_eq!(row, ("081200003333".into(), 85_000, "2026-11-05".into()));
    assert_eq!(u.count("select count(*) from wa_messages").await, 0, "tanpa centang kirim tidak ada pesan");

    // Titik koma, tanda kutip Excel, dan huruf Latin-1.
    let latin: Vec<u8> = "Laporan Penjualan November 2026\nNama;Nomor HP\nAndr\u{e9};'081200004444\n".chars().map(|c| c as u8).collect();
    let (code, token) = u.upload("a.csv", &latin).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(u.get(&format!("/uploads/{}", token.as_str().unwrap())).await["sample"][0], json!(["Andr\u{e9}", "081200004444"]));
    for (name, bytes) in [("foto.png", &b"xx"[..]), ("a.xlsx", b"bukan excel"), ("a.csv", b""), ("a.csv", b"Nama,HP\n")] {
        assert_eq!(u.upload(name, bytes).await.0, StatusCode::BAD_REQUEST, "{name}");
    }
}

#[sqlx::test]
async fn pesan_pertama_hanya_sekali_per_pelanggan(pool: PgPool) {
    let (u, seen) = with_meta(pool).await;
    u.import("shopee.csv", &shopee(), true).await;
    assert!(!u.tick().await, "sakelar bawaan mati: tidak ada yang terkirim");
    u.settings(json!({})).await;
    assert!(u.tick().await && u.tick().await);
    assert!(!u.tick().await, "antrean habis");
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        let budi = seen.iter().find(|b| b["to"] == "6281234567890").unwrap();
        assert_eq!((budi["from"].as_str(), budi["template_id"].as_i64(), budi["max_charge_idr"].is_i64()), (Some("acc_uji"), Some(1), true));
        assert_eq!(budi["components"], json!( [{"type": "body", "parameters": [{"type": "text", "text": "Budi"}, {"type": "text", "text": "SC Serum"}, {"type": "text", "text": "Shopee"}]}]));
    }
    // Pesanan baru dari orang yang sama di hari yang sama, dari toko lain: tidak ada pesan kedua.
    u.import("tiktok.csv", &format!("Order ID,Order Status,Created Time,Product Name,Order Amount,Recipient,Phone #\nT1,Completed,{} 10:00:00,Sabun,50000,Budi,(+62)81234567890\n", (crm::period::today() - chrono::Duration::days(1)).format("%d/%m/%Y")), true).await;
    assert!(!u.tick().await);
    let p = u.get("/wa?status=sent").await;
    assert_eq!((p["counts"]["sent"].as_i64(), p["counts"]["today"].as_i64(), p["total"].as_i64()), (Some(2), Some(2), Some(2)));
    assert_eq!(p["rows"][0]["body"], "Halo Budi, terima kasih sudah beli SC Serum di Shopee.");

    // Status dari webhook: harus bertanda tangan, dan tidak mundur.
    let status = |s: &str| json!({"message_id": "wamid.1", "status": s});
    assert_eq!(u.hook("message.status", status("read"), "salah").await, StatusCode::FORBIDDEN);
    for s in ["read", "delivered", "sent"] {
        assert_eq!(u.hook("message.status", status(s), "rahasia-uji").await, StatusCode::OK);
    }
    assert_eq!(u.count("select count(*) from wa_messages where status = 'read'").await, 1);
    // Balas STOP: tidak dihubungi lagi.
    assert_eq!(u.hook("contact.opted_out", json!({"phone": "6281234567890"}), "rahasia-uji").await, StatusCode::OK);
    assert_eq!(u.count("select count(*) from customers where opted_out and phone = '081234567890'").await, 1);
}

#[sqlx::test]
async fn gagal_batas_harian_dan_minta_tidak_dihubungi(pool: PgPool) {
    let (u, seen) = with_meta(pool).await;
    u.settings(json!({"daily_limit": 1})).await;
    u.import("a.csv", &yesterday("Satu,081200000001\nDua,081200000002\n"), true).await;
    assert!(u.tick().await);
    assert!(!u.tick().await, "batas harian tercapai");
    u.settings(json!({})).await;
    // Minta tidak dihubungi sesudah dijadwalkan.
    sqlx::query("update customers set opted_out = true where name = 'Dua'").execute(&u.st.db).await.unwrap();
    assert!(!u.tick().await);
    assert_eq!(u.count("select count(*) from wa_messages where status = 'skipped'").await, 1);
    let id = u.count("select id from wa_messages where status = 'skipped'").await;
    assert_eq!(u.call("POST", &format!("/wa/{id}/retry"), json!({})).await.0, StatusCode::CONFLICT);

    // Nomor tanpa WhatsApp: hanya pesan itu yang gagal. Terlalu cepat: ditunda.
    u.import("b.csv", &yesterday("Tanpa WA,081200000131\nCepat,081200000429\n"), true).await;
    assert!(u.tick().await && u.tick().await);
    assert_eq!(u.count("select count(*) from wa_messages where status = 'failed' and error like '%Nomor ini%'").await, 1);
    assert_eq!(u.count("select count(*) from wa_messages where status = 'scheduled' and send_at > now() + interval '9 minutes' and sent_at is null").await, 1);

    // Saldo habis: berhenti sendiri, pesannya kembali mengantre, alasannya tampil.
    u.import("c.csv", &yesterday("Template,081200000132\nLain,081200000903\n"), true).await;
    assert!(u.tick().await);
    let n = seen.lock().unwrap().len();
    assert!(!u.tick().await, "sudah berhenti");
    assert_eq!(seen.lock().unwrap().len(), n);
    let now = u.get("/home/now").await;
    assert_eq!((now["wa_enabled"].as_bool(), now["wa_paused"].as_str()), (Some(false), Some("Saldo SendWia tidak cukup. Isi saldo dulu di SendWia.")));
    assert_eq!(u.count("select count(*) from wa_messages where status = 'scheduled'").await, 3);
}

#[sqlx::test]
async fn masalah_akun_menghentikan_antrean(pool: PgPool) {
    let (u, _) = with_meta(pool).await;
    u.settings(json!({})).await;
    // Ditolak dengan alasan yang tidak dikenal untuk semua orang: berhenti setelah 5 kali, bukan menghabiskan antrean.
    let rows: String = (0..9).map(|i| format!("Orang {i},08120000{i}777\n")).collect();
    u.import("a.csv", &yesterday(&rows), true).await;
    for _ in 0..5 {
        assert!(u.tick().await);
    }
    assert!(!u.tick().await);
    let w = u.get("/wa").await;
    assert_eq!((w["counts"]["failed"].as_i64(), w["counts"]["scheduled"].as_i64(), w["counts"]["today"].as_i64(), w["settings"]["enabled"].as_bool()), (Some(5), Some(4), Some(0), Some(false)));
    assert!(w["rows"].as_array().unwrap().iter().any(|r| r["error"].as_str().is_some_and(|e| e.contains("Tidak dikenal"))));

    // Kunci pengiriman sama saat diulang otomatis, dan berganti saat orang menekan "Kirim lagi".
    let id = u.count("select min(id) from wa_messages where status = 'failed'").await;
    assert_eq!(u.call("POST", &format!("/wa/{id}/retry"), json!({})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(u.count("select round::bigint from wa_messages order by id limit 1").await + u.count("select attempts::bigint from wa_messages order by id limit 1").await, 1);
    // Kabar gagal lewat webhook membawa alasannya.
    sqlx::query("delete from customers").execute(&u.st.db).await.unwrap();
    u.import("b.csv", &yesterday("Baik,081200000001\n"), true).await;
    assert_eq!(u.switch(true).await, StatusCode::OK);
    assert!(u.tick().await);
    let ext: String = sqlx::query_scalar("select external_id from wa_messages").fetch_one(&u.st.db).await.unwrap();
    assert_eq!(u.hook("message.failed", json!({"message_id": ext, "error": {"message": "[131049] tidak diantar"}}), "rahasia-uji").await, StatusCode::OK);
    let w = u.get("/wa").await;
    assert_eq!((w["rows"][0]["status"].as_str(), w["rows"][0]["error"].as_str()), (Some("failed"), Some("[131049] tidak diantar")));
}

#[sqlx::test]
async fn pengaturan_wa_diperiksa(pool: PgPool) {
    let u = Uji::new(pool.clone(), Config::for_test()).await;
    assert_eq!(u.switch(true).await, StatusCode::BAD_REQUEST, "tanpa API key tidak bisa dinyalakan");
    assert_eq!(u.call("POST", "/wa/templates/sync", json!({})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(u.limits(json!({"start_hour": 20, "end_hour": 8})).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    // Server yang tidak boleh mengirim (komputer pengembang): sakelar ditolak, dan antrean diam walau sakelarnya telanjur menyala.
    let (sw, seen) = sendwia().await;
    let u = Uji::login_only(pool, Config { wa: Some(SendWia { live: false, ..sw }), ..Config::for_test() }).await;
    u.template().await;
    assert_eq!(u.switch(true).await, StatusCode::BAD_REQUEST);
    sqlx::query("update settings set value = value || '{\"enabled\": true, \"start_hour\": 0, \"end_hour\": 24}' where key = 'wa'").execute(&u.st.db).await.unwrap();
    u.import("a.csv", &yesterday("Satu,081200000001\n"), true).await;
    assert!(!u.tick().await);
    assert!(seen.lock().unwrap().is_empty());
}

#[sqlx::test]
async fn template_ditambah_diubah_dan_dihapus(pool: PgPool) {
    let (u, _) = with_meta(pool).await;
    let used = u.template().await;
    let list = u.get("/wa/templates").await;
    assert_eq!(list[1]["body"], "Halo {{1}}, terima kasih sudah beli {{2}} di {{3}}.");
    // Template bergambar tidak bisa dipakai, dan yang sedang dipakai tidak bisa dihapus.
    let image = list[0]["id"].as_i64().unwrap();
    assert_eq!(u.call("PUT", "/wa/rules/thanks", json!({"template_id": image})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(u.call("DELETE", &format!("/wa/templates/{used}"), json!({})).await.0, StatusCode::CONFLICT);
    // Pilihan isi penanda tidak hilang saat disinkron ulang.
    assert_eq!(u.call("POST", "/wa/templates/sync", json!({})).await.1[1]["params"], json!(["nama", "produk", "toko"]));

    let new = |k: &str, v: Value| { let mut t = json!({"name": "promo_baru", "category": "MARKETING", "body": "Halo {{ 1 }}, ada promo.", "footer": "", "params": ["nama"]}); t[k] = v; t };
    for (k, v, field) in [("name", json!("Promo Baru"), "name"), ("name", json!("halo_pelanggan"), "name"), ("body", json!("{{1}} halo ya"), "body"), ("body", json!("Halo {{2}} ya"), "body"), ("params", json!([""]), "params"), ("params", json!(["gaji"]), "params"), ("category", json!("LAIN"), "category"), ("footer", json!("{{1}}"), "footer")] {
        let (s, r) = u.call("POST", "/wa/templates", new(k, v.clone())).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{k} {v}");
        assert!(r["fields"][field].is_string(), "{k} {v}: {r}");
    }
    let (s, t) = u.call("POST", "/wa/templates", new("footer", json!("Balas STOP untuk berhenti"))).await;
    assert_eq!((s, t["status"].as_str(), t["body"].as_str(), t["params"].clone()), (StatusCode::OK, Some("PENDING"), Some("Halo {{1}}, ada promo."), json!(["nama"])));
    let id = t["id"].as_i64().unwrap();
    assert_eq!(u.call("PUT", "/wa/rules/thanks", json!({"template_id": id})).await.0, StatusCode::BAD_REQUEST, "belum disetujui Meta");
    // Teks yang berubah menjadi versi baru; yang lama tetap ada.
    let (s, v2) = u.call("PUT", &format!("/wa/templates/{id}"), new("body", json!("Hai {{1}}, ada promo baru."))).await;
    assert_eq!((s, v2["name"].as_str()), (StatusCode::OK, Some("promo_baru_v2")));
    assert_eq!(u.get("/wa/templates").await.as_array().unwrap().len(), 4);
    assert_eq!(u.call("DELETE", &format!("/wa/templates/{id}"), json!({})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(u.call("POST", "/wa/templates/sync", json!({})).await.1.as_array().unwrap().len(), 3);
    // CS hanya melihat.
    let cs = u.login("cs@uji.test").await;
    for (m, p) in [("POST", "/wa/templates".to_string()), ("POST", "/wa/templates/sync".into()), ("PUT", format!("/wa/templates/{used}")), ("DELETE", format!("/wa/templates/{image}")), ("PUT", "/wa/rules/thanks".into()), ("PUT", "/wa/limits".into())] {
        assert_eq!(send(&u.app, m, &p, &cs, Some(new("name", json!("coba_cs")))).await.0, StatusCode::FORBIDDEN, "{m} {p}");
    }
}

#[sqlx::test]
async fn beranda_dan_kelompok_pelanggan(pool: PgPool) {
    let u = Uji::new(pool, Config::for_test()).await;
    let day = |n: i64| (crm::period::today() - chrono::Duration::days(n)).to_string();
    u.import("shopee.csv", &format!("No. Pesanan,Waktu Pesanan Dibuat,Nama Produk,Jumlah,Total Pembayaran,Nama Penerima,No. Telepon\nA,{} 00:10,Serum,2,100.000,Aktif 100%,081200000001\nB,{} 23:50,Serum,1,50.000,Sapa,081200000002\nC,{} 09:00,Sabun,5,70.000,Hilang,081200000003\n", day(0), day(45), day(200)), false).await;
    let c = u.get("/customers").await["counts"].clone();
    assert_eq!(c, json!({"all": 3, "aktif": 1, "sapa": 1, "hilang": 1}));
    for (q, n) in [("segment=sapa", 1), ("q=100%25", 1), ("q=%25", 1), ("q=0812-0000-0003", 1), ("q=62812", 3), ("channel=tiktok", 0), ("page=99", 3)] {
        assert_eq!(u.get(&format!("/customers?{q}")).await["rows"].as_array().unwrap().len(), n, "{q}");
    }
    let now = u.get("/home/now").await;
    assert_eq!((now["customers"].as_i64(), now["greet"][0]["name"].as_str(), now["greet"][0]["days"].as_i64()), (Some(3), Some("Sapa"), Some(45)));
    let g = u.get("/home/growth?period=today").await;
    assert_eq!((g["channels"][0]["value"].as_i64(), g["buyers"].as_i64(), g["returning"].as_i64(), g["trend"].as_array().unwrap().len()), (Some(100_000), Some(1), Some(0), 1));
    let g = u.get("/home/growth?period=all").await;
    let sum: i64 = g["trend"].as_array().unwrap().iter().map(|p| p["values"][0].as_i64().unwrap()).sum();
    assert_eq!((g["unit"].as_str(), sum, g["products"][0]["name"].as_str()), (Some("month"), 220_000, Some("Sabun")));
    assert_eq!(send(&u.app, "GET", "/home/growth?period=custom", &u.cookie, None).await.0, StatusCode::BAD_REQUEST);
}

type Chats = Arc<Mutex<Vec<Value>>>;
/// ChatGerCep tiruan: dua percakapan per halaman, supaya kursornya ikut teruji.
async fn chatgercep() -> (ChatGercep, Chats) {
    type Q = Query<std::collections::HashMap<String, String>>;
    fn row(c: &Value) -> Value {
        let m = c["m"].as_array().unwrap();
        let n = |p: &str| m.iter().filter(|x| x["peran"] == p).count();
        let last = m.last().unwrap();
        json!({"id": c["id"], "telepon": c["telepon"], "nama": c["nama"], "cuplikan": last["teks"], "pengirim_akhir": last["peran"], "jumlah": {"masuk": n("pelanggan"), "ai": n("ai"), "manusia": n("manusia")}, "terakhir_pada": last["waktu"], "bot": c["bot"], "jeda_sampai": c["jeda"], "kontak": c["kontak"], "kontak_diam": c["kontak_diam"] == true, "selesai": c["selesai"] == true})
    }
    let find = |db: &Vec<Value>, id: &str| db.iter().position(|c| c["id"] == id).unwrap();
    let list = |State(db): State<Chats>, Query(q): Q| async move {
        let mut rows: Vec<Value> = db.lock().unwrap().iter().map(row).collect();
        rows.sort_by_key(|r| -r["terakhir_pada"].as_i64().unwrap());
        let from: usize = q.get("setelah").map_or(0, |s| s.parse().unwrap());
        let next = (rows.len() > from + 2).then(|| (from + 2).to_string());
        Json(json!({"data": rows.into_iter().skip(from).take(2).collect::<Vec<_>>(), "berikutnya": next}))
    };
    let messages = move |State(db): State<Chats>, Path(id): Path<String>, Query(q): Q| async move {
        let db = db.lock().unwrap();
        let before: i64 = q.get("sebelum").map_or(i64::MAX, |s| s.parse().unwrap());
        let m: Vec<Value> = db[find(&db, &id)]["m"].as_array().unwrap().iter().filter(|m| m["id"].as_str().unwrap().parse::<i64>().unwrap() < before).cloned().collect();
        let skip = m.len().saturating_sub(100);
        Json(json!({"data": m[skip..], "ada_sebelumnya": skip > 0}))
    };
    let reply = move |State(db): State<Chats>, Path(id): Path<String>, Json(b): Json<Value>| async move {
        let mut db = db.lock().unwrap();
        let i = find(&db, &id);
        db[i]["bot"] = json!("dijeda");
        db[i]["jeda"] = json!(chrono::Utc::now().timestamp() + 60);
        let text = b["teks"].clone();
        let failed = text == "tolak";
        // Yang terkirim dicatat dua kali: sebagai admin, lalu sebagai AI.
        let m = db[i]["m"].as_array_mut().unwrap();
        for role in if failed { &["manusia"][..] } else { &["manusia", "ai"] } {
            m.push(json!({"id": (9000 + m.len()).to_string(), "peran": role, "teks": text, "waktu": chrono::Utc::now().timestamp()}));
        }
        (StatusCode::ACCEPTED, Json(json!({"id": if failed { "2" } else { "1" }, "status": "antre"})))
    };
    let state = |Path(id): Path<String>| async move { Json(if id == "2" { json!({"status": "gagal", "alasan": "Nomor tidak aktif."}) } else { json!({"status": "terkirim"}) }) };
    let ai = move |State(db): State<Chats>, Path(id): Path<String>, Json(b): Json<Value>| async move {
        let mut db = db.lock().unwrap();
        let i = find(&db, &id);
        let pause = b["bot"] == "jeda";
        db[i]["bot"] = json!(if pause { "dijeda" } else { "aktif" });
        db[i]["jeda"] = json!(if pause { chrono::Utc::now().timestamp() + b["menit"].as_i64().unwrap() * 60 } else { 0 });
        Json(row(&db[i]))
    };
    // Kontak: aturan tiap nomor dan sakelar umumnya. Percakapan memuat hasilnya, seperti aslinya.
    type Kontak = std::sync::Arc<std::sync::Mutex<(bool, std::collections::BTreeMap<String, (String, String)>)>>;
    let kontak = Kontak::default();
    let pasang = |k: &(bool, std::collections::BTreeMap<String, (String, String)>), db: &mut Vec<Value>| for c in db.iter_mut() {
        let ada = c["telepon"].as_str().and_then(|t| k.1.get(t));
        c["kontak_diam"] = json!(ada.is_some_and(|a| a.1 == "diam" || a.1 == "umum" && k.0));
        c["kontak"] = ada.map_or(Value::Null, |a| json!({"nama": a.0, "aturan": a.1}));
    };
    let (k1, k2, k3, k4) = (kontak.clone(), kontak.clone(), kontak.clone(), kontak);
    let baca = move |Query(q): Q| async move {
        let k = k1.lock().unwrap();
        let n = |a: &str| k.1.values().filter(|v| v.1 == a).count();
        let (cari, aturan) = (q["cari"].to_lowercase(), q["aturan"].clone());
        let data: Vec<Value> = k.1.iter().filter(|(t, v)| (v.0.to_lowercase().contains(&cari) || t.contains(&cari)) && (aturan.is_empty() || v.1 == aturan)).map(|(t, v)| json!({"telepon": t, "nama": v.0, "aturan": v.1})).collect();
        let (from, size): (usize, usize) = (q["mulai"].parse().unwrap(), q["batas"].parse().unwrap());
        Json(json!({"abaikan_kontak": k.0, "jumlah": {"umum": n("umum"), "balas": n("balas"), "diam": n("diam")}, "berikutnya": (data.len() > from + size).then_some(from + size),
            "data": data.into_iter().skip(from).take(size).collect::<Vec<_>>(), "saran": if from == 0 && cari.is_empty() { json!([{"telepon": "6285700001111", "nama": null}]) } else { json!([]) }, "hp": {"nomor_id": "2", "label": "clorismen cs"}}))
    };
    let simpan = move |State(db): State<Chats>, Json(b): Json<Value>| async move {
        let mut k = k2.lock().unwrap();
        for r in b["data"].as_array().unwrap() {
            let e = k.1.entry(r["telepon"].as_str().unwrap().into()).or_insert((String::new(), "umum".into()));
            if let Some(n) = r["nama"].as_str().filter(|n| !n.is_empty()) { e.0 = n.into() }
            if let Some(a) = r["aturan"].as_str() { e.1 = a.into() }
        }
        pasang(&k, &mut db.lock().unwrap());
        Json(json!({"disimpan": b["data"].as_array().unwrap().len(), "dilewati": 0}))
    };
    let sakelar = move |State(db): State<Chats>, Json(b): Json<Value>| async move {
        let mut k = k3.lock().unwrap();
        k.0 = b["abaikan_kontak"].as_bool().unwrap();
        pasang(&k, &mut db.lock().unwrap());
        Json(json!({"abaikan_kontak": k.0}))
    };
    let hapus = move |State(db): State<Chats>, Json(b): Json<Value>| async move {
        let mut k = k4.lock().unwrap();
        k.1.retain(|t, _| !b["telepon"].as_array().unwrap().contains(&json!(t)));
        pasang(&k, &mut db.lock().unwrap());
        Json(json!({"dihapus": 1}))
    };
    let db = Chats::default();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let r = Router::new().route("/api/v1/nomor/3/percakapan", get(list)).route("/api/v1/nomor/3/percakapan/{id}/pesan", get(messages)).route("/api/v1/nomor/3/percakapan/{id}/balas", post(reply))
        .route("/api/v1/nomor/3/percakapan/{id}", axum::routing::patch(ai)).route("/api/v1/pesan/{id}", get(state))
        .route("/api/v1/nomor/3/kontak", get(baca).put(simpan).patch(sakelar).delete(hapus))
        // Data pembeli yang diterima mesin, dicatat sebagai percakapan semu supaya bisa diperiksa uji. Nomor "ditolak" meniru gangguan.
        .route("/api/v1/nomor/3/pelanggan", axum::routing::put(|State(db): State<Chats>, Json(b): Json<Value>| async move {
            let rows = b["data"].as_array().unwrap().clone();
            if rows.iter().any(|r| r["telepon"] == "6281299999999") {
                return (StatusCode::BAD_GATEWAY, Json(json!({})));
            }
            let n = rows.len();
            db.lock().unwrap().extend(rows);
            (StatusCode::OK, Json(json!({"disimpan": n, "dihapus": 0, "dilewati": 0})))
        })).with_state(db.clone());
    tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
    (ChatGercep { base, key: "key-uji".into(), number: "3".into() }, db)
}

#[sqlx::test]
async fn pesanan_dikabarkan_ke_ai_saat_berubah(pool: PgPool) {
    let (chat, got) = chatgercep().await;
    let u = Uji::new(pool, Config { chat: Some(chat.clone()), ..Config::for_test() }).await;
    let day = crm::period::today();
    u.import("shopee.csv", &format!("No. Pesanan,Waktu Pesanan Dibuat,Nama Produk,Jumlah,Total Pembayaran,Nama Penerima,No. Telepon\nA,{day} 01:10,Face Wash,1,1000,Rifki,081200000001\nA,{day} 01:10,MCT.TB,1,1000,Rifki,081200000001\nB,{day} 02:00,SC Serum,1,1000,Budi,081200000002\n"), false).await;
    let sent = || std::mem::take(&mut *got.lock().unwrap());
    let drain = async || { while crm::buyers::push(&u.st, &chat).await.unwrap() {} };
    drain().await;
    let rows = sent();
    let rifki = rows.iter().find(|r| r["telepon"] == "6281200000001").unwrap();
    assert_eq!((rows.len(), &rifki["pesanan"][0]["produk"], rifki["pesan"].as_array().unwrap().len()), (2, &json!(["Face Wash"]), 0));
    drain().await;
    assert!(sent().is_empty(), "tidak ada yang berubah: tidak ada yang dikirim");

    // Pesan otomatis terkirim: id WhatsApp-nya ikut, supaya pesan yang dikutip customer dikenali.
    let run = async |q: &'static str| { sqlx::query(q).execute(&u.st.db).await.unwrap(); };
    run("insert into wa_messages (customer_id, kind, status, body) select id, 'thanks', 'scheduled', 'Halo Rifki' from customers where phone_key = '81200000001'").await;
    drain().await;
    assert!(sent().is_empty(), "baru diantrekan, belum diterima customer");
    run("update wa_messages set status = 'sent', external_id = 'wamid.A', sent_at = now()").await;
    drain().await;
    let rows = sent();
    assert_eq!((rows.len(), rows[0]["pesan"][0]["id"].as_str(), rows[0]["pesan"][0]["teks"].as_str()), (1, Some("wamid.A"), Some("Halo Rifki")));
    run("update wa_messages set status = 'read'").await;
    drain().await;
    assert!(sent().is_empty(), "centang biru bukan perubahan bagi AI");

    // Status berubah, batal, lalu customernya dihapus.
    run("update orders set status = 'shipped' where order_no = 'B'").await;
    drain().await;
    assert_eq!(sent()[0]["pesanan"][0]["status"], "sudah dikirim");
    run("update orders set status = 'packed' where order_no = 'B'").await;
    drain().await;
    assert_eq!(sent()[0]["pesanan"][0]["status"], "sedang dikemas");
    run("update orders set tracking = 'JX1' where order_no = 'B'").await;
    drain().await;
    assert_eq!(sent()[0]["pesanan"][0]["status"], "sudah dikirim", "resinya sudah terbit");
    run("update orders set status = 'cancelled', cancelled = true where order_no = 'B'").await;
    drain().await;
    assert_eq!(sent()[0]["pesanan"], json!([]));
    run("delete from customers where phone_key = '81200000001'").await;
    drain().await;
    assert_eq!(sent(), [json!({"telepon": "6281200000001", "pesanan": [], "tagihan": [], "pesan": []})]);

    // Mesin AI terganggu: tetap di antrean. Pekerjanya terbangun oleh database, tanpa memeriksa berkala.
    run("insert into ai_changes (phone_key) values ('81299999999')").await;
    assert!(crm::buyers::push(&u.st, &chat).await.is_err());
    assert_eq!(u.count("select count(*) from ai_changes").await, 1);
    run("delete from ai_changes").await;
    let job = tokio::spawn(crm::buyers::worker(u.st.clone()));
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    run("update orders set status = 'shipped', cancelled = false where order_no = 'B'").await;
    for _ in 0..60 {
        if !got.lock().unwrap().is_empty() { break }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(sent().len(), 1);
    job.abort();
}

#[sqlx::test]
async fn aturan_ai_per_kontak(pool: PgPool) {
    let (chat, db) = chatgercep().await;
    let u = Uji::new(pool, Config { chat: Some(chat), ..Config::for_test() }).await;
    let now = chrono::Utc::now().timestamp();
    let c = |id: &str, phone: &str, name: &str, at: i64| json!({"id": id, "telepon": phone, "nama": name, "bot": "aktif", "jeda": 0, "m": [{"id": format!("{id}0"), "peran": "pelanggan", "teks": "halo", "waktu": now - at}]});
    *db.lock().unwrap() = vec![c("31", "6281200000001", "ninis wa", 10), c("32", "6285700001111", "kurir", 20), c("33", "6281200000003", "pembeli", 30)];
    let row = async |i: usize| u.get("/chats").await["rows"][i].clone();
    let rule = |r: &Value| (r["name"].as_str().unwrap().to_string(), r["contact_rule"].as_str().map(String::from), r["ai_silent"].as_bool().unwrap());
    assert_eq!(rule(&row(0).await), ("ninis wa".into(), None, false));

    // Dari chat: disimpan dengan nama dan aturannya, langsung terlihat tanpa menunggu pengambilan berikutnya.
    let put = async |b: Value| u.call("PUT", "/contacts", b).await;
    let (s, b) = put(json!({"contacts": [{"phone": "0812-0000-0001", "name": "Ninis Admin", "rule": "never"}, {"phone": "0812 0000 0003", "name": "Pak Budi"}, {"phone": "12"}]})).await;
    assert_eq!((s, b["saved"].as_i64(), b["skipped"].as_i64()), (StatusCode::OK, Some(2), Some(1)));
    assert_eq!(rule(&row(0).await), ("Ninis Admin".into(), Some("never".into()), true));
    assert_eq!(rule(&row(2).await), ("Pak Budi".into(), Some("default".into()), false));

    // Sakelar umum hanya mengenai yang ikut aturan umum.
    assert_eq!(u.call("PUT", "/contacts/switch", json!({"silent": true})).await.0, StatusCode::NO_CONTENT);
    assert!(row(2).await["ai_silent"].as_bool().unwrap());
    assert_eq!(rule(&row(1).await), ("kurir".into(), None, false), "yang tidak tersimpan tetap dijawab");
    put(json!({"contacts": [{"phone": "6281200000003", "rule": "always"}]})).await;
    assert_eq!(rule(&row(2).await), ("Pak Budi".into(), Some("always".into()), false), "nama lama dipertahankan");
    crm::chat::sync(&u.st, true).await.unwrap();
    assert_eq!(rule(&row(0).await).2, true);
    assert!(!crm::chat::sync(&u.st, true).await.unwrap(), "yang tidak berubah tidak ditulis ulang");

    let p = u.get("/contacts").await;
    assert_eq!((p["silent"].as_bool(), p["all"].as_i64(), p["never"].as_i64(), p["always"].as_i64(), p["source"].as_str()), (Some(true), Some(2), Some(1), Some(1), Some("clorismen cs")));
    assert_eq!((p["rows"][0]["name"].as_str(), p["rows"][0]["rule"].as_str(), p["rows"][0]["chat_id"].is_i64()), (Some("Ninis Admin"), Some("never"), true));
    assert_eq!((p["suggestions"][0]["phone"].as_str(), p["suggestions"][0]["name"].as_str()), (Some("6285700001111"), Some("kurir")));
    assert_eq!(u.get("/contacts?rule=always&q=budi").await["rows"].as_array().unwrap().len(), 1);

    assert_eq!(u.call("POST", "/contacts/delete", json!({"phones": ["6281200000001"]})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(rule(&row(0).await), ("ninis wa".into(), None, false));
    assert_eq!(put(json!({"contacts": [{"phone": "0812", "rule": "never"}]})).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_ne!(put(json!({"contacts": [{"phone": "081200000001", "rule": "x"}]})).await.0, StatusCode::OK);
}

#[sqlx::test]
async fn chat_disalin_dibalas_dan_ai_dijeda(pool: PgPool) {
    let (chat, db) = chatgercep().await;
    let u = Uji::new(pool, Config { chat: Some(chat), ..Config::for_test() }).await;
    u.import("shopee.csv", SHOPEE, false).await;
    let now = chrono::Utc::now().timestamp();
    let msg = |id: i64, role: &str, text: &str, at: i64| json!({"id": id.to_string(), "peran": role, "teks": text, "waktu": at});
    let long: Vec<Value> = (1..=230).map(|i| msg(i, if i % 2 == 1 { "pelanggan" } else { "ai" }, &format!("pesan {i}"), now - 5000 + i)).collect();
    *db.lock().unwrap() = vec![
        json!({"id": "11", "telepon": "6281234567890", "nama": "budi wa", "bot": "aktif", "jeda": 0, "m": long}),
        json!({"id": "12", "telepon": "6285700001111", "nama": "Dewi", "bot": "aktif", "jeda": 0, "m": [msg(301, "pelanggan", "halo?", now - 600)]}),
        json!({"id": "13", "telepon": "6285700002222", "nama": null, "bot": "aktif", "jeda": 0, "m": [msg(302, "pelanggan", "↩ \"Halo, pesanan \"Serum\" sudah kami kirim\"\nYg ini ka", now - 90_000), msg(303, "ai", "ya", now - 89_990)]}),
        json!({"id": "14", "telepon": null, "nama": "tanpa nomor", "bot": "aktif", "jeda": 0, "m": [msg(304, "pelanggan", "x", now - 99_000)]}),
    ];
    // Pesan pertama dari CRM ikut tampil di urutan waktunya.
    sqlx::query("insert into wa_messages (customer_id, kind, status, body, sent_at) select id, 'thanks', 'sent', 'Halo Budi', now() - interval '3 hours' from customers where phone_key = '81234567890'").execute(&u.st.db).await.unwrap();
    let p = u.get("/chats").await;
    assert_eq!(p["rows"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Dewi", "Budi S", "6285700002222"]);
    assert_eq!((p["waiting"].as_i64(), p["connected"].as_bool(), p["problem"].is_null(), p["rows"][0]["waiting"].as_bool()), (Some(1), Some(true), true, Some(true)));
    assert_eq!(u.count("select count(*) from chat_messages").await, 233, "semua halaman pesan terambil");
    assert_eq!(u.get("/home/now").await["chat_waiting"], 1);
    for (q, n) in [("waiting=true", 1), ("q=budi", 1), ("q=0857-0000", 2), ("q=%25", 0)] {
        assert_eq!(u.get(&format!("/chats?{q}")).await["rows"].as_array().unwrap().len(), n, "{q}");
    }
    let id = |name: &str| p["rows"].as_array().unwrap().iter().find(|r| r["name"] == name).unwrap()["id"].as_i64().unwrap();
    let (budi, old) = (id("Budi S"), id("6285700002222"));
    let t = u.get(&format!("/chats/{budi}")).await;
    assert_eq!((t["messages"].as_array().unwrap().len(), t["messages"][49]["text"].as_str(), t["more"].as_bool(), t["customer"]["orders_count"].as_i64()), (50, Some("pesan 230"), Some(true), Some(2)));
    let t = u.get(&format!("/chats/{budi}?limit=1000")).await;
    assert_eq!((t["messages"].as_array().unwrap().len(), t["messages"][0]["by"].as_str(), t["messages"][1]["text"].as_str()), (231, Some("crm"), Some("pesan 1")));
    let customer = t["customer"]["id"].as_i64().unwrap();
    assert_eq!(u.get(&format!("/customers/{customer}")).await["profile"]["chat_id"], budi);

    // CS juga boleh membalas. AI dijeda, dan pesan baru saja yang ditambahkan.
    let cs = u.login("cs@uji.test").await;
    let (s, v, _) = send(&u.app, "POST", &format!("/chats/{budi}/reply"), &cs, Some(json!({"text": "  Saya bantu ya  "}))).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let t = u.get(&format!("/chats/{budi}")).await;
    assert_eq!((t["messages"][49]["by"].as_str(), t["messages"][49]["text"].as_str(), t["chat"]["ai"].as_str()), (Some("admin"), Some("Saya bantu ya"), Some("paused")));
    // ChatGerCep mencatat balasan itu dua kali dan hanya menjeda AI semenit: di CRM tetap satu pesan admin, dan AI berhenti satu jam.
    assert_eq!(u.count("select count(*) from chat_messages where text = 'Saya bantu ya'").await, 1);
    assert_eq!(u.count("select count(*) from chats where last_by = 'admin' and paused_until between now() + interval '58 minutes' and now() + interval '62 minutes'").await, 1);
    // Teks yang sama memang dikirim lagi: dua pesan. Jeda dari "Ambil alih" tidak diperpendek oleh balasan.
    assert_eq!(u.call("PUT", &format!("/chats/{budi}/ai"), json!({"on": false})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(u.call("POST", &format!("/chats/{budi}/reply"), json!({"text": "Saya bantu ya"})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(u.count("select count(*) from chat_messages where text = 'Saya bantu ya' and by = 'admin'").await, 2);
    assert_eq!(u.count("select count(*) from chats where paused_until > now() + interval '23 hours'").await, 1);
    let (s, v) = u.call("POST", &format!("/chats/{budi}/reply"), json!({"text": "tolak"})).await;
    assert_eq!((s, v["message"].as_str()), (StatusCode::BAD_REQUEST, Some("Balasan tidak terkirim. Nomor tidak aktif.")));
    assert_eq!(u.count("select count(*) from chat_messages where error = 'Nomor tidak aktif.'").await, 1);
    assert_eq!(u.call("POST", &format!("/chats/{budi}/reply"), json!({"text": "  "})).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    // Lewat 24 jam: tidak dicoba, supaya tidak ada pesan yang hilang diam-diam.
    let t = u.get(&format!("/chats/{old}")).await;
    assert!(t["reply_until"].is_null());
    assert_eq!((t["messages"][0]["quoted"].as_str(), t["messages"][0]["text"].as_str()), (Some("Halo, pesanan \"Serum\" sudah kami kirim"), Some("Yg ini ka")), "pesan yang dikutip customer tampil terpisah");
    assert_eq!(u.call("POST", &format!("/chats/{old}/reply"), json!({"text": "halo"})).await.0, StatusCode::CONFLICT);
    for (on, ai) in [(true, "on"), (false, "paused")] {
        assert_eq!(u.call("PUT", &format!("/chats/{budi}/ai"), json!({"on": on})).await.0, StatusCode::NO_CONTENT);
        assert_eq!(u.get(&format!("/chats/{budi}")).await["chat"]["ai"], ai);
    }
    // Status AI yang berganti tidak mengubah siapa yang terakhir menulis.
    crm::chat::sync(&u.st, true).await.unwrap();
    assert_eq!(u.count(&*format!("select count(*) from chats where id = {budi} and last_by = 'admin'").leak()).await, 1);
    assert_eq!(u.call("PUT", "/chats/999/ai", json!({"on": true})).await.0, StatusCode::NOT_FOUND);

    // ChatGerCep membuang percakapan lama lalu membuat yang baru dengan id lain: riwayatnya tetap satu.
    db.lock().unwrap()[1] = json!({"id": "77", "telepon": "6285700001111", "nama": "Dewi", "bot": "aktif", "jeda": 0, "m": [msg(9500, "pelanggan", "masih ada?", now)]});
    crm::chat::sync(&u.st, true).await.unwrap();
    assert_eq!(u.count("select count(*) from chat_messages m join chats c on c.id = m.chat_id where c.name = 'Dewi' and c.remote_id = 77").await, 2);
}

#[sqlx::test]
async fn pesan_otomatis_tampil_di_chat(pool: PgPool) {
    let (wa, _) = sendwia().await;
    let (chat, remote) = chatgercep().await;
    let u = Uji::new(pool, Config { wa: Some(wa), chat: Some(chat), ..Config::for_test() }).await;
    let now = chrono::Utc::now().timestamp();
    // Satu sudah pernah chat dan menunggu dibalas, Dua belum pernah, Tiga nomornya ditolak.
    *remote.lock().unwrap() = vec![json!({"id": "21", "telepon": "6281200000001", "nama": "satu wa", "bot": "aktif", "jeda": 0, "m": [{"id": "1", "peran": "pelanggan", "teks": "halo?", "waktu": now - 600}]})];
    u.import("a.csv", &yesterday("Satu,081200000001\nDua,081200000002\nTiga,081200000131\n"), true).await;
    crm::chat::sync(&u.st, true).await.unwrap();
    assert_eq!(u.get("/chats").await["rows"].as_array().unwrap().len(), 1, "yang masih mengantre belum tampil");
    u.settings(json!({})).await;
    assert!(u.tick().await && u.tick().await && u.tick().await);

    let row = async |name: &str| u.get("/chats").await["rows"].as_array().unwrap().iter().find(|r| r["name"] == name).cloned().unwrap_or_default();
    let brief = |r: &Value| (r["last_by"].as_str().unwrap().to_string(), r["last_status"].as_str().unwrap_or("-").to_string(), r["started"].as_bool().unwrap(), r["waiting"].as_bool().unwrap());
    let (satu, dua, tiga) = (row("Satu").await, row("Dua").await, row("Tiga").await);
    assert_eq!(brief(&satu), ("crm".into(), "sent".into(), true, true), "pesan otomatis tidak dianggap balasan");
    assert_eq!(brief(&dua), ("crm".into(), "sent".into(), false, false));
    assert_eq!(brief(&tiga), ("crm".into(), "failed".into(), false, false));
    assert_eq!((dua["snippet"].as_str(), dua["phone"].as_str()), (Some("Halo Dua, terima kasih sudah beli produk Clorismen di Shopee."), Some("6281200000002")));
    assert_eq!(u.get("/chats?waiting=true").await["rows"].as_array().unwrap().len(), 1);
    // Isinya terbaca, tetapi belum bisa dibalas.
    let id = dua["id"].as_i64().unwrap();
    let t = u.get(&format!("/chats/{id}")).await;
    assert_eq!((t["messages"].as_array().unwrap().len(), t["messages"][0]["by"].as_str(), t["replied"].as_bool()), (1, Some("crm"), Some(false)));
    assert_eq!(u.call("POST", &format!("/chats/{id}/reply"), json!({"text": "halo"})).await.0, StatusCode::CONFLICT);
    assert_eq!(u.call("PUT", &format!("/chats/{id}/ai"), json!({"on": false})).await.0, StatusCode::CONFLICT);
    assert_eq!(u.get(&format!("/customers/{}", dua["customer_id"])).await["profile"]["chat_id"], id);

    // Dikirim ulang: selama mengantre tidak tampil, lalu muncul lagi.
    let failed = u.count("select id from wa_messages where status = 'failed'").await;
    assert_eq!(u.call("POST", &format!("/wa/{failed}/retry"), json!({})).await.0, StatusCode::NO_CONTENT);
    assert!(row("Tiga").await.is_null());
    assert!(u.tick().await);
    assert_eq!(brief(&row("Tiga").await).1, "failed");

    // Dua membalas: percakapannya menyatu dengan pesan otomatis tadi, tidak menjadi dua baris.
    let m = json!([{"id": "2", "peran": "pelanggan", "teks": "mau pesan lagi", "waktu": now + 5}]);
    remote.lock().unwrap().push(json!({"id": "22", "telepon": "6281200000002", "nama": "dua wa", "bot": "aktif", "jeda": 0, "m": m}));
    crm::chat::sync(&u.st, true).await.unwrap();
    let dua = row("Dua").await;
    assert_eq!((dua["id"].as_i64(), dua["started"].as_bool(), dua["last_by"].as_str(), dua["snippet"].as_str()), (Some(id), Some(true), Some("customer"), Some("mau pesan lagi")));
    let by: Vec<String> = u.get(&format!("/chats/{id}")).await["messages"].as_array().unwrap().iter().map(|m| m["by"].as_str().unwrap().to_string()).collect();
    assert_eq!(by, ["crm", "customer"]);
    assert_eq!(u.count("select count(*) from chats").await, 3);
    assert!(!crm::chat::sync(&u.st, true).await.unwrap(), "yang tidak berubah tidak diambil ulang");
}

#[sqlx::test]
async fn chat_tanpa_chatgercep_tetap_terbaca(pool: PgPool) {
    let u = Uji::new(pool.clone(), Config::for_test()).await;
    let p = u.get("/chats").await;
    assert_eq!((p["connected"].as_bool(), p["rows"].as_array().unwrap().len()), (Some(false), 0));
    let gone = ChatGercep { base: "http://127.0.0.1:1".into(), key: "x".into(), number: "3".into() };
    let u = Uji::login_only(pool, Config { chat: Some(gone), ..Config::for_test() }).await;
    assert_eq!(u.get("/chats").await["problem"], "ChatGerCep tidak menjawab. Coba lagi sebentar.");
}

fn erp_order(id: i64, phone: &str, status: &str, hours_ago: i64) -> crm::erp::ErpOrder {
    let at = (chrono::Utc::now() + chrono::Duration::hours(7 - hours_ago)).format("%Y-%m-%d %H:%M:%S").to_string();
    crm::erp::ErpOrder { id, invoice: format!("CRM-{id}"), channel: "crm".into(), shop: 0, crm_type: "retail".into(), name: format!("Orang {id}"), phone: phone.into(), city: "Depok".into(), courier: "JNT REG".into(), tracking: String::new(), status: status.into(), refunded: 0, total: 100_000, ordered_at: at.clone(), shipped_at: None, updated_at: at }
}

#[sqlx::test]
async fn sistem_memilih_pesan_dari_keadaan_pesanan(pool: PgPool) {
    let (u, seen) = with_meta(pool).await;
    let db = &u.st.db;
    // Semua template siap: tiap jenis mendapat yang namanya cocok, tanpa dipilih orang.
    sqlx::query("insert into wa_templates (sendwia_id, name, language, category, body, footer, status, params) values
        (11, 'pesanan_belum_selesai_clorismen', 'id', 'UTILITY', 'Halo {{1}}, pesanan {{2}} senilai {{3}} belum selesai.', '', 'APPROVED', '[\"nama\",\"no_pesanan\",\"total\"]'),
        (12, 'resi_pesanan_clorismen', 'id', 'UTILITY', 'Halo {{1}}, pesanan {{2}} dikirim {{3}} resi {{4}} ya.', '', 'APPROVED', '[\"nama\",\"no_pesanan\",\"kurir\",\"resi\"]'),
        (13, 'ajakan_beli_lagi_clorismen_v2', 'id', 'MARKETING', 'Halo {{1}}, sudah sebulan ya.', '', 'APPROVED', '[\"nama\"]'),
        (14, 'ajakan_beli_lagi_clorismen', 'id', 'MARKETING', 'Halo {{1}}, sudah sebulan ya.', 'Balas STOP untuk berhenti', 'APPROVED', '[\"nama\"]'),
        (15, 'terima_kasih_pembeli_clorismen', 'id', 'UTILITY', 'Halo {{1}}, makasih sudah beli {{2}} ya.', '', 'APPROVED', '[\"nama\",\"produk\"]')").execute(db).await.unwrap();
    // Template yang sudah tersimpan ikut beralih dari nomor pesanan ke nama produk.
    sqlx::raw_sql(include_str!("../migrations/0013_nama_produk_di_pesan.sql")).execute(db).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, serde_json::Value>("select jsonb_agg(params order by sendwia_id) from wa_templates where sendwia_id < 14").fetch_one(db).await.unwrap(),
        json!([["nama", "produk", "total"], ["nama", "produk", "kurir", "resi"], ["nama"]]));
    crm::rules::assign(db).await.unwrap();
    let rules = u.get("/wa").await["rules"].clone();
    assert_eq!(rules.as_array().unwrap().iter().map(|r| (r["kind"].as_str().unwrap(), r["template"]["name"].as_str().unwrap())).collect::<Vec<_>>(), [
        ("unpaid", "pesanan_belum_selesai_clorismen"), ("shipped", "resi_pesanan_clorismen"), ("thanks", "terima_kasih_pembeli_clorismen"), ("repeat", "ajakan_beli_lagi_clorismen")]);

    let day = 24;
    let shipped = |id, phone: &str| crm::erp::ErpOrder { tracking: "JX123".into(), ..erp_order(id, phone, "packed", day) };
    let rows = vec![
        erp_order(1, "6281200000001", "unpaid", 3),
        shipped(2, "6281200000002"),
        erp_order(3, "6281200000003", "completed", 2 * day),
        erp_order(4, "6281200000004", "completed", 35 * day),
        erp_order(5, "6281200000005", "completed", 20 * day),
        crm::erp::ErpOrder { channel: "website_wa".into(), crm_type: String::new(), ..erp_order(6, "6281200000006", "paid", day) },
        erp_order(7, "6281200000007", "unpaid", 5),
        erp_order(8, "6281200000007", "paid", 4),
        erp_order(9, "62812****09", "completed", day),
        crm::erp::ErpOrder { refunded: 1, ..erp_order(10, "6281200000010", "completed", day) },
        erp_order(11, "6281200000011", "unpaid", 1),
        erp_order(12, "6281200000012", "completed", 60 * day),
    ];
    let items = vec![
        crm::erp::ErpItem { order_id: 2, name: "[PROMO] Clorismen Power Face Wash - Sabun Cuci Muka Pria – 2 Pcs".into(), sku: "F".into(), qty: 1 },
        crm::erp::ErpItem { order_id: 2, name: "Brightening serum".into(), sku: "B".into(), qty: 1 },
        crm::erp::ErpItem { order_id: 3, name: "SC Serum".into(), sku: "S".into(), qty: 2 },
    ];
    let save = async |rows: &[crm::erp::ErpOrder], items: Vec<crm::erp::ErpItem>| { let mut tx = db.begin().await.unwrap(); crm::erp::store(&mut tx, rows, items).await.unwrap(); tx.commit().await.unwrap(); };
    save(&rows, items.clone()).await;
    let queue = async || sqlx::query_as::<_, (String, String)>("select c.name, w.kind from wa_messages w join customers c on c.id = w.customer_id where w.status = 'scheduled' order by c.phone_key").fetch_all(db).await.unwrap().into_iter().map(|r| format!("{} {}", r.0, r.1)).collect::<Vec<_>>();
    assert_eq!(crm::rules::plan(&u.st).await.unwrap().len(), 6);
    assert_eq!(queue().await, ["Orang 1 unpaid", "Orang 2 shipped", "Orang 3 thanks", "Orang 4 repeat", "Orang 6 thanks", "Orang 8 thanks"], "pembeli website ikut");
    assert!(crm::rules::plan(&u.st).await.unwrap().is_empty(), "tidak dipilih dua kali");
    // Belum dibayar tidak dihitung sebagai belanja, dan membaca ulang data yang sama tidak mengubah apa pun.
    save(&rows, items).await;
    assert_eq!((u.count("select count(*) from customers").await, u.count("select sum(orders_count)::bigint from customers").await, u.count("select count(*) from order_items").await), (10, 7, 3));

    // Orang 1 membayar: pengingatnya batal, gantinya ucapan terima kasih. Orang 4 baru saja mengobrol: tidak diganggu ajakan.
    save(&[erp_order(1, "6281200000001", "paid", 3)], vec![]).await;
    sqlx::query("insert into chats (phone_key, phone, remote_id, last_by, last_at) values ('81200000004', '6281200000004', 1, 'ai', now())").execute(db).await.unwrap();
    crm::rules::plan(&u.st).await.unwrap();
    assert_eq!(queue().await, ["Orang 1 thanks", "Orang 2 shipped", "Orang 3 thanks", "Orang 6 thanks", "Orang 8 thanks"]);
    // Yang dikirim dari luar CRM (ERP) tidak diulang. Yang gagal, yang jenisnya lain, dan yang lebih lama dari pesanannya tidak dihitung.
    let sent = async |id: &str, key: &str, template: i64, status: &str, hours: i32| sqlx::query("insert into wa_outbox (message_id, ref, phone_key, status, template_id, at) values ($1, $1, $2, $3, $4, now() - make_interval(hours => $5))").bind(id).bind(key).bind(status).bind(template).bind(hours).execute(db).await.unwrap();
    sqlx::query("insert into wa_templates (sendwia_id, name, language, category, body, footer, status, params) values (16, 'terima_kasih_pesanan_clorismen', 'id', 'UTILITY', 'Halo', '', 'APPROVED', '[]')").execute(db).await.unwrap();
    sent("gagal", "81200000006", 16, "failed", 1).await;
    sent("lama", "81200000006", 16, "read", 30).await;
    sent("lain", "81200000006", 12, "read", 1).await;
    crm::rules::plan(&u.st).await.unwrap();
    assert!(queue().await.contains(&"Orang 6 thanks".to_string()));
    sent("erp", "81200000006", 16, "delivered", 1).await;
    crm::rules::plan(&u.st).await.unwrap();
    assert_eq!(queue().await, ["Orang 1 thanks", "Orang 2 shipped", "Orang 3 thanks", "Orang 8 thanks"]);
    sqlx::query("delete from chats").execute(db).await.unwrap();

    // Jenis yang dimatikan keluar dari antrean; dinyalakan lagi, dipilih lagi.
    assert_eq!(u.call("PUT", "/wa/rules/thanks", json!({"enabled": false})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(queue().await, ["Orang 2 shipped", "Orang 4 repeat"]);
    assert_eq!(u.call("PUT", "/wa/rules/thanks", json!({"enabled": true})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(queue().await, ["Orang 1 thanks", "Orang 2 shipped", "Orang 3 thanks", "Orang 4 repeat", "Orang 8 thanks"]);

    // Yang mendesak dikirim dulu, dengan isi pesanannya sendiri.
    assert_eq!(u.limits(json!({})).await.0, StatusCode::OK);
    assert_eq!(u.switch(true).await, StatusCode::OK);
    while u.tick().await {}
    let texts: Vec<(i64, Vec<String>)> = seen.lock().unwrap().iter().map(|b| (b["template_id"].as_i64().unwrap(), b["components"][0]["parameters"].as_array().unwrap().iter().map(|p| p["text"].as_str().unwrap().to_string()).collect())).collect();
    assert_eq!(texts[0], (12, vec!["Orang".into(), "Power Face Wash dan Brightening Serum".into(), "J&T Express".into(), "JX123".into()]));
    assert!(texts.contains(&(15, vec!["Orang".into(), "SC Serum".into()])) && texts.contains(&(14, vec!["Orang".into()])));
    assert_eq!(texts.len(), 5);
    // Orang 3 dikirim resinya di hari yang sama: ditahan sampai besok, lalu dikirim sekali saja.
    save(&[crm::erp::ErpOrder { tracking: "JX3".into(), ..erp_order(3, "6281200000003", "shipped", 2 * day) }], vec![]).await;
    crm::rules::plan(&u.st).await.unwrap();
    assert!(queue().await.is_empty());
    sqlx::query("update wa_messages set sent_at = sent_at - interval '25 hours'").execute(db).await.unwrap();
    // Kiriman CRM sendiri juga tercatat di SendWia, tetapi tidak dianggap kiriman ERP.
    sqlx::query("insert into wa_outbox (message_id, ref, phone_key, status, template_id, at) select w.external_id, w.external_id, c.phone_key, 'read', 12, now() from wa_messages w join customers c on c.id = w.customer_id where c.name = 'Orang 3'").execute(db).await.unwrap();
    crm::rules::plan(&u.st).await.unwrap();
    assert_eq!(queue().await, ["Orang 3 shipped"]);
    // Minta berhenti: antreannya langsung dibuang.
    sqlx::query("update customers set opted_out = true where name = 'Orang 3'").execute(db).await.unwrap();
    crm::rules::plan(&u.st).await.unwrap();
    assert!(queue().await.is_empty());
}

#[sqlx::test]
async fn status_tiap_pesan_chat(pool: PgPool) {
    // SendWia tiruan: 100 pesan per halaman, terbaru dulu.
    let out: Seen = Arc::default();
    let list = |State(out): State<Seen>, Query(q): Query<std::collections::HashMap<String, String>>| async move {
        let from: usize = q.get("cursor").map_or(0, |c| c.parse().unwrap());
        let all = out.lock().unwrap();
        let next = from + 100;
        Json(json!({"data": all.iter().skip(from).take(100).collect::<Vec<_>>(), "has_more": next < all.len(), "next_cursor": (next < all.len()).then(|| next.to_string())}))
    };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let one = |State(out): State<Seen>, Path(id): Path<String>| async move { Json(json!({"data": out.lock().unwrap().iter().find(|m| m["id"] == id.as_str())})) };
    let r = Router::new().route("/api/v2/messages", get(list)).route("/api/v2/messages/{id}", get(one)).with_state(out.clone());
    tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
    let u = Uji::new(pool, Config { wa: Some(SendWia { base, key: "k".into(), account: "acc".into(), live: true }), ..Config::for_test() }).await;
    let db = &u.st.db;
    sqlx::query("insert into chats (phone_key, phone, name, remote_id, last_by, last_at) values ('81200000001', '6281200000001', 'Budi', 1, 'ai', now()), ('81200000002', '6281200000002', 'Ani', 2, 'customer', now())").execute(db).await.unwrap();
    // Dua balasan berdempetan, satu dari HP (tidak dicatat SendWia), satu pesan customer di detik yang sama.
    sqlx::query("insert into chat_messages (id, chat_id, by, text, at) select v.id, c.id, v.by, v.text, date_trunc('second', now()) - make_interval(secs => v.ago) from chats c, (values (1, 'ai', 'satu', 100), (2, 'ai', 'dua', 97), (3, 'customer', 'ya', 97), (4, 'admin', 'dari hp', 4000), (5, 'ai', 'terakhir', 10)) v(id, by, text, ago) where c.name = 'Budi'").execute(db).await.unwrap();
    let at = |ago: i64| (chrono::Utc::now() - chrono::Duration::seconds(ago)).to_rfc3339();
    let msg = |id: &str, to: &str, status: &str, ago: i64| json!({"id": format!("msg_{id}"), "body": match id { "w1" => "satu", "w2" => " dua ", _ => "terakhir" }, "direction": "out", "message_id": id, "to": to, "status": status, "template_id": null, "error": null, "created_at": at(ago), "sent_at": at(ago)});
    let mut rows = vec![msg("w5", "6281200000001", "sent", 9), msg("w2", "6281200000001", "delivered", 96), msg("w1", "6281200000001", "read", 99)];
    rows.extend((0..150).map(|i| msg(&format!("x{i}"), "6281299999999", "read", 5000 + i)));
    let mut old = msg("lama", "6281200000002", "failed", 9000);
    old["error"] = json!({"message": "[131049] ditahan Meta"});
    rows.push(old);
    *out.lock().unwrap() = rows;
    crm::outbox::sync(&u.st).await.unwrap();
    assert_eq!(u.count("select count(*) from wa_outbox").await, 154, "semua halaman terambil");
    let id = u.count("select id from chats where name = 'Budi'").await;
    let marks = async || u.get(&format!("/chats/{id}")).await["messages"].as_array().unwrap().iter().map(|m| format!("{}:{}", m["text"].as_str().unwrap(), m["status"].as_str().unwrap_or("-"))).collect::<Vec<_>>();
    // Diurutkan menurut waktu, dan yang tidak dikenal SendWia tidak diberi tanda palsu.
    assert_eq!(marks().await, ["dari hp:-", "satu:read", "dua:delivered", "ya:-", "terakhir:sent"]);
    // Kabar lewat webhook: maju, tidak pernah mundur, dan terlihat di daftar.
    for s in ["read", "delivered"] {
        assert_eq!(u.hook("message.status", json!({"message_id": "w5", "status": s}), "rahasia-uji").await, StatusCode::OK);
    }
    crm::outbox::sync(&u.st).await.unwrap();
    assert_eq!(marks().await[4], "terakhir:read");
    let rows = u.get("/chats").await["rows"].clone();
    let last = |n: &str| rows.as_array().unwrap().iter().find(|r| r["name"] == n).unwrap()["last_status"].clone();
    assert_eq!((last("Budi"), last("Ani")), (json!("read"), Value::Null));
}

#[sqlx::test]
async fn pencarian_cepat(pool: PgPool) {
    let u = Uji::new(pool, Config::for_test()).await;
    u.import("shopee.csv", &shopee(), false).await;
    sqlx::query("insert into chats (phone_key, phone, name, remote_id, snippet, last_by, last_at) values ('85700001111', '6285700001111', 'Budiman', 1, 'halo', 'customer', now()), ('81234567890', '6281234567890', 'Budi WA', 2, 'x', 'customer', now())").execute(&u.st.db).await.unwrap();
    sqlx::query("update orders set tracking = 'JX778899' where order_no = 'S3'").execute(&u.st.db).await.unwrap();
    let names = |v: &Value, k: &str| v[k].as_array().unwrap().iter().map(|r| r["name"].as_str().or(r["order_no"].as_str()).unwrap().to_string()).collect::<Vec<_>>();
    // Nama: customer dan chat yang orangnya belum ada di data. Yang sudah ada tidak muncul dua kali.
    let r = u.get("/search?q=bud").await;
    assert_eq!((names(&r, "customers"), names(&r, "orders"), names(&r, "chats")), (vec!["Budi S".to_string()], vec![], vec!["Budiman".to_string()]));
    let b = &r["customers"][0];
    assert_eq!((b["orders_count"].as_i64(), b["total_spent"].as_i64(), b["days"].as_i64(), b["last_summary"].as_str()), (Some(2), Some(249_000), Some(3), Some("SC Serum")));
    for (q, customers, orders) in [("0812-3456", 1, 0), ("62812", 2, 0), ("S3", 0, 0), ("jx7788", 0, 1), ("%25%25", 0, 0), ("b", 0, 0), ("zzz", 0, 0)] {
        let r = u.get(&format!("/search?q={q}")).await;
        assert_eq!((r["customers"].as_array().unwrap().len(), r["orders"].as_array().unwrap().len()), (customers, orders), "{q}");
    }
    // Nama yang diawali ketikan didahulukan, dan hasil yang lebih banyak diberi tahu.
    sqlx::query("insert into customers (phone_key, name, phone, channel) select '8990000' || i, 'Pak Tono ' || i, '08990000' || i, 'retail' from generate_series(100, 110) i").execute(&u.st.db).await.unwrap();
    sqlx::query("insert into customers (phone_key, name, phone, channel) values ('8980000001', 'Tono', '08980000001', 'retail')").execute(&u.st.db).await.unwrap();
    let r = u.get("/search?q=tono").await;
    assert_eq!((r["customers"][0]["name"].as_str(), r["customers"].as_array().unwrap().len(), r["more"].as_bool()), (Some("Tono"), 6, Some(true)));
}

/// Sambungan kabar langsung seperti yang dibuka browser.
struct Kabar(axum::body::BodyDataStream);
impl Kabar {
    async fn open(u: &Uji) -> Self {
        let r = Request::builder().uri("/api/events").header(header::COOKIE, &u.cookie).header(header::ACCEPT_ENCODING, "gzip, br").body(Body::empty()).unwrap();
        let r = u.app.clone().oneshot(r).await.unwrap();
        assert_eq!((r.status(), r.headers()[header::CONTENT_TYPE].to_str().unwrap(), r.headers().get(header::CONTENT_ENCODING)), (StatusCode::OK, "text/event-stream", None), "tidak dikompres, supaya tidak tertahan");
        Self(r.into_body().into_data_stream())
    }
    /// Topik berikutnya. None = sambungan ditutup server.
    async fn next(&mut self) -> Option<String> {
        use futures_util::StreamExt;
        let b = tokio::time::timeout(std::time::Duration::from_secs(10), self.0.next()).await.expect("kabar tidak datang")?.unwrap();
        Some(String::from_utf8(b.to_vec()).unwrap().trim().trim_start_matches("data: ").to_string())
    }
}

#[sqlx::test]
async fn chat_baru_dikabari_lewat_webhook(pool: PgPool) {
    let (chat, db) = chatgercep().await;
    let u = Uji::new(pool, Config { chat: Some(chat), ..Config::for_test() }).await;
    let (s, _, _) = send(&u.app, "GET", "/events", "", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let now = chrono::Utc::now().timestamp();
    let msg = |id: i64, role: &str, text: &str, at: i64| json!({"id": id.to_string(), "peran": role, "teks": text, "waktu": at});
    let talk = |m: Vec<Value>| vec![json!({"id": "11", "telepon": "6285700001111", "nama": "Dewi", "bot": "aktif", "jeda": 0, "m": m})];
    *db.lock().unwrap() = talk(vec![msg(1, "pelanggan", "halo", now - 60)]);
    let mut k = Kabar::open(&u).await;
    assert_eq!(k.next().await.as_deref(), Some("live"));
    let worker = tokio::spawn(crm::chat::worker(u.st.clone()));
    // Kabar penyalinan pertama ditunggu di sini, supaya tidak dikira kabar pesan berikutnya.
    assert_eq!(k.next().await.as_deref(), Some("chat"));
    assert_eq!(u.count("select count(*) from chat_messages").await, 1);

    // Pesan baru: tanpa webhook tidak terlihat (tidak bertanya terus), dengan webhook langsung tersalin dan browser dikabari.
    *db.lock().unwrap() = talk(vec![msg(1, "pelanggan", "halo", now - 60), msg(2, "pelanggan", "ada promo?", now)]);
    u.get("/chats").await;
    assert_eq!(u.count("select count(*) from chat_messages").await, 1);
    assert_eq!(u.hook("message.received", json!({"text": "ada promo?"}), "salah").await, StatusCode::FORBIDDEN);
    let start = std::time::Instant::now();
    assert_eq!(u.hook("message.received", json!({"text": "ada promo?"}), "rahasia-uji").await, StatusCode::OK);
    assert_eq!(k.next().await.as_deref(), Some("chat"));
    assert!(start.elapsed() < std::time::Duration::from_secs(3), "{:?}", start.elapsed());
    assert_eq!(u.count("select count(*) from chat_messages").await, 2);

    // Balasan AI hanya terlihat dari status pesan yang belum dikenal. ChatGerCep mencatatnya sedikit terlambat.
    assert_eq!(u.hook("message.status", json!({"message_id": "baru", "status": "sent"}), "rahasia-uji").await, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    *db.lock().unwrap() = talk(vec![msg(1, "pelanggan", "halo", now - 60), msg(2, "pelanggan", "ada promo?", now), msg(3, "ai", "Belum ada Kak", now + 1)]);
    assert_eq!(k.next().await.as_deref(), Some("chat"));
    assert_eq!(u.count("select count(*) from chat_messages").await, 3);

    // Status pesan yang sudah dikenal langsung dikabarkan. Kabar yang sama dua kali tidak membangunkan siapa pun.
    sqlx::query("insert into wa_outbox (message_id, ref, phone_key, status, at, chat_message_id) values ('baru', 'r', '85700001111', 'sent', now(), 3)").execute(&u.st.db).await.unwrap();
    for _ in 0..2 {
        assert_eq!(u.hook("message.status", json!({"message_id": "baru", "status": "read"}), "rahasia-uji").await, StatusCode::OK);
    }
    assert_eq!(k.next().await.as_deref(), Some("chat"));
    // Server dimatikan: sambungannya ditutup, tidak menahan pemasangan versi baru.
    u.st.closing.send_replace(true);
    assert_eq!(k.next().await, None);
    worker.abort();
}

#[sqlx::test]
async fn kabar_erp_harus_bertanda_tangan(pool: PgPool) {
    let st = AppState::for_test(pool, crm::config::Config::for_test()).await;
    let app = crm::app(st.clone());
    let send = async |body: &'static str, secret: &str, age: i64| {
        let t = chrono::Utc::now().timestamp() - age;
        let mut m = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        m.update(format!("{t}.{body}").as_bytes());
        let r = Request::builder().method("POST").uri("/api/webhooks/erp").header("x-erp-signature", format!("t={t},v1={}", hex::encode(m.finalize().into_bytes()))).body(Body::from(body)).unwrap();
        app.clone().oneshot(r).await.unwrap().status()
    };
    let woken = async || tokio::time::timeout(std::time::Duration::from_millis(50), st.erp_wake.notified()).await.is_ok();
    let deleted = || st.erp_deleted.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(send(r#"{"type":"orders.changed"}"#, "salah", 0).await, StatusCode::FORBIDDEN);
    assert_eq!(send(r#"{"type":"orders.changed"}"#, "rahasia-erp", 4 * 86_400).await, StatusCode::FORBIDDEN);
    assert!(!woken().await);
    assert_eq!(send(r#"{"type":"orders.changed"}"#, "rahasia-erp", 0).await, StatusCode::NO_CONTENT);
    assert!(woken().await && !deleted());
    assert_eq!(send(r#"{"type":"orders.deleted"}"#, "rahasia-erp", 0).await, StatusCode::NO_CONTENT);
    assert!(woken().await && deleted());
}

/// Media chat dari awal sampai tampil: yang lama dikejar sekali saat server menyala, yang baru lewat webhook, tanpa bertanya berkala.
#[sqlx::test]
async fn media_di_chat(pool: PgPool) {
    let now = chrono::Utc::now().timestamp();
    let iso = |t: i64| chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339();
    // PNG 3x2 piksel, dan "video" yang isinya angka urut supaya potongannya bisa diperiksa.
    let png: Vec<u8> = hex::decode("89504e470d0a1a0a0000000d49484452000000030000000208020000001216f14d").unwrap();
    let video: Vec<u8> = (0..=255).cycle().take(5000).collect();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let row = |id: &str, who: &str, phone: &str, kind: &str, text: &str, file: &str, at: i64| json!({"message_id": id, who: phone, "account_id": "acc_1", "type": kind, "text": text, "media_url": if file.is_empty() { Value::Null } else { json!(format!("{base}/file/{file}")) }, "received_at": iso(at), "created_at": iso(at)});
    let inbound = json!({"data": [row("in1", "from", "6281200000001", "text", "halo", "", now - 900), row("in2", "from", "6281200000001", "image", "[Image]", "a.png", now - 800), {"message_id": "lain", "from": "6281200000001", "account_id": "acc_lain", "type": "image", "text": "", "media_url": format!("{base}/file/a.png"), "received_at": iso(now - 800)}], "has_more": false, "next_cursor": null});
    let outbound = Arc::new(Mutex::new(json!({"data": [row("out1", "to", "6281200000001", "video", "", "b.mp4", now - 700), row("out2", "to", "6281200000001", "image", "ini resinya  kak", "a.png", now - 600), row("out3", "to", "6281200000001", "image", "", "hilang.png", now - 500)], "has_more": false, "next_cursor": null})));
    let (sent, log, files) = (outbound.clone(), asked.clone(), (png.clone(), video.clone()));
    let r = Router::new().fallback(move |uri: axum::http::Uri| {
        let (log, inbound, outbound, files) = (log.clone(), inbound.clone(), sent.lock().unwrap().clone(), files.clone());
        async move {
            let path = uri.path().to_string();
            if !path.starts_with("/file/") {
                log.lock().unwrap().push(uri.to_string());
            }
            match path.as_str() {
                "/api/v2/messages/inbound" => Json(inbound).into_response(),
                "/api/v2/messages" if uri.query().unwrap_or_default().contains("source=chat") => Json(outbound).into_response(),
                "/file/a.png" => ([(header::CONTENT_TYPE, "image/png")], files.0).into_response(),
                "/file/b.mp4" => ([(header::CONTENT_TYPE, "video/mp4")], files.1).into_response(),
                "/file/c.html" => ([(header::CONTENT_TYPE, "text/html")], "<script>1</script>").into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    });
    tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
    let (chat, db) = chatgercep().await;
    let m = |id: &str, who: &str, text: &str, at: i64| json!({"id": id, "peran": who, "teks": text, "waktu": at});
    db.lock().unwrap().push(json!({"id": "41", "telepon": "6281200000001", "nama": "Budi", "bot": "aktif", "jeda": 0, "m": [m("1", "pelanggan", "halo", now - 900), m("2", "pelanggan", "[Foto]", now - 800), m("3", "manusia", "[Lampiran media]", now - 698), m("4", "manusia", "ini resinya kak", now - 597), m("5", "manusia", "[Lampiran media]", now - 495)]}));
    let u = Uji::new(pool, Config { chat: Some(chat), wa: Some(SendWia { base: base.clone(), key: "k".into(), account: "acc_1".into(), live: true }), ..Config::for_test() }).await;
    crm::chat::sync(&u.st, true).await.unwrap();
    let id = u.get("/chats").await["rows"][0]["id"].as_i64().unwrap();
    let shown = async || u.get(&format!("/chats/{id}")).await["messages"].as_array().unwrap().iter().map(|m| (m["text"].as_str().unwrap().to_string(), m["media"]["kind"].as_str().unwrap_or("-").to_string(), m["media"]["state"].as_str().unwrap_or("-").to_string())).collect::<Vec<_>>();
    let row = |t: &str, k: &str, s: &str| (t.to_string(), k.to_string(), s.to_string());
    assert_eq!(shown().await[1], row("", "image", "loading"), "belum ada berkasnya: ditandai, bukan tulisan [Foto]");

    let job = tokio::spawn(crm::media::worker(u.st.clone()));
    let until = async |want: Vec<(String, String, String)>| { for _ in 0..80 { if shown().await == want { return } tokio::time::sleep(std::time::Duration::from_millis(100)).await } assert_eq!(shown().await, want) };
    let mut want = vec![row("halo", "-", "-"), row("", "image", "ready"), row("", "video", "ready"), row("ini resinya kak", "image", "ready"), row("", "image", "gone")];
    until(want.clone()).await;
    assert_eq!(u.count("select count(*) from chat_media").await, 4, "nomor SendWia lain tidak ikut");
    assert_eq!(u.get("/chats").await["rows"][0]["snippet"], "Foto");
    let polled = asked.lock().unwrap().iter().filter(|p| p.contains("inbound") || p.contains("source=chat")).count();
    assert_eq!(polled, 2);

    // Yang baru datang lewat webhook. Kabarnya bisa mendahului catatan ChatGerCep.
    let hook = json!({"message_id": "in9", "from": "6281200000001", "type": "document", "text": "", "media_url": format!("{base}/file/c.html"), "media_mime": "text/html", "received_at": iso(now)});
    assert_eq!(u.hook("message.received", hook.clone(), "rahasia-uji").await, StatusCode::OK);
    assert_eq!(u.hook("message.received", hook, "rahasia-uji").await, StatusCode::OK);
    db.lock().unwrap()[0]["m"].as_array_mut().unwrap().push(m("6", "pelanggan", "[Dokumen]", now));
    crm::chat::sync(&u.st, true).await.unwrap();
    want.push(row("", "document", "ready"));
    until(want.clone()).await;
    assert_eq!(asked.lock().unwrap().iter().filter(|p| p.contains("inbound") || p.contains("source=chat")).count(), polled, "tidak bertanya lagi ke SendWia");
    u.hook("message.received", json!({"message_id": "x", "from": "6281200000001", "type": "image", "text": "", "media_url": "https://jahat.test/a.png"}), "rahasia-uji").await;
    assert_eq!(u.count("select count(*) from chat_media").await, 5, "alamat di luar SendWia ditolak");

    // Kiriman admin dari HP: webhooknya tanpa alamat berkas, dan berkasnya baru ada di daftar pesan belakangan.
    let phone = json!({"message_id": "out9", "to": "6281200000001", "type": "image", "text": null, "source": "phone", "account_id": "acc_1", "sent_at": iso(now)});
    u.hook("message.sent_from_phone", phone.clone(), "rahasia-uji").await;
    db.lock().unwrap()[0]["m"].as_array_mut().unwrap().push(m("7", "manusia", "[Lampiran media]", now + 1));
    crm::chat::sync(&u.st, true).await.unwrap();
    want.push(row("", "image", "loading"));
    until(want.clone()).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    outbound.lock().unwrap()["data"].as_array_mut().unwrap().insert(0, json!({"message_id": "out9", "to": "6281200000001", "account_id": "acc_1", "type": "image", "text": "[Image]", "media_url": format!("{base}/file/a.png"), "created_at": iso(now)}));
    u.hook("message.sent_from_phone", phone, "rahasia-uji").await;
    *want.last_mut().unwrap() = row("", "image", "ready");
    until(want).await;
    assert_eq!(u.count("select count(*) from chat_media where gone").await, 1, "yang masih ditunggu tidak dianggap hilang");

    let open = async |media: i64, cookie: &str, range: Option<&str>| {
        let mut r = Request::builder().uri(format!("/media/{media}")).header(header::COOKIE, cookie);
        if let Some(v) = range { r = r.header(header::RANGE, v); }
        let res = u.app.clone().oneshot(r.body(Body::empty()).unwrap()).await.unwrap();
        let h = |k: header::HeaderName| res.headers().get(k).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
        (res.status(), h(header::CONTENT_TYPE), h(header::CONTENT_DISPOSITION), h(header::CACHE_CONTROL), axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap())
    };
    let media = async |sql: &'static str| u.count(sql).await;
    let photo = media("select id from chat_media where message_id = 'in2'").await;
    let (s, kind, name, cache, body) = open(photo, &u.cookie, None).await;
    assert_eq!((s, kind.as_str(), &body[..]), (StatusCode::OK, "image/png", &png[..]));
    assert!(name.starts_with("inline") && cache.contains("immutable"));
    assert_eq!(u.count("select (width * 10 + height)::bigint from chat_media where message_id = 'in2'").await, 32);
    assert_eq!(open(photo, "", None).await.0, StatusCode::UNAUTHORIZED, "hanya yang sudah masuk");
    let (s, .., body) = open(media("select id from chat_media where message_id = 'out1'").await, &u.cookie, Some("bytes=300-309")).await;
    assert_eq!((s, &body[..]), (StatusCode::PARTIAL_CONTENT, &video[300..310]));
    let (_, kind, name, ..) = open(media("select id from chat_media where message_id = 'in9'").await, &u.cookie, None).await;
    assert!(kind == "application/octet-stream" && name.starts_with("attachment"), "halaman kiriman orang tidak pernah dibuka di browser");
    assert_eq!(open(media("select id from chat_media where message_id = 'out3'").await, &u.cookie, None).await.0, StatusCode::NOT_FOUND);
    job.abort();
    let _ = std::fs::remove_dir_all(&u.st.cfg.media_dir);
}

/// "Baik" yang menutup obrolan sengaja tidak dibalas AI, jadi tidak ditandai "Perlu dibalas". Pesan berikutnya kembali dihitung.
#[sqlx::test]
async fn ucapan_penutup_bukan_perlu_dibalas(pool: PgPool) {
    let (chat, db) = chatgercep().await;
    let now = chrono::Utc::now().timestamp();
    let m = |id: &str, who: &str, text: &str, ago: i64| json!({"id": id, "peran": who, "teks": text, "waktu": now - ago});
    db.lock().unwrap().push(json!({"id": "51", "telepon": "6281200000001", "nama": "Budi", "bot": "aktif", "jeda": 0, "m": [m("1", "ai", "ditunggu ya kak", 900), m("2", "pelanggan", "Baik", 800)]}));
    let u = Uji::new(pool, Config { chat: Some(chat), ..Config::for_test() }).await;
    let waiting = async || { crm::chat::sync(&u.st, true).await.unwrap(); (u.get("/chats").await["waiting"].as_i64().unwrap(), u.get("/home/now").await["chat_waiting"].as_i64().unwrap()) };
    assert_eq!(waiting().await, (1, 1));
    db.lock().unwrap()[0]["selesai"] = json!(true);
    assert_eq!(waiting().await, (0, 0));
    db.lock().unwrap()[0]["selesai"] = json!(false);
    db.lock().unwrap()[0]["m"].as_array_mut().unwrap().push(m("3", "pelanggan", "eh ongkirnya berapa", 300));
    assert_eq!(waiting().await, (1, 1));
}

/// ERP tiruan: memeriksa tanda tangan seperti aslinya, menyimpan satu chat Shopee dan satu chat TikTok toko 2.
async fn erp_api() -> (String, std::sync::Arc<std::sync::Mutex<Value>>) {
    use axum::{extract::{Request, State}, response::IntoResponse};
    type Db = std::sync::Arc<std::sync::Mutex<Value>>;
    let now = chrono::Utc::now();
    let ago = |m: i64| (now - chrono::TimeDelta::minutes(m)).to_rfc3339();
    let db: Db = std::sync::Arc::new(std::sync::Mutex::new(json!({"calls": [], "down": false, "ai": {"shops": [{"key": "shopee", "mode": "mati", "connected": true}], "testers": "", "model": "CRM-CLORISMEN", "answered": 0, "handed": 0, "seconds": 0.0, "good": 0, "fixed": 0, "from_admin": 5, "from_ai": 0, "guide": "", "guide_at": null},
        "rows": [
            {"id": 7, "shop": "shopee", "name": "budi.s", "ai": false, "reason": "Komplain barang rusak", "waiting": true, "snippet": "mohon maaf ya kak", "last_by": "ai", "last_at": ago(3), "changed": 1000},
            {"id": 8, "shop": "tiktok2", "name": "Fajar", "ai": true, "reason": null, "waiting": false, "snippet": "makasih", "last_by": "customer", "last_at": ago(90), "changed": 2000}],
        "messages": [
            {"by": "auto", "type": "teks", "text": "Selamat datang", "quoted": null, "image": null, "video": null, "order": null, "at": ago(9)},
            {"by": "customer", "type": "pesanan", "text": "", "quoted": null, "image": null, "video": null, "order": "2612AB", "at": ago(8)},
            {"by": "customer", "type": "gambar", "text": "", "quoted": null, "image": "https://cf.shopee.co.id/file/x", "video": null, "order": null, "at": ago(7)},
            {"by": "customer", "type": "teks", "text": "pecah kak", "quoted": "sudah dikirim ya", "image": null, "video": null, "order": null, "at": ago(6)},
            {"by": "ai", "type": "teks", "text": "mohon maaf ya kak", "quoted": null, "image": null, "video": null, "order": null, "at": ago(3)}]})));
    async fn answer(State(db): State<Db>, req: Request) -> axum::response::Response {
        let (parts, body) = req.into_parts();
        let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        let (path, method) = (parts.uri.to_string(), parts.method.to_string());
        let sign = parts.headers["x-crm-signature"].to_str().unwrap().to_string();
        let t = sign.split(',').next().unwrap().trim_start_matches("t=");
        let mut m = Hmac::<sha2::Sha256>::new_from_slice(b"rahasia-erp").unwrap();
        m.update(format!("{t}.{method} {path}\n{}", String::from_utf8_lossy(&body)).as_bytes());
        if sign != format!("t={t},v1={}", hex::encode(m.finalize().into_bytes())) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let input: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let mut db = db.lock().unwrap();
        db["calls"].as_array_mut().unwrap().push(json!(format!("{method} {path}")));
        if db["down"] == true {
            return (StatusCode::BAD_GATEWAY, axum::Json(json!({"message": "Ditolak Shopee. Pembeli sudah lama diam."}))).into_response();
        }
        if let Some(codes) = path.strip_prefix("/api/crm/payments?codes=") {
            let rows: Vec<Value> = db["bills"].as_array().into_iter().flatten().filter(|b| codes.split(',').any(|c| b["code"] == c)).cloned().collect();
            return axum::Json(json!({"rows": rows})).into_response();
        }
        let path = path.trim_start_matches("/api/crm/chat").to_string();
        if path.starts_with('?') {
            let at: i64 = path.split(['=', '&']).nth(1).unwrap().parse().unwrap();
            let rows: Vec<Value> = db["rows"].as_array().unwrap().iter().filter(|r| r["changed"].as_i64().unwrap() >= at).cloned().collect();
            return axum::Json(json!({"rows": rows, "more": false})).into_response();
        }
        if path == "/ai" {
            if method == "PUT" {
                db["ai"]["shops"][0]["mode"] = input["mode"].clone();
                db["ai"]["testers"] = input["testers"].clone();
            }
            return axum::Json(db["ai"].clone()).into_response();
        }
        if path == "/7" {
            return axum::Json(json!({"chat": db["rows"][0], "messages": db["messages"], "reply_until": (chrono::Utc::now() + chrono::TimeDelta::days(6)).to_rfc3339()})).into_response();
        }
        let r = &mut db["rows"][0];
        r["waiting"] = json!(false);
        r["ai"] = json!(input["on"] == true);
        if path == "/7/reply" {
            (r["last_by"], r["snippet"]) = (json!("admin"), input["text"].clone());
        }
        axum::Json(r.clone()).into_response()
    }
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let app = Router::new().fallback(answer).with_state(db.clone());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (base, db)
}

/// Link bayar pesanan website sampai ke AI bersama batas waktunya, dan hanya dikirim lagi bila berubah.
#[sqlx::test]
async fn link_bayar_pesanan_website_sampai_ke_ai(pool: PgPool) {
    let (chat, got) = chatgercep().await;
    let (base, db) = erp_api().await;
    let u = Uji::new(pool, Config { chat: Some(chat.clone()), erp_api: Some(base), ..Config::for_test() }).await;
    let run = async |q: &'static str| { sqlx::query(q).execute(&u.st.db).await.unwrap(); };
    let calls = || std::mem::take(db.lock().unwrap()["calls"].as_array_mut().unwrap());
    let sent = async || { while crm::buyers::push(&u.st, &chat).await.unwrap() {} std::mem::take(&mut *got.lock().unwrap()) };
    assert_eq!(crm::erp::payments(&u.st).await.unwrap(), 0);
    assert!(calls().is_empty(), "tidak ada yang belum dibayar: ERP tidak ditanya");

    run("insert into customers (phone_key, name, phone, channel) values ('81200000001', 'Muhammad', '081200000001', 'website')").await;
    run("insert into orders (channel, order_no, customer_id, total, ordered_at, status, cancelled, auto) select 'website', v.no, c.id, 79000, now() - v.ago, v.st, v.st = 'unpaid', true
        from customers c, (values ('WEB-LAMA22', interval '9 days', 'completed'), ('WEB-EN9ZCE', interval '23 hours', 'unpaid'), ('WEB-CAP5MU', interval '22 hours', 'unpaid')) v(no, ago, st)").await;
    run("insert into order_items (order_id, name, qty) select id, 'Clorismen Brightening Serum', 1 from orders").await;
    let bill = |code: &str, url: Option<&str>| json!({"code": code, "total": 89000, "url": url, "until": url.map(|_| 1_800_000_000), "items": [{"name": "Clorismen Brightening Serum", "link": "https://clorismen.test/produk/serum"}]});
    db.lock().unwrap()["bills"] = json!([bill("WEB-EN9ZCE", Some("https://bayar.test/s1"))]);
    assert_eq!(crm::erp::payments(&u.st).await.unwrap(), 1);
    assert_eq!(calls(), [json!("GET /api/crm/payments?codes=WEB-CAP5MU,WEB-EN9ZCE")]);
    let rows = sent().await;
    assert_eq!((rows.len(), rows[0]["pesanan"].as_array().unwrap().len(), &rows[0]["pesanan"][0]["status"]), (1, 1, &json!("sudah diterima")), "yang belum dibayar tidak dianggap miliknya");
    let t = &rows[0]["tagihan"];
    assert_eq!((&t[0]["nomor"], &t[0]["bayar"], &t[0]["total"], &t[0]["produk"]), (&json!("WEB-CAP5MU"), &json!(null), &json!(79000), &json!([{"nama": "Clorismen Brightening Serum", "link": null}])), "belum dikenal ERP: tanpa link");
    assert_eq!((&t[1]["nomor"], &t[1]["bayar"], &t[1]["sampai"], &t[1]["total"]), (&json!("WEB-EN9ZCE"), &json!("https://bayar.test/s1"), &json!(1_800_000_000), &json!(89000)));
    assert_eq!(t[1]["produk"][0]["link"], "https://clorismen.test/produk/serum");

    // Sama: tidak ada yang ditulis maupun dikirim. Bayar ulang: link baru langsung dikirim.
    assert_eq!(crm::erp::payments(&u.st).await.unwrap(), 0);
    assert!(sent().await.is_empty());
    db.lock().unwrap()["bills"] = json!([bill("WEB-EN9ZCE", Some("https://bayar.test/s2"))]);
    assert_eq!(crm::erp::payments(&u.st).await.unwrap(), 1);
    assert_eq!(sent().await[0]["tagihan"][1]["bayar"], "https://bayar.test/s2");

    // ERP terganggu: link yang sudah ada tetap tersimpan.
    db.lock().unwrap()["down"] = json!(true);
    assert!(crm::erp::payments(&u.st).await.is_err());
    assert_eq!(u.count("select count(*) from orders where payment->>'url' = 'https://bayar.test/s2'").await, 1);

    // Salah satunya dibayar: tidak ada lagi yang ditagih, karena ia jadi membeli.
    run("update orders set status = 'paid', cancelled = false where order_no = 'WEB-CAP5MU'").await;
    assert_eq!(sent().await[0]["tagihan"], json!([]));

    // Pesanan lama yang belum pernah tersalin ditanyakan sekali, untuk halaman produknya.
    run("insert into customers (phone_key, name, phone, channel) values ('81200000002', 'Wati', '081200000002', 'website')").await;
    run("insert into orders (channel, order_no, customer_id, total, ordered_at, status, cancelled, auto) select 'website', v.no, c.id, 79000, now() - v.ago, 'unpaid', true, true
        from customers c, (values ('WEB-TUA333', interval '20 days'), ('WEB-BASI44', interval '40 days')) v(no, ago) where c.phone_key = '81200000002'").await;
    db.lock().unwrap()["down"] = json!(false);
    db.lock().unwrap()["bills"] = json!([bill("WEB-EN9ZCE", Some("https://bayar.test/s2")), bill("WEB-TUA333", None)]);
    calls();
    assert_eq!((crm::erp::payments(&u.st).await.unwrap(), crm::erp::payments(&u.st).await.unwrap()), (1, 0));
    assert_eq!(calls(), [json!("GET /api/crm/payments?codes=WEB-EN9ZCE,WEB-TUA333"), json!("GET /api/crm/payments?codes=WEB-EN9ZCE")]);
    let rows = sent().await;
    assert_eq!((rows.len(), &rows[0]["tagihan"][0]["bayar"], &rows[0]["tagihan"][0]["produk"][0]["link"]), (1, &json!(null), &json!("https://clorismen.test/produk/serum")));
}

#[sqlx::test]
async fn foto_profil_toko_disalin_kecil_dan_mengikuti_pembeli(pool: PgPool) {
    type Hits = std::sync::Arc<std::sync::Mutex<Vec<String>>>;
    let hits = Hits::default();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cdn = format!("http://{}", l.local_addr().unwrap());
    let app = Router::new().route("/{file}", get(|State(h): State<Hits>, Path(file): Path<String>| async move {
        h.lock().unwrap().push(file.clone());
        match file.as_str() {
            "hangus" => StatusCode::FORBIDDEN.into_response(),
            "gangguan" => StatusCode::BAD_GATEWAY.into_response(),
            "halaman" => "<html>".into_response(),
            _ => {
                let mut png = std::io::Cursor::new(vec![]);
                image::RgbImage::from_pixel(640, 640, image::Rgb([file.len() as u8, 90, 160])).write_to(&mut png, image::ImageFormat::Png).unwrap();
                png.into_inner().into_response()
            }
        }
    })).with_state(hits.clone());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

    let (base, db) = erp_api().await;
    let u = Uji::new(pool, Config { erp_api: Some(base), ..Config::for_test() }).await;
    let sync = async |shopee: &str, tiktok: &str| {
        {
            let mut db = db.lock().unwrap();
            for (i, url) in [shopee, tiktok].iter().enumerate() {
                db["rows"][i]["avatar"] = json!(if url.is_empty() { String::new() } else { format!("{cdn}/{url}") });
            }
        }
        crm::market::pull(&u.st).await.unwrap();
        let n = crm::avatar::copy(&u.st).await.unwrap();
        let rows = u.get("/chats").await["rows"].clone();
        let hit = std::mem::take(&mut *hits.lock().unwrap());
        (n, [rows[0]["avatar"].as_str().map(String::from), rows[1]["avatar"].as_str().map(String::from)], hit.len())
    };
    let (n, [budi, fajar], hit) = sync("", "foto?x-expires=1").await;
    assert_eq!((n, budi, hit), (1, None, 1), "tanpa foto tetap inisial");
    let first = fajar.unwrap();
    assert!(first.starts_with("/avatar/8?v="), "{first}");
    let res = u.app.clone().oneshot(Request::get(&first).header("cookie", &u.cookie).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!((res.status(), res.headers()["content-type"].to_str().unwrap(), res.headers()["cache-control"].to_str().unwrap().contains("immutable")), (StatusCode::OK, "image/jpeg", true));
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    assert!(bytes.len() < 3_000, "{} byte", bytes.len());
    let anon = u.app.clone().oneshot(Request::get(&first).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(anon.status(), StatusCode::UNAUTHORIZED, "hanya untuk yang masuk");

    // Alamat TikTok selalu bertanda tangan baru: foto yang sama tidak diunduh lagi, yang berganti diunduh dan alamatnya ikut berganti.
    let (n, [_, same], hit) = sync("", "foto?x-expires=2").await;
    assert_eq!((n, same.as_deref(), hit), (0, Some(first.as_str()), 0));
    let (n, [_, new], hit) = sync("", "foto-baru?x-expires=3").await;
    assert!((n, hit) == (1, 1) && new.is_some() && new.as_deref() != Some(first.as_str()));
    // Dihapus pembelinya: kembali ke inisial.
    assert_eq!(sync("", "").await, (0, [None, None], 0));

    // Alamat hangus atau bukan gambar tidak diulang sampai ada alamat baru. Gangguan sesaat dicoba lagi di kabar berikutnya.
    assert_eq!(sync("hangus?a=1", "halaman").await, (0, [None, None], 2));
    assert_eq!(sync("hangus?a=1", "halaman").await.2, 0);
    assert_eq!(sync("hangus?a=2", "gangguan").await.2, 2);
    assert_eq!(sync("hangus?a=2", "gangguan").await.2, 1);
}

#[sqlx::test]
async fn chat_shopee_dan_tiktok_ditarik_dari_erp(pool: PgPool) {
    let (base, db) = erp_api().await;
    let u = Uji::new(pool, Config { erp_api: Some(base), ..Config::for_test() }).await;
    // Satu chat WhatsApp di antaranya: ketiganya tampil dalam satu daftar menurut waktu.
    sqlx::query("insert into chats (phone_key, phone, name, remote_id, snippet, last_by, last_at, customer_at) values ('85700001111', '6285700001111', 'Dewi', 1, 'halo', 'customer', now() - interval '30 minutes', now() - interval '30 minutes')").execute(&u.st.db).await.unwrap();
    assert_eq!(crm::market::pull(&u.st).await.unwrap(), 2);
    assert_eq!(crm::market::pull(&u.st).await.unwrap(), 0, "yang tidak berubah tidak ditulis ulang");
    let names = |v: &Value| v["rows"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let all = u.get("/chats").await;
    assert_eq!((names(&all), &all["waiting"]), (vec!["budi.s".into(), "Dewi".into(), "Fajar".into()], &json!(2)));
    assert_eq!((&all["rows"][0]["id"], &all["rows"][0]["shop"], &all["rows"][0]["waiting"], &all["rows"][1]["shop"]), (&json!(-7), &json!("shopee"), &json!(true), &json!("whatsapp")));
    assert_eq!(names(&u.get("/chats?shop=whatsapp").await), ["Dewi"]);
    assert_eq!(names(&u.get("/chats?shop=shopee").await), ["budi.s"]);
    assert_eq!(names(&u.get("/chats?shop=tiktok").await), ["Fajar"]);
    assert_eq!(names(&u.get("/chats?waiting=true").await), ["budi.s", "Dewi"]);
    assert_eq!(names(&u.get("/chats?q=FAJ").await), ["Fajar"]);
    assert_eq!(u.get("/home/now").await["chat_waiting"], 2);

    let t = u.get("/chats/-7").await;
    let m = t["messages"].as_array().unwrap();
    assert_eq!((&t["chat"]["reason"], m.len(), &m[0]["template"], &m[1]["text"]), (&json!("Komplain barang rusak"), 5, &json!(true), &json!("[Kartu pesanan 2612AB]")));
    assert_eq!((&m[2]["media"]["url"], &m[3]["quoted"], &m[4]["by"]), (&json!("https://cf.shopee.co.id/file/x"), &json!("sudah dikirim ya"), &json!("ai")));

    assert_eq!(u.call("POST", "/chats/-7/reply", json!({"text": "x".repeat(601)})).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(u.call("POST", "/chats/-7/reply", json!({"text": "kami kirim ulang ya kak"})).await.0, StatusCode::NO_CONTENT);
    let r = &u.get("/chats?shop=shopee").await["rows"][0];
    assert_eq!((&r["last_by"], &r["waiting"], &r["ai"], &r["snippet"]), (&json!("admin"), &json!(false), &json!("paused"), &json!("kami kirim ulang ya kak")));
    assert_eq!(u.call("PUT", "/chats/-7/ai", json!({"on": true})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(u.get("/chats?shop=shopee").await["rows"][0]["ai"], "on");

    // ERP menolak: alasannya sampai ke admin, daftar yang tersimpan tetap tampil.
    db.lock().unwrap()["down"] = json!(true);
    let (s, v) = u.call("POST", "/chats/-7/reply", json!({"text": "halo"})).await;
    assert_eq!((s, &v["message"]), (StatusCode::BAD_REQUEST, &json!("Ditolak Shopee. Pembeli sudah lama diam.")));
    assert_eq!(names(&u.get("/chats?shop=shopee").await), ["budi.s"]);
}

#[sqlx::test]
async fn chat_marketplace_ditarik_saat_dikabari_dan_pengaturannya_khusus_admin(pool: PgPool) {
    let (base, db) = erp_api().await;
    let u = Uji::new(pool, Config { erp_api: Some(base), ..Config::for_test() }).await;
    let worker = tokio::spawn(crm::market::worker(u.st.clone()));
    while u.count("select count(*) from market_chats").await < 2 { tokio::time::sleep(std::time::Duration::from_millis(20)).await; }
    let calls = || db.lock().unwrap()["calls"].as_array().unwrap().len();
    let before = calls();
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(calls(), before, "tanpa kabar tidak bertanya ke ERP");
    let mut k = Kabar::open(&u).await;
    assert_eq!(k.next().await.as_deref(), Some("live"));
    { let mut d = db.lock().unwrap(); d["rows"][1]["snippet"] = json!("ready kak?"); d["rows"][1]["changed"] = json!(9000); }
    let body = r#"{"type":"chats.changed"}"#;
    let t = chrono::Utc::now().timestamp();
    let mut m = Hmac::<sha2::Sha256>::new_from_slice(b"rahasia-erp").unwrap();
    m.update(format!("{t}.{body}").as_bytes());
    let r = Request::builder().method("POST").uri("/api/webhooks/erp").header("x-erp-signature", format!("t={t},v1={}", hex::encode(m.finalize().into_bytes()))).body(Body::from(body)).unwrap();
    assert_eq!(u.app.clone().oneshot(r).await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(k.next().await.as_deref(), Some("chat"));
    assert_eq!(u.get("/chats?shop=tiktok").await["rows"][0]["snippet"], "ready kak?");

    assert_eq!(u.get("/market/ai").await["from_admin"], 5);
    let (s, v) = u.call("PUT", "/market/ai", json!({"shop": "shopee", "mode": "uji", "testers": "saya"})).await;
    assert_eq!((s, &v["shops"][0]["mode"], &v["testers"]), (StatusCode::OK, &json!("uji"), &json!("saya")));
    let cs = u.login("cs@uji.test").await;
    assert_eq!(send(&u.app, "GET", "/market/ai", &cs, None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&u.app, "PUT", "/market/ai", &cs, Some(json!({"shop": "shopee", "mode": "mati", "testers": ""}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&u.app, "GET", "/chats/-7", &cs, None).await.0, StatusCode::OK);
    worker.abort();
}
