//! Validate the standalone UI artifact on the host, never unpack paths from it.
#[cfg(feature = "web")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{env, fs, io::Read, path::PathBuf};

    const LIMIT: u64 = 1_000_000;
    const REQUIRED: [&str; 5] = [
        "index.html",
        "sw.js",
        "manifest.webmanifest",
        "lamp-192.png",
        "lamp-512.png",
    ];

    println!("cargo:rerun-if-env-changed=MYLAMP_UI");
    let input = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(env::var("MYLAMP_UI").map_err(|_| "MYLAMP_UI must name the UI tar archive")?)
        .canonicalize()?;
    println!("cargo:rerun-if-changed={}", input.display());
    let mut bytes = Vec::new();
    fs::File::open(input)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(format!("UI bundle exceeds the {LIMIT}-byte limit").into());
    }

    let out = PathBuf::from(env::var("OUT_DIR")?);
    let mut found = [false; REQUIRED.len()];
    let mut archive = tar::Archive::new(bytes.as_slice());
    for entry in archive.entries()?.raw(true) {
        let mut entry = entry?;
        let name = entry.path_bytes();
        let index = REQUIRED
            .iter()
            .position(|item| item.as_bytes() == name.as_ref())
            .ok_or_else(|| format!("unexpected UI archive path: {name:?}"))?;
        if found[index] {
            return Err(format!("duplicate UI asset: {}", REQUIRED[index]).into());
        }
        found[index] = true;

        if !entry.header().entry_type().is_file() || entry.size() == 0 {
            return Err(format!(
                "UI asset {} must be a nonempty regular file",
                REQUIRED[index]
            )
            .into());
        }
        let mut data = Vec::new();
        entry.read_to_end(&mut data)?;
        if u64::try_from(data.len())? != entry.size() {
            return Err(format!("truncated UI asset: {}", REQUIRED[index]).into());
        }
        fs::write(out.join(REQUIRED[index]), data)?;
    }
    let missing: Vec<_> = REQUIRED
        .iter()
        .enumerate()
        .filter_map(|(index, name)| (!found[index]).then_some(*name))
        .collect();
    if !missing.is_empty() {
        return Err(format!("missing UI assets: {missing:?}").into());
    }
    Ok(())
}

#[cfg(not(feature = "web"))]
fn main() {}
