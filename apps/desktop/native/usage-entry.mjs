import { join } from "node:path";
import { createTransport } from "../../../packages/sdk/src/transport.ts";
import { readMenu } from "./usage.mjs";

// 短生命周期、固定读入口。只由原生窗口拉起，不开放通用命令或 URL 参数。
const send = row => process.stdout.write(JSON.stringify(row) + "\n");
try {
  const exchange = createTransport({
    baseUrl: "http://127.0.0.1:18100",
    tokenFile: join(process.env.APPDATA, "com.manekipet.desktop", "runtime", "assistant-client.json"),
    timeoutMs: 15_000,
  });
  if (!exchange.credential().scopes.includes("desktop")) throw new Error();
  await readMenu(exchange, process.argv[2] === "--refresh", send);
} catch {
  send({ pairingRequired: true });
}
