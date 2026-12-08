//! Fragmented MP4 writer: one init segment, then one moof+mdat per frame.

use crate::video::{Kind, Params};

pub const TIMESCALE: u32 = 90_000;

struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn bytes(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    fn zeros(&mut self, n: usize) {
        self.0.resize(self.0.len() + n, 0);
    }

    /// Write a box: size placeholder, type, body, then patch the size.
    fn bx(&mut self, kind: &[u8; 4], body: impl FnOnce(&mut W)) {
        let start = self.0.len();
        self.u32(0);
        self.bytes(kind);
        body(self);
        let size = (self.0.len() - start) as u32;
        self.0[start..start + 4].copy_from_slice(&size.to_be_bytes());
    }
    fn full(&mut self, kind: &[u8; 4], version: u8, flags: u32, body: impl FnOnce(&mut W)) {
        self.bx(kind, |w| {
            w.u32((u32::from(version) << 24) | (flags & 0x00ff_ffff));
            body(w);
        });
    }
    fn matrix(&mut self) {
        for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
            self.u32(v);
        }
    }
}

pub fn init_segment(p: &Params) -> Vec<u8> {
    let (width, height) = p.dimensions();
    let mut w = W(Vec::with_capacity(1024));
    w.bx(b"ftyp", |w| {
        w.bytes(b"iso5");
        w.u32(512);
        w.bytes(b"iso5iso6mp41");
    });
    w.bx(b"moov", |w| {
        w.full(b"mvhd", 0, 0, |w| {
            w.u32(0); // creation
            w.u32(0); // modification
            w.u32(1000); // timescale
            w.u32(0); // duration
            w.u32(0x0001_0000); // rate
            w.u16(0x0100); // volume
            w.zeros(10);
            w.matrix();
            w.zeros(24);
            w.u32(2); // next track id
        });
        w.bx(b"trak", |w| {
            w.full(b"tkhd", 0, 3, |w| {
                w.u32(0);
                w.u32(0);
                w.u32(1); // track id
                w.u32(0);
                w.u32(0); // duration
                w.zeros(8);
                w.u16(0); // layer
                w.u16(0); // alternate group
                w.u16(0); // volume
                w.u16(0);
                w.matrix();
                w.u32(width << 16);
                w.u32(height << 16);
            });
            w.bx(b"mdia", |w| {
                w.full(b"mdhd", 0, 0, |w| {
                    w.u32(0);
                    w.u32(0);
                    w.u32(TIMESCALE);
                    w.u32(0);
                    w.u16(0x55c4); // "und"
                    w.u16(0);
                });
                w.full(b"hdlr", 0, 0, |w| {
                    w.u32(0);
                    w.bytes(b"vide");
                    w.zeros(12);
                    w.bytes(b"camrelay\0");
                });
                w.bx(b"minf", |w| {
                    w.full(b"vmhd", 0, 1, |w| w.zeros(8));
                    w.bx(b"dinf", |w| {
                        w.full(b"dref", 0, 0, |w| {
                            w.u32(1);
                            w.full(b"url ", 0, 1, |_| {});
                        });
                    });
                    w.bx(b"stbl", |w| {
                        w.full(b"stsd", 0, 0, |w| {
                            w.u32(1);
                            let (entry, config) = match p.kind {
                                Kind::H264 => (b"avc1", b"avcC"),
                                Kind::H265 => (b"hvc1", b"hvcC"),
                            };
                            w.bx(entry, |w| {
                                w.zeros(6);
                                w.u16(1); // data reference index
                                w.zeros(16);
                                w.u16(width as u16);
                                w.u16(height as u16);
                                w.u32(0x0048_0000);
                                w.u32(0x0048_0000);
                                w.u32(0);
                                w.u16(1); // frame count
                                w.zeros(32); // compressor name
                                w.u16(0x0018);
                                w.u16(0xffff);
                                w.bx(config, |w| match p.kind {
                                    Kind::H264 => {
                                        w.u8(1);
                                        w.u8(*p.sps.get(1).unwrap_or(&0x42));
                                        w.u8(*p.sps.get(2).unwrap_or(&0));
                                        w.u8(*p.sps.get(3).unwrap_or(&0x1e));
                                        w.u8(0xff); // 4-byte NAL lengths
                                        w.u8(0xe1); // 1 SPS
                                        w.u16(p.sps.len() as u16);
                                        w.bytes(&p.sps);
                                        w.u8(1); // 1 PPS
                                        w.u16(p.pps.len() as u16);
                                        w.bytes(&p.pps);
                                    }
                                    Kind::H265 => {
                                        if let Some(info) = crate::h265::parse_sps(&p.sps) {
                                            w.bytes(&crate::h265::hvcc(&info, &p.vps, &p.sps, &p.pps));
                                        }
                                    }
                                });
                            });
                        });
                        w.full(b"stts", 0, 0, |w| w.u32(0));
                        w.full(b"stsc", 0, 0, |w| w.u32(0));
                        w.full(b"stsz", 0, 0, |w| {
                            w.u32(0);
                            w.u32(0);
                        });
                        w.full(b"stco", 0, 0, |w| w.u32(0));
                    });
                });
            });
        });
        w.bx(b"mvex", |w| {
            w.full(b"trex", 0, 0, |w| {
                w.u32(1); // track id
                w.u32(1); // sample description index
                w.u32(0);
                w.u32(0);
                w.u32(0);
            });
        });
    });
    w.0
}

