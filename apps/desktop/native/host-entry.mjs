// 仅由 maneki-desktop.exe 以继承管道启动。显示端关闭后不再持有界面状态或读写管道。
import { join } from "node:path";
import { attachNativeDesktop, lineLimit, readCommands } from "./host.mjs";
import { startRuntime } from "../../../packages/runtime/src/runtime.ts";

const trial = process.argv[2] === "--native-trial";
const port = trial ? 18110 : 18100;
const configDir = join(process.env.APPDATA, trial ? "com.manekipet.desktop.trial" : "com.manekipet.desktop", "runtime");
const originAllowlist = ["http://tauri.localhost"];

async function main() {
  let server;
  try {
    server = await startRuntime({
      configDir, port, originAllowlist, log:()=>{},
      onShutdownError:()=>{process.exitCode=1;},
    });
  } catch (error) {
    if (error?.name !== "LockBusyError") throw error;
  }
  let desktop, ended=false;
  function close() {
    if (ended) return;
    ended=true;
    desktop?.close();
    desktop=undefined;
    process.stdin.destroy();
    process.stdout.end();
  }
  function send(message) {
    if (ended) return;
    const body=JSON.stringify(message)+"\n";
    if (Buffer.byteLength(body)>lineLimit || process.stdout.writableLength > 2*lineLimit) return close();
    process.stdout.write(body);
  }
  process.stdout.on("error",close);
  readCommands(process.stdin, data=>{
    if (!desktop) {
      if (data.action!=="init") return close();
      desktop=attachNativeDesktop({configDir,port,trial,send,legacy:trial ? undefined : data.legacy});
      return;
    }
    void desktop.input(data).catch(()=>send({kind:"warning"}));
  },close);
  if (server) {
    const stop = () => {
      close();
      void server.stop().catch(()=>{process.exitCode=1;});
    };
    process.once("SIGTERM",stop);
    process.once("SIGINT",stop);
  }
}

main().catch(()=>{process.exitCode=1;});
