; =============================================================================
; Maneki v3 (小招) — Pure-Rust Windows x64 Per-User NSIS Installer
; =============================================================================
; - Zero Tauri, Zero Node.js, Zero WebView2
; - Per-user installation to $LOCALAPPDATA\Maneki (RequestExecutionLevel user)
; - Chinese-first + English bilingual UI (UTF-8 / Unicode)
; - Calm Chinese graceful running-instance handoff (never hard-kills!)
; - Automatic pre-upgrade backup under <AppData>\backups\pre-v3-<timestamp>\
; - Safe >1024-char user PATH add/remove via .NET RegistryKey + WM_SETTINGCHANGE
; - Uninstall preserves user DB, paired clients, preferences, and backups
;
; Optional CLI flags (primarily for isolated acceptance testing):
;   /APPDATA=<dir>         Override user data root (default: $APPDATA\com.manekipet.desktop)
;   /REG_SUFFIX=<suffix>   Append suffix to registry product keys (default: empty)
;   /PORT=<port>           Pass loopback port to graceful-stop (default: 18100)
;   /NO_PATH               Skip user PATH modification
;   /NO_SHORTCUTS          Skip Start Menu and Desktop shortcuts
;   /NO_AUTOSTART          Force Windows sign-in autostart OFF
;   /D=<dir>               Standard NSIS install directory override (must be last, unquoted)
; =============================================================================

Unicode true
ManifestDPIAware true
ManifestDPIAwareness PerMonitorV2
SetCompressor /SOLID lzma
RequestExecutionLevel user

!ifndef VERSION
  !define VERSION "0.3.0-alpha.1"
!endif
!ifndef VI_VERSION
  !define VI_VERSION "0.3.0.1"
!endif
!ifndef STAGE_DIR
  !define STAGE_DIR "..\dist\stage-v3"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "..\dist\releases\maneki-0.3.0-windows-x64\Maneki-0.3.0-windows-x64-setup.exe"
!endif
!ifndef INCLUDE_VP9
  !define INCLUDE_VP9 "0"
!endif

!define PRODUCT_NAME "Maneki"
!define PRODUCT_DISPLAY_NAME "Maneki 小招"
!define PRODUCT_PUBLISHER "Maneki Pet"
!define PRODUCT_URL "https://github.com/maneki-pet/maneki-pet"
!define MAIN_EXE "maneki-desktop.exe"
!define RUNTIME_EXE "maneki-runtime.exe"
!define CLI_EXE "maneki.exe"
!define CLI_SHIM "maneki.cmd"

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "Sections.nsh"
!include "WinMessages.nsh"
!include "x64.nsh"

Name "${PRODUCT_DISPLAY_NAME} ${VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Maneki"
BrandingText "Maneki v3 · Pure Rust Desktop Watchdog"

VIProductVersion "${VI_VERSION}"
VIAddVersionKey /LANG=2052 "ProductName" "${PRODUCT_DISPLAY_NAME}"
VIAddVersionKey /LANG=2052 "FileDescription" "Maneki v3 Windows x64 安装程序"
VIAddVersionKey /LANG=2052 "CompanyName" "${PRODUCT_PUBLISHER}"
VIAddVersionKey /LANG=2052 "LegalCopyright" "Copyright (c) Maneki Pet Contributors (MIT)"
VIAddVersionKey /LANG=2052 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=2052 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "ProductName" "${PRODUCT_NAME}"
VIAddVersionKey /LANG=1033 "FileDescription" "Maneki v3 Windows x64 Setup"
VIAddVersionKey /LANG=1033 "CompanyName" "${PRODUCT_PUBLISHER}"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Copyright (c) Maneki Pet Contributors (MIT)"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "ProductVersion" "${VERSION}"

; -----------------------------------------------------------------------------
; Variables
; -----------------------------------------------------------------------------
Var AppDataDir
Var RuntimeDir
Var AppDataOverridden
Var RegSuffix
Var PortOverride
Var NoPathFlag
Var NoShortcutsFlag
Var NoAutostartFlag
Var PrevInstDir
Var BackupDir
Var NeedRestartAfterUpgrade
Var UninstKeyPath
Var AppRegKeyPath
Var PathAddedFlag

; -----------------------------------------------------------------------------
; MUI2 Configuration
; -----------------------------------------------------------------------------
!ifdef ICON_FILE
  !define MUI_ICON "${ICON_FILE}"
  !define MUI_UNICON "${ICON_FILE}"
!endif

!define MUI_ABORTWARNING
!define MUI_COMPONENTSPAGE_SMALLDESC

!define MUI_WELCOMEPAGE_TITLE "$(WELCOME_TITLE)"
!define MUI_WELCOMEPAGE_TEXT "$(WELCOME_TEXT)"
!insertmacro MUI_PAGE_WELCOME

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES

