//! Finds RIFF/RIFX wave files embedded in any file (pck, wsp, bnk, ...).
//!
//! Port of the `wavescan.bms` QuickBMS script by AlphaTwentyThree: look for
//! "WAVE", check for a RIFF/RIFX header 8 bytes before it, then walk the
//! chunks up to "data" to get the real size of the file.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use memchr::memmem;

/// A wave file embedded in a container.
pub struct Embedded {
    pub offset: u64,
    pub size: u64,
    pub big_endian: bool,
    /// Name of the first marker, if the file has any.
    pub label: Option<String>,
}

pub fn scan(path: &Path) -> io::Result<Vec<Embedded>> {
    let mut reader = WindowReader::open(path)?;
    let mut found = Vec::new();
    let mut search_from = 0;

    while let Some(wave) = reader.find(search_from, b"WAVE")? {
        let embedded = match wave.checked_sub(8) {
            Some(start) => parse_riff(&mut reader, start)?,
            None => None,
        };
        search_from = match embedded {
            Some(embedded) => {
                let end = embedded.offset + embedded.size;
                found.push(embedded);
                end
            }
            None => wave + 4,
        };
    }
    Ok(found)
}

fn parse_riff(reader: &mut WindowReader, start: u64) -> io::Result<Option<Embedded>> {
    let big_endian = match reader.bytes(start, 4)? {
        Some(b"RIFF") => false,
        Some(b"RIFX") => true,
        _ => return Ok(None),
    };
    let read_u32 = |b: &[u8]| {
        let b = b.try_into().unwrap();
        if big_endian {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        }
    };

    let mut label = None;
    let mut pos = start + 12;
    loop {
        let Some(header) = reader.bytes(pos, 8)? else {
            return Ok(None);
        };
        let (name, size) = (
            <[u8; 4]>::try_from(&header[..4]).unwrap(),
            read_u32(&header[4..]) as u64,
        );
        pos += 8;

        if &name == b"data" {
            let end = pos + size;
            if end > reader.len {
                return Ok(None);
            }
            return Ok(Some(Embedded {
                offset: start,
                size: end - start,
                big_endian,
                label,
            }));
        }

        // LIST: "adtl", "labl", label size, cue point id, label (the marker name)
        if &name == b"LIST"
            && label.is_none()
            && size > 16
            && let Some(list) = reader.bytes(pos, size as usize)?
            && &list[..8] == b"adtllabl"
        {
            let label_len = (read_u32(&list[8..12]) as usize).saturating_sub(4);
            let text = &list[16..(16 + label_len).min(list.len())];
            let text = text.split(|&c| c == 0).next().unwrap_or_default();
            label = Some(String::from_utf8_lossy(text).into_owned()).filter(|l| !l.is_empty());
        }
        pos += size;
    }
}

/// Reads a file through a large buffer, so scanning big files needs few reads.
struct WindowReader {
    file: File,
    len: u64,
    start: u64,
    buf: Vec<u8>,
}

const WINDOW: usize = 8 << 20;

impl WindowReader {
    fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self {
            file,
            len,
            start: 0,
            buf: Vec::new(),
        })
    }

    fn fill(&mut self, pos: u64, min_len: usize) -> io::Result<()> {
        let len = (min_len.max(WINDOW) as u64).min(self.len - pos) as usize;
        self.buf.resize(len, 0);
        self.file.seek(SeekFrom::Start(pos))?;
        self.file.read_exact(&mut self.buf)?;
        self.start = pos;
        Ok(())
    }

    /// The `len` bytes at `pos`, or `None` past the end of the file.
    fn bytes(&mut self, pos: u64, len: usize) -> io::Result<Option<&[u8]>> {
        if pos + len as u64 > self.len {
            return Ok(None);
        }
        if pos < self.start || pos + len as u64 > self.start + self.buf.len() as u64 {
            self.fill(pos, len)?;
        }
        let at = (pos - self.start) as usize;
        Ok(Some(&self.buf[at..at + len]))
    }

    /// Position of the next occurrence of `needle` at or after `pos`.
    fn find(&mut self, mut pos: u64, needle: &[u8]) -> io::Result<Option<u64>> {
        while pos + needle.len() as u64 <= self.len {
            if pos < self.start || pos + needle.len() as u64 > self.start + self.buf.len() as u64 {
                self.fill(pos, needle.len())?;
            }
            let window = &self.buf[(pos - self.start) as usize..];
            if let Some(i) = memmem::find(window, needle) {
                return Ok(Some(pos + i as u64));
            }
            // continue where a match could still start
            pos += (window.len() - needle.len() + 1) as u64;
        }
        Ok(None)
    }
}
