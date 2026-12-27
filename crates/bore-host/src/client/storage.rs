//! CLI credentials are independent of browser cookies and project files.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    env, fs,
    io::{ErrorKind, Write},
    path::PathBuf,
};

pub fn home() -> Result<PathBuf> {
    let path = match env::var_os("BORE_HOME") {
        Some(p) => PathBuf::from(p),
        None => PathBuf::from(
            env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .context("找不到用户主目录，请设置 BORE_HOME")?,
        )
        .join(".bore"),
    };
    ensure!(path.is_absolute(), "BORE_HOME 必须使用绝对路径");
    #[cfg(unix)]
    use std::os::unix::fs::DirBuilderExt;
    #[cfg(unix)]
    let created = fs::DirBuilder::new().mode(0o700).create(&path);
    #[cfg(windows)]
    let created = fs::create_dir(&path);
    if let Err(e) = created
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_dir(), "无效的 Bore 配置目录");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
            "配置目录必须归当前用户所有且权限为 0700：{}",
            path.display()
        );
    }
    Ok(path)
}

fn path(name: &str) -> Result<PathBuf> {
    ensure!(
        matches!(name, "session" | "device" | "grants"),
        "未知凭证类型"
    );
    Ok(home()?.join(name))
}

pub fn save(name: &str, value: &Value) -> Result<()> {
    let path = path(name)?;
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    let data = serde_json::to_vec(value)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(windows)]
    let data = dpapi(data, true)?;
    // An explicit BORE_HOME is a portable, owner-only profile. On macOS
    // default profiles store secrets in the user's Keychain, never in argv.
    #[cfg(target_os = "macos")]
    let data = if keychain(name) {
        security_framework::passwords::set_generic_password(SERVICE, name, &data)?;
        b"keychain".to_vec()
    } else {
        data
    };
    tmp.write_all(&data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

#[cfg(target_os = "macos")]
const SERVICE: &str = "com.bore.agent.cli";
#[cfg(target_os = "macos")]
fn keychain(name: &str) -> bool {
    name != "grants" && env::var_os("BORE_HOME").is_none()
}

pub fn load(name: &str) -> Result<Option<Value>> {
    let path = path(name)?;
    let meta = match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    ensure!(
        meta.is_file() && meta.len() <= 4 << 20,
        "无效的本地凭证文件"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
            "本地凭证权限应为 0600"
        );
    }
    let data = fs::read(path)?;
    #[cfg(target_os = "macos")]
    let data = if keychain(name) {
        ensure!(data == b"keychain", "无效的钥匙串引用");
        security_framework::passwords::get_generic_password(SERVICE, name)?
    } else {
        data
    };
    #[cfg(windows)]
    let data = dpapi(data, false)?;
    Ok(Some(
        serde_json::from_slice(&data).context("本地凭证已损坏")?,
    ))
}

pub fn remove(name: &str) -> Result<()> {
    let path = path(name)?;
    #[cfg(target_os = "macos")]
    if keychain(name)
        && path.try_exists()?
        && let Err(e) = security_framework::passwords::delete_generic_password(SERVICE, name)
        && e.code() != -25300
    {
        // errSecItemNotFound
        return Err(e.into());
    }
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

#[cfg(windows)]
fn dpapi(mut data: Vec<u8>, protect: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into()?,
        pbData: data.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // DPAPI owns its output until LocalFree. Never request machine-wide access.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let value = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(value)
    }
}
