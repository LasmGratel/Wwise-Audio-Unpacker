//! Minimal Ogg page writer that paginates packets the same way libogg does.

pub struct Packet {
    pub data: Vec<u8>,
    pub granule: i64,
}

struct Lacing {
    value: u8,
    granule: i64,
    packet_start: bool,
}

/// Writes the three Vorbis header packets followed by the audio packets as an Ogg stream.
pub fn write_stream(headers: [Vec<u8>; 3], audio: Vec<Packet>) -> Vec<u8> {
    let mut stream = Stream::default();

    for data in headers {
        stream.push(Packet { data, granule: 0 }, false);
    }
    while stream.page_out(true) {}

    let count = audio.len();
    for (i, packet) in audio.into_iter().enumerate() {
        let last = i + 1 == count;
        stream.push(packet, last);
        while stream.page_out(last) {}
    }
    stream.out
}

#[derive(Default)]
struct Stream {
    out: Vec<u8>,
    body: Vec<u8>,
    lacing: Vec<Lacing>,
    sequence: u32,
    begun: bool,
    ended: bool,
}

impl Stream {
    fn push(&mut self, packet: Packet, end_of_stream: bool) {
        let len = packet.data.len();
        for i in 0..=len / 255 {
            let value = if i < len / 255 { 255 } else { (len % 255) as u8 };
            self.lacing.push(Lacing {
                value,
                granule: packet.granule,
                packet_start: i == 0,
            });
        }
        self.body.extend_from_slice(&packet.data);
        self.ended |= end_of_stream;
    }

    /// Emits one page if one is due (or `force`d) and returns whether it did,
    /// following libogg's `ogg_stream_pageout`/`ogg_stream_flush`.
    fn page_out(&mut self, mut force: bool) -> bool {
        if self.lacing.is_empty() {
            return false;
        }
        let max = self.lacing.len().min(255);
        let mut count = max;
        let mut granule = -1;

        if !self.begun {
            // the first page holds only the first packet
            force = true;
            granule = 0;
            if let Some(i) = self.lacing[..max].iter().position(|l| l.value < 255) {
                count = i + 1;
            }
        } else {
            force |= self.ended;
            let (mut bytes, mut packets_done, mut packet_just_done) = (0, 0, 0);
            for (i, lacing) in self.lacing[..max].iter().enumerate() {
                if bytes > 4096 && packet_just_done >= 4 {
                    force = true;
                    count = i;
                    break;
                }
                bytes += lacing.value as usize;
                if lacing.value < 255 {
                    granule = lacing.granule;
                    packets_done += 1;
                    packet_just_done = packets_done;
                } else {
                    packet_just_done = 0;
                }
            }
            force |= count == 255;
        }
        if !force {
            return false;
        }

        let lacing: Vec<Lacing> = self.lacing.drain(..count).collect();
        let body_len: usize = lacing.iter().map(|l| l.value as usize).sum();
        let body: Vec<u8> = self.body.drain(..body_len).collect();

        let mut flags = 0;
        if !lacing[0].packet_start {
            flags |= 1; // continued packet
        }
        if !self.begun {
            flags |= 2; // beginning of stream
        }
        if self.ended && self.lacing.is_empty() {
            flags |= 4; // end of stream
        }

        let start = self.out.len();
        self.out.extend_from_slice(b"OggS");
        self.out.push(0); // version
        self.out.push(flags);
        self.out.extend_from_slice(&granule.to_le_bytes());
        self.out.extend_from_slice(&1u32.to_le_bytes()); // serial number
        self.out.extend_from_slice(&self.sequence.to_le_bytes());
        self.out.extend_from_slice(&[0; 4]); // checksum, filled in below
        self.out.push(count as u8);
        self.out.extend(lacing.iter().map(|l| l.value));
        self.out.extend_from_slice(&body);

        let crc = crc32(&self.out[start..]);
        self.out[start + 22..start + 26].copy_from_slice(&crc.to_le_bytes());

        self.sequence += 1;
        self.begun = true;
        true
    }
}

/// Ogg's CRC-32 (polynomial 0x04c11db7, no reflection, zero init).
fn crc32(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut r = (i as u32) << 24;
            let mut bit = 0;
            while bit < 8 {
                r = if r & 0x8000_0000 != 0 {
                    (r << 1) ^ 0x04c1_1db7
                } else {
                    r << 1
                };
                bit += 1;
            }
            table[i] = r;
            i += 1;
        }
        table
    };
    data.iter()
        .fold(0, |crc, &b| (crc << 8) ^ TABLE[((crc >> 24) as u8 ^ b) as usize])
}
