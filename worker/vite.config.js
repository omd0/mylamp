import { defineConfig } from 'vite';
import { cloudflare } from '@cloudflare/vite-plugin';

export default defineConfig({
  publicDir: '../pwa/dist/site',
  plugins: [cloudflare()],
});