!define MUI_FINISHPAGE_TITLE "$(FINISH_TITLE)"
!define MUI_FINISHPAGE_TEXT "$(FINISH_TEXT)"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${MAIN_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "$(FINISH_LAUNCH)"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

; Chinese-first, English fallback
!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

; -----------------------------------------------------------------------------
; Bilingual Strings (Chinese-first + English)
; -----------------------------------------------------------------------------
LangString WELCOME_TITLE ${LANG_SIMPCHINESE} "欢迎安装 Maneki 小招 (${VERSION})"
LangString WELCOME_TITLE ${LANG_ENGLISH} "Welcome to Maneki (${VERSION}) Setup"

LangString WELCOME_TEXT ${LANG_SIMPCHINESE} "Maneki（小招）是你本机 AI Agent 的纯 Rust 原生桌面化身与跨 Agent 守夜人。$\r$\n$\r$\n• 无需管理员权限，默认安装至当前用户目录$\r$\n• 零 Node.js、零 WebView2，轻量化常驻$\r$\n• 原位升级前自动备份已有数据与配对凭证$\r$\n$\r$\n点击「下一步」继续。"
LangString WELCOME_TEXT ${LANG_ENGLISH} "Maneki is the pure-Rust native Windows desktop watchdog for your local AI Agents.$\r$\n$\r$\n• Per-user install (no UAC required)$\r$\n• Zero Node.js, zero WebView2 runtime overhead$\r$\n• Automatically backs up existing data before upgrading$\r$\n$\r$\nClick Next to continue."

LangString FINISH_TITLE ${LANG_SIMPCHINESE} "Maneki 小招安装完成"
LangString FINISH_TITLE ${LANG_ENGLISH} "Maneki Setup Complete"

LangString FINISH_TEXT ${LANG_SIMPCHINESE} "Maneki 小招已就绪。点击「完成」关闭向导。"
LangString FINISH_TEXT ${LANG_ENGLISH} "Maneki has been installed on your computer. Click Finish to close Setup."

LangString FINISH_LAUNCH ${LANG_SIMPCHINESE} "立即唤醒小招"
LangString FINISH_LAUNCH ${LANG_ENGLISH} "Launch Maneki now"

LangString SEC_CORE_NAME ${LANG_SIMPCHINESE} "Maneki 核心程序与角色素材（必选）"
LangString SEC_CORE_NAME ${LANG_ENGLISH} "Maneki Core Binaries & Character Assets (Required)"

LangString SEC_CORE_DESC ${LANG_SIMPCHINESE} "安装纯 Rust 桌宠、共享本机 Runtime、统一 CLI/MCP 工具、角色素材与开源许可声明。"
LangString SEC_CORE_DESC ${LANG_ENGLISH} "Installs the pure-Rust desktop shell, local runtime, unified CLI/MCP bridge, character assets, and license notices."

LangString SEC_PATH_NAME ${LANG_SIMPCHINESE} "将 maneki CLI 加入用户 PATH"
LangString SEC_PATH_NAME ${LANG_ENGLISH} "Add maneki CLI to user PATH"

LangString SEC_PATH_DESC ${LANG_SIMPCHINESE} "安全追加安装目录至当前用户 PATH（不截断超长 PATH），便于在任意终端直接运行 maneki 命令。"
LangString SEC_PATH_DESC ${LANG_ENGLISH} "Safely appends the install folder to the current user's PATH (safe for >1024-char PATH) so you can run maneki anywhere."

LangString SEC_AUTOSTART_NAME ${LANG_SIMPCHINESE} "登录 Windows 时自动启动小招"
LangString SEC_AUTOSTART_NAME ${LANG_ENGLISH} "Launch Maneki on Windows sign-in"

LangString SEC_AUTOSTART_DESC ${LANG_SIMPCHINESE} "默认关闭。勾选后登记当前用户的 Windows 登录启动项，后续可随时在「设置 → 偏好」关闭。"
LangString SEC_AUTOSTART_DESC ${LANG_ENGLISH} "Off by default. Registers a per-user Windows sign-in entry; can be toggled anytime in Settings."

LangString ERR_X64_ONLY ${LANG_SIMPCHINESE} "Maneki v3 仅支持 64 位 Windows（x64）。"
LangString ERR_X64_ONLY ${LANG_ENGLISH} "Maneki v3 requires 64-bit Windows (x64)."

LangString PROMPT_RUNNING_UPGRADE ${LANG_SIMPCHINESE} "检测到小招正在运行，升级将短暂暂停小招并自动重启（正在运行的 AI Agent 不受影响，升级前会自动备份数据）。$\r$\n$\r$\n点击「确定」暂停小招并继续安装，点击「取消」中止。"
LangString PROMPT_RUNNING_UPGRADE ${LANG_ENGLISH} "Maneki is currently running. Upgrading will briefly pause Maneki and restart it automatically (running AI Agents are unaffected, and existing data will be backed up first).$\r$\n$\r$\nClick OK to pause and continue, or Cancel to abort."

LangString PROMPT_RUNNING_UNINSTALL ${LANG_SIMPCHINESE} "检测到小招正在运行。卸载前将优雅暂停小招（正在运行的 AI Agent 与本地用户数据不受影响）。$\r$\n$\r$\n点击「确定」暂停并继续卸载，点击「取消」中止。"
LangString PROMPT_RUNNING_UNINSTALL ${LANG_ENGLISH} "Maneki is currently running. Uninstalling will gracefully stop Maneki first (running AI Agents and your user data will be preserved).$\r$\n$\r$\nClick OK to stop and continue, or Cancel to abort."

LangString ERR_STILL_LOCKED ${LANG_SIMPCHINESE} "小招进程尚未完全释放文件锁（等待 5 秒超时）。请通过系统托盘「退出助理」后重试，安装程序未强行终止任何进程。"
LangString ERR_STILL_LOCKED ${LANG_ENGLISH} "Maneki files are still in use after waiting 5 seconds. Please exit Maneki from the system tray and retry. No process was force-terminated."

LangString ERR_REGISTER_FAILED ${LANG_SIMPCHINESE} "未能登记本机安装入口（installation.json）。请安装完成后手动启动一次小招。"
LangString ERR_REGISTER_FAILED ${LANG_ENGLISH} "Failed to register Maneki installation entry (installation.json). Please start Maneki once after setup."

LangString SHORTCUT_UNINSTALL ${LANG_SIMPCHINESE} "卸载 Maneki 小招"
LangString SHORTCUT_UNINSTALL ${LANG_ENGLISH} "Uninstall Maneki"

; -----------------------------------------------------------------------------
; Helper Macros: Exclusive File-Lock Check (Zero Force-Kill)
; -----------------------------------------------------------------------------
!macro CheckExeLocked dir filename outVar
  StrCpy ${outVar} "0"
  ${If} ${FileExists} "${dir}\${filename}"
    System::Call 'kernel32::CreateFileW(w "${dir}\${filename}", i 0x40000000, i 7, p 0, i 3, i 0, p 0) i .r0'
    ${If} $0 == -1
      StrCpy ${outVar} "1"
    ${Else}
      System::Call 'kernel32::CloseHandle(p r0)'
    ${EndIf}
  ${EndIf}
!macroend

!macro CheckRuntimeLockHeld rtDir outVar
  StrCpy ${outVar} "0"
  ${If} ${FileExists} "${rtDir}\runtime.lock"
    System::Call 'kernel32::CreateFileW(w "${rtDir}\runtime.lock", i 0x40000000, i 0, p 0, i 3, i 0, p 0) i .r0'
    ${If} $0 == -1
      StrCpy ${outVar} "1"
    ${Else}
      System::Call 'kernel32::CloseHandle(p r0)'
    ${EndIf}
  ${EndIf}
!macroend

; -----------------------------------------------------------------------------
; Helper Functions: Running Instance Check, Graceful Stop & Pre-Upgrade Backup
; -----------------------------------------------------------------------------
Function CheckAnyTargetLocked
  Push $0
  Push $1
  StrCpy $R9 "0"

  !insertmacro CheckExeLocked "$INSTDIR" "${MAIN_EXE}" $1
  ${If} $1 == "1"
    StrCpy $R9 "1"
  ${EndIf}

  ${If} $R9 == "0"
    !insertmacro CheckExeLocked "$INSTDIR" "${RUNTIME_EXE}" $1
    ${If} $1 == "1"
      StrCpy $R9 "1"
    ${EndIf}
  ${EndIf}

  ${If} $R9 == "0"
  ${AndIf} $PrevInstDir != ""
  ${AndIf} $PrevInstDir != "$INSTDIR"
    !insertmacro CheckExeLocked "$PrevInstDir" "${MAIN_EXE}" $1
    ${If} $1 == "1"
      StrCpy $R9 "1"
    ${EndIf}
    ${If} $R9 == "0"
      !insertmacro CheckExeLocked "$PrevInstDir" "${RUNTIME_EXE}" $1
      ${If} $1 == "1"
        StrCpy $R9 "1"
      ${EndIf}
    ${EndIf}
  ${EndIf}

  ${If} $R9 == "0"
    !insertmacro CheckRuntimeLockHeld "$RuntimeDir" $1
    ${If} $1 == "1"
      StrCpy $R9 "1"
    ${EndIf}
  ${EndIf}

  Pop $1
  Pop $0
FunctionEnd

Function GracefulStopAndWait
  ; Extracts bundled maneki.exe into $PLUGINSDIR so alpha.8/alpha.10 upgrades work even
  ; when $INSTDIR does not yet contain maneki.exe.
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File "/oname=$PLUGINSDIR\maneki-stop.exe" "${STAGE_DIR}\${CLI_EXE}"

  ; Ask running desktop shell (if locked) to close its window cleanly
  !insertmacro CheckExeLocked "$INSTDIR" "${MAIN_EXE}" $R1
  ${If} $R1 == "1"
    ${If} $AppDataOverridden == "1"
      nsExec::ExecToStack '"$INSTDIR\${MAIN_EXE}" --close-view --config-dir "$RuntimeDir"'
    ${Else}
      nsExec::ExecToStack '"$INSTDIR\${MAIN_EXE}" --close-view'
    ${EndIf}
    Pop $R2
    Pop $R3
  ${EndIf}

  ; Invoke authenticated graceful-stop (waits up to 5s for loopback port release)
  ${If} $PortOverride != ""
    nsExec::ExecToStack '"$PLUGINSDIR\maneki-stop.exe" graceful-stop --config-dir "$RuntimeDir" --port $PortOverride --timeout-ms 5000'
  ${Else}
    nsExec::ExecToStack '"$PLUGINSDIR\maneki-stop.exe" graceful-stop --config-dir "$RuntimeDir" --timeout-ms 5000'
  ${EndIf}
  Pop $R2
  Pop $R3

  ; Poll up to 5s (20 x 250ms) until both binaries and runtime.lock are released
  StrCpy $R4 0
  ${DoWhile} $R4 < 20
    Call CheckAnyTargetLocked
    ${If} $R9 == "0"
      Return
    ${EndIf}
    Sleep 250
    IntOp $R4 $R4 + 1
  ${Loop}

  ; Still locked -> NEVER force-kill; abort calmly with exit code 32
  IfSilent +2
    MessageBox MB_ICONSTOP "$(ERR_STILL_LOCKED)"
  SetErrorLevel 32
  Quit
FunctionEnd

Function BackupExistingUserData
  ; Check if any existing Maneki runtime/preference data exists under $AppDataDir
  StrCpy $R0 "0"
  ${If} ${FileExists} "$RuntimeDir\runtime.db"
    StrCpy $R0 "1"
  ${ElseIf} ${FileExists} "$RuntimeDir\native-preferences.json"
    StrCpy $R0 "1"
  ${ElseIf} ${FileExists} "$RuntimeDir\clients\*.*"
    StrCpy $R0 "1"
  ${ElseIf} ${FileExists} "$AppDataDir\runtime.db"
    StrCpy $R0 "1"
  ${ElseIf} ${FileExists} "$AppDataDir\native-preferences.json"
    StrCpy $R0 "1"
  ${EndIf}

  ${If} $R0 == "0"
    Return
  ${EndIf}

  ; Build timestamp YYYYMMDD-HHMMSS via FileFunc GetTime
  ${GetTime} "" "L" $0 $1 $2 $3 $4 $5 $6
  StrCpy $BackupDir "$AppDataDir\backups\pre-v3-$2$1$0-$4$5$6"
  CreateDirectory "$AppDataDir\backups"
  CreateDirectory "$BackupDir"
  CreateDirectory "$BackupDir\runtime"

  ${If} ${FileExists} "$RuntimeDir\runtime.db"
    CopyFiles /SILENT "$RuntimeDir\runtime.db" "$BackupDir\runtime\"
  ${EndIf}
  ${If} ${FileExists} "$RuntimeDir\runtime.db-wal"
    CopyFiles /SILENT "$RuntimeDir\runtime.db-wal" "$BackupDir\runtime\"
  ${EndIf}
  ${If} ${FileExists} "$RuntimeDir\runtime.db-shm"
    CopyFiles /SILENT "$RuntimeDir\runtime.db-shm" "$BackupDir\runtime\"
  ${EndIf}
  ${If} ${FileExists} "$RuntimeDir\native-preferences.json"
    CopyFiles /SILENT "$RuntimeDir\native-preferences.json" "$BackupDir\runtime\"
  ${EndIf}
  ${If} ${FileExists} "$RuntimeDir\config.json"
    CopyFiles /SILENT "$RuntimeDir\config.json" "$BackupDir\runtime\"
  ${EndIf}
  ${If} ${FileExists} "$RuntimeDir\usage-providers.json"
    CopyFiles /SILENT "$RuntimeDir\usage-providers.json" "$BackupDir\runtime\"
  ${EndIf}
  ${If} ${FileExists} "$RuntimeDir\desktop-client.json"
    CopyFiles /SILENT "$RuntimeDir\desktop-client.json" "$BackupDir\runtime\"
  ${EndIf}
  ${If} ${FileExists} "$RuntimeDir\assistant-client.json"
    CopyFiles /SILENT "$RuntimeDir\assistant-client.json" "$BackupDir\runtime\"
  ${EndIf}
  ${If} ${FileExists} "$RuntimeDir\clients\*.*"
    CreateDirectory "$BackupDir\runtime\clients"
    CopyFiles /SILENT "$RuntimeDir\clients\*.*" "$BackupDir\runtime\clients\"
  ${EndIf}
  ${If} ${FileExists} "$AppDataDir\installation.json"
    CopyFiles /SILENT "$AppDataDir\installation.json" "$BackupDir\"
  ${EndIf}

  ; Fallback for flat layouts where files sit directly under $AppDataDir
  ${If} ${FileExists} "$AppDataDir\runtime.db"
    CopyFiles /SILENT "$AppDataDir\runtime.db" "$BackupDir\"
  ${EndIf}
  ${If} ${FileExists} "$AppDataDir\native-preferences.json"
    CopyFiles /SILENT "$AppDataDir\native-preferences.json" "$BackupDir\"
  ${EndIf}
  ${If} ${FileExists} "$AppDataDir\clients\*.*"
    CreateDirectory "$BackupDir\clients"
    CopyFiles /SILENT "$AppDataDir\clients\*.*" "$BackupDir\clients\"
  ${EndIf}
FunctionEnd

; -----------------------------------------------------------------------------
; Safe Long-String (>1024 chars) User PATH Management via .NET RegistryKey
; -----------------------------------------------------------------------------
Function AddInstDirToUserPath
  System::Call 'kernel32::SetEnvironmentVariableW(w "MANEKI_PATH_TARGET", w "$INSTDIR")'
  nsExec::ExecToStack 'powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "$$t = $$env:MANEKI_PATH_TARGET.TrimEnd([char]92); if (-not $$t) { exit 0 }; $$k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey(\"Environment\", $$true); if ($$null -eq $$k) { $$k = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey(\"Environment\") }; try { $$raw = [string]$$k.GetValue(\"Path\", \"\", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames); $$kind = [Microsoft.Win32.RegistryValueKind]::ExpandString; if ($$k.GetValueNames() -contains \"Path\") { $$kind = $$k.GetValueKind(\"Path\") }; $$parts = @($$raw -split \";\" | Where-Object { $$_ -and $$_.Trim().Length -gt 0 }); $$exists = $$false; foreach ($$p in $$parts) { if ($$p.Trim().TrimEnd([char]92).Equals($$t, [System.StringComparison]::OrdinalIgnoreCase)) { $$exists = $$true; break } }; if (-not $$exists) { $$parts += $$t; $$k.SetValue(\"Path\", ($$parts -join \";\"), $$kind) } } finally { $$k.Close() }"'
  Pop $R0
  Pop $R1
  SendMessage ${HWND_BROADCAST} ${WM_WININICHANGE} 0 "STR:Environment" /TIMEOUT=5000
FunctionEnd

Function un.RemoveInstDirFromUserPath
  System::Call 'kernel32::SetEnvironmentVariableW(w "MANEKI_PATH_TARGET", w "$INSTDIR")'
  nsExec::ExecToStack 'powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "$$t = $$env:MANEKI_PATH_TARGET.TrimEnd([char]92); if (-not $$t) { exit 0 }; $$k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey(\"Environment\", $$true); if ($$null -eq $$k) { exit 0 }; try { if ($$k.GetValueNames() -contains \"Path\") { $$raw = [string]$$k.GetValue(\"Path\", \"\", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames); $$kind = $$k.GetValueKind(\"Path\"); $$parts = @($$raw -split \";\" | Where-Object { $$_ -and $$_.Trim().Length -gt 0 }); $$kept = @($$parts | Where-Object { -not $$_.Trim().TrimEnd([char]92).Equals($$t, [System.StringComparison]::OrdinalIgnoreCase) }); if ($$kept.Count -ne $$parts.Count) { $$k.SetValue(\"Path\", ($$kept -join \";\"), $$kind) } } } finally { $$k.Close() }"'
  Pop $R0
  Pop $R1
  SendMessage ${HWND_BROADCAST} ${WM_WININICHANGE} 0 "STR:Environment" /TIMEOUT=5000
FunctionEnd

; -----------------------------------------------------------------------------
; Installer Sections (placed before .onInit so ${SecPath}/${SecAutostart} exist)
; -----------------------------------------------------------------------------
Section "$(SEC_CORE_NAME)" SecCore
  SectionIn RO

  ; 1. Detect running instance -> calm Chinese confirmation + graceful stop
  Call CheckAnyTargetLocked
  ${If} $R9 == "1"
    StrCpy $NeedRestartAfterUpgrade "1"
    IfSilent +4
      MessageBox MB_OKCANCEL|MB_ICONINFORMATION "$(PROMPT_RUNNING_UPGRADE)" IDOK +3
      SetErrorLevel 32
      Quit
    Call GracefulStopAndWait
  ${EndIf}

  ; 2. Automatic pre-upgrade backup before replacing any binary
  Call BackupExistingUserData

  ; 3. Install Pure-Rust core binaries & thin CLI shim
  SetOutPath "$INSTDIR"
  File "${STAGE_DIR}\${MAIN_EXE}"
  File "${STAGE_DIR}\${RUNTIME_EXE}"
  File "${STAGE_DIR}\${CLI_EXE}"
  File "${STAGE_DIR}\${CLI_SHIM}"
  File "${STAGE_DIR}\LICENSE.txt"

  ; 4. Install character portraits (variants/)
  SetOutPath "$INSTDIR\variants"
  File "${STAGE_DIR}\variants\starlight.png"
  File "${STAGE_DIR}\variants\monkey.png"
  File "${STAGE_DIR}\variants\dragon.png"

  ; 5. Install asset license (packs/)
  SetOutPath "$INSTDIR\packs"
  File "${STAGE_DIR}\packs\ASSET-LICENSE.txt"

  ; 6. Install libvpx 1.17.0 & x86inc notices (notices/)
  SetOutPath "$INSTDIR\notices"
  File "${STAGE_DIR}\notices\libvpx-LICENSE.txt"
  File "${STAGE_DIR}\notices\libvpx-PATENTS.txt"
  File "${STAGE_DIR}\notices\x86inc-LICENSE.txt"

  ; 7. Install verified VP9+alpha character assets (if prepared)
  !if "${INCLUDE_VP9}" == "1"
    SetOutPath "$INSTDIR\vp9"
    File /r "${STAGE_DIR}\vp9\*.*"
  !endif

  SetOutPath "$INSTDIR"

  ; 8. Write uninstaller
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; 9. Register installation.json via maneki-desktop.exe --assistant register
  ${If} $AppDataOverridden == "1"
    nsExec::ExecToStack '"$INSTDIR\${MAIN_EXE}" --assistant register --config-dir "$RuntimeDir"'
  ${Else}
    nsExec::ExecToStack '"$INSTDIR\${MAIN_EXE}" --assistant register'
  ${EndIf}
  Pop $R0
  Pop $R1
  ${If} $R0 != 0
    IfSilent +2
      MessageBox MB_ICONSTOP "$(ERR_REGISTER_FAILED)"
    SetErrorLevel 5
    Abort
  ${EndIf}

  ; 10. Create Start Menu and Desktop shortcuts (unless /NO_SHORTCUTS)
  ${If} $NoShortcutsFlag != "1"
    CreateDirectory "$SMPROGRAMS\Maneki"
    CreateShortcut "$SMPROGRAMS\Maneki\Maneki.lnk" "$INSTDIR\${MAIN_EXE}" "" "$INSTDIR\${MAIN_EXE}" 0
    CreateShortcut "$SMPROGRAMS\Maneki\$(SHORTCUT_UNINSTALL).lnk" "$INSTDIR\uninstall.exe" "" "$INSTDIR\uninstall.exe" 0
    CreateShortcut "$DESKTOP\Maneki.lnk" "$INSTDIR\${MAIN_EXE}" "" "$INSTDIR\${MAIN_EXE}" 0
  ${EndIf}

  ; 11. Compute installed size and write Add/Remove Programs registry metadata
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0

  WriteRegStr HKCU "$AppRegKeyPath" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "$AppRegKeyPath" "Version" "${VERSION}"

  WriteRegStr HKCU "$UninstKeyPath" "DisplayName" "${PRODUCT_DISPLAY_NAME}"
  WriteRegStr HKCU "$UninstKeyPath" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "$UninstKeyPath" "Publisher" "${PRODUCT_PUBLISHER}"
  WriteRegStr HKCU "$UninstKeyPath" "URLInfoAbout" "${PRODUCT_URL}"
  WriteRegStr HKCU "$UninstKeyPath" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "$UninstKeyPath" "DisplayIcon" "$INSTDIR\${MAIN_EXE},0"
  WriteRegStr HKCU "$UninstKeyPath" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "$UninstKeyPath" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "$UninstKeyPath" "NoModify" 1
  WriteRegDWORD HKCU "$UninstKeyPath" "NoRepair" 1
  WriteRegDWORD HKCU "$UninstKeyPath" "EstimatedSize" "$0"
SectionEnd

Section "$(SEC_PATH_NAME)" SecPath
  ${If} $NoPathFlag != "1"
    Call AddInstDirToUserPath
    StrCpy $PathAddedFlag "1"
    WriteRegDWORD HKCU "$AppRegKeyPath" "AddedToPath" 1
  ${EndIf}
SectionEnd

Section /o "$(SEC_AUTOSTART_NAME)" SecAutostart
  ${If} $NoAutostartFlag != "1"
  ${AndIf} $RegSuffix == ""
    ; Matches maneki-platform-win HKCU\...\Run\Maneki REG_SZ format: "<exe>"
    ReadRegStr $R0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Maneki"
    ${If} $R0 == ""
    ${OrIf} $R0 == '"$INSTDIR\${MAIN_EXE}"'
      WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Maneki" '"$INSTDIR\${MAIN_EXE}"'
    ${EndIf}
  ${EndIf}
SectionEnd

; Component descriptions
!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecCore} "$(SEC_CORE_DESC)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecPath} "$(SEC_PATH_DESC)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecAutostart} "$(SEC_AUTOSTART_DESC)"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; -----------------------------------------------------------------------------
; Installer Initialization (after Sections so ${SecPath}/${SecAutostart} exist)
; -----------------------------------------------------------------------------
Function .onInit
  ${IfNot} ${RunningX64}
    IfSilent +2
      MessageBox MB_ICONSTOP "$(ERR_X64_ONLY)"
    SetErrorLevel 1
    Quit
  ${EndIf}

  StrCpy $AppDataDir "$APPDATA\com.manekipet.desktop"
  StrCpy $AppDataOverridden "0"
  StrCpy $RegSuffix ""
  StrCpy $PortOverride ""
  StrCpy $NoPathFlag "0"
  StrCpy $NoShortcutsFlag "0"
  StrCpy $NoAutostartFlag "0"
  StrCpy $NeedRestartAfterUpgrade "0"
  StrCpy $PathAddedFlag "0"

  ; Parse optional switches
  ${GetParameters} $R0

  ClearErrors
  ${GetOptions} $R0 "/APPDATA=" $R1
  ${IfNot} ${Errors}
  ${AndIf} $R1 != ""
    StrCpy $AppDataDir "$R1"
    StrCpy $AppDataOverridden "1"
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/REG_SUFFIX=" $R1
  ${IfNot} ${Errors}
  ${AndIf} $R1 != ""
    StrCpy $RegSuffix "$R1"
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/PORT=" $R1
  ${IfNot} ${Errors}
  ${AndIf} $R1 != ""
    StrCpy $PortOverride "$R1"
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/NO_PATH" $R1
  ${IfNot} ${Errors}
    StrCpy $NoPathFlag "1"
    SectionSetFlags ${SecPath} 0
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/NO_SHORTCUTS" $R1
  ${IfNot} ${Errors}
    StrCpy $NoShortcutsFlag "1"
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/NO_AUTOSTART" $R1
  ${IfNot} ${Errors}
    StrCpy $NoAutostartFlag "1"
    SectionSetFlags ${SecAutostart} 0
  ${EndIf}

  StrCpy $RuntimeDir "$AppDataDir\runtime"
  StrCpy $UninstKeyPath "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCT_NAME}$RegSuffix"
  StrCpy $AppRegKeyPath "Software\${PRODUCT_NAME}$RegSuffix"

  ; Read previous installation directory if present (for seamless upgrades)
  ReadRegStr $PrevInstDir HKCU "$AppRegKeyPath" "InstallDir"
  ${If} $PrevInstDir == ""
    ReadRegStr $PrevInstDir HKCU "Software\Maneki Pet\Maneki" ""
  ${EndIf}
