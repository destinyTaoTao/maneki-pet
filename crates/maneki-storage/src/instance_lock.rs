//! 原生操作系统单实例锁（零 `napi-rs`）。
//!
//! - Windows：直接通过 `windows` crate 调用 `CreateFileW`（`FILE_SHARE_READ` + `DELETE`）
//!   获取内核级排他句柄；释放或进程退出时通过 `SetFileInformationByHandle(FileDispositionInfo)`
//!   在句柄仍保持排他打开时标记关闭即删，绝不在关闭后按路径 `unlink` 误删新持有者。
//! - 非 Windows：使用 POSIX `flock(LOCK_EX | LOCK_NB)` 建议性排他锁作为跨平台回退。

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{StorageError, StorageResult};
use crate::files::now_rfc3339;

/// 锁文件元数据硬上限（4 KiB，与 v2 `packages/runtime/native/instance-lock` 一致）。
pub const MAX_LOCK_METADATA_BYTES: u64 = 4096;

/// 当前原生 OS 锁协议版本。
pub const OS_LOCK_VERSION: u32 = 1;

/// 锁持有者诊断元数据（与 v2 `{"pid":N,"heldSince":"ISO","osLockVersion":1}` 100% 兼容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockHolder {
    pub pid: u32,
    pub held_since: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_lock_version: Option<u32>,
}

impl LockHolder {
    /// 校验锁持有者元数据的合法性（兼容旧版无 `osLockVersion` 与新版 `osLockVersion == 1`）。
    pub fn is_valid(&self) -> bool {
        self.pid > 0
            && !self.held_since.is_empty()
            && matches!(self.os_lock_version, None | Some(OS_LOCK_VERSION))
    }
}

/// 进程级单实例排他锁守卫。`Drop` 时自动标记删除并关闭句柄。
#[derive(Debug)]
pub struct InstanceLock {
    path: PathBuf,
    file: Option<File>,
    holder: LockHolder,
    owned: bool,
}

impl InstanceLock {
    /// 尝试获取指定锁文件的排他所有权并写入当前进程元数据。
    pub fn acquire(path: impl AsRef<Path>) -> StorageResult<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        let mut file = open_exclusive_lock_file(&path)?;

        // 读取并校验既有锁元数据；若校验或写入失败，必须仅关闭自身句柄而不能标记删除。
        let existing_raw = read_metadata_from_file(&mut file)?;
        if !existing_raw.is_empty() {
            let existing = parse_holder(&existing_raw).ok_or_else(|| {
                StorageError::LockMetadataInvalid(
                    "existing lock metadata is malformed; refusing to replace unverified owner"
                        .to_string(),
                )
            })?;
            // 兼容旧版未持内核句柄的锁：若其无 osLockVersion: 1 且对应 PID 仍存活，拒绝抢占。
            if existing.os_lock_version != Some(OS_LOCK_VERSION) && is_pid_alive(existing.pid) {
                return Err(StorageError::LockBusy(existing));
            }
        }

        let holder = LockHolder {
            pid: std::process::id(),
            held_since: now_rfc3339(),
            os_lock_version: Some(OS_LOCK_VERSION),
        };
        let encoded = serde_json::to_string(&holder)?;
        write_metadata_to_file(&mut file, &encoded)?;

        Ok(Self {
            path,
            file: Some(file),
            holder,
            owned: true,
        })
    }

    /// 返回当前锁持有者元数据。
    pub fn holder(&self) -> &LockHolder {
        &self.holder
    }

    /// 返回锁文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 读取当前句柄中的元数据（主要用于诊断与自检）。
    pub fn read_metadata(&mut self) -> StorageResult<String> {
        let file = self.file.as_mut().ok_or(StorageError::LockClosed)?;
        read_metadata_from_file(file)
    }

    /// 显式释放单实例锁并标记关闭即删。
    pub fn release(mut self) -> StorageResult<()> {
        self.close_internal(true)
    }

    fn close_internal(&mut self, remove: bool) -> StorageResult<()> {
        if let Some(file) = self.file.take() {
            let owned = self.owned;
            self.owned = false;
            if remove && owned {
                mark_delete_and_release(file, &self.path)?;
            } else {
                drop(file);
            }
        }
        Ok(())
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = self.close_internal(true);
    }
}

/// 只读读取指定路径的锁持有者诊断信息（支持在锁已被其它进程排他持有时安全读取）。
pub fn read_lock_holder(path: impl AsRef<Path>) -> Option<LockHolder> {
    let mut file = File::open(path).ok()?;
    let raw = read_metadata_from_file(&mut file).ok()?;
    parse_holder(&raw)
}

fn parse_holder(raw: &str) -> Option<LockHolder> {
    if raw.len() as u64 > MAX_LOCK_METADATA_BYTES {
        return None;
    }
    let holder: LockHolder = serde_json::from_str(raw).ok()?;
    holder.is_valid().then_some(holder)
}

