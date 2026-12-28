import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { viteSingleFile } from 'vite-plugin-singlefile';

export default defineConfig({
  base: './',
  plugins: [svelte(), viteSingleFile()],
  server: {
    host: '127.0.0.1',
    proxy: {
      '/athan': {
        target: 'https://api.athan.omd0.dev',
        changeOrigin: true,
        rewrite: path => path.replace(/^\/athan/, '')
      }
    }
  },
  preview: { host: '127.0.0.1' },
  build: { outDir: 'dist/site', target: 'es2022' }
});
