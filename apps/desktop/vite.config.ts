import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";
import { emitBuiltinAssets } from "./scripts/lib/builtin-packs.mjs";

export default defineConfig({
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  build: {
    copyPublicDir: false,
    target: "es2022",
  },
  plugins: [{
    name: "maneki-builtin-animals",
    apply: "build",
    buildStart() {
      emitBuiltinAssets(fileURLToPath(new URL("./public/packs", import.meta.url)), (fileName, source) => {
        this.emitFile({ type: "asset", fileName, source });
      });
    },
  }],
});
