//! v3 只读闭环自检（`maneki doctor`）与脱敏诊断导出（`maneki diagnostics`）。
//!
//! 关键安全不变量（见 `docs/architecture.md §10.4、§10.5`）：
//! - `maneki doctor` 严格只读：绝不改写宿主配置、绝不创建数据库或触发迁移、绝不触发配对、绝不启动外部 Agent；
//! - 绝不打印明文 token、API 密钥或宿主配置正文；
//! - `maneki diagnostics` 导出经过双重递归脱敏的 `maneki-diagnostics-v1` JSON 包。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use maneki_core::{HostRegistry, HostSetupSpec};
use maneki_protocol::{
    format_loopback_base_url, AuditFilterKind, AuditListQuery, AuditListResponse,
    DiagnosticsExportBundle, DiagnosticsResponse, InstallationRecord, LoopbackTransportConfig,
    PairedClientCredential, ProtocolError, RootTokenFile, SyncAdminClient, SyncAdminTransport,
    SyncLoopbackTransport, SyncManekiClient, PROTOCOL_VERSION,
};
use maneki_storage::{atomic_write_bytes, HookDropRecord, SQLITE_SCHEMA_VERSION};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::env::{now_rfc3339, parse_port_str, CliEnv};
use crate::setup::{drop_reason_label_zh, inspect_host, HostSetupCheckReport};

