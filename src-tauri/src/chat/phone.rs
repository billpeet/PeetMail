//! What services linked to the user's phone have in common, besides what's kept of them
//! (kept.rs): the code to scan, session files, and looks after what's stored.

use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

use base64::Engine;
use tauri::{AppHandle, Manager};

use super::live;
use super::model::Image;
use super::provider::AccountId;
use crate::error::{AppError, Result};
use crate::state::AppState;

/// How linking goes: `{id, state: "code", size, path}`, `{id, state: "done", accountId}` or
/// `{id, state: "failed", error}`.
pub const EVENT_LINK: &str = "chat-link";

/// The longest side of the preview that goes along with a picture.
const PREVIEW_SIDE: u32 = 72;

/// A QR code as one SVG path of `size` by `size`, with the quiet edge phones need around it.
pub fn square(code: &str) -> Option<(usize, String)> {
    const EDGE: usize = 4;
    let qr = qrcode::QrCode::with_error_correction_level(code, qrcode::EcLevel::L).ok()?;
    let width = qr.width();
    let mut path = String::new();
    for (i, colour) in qr.to_colors().into_iter().enumerate() {
        if colour == qrcode::Color::Dark {
            path.push_str(&format!("M{} {}h1v1h-1z", i % width + EDGE, i / width + EDGE));
        }
    }
    Some((width + 2 * EDGE, path))
}

/// Where a session's own file is.
pub fn file(app: &AppHandle, service: &str, id: i64) -> Result<PathBuf> {
    let dir = app.state::<AppState>().chats.dir().ok_or_else(|| AppError::Other("there's nowhere to keep the session".into()))?;
    Ok(dir.join(format!("{service}-{id}.db")))
}

/// False when some of it is still there: Windows doesn't delete a file that's open.
pub fn remove_file(app: &AppHandle, service: &str, id: i64) -> bool {
    let Ok(path) = file(app, service, id) else { return true };
    ["", "-wal", "-shm"].into_iter().all(|end| {
        let mut name = path.clone().into_os_string();
        name.push(end);
        std::fs::remove_file(&name).err().is_none_or(|e| e.kind() == std::io::ErrorKind::NotFound)
    })
}

