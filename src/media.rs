//! Media di chat: foto, stiker, video, suara, dan dokumen. Kabarnya datang dari webhook SendWia, berkasnya disalin ke MEDIA_DIR
//! karena SendWia menghapusnya setelah 30 hari. Yang terlewat selama server mati dikejar sekali saat server menyala.
use crate::{auth::User, config::SendWia, error::{ApiResult, AppError}, phone, sendwia, state::AppState};
use axum::{body::Body, extract::{Path, Request, State}, http::{HeaderValue, header}, response::{IntoResponse, Response}};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{collections::HashSet, path::PathBuf, sync::atomic::Ordering, time::Duration};
use tokio::io::AsyncWriteExt;
use tower_http::services::ServeFile;
use ts_rs::TS;

/// Batas dokumen di WhatsApp.
const MAX_BYTES: u64 = 100 << 20;
/// SendWia menyimpan berkas 30 hari.
const KEPT: TimeDelta = TimeDelta::days(31);
const MAX_TRIES: i16 = 8;
/// Webhook kiriman dari HP tidak menyebut alamat berkasnya; alamatnya baru ada di daftar pesan setelah SendWia selesai menyalin.
/// Dicari lagi 20 detik setelah pesannya, lalu 40, 80, dan seterusnya sampai sekitar 40 menit.
const DUE: &str = "at + interval '10 seconds' * power(2, tries + 1)";
/// Label yang ditulis ChatGerCep sebagai ganti medianya.
const LABELS: &str = "lampiran media|foto|gambar|image|dokumen|document|video|stiker|sticker|pesan suara|suara|audio";

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ChatMedia {
    pub id: i64,
    /// "image" | "sticker" | "video" | "audio" | "document" | "file" (tidak diketahui)
    pub kind: String,
    /// "ready" | "loading" (sedang disalin) | "gone" (berkasnya tidak ada di SendWia)
    pub state: String,
    pub mime: String,
    pub size: i64,
    pub width: Option<i32>,
    pub height: Option<i32>,
    /// Alamat asli di marketplace. null = berkasnya disimpan di CRM (/media/{id}).
    #[serde(default)]
    pub url: Option<String>,
}
/// `ChatMedia` sebagai JSON dari baris `d` tabel chat_media.
pub const JSON: &str = "case when d.id is not null then json_build_object('id', d.id, 'kind', d.kind, 'state', case when d.file is not null then 'ready' when d.gone then 'gone' else 'loading' end, 'mime', d.mime, 'size', d.size, 'width', d.width, 'height', d.height) end";
/// Tulisan di daftar chat untuk media terakhir.
pub const WORD: &str = "case d.kind when 'image' then 'Foto' when 'sticker' then 'Stiker' when 'video' then 'Video' when 'audio' then 'Pesan suara' else 'Dokumen' end";

/// Label tanpa berkas: kiriman yang tidak pernah disimpan SendWia. null = bukan media.
pub fn lost(text: &str, at: DateTime<Utc>) -> Option<ChatMedia> {
    if text.is_empty() || !caption(text).is_empty() {
        return None;
    }
    let kind = match text.trim_matches(['[', ']', ' ']).to_lowercase().as_str() { "foto" | "gambar" | "image" => "image", "stiker" | "sticker" => "sticker", "video" => "video", "pesan suara" | "suara" | "audio" => "audio", "dokumen" | "document" => "document", _ => "file" };
    let state = if at > Utc::now() - TimeDelta::hours(1) { "loading" } else { "gone" };
    Some(ChatMedia { id: 0, kind: kind.into(), state: state.into(), mime: String::new(), size: 0, width: None, height: None, url: None })
}
/// Tulisan yang menyertai media, tanpa label dari ChatGerCep.
pub fn caption(text: &str) -> &str {
    text.strip_prefix('[').and_then(|t| t.split_once(']')).filter(|(l, _)| LABELS.split('|').any(|x| x.eq_ignore_ascii_case(l.trim()))).map_or(text, |(_, rest)| rest.trim())
}
fn kind(kind: &str, mime: &str) -> &'static str {
    match mime.split('/').next().unwrap_or_default() {
        // Foto dari WhatsApp selalu JPEG; WebP adalah stiker.
        "image" if mime == "image/webp" => "sticker",
        "image" => "image",
        "video" => "video",
        "audio" => "audio",
        _ if mime.is_empty() => match kind { "image" => "image", "sticker" => "sticker", "video" => "video", "audio" | "voice" | "ptt" => "audio", _ => "document" },
        _ => "document",
    }
}

