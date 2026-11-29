#[cfg(windows)]
mod windows {
    use std::{io, path::Path};
    use winreg::{
        enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE},
        RegKey,
    };

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "Maneki";

    fn command(exe: &Path) -> io::Result<String> {
        let path = exe.to_str().filter(|p| !p.contains('"')).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid executable path")
        })?;
        Ok(format!(r#""{path}""#))
    }

    fn read(key: &RegKey) -> io::Result<Option<String>> {
        match key.get_value(NAME) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(super) fn status(exe: &Path) -> io::Result<bool> {
        let key = match RegKey::predef(HKEY_CURRENT_USER).open_subkey(RUN) {
            Ok(key) => key,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        Ok(read(&key)?.as_deref() == Some(command(exe)?.as_str()))
    }

    fn update(key: &RegKey, desired: &str, enabled: bool) -> io::Result<bool> {
        let current = read(key)?;
        let owned = current.as_deref() == Some(desired);
        if enabled && !owned {
            if current.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "startup entry belongs to another installation",
                ));
            }
            key.set_value(NAME, &desired)?;
        } else if !enabled && owned {
            key.delete_value(NAME)?;
        }
        Ok(enabled)
    }

    pub(super) fn set(exe: &Path, enabled: bool) -> io::Result<bool> {
        let root = RegKey::predef(HKEY_CURRENT_USER);
        let key = if enabled {
            root.create_subkey_with_flags(RUN, KEY_QUERY_VALUE | KEY_SET_VALUE)?
                .0
        } else {
            match root.open_subkey_with_flags(RUN, KEY_QUERY_VALUE | KEY_SET_VALUE) {
                Ok(key) => key,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error),
            }
        };
        update(&key, &command(exe)?, enabled)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn startup_is_opt_in_and_cleanup_only_removes_owned_value() {
            let root = RegKey::predef(HKEY_CURRENT_USER);
            let path = format!(r"Software\ManekiAutostartTest-{}", std::process::id());
            let (key, _) = root.create_subkey(&path).unwrap();
            let owner = command(Path::new(r"C:\Program Files\Maneki\maneki.exe")).unwrap();
            assert_eq!(owner, r#""C:\Program Files\Maneki\maneki.exe""#);
            assert!(read(&key).unwrap().is_none());
            assert!(update(&key, &owner, true).unwrap());
            assert!(update(&key, "other", true).is_err());
            assert!(!update(&key, "other", false).unwrap());
            assert_eq!(read(&key).unwrap().as_deref(), Some(owner.as_str()));
            assert!(!update(&key, &owner, false).unwrap());
            assert!(read(&key).unwrap().is_none());
            drop(key);
            root.delete_subkey(&path).unwrap();
        }
    }
}

#[tauri::command]
pub fn autostart_enabled() -> Result<bool, String> {
    #[cfg(windows)]
    {
        windows::status(&std::env::current_exe().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        Err("unsupported_platform".into())
    }
}

#[tauri::command]
pub fn set_autostart(enabled: bool) -> Result<bool, String> {
    #[cfg(windows)]
    {
        windows::set(
            &std::env::current_exe().map_err(|e| e.to_string())?,
            enabled,
        )
        .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("unsupported_platform".into())
    }
}