/// Deletes a session's file, which something may still have open for a moment. What's left
/// even so goes at the next start.
pub async fn delete_file(app: &AppHandle, service: &str, id: i64) {
    for _ in 0..10 {
        if remove_file(app, service, id) {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    log::warn!("{service}: an old session's file is still there; it goes at the next start");
}

/// The sessions with a file in this folder.
pub fn files(dir: &std::path::Path, service: &str) -> Vec<i64> {
    let id = |f: std::fs::DirEntry| f.file_name().to_str()?.strip_prefix(service)?.strip_prefix('-')?.split_once(".db")?.0.parse().ok();
    std::fs::read_dir(dir).map(|all| all.flatten().filter_map(id).collect()).unwrap_or_default()
}

/// Deletes the copies made to open files whose message is gone. One that's open in its app
/// may not let go; then it's for the next time.
fn tidy(app: &AppHandle, state: &AppState) {
    let left = state.chats.leftovers().unwrap_or_default();
    if left.is_empty() {
        return;
    }
    let Ok(ours) = crate::commands::attachments_dir(app).map(|d| d.join("chat")) else { return };
    for dir in left {
        let path = std::path::Path::new(&dir);
        let gone = path.parent() != Some(ours.as_path()) || std::fs::remove_dir_all(path).err().is_none_or(|e| e.kind() == std::io::ErrorKind::NotFound);
        if gone {
            let _ = state.chats.tidied(&dir);
        }
    }
}

/// Lets go of messages that were meant to disappear, and of files left from messages that
/// are gone. Local and cheap: run every second.
pub fn expire(app: &AppHandle) {
    let state = app.state::<AppState>();
    tidy(app, &state);
    let gone = match state.chats.expire(super::now()) {
        Ok(gone) if gone.is_empty() => return,
        Ok(gone) => gone,
        Err(e) => return log::error!("disappearing messages: {e}"),
    };
    for link in state.chats.all_links().unwrap_or_default() {
        let changed: Vec<String> = gone.iter().filter(|(acct, _)| *acct == link.acct).map(|(_, chat)| chat.clone()).collect();
        if let (false, Some(account)) = (changed.is_empty(), AccountId::by_key(&state, &link.acct)) {
            live::tell_window(app, account, state.chats.chats(&link.acct).unwrap_or_default(), &changed);
        }
    }
}

/// A phone number somebody typed, as WhatsApp wants it: digits, country code first.
pub fn typed_number(text: &str) -> Option<String> {
    static NUMBER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^\s*(?:\+|00)([\d\s().-]{8,24})$").expect("regex"));
    let digits: String = NUMBER.captures(text)?[1].chars().filter(char::is_ascii_digit).collect();
    (8..=15).contains(&digits.len()).then_some(digits)
}

/// A picture as WhatsApp's own apps send it: a JPEG of a moderate size, and a tiny one to show
/// until that has loaded.
pub struct Jpeg {
    pub data: Vec<u8>,
    pub preview: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub fn jpeg(i: &Image, side: u32) -> Result<Jpeg> {
    let unreadable = || AppError::Other("That picture can't be read. It has to be a PNG, JPEG, GIF or WebP.".into());
    let bytes = base64::engine::general_purpose::STANDARD.decode(&i.data).map_err(|_| unreadable())?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    reader.limits(limits);
    let picture = reader.decode().map_err(|_| unreadable())?;
    let fitted = if picture.width().max(picture.height()) > side { picture.resize(side, side, image::imageops::FilterType::Triangle) } else { picture };
    // JPEG has no transparency: what's see-through goes on white, as on a page.
    let mut flat = image::RgbImage::from_pixel(fitted.width(), fitted.height(), image::Rgb([255; 3]));
    for (to, from) in flat.pixels_mut().zip(fitted.to_rgba8().pixels()) {
        let a = u32::from(from[3]);
        for c in 0..3 {
            to[c] = u8::try_from((u32::from(from[c]) * a + 255 * (255 - a)) / 255).unwrap_or(255);
        }
    }
    let encode = |p: &image::DynamicImage, quality| {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(p).map(|()| out).map_err(|_| unreadable())
    };
    let flat = image::DynamicImage::ImageRgb8(flat);
    Ok(Jpeg { data: encode(&flat, 85)?, preview: encode(&flat.thumbnail(PREVIEW_SIDE, PREVIEW_SIDE), 60)?, width: flat.width(), height: flat.height() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_drawn_with_an_edge_around_it() {
        let (size, path) = square("2@abc,def,ghi").unwrap();
        assert!(size > 21 + 8 - 1);
        // The top left corner of the finder pattern.
        assert!(path.starts_with("M4 4h1v1h-1z"), "{path}");
    }

    #[test]
    fn session_files_are_found_by_their_number() {
        let dir = std::env::temp_dir().join(format!("peetmail-wa-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["whatsapp-3.db", "whatsapp-3.db-wal", "whatsapp-12.db-shm", "chat.db", "whatsapp-x.db", "whatsapp-4.txt"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let mut found = files(&dir, "whatsapp");
        found.sort_unstable();
        assert_eq!(found, [3, 3, 12]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn numbers_are_taken_only_with_a_country_code() {
        assert_eq!(typed_number("+61 400 000 001").as_deref(), Some("61400000001"));
        assert_eq!(typed_number("0061 400-000-001").as_deref(), Some("61400000001"));
        for no in ["0400 000 001", "+61", "Sam", "+61 400 000 001 x"] {
            assert_eq!(typed_number(no), None, "{no}");
        }
    }

    #[test]
    fn a_picture_goes_out_as_a_jpeg_on_white_with_a_preview() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(3200, 100, image::Rgba([0, 0, 0, 0])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let j = jpeg(&Image { content_type: "image/png".into(), data: base64::engine::general_purpose::STANDARD.encode(png) }, 1600).unwrap();
        assert_eq!((j.width, j.height), (1600, 50));
        assert!(j.data.starts_with(&[0xFF, 0xD8, 0xFF]) && j.preview.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(image::load_from_memory(&j.data).unwrap().to_rgb8().get_pixel(5, 5).0.iter().all(|c| *c > 250));
        assert!(jpeg(&Image { content_type: "image/png".into(), data: "bm90IGEgcGljdHVyZQ==".into() }, 1600).is_err());
    }
}
