//! Minimal zero-dependency SSD1306 72×40 OLED driver for the purple ESP32-C3 OLED board.
//! Pins: SDA = GPIO5, SCL = GPIO6, I2C address = 0x3C, column offset = 28.

use core::fmt::Write as _;
use esp_hal::{
    Blocking,
    i2c::master::{Config as I2cConfig, I2c},
    peripherals::{GPIO5, GPIO6, I2C0},
    time::Rate,
};

const ADDR: u8 = 0x3C;
const WIDTH: usize = 72;
const PAGES: usize = 5; // 40 pixels / 8
const COL_OFFSET: u8 = 28;

pub struct Oled<'d> {
    i2c: I2c<'d, Blocking>,
}

impl<'d> Oled<'d> {
    pub fn new(i2c0: I2C0<'d>, sda: GPIO5<'d>, scl: GPIO6<'d>) -> Option<Self> {
        let cfg = I2cConfig::default().with_frequency(Rate::from_khz(400));
        let i2c = I2c::new(i2c0, cfg).ok()?.with_sda(sda).with_scl(scl);
        let mut oled = Self { i2c };
        oled.init().ok()?;
        let _ = oled.clear();
        Some(oled)
    }

    fn cmd(&mut self, c: u8) -> Result<(), ()> {
        self.i2c.write(ADDR, &[0x00, c]).map_err(|_| ())
    }

    fn init(&mut self) -> Result<(), ()> {
        const INIT: [u8; 25] = [
            0xAE, // Display off
            0xD5, 0x80, // Clock divide
            0xA8, 0x27, // Multiplex ratio = 39 (40 rows)
            0xD3, 0x00, // Display offset = 0
            0x40, // Start line = 0
            0x8D, 0x14, // Charge pump ON
            0x20, 0x02, // Page addressing mode
            0xA1, // Segment remap
            0xC8, // COM scan dec
            0xDA, 0x12, // COM pins
            0x81, 0xAF, // Contrast
            0xAD, 0x30, // Internal IREF (72x40 panels)
            0xD9, 0x22, // Pre-charge
            0xDB, 0x20, // VCOMH
            0xA4, // Resume RAM
        ];
        for c in INIT {
            self.cmd(c)?;
        }
        self.cmd(0xA6)?; // Normal (non-inverted)
        self.cmd(0xAF) // Display ON
    }

    pub fn clear(&mut self) -> Result<(), ()> {
        let zeros = [0_u8; WIDTH];
        for page in 0..PAGES {
            self.set_cursor(page, 0)?;
            self.write_data(&zeros)?;
        }
        Ok(())
    }

    /// Turn display completely off so it emits no light in a dark room.
    pub fn sleep(&mut self) {
        let _ = self.clear();
        let _ = self.cmd(0xAE);
    }

    /// Display the IPv4 address briefly on the 72×40 screen (wraps across 2 clean lines).
    pub fn show_ip(&mut self, ip: [u8; 4], is_ap: bool) {
        let _ = self.cmd(0xAF);
        let _ = self.clear();

        let title = if is_ap { "AP SETUP" } else { "WIFI IP" };
        self.draw_line(0, title);

        let mut line1 = TinyBuf::<16>::new();
        let _ = write!(line1, "{}.{}.", ip[0], ip[1]);
        self.draw_line(2, line1.as_str());

        let mut line2 = TinyBuf::<16>::new();
        let _ = write!(line2, "{}.{}", ip[2], ip[3]);
        self.draw_line(3, line2.as_str());
    }

    fn set_cursor(&mut self, page: usize, col: u8) -> Result<(), ()> {
        let x = COL_OFFSET + col;
        let page_byte = u8::try_from(page).map_err(|_| ())?;
        self.cmd(0xB0 | page_byte)?;
        self.cmd(x & 0x0F)?;
        self.cmd(0x10 | (x >> 4))
    }

    fn write_data(&mut self, bytes: &[u8]) -> Result<(), ()> {
        let mut buf = [0_u8; WIDTH + 1];
        let take = bytes.len().min(WIDTH);
        buf[0] = 0x40;
        buf[1..=take].copy_from_slice(&bytes[..take]);
        self.i2c.write(ADDR, &buf[..=take]).map_err(|_| ())
    }

    fn draw_line(&mut self, page: usize, text: &str) {
        if page >= PAGES {
            return;
        }
        let mut col = 0_u8;
        let _ = self.set_cursor(page, 0);
        for ch in text.bytes() {
            if usize::from(col) + 6 > WIDTH {
                break;
            }
            let glyph = glyph_5x7(ch);
            let mut out = [0_u8; 6];
            out[..5].copy_from_slice(&glyph);
            let _ = self.write_data(&out);
            col += 6;
        }
    }
}

fn glyph_5x7(ch: u8) -> [u8; 5] {
    match ch.to_ascii_uppercase() {
        b'0' => [0x3E, 0x51, 0x49, 0x45, 0x3E],
        b'1' => [0x00, 0x42, 0x7F, 0x40, 0x00],
        b'2' => [0x42, 0x61, 0x51, 0x49, 0x46],
        b'3' => [0x21, 0x41, 0x45, 0x4B, 0x31],
        b'4' => [0x18, 0x14, 0x12, 0x7F, 0x10],
        b'5' => [0x27, 0x45, 0x45, 0x45, 0x39],
        b'6' => [0x3C, 0x4A, 0x49, 0x49, 0x30],
        b'7' => [0x01, 0x71, 0x09, 0x05, 0x03],
        b'8' => [0x36, 0x49, 0x49, 0x49, 0x36],
        b'9' => [0x06, 0x49, 0x49, 0x29, 0x1E],
        b'.' => [0x00, 0x60, 0x60, 0x00, 0x00],
        b'A' => [0x7E, 0x11, 0x11, 0x11, 0x7E],
        b'E' => [0x7F, 0x49, 0x49, 0x49, 0x41],
        b'F' => [0x7F, 0x09, 0x09, 0x09, 0x01],
        b'I' => [0x00, 0x41, 0x7F, 0x41, 0x00],
        b'P' => [0x7F, 0x09, 0x09, 0x09, 0x06],
        b'S' => [0x46, 0x49, 0x49, 0x49, 0x31],
        b'T' => [0x01, 0x01, 0x7F, 0x01, 0x01],
        b'U' => [0x3F, 0x40, 0x40, 0x40, 0x3F],
        b'W' => [0x3F, 0x40, 0x38, 0x40, 0x3F],
        _ => [0x00, 0x00, 0x00, 0x00, 0x00],
    }
}

struct TinyBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> TinyBuf<N> {
    const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> core::fmt::Write for TinyBuf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        let take = bytes.len().min(N.saturating_sub(self.len));
        self.buf[self.len..self.len + take].copy_from_slice(&bytes[..take]);
        self.len += take;
        Ok(())
    }
}
