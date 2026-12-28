//! Klien API v1 mesin ChatGerCep Clorismen: membaca percakapan nomor resmi, membalas sebagai admin, dan menjeda AI per chat.
use crate::{config::ChatGercep, error::AppError};
use reqwest::Method;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct Rejected {
    pub code: String,
    pub text: String,
}
impl From<Rejected> for AppError {
    fn from(e: Rejected) -> Self {
        AppError::Bad(e.text)
    }
}
impl Rejected {
    fn new(code: &str, message: Option<&str>) -> Self {
        let text = match code {
            "network" => "ChatGerCep tidak menjawab. Coba lagi sebentar.".into(),
            "key_tidak_sah" => "Kunci ChatGerCep di server ini ditolak. Ganti dengan kunci yang masih berlaku.".into(),
            "fitur_tidak_dibuka" => "Fitur Riwayat percakapan belum dibuka untuk Clorismen di ChatGerCep.".into(),
            _ => match message {
                Some(m) => format!("ChatGerCep: {}", m.chars().take(300).collect::<String>()),
                None => "ChatGerCep sedang bermasalah. Coba lagi sebentar.".into(),
            },
        };
        Self { code: code.into(), text }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Count {
    pub masuk: i32,
    pub ai: i32,
    pub manusia: i32,
}
#[derive(Debug, Clone, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub telepon: Option<String>,
    pub nama: Option<String>,
    pub cuplikan: Option<String>,
    pub pengirim_akhir: String,
    pub jumlah: Count,
    pub terakhir_pada: i64,
    pub bot: String,
    #[serde(default)]
    pub jeda_sampai: i64,
}
#[derive(Debug, Clone, Deserialize)]
pub struct Message {
    pub id: String,
    pub peran: String,
    pub teks: String,
    pub waktu: i64,
}
#[derive(Debug, Deserialize)]
pub struct Page {
    pub data: Vec<Conversation>,
    pub berikutnya: Option<String>,
}
#[derive(Debug, Deserialize)]
pub struct Messages {
    pub data: Vec<Message>,
    pub ada_sebelumnya: bool,
}

async fn call<T: DeserializeOwned>(http: &reqwest::Client, cg: &ChatGercep, method: Method, path: &str, body: Option<Value>) -> Result<T, Rejected> {
    let mut r = http.request(method, format!("{}/api/v1{path}", cg.base)).bearer_auth(&cg.key).timeout(Duration::from_secs(10));
    if let Some(b) = body {
        r = r.json(&b);
    }
    let lost = |_| Rejected::new("network", None);
    let res = r.send().await.map_err(lost)?;
    let ok = res.status().is_success();
    let bytes = res.bytes().await.map_err(lost)?;
    if ok {
        return serde_json::from_slice(&bytes).map_err(|_| Rejected::new("shape", Some("jawabannya tidak dikenali.")));
    }
    let j: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Err(Rejected::new(j["galat"]["kode"].as_str().unwrap_or("http"), j["galat"]["pesan"].as_str()))
}

pub async fn conversations(http: &reqwest::Client, cg: &ChatGercep, after: Option<&str>) -> Result<Page, Rejected> {
    let next = after.map(|c| format!("&setelah={c}")).unwrap_or_default();
    call(http, cg, Method::GET, &format!("/nomor/{}/percakapan?batas=50{next}", cg.number), None).await
}
/// 100 pesan terbaru sebelum `before`, lama ke baru.
pub async fn messages(http: &reqwest::Client, cg: &ChatGercep, conversation: i64, before: Option<i64>) -> Result<Messages, Rejected> {
    let older = before.map(|b| format!("&sebelum={b}")).unwrap_or_default();
    call(http, cg, Method::GET, &format!("/nomor/{}/percakapan/{conversation}/pesan?batas=100{older}", cg.number), None).await
}
/// Balas sebagai admin dari nomor resmi. ChatGerCep menjeda AI di chat itu. Hasilnya id antrean.
pub async fn reply(http: &reqwest::Client, cg: &ChatGercep, conversation: i64, text: &str) -> Result<String, Rejected> {
    let j: Value = call(http, cg, Method::POST, &format!("/nomor/{}/percakapan/{conversation}/balas", cg.number), Some(json!({"teks": text}))).await?;
    j["id"].as_str().map(String::from).ok_or_else(|| Rejected::new("shape", Some("jawabannya tidak dikenali.")))
}
/// (status, alasan): antre, terkirim, dibaca, atau gagal.
pub async fn delivery(http: &reqwest::Client, cg: &ChatGercep, id: &str) -> Result<(String, Option<String>), Rejected> {
    let j: Value = call(http, cg, Method::GET, &format!("/pesan/{id}"), None).await?;
    Ok((j["status"].as_str().unwrap_or("antre").to_string(), j["alasan"].as_str().map(String::from)))
}
pub async fn set_ai(http: &reqwest::Client, cg: &ChatGercep, conversation: i64, on: bool, minutes: i32) -> Result<Conversation, Rejected> {
    let body = if on { json!({"bot": "lanjut", "layani_lagi": true}) } else { json!({"bot": "jeda", "menit": minutes}) };
    call(http, cg, Method::PATCH, &format!("/nomor/{}/percakapan/{conversation}", cg.number), Some(body)).await
}
