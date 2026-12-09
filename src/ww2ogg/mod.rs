//! Converts Wwise RIFF/RIFX Vorbis (`.wem`) to Ogg Vorbis.
//!
//! Port of hcs's ww2ogg, with revorb's granule position recalculation built in.

mod codebook;

use anyhow::{Context, Result, bail, ensure};
use codebook::{CodebookLibrary, copy, copy_codebook};

use crate::bits::{BitReader, BitWriter, ilog};
use crate::ogg::{self, Packet};

static AOTUV_CODEBOOKS: &[u8] = include_bytes!("../../codebooks/packed_codebooks_aoTuV_603.bin");
static STANDARD_CODEBOOKS: &[u8] = include_bytes!("../../codebooks/packed_codebooks.bin");

/// Converts a `.wem` file to an `.ogg` file.
pub fn convert(wem: &[u8]) -> Result<Vec<u8>> {
    let wem = Wem::parse(wem)?;

    // Wwise 2011.2+ uses aoTuV codebooks; older versions use the standard libvorbis ones
    let aotuv = CodebookLibrary::new(AOTUV_CODEBOOKS);
    let stream = wem.to_vorbis(&aotuv).or_else(|error| {
        wem.to_vorbis(&CodebookLibrary::new(STANDARD_CODEBOOKS))
            .map_err(|_| error)
    })?;
    Ok(ogg::write_stream(stream.headers, stream.audio))
}

struct VorbisStream {
    headers: [Vec<u8>; 3],
    audio: Vec<Packet>,
}

#[derive(Clone, Copy, PartialEq)]
enum PacketHeader {
    /// 8 bytes: 32-bit size, 32-bit granule (old Wwise)
    Old,
    /// 6 bytes: 16-bit size, 32-bit granule
    Modern,
    /// 2 bytes: 16-bit size
    NoGranule,
}

impl PacketHeader {
    fn len(self) -> usize {
        match self {
            Self::Old => 8,
            Self::Modern => 6,
            Self::NoGranule => 2,
        }
    }
}

struct Wem<'a> {
    data: &'a [u8],
    big_endian: bool,
    data_offset: usize,
    data_end: usize,

    channels: u16,
    sample_rate: u32,
    avg_bytes_per_second: u32,
    loop_points: Option<(u32, u32)>,

    setup_packet_offset: usize,
    first_audio_packet_offset: usize,
    blocksize_0_pow: u8,
    blocksize_1_pow: u8,

    /// The vorbis identification, comment and setup packets are stored intact
    header_triad_present: bool,
    packet_header: PacketHeader,
    /// Audio packets lack the packet type and window flags
    mod_packets: bool,
}

