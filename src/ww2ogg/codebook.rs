//! Vorbis codebooks: rebuilding Wwise's packed codebooks into standard ones.

use anyhow::{Result, bail, ensure};

use crate::bits::{BitReader, BitWriter, ilog};

/// A packed codebook library (`packed_codebooks*.bin`).
///
/// Layout: codebook data, then a table of u32 LE offsets, then the u32 LE
/// offset of that table as the last 4 bytes.
pub struct CodebookLibrary {
    data: &'static [u8],
    offsets: Vec<usize>,
}

impl CodebookLibrary {
    pub fn new(file: &'static [u8]) -> Self {
        let le32 = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let table = le32(file.len() - 4);
        let offsets = (table..file.len()).step_by(4).map(le32).collect();
        Self {
            data: &file[..table],
            offsets,
        }
    }

    fn get(&self, id: u32) -> Option<&'static [u8]> {
        let id = id as usize;
        if id + 1 >= self.offsets.len() {
            return None;
        }
        self.data.get(self.offsets[id]..self.offsets[id + 1])
    }

    /// Writes codebook `id` from the library as a standard Vorbis codebook.
    pub fn rebuild(&self, id: u32, out: &mut BitWriter) -> Result<()> {
        let Some(packed) = self.get(id) else {
            bail!("invalid codebook id {id}");
        };
        let mut bits = BitReader::new(packed);
        rebuild(&mut bits, out)?;

        // all bytes must be used; if the last byte is full there's one extra 0 byte
        let used = bits.bits_read() / 8 + 1;
        ensure!(
            used == packed.len(),
            "codebook size mismatch: expected {} bytes, read {used}",
            packed.len()
        );
        Ok(())
    }
}

/// Rebuilds a codebook from Wwise's stripped format into the standard format.
fn rebuild(input: &mut BitReader, out: &mut BitWriter) -> Result<()> {
    let dimensions = input.read(4)?;
    let entries = input.read(14)?;

    out.write(0x564342, 24); // "BCV" sync pattern
    out.write(dimensions, 16);
    out.write(entries, 24);

    let ordered = input.read(1)?;
    out.write(ordered, 1);
    if ordered != 0 {
        copy_ordered_lengths(input, out, entries)?;
    } else {
        let codeword_length_length = input.read(3)?;
        let sparse = input.read(1)?;
        ensure!((1..=5).contains(&codeword_length_length), "nonsense codeword length");
        out.write(sparse, 1);

        for _ in 0..entries {
            let present = if sparse != 0 { copy(input, out, 1)? } else { 1 };
            if present != 0 {
                let length = input.read(codeword_length_length)?;
                out.write(length, 5);
            }
        }
    }

    let lookup_type = input.read(1)?;
    out.write(lookup_type, 4);
    if lookup_type == 1 {
        copy_lookup_table(input, out, entries, dimensions)?;
    }
    Ok(())
}

/// Copies a codebook that is already in the standard format.
pub fn copy_codebook(input: &mut BitReader, out: &mut BitWriter) -> Result<()> {
    ensure!(copy(input, out, 24)? == 0x564342, "invalid codebook identifier");
    let dimensions = copy(input, out, 16)?;
    let entries = copy(input, out, 24)?;

    if copy(input, out, 1)? != 0 {
        copy_ordered_lengths(input, out, entries)?;
    } else {
        let sparse = copy(input, out, 1)?;
        for _ in 0..entries {
            let present = if sparse != 0 { copy(input, out, 1)? } else { 1 };
            if present != 0 {
                copy(input, out, 5)?;
            }
        }
    }

    match copy(input, out, 4)? {
        0 => Ok(()),
        1 => copy_lookup_table(input, out, entries, dimensions),
        2 => bail!("didn't expect lookup type 2"),
        _ => bail!("invalid lookup type"),
    }
}

pub fn copy(input: &mut BitReader, out: &mut BitWriter, bits: u32) -> Result<u32> {
    let value = input.read(bits)?;
    out.write(value, bits);
    Ok(value)
}

fn copy_ordered_lengths(input: &mut BitReader, out: &mut BitWriter, entries: u32) -> Result<()> {
    copy(input, out, 5)?; // initial length
    let mut current = 0;
    while current < entries {
        current += copy(input, out, ilog(entries - current))?;
    }
    ensure!(current == entries, "current_entry out of range");
    Ok(())
}

fn copy_lookup_table(input: &mut BitReader, out: &mut BitWriter, entries: u32, dimensions: u32) -> Result<()> {
    copy(input, out, 32)?; // minimum value
    copy(input, out, 32)?; // delta value
    let value_bits = copy(input, out, 4)? + 1;
    copy(input, out, 1)?; // sequence flag
    for _ in 0..maptype1_quantvals(entries, dimensions)? {
        copy(input, out, value_bits)?;
    }
    Ok(())
}

/// Largest `vals` such that `vals^dimensions <= entries` (from Tremor).
fn maptype1_quantvals(entries: u32, dimensions: u32) -> Result<u32> {
    ensure!(dimensions > 0, "codebook with 0 dimensions");
    let pow = |base: u64| {
        (0..dimensions)
            .try_fold(1u64, |acc, _| acc.checked_mul(base))
            .unwrap_or(u64::MAX)
    };

    let bits = ilog(entries).saturating_sub(1);
    let mut vals = (entries >> (bits * (dimensions - 1) / dimensions)) as u64;
    loop {
        let (acc, acc1) = (pow(vals), pow(vals + 1));
        if acc <= entries as u64 && acc1 > entries as u64 {
            return Ok(vals as u32);
        }
        if acc > entries as u64 { vals -= 1 } else { vals += 1 }
    }
}
