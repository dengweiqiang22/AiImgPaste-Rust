use image::{
    codecs::png::{CompressionType, FilterType, PngEncoder},
    ImageEncoder,
};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub const MAX_IMAGE: usize = 128 * 1024 * 1024;
pub const APP_DIR: &str = "AiImgPaste-Rust";
const OLD_APP_DIR: &str = "AiImgPaste-rs";

/// Keep old generated image paths valid. Only migrate the configuration, and
/// never overwrite settings already created in the new application directory.
pub fn config_directory(local_appdata: &Path) -> Result<PathBuf> {
    let dir = local_appdata.join(APP_DIR);
    let new_config = dir.join("config.ini");
    let old_config = local_appdata.join(OLD_APP_DIR).join("config.ini");
    if !new_config.exists() && old_config.is_file() {
        let contents = fs::read(old_config)?;
        fs::create_dir_all(&dir)?;
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&new_config)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(&contents) {
                    drop(file);
                    let _ = fs::remove_file(&new_config);
                    return Err(error.into());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(dir)
}

#[derive(Debug)]
pub enum Source {
    File(PathBuf),
    Reference(PathBuf),
    Encoded(&'static str, Vec<u8>),
    BitmapPng(Vec<u8>),
    /// Ordinary text is pasted by the destination's native paste command.
    PlainText,
}

#[derive(Clone)]
pub struct CachedImage {
    pub sequence: u32,
    pub path: PathBuf,
}
impl CachedImage {
    pub fn for_sequence(&self, sequence: u32) -> Option<PathBuf> {
        (sequence != 0 && self.sequence == sequence && self.path.is_file())
            .then(|| self.path.clone())
    }
}

#[derive(Clone)]
pub struct Config {
    pub directory: PathBuf,
    pub prefix: String,
    pub suffix: String,
    pub hotkey: String,
    pub paste_key: String,
    pub wsl: bool,
    pub mount: String,
    pub path_style: PathStyle,
    pub retention_days: u64,
    pub permanent: bool,
    pub performance_log: bool,
    pub auto_start: bool,
    pub show_tray_icon: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathStyle {
    Auto,
    Raw,
    Escape,
    Quote,
}
impl PathStyle {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "auto" => Ok(Self::Auto),
            "raw" => Ok(Self::Raw),
            "escape" => Ok(Self::Escape),
            "quote" => Ok(Self::Quote),
            _ => Err("PathStyle must be auto, raw, escape or quote".into()),
        }
    }
    fn effective(self, wsl: bool) -> Self {
        match self {
            Self::Auto if wsl => Self::Escape,
            Self::Auto => Self::Quote,
            s => s,
        }
    }
}
impl Config {
    pub fn load(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join("config.ini");
        if !path.exists() {
            fs::write(&path, "[config]\nHotkey=Alt+Shift+V\nPasteKey=Ctrl+V\nAtPrefix=@\nAfterText=\nUseWSLPath=1\nMountRoot=/mnt\nPathStyle=auto\nSaveRoot=\nPermanent=0\nRetentionDays=7\nPerformanceLog=1\nAutoStart=0\nShowTrayIcon=1\n")?;
        }
        let mut c = Self {
            directory: dir.join("images"),
            prefix: "@".into(),
            suffix: String::new(),
            hotkey: "Alt+Shift+V".into(),
            paste_key: "Ctrl+V".into(),
            wsl: true,
            mount: "/mnt".into(),
            path_style: PathStyle::Auto,
            retention_days: 7,
            permanent: false,
            performance_log: true,
            auto_start: false,
            show_tray_icon: true,
        };
        for line in fs::read_to_string(path)?.lines() {
            let Some((key, value)) = line.trim_start_matches('\u{feff}').split_once('=') else {
                continue;
            };
            let v = value.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "saveroot" if !v.is_empty() => c.directory = PathBuf::from(v),
                "atprefix" => c.prefix = value.to_owned(),
                "aftertext" => c.suffix = value.replace("\\n", "\n"),
                "hotkey" => c.hotkey = v.into(),
                "pastekey" => c.paste_key = v.into(),
                "usewslpath" => c.wsl = v == "1",
                "mountroot" if !v.is_empty() => c.mount = v.into(),
                "pathstyle" => c.path_style = PathStyle::parse(v)?,
                "permanent" => c.permanent = v == "1",
                "retentiondays" => c.retention_days = v.parse().unwrap_or(7),
                "performancelog" => c.performance_log = v == "1",
                "autostart" => {
                    c.auto_start = match v {
                        "0" => false,
                        "1" => true,
                        _ => return Err("AutoStart must be 0 or 1".into()),
                    };
                }
                "showtrayicon" => {
                    c.show_tray_icon = match v {
                        "0" => false,
                        "1" => true,
                        _ => return Err("ShowTrayIcon must be 0 or 1".into()),
                    };
                }
                _ => {}
            }
        }
        Ok(c)
    }
    pub fn prepare(&self) -> Result<()> {
        if !self.directory.is_absolute() {
            return Err("SaveRoot must be an absolute Windows path".into());
        }
        if self.wsl && !self.mount.starts_with('/') {
            return Err("MountRoot must be an absolute WSL path".into());
        }
        if !self.wsl && self.path_style == PathStyle::Escape {
            return Err("PathStyle=escape requires WSL paths; use quote for Windows paths".into());
        }
        if self
            .prefix
            .chars()
            .chain(self.suffix.chars())
            .any(char::is_control)
        {
            return Err("AtPrefix and AfterText must not contain control characters or line breaks in direct-input mode".into());
        }
        fs::create_dir_all(&self.directory)?;
        Ok(())
    }
}

