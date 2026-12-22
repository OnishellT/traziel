import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react()],
  // Config explícita: evita que Vite busque PostCSS en las carpetas superiores.
  css: { postcss: {} },
});
