//! Two alternating sectors; a torn write must not supersede the older valid snapshot.
use crate::Settings;

pub type Record = [u8; 236];
const MAGIC_V1: &[u8; 4] = b"SET1";
const MAGIC_V2: &[u8; 4] = b"SET2";
const MAGIC_V3: &[u8; 4] = b"SET3";

#[must_use]
pub fn encode(generation: u64, settings: &Settings) -> Record {
    let mut record = [0; 236];
    record[..4].copy_from_slice(MAGIC_V3);
    record[4..12].copy_from_slice(&generation.to_le_bytes());
    record[12..232].copy_from_slice(&settings.encode_v3());
    let checksum = crc32fast::hash(&record[..232]);
    record[232..].copy_from_slice(&checksum.to_le_bytes());
    record
}

fn decode(record: &Record) -> Option<(u64, Settings)> {
    if &record[..4] == MAGIC_V3 {
        if record[232..] != crc32fast::hash(&record[..232]).to_le_bytes() {
            return None;
        }
        let generation = u64::from_le_bytes(record[4..12].try_into().ok()?);
        let settings = Settings::decode_v3(record[12..232].try_into().ok()?)?;
        return Some((generation, settings));
    }
    if &record[..4] == MAGIC_V2 {
        if record[208..212] != crc32fast::hash(&record[..208]).to_le_bytes() {
            return None;
        }
        let generation = u64::from_le_bytes(record[4..12].try_into().ok()?);
        let settings = Settings::decode_v2(record[12..208].try_into().ok()?)?;
        return Some((generation, settings));
    }
    if &record[..4] == MAGIC_V1 {
        if record[204..208] != crc32fast::hash(&record[..204]).to_le_bytes() {
            return None;
        }
        let generation = u64::from_le_bytes(record[4..12].try_into().ok()?);
        let settings = Settings::decode(record[12..204].try_into().ok()?)?;
        return Some((generation, settings));
    }
    None
}

/// Return the newest valid snapshot and the index safe to erase next.
#[must_use]
pub fn recover(records: &[Record; 2]) -> (Settings, u64, usize) {
    records
        .iter()
        .enumerate()
        .filter_map(|(slot, record)| {
            let (generation, settings) = decode(record)?;
            Some((settings, generation, 1 - slot))
        })
        .max_by_key(|(_, generation, _)| *generation)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_updates_keep_the_previous_snapshot() -> Result<(), &'static str> {
        let blank = Settings::default();
        let (saved, _) = blank
            .command("S1 12:00:00 10:00-13:00,50,50")
            .ok_or("valid schedule rejected")?;
        let old = encode(1, &saved);
        let new = encode(2, &blank);
        for length in 0..new.len() {
            let mut partial = [0xff; 236];
            partial[..length].copy_from_slice(&new[..length]);
            assert!(recover(&[old, partial]) == (saved, 1, 1));
        }
        assert!(recover(&[old, new]) == (blank, 2, 0));
        assert!(recover(&[encode(3, &saved), new]) == (saved, 3, 1));
        Ok(())
    }
}
