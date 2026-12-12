import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

declare const process: {
  env: {
    WEBRIDGE_DEV_HOST?: string;
    WEBRIDGE_DEV_PORT?: string;
    WEBRIDGE_FRONTEND_DIST?: string;
  };
};

export default defineConfig({
  root: "src",
  plugins: [react()],
  server: {
    host: process.env.WEBRIDGE_DEV_HOST ?? "127.0.0.1",
    port: Number(process.env.WEBRIDGE_DEV_PORT ?? 1420),
    strictPort: true,
  },
  build: {
    outDir: process.env.WEBRIDGE_FRONTEND_DIST ?? "../dist",
    emptyOutDir: true,
  },
  test: {
    include: ["__tests__/**/*.test.{ts,tsx}"],
  },
});
