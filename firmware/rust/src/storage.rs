use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex};
use esp_bootloader_esp_idf::{
    ota::OtaImageState,
    ota_updater::OtaUpdater,
    partitions::{
        Error, FlashRegion, PARTITION_TABLE_MAX_LEN, PartitionType, read_partition_table,
    },
};
use esp_hal::{Blocking, flash::Flash};

/// Shared flash peripheral for settings persistence and wireless OTA updates.
pub static FLASH: Mutex<CriticalSectionRawMutex, Option<Flash<'static, Blocking>>> =
    Mutex::new(None);

/// Mark the running OTA image as valid if the bootloader left it pending verification.
pub fn confirm_ota(flash: &mut Flash<'_, Blocking>) {
    let mut pt_buf = [0_u8; PARTITION_TABLE_MAX_LEN];
    if let Ok(mut ota) = OtaUpdater::new(flash, &mut pt_buf)
        && matches!(ota.current_ota_state(), Ok(OtaImageState::PendingVerify))
    {
        let _ = ota.set_current_ota_state(OtaImageState::Valid);
    }
}

const SETTINGS_TYPE: PartitionType = PartitionType::Custom {
    raw_type: 0x40,
    raw_subtype: 0,
};
const SETTINGS_LABEL: &str = "settings";
const SETTINGS_OFFSET: u32 = 0x003f_0000;
const SETTINGS_SIZE: u32 = 0x10000;

const SECTOR_SIZE: u32 = 0x1000;

/// Finds and validates the dedicated settings partition.
pub fn open<'a, 'd>(flash: &'a mut Flash<'d, Blocking>) -> Result<FlashRegion<'a, 'd>, Error> {
    let mut table_bytes = [0; PARTITION_TABLE_MAX_LEN];
    let table = read_partition_table(flash, &mut table_bytes)?;
    let mut settings = None;

    for entry in table.iter() {
        if entry.label_as_str() == SETTINGS_LABEL {
            if settings.is_some()
                || entry.partition_type() != SETTINGS_TYPE
                || entry.offset() != SETTINGS_OFFSET
                || entry.len() != SETTINGS_SIZE
            {
                return Err(Error::Invalid);
            }
            settings = Some(entry);
        }
    }

    let settings = settings.ok_or(Error::Invalid)?;
    let settings_end = SETTINGS_OFFSET + SETTINGS_SIZE;
    for entry in table.iter() {
        if entry.label_as_str() != SETTINGS_LABEL
            && entry.offset() < settings_end
            && SETTINGS_OFFSET < entry.offset().saturating_add(entry.len())
        {
            return Err(Error::Invalid);
        }
    }

    settings.as_flash_region(flash)
}

use mylamp::{
    Settings,
    record::{self, Record},
};

fn latest(region: &mut FlashRegion<'_, '_>) -> Result<(Settings, u64, usize), Error> {
    let mut sectors: [Record; 2] = [[0; 236]; 2];
    region.read(0, &mut sectors[0])?;
    region.read(SECTOR_SIZE, &mut sectors[1])?;
    Ok(record::recover(&sectors))
}

pub fn load(region: &mut FlashRegion<'_, '_>) -> Result<Settings, Error> {
    Ok(latest(region)?.0)
}

pub fn save(region: &mut FlashRegion<'_, '_>, settings: &Settings) -> Result<(), Error> {
    let (current, generation, slot) = latest(region)?;
    if current == *settings {
        return Ok(());
    }
    let offset = [0, SECTOR_SIZE][slot];
    let next = generation.checked_add(1).ok_or(Error::InvalidState)?;
    let record = record::encode(next, settings);
    region.erase(offset, offset + SECTOR_SIZE)?;
    region.write(offset, &record)?;
    let mut check = [0; 236];
    region.read(offset, &mut check)?;
    if check != record {
        return Err(Error::StorageError);
    }
    Ok(())
}
