import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "electron-vite";
import type { Plugin } from "vite";
import fs from "node:fs";
import path from "node:path";

// AIDE_DESKTOP_OUT builds somewhere other than out/ (tests building side by side).
const out = process.env.AIDE_DESKTOP_OUT || path.join(import.meta.dirname, "out");

// KaTeX's style sheet names each font in three formats; Chromium takes the first, WOFF2, so the others are not shipped.
const katexWoff2: Plugin = {
  name: "aide-katex-woff2",
  enforce: "pre",
  transform: (css, id) => (id.endsWith("katex.min.css") ? css.replace(/,url\([^)]*\) format\("(?:woff|truetype)"\)/g, "") : undefined),
};

export default defineConfig({
  main: {
    // Everything bundled: the packaged app ships no node_modules.
    build: { externalizeDeps: false, outDir: path.join(out, "main") },
    // Where updates come from, baked in for test builds only (main/updater.ts).
    define: {
      __AIDE_RELEASE_VERSION__: JSON.stringify(process.env.VERSION ?? ""),
      __AIDE_UPDATE_FEED__: JSON.stringify(process.env.AIDE_UPDATE_FEED ?? ""),
      // The release key, which signs the Windows app's feed; test builds bring their own.
      __AIDE_RELEASE_PUBKEY__: JSON.stringify(fs.readFileSync(process.env.AIDE_RELEASE_PUBKEY_FILE || path.join(import.meta.dirname, "../../scripts/release-pubkey.pem"), "utf8")),
      __AIDE_TEST_DATA_DIR__: JSON.stringify(process.env.AIDE_TEST_DATA_DIR ?? ""),
    },
  },
  preload: {
    // A sandboxed preload must be CommonJS.
    build: { outDir: path.join(out, "preload"), rollupOptions: { output: { format: "cjs", entryFileNames: "[name].cjs" } } },
  },
  renderer: {
    plugins: [react(), tailwindcss(), katexWoff2],
    // The code highlighter's worker loads each language when first shown: an ES module worker, which can split.
    worker: { format: "es" },
    // One React: @aide/ui's own node_modules may link another copy (the
    // aide-cloud workspace installs the package too).
    resolve: { dedupe: ["react", "react-dom"] },
    build: { outDir: path.join(out, "renderer"), rollupOptions: { input: ["index", "window"].map((n) => path.join(import.meta.dirname, `src/renderer/${n}.html`)) } },
  },
});
