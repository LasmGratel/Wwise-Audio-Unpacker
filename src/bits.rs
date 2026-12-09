//! LSB-first bit reader/writer, the bit order Vorbis uses.

use anyhow::{Result, bail};

pub struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    pub fn read(&mut self, bits: u32) -> Result<u32> {
        debug_assert!(bits <= 32);
        let mut value = 0u32;
        for i in 0..bits {
            let Some(&byte) = self.data.get(self.bit_pos / 8) else {
                bail!("unexpected end of data while reading bits");
            };
            if byte & (1 << (self.bit_pos % 8)) != 0 {
                value |= 1 << i;
            }
            self.bit_pos += 1;
        }
        Ok(value)
    }

    pub fn bits_read(&self) -> usize {
        self.bit_pos
    }
}

#[derive(Default)]
pub struct BitWriter {
    data: Vec<u8>,
    bits_in_last: u32,
}

impl BitWriter {
    pub fn write(&mut self, value: u32, bits: u32) {
        for i in 0..bits {
            if self.bits_in_last == 0 {
                self.data.push(0);
            }
            if value & (1 << i) != 0 {
                *self.data.last_mut().unwrap() |= 1 << self.bits_in_last;
            }
            self.bits_in_last = (self.bits_in_last + 1) % 8;
        }
    }

    /// Writes a vorbis packet header: packet type followed by "vorbis".
    pub fn write_vorbis_header(&mut self, packet_type: u8) {
        self.write(packet_type.into(), 8);
        for &c in b"vorbis" {
            self.write(c.into(), 8);
        }
    }

    pub fn finish(self) -> Vec<u8> {
        self.data
    }
}

/// Number of bits needed to represent `v`.
pub fn ilog(v: u32) -> u32 {
    32 - v.leading_zeros()
}