struct Found {
    message: String,
    phone: String,
    inbound: bool,
    kind: &'static str,
    caption: String,
    url: String,
    at: DateTime<Utc>,
}
/// Hanya berkas di penyimpanan SendWia.
fn ours(sw: &SendWia, url: &str) -> bool {
    let (Ok(u), Ok(base)) = (reqwest::Url::parse(url), reqwest::Url::parse(&sw.base)) else { return false };
    let host = u.host_str().unwrap_or_default();
    u.scheme() == "https" && (host == "sendwia.com" || host.ends_with(".sendwia.com")) || u.origin() == base.origin()
}
/// Bentuk webhook dan daftar pesan SendWia sama, kecuali nama waktunya. `url` kosong = berkasnya belum siap.
fn read(sw: &SendWia, d: &Value, inbound: bool) -> Option<Found> {
    let text = |k: &str| d[k].as_str().unwrap_or_default();
    if d["account_id"].as_str().is_some_and(|a| a != sw.account) || matches!(text("type"), "" | "text" | "interactive" | "button" | "location" | "contacts" | "reaction" | "template") {
        return None;
    }
    let url = Some(text("media_url")).filter(|u| u.is_empty() || ours(sw, u))?;
    let at = ["received_at", "sent_at", "created_at"].iter().find_map(|k| DateTime::parse_from_rfc3339(text(k)).ok()).map_or_else(Utc::now, |t| t.with_timezone(&Utc));
    Some(Found {
        message: Some(text("message_id")).filter(|i| !i.is_empty())?.into(), phone: phone::key(text(if inbound { "from" } else { "to" }))?, inbound,
        kind: kind(text("type"), text("media_mime")), caption: caption(text("text")).into(), url: url.into(), at,
    })
}
async fn save(db: &PgPool, rows: &[Found]) -> sqlx::Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let col = |f: fn(&Found) -> String| rows.iter().map(f).collect::<Vec<_>>();
    sqlx::query("insert into chat_media (message_id, phone_key, inbound, kind, caption, url, at) select * from unnest($1::text[], $2::text[], $3::bool[], $4::text[], $5::text[], $6::text[], $7::timestamptz[]) on conflict (message_id) do update set url = excluded.url, tries = 0, gone = false where chat_media.url = '' and excluded.url <> ''")
        .bind(col(|r| r.message.clone())).bind(col(|r| r.phone.clone())).bind(rows.iter().map(|r| r.inbound).collect::<Vec<_>>()).bind(col(|r| r.kind.into())).bind(col(|r| r.caption.clone())).bind(col(|r| r.url.clone()))
        .bind(rows.iter().map(|r| r.at).collect::<Vec<_>>()).execute(db).await.map(|_| ())
}

/// Dari webhook. Yang alamat berkasnya belum disebut dicari di daftar pesan SendWia.
pub async fn note(st: &AppState, d: &Value, inbound: bool) -> sqlx::Result<()> {
    let Some(sw) = &st.cfg.wa else { return Ok(()) };
    let Some(m) = read(sw, d, inbound) else { return Ok(()) };
    if m.url.is_empty() {
        st.media_look.store(true, Ordering::Relaxed);
    }
    save(&st.db, &[m]).await?;
    st.media_wake.notify_one();
    Ok(())
}

