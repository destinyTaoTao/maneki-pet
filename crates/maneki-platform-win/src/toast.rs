//! Windows 原生 WinRT Toast 通知（零 `powershell.exe` 子进程）。
//!
//! 实现 [`maneki_core::traits::SystemNotifier`]：
//! - 直接调用 `Windows::Data::Xml::Dom::XmlDocument` 与 `Windows::UI::Notifications::ToastNotificationManager`；
//! - 所有外部 `title` / `body` 按不可信纯文本处理：剥离控制与双向覆盖字符、截断至安全上限并严格 XML 转义；
//! - 绑定显式 `AppUserModelID`（正式 `com.manekipet.desktop` / 试用 `com.manekipet.desktop.trial`）；
//! - 与 v2 `system-notifier.ts` 保持完全一致的权限语义：先 `Show`，再检查 `ToastNotifier.Setting`，
//!   绝不把被系统拦截的通知报告为 `accepted`；在无头或受限环境下优雅返回结构化失败码。

use std::sync::atomic::{AtomicBool, Ordering};

use maneki_core::security::is_control_or_bidi_char;
use maneki_core::traits::{NotificationOutcome, NotificationPayload, SystemNotifier};
use sha2::{Digest, Sha256};

/// 正式版 Windows Toast AppUserModelID。
pub const DEFAULT_APP_USER_MODEL_ID: &str = "com.manekipet.desktop";
/// 并行试用版 Windows Toast AppUserModelID。
pub const TRIAL_APP_USER_MODEL_ID: &str = "com.manekipet.desktop.trial";
/// 正式版通知中心展示名。
pub const DEFAULT_DISPLAY_NAME: &str = "小招 · Maneki";
/// 试用版通知中心展示名。
pub const TRIAL_DISPLAY_NAME: &str = "小招 · Maneki 原生试用";
/// 默认 Toast 分组名（与 v2 `system-notifier.ts` 一致）。
pub const DEFAULT_TOAST_GROUP: &str = "maneki-reminders";

/// 通知标题最大字符数（与 v2 `input.title.slice(0, 120)` 一致）。
pub const MAX_TOAST_TITLE_CHARS: usize = 120;
/// 通知正文最大字符数（与 v2 `input.body.slice(0, 2500)` 一致）。
pub const MAX_TOAST_BODY_CHARS: usize = 2500;

/// WinRT Toast 通知配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastConfig {
    pub app_user_model_id: String,
    pub display_name: String,
    pub group: String,
    /// 是否在首次发送前于 `HKCU\Software\Classes\AppUserModelId\<aumid>` 登记显示名。
    pub register_aumid: bool,
    /// 是否静音通知（默认 `true`，与 v2 `<audio silent="true"/>` 一致）。
    pub silent: bool,
}

impl Default for ToastConfig {
    fn default() -> Self {
        Self {
            app_user_model_id: DEFAULT_APP_USER_MODEL_ID.to_string(),
            display_name: DEFAULT_DISPLAY_NAME.to_string(),
            group: DEFAULT_TOAST_GROUP.to_string(),
            register_aumid: true,
            silent: true,
        }
    }
}

impl ToastConfig {
    /// 并行试用模式配置（使用独立 `.trial` AppUserModelID）。
    pub fn trial() -> Self {
        Self {
            app_user_model_id: TRIAL_APP_USER_MODEL_ID.to_string(),
            display_name: TRIAL_DISPLAY_NAME.to_string(),
            group: DEFAULT_TOAST_GROUP.to_string(),
            register_aumid: true,
            silent: true,
        }
    }
}