FunctionEnd

; -----------------------------------------------------------------------------
; Uninstaller
; -----------------------------------------------------------------------------
Function un.onInit
  StrCpy $AppDataDir "$APPDATA\com.manekipet.desktop"
  StrCpy $AppDataOverridden "0"
  StrCpy $RegSuffix ""
  StrCpy $PortOverride ""
  StrCpy $NoPathFlag "0"
  StrCpy $NoShortcutsFlag "0"

  ${GetParameters} $R0

  ClearErrors
  ${GetOptions} $R0 "/APPDATA=" $R1
  ${IfNot} ${Errors}
  ${AndIf} $R1 != ""
    StrCpy $AppDataDir "$R1"
    StrCpy $AppDataOverridden "1"
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/REG_SUFFIX=" $R1
  ${IfNot} ${Errors}
  ${AndIf} $R1 != ""
    StrCpy $RegSuffix "$R1"
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/PORT=" $R1
  ${IfNot} ${Errors}
  ${AndIf} $R1 != ""
    StrCpy $PortOverride "$R1"
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/NO_PATH" $R1
  ${IfNot} ${Errors}
    StrCpy $NoPathFlag "1"
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/NO_SHORTCUTS" $R1
  ${IfNot} ${Errors}
    StrCpy $NoShortcutsFlag "1"
  ${EndIf}

  StrCpy $RuntimeDir "$AppDataDir\runtime"
  StrCpy $UninstKeyPath "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCT_NAME}$RegSuffix"
  StrCpy $AppRegKeyPath "Software\${PRODUCT_NAME}$RegSuffix"
