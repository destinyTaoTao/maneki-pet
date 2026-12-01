import { startRuntime } from "../../dist/runtime.js";

if (!process.send) throw new Error("This fixture requires a parent test process");
process.once("disconnect", () => process.exit(1));
// 父进程仅在认领事务已经提交、投递结果尚未写回时终止本测试子进程。
const runtime = await startRuntime({
  configDir: process.argv[2],
  port: 0,
  notifier: {
    async notify(input) {
      process.send({ receipt, delivery: input });
      await new Promise(() => {});
    },
  },
});
const receipt = runtime.assistant.createAgentReminder("crash-fixture", {
  requestId: "interrupted", afterSeconds: 1, message: "重启后投递",
});
