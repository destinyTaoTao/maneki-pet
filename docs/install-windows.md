# Maneki Windows 安装

Maneki 在 Windows 10/11 x64 上使用 WebView2。安装器提供桌宠与本机 Runtime，首次从开始菜单打开 Maneki 后，可用托盘打开守夜面板。

1. 升级前，通过旧版托盘退出助理，确认后台停止，再备份 `%APPDATA%\com.manekipet.desktop\runtime`。备份包含本机凭证。安装器会拒绝覆盖仍在运行的版本。
2. 运行本包内的安装器。桌宠与 Runtime 随安装器一起升级。安装器按当前用户安装，系统安全提示由用户处理。
3. 打开小招，试输入「待办：买牛奶」或「半小时后提醒我休息」。关闭桌宠视图后，后台继续调度已保存的提醒。

## dsh 观察插件

在受支持的 dsh 环境中，使用安装包附带的插件 tgz。将下列路径替换成实际文件，重启对应的 dsh profile。

```powershell
dsh plugin --profile web add 'C:\Downloads\Maneki\maneki-pet-dsh-plugin-0.4.0.tgz'
```

在 dsh 执行 `/maneki pair` 并核对原生确认框，再执行 `/maneki connect`。用 `/maneki assistant` 可打开守夜看板。其余宿主通过 Maneki 源码仓库 README 中的统一 CLI 和 MCP 接入。

## 校验与卸载

按安装包内的 `release.json` 和 `SHA256SUMS.txt` 核对版本及文件完整性。卸载前通过托盘退出助理。若需保留提醒、待办和授权，卸载时保留应用数据。
