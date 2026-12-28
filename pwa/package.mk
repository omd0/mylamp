# Paths are relative to pwa/. Keep this list in sync with firmware/rust/build.rs.
PWA_FILES := index.html sw.js manifest.webmanifest lamp-192.png lamp-512.png
override PWA_LIMIT := 1000000
PWA_OUTPUT := dist/mylamp-ui.tar
