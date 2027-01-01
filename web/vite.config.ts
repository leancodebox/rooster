import path from "path"
import tailwindcss from "@tailwindcss/vite"
import react from "@vitejs/plugin-react"
import { defineConfig } from "vite"

// https://vite.dev/config/
export default defineConfig({
  plugins: [react(), tailwindcss()],
  build: {
    chunkSizeWarningLimit: 1000,
    outDir: "../webdist",
    emptyOutDir: true,
  },
  server: {
    proxy: {
      "/api": {
        target: process.env.ROOSTER_DEV_URL || "http://127.0.0.1:9090",
        changeOrigin: true,
        configure(proxy) {
          proxy.on("proxyReq", (outgoing, incoming) => {
            // Only translate same-origin requests from the local dev server.
            const { origin, host } = incoming.headers
            if (
              origin &&
              origin === `http://${host}` &&
              /^(localhost|127\.0\.0\.1)(:\d+)?$/.test(host ?? "")
            ) {
              outgoing.setHeader(
                "origin",
                `http://${outgoing.getHeader("host")}`
              )
            }
          })
        },
      },
    },
  },
  resolve: {
    alias: {
      "@": path.resolve(import.meta.dirname, "./src"),
    },
  },
})
