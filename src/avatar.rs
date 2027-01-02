//! Foto profil pembeli Shopee dan TikTok. Alamatnya dari ERP (market.rs); fotonya diunduh sekali per foto, diperkecil, dan disimpan di
//! database karena hanya beberapa KB. WhatsApp resmi tidak memberikan foto profil customer.
use crate::{auth::User, error::{ApiResult, AppError}, state::AppState};
use axum::{extract::{Path, State}, http::header, response::{IntoResponse, Response}};
use image::{ImageReader, Limits, codecs::jpeg::JpegEncoder, imageops::FilterType};
use std::{io::Cursor, time::Duration};

/// Ditampilkan 44 piksel, di layar HP butuh dua kalinya.
const SIDE: u32 = 96;
const MAX_BYTES: usize = 4 << 20;
const MAX_SIDE: u32 = 4096;
const HOSTS: [&str; 7] = ["shopee.co.id", "shopeemobile.com", "susercontent.com", "tiktokcdn.com", "tiktokcdn-us.com", "ibyteimg.com", "tokopedia.com"];

/// Alamat foto di layar, untuk kolom `avatar` ChatRow. `v` berubah saat fotonya berganti, jadi browser boleh menyimpannya selamanya.
pub const PATH: &str = "(select '/avatar/' || a.chat_id || '?v=' || (extract(epoch from a.at) * 1000)::bigint from market_avatars a where a.chat_id = m.id and m.avatar <> '' and a.image is not null)";

/// Hanya penyimpanan gambar milik Shopee dan TikTok. Komputer pengembang dan uji juga boleh dari server lokal.
fn allowed(url: &str) -> bool {
    if cfg!(debug_assertions) && url.starts_with("http://127.0.0.1:") {
        return true;
    }
    reqwest::Url::parse(url).is_ok_and(|u| u.scheme() == "https" && u.port().is_none() && u.host_str().is_some_and(|h| HOSTS.iter().any(|d| h == *d || h.strip_suffix(d).is_some_and(|s| s.ends_with('.')))))
}
fn shrink(bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut r = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(MAX_SIDE), Some(MAX_SIDE));
    r.limits(limits);
    let small = r.decode()?.resize_to_fill(SIDE, SIDE, FilterType::CatmullRom).to_rgb8();
    let mut out = vec![];
    JpegEncoder::new_with_quality(&mut out, 82).encode_image(&small)?;
    Ok(out)
}
/// Ok(None) = tidak akan pernah bisa diambil dari alamat ini.
async fn fetch(st: &AppState, url: &str) -> anyhow::Result<Option<Vec<u8>>> {
    if !allowed(url) {
        return Ok(None);
    }
    let mut res = st.http.get(url).timeout(Duration::from_secs(20)).send().await?;
    if res.status().is_client_error() && res.status().as_u16() != 429 {
        return Ok(None);
    }
    res.error_for_status_ref()?;
    let mut bytes = vec![];
    while let Some(c) = res.chunk().await? {
        bytes.extend_from_slice(&c);
        if bytes.len() > MAX_BYTES {
            return Ok(None);
        }
    }
    let _permit = st.heavy.acquire().await?;
    Ok(tokio::task::spawn_blocking(move || shrink(&bytes)).await?.ok())
}

/// Ambil foto yang baru atau berganti. Tanda tangan di alamat TikTok selalu baru, jadi yang dibandingkan alamat tanpa itu; yang dulu gagal
/// dicoba lagi begitu ada alamat baru. Hasilnya jumlah foto yang berubah di layar.
pub async fn copy(st: &AppState) -> anyhow::Result<u64> {
    let todo: Vec<(i64, String)> = sqlx::query_as("select m.id, m.avatar from market_chats m left join market_avatars a on a.chat_id = m.id
        where m.avatar <> '' and (a.chat_id is null or split_part(a.url, '?', 1) <> split_part(m.avatar, '?', 1) or a.image is null and a.url <> m.avatar) order by m.last_at desc").fetch_all(&st.db).await?;
    let mut shown = 0;
    for (id, url) in todo {
        match fetch(st, &url).await {
            Ok(image) => {
                shown += u64::from(image.is_some());
                sqlx::query("insert into market_avatars (chat_id, url, image) select id, $2, $3 from market_chats where id = $1 on conflict (chat_id) do update set url = excluded.url, image = excluded.image, at = now()").bind(id).bind(&url).bind(image).execute(&st.db).await?;
            }
            // Gangguan sesaat: dicoba lagi di kabar berikutnya.
            Err(e) => tracing::warn!("foto profil {id}: {}", e.to_string().split(" for url").next().unwrap_or_default()),
        }
    }
    Ok(shown)
}

/// GET /avatar/{id}
pub async fn serve(_: User, State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<Response> {
    let image: Vec<u8> = sqlx::query_scalar("select image from market_avatars where chat_id = $1 and image is not null").bind(id).fetch_optional(&st.db).await?.ok_or(AppError::NotFound)?;
    Ok(([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "private, max-age=31536000, immutable")], image).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hanya_dari_shopee_dan_tiktok() {
        for (url, ok) in [("https://cf.shopee.co.id/file/abc", true), ("https://p16-common-sign.tiktokcdn.com/a~300:300.jpeg?x-expires=1", true), ("http://cf.shopee.co.id/file/abc", false), ("https://tiktokcdn.com.jahat.test/a", false), ("https://jahattiktokcdn.com/a", false), ("https://cf.shopee.co.id:8443/a", false), ("https://127.0.0.1/a", false), ("", false)] {
            assert_eq!(allowed(url), ok, "{url}");
        }
    }
    #[test]
    fn diperkecil_menjadi_persegi_kecil() {
        let big = image::RgbImage::from_fn(640, 480, |x, y| image::Rgb([(x / 3) as u8, (y / 2) as u8, 120]));
        let mut png = Cursor::new(vec![]);
        big.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let small = shrink(png.get_ref()).unwrap();
        let size = imagesize::blob_size(&small).unwrap();
        assert_eq!((size.width, size.height, small.starts_with(&[0xff, 0xd8])), (96, 96, true));
        assert!(small.len() < 6_000, "{} byte", small.len());
        assert!(shrink(b"<html>bukan gambar</html>").is_err());
    }
}