/// Baca daftar pesan SendWia sampai ke pengejaran terakhir; pertama kali sejauh berkasnya masih disimpan di sana.
async fn catch_up(st: &AppState, sw: &SendWia) -> anyhow::Result<()> {
    let begun = Utc::now();
    let last: Option<DateTime<Utc>> = sqlx::query_scalar("select (value->>'at')::timestamptz from settings where key = 'media_sync'").fetch_optional(&st.db).await?;
    let since = last.map_or(begun - KEPT, |t| t - TimeDelta::hours(1));
    for (path, inbound) in [(format!("/messages/inbound?limit=100&from={}", sw.account), true), (format!("/messages?source=chat&limit=100&account={}", sw.account), false)] {
        let mut cursor = String::new();
        loop {
            let j = sendwia::call(&st.http, sw, reqwest::Method::GET, &format!("{path}{cursor}"), None, None).await.map_err(|e| anyhow::anyhow!(e.text))?;
            let rows = j["data"].as_array().map(Vec::as_slice).unwrap_or_default();
            let found: Vec<Found> = rows.iter().filter_map(|m| read(sw, m, inbound)).filter(|m| !m.url.is_empty() && m.at > begun - KEPT).collect();
            save(&st.db, &found).await?;
            let oldest = rows.last().and_then(|m| m[if inbound { "received_at" } else { "created_at" }].as_str()).and_then(|t| DateTime::parse_from_rfc3339(t).ok());
            match j["next_cursor"].as_str() {
                Some(c) if j["has_more"] == true && oldest.is_some_and(|t| t > since) => cursor = format!("&cursor={c}"),
                _ => break,
            }
        }
    }
    sqlx::query("insert into settings (key, value) values ('media_sync', $1) on conflict (key) do update set value = excluded.value, updated_at = now()").bind(sqlx::types::Json(json!({"at": begun}))).execute(&st.db).await?;
    Ok(())
}