pub fn is_image(path: &Path) -> bool {
    path.is_absolute()
        && path.extension().and_then(|e| e.to_str()).is_some_and(|s| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "avif" | "heic"
            )
        })
}
pub fn wsl_path(path: &str, mount: &str) -> Result<String> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    if path.starts_with('/') {
        return Ok(path.to_owned());
    }
    let p = path.as_bytes();
    if p.len() >= 3 && p[0].is_ascii_alphabetic() && p[1] == b':' && matches!(p[2], b'\\' | b'/') {
        return Ok(format!(
            "{}/{}{}",
            mount.trim_end_matches('/'),
            (p[0] as char).to_ascii_lowercase(),
            path[2..].replace('\\', "/")
        ));
    }
    // UNC shares cannot be mapped without knowing the target distro and mount.
    Err("Cannot map this path to WSL; use a local Windows drive".into())
}

pub fn format_reference(path: &Path, config: &Config) -> Result<String> {
    let raw = path.to_str().ok_or("Image path is not valid Unicode")?;
    let out = if config.wsl {
        wsl_path(raw, &config.mount)?
    } else {
        raw.to_owned()
    };
    let out = match config.path_style.effective(config.wsl) {
        PathStyle::Escape => {
            let mut escaped = String::with_capacity(out.len());
            for ch in out.chars() {
                if ch.is_whitespace() {
                    escaped.push('\\');
                }
                escaped.push(ch);
            }
            escaped
        }
        PathStyle::Quote if out.chars().any(char::is_whitespace) => format!("\"{out}\""),
        _ => out,
    };
    let suffix = if config.suffix.is_empty() {
        String::new()
    } else {
        format!(" {}", config.suffix)
    };
    Ok(format!("{}{}{}", config.prefix, out, suffix))
}

