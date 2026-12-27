// 此隐藏页只在已有 WebView2 数据、尚无原生偏好的首次启动时打开。
const saved = Object.create(null);
const names = ["selectedPack","desktopMotion","musicDance","lastHour","lastMorning","usageProviderOrder"];
for (const source of ["codex","claudeCode","antigravity","kimiCode","glm","deepseek","openrouter"]) {
  names.push(source+"UsageAlerts",source+"UsageAlerts.shown");
}
for (const name of names) {
  const key="maneki."+name;
  const value=localStorage.getItem(key);
  if (typeof value==="string" && value.length<=8192) saved[key]=value;
}
void window.__TAURI_INTERNALS__.invoke("import_view_settings",{saved});