/// Pasangkan media dengan pesannya di isi chat: nomor dan arah sama, waktunya paling dekat, dan tulisannya cocok.
pub async fn link(db: &PgPool) -> sqlx::Result<bool> {
    let pairs: Vec<(i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!("select d.id, m.id from chat_media d join chats c on c.phone_key = d.phone_key
            join chat_messages m on m.chat_id = c.id and (m.by = 'customer') = d.inbound and m.at between d.at - interval '2 minutes' and d.at + interval '10 minutes'
        where d.chat_message_id is null and not exists (select 1 from chat_media x where x.chat_message_id = m.id)
            and (m.text ~* '^\\[({LABELS})\\]\\s*$' and d.caption = '' or d.caption <> '' and strpos(regexp_replace(m.text, '\\s+', ' ', 'g'), regexp_replace(d.caption, '\\s+', ' ', 'g')) > 0)
        order by d.at, d.id, abs(extract(epoch from m.at - d.at)), m.id"))).fetch_all(db).await?;
    let (mut media, mut message) = (HashSet::new(), HashSet::new());
    let (a, b): (Vec<i64>, Vec<i64>) = pairs.into_iter().filter(|(d, m)| !media.contains(d) && !message.contains(m) && media.insert(*d) && message.insert(*m)).unzip();
    if a.is_empty() {
        return Ok(false);
    }
    sqlx::query("update chat_media d set chat_message_id = t.m from unnest($1::bigint[], $2::bigint[]) t(d, m) where d.id = t.d").bind(a).bind(b).execute(db).await?;
    Ok(true)
}

enum Fetched {
    Ok { file: String, mime: String, size: i64, dims: Option<(i32, i32)> },
    Gone,
}
async fn fetch(st: &AppState, url: &str) -> anyhow::Result<Fetched> {
    let mut res = st.http.get(url).timeout(Duration::from_secs(300)).send().await?;
    if matches!(res.status().as_u16(), 403 | 404 | 410) || res.content_length().is_some_and(|n| n > MAX_BYTES) {
        return Ok(Fetched::Gone);
    }
    res.error_for_status_ref()?;
    let mime = res.headers().get(header::CONTENT_TYPE).and_then(|h| h.to_str().ok()).unwrap_or_default().split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let dir = &st.cfg.media_dir;
    tokio::fs::create_dir_all(dir).await?;
    let file = uuid::Uuid::now_v7().simple().to_string();
    // Ditulis dengan nama sementara: berkas yang terputus di tengah tidak pernah dianggap selesai.
    let part = dir.join(format!("{file}.part"));
    let copied = async {
        let mut out = tokio::fs::File::create(&part).await?;
        let (mut size, mut head) = (0_u64, vec![]);
        while let Some(c) = res.chunk().await? {
            size += c.len() as u64;
            anyhow::ensure!(size <= MAX_BYTES, "berkas terlalu besar");
            if head.len() < 64 << 10 {
                head.extend_from_slice(&c);
            }
            out.write_all(&c).await?;
        }
        out.sync_all().await?;
        anyhow::ensure!(size > 0, "berkas kosong");
        tokio::fs::rename(&part, dir.join(&file)).await?;
        anyhow::Ok((size as i64, imagesize::blob_size(&head).ok().map(|s| (s.width as i32, s.height as i32))))
    }.await;
    match copied {
        Ok((size, dims)) => Ok(Fetched::Ok { file, mime, size, dims }),
        Err(e) => {
            let _ = tokio::fs::remove_file(&part).await;
            Err(e)
        }
    }
}

/// Salin yang belum tersalin, satu per satu, yang paling lama dulu karena paling cepat dihapus SendWia. Hasilnya jeda sebelum mencoba lagi yang gagal.
async fn download(st: &AppState, sw: &SendWia) -> anyhow::Result<Option<Duration>> {
    let mut failed = HashSet::new();
    loop {
        let todo: Vec<(i64, String, i16)> = sqlx::query_as("select id, url, tries from chat_media where file is null and not gone and url <> '' order by at limit 200").fetch_all(&st.db).await?;
        let Some((id, url, tries)) = todo.into_iter().find(|t| !failed.contains(&t.0)) else { break };
        let result = if ours(sw, &url) { fetch(st, &url).await } else { Ok(Fetched::Gone) };
        match result {
            Ok(Fetched::Ok { file, mime, size, dims }) => {
                sqlx::query("update chat_media set file = $2, mime = $3, size = $4, width = $5, height = $6, kind = $7 where id = $1").bind(id).bind(file).bind(&mime).bind(size).bind(dims.map(|d| d.0)).bind(dims.map(|d| d.1)).bind(kind("", &mime)).execute(&st.db).await?;
            }
            Ok(Fetched::Gone) => { sqlx::query("update chat_media set gone = true where id = $1").bind(id).execute(&st.db).await?; }
            Err(e) => {
                tracing::warn!("media {id}: {e:#}");
                sqlx::query("update chat_media set tries = tries + 1, gone = tries + 1 >= $2 where id = $1").bind(id).bind(MAX_TRIES).execute(&st.db).await?;
                failed.insert(id);
                if tries + 1 >= MAX_TRIES { continue }
            }
        }
        st.tell("chat");
    }
    let least: Option<i16> = sqlx::query_scalar("select min(tries) from chat_media where file is null and not gone and url <> ''").fetch_one(&st.db).await?;
    Ok(least.map(|t| Duration::from_secs(30 << t.clamp(0, 8))))
}

/// Diam sampai webhook mengabari. Hanya di server produksi: komputer pengembang tidak menyalin berkas customer sungguhan.
pub async fn worker(st: AppState) {
    let Some(sw) = st.cfg.wa.clone().filter(|w| w.live) else { return };
    st.media_look.store(true, Ordering::Relaxed);
    loop {
        let result = async {
            let waiting: bool = sqlx::query_scalar("select exists(select 1 from chat_media where url = '' and not gone)").fetch_one(&st.db).await?;
            if st.media_look.swap(false, Ordering::Relaxed) || waiting {
                if let Err(e) = catch_up(&st, &sw).await {
                    st.media_look.store(true, Ordering::Relaxed);
                    return Err(e);
                }
                sqlx::query(sqlx::AssertSqlSafe(format!("update chat_media set tries = tries + 1, gone = tries + 1 >= $1 where url = '' and not gone and {DUE} <= now()"))).bind(MAX_TRIES).execute(&st.db).await?;
            }
            if link(&st.db).await? {
                st.tell("chat");
            }
            let again = download(&st, &sw).await?;
            let due: Option<f64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("select extract(epoch from min({DUE}) - now())::float8 from chat_media where url = '' and not gone"))).fetch_one(&st.db).await?;
            anyhow::Ok([again, due.map(|s| Duration::from_secs_f64(s.max(5.0)))].into_iter().flatten().min())
        }.await;
        let again = result.unwrap_or_else(|e| {
            tracing::warn!("media chat: {e:#}");
            Some(Duration::from_secs(300))
        });
        match again {
            Some(rest) => { let _ = tokio::time::timeout(rest, st.media_wake.notified()).await; }
            None => st.media_wake.notified().await,
        }
        // Beberapa foto biasanya datang bersamaan.
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Yang aman ditampilkan di browser. Selain ini diunduh, supaya berkas kiriman orang tidak pernah berjalan sebagai halaman.
fn inline(mime: &str) -> bool {
    matches!(mime, "image/jpeg" | "image/png" | "image/webp" | "image/gif" | "video/mp4" | "video/webm" | "video/3gpp" | "video/quicktime" | "application/pdf") || mime.starts_with("audio/")
}
/// GET /media/{id}. Berkasnya dialirkan dari disk, dan video bisa diputar dari tengah.
pub async fn serve(_: User, State(st): State<AppState>, Path(id): Path<i64>, req: Request<Body>) -> ApiResult<Response> {
    let (file, mime, at): (Option<String>, String, DateTime<Utc>) = sqlx::query_as("select file, mime, at from chat_media where id = $1").bind(id).fetch_optional(&st.db).await?.ok_or(AppError::NotFound)?;
    let path: PathBuf = st.cfg.media_dir.join(file.ok_or(AppError::NotFound)?);
    let show = inline(&mime);
    let mut res = ServeFile::new_with_mime(path, &(if show { mime.as_str() } else { "application/octet-stream" }).parse().map_err(|_| AppError::NotFound)?).try_call(req).await.map_err(anyhow::Error::from)?.into_response();
    if res.status().is_success() {
        let ext = mime_guess::get_mime_extensions_str(&mime).and_then(|e| e.first()).copied().unwrap_or("bin");
        let name = format!("{}; filename=\"clorismen-{}-{id}.{}\"", if show { "inline" } else { "attachment" }, at.format("%Y%m%d"), if mime == "image/jpeg" { "jpg" } else { ext });
        res.headers_mut().insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&name).map_err(anyhow::Error::from)?);
        // Isinya tidak pernah berubah, jadi cukup diunduh sekali per perangkat.
        res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=31536000, immutable"));
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn label_chatgercep_dibuang() {
        for (text, want) in [("[Lampiran media]", ""), ("[Foto] ini kak", "ini kak"), ("[Edit]", "[Edit]"), ("[Foto produk] *Serum*", "[Foto produk] *Serum*"), ("halo [Foto]", "halo [Foto]"), ("halo", "halo")] {
            assert_eq!(caption(text), want, "{text}");
        }
    }
    #[test]
    fn hanya_berkas_sendwia() {
        let sw = SendWia { base: "https://api.sendwia.com".into(), key: String::new(), account: String::new(), live: true };
        for (url, ok) in [("https://media.sendwia.com/a.jpg", true), ("http://media.sendwia.com/a.jpg", false), ("https://sendwia.com.jahat.test/a", false), ("https://127.0.0.1/a", false), ("file:///etc/passwd", false)] {
            assert_eq!(ours(&sw, url), ok, "{url}");
        }
    }
    #[test]
    fn jenis_dari_berkasnya() {
        assert_eq!((kind("document", "image/jpeg"), kind("image", "image/webp"), kind("", "application/pdf"), kind("audio", ""), kind("", "text/html")), ("image", "sticker", "document", "audio", "document"));
        assert!(!inline("text/html") && !inline("image/svg+xml") && inline("audio/ogg"));
    }
}
