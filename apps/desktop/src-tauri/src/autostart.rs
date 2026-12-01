#[cfg(windows)]
mod windows {
    use std::{io, path::Path};
    use winreg::{
        enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE},
        types::ToRegValue,
        RegKey, RegValue,
    };

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "Maneki";

    fn command(exe: &Path) -> io::Result<String> {
        let path = exe.to_str().filter(|p| !p.contains('"')).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid executable path")
        })?;
        Ok(format!(r#""{path}""#))
    }

    fn read(key: &RegKey) -> io::Result<Option<RegValue<'static>>> {
        match key.get_raw_value(NAME) {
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
        Ok(read(&key)? == Some(command(exe)?.to_reg_value()))
    }

    fn update(key: &RegKey, desired: &str, enabled: bool) -> io::Result<bool> {
        let current = read(key)?;
        // Maneki 只写普通 REG_SZ。其他类型即使解码为相同命令，也属于外部启动项。
        let owned = current == Some(desired.to_reg_value());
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
        fn foreign_value_types_survive_startup_cleanup() {
            use winreg::enums::REG_EXPAND_SZ;

            let root = RegKey::predef(HKEY_CURRENT_USER);
            let path = format!(r"Software\ManekiAutostartTypesTest-{}", std::process::id());
            let (key, _) = root.create_subkey(&path).unwrap();
            let desired = command(Path::new(r"C:\Maneki\maneki.exe")).unwrap();
            let mut expandable = desired.to_reg_value();
            expandable.vtype = REG_EXPAND_SZ;
            let mut outcomes = Vec::new();
            for foreign in [expandable, 17u32.to_reg_value()] {
                key.set_raw_value(NAME, &foreign).unwrap();
                let preserved_on_disable = matches!(update(&key, &desired, false), Ok(false));
                let conflict = update(&key, &desired, true)
                    .is_err_and(|error| error.kind() == io::ErrorKind::AlreadyExists);
                outcomes.push((
                    preserved_on_disable,
                    conflict,
                    key.get_raw_value(NAME).ok() == Some(foreign),
                ));
            }
            drop(key);
            root.delete_subkey(&path).unwrap();
            assert_eq!(outcomes, [(true, true, true); 2]);
        }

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
            assert!(read(&key).unwrap() == Some(owner.to_reg_value()));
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
