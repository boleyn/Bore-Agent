use super::{Browser, NAME};
use anyhow::Result;
use std::{
    ffi::{CStr, OsStr},
    io,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{null, null_mut},
    time::Duration,
};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_SUCCESS, LocalFree},
    Security::{
        Authorization::ConvertSidToStringSidA, GetTokenInformation, SECURITY_MAX_SID_SIZE,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    System::{
        Registry::{
            HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
            RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW,
        },
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

fn current_sid() -> io::Result<String> {
    // GetTokenInformation stores the SID inline after TOKEN_USER. Keep both
    // alive at a fixed, correctly aligned address until conversion finishes.
    #[repr(C)]
    struct UserInfo {
        user: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut info = std::mem::MaybeUninit::<UserInfo>::uninit();
    let mut token = null_mut();
    let mut written = 0;
    let mut text = null_mut();
    // SAFETY: token is query-only and closed after GetTokenInformation. Its
    // result is accessed only on success. Windows allocates a NUL-terminated
    // SID string, copied before the matching LocalFree.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let ok = GetTokenInformation(
            token,
            TokenUser,
            info.as_mut_ptr().cast(),
            size_of::<UserInfo>() as u32,
            &mut written,
        );
        let error = io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(error);
        }
        let sid = (*info.as_ptr()).user.User.Sid;
        if ConvertSidToStringSidA(sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let result = CStr::from_ptr(text.cast()).to_string_lossy().into_owned();
        LocalFree(text.cast());
        Ok(result)
    }
}

pub(super) async fn connect() -> Result<NamedPipeClient> {
    let name = format!(r"\\.\pipe\aistudio-browser-{}", current_sid()?);
    // The Go listener restricts the pipe ACL to the same SID and excludes
    // network logons. Tokio's default SECURITY_IDENTIFICATION blocks delegation.
    let client = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match ClientOptions::new().open(&name) {
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                result => return result,
            }
        }
    })
    .await??;
    Ok(client)
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

fn key(browser: Browser) -> Vec<u16> {
    let vendor = match browser {
        Browser::Chrome => r"Google\Chrome",
        Browser::Edge => r"Microsoft\Edge",
    };
    wide(OsStr::new(&format!(
        r"Software\{vendor}\NativeMessagingHosts\{NAME}"
    )))
}

fn check(status: u32) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

pub(super) fn register(browser: Browser, path: &Path) -> io::Result<()> {
    let data = wide(path.as_os_str());
    let mut handle = null_mut();
    // SAFETY: the strings are NUL-terminated UTF-16. Only the current user's
    // selected host key is opened for writing and closed even if the set fails.
    unsafe {
        check(RegCreateKeyExW(
            HKEY_CURRENT_USER,
            key(browser).as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            null(),
            &mut handle,
            null_mut(),
        ))?;
        let result = RegSetValueExW(
            handle,
            null(),
            0,
            REG_SZ,
            data.as_ptr().cast(),
            size_of_val(data.as_slice()) as u32,
        );
        RegCloseKey(handle);
        check(result)
    }
}

pub(super) fn unregister(browser: Browser) -> io::Result<()> {
    // SAFETY: key is a NUL-terminated, fixed browser-specific path. This is
    // intentionally non-recursive, and never touches the machine-wide hive.
    let status = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, key(browser).as_ptr()) };
    if status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        check(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_pipe_uses_the_current_windows_user() {
        let sid = current_sid().unwrap();
        assert!(sid.starts_with("S-1-"));
        assert!(sid[2..].bytes().all(|c| c == b'-' || c.is_ascii_digit()));
        for (browser, vendor) in [
            (Browser::Chrome, "Google\\Chrome"),
            (Browser::Edge, "Microsoft\\Edge"),
        ] {
            let path = format!("Software\\{vendor}\\NativeMessagingHosts\\ai.studio.browser\0");
            assert_eq!(key(browser), path.encode_utf16().collect::<Vec<_>>());
        }
    }
}
