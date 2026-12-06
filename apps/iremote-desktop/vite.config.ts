import { readFileSync } from "node:fs";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

const pkg = JSON.parse(
  readFileSync(new URL("./package.json", import.meta.url), "utf-8"),
) as { version: string };

export default defineConfig(({ mode }) => {
  const isHost = mode === "host";
  const htmlTitle = isHost ? "iShine" : "iRemote";
  return {
    plugins: [
      react(),
      tailwindcss(),
      {
        name: "html-role-title",
        transformIndexHtml(html) {
          return html.replace(/<title>.*?<\/title>/, `<title>${htmlTitle}</title>`);
        },
      },
    ],
    define: {
      __APP_ROLE__: JSON.stringify(isHost ? "host" : "client"),
      __APP_VERSION__: JSON.stringify(pkg.version),
    },
    clearScreen: false,
    server: {
      port: 1420,
      strictPort: true,
      watch: {
        ignored: ["**/src-tauri/**", "**/src-host-tauri/**"],
      },
    },
    build: {
      target: "es2022",
      outDir: isHost ? "dist-host" : "dist-client",
      emptyOutDir: true,
    },
  };
});
