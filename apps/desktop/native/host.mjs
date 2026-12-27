import { join } from "node:path";
import { createTransport } from "../../../packages/sdk/src/transport.ts";
import { clientCredential, desktopCredential } from "../../../packages/runtime/src/desktop-credential.ts";
import { RELEASE_VERSION } from "../../../packages/runtime/src/release-version.ts";
import { subscribeRuntime } from "../src/runtime-client.ts";
import { createDesktop } from "../src/native/desktop.ts";
import { readMenu } from "./usage.mjs";
import { preferences } from "./storage.mjs";

export const lineLimit = 256 * 1024;
export function readCommands(stream, receive, closed) {
  let buffer = Buffer.alloc(0);
  let ended = false;
  const decoder = new TextDecoder("utf-8",{fatal:true});
  function close() {
    if (ended) return;
    ended = true;
    stream.off("data", read);
    buffer = Buffer.alloc(0);
    closed();
  }
  function read(chunk) {
    for (let start=0; start<chunk.length && !ended;) {
      const nl = chunk.indexOf(10, start);
      const end = nl < 0 ? chunk.length : nl;
      if (buffer.length + end - start > lineLimit) return close();
      const part = chunk.subarray(start,end);
      buffer = buffer.length ? Buffer.concat([buffer,part]) : part;
      if (nl < 0) return;
      let value;
      try { value = JSON.parse(decoder.decode(buffer)); } catch { /* 丢弃本行，不记录原文。 */ }
      buffer = Buffer.alloc(0);
      if (value && !Array.isArray(value) && typeof value==="object") receive(value);
      start = nl + 1;
    }
  }
  stream.once("end", close).once("error", close).once("close", close).on("data", read);
}

/** Windows 壳唯一一条桌面连接。只在显式操作后尝试新建助手授权。 */
export function attachNativeDesktop({configDir, port, trial, send, legacy}) {
  const pending = new Map();
  const baseUrl = "http://127.0.0.1:" + port;
  let serial = 0, generation = 0, active = 0;
  let stopped = false, ready = false, paired = false;
  let unsubscribe, retry, pairing, current, resolveReady;
  let local = Promise.resolve();
  function system(op,args={}) {
    if (stopped || pending.size >= 12) return Promise.reject(Error("busy"));
    const id = ++serial;
    return new Promise((resolve,reject)=>{
      const timeout = setTimeout(()=>{
        pending.delete(id);
        reject(Error("system timeout"));
      }, 20_000);
      pending.set(id, (ok,result)=>{
        clearTimeout(timeout);
        if (ok) resolve(result); else reject(Error("system unavailable"));
      });
      send({kind:"system",id,op,args});
    });
  }
  function exchange(method,path,body,options) {
    const transport = current;
    if (!transport) return Promise.reject(Error("not connected"));
    const run = () => {
      if (stopped || (transport !== current && method === "GET")) throw Error("stale");
      options?.signal?.throwIfAborted();
      return transport(method,path,body,options);
    };
    if (method!=="POST" || !/^\/v1\/usage\/(?:codex|antigravity)\/refresh$/.test(path)) return Promise.resolve().then(run);
    // 自动告急检查和菜单共用此队列。跨页面并发也不能让两个 CLI 同时达到峰值。
    const job = local.then(run);
    local = job.then(()=>{},()=>{});
    return job;
  }
  function reconnect() {
    if (stopped) return;
    clearTimeout(retry);
    retry = setTimeout(()=>void connect(false).catch(reconnect),3000);
  }
  async function connect(create) {
    if (stopped) return;
    clearTimeout(retry);
    const at = ++generation;
    let file = "assistant-client";
    try {
      await clientCredential(configDir,port,file,"desktop-assistant","desktop,assistant,settings,express,briefing",create);
    } catch (error) {
      if (create || stopped || at!==generation) throw error;
      file="desktop-client";
      await desktopCredential(configDir,port);
    }
    if (stopped || at!==generation) return;
    active=at;
    unsubscribe?.();
    resolveReady?.(false);
    ready = false;
    paired = file==="assistant-client";
    current = createTransport({tokenFile:join(configDir,file+".json"), baseUrl,timeoutMs:15_000});
    desktop.disconnected();
    const started = new Promise(resolve=>{
      const deadline = setTimeout(()=>resolve(false),6000);
      resolveReady = result=>{clearTimeout(deadline);resolve(result);};
    });
    unsubscribe=subscribeRuntime(port, async signal=>{
      const {ticket}=await exchange("POST","/v1/ws-ticket",undefined,{signal});
      if (typeof ticket!=="string" || !ticket) throw Error("no ticket");
      return ticket;
    }, desktop.event, connected=>{
      if (!connected && active===at) {
        ready=false;
        desktop.disconnected();
      }
    }, hello=>{
      void desktop.connected(hello,paired).then(()=>{
        if (active===at && !stopped) {
          ready=true;
          resolveReady?.(true);
        }
      }).catch(()=>{ if (active===at) reconnect(); });
    });
    if (!await started) throw Error("not ready");
  }
  async function canReadAssistant() {
    await boot;
    return !stopped && paired && ready;
  }
  async function pair() {
    await boot;
    if (stopped) throw Error("closed");
    if (paired && ready) return Promise.resolve();
    return pairing ??= connect(true).catch(error=>{
      if (!ready) reconnect();
      throw error;
    }).finally(()=>{pairing=undefined;});
  }
  const storage = preferences(configDir,legacy,()=>send({kind:"warning"}));
  const desktop = createDesktop({ storage, send, system, trial, version: RELEASE_VERSION,
    canReadAssistant, pair, exchange, readMenu, reconnect });
  const boot = connect(false).catch(reconnect);

  return {
    async input(data) {
      if (stopped) return;
      if (data.action === "result") {
        const finish = pending.get(data.id);
        pending.delete(data.id);
        finish?.(data.ok===true,data.value);
      } else if (data.action==="cycle") desktop.cycle();
      else await desktop.input(data);
    },
    close() {
      if (stopped) return;
      stopped=true;
      active=0;
      generation++;
      clearTimeout(retry);
      unsubscribe?.();
      resolveReady?.(false);
      desktop.dispose();
      for (const finish of pending.values()) finish(false);
      pending.clear();
      current=undefined;
    },
  };
}
