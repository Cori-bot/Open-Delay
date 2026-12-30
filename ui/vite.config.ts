import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
export default defineConfig({ plugins: [react()], clearScreen: false, server: { port: 5173, strictPort: true }, build: {
  target: 'es2022',
  rollupOptions: {
    output: {
      manualChunks(id) {
        const path = id.replaceAll('\\', '/');
        if (/\/node_modules\/(?:motion|motion-dom|motion-utils|framer-motion)(?:\/|$)/.test(path)) return 'motion';
        if (path.includes('/node_modules/@base-ui/react/') || path.includes('/node_modules/.pnpm/@base-ui+react@')) return 'base-ui';
      },
    },
  },
} });