/// moof + mdat for one frame. `dts` and `duration` are in 90 kHz units.
pub fn media_segment(seq: u32, dts: u64, duration: u32, key: bool, data: &[u8]) -> Vec<u8> {
    let mut w = W(Vec::with_capacity(data.len() + 120));
    let mut data_offset_pos = 0;
    w.bx(b"moof", |w| {
        w.full(b"mfhd", 0, 0, |w| w.u32(seq));
        w.bx(b"traf", |w| {
            w.full(b"tfhd", 0, 0x02_0000, |w| w.u32(1)); // default-base-is-moof
            w.full(b"tfdt", 1, 0, |w| w.u64(dts));
            // data-offset, sample duration, size, flags present
            w.full(b"trun", 0, 0x000_701, |w| {
                w.u32(1);
                data_offset_pos = w.0.len();
                w.u32(0);
                w.u32(duration);
                w.u32(data.len() as u32);
                w.u32(if key { 0x0200_0000 } else { 0x0101_0000 });
            });
        });
    });
    let moof_len = w.0.len() as u32;
    w.0[data_offset_pos..data_offset_pos + 4].copy_from_slice(&(moof_len + 8).to_be_bytes());
    w.u32(data.len() as u32 + 8);
    w.bytes(b"mdat");
    w.bytes(data);
    w.0
}

/// Turns 32-bit RTP timestamps into a monotonic 64-bit decode time and per-frame durations.
pub struct Timeline {
    base: u64,
    last_rtp: Option<u32>,
    last_dts: u64,
    last_dur: u32,
}

impl Timeline {
    pub fn new() -> Self {
        Timeline { base: 0, last_rtp: None, last_dts: 0, last_dur: 6000 }
    }

    /// Start a new RTSP session: continue after the last frame instead of jumping back to 0.
    pub fn reset_source(&mut self) {
        if self.last_rtp.is_some() {
            self.base = self.last_dts + u64::from(self.last_dur);
        }
        self.last_rtp = None;
    }

    /// Returns (dts, duration) for a frame with this RTP timestamp.
    pub fn next(&mut self, rtp: u32) -> (u64, u32) {
        let dts = match self.last_rtp {
            None => self.base,
            Some(prev) => {
                let delta = rtp.wrapping_sub(prev);
                // Ignore backwards or absurd jumps (> 10 s): keep a steady clock instead.
                let delta = if delta == 0 || delta > 10 * TIMESCALE { self.last_dur } else { delta };
                self.last_dur = delta;
                self.last_dts + u64::from(delta)
            }
        };
        self.last_rtp = Some(rtp);
        self.last_dts = dts;
        (dts, self.last_dur)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_wraps_and_continues() {
        let mut t = Timeline::new();
        assert_eq!(t.next(u32::MAX - 2999), (0, 6000));
        assert_eq!(t.next(0), (3000, 3000));
        t.reset_source();
        assert_eq!(t.next(123).0, 6000);
    }

    #[test]
    fn segment_offsets() {
        let seg = media_segment(1, 0, 3000, true, &[1, 2, 3]);
        let moof_len = u32::from_be_bytes(seg[0..4].try_into().unwrap()) as usize;
        assert_eq!(&seg[moof_len + 4..moof_len + 8], b"mdat");
        assert_eq!(&seg[moof_len + 8..], &[1, 2, 3]);
    }
}
