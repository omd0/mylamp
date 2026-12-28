//! Flash-backed responses for the future HTTP server.
macro_rules! asset {
    ($name:literal, $mime:literal) => {
        (
            concat!("/", $name),
            $mime,
            include_bytes!(concat!(env!("OUT_DIR"), "/", $name)).as_slice(),
        )
    };
}

pub(super) static FILES: &[(&str, &str, &[u8])] = &[
    asset!("index.html", "text/html; charset=utf-8"),
    asset!("sw.js", "text/javascript; charset=utf-8"),
    asset!("manifest.webmanifest", "application/manifest+json"),
    asset!("lamp-192.png", "image/png"),
    asset!("lamp-512.png", "image/png"),
];
