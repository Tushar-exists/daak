import path from "node:path"
import tailwindcss from "@tailwindcss/vite"
import react from "@vitejs/plugin-react"
import { defineConfig } from "vite"

const backend = process.env.DAAK_API ?? "http://127.0.0.1:8090"

export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: { alias: { "@": path.resolve(__dirname, "./src") } },
  build: {
    rollupOptions: {
      output: { manualChunks: { react: ["react", "react-dom", "react-router", "@tanstack/react-query"], radix: ["radix-ui"] } },
    },
  },
  server: {
    proxy: Object.fromEntries(["v1", "auth", "admin", "u", "o", "c"].map((p) => [`^/${p}/`, backend])),
  },
})