fn read_metadata_from_file(file: &mut File) -> StorageResult<String> {
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.take(MAX_LOCK_METADATA_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_LOCK_METADATA_BYTES {
        return Err(StorageError::LockMetadataInvalid(
            "instance lock metadata exceeds 4 KiB".to_string(),
        ));
    }
    String::from_utf8(bytes).map_err(|_| {
        StorageError::LockMetadataInvalid("instance lock metadata is not valid UTF-8".to_string())
    })
}

fn write_metadata_to_file(file: &mut File, metadata: &str) -> StorageResult<()> {
    if metadata.len() as u64 > MAX_LOCK_METADATA_BYTES {
        return Err(StorageError::LockMetadataInvalid(
            "instance lock metadata exceeds 4 KiB".to_string(),
        ));
    }
    file.seek(SeekFrom::Start(0))?;
    file.set_len(0)?;
    file.write_all(metadata.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows 原生实现（CreateFileW + FileDispositionInfo）
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn open_exclusive_lock_file(path: &Path) -> StorageResult<File> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, DELETE, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        FILE_SHARE_READ, OPEN_ALWAYS,
    };

    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let desired_access = (FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE).0;

    // SAFETY: `wide` 为以 NUL 结尾的合法 UTF-16 路径指针，在调用期间有效；
    // 返回的有效内核句柄立即移交 `std::fs::File` 托管生命周期。
    let handle = unsafe {
        CreateFileW(
            PCWSTR::from_raw(wide.as_ptr()),
            desired_access,
            FILE_SHARE_READ,
            None,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };

    match handle {
        Ok(h) => {
            // SAFETY: `CreateFileW` 成功返回有效且由本进程独占拥有的文件句柄。
            let file = unsafe { File::from_raw_handle(h.0) };
            Ok(file)
        }
        Err(err) if err.code() == ERROR_SHARING_VIOLATION.to_hresult() => {
            let holder = read_lock_holder(path).unwrap_or_else(|| LockHolder {
                pid: 0,
                held_since: "metadata pending".to_string(),
                os_lock_version: Some(OS_LOCK_VERSION),
            });
            Err(StorageError::LockBusy(holder))
        }
        Err(err) => Err(StorageError::Io(std::io::Error::from_raw_os_error(
            err.code().0,
        ))),
    }
}

#[cfg(windows)]
fn mark_delete_and_release(file: File, _path: &Path) -> StorageResult<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };

    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: `file` 仍持有排他句柄，`info` 指向栈上合法的 `FILE_DISPOSITION_INFO` 结构体。
    // 在句柄仍打开时标删除，避免先 close 再 unlink 误删下一位 owner。
    let res = unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            std::ptr::addr_of!(info).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    drop(file);
    res.map_err(|err| StorageError::Io(std::io::Error::from_raw_os_error(err.code().0)))
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 {
        return false;
    }
    // SAFETY: 仅查询目标进程退出码，随后立即关闭进程句柄。
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut exit_code: u32 = 0;
        let alive = GetExitCodeProcess(handle, &mut exit_code).is_ok()
            && exit_code == STILL_ACTIVE.0 as u32;
        let _ = CloseHandle(handle);
        alive
    }
}

// ---------------------------------------------------------------------------
// 非 Windows 跨平台回退实现（POSIX advisory flock）
// ---------------------------------------------------------------------------

#[cfg(not(windows))]
fn open_exclusive_lock_file(path: &Path) -> StorageResult<File> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;

    const LOCK_EX: std::ffi::c_int = 2;
    const LOCK_NB: std::ffi::c_int = 4;

    extern "C" {
        fn flock(fd: std::ffi::c_int, operation: std::ffi::c_int) -> std::ffi::c_int;
    }

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;

    // SAFETY: `file.as_raw_fd()` 为当前进程打开的有效文件描述符。
    let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::WouldBlock {
            let holder = read_lock_holder(path).unwrap_or_else(|| LockHolder {
                pid: 0,
                held_since: "metadata pending".to_string(),
                os_lock_version: Some(OS_LOCK_VERSION),
            });
            return Err(StorageError::LockBusy(holder));
        }
        return Err(StorageError::Io(err));
    }
    Ok(file)
}

#[cfg(not(windows))]
fn mark_delete_and_release(file: File, path: &Path) -> StorageResult<()> {
    // 在仍持有 flock 时删除路径，再释放描述符。
    let _ = fs::remove_file(path);
    drop(file);
    Ok(())
}

#[cfg(not(windows))]
fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    extern "C" {
        fn kill(pid: std::ffi::c_int, sig: std::ffi::c_int) -> std::ffi::c_int;
    }
    // SAFETY: `kill(pid, 0)` 不发送信号，仅探测进程是否存在。
    let rc = unsafe { kill(pid as std::ffi::c_int, 0) };
    if rc == 0 {
        return true;
    }
    // EPERM 保守视为存活，仅 ESRCH 视为已退出。
    std::io::Error::last_os_error().raw_os_error() != Some(3)
}