impl<'a> Wem<'a> {
    fn parse(data: &'a [u8]) -> Result<Self> {
        let big_endian = match data.get(0..4) {
            Some(b"RIFF") => false,
            Some(b"RIFX") => true,
            _ => bail!("missing RIFF"),
        };
        let mut wem = Wem {
            data,
            big_endian,
            data_offset: 0,
            data_end: 0,
            channels: 0,
            sample_rate: 0,
            avg_bytes_per_second: 0,
            loop_points: None,
            setup_packet_offset: 0,
            first_audio_packet_offset: 0,
            blocksize_0_pow: 0,
            blocksize_1_pow: 0,
            header_triad_present: false,
            packet_header: PacketHeader::Modern,
            mod_packets: false,
        };

        let riff_size = wem.u32(4)? as usize + 8;
        ensure!(riff_size <= data.len(), "RIFF truncated");
        ensure!(data.get(8..12) == Some(b"WAVE"), "missing WAVE");

        // read chunks
        let (mut fmt, mut smpl, mut vorb, mut data_chunk) = (None, None, None, None);
        let mut chunk_offset = 12;
        while chunk_offset < riff_size {
            ensure!(chunk_offset + 8 <= riff_size, "chunk header truncated");
            let size = wem.u32(chunk_offset + 4)? as usize;
            let chunk = Some((chunk_offset + 8, size));
            match &data[chunk_offset..chunk_offset + 4] {
                b"fmt " => fmt = chunk,
                b"smpl" => smpl = chunk,
                b"vorb" => vorb = chunk,
                b"data" => data_chunk = chunk,
                _ => {}
            }
            chunk_offset += 8 + size;
        }
        ensure!(chunk_offset <= riff_size, "chunk truncated");
        let (Some((fmt_offset, fmt_size)), Some((data_offset, data_size))) = (fmt, data_chunk) else {
            bail!("expected fmt, data chunks");
        };
        wem.data_offset = data_offset;
        wem.data_end = data_offset + data_size;

        // read fmt
        let codec = wem.u16(fmt_offset)?;
        ensure!(codec == 0xFFFF, "not Vorbis audio (codec 0x{codec:04X})");
        let (vorb_offset, vorb_size) = match vorb {
            Some((offset, size)) => {
                ensure!(matches!(fmt_size, 0x28 | 0x18 | 0x12), "bad fmt size");
                (offset, Some(size))
            }
            // the vorb chunk is merged into fmt
            None if fmt_size == 0x42 => (fmt_offset + 0x18, None),
            None => bail!("expected 0x42 fmt if vorb missing"),
        };

        wem.channels = wem.u16(fmt_offset + 2)?;
        wem.sample_rate = wem.u32(fmt_offset + 4)?;
        wem.avg_bytes_per_second = wem.u32(fmt_offset + 8)?;
        ensure!(wem.u16(fmt_offset + 12)? == 0, "bad block align");
        ensure!(wem.u16(fmt_offset + 14)? == 0, "expected 0 bps");
        ensure!(
            wem.u16(fmt_offset + 16)? as usize == fmt_size - 0x12,
            "bad extra fmt length"
        );
        if fmt_size == 0x28 {
            const SIGNATURE: [u8; 16] = [1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9b, 0x71];
            ensure!(
                wem.bytes(fmt_offset + 0x18, 16)? == SIGNATURE,
                "expected signature in extra fmt?"
            );
        }

        // read smpl
        let mut loop_points = None;
        if let Some((smpl_offset, _)) = smpl {
            ensure!(wem.u32(smpl_offset + 0x1C)? == 1, "expected one loop");
            loop_points = Some((wem.u32(smpl_offset + 0x2C)?, wem.u32(smpl_offset + 0x30)?));
        }

        // read vorb
        ensure!(
            matches!(vorb_size, None | Some(0x28 | 0x2A | 0x2C | 0x32 | 0x34)),
            "bad vorb size"
        );
        let sample_count = wem.u32(vorb_offset)?;

        let offsets_at = match vorb_size {
            None | Some(0x2A) => {
                wem.packet_header = PacketHeader::NoGranule;
                // seems to be 0xD9 (also seen 0xCB, 0xBC, 0xB2) when packets are modified
                let mod_signal = wem.u32(vorb_offset + 0x4)?;
                wem.mod_packets = !matches!(mod_signal, 0x4A | 0x4B | 0x69 | 0x70);
                vorb_offset + 0x10
            }
            _ => vorb_offset + 0x18,
        };
        wem.setup_packet_offset = wem.u32(offsets_at)? as usize;
        wem.first_audio_packet_offset = wem.u32(offsets_at + 4)? as usize;

        match vorb_size {
            Some(0x28 | 0x2C) => {
                wem.header_triad_present = true;
                wem.packet_header = PacketHeader::Old;
            }
            _ => {
                let info_at = vorb_offset
                    + if matches!(vorb_size, None | Some(0x2A)) {
                        0x24
                    } else {
                        0x2C
                    };
                let blocksizes = wem.bytes(info_at + 4, 2)?; // after the 32-bit uid
                wem.blocksize_0_pow = blocksizes[0];
                wem.blocksize_1_pow = blocksizes[1];
            }
        }

        // check loops now that we know the total sample count
        if let Some((start, end)) = loop_points {
            let end = if end == 0 { sample_count } else { end + 1 };
            ensure!(
                start < sample_count && end <= sample_count && start <= end,
                "loops out of range"
            );
            wem.loop_points = Some((start, end));
        }
        Ok(wem)
    }

