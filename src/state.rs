use crate::config::Config;
use sqlx::{PgPool, postgres::{PgConnectOptions, PgPoolOptions}};
use std::{collections::HashMap, str::FromStr, sync::{Arc, Mutex, atomic::AtomicBool}, time::{Duration, Instant}};
use tokio::sync::{Notify, Semaphore, broadcast, watch};

type LastSync = (Instant, Result<(), crate::chatgercep::Rejected>);

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub cfg: Arc<Config>,
    /// Database ERP, dibaca saja.
    pub erp: Option<sqlx::MySqlPool>,
    pub http: reqwest::Client,
    pub login_tries: Arc<Mutex<HashMap<String, (u32, Instant)>>>,
    /// Hitungan kata sandi (19 MB per hitungan) dan pembacaan berkas dibatasi jumlahnya sekaligus.
    pub hashing: Arc<Semaphore>,
    pub heavy: Arc<Semaphore>,
    /// Kapan chat terakhir disamakan dengan ChatGerCep, dan hasilnya.
    pub chat_sync: Arc<tokio::sync::Mutex<Option<LastSync>>>,
    pub outbox_sync: Arc<tokio::sync::Mutex<()>>,
    /// Webhook: ada pesan baru, chat perlu disamakan sekarang.
    pub chat_wake: Arc<Notify>,
    /// Webhook ERP: ada pesanan berubah, dan apakah ada yang dihapus.
    pub erp_wake: Arc<Notify>,
    pub erp_deleted: Arc<AtomicBool>,
    /// Webhook ERP: ada chat Shopee atau TikTok yang berubah.
    pub market_wake: Arc<Notify>,
    /// Webhook: ada media baru untuk disalin, dan apakah daftar pesan SendWia perlu dibaca.
    pub media_wake: Arc<Notify>,
    pub media_look: Arc<AtomicBool>,
    /// Topik yang berubah, diteruskan ke browser yang terbuka (live.rs).
    pub news: broadcast::Sender<&'static str>,
    /// true = server sedang dimatikan. Sambungan ke browser ditutup supaya tidak menahannya.
    pub closing: Arc<watch::Sender<bool>>,
}

impl AppState {
    pub async fn connect(cfg: Config) -> anyhow::Result<Self> {
        let opts = PgConnectOptions::from_str(&cfg.database_url)?.options([("statement_timeout", "20000")]);
        let db = pool(10).min_connections(1).connect_with(opts).await?;
        let erp = match &cfg.erp_url { Some(u) => Some(crate::erp::connect(u).await?), None => None };
        Ok(Self { erp, ..Self::new(cfg, db)? })
    }

    pub fn new(cfg: Config, db: PgPool) -> anyhow::Result<Self> {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder().timeout(Duration::from_secs(15)).redirect(reqwest::redirect::Policy::none()).build()?;
        Ok(Self { db, erp: None, cfg: Arc::new(cfg), http, login_tries: Arc::default(), hashing: Arc::new(Semaphore::new(4)), heavy: Arc::new(Semaphore::new(2)), chat_sync: Arc::default(), outbox_sync: Arc::default(), chat_wake: Arc::default(), erp_wake: Arc::default(), erp_deleted: Arc::default(), market_wake: Arc::default(), media_wake: Arc::default(), media_look: Arc::default(), news: broadcast::channel(16).0, closing: Arc::new(watch::channel(false).0) })
    }

    pub async fn for_test(p: PgPool, cfg: Config) -> Self {
        let db = pool(4).connect_with(p.connect_options().as_ref().clone()).await.unwrap();
        Self::new(cfg, db).unwrap()
    }
}

/// Zona sesi WIB: `kolom::date` dan pembanding tanggal di SQL selalu tanggal Indonesia. Harus lewat `set` setelah tersambung,
/// karena sqlx selalu meminta UTC saat membuka koneksi dan itu mengalahkan opsi koneksi maupun setelan database.
fn pool(max: u32) -> PgPoolOptions {
    PgPoolOptions::new().max_connections(max).acquire_timeout(Duration::from_secs(5))
        .after_connect(|c, _| Box::pin(async move { sqlx::query("set time zone 'Asia/Jakarta'").execute(c).await.map(|_| ()) }))
}