/// Recognize the exact reference format emitted by this configuration. Reverse
/// the local-drive WSL mapping without relying on process state or clipboard
/// history. Unrelated clipboard text is not treated as a previous image.
pub fn reference_path(text: &str, config: &Config) -> Option<PathBuf> {
    let body = text.strip_prefix(&config.prefix)?;
    let path = if config.suffix.is_empty() {
        body
    } else {
        body.strip_suffix(&format!(" {}", config.suffix))?
    };
    if path.contains(['\n', '\r']) {
        return None;
    }
    let mut decoded = String::new();
    let path = match config.path_style.effective(config.wsl) {
        PathStyle::Escape => {
            let mut chars = path.chars();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    let next = chars.next()?;
                    if !next.is_whitespace() {
                        return None;
                    }
                    decoded.push(next);
                } else {
                    decoded.push(ch);
                }
            }
            decoded.as_str()
        }
        PathStyle::Quote => path
            .strip_prefix('"')
            .and_then(|p| p.strip_suffix('"'))
            .unwrap_or(path),
        _ => path,
    };
    let path = if config.wsl {
        let root = format!("{}/", config.mount.trim_end_matches('/'));
        let (drive, rest) = path.strip_prefix(&root)?.split_once('/')?;
        if drive.len() != 1 || !drive.as_bytes()[0].is_ascii_alphabetic() || rest.is_empty() {
            return None;
        }
        PathBuf::from(format!("{}:\\{}", drive, rest.replace('/', "\\")))
    } else {
        PathBuf::from(path)
    };
    if !is_image(&path) || format_reference(&path, config).ok()?.as_str() != text {
        return None;
    }
    Some(path)
}
pub fn png_length(data: &[u8]) -> Option<usize> {
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let mut n = 8usize;
    let mut first = true;
    while n.checked_add(12)? <= data.len() {
        let size = u32::from_be_bytes(data[n..n + 4].try_into().ok()?) as usize;
        let kind = &data[n + 4..n + 8];
        if first && (kind != b"IHDR" || size != 13) {
            return None;
        }
        first = false;
        n = n.checked_add(12)?.checked_add(size)?;
        if n > data.len() {
            return None;
        }
        if kind == b"IEND" {
            return (size == 0).then_some(n);
        }
    }
    None
}
pub fn jpeg_length(data: &[u8]) -> Option<usize> {
    if !data.starts_with(&[0xff, 0xd8, 0xff]) {
        return None;
    }
    data.windows(2)
        .rposition(|p| p == [0xff, 0xd9])
        .map(|i| i + 2)
}

fn u32le(data: &[u8], off: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        data.get(off..off + 4).ok_or("Truncated DIB")?.try_into()?,
    ))
}
fn u16le(data: &[u8], off: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        data.get(off..off + 2).ok_or("Truncated DIB")?.try_into()?,
    ))
}
pub fn dib_to_png(dib: &[u8]) -> Result<Vec<u8>> {
    let header = u32le(dib, 0)? as usize;
    if !matches!(header, 40 | 52 | 56 | 108 | 124) || header > dib.len() {
        return Err("Unsupported DIB header".into());
    }
    let width = u32le(dib, 4)? as i32;
    let height = (u32le(dib, 8)? as i32).unsigned_abs();
    if width <= 0 || height == 0 || (width as u64) * (height as u64) > 32_000_000 {
        return Err("Invalid or oversized bitmap".into());
    }
    let bpp = u16le(dib, 14)?;
    let compression = u32le(dib, 16)?;
    let colors = u32le(dib, 32)? as usize;
    let masks = if header == 40 {
        match compression {
            3 => 12,
            6 => 16,
            _ => 0,
        }
    } else {
        0
    };
    let palette = if colors != 0 {
        colors
    } else if bpp <= 8 {
        1usize << bpp
    } else {
        0
    };
    let offset = header
        .checked_add(masks)
        .and_then(|n| n.checked_add(palette.checked_mul(4)?))
        .ok_or("Invalid DIB offset")?;
    if offset >= dib.len() {
        return Err("Invalid bitmap data offset".into());
    }
    // The BMP decoder understands bottom-up/top-down rows and bit masks.
    let mut bmp = Vec::with_capacity(14 + dib.len());
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&((dib.len() + 14) as u32).to_le_bytes());
    bmp.extend_from_slice(&[0; 4]);
    bmp.extend_from_slice(&((offset + 14) as u32).to_le_bytes());
    bmp.extend_from_slice(dib);
    let rgba = image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp)?.to_rgba8();
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub).write_image(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(out)
}