    fn bytes(&self, offset: usize, len: usize) -> Result<&'a [u8]> {
        self.data.get(offset..offset + len).context("file truncated")
    }

    fn u16(&self, offset: usize) -> Result<u16> {
        let b = self.bytes(offset, 2)?.try_into()?;
        Ok(if self.big_endian {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    }

    fn u32(&self, offset: usize) -> Result<u32> {
        let b = self.bytes(offset, 4)?.try_into()?;
        Ok(if self.big_endian {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    }

    /// Reads the packet header at `offset`: returns (payload offset, payload size, granule).
    fn packet(&self, offset: usize, header: PacketHeader) -> Result<(usize, usize, u32)> {
        let (size, granule) = match header {
            PacketHeader::Old => (self.u32(offset)? as usize, self.u32(offset + 4)?),
            PacketHeader::Modern => (self.u16(offset)? as usize, self.u32(offset + 2)?),
            PacketHeader::NoGranule => (self.u16(offset)? as usize, 0),
        };
        Ok((offset + header.len(), size, granule))
    }

    fn to_vorbis(&self, codebooks: &CodebookLibrary) -> Result<VorbisStream> {
        let (headers, mode_blockflags) = if self.header_triad_present {
            (self.copy_header_triad()?, None)
        } else {
            let (headers, mode_blockflags) = self.generate_headers(codebooks)?;
            (headers, Some(mode_blockflags))
        };
        let mut audio = self.audio_packets(mode_blockflags.as_deref())?;

        if let Some(mode_blockflags) = mode_blockflags {
            self.recompute_granules(&mut audio, &mode_blockflags);
        }
        Ok(VorbisStream { headers, audio })
    }

    /// Rebuilds the identification, comment and setup packets that Wwise strips.
    /// Also returns the block flag of each mode, which audio packets refer to.
    fn generate_headers(&self, codebooks: &CodebookLibrary) -> Result<([Vec<u8>; 3], Vec<bool>)> {
        let mut ident = BitWriter::default();
        ident.write_vorbis_header(1);
        ident.write(0, 32); // version
        ident.write(self.channels.into(), 8);
        ident.write(self.sample_rate, 32);
        ident.write(0, 32); // maximum bitrate
        ident.write(self.avg_bytes_per_second * 8, 32); // nominal bitrate
        ident.write(0, 32); // minimum bitrate
        ident.write(self.blocksize_0_pow.into(), 4);
        ident.write(self.blocksize_1_pow.into(), 4);
        ident.write(1, 1); // framing

        let mut comment = BitWriter::default();
        comment.write_vorbis_header(3);
        let vendor = concat!(
            "converted from Audiokinetic Wwise by wwise-unpacker ",
            env!("CARGO_PKG_VERSION")
        );
        let mut comments = vec![vendor.to_string()];
        if let Some((start, end)) = self.loop_points {
            comments.extend([format!("LoopStart={start}"), format!("LoopEnd={end}")]);
        }
        for (i, text) in comments.iter().enumerate() {
            comment.write(text.len() as u32, 32);
            text.bytes().for_each(|c| comment.write(c.into(), 8));
            if i == 0 {
                comment.write(comments.len() as u32 - 1, 32); // user comment count
            }
        }
        comment.write(1, 1); // framing

        let (setup, mode_blockflags) = self.rebuild_setup(codebooks)?;
        Ok(([ident.finish(), comment.finish(), setup], mode_blockflags))
    }

    fn rebuild_setup(&self, codebooks: &CodebookLibrary) -> Result<(Vec<u8>, Vec<bool>)> {
        let packet_offset = self.data_offset + self.setup_packet_offset;
        let (payload, size, granule) = self.packet(packet_offset, self.packet_header)?;
        ensure!(granule == 0, "setup packet granule != 0");

        let mut input = BitReader::new(&self.data[payload.min(self.data.len())..]);
        let out = &mut BitWriter::default();
        out.write_vorbis_header(5);
        let codebook_count = copy(&mut input, out, 8)? + 1;
        for _ in 0..codebook_count {
            codebooks.rebuild(input.read(10)?, out)?;
        }

        // time domain transforms (placeholder)
        out.write(0, 6);
        out.write(0, 16);

        let floor_count = copy(&mut input, out, 6)? + 1;
        for _ in 0..floor_count {
            out.write(1, 16); // always floor type 1

            let partitions = copy(&mut input, out, 5)?;
            let partition_classes = (0..partitions)
                .map(|_| copy(&mut input, out, 4))
                .collect::<Result<Vec<_>>>()?;
            let max_class = partition_classes.iter().copied().max().unwrap_or(0);

            let mut class_dimensions = Vec::new();
            for _ in 0..=max_class {
                class_dimensions.push(copy(&mut input, out, 3)? + 1);
                let subclasses = copy(&mut input, out, 2)?;
                if subclasses != 0 {
                    let masterbook = copy(&mut input, out, 8)?;
                    ensure!(masterbook < codebook_count, "invalid floor1 masterbook");
                }
                for _ in 0..1 << subclasses {
                    let subclass_book_plus1 = copy(&mut input, out, 8)?;
                    ensure!(subclass_book_plus1 <= codebook_count, "invalid floor1 subclass book");
                }
            }

            copy(&mut input, out, 2)?; // multiplier
            let rangebits = copy(&mut input, out, 4)?;
            for class in partition_classes {
                for _ in 0..class_dimensions[class as usize] {
                    copy(&mut input, out, rangebits)?;
                }
            }
        }

        let residue_count = copy(&mut input, out, 6)? + 1;
        for _ in 0..residue_count {
            let residue_type = input.read(2)?;
            out.write(residue_type, 16);
            ensure!(residue_type <= 2, "invalid residue type");

            copy(&mut input, out, 24)?; // begin
            copy(&mut input, out, 24)?; // end
            copy(&mut input, out, 24)?; // partition size
            let classifications = copy(&mut input, out, 6)? + 1;
            let classbook = copy(&mut input, out, 8)?;
            ensure!(classbook < codebook_count, "invalid residue classbook");

            let mut cascades = Vec::new();
            for _ in 0..classifications {
                let low_bits = copy(&mut input, out, 3)?;
                let high_bits = if copy(&mut input, out, 1)? != 0 {
                    copy(&mut input, out, 5)?
                } else {
                    0
                };
                cascades.push(high_bits * 8 + low_bits);
            }
            for cascade in cascades {
                for bit in 0..8 {
                    if cascade & (1 << bit) != 0 {
                        let book = copy(&mut input, out, 8)?;
                        ensure!(book < codebook_count, "invalid residue book");
                    }
                }
            }
        }

        let mapping_count = copy(&mut input, out, 6)? + 1;
        for _ in 0..mapping_count {
            out.write(0, 16); // always mapping type 0

            let submaps = if copy(&mut input, out, 1)? != 0 {
                copy(&mut input, out, 4)? + 1
            } else {
                1
            };
            if copy(&mut input, out, 1)? != 0 {
                // square polar channel mapping
                let coupling_steps = copy(&mut input, out, 8)? + 1;
                let channel_bits = ilog(u32::from(self.channels).saturating_sub(1));
                for _ in 0..coupling_steps {
                    let magnitude = copy(&mut input, out, channel_bits)?;
                    let angle = copy(&mut input, out, channel_bits)?;
                    let channels = self.channels.into();
                    ensure!(
                        angle != magnitude && magnitude < channels && angle < channels,
                        "invalid coupling"
                    );
                }
            }

            ensure!(copy(&mut input, out, 2)? == 0, "mapping reserved field nonzero");
            if submaps > 1 {
                for _ in 0..self.channels {
                    ensure!(copy(&mut input, out, 4)? < submaps, "mapping_mux >= submaps");
                }
            }
            for _ in 0..submaps {
                copy(&mut input, out, 8)?; // time config placeholder
                ensure!(copy(&mut input, out, 8)? < floor_count, "invalid floor mapping");
                ensure!(copy(&mut input, out, 8)? < residue_count, "invalid residue mapping");
            }
        }

        let mode_count = copy(&mut input, out, 6)? + 1;
        let mut mode_blockflags = Vec::new();
        for _ in 0..mode_count {
            mode_blockflags.push(copy(&mut input, out, 1)? != 0);
            out.write(0, 16); // window type
            out.write(0, 16); // transform type
            ensure!(copy(&mut input, out, 8)? < mapping_count, "invalid mode mapping");
        }
        out.write(1, 1); // framing

        ensure!(
            input.bits_read().div_ceil(8) == size,
            "didn't read exactly setup packet"
        );
        ensure!(
            payload + size == self.data_offset + self.first_audio_packet_offset,
            "first audio packet doesn't follow setup packet"
        );
        Ok((std::mem::take(out).finish(), mode_blockflags))
    }

    /// Copies the intact header packets of old Wwise files.
    fn copy_header_triad(&self) -> Result<[Vec<u8>; 3]> {
        let mut offset = self.data_offset + self.setup_packet_offset;
        let mut packets = Vec::new();

        for (packet_type, name) in [(1, "information"), (3, "comment"), (5, "setup")] {
            let (payload, size, granule) = self.packet(offset, PacketHeader::Old)?;
            ensure!(granule == 0, "{name} packet granule != 0");
            let data = self.bytes(payload, size)?;
            ensure!(data.first() == Some(&packet_type), "wrong type for {name} packet");

            if packet_type == 5 {
                // codebooks are copied bit by bit to validate them, like ww2ogg does
                let mut input = BitReader::new(data);
                let mut out = BitWriter::default();
                for _ in 0..7 {
                    out.write(input.read(8)?, 8); // type and "vorbis"
                }
                let codebook_count = input.read(8)? + 1;
                out.write(codebook_count - 1, 8);
                for _ in 0..codebook_count {
                    copy_codebook(&mut input, &mut out)?;
                }
                while input.bits_read() < size * 8 {
                    out.write(input.read(1)?, 1);
                }
                packets.push(out.finish());
            } else {
                packets.push(data.to_vec());
            }
            offset = payload + size;
        }

        ensure!(
            offset == self.data_offset + self.first_audio_packet_offset,
            "first audio packet doesn't follow setup packet"
        );
        Ok(packets.try_into().unwrap())
    }

    fn audio_packets(&self, mode_blockflags: Option<&[bool]>) -> Result<Vec<Packet>> {
        let mode_bits = mode_blockflags.map_or(0, |flags| ilog(flags.len() as u32 - 1));
        let mut packets = Vec::new();
        let mut prev_blockflag = false;
        let mut offset = self.data_offset + self.first_audio_packet_offset;

        while offset < self.data_end {
            ensure!(
                offset + self.packet_header.len() <= self.data_end,
                "page header truncated"
            );
            let (payload, size, granule) = self.packet(offset, self.packet_header)?;
            let next_offset = payload + size;
            // even an empty packet has its first byte copied
            let data = self.bytes(payload, size.max(1))?;

            let packet = if self.mod_packets {
                // rebuild the packet type and window flags
                let mode_blockflags = mode_blockflags.context("didn't load mode_blockflag")?;
                let mode_of = |byte: u8| (byte & ((1 << mode_bits) - 1) as u8) as usize;
                let mode = mode_of(data[0]);
                let blockflag = *mode_blockflags.get(mode).context("invalid mode number")?;

                let mut out = BitWriter::default();
                out.write(0, 1); // packet type: audio
                out.write(mode as u32, mode_bits);
                if blockflag {
                    // long window: peek at the next packet's mode for the next window flag
                    let mut next_blockflag = false;
                    if next_offset + self.packet_header.len() <= self.data_end {
                        let (next_payload, next_size, _) = self.packet(next_offset, self.packet_header)?;
                        if next_size > 0 {
                            let next_mode = mode_of(*self.bytes(next_payload, 1)?.first().unwrap());
                            next_blockflag = *mode_blockflags.get(next_mode).context("invalid mode number")?;
                        }
                    }
                    out.write(prev_blockflag.into(), 1);
                    out.write(next_blockflag.into(), 1);
                }
                prev_blockflag = blockflag;

                out.write((data[0] >> mode_bits).into(), 8 - mode_bits);
                data[1..].iter().for_each(|&b| out.write(b.into(), 8));
                out.finish()
            } else {
                data.to_vec()
            };

            // HACK from ww2ogg: no idea what an all-ones granule means
            let granule = if granule == u32::MAX { 1 } else { granule.into() };
            packets.push(Packet { data: packet, granule });
            offset = next_offset;
        }
        ensure!(offset == self.data_end, "page truncated");
        Ok(packets)
    }

    /// Recomputes the granule positions from the packet block sizes, like revorb does.
    fn recompute_granules(&self, packets: &mut [Packet], mode_blockflags: &[bool]) {
        let mode_bits = ilog(mode_blockflags.len() as u32 - 1);
        let blocksizes = [1i64 << self.blocksize_0_pow, 1i64 << self.blocksize_1_pow];
        let mut granule = 0;
        let mut last_blocksize = 0;

        for packet in packets {
            let first = packet.data[0];
            let mode = ((first >> 1) & ((1 << mode_bits) - 1) as u8) as usize;
            // non-audio packets don't advance the granule position
            if first & 1 == 0
                && let Some(&long) = mode_blockflags.get(mode)
            {
                let blocksize = blocksizes[long as usize];
                if last_blocksize != 0 {
                    granule += (last_blocksize + blocksize) / 4;
                }
                last_blocksize = blocksize;
            }
            packet.granule = granule;
        }
    }
}
