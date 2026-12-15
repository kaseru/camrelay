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

/// Size of the moof box plus the mdat header that `media_segment` writes before the sample.
pub const SEGMENT_HEADER: usize = 108;

/// moof + mdat for one frame. `dts` and `duration` are in 90 kHz units. `buf` holds
/// `SEGMENT_HEADER` bytes of room followed by the sample; the header is written in place.
pub fn media_segment(seq: u32, dts: u64, duration: u32, key: bool, mut buf: Vec<u8>) -> Vec<u8> {
    let size = buf.len() - SEGMENT_HEADER;
    let mut w = W(Vec::with_capacity(SEGMENT_HEADER));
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
                w.u32(size as u32);
                w.u32(if key { 0x0200_0000 } else { 0x0101_0000 });
            });
        });
    });
    let moof_len = w.0.len() as u32;
    w.0[data_offset_pos..data_offset_pos + 4].copy_from_slice(&(moof_len + 8).to_be_bytes());
    w.u32(size as u32 + 8);
    w.bytes(b"mdat");
    debug_assert_eq!(w.0.len(), SEGMENT_HEADER);
    buf[..SEGMENT_HEADER].copy_from_slice(&w.0);
    buf
}

/// Smallest gap between two frames (10 ms). Dahua NVRs often stamp a burst of frames with the
/// same timestamp after a pause; they are spaced by this much and the clock catches up after.
const MIN_GAP: u64 = TIMESCALE as u64 / 100;

struct Pending {
    dts: u64,
    key: bool,
    data: Vec<u8>,
}

/// Turns frames with 32-bit RTP timestamps into media segments on a monotonic 64-bit clock.
///
/// The clock follows the device clock: it never runs ahead of it for long, otherwise the browser
/// plays faster than video arrives and keeps stalling. Each frame is held until the next one
/// arrives so its duration is the real gap to the next frame (no holes in the browser buffer).
pub struct Timeline {
    base: u64,
    last_rtp: Option<u32>,
    /// Device clock mapped onto our timeline.
    src: u64,
    last_dts: u64,
    last_dur: u32,
    seq: u32,
    pending: Option<Pending>,
}

impl Timeline {
    pub fn new() -> Self {
        Timeline { base: 0, last_rtp: None, src: 0, last_dts: 0, last_dur: 6000, seq: 0, pending: None }
    }

    /// Start a new RTSP session: continue after the last frame instead of jumping back to 0.
    /// Call `flush` first.
    pub fn reset_source(&mut self) {
        if self.last_rtp.is_some() {
            self.base = self.last_dts + u64::from(self.last_dur);
        }
        self.last_rtp = None;
    }

    fn dts(&mut self, rtp: u32) -> u64 {
        let dts = match self.last_rtp {
            None => {
                self.src = self.base;
                self.base
            }
            Some(prev) => {
                let delta = rtp.wrapping_sub(prev);
                if delta > 10 * TIMESCALE {
                    // Backwards or absurd jump: carry on as if one frame went by.
                    self.src = self.last_dts + u64::from(self.last_dur);
                } else {
                    self.src += u64::from(delta);
                }
                self.src.max(self.last_dts + MIN_GAP)
            }
        };
        self.last_rtp = Some(rtp);
        dts
    }

    /// Add a frame (`data` as in `Frame::data`: header room, then the sample). Returns the previous frame's media segment and key flag, now that its
    /// duration is known.
    pub fn push(&mut self, rtp: u32, key: bool, data: Vec<u8>) -> Option<(Vec<u8>, bool)> {
        let dts = self.dts(rtp);
        let out = self.pending.take().map(|p| {
            self.last_dur = u32::try_from(dts - p.dts).unwrap_or(u32::MAX).max(1);
            self.emit(p)
        });
        self.last_dts = dts;
        self.pending = Some(Pending { dts, key, data });
        out
    }

    /// The held frame, with the last known duration (session ended or new init segment coming).
    pub fn flush(&mut self) -> Option<(Vec<u8>, bool)> {
        self.pending.take().map(|p| self.emit(p))
    }

    fn emit(&mut self, p: Pending) -> (Vec<u8>, bool) {
        self.seq = self.seq.wrapping_add(1);
        (media_segment(self.seq, p.dts, self.last_dur, p.key, p.data), p.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (dts, duration) of a media segment.
    fn times(seg: &[u8]) -> (u64, u32) {
        let find = |tag: &[u8]| seg.windows(4).position(|w| w == tag).unwrap();
        let tfdt = find(b"tfdt");
        let trun = find(b"trun");
        let dts = u64::from_be_bytes(seg[tfdt + 8..tfdt + 16].try_into().unwrap());
        let dur = u32::from_be_bytes(seg[trun + 16..trun + 20].try_into().unwrap());
        (dts, dur)
    }

    fn run(t: &mut Timeline, ts: &[u32]) -> Vec<(u64, u32)> {
        let mut out: Vec<_> = ts.iter().filter_map(|&r| t.push(r, false, vec![0; SEGMENT_HEADER + 1])).map(|(s, _)| times(&s)).collect();
        out.extend(t.flush().map(|(s, _)| times(&s)));
        out
    }

    #[test]
    fn timeline_wraps_and_continues() {
        let mut t = Timeline::new();
        assert_eq!(run(&mut t, &[u32::MAX - 2999, 0]), [(0, 3000), (3000, 3000)]);
        t.reset_source();
        assert_eq!(run(&mut t, &[123]), [(6000, 3000)]);
    }

    #[test]
    fn duration_is_gap_to_next_frame() {
        let mut t = Timeline::new();
        assert_eq!(run(&mut t, &[0, 3600, 32400]), [(0, 3600), (3600, 28800), (32400, 28800)]);
    }

    #[test]
    fn same_timestamp_burst_does_not_drift() {
        // 320 ms pause, then frames stamped together, then the normal 40 ms cadence.
        let mut t = Timeline::new();
        let out = run(&mut t, &[0, 28800, 28800, 28800, 32400, 36000]);
        let dts: Vec<u64> = out.iter().map(|x| x.0).collect();
        assert_eq!(dts, [0, 28800, 29700, 30600, 32400, 36000]);
    }

    #[test]
    fn backwards_jump_continues() {
        let mut t = Timeline::new();
        let dts: Vec<u64> = run(&mut t, &[90000, 93600, 1000, 4600]).iter().map(|x| x.0).collect();
        assert_eq!(dts, [0, 3600, 7200, 10800]);
    }

    #[test]
    fn segment_offsets() {
        let mut buf = vec![0; SEGMENT_HEADER];
        buf.extend_from_slice(&[1, 2, 3]);
        let seg = media_segment(1, 0, 3000, true, buf);
        let moof_len = u32::from_be_bytes(seg[0..4].try_into().unwrap()) as usize;
        assert_eq!(&seg[moof_len + 4..moof_len + 8], b"mdat");
        assert_eq!(moof_len + 8, SEGMENT_HEADER);
        assert_eq!(&seg[moof_len + 8..], &[1, 2, 3]);
    }
}
