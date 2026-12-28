# MyLamp Schedule PWA

Manage MyLamp's daily light schedule over HTTP/Wi-Fi. Wi-Fi AP setup is separate and lives in [`../setup/`](../setup/).

## HTTP API

The app sends same-origin JSON requests to the lamp:

- `POST /api/schedule` — `{ clock, intervals }` (replaces the saved schedule, including when empty, and syncs the clock).
- `POST /api/clock` — `{ clock }` (syncs the clock without overwriting the saved schedule).

Only the schedule draft is backed up in `localStorage`. Note that `firmware/rust/` does not yet expose the HTTP server for these endpoints.

## Svelte 5 + Vite

Use Node 22.12+ and npm (tested on Node 22.23). From `pwa/`, run `npm ci` once, then `npm run dev` for local development with live updates. Edit `src/App.svelte`, `src/schedule.js` and `src/style.css`. Development skips service worker registration. Run `npm run check` and `npm run build`, then `npm run preview` to test the production worker. Serve only `dist/site/`, never the source tree or workspace.

## Standalone artifact

Run `make -C pwa package` from the repository root with GNU Make and GNU tar. `package.mk` specifies the public files and output (`pwa/dist/mylamp-ui.tar`). Supply it to the Rust build via `MYLAMP_UI` with `--features web`. The 1,000,000-byte limit includes USTAR headers and padding. Publish only successful builds; a failed build does not replace the previous artifact. The single `index.html` contains the UI styles and application logic. The worker, manifest and two icons are separate installation/offline assets. For hosting, serve only those five public assets from the archive at one origin.

Increment `version` in `public/sw.js` when changing cached files. The service worker caches only the compiled UI, manifest, and icons, never `/api/*` requests.