// ---------------------------------------------------------------------------
// Doctor Report Schema
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorIssue {
    pub code: String,
    pub severity: String,
    pub target: String,
    pub hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorBinariesCheck {
    pub cli_present: bool,
    pub runtime_sibling_present: bool,
    pub desktop_sibling_present: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorInstallationCheck {
    pub present: bool,
    pub valid: bool,
    pub executable_exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorSqliteCheck {
    pub present: bool,
    pub healthy: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u32>,
    pub foreign_key_violations: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorRuntimeCheck {
    pub port: u16,
    pub root_token_present: bool,
    pub reachable: bool,
    pub hmac_verified: bool,
    pub protocol_compatible: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorCredentialCheck {
    pub present: bool,
    pub readable: bool,
    pub has_observe_scope: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_matches_runtime: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorHostCheck {
    pub host: String,
    pub display_name: String,
    pub config_exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<HostSetupCheckReport>,
    pub has_legacy_node_hooks: bool,
    pub credential: DoctorCredentialCheck,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_drop: Option<HookDropRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorReport {
    pub healthy: bool,
    pub port: u16,
    pub binaries: DoctorBinariesCheck,
    pub installation: DoctorInstallationCheck,
    pub sqlite: DoctorSqliteCheck,
    pub runtime: DoctorRuntimeCheck,
    pub hosts: Vec<DoctorHostCheck>,
    pub issues: Vec<DoctorIssue>,
}

// ---------------------------------------------------------------------------
// `maneki doctor [--host <id>] [--json] [--config-dir <dir>] [--port <n>]`
// ---------------------------------------------------------------------------

pub fn run_doctor_command(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let mut host_filter: Option<String> = None;
    let mut json_output = false;
    let mut config_dir_override: Option<PathBuf> = None;
    let mut port_override: Option<u16> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host" => {
                let Some(val) = args.get(i + 1) else {
                    return doctor_usage(stderr);
                };
                host_filter = Some(val.clone());
                i += 2;
            }
            "--json" => {
                json_output = true;
                i += 1;
            }
            "--config-dir" => {
                let Some(val) = args.get(i + 1) else {
                    return doctor_usage(stderr);
                };
                config_dir_override = Some(PathBuf::from(val));
                i += 2;
            }
            "--port" => {
                let Some(val) = args.get(i + 1) else {
                    return doctor_usage(stderr);
                };
                let Some(port) = parse_port_str(val) else {
                    return doctor_usage(stderr);
                };
                port_override = Some(port);
                i += 2;
            }
            _ => return doctor_usage(stderr),
        }
    }

    let registry = HostRegistry::builtin();
    if let Some(ref host_id) = host_filter {
        let valid = registry
            .get(host_id)
            .is_some_and(|s| s.capabilities.is_watchdog_host);
        if !valid {
            return doctor_usage(stderr);
        }
    }

    let config_dir = config_dir_override.unwrap_or_else(|| env.default_config_dir());
    let port = port_override.unwrap_or_else(|| env.default_port());
    let report = collect_doctor_report(env, &config_dir, port, host_filter.as_deref());

    if json_output {
        if let Ok(encoded) = serde_json::to_string_pretty(&report) {
            let _ = writeln!(stdout, "{encoded}");
        }
    } else {
        print_doctor_human(&report, stdout);
    }

    if report.healthy { 0 } else { 1 }
}

fn doctor_usage(stderr: &mut dyn Write) -> i32 {
    let _ = writeln!(
        stderr,
        "用法：maneki doctor [--host <codex|claude-code|gemini-cli|copilot-cli|cursor|opencode>] [--json] [--config-dir <dir>] [--port <n>]"
    );
    2
}

/// 纯只读执行全部本机健康核查。
pub fn collect_doctor_report(
    env: &CliEnv,
    config_dir: &Path,
    port: u16,
    host_filter: Option<&str>,
) -> DoctorReport {
    let mut issues: Vec<DoctorIssue> = Vec::new();

    // 1. 可执行文件完整性
    let cli_exe = env.cli_executable();
    let exe_dir = cli_exe.parent();
    let ext = if env.is_windows() { ".exe" } else { "" };
    let binaries = DoctorBinariesCheck {
        cli_present: cli_exe.is_file(),
        runtime_sibling_present: exe_dir
            .is_some_and(|d| d.join(format!("maneki-runtime{ext}")).is_file()),
        desktop_sibling_present: exe_dir
            .is_some_and(|d| d.join(format!("maneki-desktop{ext}")).is_file()),
    };

    // 2. installation.json 登记状态（只读）
    let install_path = env.installation_json_path(config_dir);
    let installation = check_installation_readonly(&install_path, &mut issues);

    // 3. SQLite 完整性只读核查（不触发建库或迁移）
    let db_path = config_dir.join("runtime.db");
    let sqlite = check_sqlite_readonly(&db_path, &mut issues);

    // 4. 本机回环 Runtime 健康与同 socket HMAC 身份证明
    let (runtime, runtime_instance_id) = check_runtime_health(config_dir, port, &mut issues);

    // 5. 指定或全部托管宿主的只读检查 + 凭证可读性核对
    let registry = HostRegistry::builtin();
    let specs = match host_filter {
        Some(id) => registry.get(id).into_iter().collect::<Vec<_>>(),
        None => registry.watchdog_hosts(),
    };
    let explicit_host = host_filter.is_some();
    let mut hosts = Vec::with_capacity(specs.len());

    for spec in specs {
        let client_name = default_client_name_for_spec(spec);
        let cred_path = config_dir
            .join("clients")
            .join(format!("{client_name}.json"));
        let credential = check_credential_readonly(&cred_path, runtime_instance_id.as_deref());

        match inspect_host(spec, env, config_dir, port) {
            Ok(insp) => {
                let st = insp.report.clone();
                let active_interest = explicit_host || st.installed_events > 0 || st.configured || st.stale_managed == Some(true) || st.legacy_pre_tool_use;

                if st.legacy_pre_tool_use {
                    issues.push(DoctorIssue {
                        code: "host_legacy_pre_tool_use".to_string(),
                        severity: "error".to_string(),
                        target: spec.id.clone(),
                        hint: format!(
                            "{} 存在旧版宽泛 PreToolUse Hook，请运行 `maneki setup {}` 原位收窄升级。",
                            spec.display_name, spec.id
                        ),
                    });
                }
                if st.stale_managed == Some(true) {
                    issues.push(DoctorIssue {
                        code: "host_stale_managed".to_string(),
                        severity: "error".to_string(),
                        target: spec.id.clone(),
                        hint: format!(
                            "{} 存在路径变更、重复或旧版托管 Hook，请运行 `maneki setup {}` 原位修复。",
                            spec.display_name, spec.id
                        ),
                    });
                }
                if insp.has_legacy_node_hooks && st.stale_managed != Some(true) {
                    issues.push(DoctorIssue {
                        code: "host_legacy_node_hook".to_string(),
                        severity: "warn".to_string(),
                        target: spec.id.clone(),
                        hint: format!(
                            "{} 仍在使用旧版 Node 托管命令（兼容模式可用），建议运行 `maneki setup {}` 升级至原生低延迟 Hook。",
                            spec.display_name, spec.id
                        ),
                    });
                }
                if explicit_host && !st.configured && !st.legacy_pre_tool_use && st.stale_managed != Some(true) {
                    issues.push(DoctorIssue {
                        code: "host_not_configured".to_string(),
                        severity: "error".to_string(),
                        target: spec.id.clone(),
                        hint: format!(
                            "{} 尚未完成 Hook 配置（{}/{}），请运行 `maneki setup {}`。",
                            spec.display_name, st.installed_events, st.total_events, spec.id
                        ),
                    });
                } else if !explicit_host
                    && st.installed_events > 0
                    && !st.configured
                    && !st.legacy_pre_tool_use
                    && st.stale_managed != Some(true)
                {
                    issues.push(DoctorIssue {
                        code: "host_partial_setup".to_string(),
                        severity: "error".to_string(),
                        target: spec.id.clone(),
                        hint: format!(
                            "{} Hook 配置不完整（{}/{}），请运行 `maneki setup {}` 补全。",
                            spec.display_name, st.installed_events, st.total_events, spec.id
                        ),
                    });
                }

                if active_interest {
                    if !credential.present || !credential.readable || !credential.has_observe_scope {
                        issues.push(DoctorIssue {
                            code: "host_credential_invalid".to_string(),
                            severity: "error".to_string(),
                            target: spec.id.clone(),
                            hint: format!(
                                "{} 独立守夜凭证缺失、损坏或缺少 observe 权限，请运行 `maneki setup {}` 重新配对。",
                                spec.display_name, spec.id
                            ),
                        });
                    } else if credential.instance_matches_runtime == Some(false) {
                        issues.push(DoctorIssue {
                            code: "host_credential_instance_mismatch".to_string(),
                            severity: "error".to_string(),
                            target: spec.id.clone(),
                            hint: format!(
                                "{} 凭证的 instanceId 与当前 Runtime 不匹配，请先清理旧凭证再运行 `maneki setup {}`。",
                                spec.display_name, spec.id
                            ),
                        });
                    }
                }

                if let Some(ref drop) = st.last_drop {
                    issues.push(DoctorIssue {
                        code: format!("hook_drop_{}", drop.reason.as_str()),
                        severity: "warn".to_string(),
                        target: spec.id.clone(),
                        hint: format!(
                            "{} 最近于 {} 发生 Hook 丢弃：{}（{}），可用 `maneki test-ping --host {}` 核验通道。",
                            spec.display_name,
                            drop.at,
                            drop_reason_label_zh(drop.reason),
                            drop.reason.as_str(),
                            spec.id
                        ),
                    });
                }

                let last_drop = st.last_drop.clone();
                hosts.push(DoctorHostCheck {
                    host: spec.id.clone(),
                    display_name: spec.display_name.clone(),
                    config_exists: insp.config_exists,
                    status: Some(st),
                    has_legacy_node_hooks: insp.has_legacy_node_hooks,
                    credential,
                    last_drop,
                    error_code: None,
                });
            }
            Err(_) => {
                issues.push(DoctorIssue {
                    code: "host_config_unreadable".to_string(),
                    severity: "error".to_string(),
                    target: spec.id.clone(),
                    hint: format!(
                        "无法解析 {} 宿主配置（请检查其 JSON 语法或插件文件完整性）。",
                        spec.display_name
                    ),
                });
                hosts.push(DoctorHostCheck {
                    host: spec.id.clone(),
                    display_name: spec.display_name.clone(),
                    config_exists: true,
                    status: None,
                    has_legacy_node_hooks: false,
                    credential,
                    last_drop: None,
                    error_code: Some("host_config_unreadable".to_string()),
                });
            }
        }
    }

    let has_errors = issues.iter().any(|i| i.severity == "error");
    DoctorReport {
        healthy: !has_errors,
        port,
        binaries,
        installation,
        sqlite,
        runtime,
        hosts,
        issues,
    }
}

fn check_installation_readonly(
    path: &Path,
    issues: &mut Vec<DoctorIssue>,
) -> DoctorInstallationCheck {
    if !path.exists() {
        return DoctorInstallationCheck {
            present: false,
            valid: false,
            executable_exists: false,
            error_code: None,
        };
    }
    match InstallationRecord::read_from_file(path) {
        Ok(rec) => {
            let exe_exists = Path::new(&rec.executable).is_file();
            if !exe_exists {
                issues.push(DoctorIssue {
                    code: "installation_executable_missing".to_string(),
                    severity: "warn".to_string(),
                    target: "installation".to_string(),
                    hint: "installation.json 登记的桌面可执行文件不存在，建议重新打开安装版 Maneki 以修复登记。".to_string(),
                });
            }
            DoctorInstallationCheck {
                present: true,
                valid: true,
                executable_exists: exe_exists,
                error_code: None,
            }
        }
        Err(_) => {
            issues.push(DoctorIssue {
                code: "installation_invalid".to_string(),
                severity: "error".to_string(),
                target: "installation".to_string(),
                hint: "installation.json 格式无效，建议重新运行安装程序或删除损坏登记后重启 Maneki。".to_string(),
            });
            DoctorInstallationCheck {
                present: true,
                valid: false,
                executable_exists: false,
                error_code: Some("installation_invalid".to_string()),
            }
        }
    }
}

fn check_sqlite_readonly(db_path: &Path, issues: &mut Vec<DoctorIssue>) -> DoctorSqliteCheck {
    if !db_path.exists() {
        return DoctorSqliteCheck {
            present: false,
            healthy: true,
            schema_version: None,
            foreign_key_violations: 0,
            error_code: None,
        };
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(conn) = Connection::open_with_flags(db_path, flags) else {
        issues.push(DoctorIssue {
            code: "sqlite_open_failed".to_string(),
            severity: "error".to_string(),
            target: "sqlite".to_string(),
            hint: "无法以只读模式打开 runtime.db，请检查文件权限或磁盘完整性。".to_string(),
        });
        return DoctorSqliteCheck {
            present: true,
            healthy: false,
            schema_version: None,
            foreign_key_violations: 0,
            error_code: Some("sqlite_open_failed".to_string()),
        };
    };

    let integrity_ok = conn
        .prepare("PRAGMA integrity_check")
        .and_then(|mut s| {
            let rows: Result<Vec<String>, _> = s.query_map([], |r| r.get::<_, String>(0))?.collect();
            rows
        })
        .is_ok_and(|msgs| msgs.len() == 1 && msgs[0].eq_ignore_ascii_case("ok"));

    let fk_violations = conn
        .prepare("PRAGMA foreign_key_check")
        .and_then(|mut s| Ok(s.query_map([], |_| Ok(()))?.count()))
        .unwrap_or(1);

    let schema_version: Option<u32> = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get::<_, i64>(0),
        )
        .ok()
        .and_then(|v| u32::try_from(v).ok());

    let healthy = integrity_ok
        && fk_violations == 0
        && schema_version == Some(SQLITE_SCHEMA_VERSION);

    if !healthy {
        let code = if schema_version.is_some_and(|v| v > SQLITE_SCHEMA_VERSION) {
            "sqlite_schema_too_new"
        } else if !integrity_ok {
            "sqlite_integrity_failed"
        } else if fk_violations > 0 {
            "sqlite_foreign_key_violation"
        } else {
            "sqlite_schema_mismatch"
        };
        issues.push(DoctorIssue {
            code: code.to_string(),
            severity: "error".to_string(),
            target: "sqlite".to_string(),
            hint: format!(
                "SQLite 数据库健康检查未通过（{code}），请勿手动编辑 runtime.db，必要时从备份恢复。"
            ),
        });
        return DoctorSqliteCheck {
            present: true,
            healthy: false,
            schema_version,
            foreign_key_violations: fk_violations,
            error_code: Some(code.to_string()),
        };
    }

    DoctorSqliteCheck {
        present: true,
        healthy: true,
        schema_version,
        foreign_key_violations: 0,
        error_code: None,
    }
}

fn check_runtime_health(
    config_dir: &Path,
    port: u16,
    issues: &mut Vec<DoctorIssue>,
) -> (DoctorRuntimeCheck, Option<String>) {
    let root_path = config_dir.join("root-token");
    let root_token = match RootTokenFile::read(&root_path) {
        Ok(tok) => tok,
        Err(_) => {
            let present = root_path.exists();
            let code = if present {
                "root_token_invalid"
            } else {
                "root_token_missing"
            };
            issues.push(DoctorIssue {
                code: code.to_string(),
                severity: "error".to_string(),
                target: "runtime".to_string(),
                hint: if present {
                    "root-token 文件格式无效，请检查配置目录权限或重启 Maneki 后台。".to_string()
                } else {
                    "未找到 root-token，请先启动 Maneki 桌宠或后台服务（或核对 --config-dir）。"
                        .to_string()
                },
            });
            return (
                DoctorRuntimeCheck {
                    port,
                    root_token_present: present,
                    reachable: false,
                    hmac_verified: false,
                    protocol_compatible: false,
                    version: None,
                    protocol_version: None,
                    capabilities: Vec::new(),
                    latency_ms: None,
                    error_code: Some(code.to_string()),
                },
                None,
            );
        }
    };

    let Ok(base_url) = format_loopback_base_url(port) else {
        issues.push(DoctorIssue {
            code: "invalid_port".to_string(),
            severity: "error".to_string(),
            target: "runtime".to_string(),
            hint: "本机回环端口无效（需为 1..=65535）。".to_string(),
        });
        return (
            DoctorRuntimeCheck {
                port,
                root_token_present: true,
                reachable: false,
                hmac_verified: false,
                protocol_compatible: false,
                version: None,
                protocol_version: None,
                capabilities: Vec::new(),
                latency_ms: None,
                error_code: Some("invalid_port".to_string()),
            },
            None,
        );
    };

    let Ok(transport) = SyncAdminTransport::new(
        root_token,
        &base_url,
        None,
        LoopbackTransportConfig::for_hook(),
    ) else {
        return (
            DoctorRuntimeCheck {
                port,
                root_token_present: true,
                reachable: false,
                hmac_verified: false,
                protocol_compatible: false,
                version: None,
                protocol_version: None,
                capabilities: Vec::new(),
                latency_ms: None,
                error_code: Some("transport_init_failed".to_string()),
            },
            None,
        );
    };

    let start = Instant::now();
    match transport.verify_health() {
        Ok(verified) => {
            let latency_ms = start.elapsed().as_millis() as u64;
            let proto_ok = verified.health.protocol_version == PROTOCOL_VERSION;
            let instance_id = verified.health.instance_id.clone();
            let check = DoctorRuntimeCheck {
                port,
                root_token_present: true,
                reachable: true,
                hmac_verified: true,
                protocol_compatible: proto_ok,
                version: Some(verified.health.version),
                protocol_version: Some(verified.health.protocol_version),
                capabilities: verified.health.capabilities.unwrap_or_default(),
                latency_ms: Some(latency_ms),
                error_code: None,
            };
            (check, Some(instance_id))
        }
        Err(err) => {
            let (reachable, code, hint) = match err {
                ProtocolError::IdentityVerificationFailed(_) => (
                    true,
                    "runtime_hmac_failed",
                    "本机端口响应但 HMAC 身份证明不通过，可能端口被其他进程或旧实例占用，请核对 --port 与配置目录。",
                ),
                ProtocolError::Timeout => (
                    false,
                    "runtime_timeout",
                    "连接本机 Maneki 后台超时，请检查后台服务是否卡死或重启 Maneki。",
                ),
                _ => (
                    false,
                    "runtime_unreachable",
                    "未能连接到本机 Maneki 后台（127.0.0.1），请先启动 Maneki 桌宠或后台服务。",
                ),
            };
            issues.push(DoctorIssue {
                code: code.to_string(),
                severity: "error".to_string(),
                target: "runtime".to_string(),
                hint: hint.to_string(),
            });
            (
                DoctorRuntimeCheck {
                    port,
                    root_token_present: true,
                    reachable,
                    hmac_verified: false,
                    protocol_compatible: false,
                    version: None,
                    protocol_version: None,
                    capabilities: Vec::new(),
                    latency_ms: Some(start.elapsed().as_millis() as u64),
                    error_code: Some(code.to_string()),
                },
                None,
            )
        }
    }
}

fn check_credential_readonly(
    cred_path: &Path,
    runtime_instance_id: Option<&str>,
) -> DoctorCredentialCheck {
    if !cred_path.exists() {
        return DoctorCredentialCheck {
            present: false,
            readable: false,
            has_observe_scope: false,
            instance_matches_runtime: None,
        };
    }
    match PairedClientCredential::read_from_file(cred_path) {
        Ok(cred) => DoctorCredentialCheck {
            present: true,
            readable: true,
            has_observe_scope: cred.scopes.iter().any(|s| s == "observe"),
            instance_matches_runtime: runtime_instance_id.map(|inst| cred.instance_id == inst),
        },
        Err(_) => DoctorCredentialCheck {
            present: true,
            readable: false,
            has_observe_scope: false,
            instance_matches_runtime: None,
        },
    }
}

fn default_client_name_for_spec(spec: &maneki_core::AgentHostSpec) -> String {
    match &spec.setup {
        HostSetupSpec::GroupedJson {
            default_client_name,
            ..
        }
        | HostSetupSpec::DirectJson {
            default_client_name,
            ..
        }
        | HostSetupSpec::PluginTemplate {
            default_client_name,
            ..
        } => default_client_name.clone(),
        HostSetupSpec::Manual { .. } => format!("{}-watchdog", spec.id),
    }
}

fn print_doctor_human(report: &DoctorReport, stdout: &mut dyn Write) {
    let _ = writeln!(
        stdout,
        "Maneki 本机自检（端口 127.0.0.1:{}）：{}",
        report.port,
        if report.healthy { "✓ 正常" } else { "✗ 存在待处理项" }
    );
    let _ = writeln!(
        stdout,
        "- Runtime：{}",
        if report.runtime.hmac_verified {
            format!(
                "已连接并完成 HMAC 校验（version={}, protocolVersion={}, 延迟 {} ms）",
                report.runtime.version.as_deref().unwrap_or("unknown"),
                report.runtime.protocol_version.unwrap_or(0),
                report.runtime.latency_ms.unwrap_or(0)
            )
        } else {
            format!(
                "异常（{}）",
                report.runtime.error_code.as_deref().unwrap_or("unreachable")
            )
        }
    );
    let _ = writeln!(
        stdout,
        "- SQLite：{}",
        if !report.sqlite.present {
            "尚未初始化（首次启动后生成）".to_string()
        } else if report.sqlite.healthy {
            format!(
                "完整健康（schema v{}）",
                report.sqlite.schema_version.unwrap_or(0)
            )
        } else {
            format!(
                "异常（{}）",
                report.sqlite.error_code.as_deref().unwrap_or("unhealthy")
            )
        }
    );
    for h in &report.hosts {
        let summary = match &h.status {
            Some(st) if st.configured => {
                format!("已就绪（{}/{}）", st.installed_events, st.total_events)
            }
            Some(st) if st.installed_events == 0 && !st.legacy_pre_tool_use && st.stale_managed != Some(true) => {
                "未接入".to_string()
            }
            Some(st) => {
                format!("需修复（{}/{}）", st.installed_events, st.total_events)
            }
            None => "配置读取失败".to_string(),
        };
        let _ = writeln!(stdout, "- 宿主 {}（{}）：{summary}", h.display_name, h.host);
    }
    if !report.issues.is_empty() {
        let _ = writeln!(stdout, "\n建议处理项：");
        for issue in &report.issues {
            let _ = writeln!(
                stdout,
                "  [{}] ({}/{}) {}",
                issue.severity, issue.target, issue.code, issue.hint
            );
        }
    }
}

// ---------------------------------------------------------------------------
// `maneki diagnostics [--output <file>] [--config-dir <dir>] [--port <n>] [--token-file <path>]`
// ---------------------------------------------------------------------------

pub fn run_diagnostics_command(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let mut output_file: Option<PathBuf> = None;
    let mut config_dir_override: Option<PathBuf> = None;
    let mut port_override: Option<u16> = None;
    let mut token_file_override: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--output" | "-o" => {
                let Some(val) = args.get(i + 1) else {
                    return diagnostics_usage(stderr);
                };
                output_file = Some(PathBuf::from(val));
                i += 2;
            }
            "--config-dir" => {
                let Some(val) = args.get(i + 1) else {
                    return diagnostics_usage(stderr);
                };
                config_dir_override = Some(PathBuf::from(val));
                i += 2;
            }
            "--port" => {
                let Some(val) = args.get(i + 1) else {
                    return diagnostics_usage(stderr);
                };
                let Some(port) = parse_port_str(val) else {
                    return diagnostics_usage(stderr);
                };
                port_override = Some(port);
                i += 2;
            }
            "--token-file" => {
                let Some(val) = args.get(i + 1) else {
                    return diagnostics_usage(stderr);
                };
                token_file_override = Some(PathBuf::from(val));
                i += 2;
            }
            _ => return diagnostics_usage(stderr),
        }
    }

    let config_dir = config_dir_override.unwrap_or_else(|| env.default_config_dir());
    let port = port_override.unwrap_or_else(|| env.default_port());

    let fetched = match token_file_override {
        Some(token_path) => fetch_diagnostics_with_client(&token_path, env, port_override),
        None => fetch_diagnostics_with_admin(&config_dir, port),
    };

    let (diag, audit) = match fetched {
        Ok(pair) => pair,
        Err(msg) => {
            let _ = writeln!(stderr, "导出诊断失败：{msg}");
            return 1;
        }
    };

    let bundle = DiagnosticsExportBundle::new_redacted(now_rfc3339(), diag, audit.entries, None);
    let json_text = match bundle.to_redacted_json_string() {
        Ok(s) => format!("{s}\n"),
        Err(err) => {
            let _ = writeln!(stderr, "诊断序列化失败：{err}");
            return 1;
        }
    };

    if let Some(out_path) = output_file {
        if let Err(err) = atomic_write_bytes(&out_path, json_text.as_bytes(), false) {
            let _ = writeln!(stderr, "写入诊断文件失败：{err}");
            return 1;
        }
        let _ = writeln!(
            stdout,
            "已导出脱敏诊断包（maneki-diagnostics-v1，不含密钥/凭证/路径/正文）：{}",
            out_path.display()
        );
    } else {
        let _ = write!(stdout, "{json_text}");
    }
    0
}

fn fetch_diagnostics_with_client(
    token_path: &Path,
    env: &CliEnv,
    port_override: Option<u16>,
) -> Result<(DiagnosticsResponse, AuditListResponse), String> {
    let base_url = match port_override {
        Some(p) => Some(format_loopback_base_url(p).map_err(|e| e.to_string())?),
        None => env.runtime_url_override().map(ToString::to_string),
    };
    let transport = SyncLoopbackTransport::from_token_file(
        token_path,
        base_url.as_deref(),
        LoopbackTransportConfig::default(),
    )
    .map_err(|e| e.to_string())?;
    let client = SyncManekiClient::new(transport);
    let diag = client.get_diagnostics().map_err(|e| e.to_string())?;
    let audit = client
        .get_audit(&AuditListQuery {
            limit: Some(50),
            kind: Some(AuditFilterKind::All),
        })
        .map_err(|e| e.to_string())?;
    Ok((diag, audit))
}

fn fetch_diagnostics_with_admin(
    config_dir: &Path,
    port: u16,
) -> Result<(DiagnosticsResponse, AuditListResponse), String> {
    let root_token =
        RootTokenFile::read(&config_dir.join("root-token")).map_err(|e| e.to_string())?;
    let base_url = format_loopback_base_url(port).map_err(|e| e.to_string())?;
    let transport = SyncAdminTransport::new(
        root_token,
        &base_url,
        None,
        LoopbackTransportConfig::default(),
    )
    .map_err(|e| e.to_string())?;
    let admin = SyncAdminClient::new(transport.clone());
    // SyncAdminTransport 实现了 Transport，可直接包装进 SyncManekiClient 复用强类型只读接口
    let _ = admin.verify_health().map_err(|e| e.to_string())?;
    let client = SyncManekiClient::new(transport);
    let diag = client.get_diagnostics().map_err(|e| e.to_string())?;
    let audit = client
        .get_audit(&AuditListQuery {
            limit: Some(50),
            kind: Some(AuditFilterKind::All),
        })
        .map_err(|e| e.to_string())?;
    Ok((diag, audit))
}

fn diagnostics_usage(stderr: &mut dyn Write) -> i32 {
    let _ = writeln!(
        stderr,
        "用法：maneki diagnostics [--output <file>] [--config-dir <dir>] [--port <n>] [--token-file <path>]"
    );
    2
}
