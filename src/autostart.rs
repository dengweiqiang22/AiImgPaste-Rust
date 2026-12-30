//! Synchronize only our current-user Windows login startup entry.
use crate::core::{Result, APP_DIR};
use std::{io, os::windows::ffi::OsStrExt, path::Path, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::*,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn check(status: u32) -> Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32).into())
    }
}

fn command(exe: &Path) -> Result<Vec<u16>> {
    if !exe.is_absolute() {
        return Err("Startup requires an absolute executable path".into());
    }
    let path: Vec<u16> = exe.as_os_str().encode_wide().collect();
    if path.iter().any(|&c| c < 32 || c == b'"' as u16) {
        return Err("Invalid executable path for startup".into());
    }
    Ok([b'"' as u16]
        .into_iter()
        .chain(path)
        .chain("\" --startup".encode_utf16())
        .chain([0])
        .collect())
}

pub fn sync(enabled: bool) -> Result<()> {
    let run = crate::clipboard::wide(RUN);
    let name = crate::clipboard::wide(APP_DIR);
    let mut handle: HKEY = null_mut();
    if !enabled {
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                run.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut handle,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check(status)?;
        let key = Key(handle);
        let status = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
        return if status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            check(status)
        };
    }
    let value = command(&std::env::current_exe()?)?;
    let size = (value.len() * size_of::<u16>()) as u32;
    check(unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            run.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            std::ptr::null(),
            &mut handle,
            null_mut(),
        )
    })?;
    let key = Key(handle);
    // Avoid rewriting an identical entry every time the application starts.
    let mut previous = vec![0u16; value.len()];
    let mut previous_size = size;
    let mut kind = 0;
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            previous.as_mut_ptr().cast(),
            &mut previous_size,
        )
    };
    if status == ERROR_SUCCESS && kind == REG_SZ && previous_size == size && previous == value {
        return Ok(());
    }
    check(unsafe { RegSetValueExW(key.0, name.as_ptr(), 0, REG_SZ, value.as_ptr().cast(), size) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_unicode_path() {
        let path = Path::new(r"D:\我的工具\AiImgPaste Rust\aiimgpaste.exe");
        let value = command(path).unwrap();
        assert_eq!(value.last(), Some(&0));
        assert_eq!(
            String::from_utf16(&value[..value.len() - 1]).unwrap(),
            r#""D:\我的工具\AiImgPaste Rust\aiimgpaste.exe" --startup"#
        );
    }

    #[test]
    fn rejects_relative_executable() {
        assert!(command(Path::new("aiimgpaste.exe")).is_err());
    }
}