pub fn resolve(source: Source, config: &Config) -> Result<(PathBuf, &'static str)> {
    let (ext, bytes, kind) = match source {
        Source::File(p) if is_image(&p) && p.is_file() => return Ok((p, "file")),
        Source::Reference(p) if is_image(&p) && p.is_file() => return Ok((p, "repeat")),
        Source::File(_) | Source::Reference(_) => return Err("Image file no longer exists".into()),
        Source::Encoded(ext, bytes) => (ext, bytes, "encoded"),
        Source::BitmapPng(bytes) => ("png", bytes, "bitmap"),
        Source::PlainText => {
            return Err("Plain text must use native paste, not image storage".into())
        }
    };
    fs::create_dir_all(&config.directory)?;
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let storage = if config.permanent || config.retention_days == 0 {
        "archive"
    } else {
        "cache"
    };
    let path = config.directory.join(format!(
        "aiimgpaste-{}-{}-{}.{}",
        storage,
        std::process::id(),
        timestamp,
        ext
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    if let Err(e) = file.write_all(&bytes) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(e.into());
    }
    drop(file);
    Ok((path, kind))
}
pub fn clean_cache(c: &Config) -> io::Result<usize> {
    clean_cache_at(c, SystemTime::now())
}
fn clean_cache_at(c: &Config, now: SystemTime) -> io::Result<usize> {
    if c.permanent || c.retention_days == 0 {
        return Ok(0);
    }
    let mut count = 0;
    let age = Duration::from_secs(c.retention_days.saturating_mul(86400));
    for e in fs::read_dir(&c.directory)? {
        let Ok(e) = e else {
            continue;
        };
        if !e.file_type().is_ok_and(|t| t.is_file())
            || !owned_name(&e.file_name().to_string_lossy())
        {
            continue;
        }
        if e.metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|d| d > age)
            && fs::remove_file(e.path()).is_ok()
        {
            count += 1;
        }
    }
    Ok(count)
}
fn owned_name(name: &str) -> bool {
    // Earlier versions did not label permanent files separately. Never assume
    // an old unlabeled image is safe to expire.
    let Some(name) = name.strip_prefix("aiimgpaste-cache-") else {
        return false;
    };
    let Some((base, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let Some((pid, nanos)) = base.split_once('-') else {
        return false;
    };
    matches!(ext, "png" | "jpg")
        && !pid.is_empty()
        && !nanos.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && nanos.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migrates_config_once_without_moving_original_images() {
        let root = std::env::temp_dir().join(format!(
            "aiimgpaste-migrate-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let old_dir = root.join(OLD_APP_DIR);
        fs::create_dir_all(&old_dir).unwrap();
        fs::write(
            old_dir.join("config.ini"),
            "[config]\nSaveRoot=D:\\repository\\aiimgpaste\n",
        )
        .unwrap();
        fs::write(old_dir.join("old-image.png"), b"original").unwrap();
        let new_dir = config_directory(&root).unwrap();
        assert_eq!(new_dir, root.join(APP_DIR));
        assert_eq!(
            fs::read(new_dir.join("config.ini")).unwrap(),
            fs::read(old_dir.join("config.ini")).unwrap()
        );
        assert!(old_dir.join("old-image.png").is_file());
        fs::write(new_dir.join("config.ini"), b"[config]\nPermanent=1\n").unwrap();
        config_directory(&root).unwrap();
        assert_eq!(
            fs::read(new_dir.join("config.ini")).unwrap(),
            b"[config]\nPermanent=1\n"
        );
        fs::remove_file(old_dir.join("config.ini")).unwrap();
        fs::remove_file(old_dir.join("old-image.png")).unwrap();
        fs::remove_file(new_dir.join("config.ini")).unwrap();
        fs::remove_dir(old_dir).unwrap();
        fs::remove_dir(new_dir).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn auto_start_is_opt_in() {
        let root = std::env::temp_dir().join(format!(
            "aiimgpaste-autostart-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = root.join("config.ini");
        assert!(!Config::load(&root).unwrap().auto_start);
        assert!(fs::read_to_string(&path).unwrap().contains("AutoStart=0"));
        for (contents, expected) in [
            ("[config]\n", false),
            ("[config]\nAutoStart=1\n", true),
            ("[config]\nAutoStart=0\n", false),
        ] {
            fs::write(&path, contents).unwrap();
            assert_eq!(Config::load(&root).unwrap().auto_start, expected);
        }
        fs::write(&path, "[config]\nAutoStart=yes\n").unwrap();
        assert!(Config::load(&root).is_err());
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn tray_icon_config_defaults_to_visible() {
        let root = std::env::temp_dir().join(format!(
            "aiimgpaste-tray-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = root.join("config.ini");
        assert!(Config::load(&root).unwrap().show_tray_icon);
        assert!(fs::read_to_string(&path)
            .unwrap()
            .contains("ShowTrayIcon=1"));
        for (contents, expected) in [
            ("[config]\n", true),
            ("[config]\nShowTrayIcon=0\n", false),
            ("[config]\nShowTrayIcon=1\n", true),
        ] {
            fs::write(&path, contents).unwrap();
            assert_eq!(Config::load(&root).unwrap().show_tray_icon, expected);
        }
        fs::write(&path, "[config]\nShowTrayIcon=no\n").unwrap();
        assert!(Config::load(&root).is_err());
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn paths() {
        assert_eq!(
            wsl_path(r"D:\repository\a.png", "/mnt").unwrap(),
            "/mnt/d/repository/a.png"
        );
        assert_eq!(
            wsl_path(r"\\?\C:\图 片.png", "/mnt").unwrap(),
            "/mnt/c/图 片.png"
        );
        assert!(wsl_path(r"\\server\share\a.png", "/mnt").is_err());
        assert!(wsl_path("C:foo.png", "/mnt").is_err());
    }
    #[test]
    fn path_styles_round_trip_spaces() {
        let root = std::env::temp_dir().join(format!(
            "aiimgpaste-style-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut config = Config::load(&root).unwrap();
        let path = PathBuf::from(r"D:\WeChat Files\业务 截图.png");
        for (style, expected) in [
            (PathStyle::Auto, r"@/mnt/d/WeChat\ Files/业务\ 截图.png"),
            (PathStyle::Escape, r"@/mnt/d/WeChat\ Files/业务\ 截图.png"),
            (PathStyle::Quote, r#"@"/mnt/d/WeChat Files/业务 截图.png""#),
            (PathStyle::Raw, r"@/mnt/d/WeChat Files/业务 截图.png"),
        ] {
            config.path_style = style;
            let reference = format_reference(&path, &config).unwrap();
            assert_eq!(reference, expected);
            assert_eq!(
                format_reference(&reference_path(&reference, &config).unwrap(), &config).unwrap(),
                reference
            );
        }
        config.wsl = false;
        config.path_style = PathStyle::Auto;
        assert_eq!(
            format_reference(&path, &config).unwrap(),
            r#"@"D:\WeChat Files\业务 截图.png""#
        );
        fs::remove_file(root.join("config.ini")).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn format_validation() {
        assert!(png_length(b"\x89PNG\r\n\x1a\n").is_none());
        assert_eq!(jpeg_length(&[255, 216, 255, 0, 255, 217, 0]), Some(6));
        assert!(jpeg_length(&[1, 2, 3]).is_none());
    }
    #[test]
    fn bitmap() {
        let mut dib = vec![0u8; 44];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1u32.to_le_bytes());
        dib[8..12].copy_from_slice(&1u32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&24u16.to_le_bytes());
        dib[40..44].copy_from_slice(&[0, 0, 255, 0]);
        let out = dib_to_png(&dib).unwrap();
        assert_eq!(png_length(&out), Some(out.len()));
        assert_eq!(
            image::load_from_memory(&out)
                .unwrap()
                .to_rgba8()
                .get_pixel(0, 0)
                .0,
            [255, 0, 0, 255]
        );
    }
    #[test]
    fn cleanup_scope() {
        assert!(owned_name("aiimgpaste-cache-123-456.png"));
        assert!(!owned_name("aiimgpaste-archive-123-456.png"));
        assert!(!owned_name("aiimgpaste-123-456.png"));
        assert!(!owned_name("aiimgpaste-important.png"));
        assert!(!owned_name("20261230.png"));
        assert!(!owned_name("aiimgpaste-123-456.txt"));
    }
    #[test]
    fn expiry_removes_only_temporary_owned_files() {
        let root = std::env::temp_dir().join(format!(
            "aiimgpaste-expiry-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut config = Config::load(&root).unwrap();
        config.prepare().unwrap();
        let cache = config.directory.join("aiimgpaste-cache-12-34.png");
        let archive = config.directory.join("aiimgpaste-archive-12-34.png");
        let legacy = config.directory.join("aiimgpaste-12-34.png");
        let outside = config.directory.join("screenshot.png");
        for p in [&cache, &archive, &legacy, &outside] {
            fs::write(p, b"test").unwrap();
        }
        assert_eq!(clean_cache_at(&config, SystemTime::now()).unwrap(), 0);
        let future = SystemTime::now() + Duration::from_secs(8 * 86400);
        config.permanent = true;
        assert_eq!(clean_cache_at(&config, future).unwrap(), 0);
        config.permanent = false;
        assert_eq!(clean_cache_at(&config, future).unwrap(), 1);
        assert!(!cache.exists());
        for p in [&archive, &legacy, &outside] {
            assert!(p.is_file());
            fs::remove_file(p).unwrap();
        }
        fs::remove_dir(config.directory).unwrap();
        fs::remove_file(root.join("config.ini")).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn byte_preservation_and_file_reuse() {
        let root = std::env::temp_dir().join(format!(
            "aiimgpaste-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let config = Config::load(&root).unwrap();
        let png = [0xff, 0xd8, 0xff, 0x00, 0xff, 0xd9].to_vec();
        let (path, kind) = resolve(Source::Encoded("jpg", png.clone()), &config).unwrap();
        assert_eq!(kind, "encoded");
        assert!(owned_name(path.file_name().unwrap().to_str().unwrap()));
        assert_eq!(fs::read(&path).unwrap(), png);
        let cache = CachedImage {
            sequence: 42,
            path: path.clone(),
        };
        assert_eq!(cache.for_sequence(42), Some(path.clone()));
        assert_eq!(cache.for_sequence(43), None);
        assert_eq!(cache.for_sequence(0), None);
        let (reused, kind) = resolve(Source::File(path.clone()), &config).unwrap();
        assert_eq!(kind, "file");
        assert_eq!(reused, path);
        let reference = format_reference(&path, &config).unwrap();
        let repeat_path = reference_path(&reference, &config).unwrap();
        let (repeated, kind) = resolve(Source::Reference(repeat_path), &config).unwrap();
        assert_eq!(kind, "repeat");
        assert_eq!(format_reference(&repeated, &config).unwrap(), reference);
        assert!(reference_path("ordinary text", &config).is_none());
        assert!(reference_path("@/mnt/not-a-drive/file.png", &config).is_none());
        let mut custom = config.clone();
        custom.mount = "/drives".into();
        custom.prefix = "@file ".into();
        custom.suffix = "inspect this\nplease".into();
        let custom_text = format_reference(&path, &custom).unwrap();
        assert!(reference_path(&custom_text, &custom).is_some());
        custom.wsl = false;
        let windows_text = format_reference(&path, &custom).unwrap();
        assert_eq!(reference_path(&windows_text, &custom).unwrap(), path);
        assert_eq!(fs::read_dir(&config.directory).unwrap().count(), 1);
        fs::remove_file(path).unwrap();
        assert!(cache.for_sequence(42).is_none());
        fs::remove_dir(config.directory).unwrap();
        fs::remove_file(root.join("config.ini")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