/// 校验 AppUserModelID 是否仅含安全标识符字符，防止注册表子键路径穿越。
pub fn is_valid_aumid(aumid: &str) -> bool {
    !aumid.is_empty()
        && aumid.len() <= 128
        && aumid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// 计算确定性 16 位十六进制 Toast `Tag`（与 v2 SHA-256 前 16 位一致）。
pub fn compute_toast_tag(id: &str) -> String {
    let digest = Sha256::digest(id.as_bytes());
    hex::encode(&digest[..8])
}

/// 清洗外部通知文本：剥离 NUL、所有控制字符、双向/不可见格式字符及 XML 非法字符，并按字符数上限截断。
///
/// - `allow_newlines = false`（标题）：`\r` / `\n` / `\t` 折叠为普通空格，绝不保留任何控制字符；
/// - `allow_newlines = true`（正文）：规范化 `\r\n` / `\r` 为 `\n`，`\t` 折叠为空格，保留合法换行用于多条提醒摘要。
pub fn sanitize_toast_text(input: &str, max_chars: usize, allow_newlines: bool) -> String {
    if max_chars == 0 || input.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(input.len().min(max_chars.saturating_mul(4)));
    let mut chars = input.chars().peekable();
    let mut count = 0usize;

    while let Some(c) = chars.next() {
        if count >= max_chars {
            break;
        }
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                if allow_newlines {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
                count += 1;
            }
            '\n' => {
                if allow_newlines {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
                count += 1;
            }
            '\t' => {
                out.push(' ');
                count += 1;
            }
            // 剥离所有控制字符（含 `\0`、C0/C1）、bidi 覆盖字符及 XML 1.0 非法非字符 U+FFFE / U+FFFF。
            c if is_control_or_bidi_char(c) || matches!(c, '\u{FFFE}' | '\u{FFFF}') => {}
            c => {
                out.push(c);
                count += 1;
            }
        }
    }
    out
}

/// 严格转义 XML 文本节点及属性中的 5 个保留字符。
pub fn escape_xml_text(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(c),
        }
    }
    escaped
}

/// 构造安全转义后的 WinRT `ToastGeneric` XML 载荷。
pub fn build_toast_xml(title: &str, body: &str, silent: bool) -> String {
    let clean_title = sanitize_toast_text(title, MAX_TOAST_TITLE_CHARS, false);
    let clean_body = sanitize_toast_text(body, MAX_TOAST_BODY_CHARS, true);
    let escaped_title = escape_xml_text(&clean_title);
    let escaped_body = escape_xml_text(&clean_body);
    let audio = if silent {
        r#"<audio silent="true"/>"#
    } else {
        ""
    };
    format!(
        r#"<toast><visual><binding template="ToastGeneric"><text>{escaped_title}</text><text>{escaped_body}</text></binding></visual>{audio}</toast>"#
    )
}

/// Windows 原生 WinRT Toast 通知器（线程安全，可由 `maneki-runtime` 直接注入为 `SystemNotifier`）。
#[derive(Debug)]
pub struct WinRtSystemNotifier {
    config: ToastConfig,
    aumid_registered: AtomicBool,
}

impl Default for WinRtSystemNotifier {
    fn default() -> Self {
        Self::new()
    }
}

impl WinRtSystemNotifier {
    /// 使用正式版默认配置（`com.manekipet.desktop`）创建通知器。
    pub fn new() -> Self {
        Self::with_config(ToastConfig::default())
    }

    /// 使用并行试用版配置（`com.manekipet.desktop.trial`）创建通知器。
    pub fn trial() -> Self {
        Self::with_config(ToastConfig::trial())
    }

    /// 使用自定义 `AppUserModelID` 创建通知器。
    pub fn with_app_id(app_user_model_id: impl Into<String>) -> Self {
        Self::with_config(ToastConfig {
            app_user_model_id: app_user_model_id.into(),
            ..ToastConfig::default()
        })
    }

    /// 使用完整配置创建通知器。
    pub fn with_config(config: ToastConfig) -> Self {
        Self {
            config,
            aumid_registered: AtomicBool::new(false),
        }
    }

    /// 返回当前通知器配置。
    pub fn config(&self) -> &ToastConfig {
        &self.config
    }
}

impl SystemNotifier for WinRtSystemNotifier {
    fn notify(&self, payload: &NotificationPayload) -> NotificationOutcome {
        #[cfg(windows)]
        {
            if !is_valid_aumid(&self.config.app_user_model_id) {
                return NotificationOutcome::failed("invalid_app_id");
            }
            if self.config.register_aumid
                && !self.aumid_registered.load(Ordering::Acquire)
                && native::register_aumid_display_name(
                    &self.config.app_user_model_id,
                    &self.config.display_name,
                )
                .is_ok()
            {
                self.aumid_registered.store(true, Ordering::Release);
            }
            native::send_toast(&self.config, payload)
        }
        #[cfg(not(windows))]
        {
            let _ = payload;
            NotificationOutcome::failed("unsupported_platform")
        }
    }
}

#[cfg(windows)]
mod native {
    use super::{build_toast_xml, compute_toast_tag, ToastConfig};
    use crate::ComGuard;
    use maneki_core::traits::{NotificationOutcome, NotificationPayload};
    use windows::core::{HSTRING, PCWSTR};
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
        REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    use windows::UI::Notifications::{
        NotificationSetting, ToastNotification, ToastNotificationManager,
    };

