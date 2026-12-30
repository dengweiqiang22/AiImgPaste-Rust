use crate::core::{self, Result, Source, MAX_IMAGE};
use std::{
    mem::{size_of, zeroed},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    ptr::null_mut,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Gdi::*,
    System::{DataExchange::*, Memory::*},
    UI::{Input::KeyboardAndMouse::*, Shell::DragQueryFileW},
};

const CF_BITMAP: u32 = 2;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;

pub fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

struct Clipboard;
impl Clipboard {
    fn open(hwnd: HWND) -> Result<Self> {
        let start = Instant::now();
        loop {
            if unsafe { OpenClipboard(hwnd) } != 0 {
                return Ok(Self);
            }
            if start.elapsed() >= Duration::from_millis(250) {
                return Err("Clipboard is busy (250 ms timeout)".into());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

fn available(format: u32) -> bool {
    format != 0 && unsafe { IsClipboardFormatAvailable(format) != 0 }
}

fn data(format: u32) -> Option<Vec<u8>> {
    data_bounded(format, MAX_IMAGE)
}
fn data_bounded(format: u32, max: usize) -> Option<Vec<u8>> {
    if !available(format) {
        return None;
    }
    unsafe {
        let handle = GetClipboardData(format);
        if handle.is_null() {
            return None;
        }
        let n = GlobalSize(handle);
        if n == 0 || n > max {
            return None;
        }
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), n).to_vec();
        GlobalUnlock(handle);
        Some(bytes)
    }
}

fn file_drop() -> Option<PathBuf> {
    if !available(CF_HDROP) {
        return None;
    }
    unsafe {
        let handle = GetClipboardData(CF_HDROP);
        if handle.is_null() {
            return None;
        }
        let count = DragQueryFileW(handle, u32::MAX, null_mut(), 0);
        for i in 0..count.min(128) {
            let len = DragQueryFileW(handle, i, null_mut(), 0);
            if len == 0 || len > 32767 {
                continue;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let got = DragQueryFileW(handle, i, buf.as_mut_ptr(), buf.len() as u32);
            let path = PathBuf::from(std::ffi::OsString::from_wide(&buf[..got as usize]));
            if core::is_image(&path) {
                return Some(path);
            }
        }
        None
    }
}
fn text_snapshot() -> Option<Option<String>> {
    if !available(CF_UNICODETEXT) {
        return None;
    }
    // Large text need not be copied to inspect a possible image filename.
    let Some(bytes) = data_bounded(CF_UNICODETEXT, 65536) else {
        return Some(None);
    };
    let wide: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .take_while(|v| *v != 0)
        .collect();
    Some(String::from_utf16(&wide).ok())
}

fn classify_text(txt: &str, config: &core::Config) -> Source {
    if let Some(path) = core::reference_path(txt, config).filter(|p| p.is_file()) {
        return Source::Reference(path);
    }
    let txt = txt.trim().trim_matches('"');
    if txt.contains(['\n', '\r']) {
        return Source::PlainText;
    }
    let path = PathBuf::from(txt);
    if core::is_image(&path)
        && (!config.wsl || core::wsl_path(txt, &config.mount).is_ok())
        && path.is_file()
    {
        Source::File(path)
    } else {
        Source::PlainText
    }
}

fn bitmap_to_dib() -> Option<Vec<u8>> {
    if !available(CF_BITMAP) {
        return None;
    }
    unsafe {
        let bitmap = GetClipboardData(CF_BITMAP);
        if bitmap.is_null() {
            return None;
        }
        let mut obj: BITMAP = zeroed();
        if GetObjectW(
            bitmap,
            size_of::<BITMAP>() as i32,
            (&mut obj as *mut BITMAP).cast(),
        ) == 0
        {
            return None;
        }
        let w = obj.bmWidth;
        let h = obj.bmHeight;
        if w <= 0 || h <= 0 || (w as u64) * (h as u64) > 32_000_000 {
            return None;
        }
        let stride = (w as usize * 24).div_ceil(32) * 4;
        let len = stride.checked_mul(h as usize)?;
        if len > MAX_IMAGE {
            return None;
        }
        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 24;
        info.bmiHeader.biCompression = BI_RGB;
        info.bmiHeader.biSizeImage = len as u32;
        let dc = GetDC(null_mut());
        if dc.is_null() {
            return None;
        }
        let mut dib = vec![0u8; size_of::<BITMAPINFOHEADER>() + len];
        let rows = GetDIBits(
            dc,
            bitmap,
            0,
            h as u32,
            dib[size_of::<BITMAPINFOHEADER>()..].as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(null_mut(), dc);
        if rows != h {
            return None;
        }
        std::ptr::copy_nonoverlapping(
            (&info.bmiHeader as *const BITMAPINFOHEADER).cast::<u8>(),
            dib.as_mut_ptr(),
            size_of::<BITMAPINFOHEADER>(),
        );
        Some(dib)
    }
}

// Read one bitmap candidate at a time, starting after the last failed format.
fn bitmap_from(start: usize) -> Option<(usize, Vec<u8>)> {
    for index in start..3 {
        let bytes = match index {
            0 => data(CF_DIBV5),
            1 => data(CF_DIB),
            2 => bitmap_to_dib(),
            _ => None,
        };
        if let Some(bytes) = bytes {
            return Some((index, bytes));
        }
    }
    None
}

fn decode_with_fallback(
    mut index: usize,
    mut bytes: Vec<u8>,
    mut sequence: u32,
    mut next: impl FnMut(usize, u32) -> Result<Option<(usize, Vec<u8>, u32)>>,
) -> Result<(Source, u32)> {
    loop {
        match core::dib_to_png(&bytes) {
            Ok(png) => return Ok((Source::BitmapPng(png), sequence)),
            Err(error) => {
                drop(bytes);
                let Some((next_index, next_bytes, next_sequence)) = next(index + 1, sequence)?
                else {
                    return Err(
                        format!("All available clipboard bitmap formats failed: {error}").into(),
                    );
                };
                index = next_index;
                bytes = next_bytes;
                sequence = next_sequence;
            }
        }
    }
}

pub fn read(
    owner: HWND,
    png: u32,
    jpeg: u32,
    config: &core::Config,
    cancelled: impl Fn() -> bool,
) -> Result<(Source, u32)> {
    let clip = Clipboard::open(owner)?;
    // Prefer real paths and native encoded data. Avoid asking for a synthesized
    // text format until image formats have been checked.
    let source = if let Some(p) = file_drop() {
        Source::File(p)
    } else if let Some(bytes) = data(png).and_then(|mut b| {
        b.truncate(core::png_length(&b)?);
        Some(b)
    }) {
        Source::Encoded("png", bytes)
    } else if let Some(bytes) = data(jpeg).and_then(|mut b| {
        b.truncate(core::jpeg_length(&b)?);
        Some(b)
    }) {
        Source::Encoded("jpg", bytes)
    } else if let Some((index, bytes)) = bitmap_from(0) {
        let seq = sequence();
        // Never hold the global clipboard during decoding or PNG encoding.
        drop(clip);
        if cancelled() {
            return Err("Clipboard preparation cancelled".into());
        }
        return decode_with_fallback(index, bytes, seq, |start, expected| {
            if cancelled() {
                return Err("Clipboard preparation cancelled".into());
            }
            if start >= 3 {
                return Ok(None);
            }
            let _clip = Clipboard::open(owner)?;
            if expected == 0 || sequence() != expected {
                return Err("Clipboard changed before trying another bitmap format".into());
            }
            Ok(bitmap_from(start).map(|(i, b)| (i, b, sequence())))
        });
    } else if let Some(text) = text_snapshot() {
        let seq = sequence();
        // An image path might be on a slow disk or remote mount. Do not stat it
        // while the system clipboard is open.
        drop(clip);
        return Ok((
            text.as_deref()
                .map(|s| classify_text(s, config))
                .unwrap_or(Source::PlainText),
            seq,
        ));
    } else {
        return Err("No supported image or image file in the clipboard".into());
    };
    Ok((source, unsafe { GetClipboardSequenceNumber() }))
}

pub fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

pub fn parse_hotkey(text: &str) -> Result<(u32, u32)> {
    let (mut mods, mut key) = (0, None);
    for part in text.split('+') {
        match part.trim().to_ascii_lowercase().as_str() {
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "win" => mods |= MOD_WIN,
            s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() && key.is_none() => {
                key = Some(s.as_bytes()[0].to_ascii_uppercase() as u32)
            }
            _ => return Err(format!("Invalid shortcut: {text}").into()),
        }
    }
    Ok((mods, key.ok_or("Shortcut requires a key")?))
}
pub fn wait_keys_up(hotkey_vk: u32) -> Result<()> {
    let start = Instant::now();
    loop {
        let keys = [
            VK_CONTROL as u32,
            VK_MENU as u32,
            VK_SHIFT as u32,
            VK_LWIN as u32,
            VK_RWIN as u32,
            hotkey_vk,
        ];
        if keys
            .iter()
            .all(|k| unsafe { GetAsyncKeyState(*k as i32) >= 0 })
        {
            return Ok(());
        }
        if start.elapsed() > Duration::from_millis(600) {
            return Err("Release the shortcut keys before pasting".into());
        }
        thread::sleep(Duration::from_millis(3));
    }
}
fn key_input(vk: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn unicode_input(unit: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: unit,
                dwFlags: KEYEVENTF_UNICODE | if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn unicode_events(text: &str) -> Result<Vec<INPUT>> {
    // Never turn a configured suffix into Enter/Tab or another control action.
    if text.chars().any(char::is_control) {
        return Err("Image reference contains a control character; direct input cancelled".into());
    }
    Ok(text
        .encode_utf16()
        .flat_map(|unit| [unicode_input(unit, false), unicode_input(unit, true)])
        .collect())
}

pub fn send_text(text: &str) -> Result<()> {
    let inputs = unicode_events(text)?;
    if inputs.is_empty() {
        return Err("Empty image reference".into());
    }
    // Dispatch as one batch; no sleeps between characters and no clipboard access.
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    if sent != inputs.len() as u32 {
        if sent % 2 == 1 {
            let remaining_up = &inputs[sent as usize];
            unsafe {
                SendInput(1, remaining_up, size_of::<INPUT>() as i32);
            }
        }
        return Err("Unicode SendInput incomplete (possibly elevated target window)".into());
    }
    Ok(())
}

pub fn send_paste(mods: u32, key: u32) -> Result<()> {
    let mut keys = Vec::new();
    for (flag, vk) in [
        (MOD_CONTROL, VK_CONTROL),
        (MOD_SHIFT, VK_SHIFT),
        (MOD_ALT, VK_MENU),
        (MOD_WIN, VK_LWIN),
    ] {
        if mods & flag != 0 {
            keys.push(vk);
        }
    }
    keys.push(key as u16);
    let inputs: Vec<_> = keys
        .iter()
        .map(|k| key_input(*k, false))
        .chain(keys.iter().rev().map(|k| key_input(*k, true)))
        .collect();
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    if sent != inputs.len() as u32 {
        // Best effort: never leave an injected modifier held after partial input.
        let ups: Vec<_> = keys.iter().rev().map(|k| key_input(*k, true)).collect();
        unsafe {
            SendInput(ups.len() as u32, ups.as_ptr(), size_of::<INPUT>() as i32);
        }
        return Err("SendInput failed (possibly elevated target window)".into());
    }
    Ok(())
}

#[cfg(test)]
mod input_tests {
    use super::*;
    #[test]
    fn malformed_dib_tries_next_format_without_extra_read_on_success() {
        let mut dib = vec![0u8; 44];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1u32.to_le_bytes());
        dib[8..12].copy_from_slice(&1u32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&24u16.to_le_bytes());
        dib[40..44].copy_from_slice(&[0, 0, 255, 0]);
        let mut count = 0;
        let (source, seq) = decode_with_fallback(0, vec![0; 4], 42, |start, seq| {
            count += 1;
            assert_eq!((start, seq), (1, 42));
            Ok(Some((1, dib.clone(), 43)))
        })
        .unwrap();
        assert!(matches!(source, Source::BitmapPng(_)));
        assert_eq!(seq, 43);
        assert_eq!(count, 1);
        let success = decode_with_fallback(0, dib, 42, |_, _| {
            panic!("valid bitmap must avoid fallback")
        });
        assert!(success.is_ok());
        assert!(decode_with_fallback(2, vec![0; 4], 42, |_, _| Ok(None)).is_err());
    }
    #[test]
    fn unicode_is_batched_with_correct_utf16_units() {
        let text = "@/mnt/d/图片😀.png";
        let units: Vec<_> = text.encode_utf16().collect();
        let input = unicode_events(text).unwrap();
        assert_eq!(input.len(), units.len() * 2);
        for (i, unit) in units.iter().enumerate() {
            let (down, up) = unsafe { (input[i * 2].Anonymous.ki, input[i * 2 + 1].Anonymous.ki) };
            assert_eq!(down.wVk, 0);
            assert_eq!(down.wScan, *unit);
            assert_eq!(down.dwFlags, KEYEVENTF_UNICODE);
            assert_eq!(up.wScan, *unit);
            assert_eq!(up.dwFlags, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
        }
        assert!(unicode_events("path\n").is_err());
        assert!(unicode_events("path\t").is_err());
    }
    #[test]
    fn ordinary_text_routes_to_native_paste() {
        let root = std::env::temp_dir().join(format!(
            "aiimgpaste-classify-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let config = core::Config::load(&root).unwrap();
        for text in [
            "hello world",
            "你好\n世界",
            "https://example.com/image.png",
            "ordinary @ text",
            "",
        ] {
            assert!(matches!(classify_text(text, &config), Source::PlainText));
        }
        std::fs::remove_file(root.join("config.ini")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