FunctionEnd

Function un.CheckTargetLocked
  Push $0
  Push $1
  StrCpy $R9 "0"

  !insertmacro CheckExeLocked "$INSTDIR" "${MAIN_EXE}" $1
  ${If} $1 == "1"
    StrCpy $R9 "1"
  ${EndIf}

  ${If} $R9 == "0"
    !insertmacro CheckExeLocked "$INSTDIR" "${RUNTIME_EXE}" $1
    ${If} $1 == "1"
      StrCpy $R9 "1"
    ${EndIf}
  ${EndIf}

  Pop $1
  Pop $0
FunctionEnd

Section "Uninstall"
  ; 1. Detect running instance -> calm prompt + graceful stop (never force-kill)
  Call un.CheckTargetLocked
  ${If} $R9 == "1"
    IfSilent +4
      MessageBox MB_OKCANCEL|MB_ICONINFORMATION "$(PROMPT_RUNNING_UNINSTALL)" IDOK +3
      SetErrorLevel 32
      Quit

    !insertmacro CheckExeLocked "$INSTDIR" "${MAIN_EXE}" $R1
    ${If} $R1 == "1"
      ${If} $AppDataOverridden == "1"
        nsExec::ExecToStack '"$INSTDIR\${MAIN_EXE}" --close-view --config-dir "$RuntimeDir"'
      ${Else}
        nsExec::ExecToStack '"$INSTDIR\${MAIN_EXE}" --close-view'
      ${EndIf}
      Pop $R2
      Pop $R3
    ${EndIf}

    ${If} ${FileExists} "$INSTDIR\${CLI_EXE}"
      ${If} $PortOverride != ""
        nsExec::ExecToStack '"$INSTDIR\${CLI_EXE}" graceful-stop --config-dir "$RuntimeDir" --port $PortOverride --timeout-ms 5000'
      ${Else}
        nsExec::ExecToStack '"$INSTDIR\${CLI_EXE}" graceful-stop --config-dir "$RuntimeDir" --timeout-ms 5000'
      ${EndIf}
      Pop $R2
      Pop $R3
    ${EndIf}

    StrCpy $R4 0
    ${DoWhile} $R4 < 20
      Call un.CheckTargetLocked
      ${If} $R9 == "0"
        ${Break}
      ${EndIf}
      Sleep 250
      IntOp $R4 $R4 + 1
    ${Loop}

    Call un.CheckTargetLocked
    ${If} $R9 == "1"
      IfSilent +2
        MessageBox MB_ICONSTOP "$(ERR_STILL_LOCKED)"
      SetErrorLevel 32
      Quit
    ${EndIf}
  ${EndIf}

  ; 2. Unregister installation.json & owned HKCU autostart entry (preserves %APPDATA% DB/clients/prefs!)
  ${If} ${FileExists} "$INSTDIR\${MAIN_EXE}"
    ${If} $AppDataOverridden == "1"
      nsExec::ExecToStack '"$INSTDIR\${MAIN_EXE}" --assistant unregister --config-dir "$RuntimeDir"'
    ${Else}
      nsExec::ExecToStack '"$INSTDIR\${MAIN_EXE}" --assistant unregister'
    ${EndIf}
    Pop $R0
    Pop $R1
  ${EndIf}

  ; 3. Safely remove $INSTDIR from user PATH (only if present; never truncates >1024-char PATH)
  ${If} $NoPathFlag != "1"
    Call un.RemoveInstDirFromUserPath
  ${EndIf}

  ; 4. Remove Start Menu & Desktop shortcuts
  ${If} $NoShortcutsFlag != "1"
    Delete "$DESKTOP\Maneki.lnk"
    Delete "$SMPROGRAMS\Maneki\Maneki.lnk"
    Delete "$SMPROGRAMS\Maneki\$(SHORTCUT_UNINSTALL).lnk"
    RMDir "$SMPROGRAMS\Maneki"
  ${EndIf}

  ; 5. Remove installed program files & assets (explicitly preserves $AppDataDir user data!)
  Delete "$INSTDIR\${MAIN_EXE}"
  Delete "$INSTDIR\${RUNTIME_EXE}"
  Delete "$INSTDIR\${CLI_EXE}"
  Delete "$INSTDIR\${CLI_SHIM}"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\uninstall.exe"

  RMDir /r "$INSTDIR\vp9"
  RMDir /r "$INSTDIR\variants"
  RMDir /r "$INSTDIR\packs"
  RMDir /r "$INSTDIR\notices"
  RMDir "$INSTDIR"

  ; 6. Remove registry keys owned by this installation
  DeleteRegKey HKCU "$UninstKeyPath"
  DeleteRegKey HKCU "$AppRegKeyPath"
SectionEnd
