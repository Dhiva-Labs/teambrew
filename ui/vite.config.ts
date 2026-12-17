import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

// The built UI is embedded in the crewline binary (crates/core/src/api/ui.rs).
export default defineConfig({
  plugins: [react()],
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    assetsInlineLimit: 0, // fonts and images stay files: the CSP allows 'self' only
    modulePreload: { polyfill: false },
    sourcemap: false,
  },
});