    /// 在 `HKCU\Software\Classes\AppUserModelId\<aumid>` 写入 `DisplayName`，确保 Win32 应用可正常投递 Toast。
    pub(super) fn register_aumid_display_name(aumid: &str, display_name: &str) -> Result<(), u32> {
        let clean_name = super::sanitize_toast_text(display_name, 128, false);
        let subkey: Vec<u16> = format!(r"Software\Classes\AppUserModelId\{aumid}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let value_name: Vec<u16> = "DisplayName"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let value_wide: Vec<u16> = clean_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let mut hkey = HKEY::default();
        // SAFETY: `subkey` 为合法以 NUL 结尾的 UTF-16 路径，`hkey` 在创建成功后立即于本函数内关闭。
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR::from_raw(subkey.as_ptr()),
                Some(0),
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            )
        };
        if status.is_err() {
            return Err(status.0);
        }

        let byte_len = value_wide.len() * std::mem::size_of::<u16>();
        // SAFETY: `value_wide` 生命周期覆盖调用全程，转换为连续字节切片与 UTF-16 内存布局一致。
        let bytes =
            unsafe { std::slice::from_raw_parts(value_wide.as_ptr().cast::<u8>(), byte_len) };
        let write_status = unsafe {
            RegSetValueExW(
                hkey,
                PCWSTR::from_raw(value_name.as_ptr()),
                Some(0),
                REG_SZ,
                Some(bytes),
            )
        };
        // SAFETY: 关闭前面成功打开的注册表句柄。
        let _ = unsafe { RegCloseKey(hkey) };
        if write_status.is_err() {
            return Err(write_status.0);
        }
        Ok(())
    }

    /// 仅校验 XML 能否被 WinRT `XmlDocument::LoadXml` 解析（用于安全测试，不弹窗）。
    #[cfg(test)]
    pub(super) fn validate_xml_with_winrt(xml_str: &str) -> windows::core::Result<String> {
        let _com = ComGuard::init_mta().map_err(|_| windows::core::Error::from_thread())?;
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml_str))?;
        Ok(doc.GetXml()?.to_string())
    }

    pub(super) fn send_toast(
        config: &ToastConfig,
        payload: &NotificationPayload,
    ) -> NotificationOutcome {
        let _com = match ComGuard::init_mta() {
            Ok(guard) => guard,
            Err(err) => {
                tracing::debug!(error = %err, "winrt toast COM init failed");
                return NotificationOutcome::failed("system_notification_failed");
            }
        };

        let xml_str = build_toast_xml(&payload.title, &payload.body, config.silent);
        let doc = match XmlDocument::new() {
            Ok(doc) => doc,
            Err(err) => {
                tracing::debug!(code = ?err.code(), "winrt XmlDocument::new failed");
                return NotificationOutcome::failed("system_notification_failed");
            }
        };
        if let Err(err) = doc.LoadXml(&HSTRING::from(xml_str)) {
            tracing::debug!(code = ?err.code(), "winrt XmlDocument::LoadXml failed");
            return NotificationOutcome::failed("system_notification_failed");
        }

        let toast = match ToastNotification::CreateToastNotification(&doc) {
            Ok(toast) => toast,
            Err(err) => {
                tracing::debug!(code = ?err.code(), "winrt CreateToastNotification failed");
                return NotificationOutcome::failed("system_notification_failed");
            }
        };

        let tag = compute_toast_tag(&payload.id);
        if let Err(err) = toast.SetTag(&HSTRING::from(tag)) {
            tracing::debug!(code = ?err.code(), "winrt ToastNotification::SetTag failed");
            return NotificationOutcome::failed("system_notification_failed");
        }
        if let Err(err) = toast.SetGroup(&HSTRING::from(&config.group)) {
            tracing::debug!(code = ?err.code(), "winrt ToastNotification::SetGroup failed");
            return NotificationOutcome::failed("system_notification_failed");
        }

        let notifier = match ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
            &config.app_user_model_id,
        )) {
            Ok(notifier) => notifier,
            Err(err) => {
                tracing::debug!(code = ?err.code(), "winrt CreateToastNotifierWithId failed");
                return NotificationOutcome::failed("system_notification_failed");
            }
        };

        // 与 v2 system-notifier.ts 保持一致：首次登记的身份在 Show 前读取 Setting 可能报
        // ELEMENT_NOT_FOUND；先调用 Show（遵守 OS 策略），随后核验 Setting，防止误报受理。
        if let Err(err) = notifier.Show(&toast) {
            tracing::debug!(code = ?err.code(), "winrt ToastNotifier::Show failed");
            return NotificationOutcome::failed("system_notification_failed");
        }

        match notifier.Setting() {
            Ok(NotificationSetting::Enabled) => NotificationOutcome::accepted(),
            Ok(_) => NotificationOutcome::failed("notifications_blocked"),
            Err(err) => {
                tracing::debug!(code = ?err.code(), "winrt ToastNotifier::Setting failed");
                NotificationOutcome::failed("system_notification_failed")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_adversarial_xml_and_strips_control_and_bidi_chars() {
        let title = "<script>alert('xss')</script> & \"quote\"\0\x07\x1b[31m\u{202E}rtl\nline2";
        let body = "A & B < C > D \"E\" 'F'\0\x01\x08\x0b\x0c\x1f\x7f\u{200B}\u{FEFF}\u{FFFE}\r\n第二行\r第三行\t缩进";

        let xml = build_toast_xml(title, body, true);
        assert!(!xml.contains("<script>"));
        assert!(!xml.contains('\0'));
        assert!(!xml.contains('\x07'));
        assert!(!xml.contains('\x1b'));
        assert!(!xml.contains('\u{202E}'));
        assert!(!xml.contains('\u{200B}'));
        assert!(!xml.contains('\u{FEFF}'));
        assert!(!xml.contains('\u{FFFE}'));
        assert!(xml.contains("&lt;script&gt;alert(&apos;xss&apos;)&lt;/script&gt; &amp; &quot;quote&quot;[31mrtl line2"));
        assert!(xml
            .contains("A &amp; B &lt; C &gt; D &quot;E&quot; &apos;F&apos;\n第二行\n第三行 缩进"));
        assert!(xml.contains(r#"<audio silent="true"/>"#));
    }

    #[test]
    fn truncates_title_and_body_to_v2_limits() {
        let long_title = "招".repeat(MAX_TOAST_TITLE_CHARS + 50);
        let long_body = "a".repeat(MAX_TOAST_BODY_CHARS + 100);
        assert_eq!(
            sanitize_toast_text(&long_title, MAX_TOAST_TITLE_CHARS, false)
                .chars()
                .count(),
            MAX_TOAST_TITLE_CHARS
        );
        assert_eq!(
            sanitize_toast_text(&long_body, MAX_TOAST_BODY_CHARS, true)
                .chars()
                .count(),
            MAX_TOAST_BODY_CHARS
        );
    }

    #[test]
    fn computes_deterministic_16_hex_tag_and_validates_aumid() {
        let tag = compute_toast_tag("reminder-123");
        assert_eq!(tag.len(), 16);
        assert!(tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_eq!(tag, compute_toast_tag("reminder-123"));
        assert_ne!(tag, compute_toast_tag("reminder-124"));

        assert!(is_valid_aumid(DEFAULT_APP_USER_MODEL_ID));
        assert!(is_valid_aumid(TRIAL_APP_USER_MODEL_ID));
        assert!(!is_valid_aumid(""));
        assert!(!is_valid_aumid(r"com.manekipet\..\..\evil"));
        assert!(!is_valid_aumid("com.manekipet/evil"));
    }

    #[test]
    fn invalid_aumid_fails_cleanly_without_panicking() {
        let notifier = WinRtSystemNotifier::with_app_id(r"bad\aumid");
        let outcome = notifier.notify(&NotificationPayload {
            id: "test-1".into(),
            title: "提醒".into(),
            body: "喝口水".into(),
        });
        assert_eq!(
            outcome.status,
            maneki_core::traits::NotificationStatus::Failed
        );
    }

    #[cfg(windows)]
    #[test]
    fn winrt_xml_document_parses_escaped_adversarial_payload_without_showing_toast() {
        let xml = build_toast_xml(
            "<img src=x onerror=1/> & \"标题\"\0\x1b",
            "第一条 <a & b>\0\x02\r\n第二条 '引号'",
            true,
        );
        let parsed = native::validate_xml_with_winrt(&xml).expect("WinRT XmlDocument should parse");
        assert!(parsed.contains("ToastGeneric"));
        assert!(!parsed.contains("<img"));
        assert!(parsed.contains("&lt;img"));

        let cdata_and_emoji = build_toast_xml("小招 🐱 ]]>", "保留 &amp; 原始文本", true);
        let parsed2 =
            native::validate_xml_with_winrt(&cdata_and_emoji).expect("emoji + ]]> should parse");
        assert!(parsed2.contains("]]&gt;"));
        assert!(parsed2.contains("&amp;amp;"));
    }
}
