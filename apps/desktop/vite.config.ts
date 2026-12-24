import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  define: { __THUMINAL_TEST__: JSON.stringify(Boolean(process.env.THUMINAL_EDITION)) },
  clearScreen: false,
  server: { port: 1430, strictPort: true },
  build: { target: "safari16" },
});
