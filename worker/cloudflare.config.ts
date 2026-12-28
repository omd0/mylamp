import { defineConfig } from 'cf/config';

export default defineConfig({
  accountId: '56fd460b05d97bd5106046efacb91a4c',
  worker: {
    name: 'mylamp',
    entrypoint: './src/index.js',
    compatibilityDate: '2026-12-26',
    domains: ['mylamp.omd0.dev'],
    assets: {
      runWorkerFirst: ['/api/*'],
    },
    observability: {
      enabled: true,
      traces: {
        enabled: true,
      },
    },
  },
});
