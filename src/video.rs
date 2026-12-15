//! RTP video depacketizer for H.264 (RFC 6184: single NAL, STAP-A, FU-A) and
//! H.265 (RFC 7798: single NAL, AP, FU), plus H.264 SPS parsing.

/// One access unit, ready for fMP4: NAL units with 4-byte length prefixes (AVCC).
pub struct Frame {
    pub rtp_ts: u32,
    pub key: bool,
    /// `SEGMENT_HEADER` bytes of room for the moof/mdat header, then the AVCC data. The muxer
    /// writes the header in place, so the frame is never copied into a new buffer.
    pub data: Vec<u8>,
}

#[cfg(test)]
impl Frame {
    /// The AVCC data (without the header room).
    pub fn payload(&self) -> &[u8] {
        &self.data[SEGMENT_HEADER..]
    }
}

use crate::fmp4::SEGMENT_HEADER;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    H264,
    H265,
}

/// Parameter sets of the stream (`vps` is empty for H.264).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Params {
    pub kind: Kind,
    pub vps: Vec<u8>,
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
}

impl Params {
    /// Codec string for `MediaSource.isTypeSupported` / `addSourceBuffer`.
    pub fn codec_string(&self) -> String {
        match self.kind {
            Kind::H264 if self.sps.len() >= 4 => {
                format!("avc1.{:02x}{:02x}{:02x}", self.sps[1], self.sps[2], self.sps[3])
            }
            Kind::H264 => "avc1.42e01e".into(),
            Kind::H265 => crate::h265::parse_sps(&self.sps)
                .map(|i| crate::h265::codec_string(&i))
                .unwrap_or_else(|| "hvc1.1.6.L93.B0".into()),
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        dimensions(self.kind, &self.sps)
    }
}

pub fn dimensions(kind: Kind, sps: &[u8]) -> (u32, u32) {
    match kind {
        Kind::H264 => sps_dimensions(sps),
        Kind::H265 => crate::h265::parse_sps(sps).map(|i| (i.width, i.height)),
    }
    .unwrap_or((0, 0))
}

pub struct Depacketizer {
    kind: Kind,
    vps: Option<Vec<u8>>,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    /// Bumped whenever SPS/PPS change, so the muxer knows to send a new init segment.
    pub params_gen: u32,
    cur_ts: Option<u32>,
    cur: Vec<u8>,
    cur_key: bool,
    /// Fragmented NAL being reassembled straight into `cur`: offset of its 4-byte length prefix.
    fu: Option<usize>,
    /// Size of the last frame, to allocate the next one in one go.
    last_len: usize,
    last_seq: Option<u16>,
    /// After packet loss: drop everything until the next keyframe.
    broken: bool,
    ready: Vec<Frame>,
}

impl Depacketizer {
    pub fn new(kind: Kind, vps: Option<Vec<u8>>, sps: Option<Vec<u8>>, pps: Option<Vec<u8>>) -> Self {
        Depacketizer {
            kind,
            vps,
            sps,
            pps,
            params_gen: 0,
            cur_ts: None,
            cur: Vec::new(),
            cur_key: false,
            fu: None,
            last_len: 0,
            last_seq: None,
            broken: true, // wait for first keyframe
            ready: Vec::new(),
        }
    }

    pub fn params(&self) -> Option<Params> {
        let vps = match self.kind {
            Kind::H264 => Vec::new(),
            Kind::H265 => self.vps.clone()?,
        };
        Some(Params { kind: self.kind, vps, sps: self.sps.clone()?, pps: self.pps.clone()? })
    }

    pub fn has_ready(&self) -> bool {
        !self.ready.is_empty()
    }

    pub fn pop(&mut self) -> Option<Frame> {
        if self.ready.is_empty() { None } else { Some(self.ready.remove(0)) }
    }

    /// Feed one RTP packet (the payload of an interleaved channel).
    pub fn push_rtp(&mut self, pkt: &[u8]) {
        let Some((hdr, payload)) = parse_rtp(pkt) else { return };
        if let Some(last) = self.last_seq
            && hdr.seq != last.wrapping_add(1)
        {
            // Lost or reordered packet: the current frame is unusable, and every frame
            // until the next keyframe references broken data.
            self.cur.clear();
            self.fu = None;
            self.cur_ts = None;
            self.cur_key = false;
            self.broken = true;
        }
        self.last_seq = Some(hdr.seq);

        if self.cur_ts.is_some_and(|t| t != hdr.ts) {
            self.finish_frame();
        }
        self.cur_ts = Some(hdr.ts);

        if payload.is_empty() {
            return;
        }
        match self.kind {
            Kind::H264 => self.payload_h264(payload),
            Kind::H265 => self.payload_h265(payload),
        }

        if hdr.marker {
            self.finish_frame();
        }
    }

    fn payload_h264(&mut self, payload: &[u8]) {
        match payload[0] & 0x1f {
            1..=23 => self.add_nal(payload),
            24 => {
                // STAP-A: [hdr][size16][nal]...
                let mut p = &payload[1..];
                while p.len() >= 2 {
                    let n = usize::from(u16::from_be_bytes([p[0], p[1]]));
                    if n == 0 || p.len() < 2 + n {
                        break;
                    }
                    self.add_nal(&p[2..2 + n]);
                    p = &p[2 + n..];
                }
            }
            28 => {
                if payload.len() < 2 {
                    return;
                }
                let (ind, fh) = (payload[0], payload[1]);
                if fh & 0x80 != 0 {
                    self.fu_start(&[(ind & 0xe0) | (fh & 0x1f)]);
                }
                self.fu_data(&payload[2..], fh & 0x40 != 0);
            }
            _ => {} // STAP-B, MTAP, FU-B: not used by Dahua
        }
    }

    fn payload_h265(&mut self, payload: &[u8]) {
        if payload.len() < 2 {
            return;
        }
        match (payload[0] >> 1) & 0x3f {
            0..=47 => self.add_nal(payload),
            48 => {
                // Aggregation packet: [2-byte hdr][size16][nal]...
                let mut p = &payload[2..];
                while p.len() >= 2 {
                    let n = usize::from(u16::from_be_bytes([p[0], p[1]]));
                    if n == 0 || p.len() < 2 + n {
                        break;
                    }
                    self.add_nal(&p[2..2 + n]);
                    p = &p[2 + n..];
                }
            }
            49 => {
                // Fragmentation unit: [2-byte hdr][FU hdr: S E type6][data]
                if payload.len() < 3 {
                    return;
                }
                let fh = payload[2];
                if fh & 0x80 != 0 {
                    self.fu_start(&[(payload[0] & 0x81) | ((fh & 0x3f) << 1), payload[1]]);
                }
                self.fu_data(&payload[3..], fh & 0x40 != 0);
            }
            _ => {} // PACI: not used by Dahua
        }
    }

    /// Make sure `cur` starts with the header room (the first NAL of a frame).
    fn open_frame(&mut self) {
        if self.cur.is_empty() {
            self.cur.reserve(SEGMENT_HEADER + self.last_len + self.last_len / 4 + 1024);
            self.cur.resize(SEGMENT_HEADER, 0);
        }
    }

    /// First fragment of a NAL: its length prefix and NAL header go straight into `cur`.
    fn fu_start(&mut self, nal_header: &[u8]) {
        self.fu_abort();
        self.open_frame();
        self.fu = Some(self.cur.len());
        self.cur.extend_from_slice(&[0; 4]);
        self.cur.extend_from_slice(nal_header);
    }

    fn fu_data(&mut self, data: &[u8], end: bool) {
        let Some(start) = self.fu else { return }; // continuation without start (lost): ignore
        self.cur.extend_from_slice(data);
        if !end {
            return;
        }
        self.fu = None;
        let nal = &self.cur[start + 4..];
        match self.classify(nal) {
            Nal::Data { key } => {
                let n = (self.cur.len() - start - 4) as u32;
                self.cur[start..start + 4].copy_from_slice(&n.to_be_bytes());
                self.cur_key |= key;
            }
            _ => {
                // A fragmented parameter set (unusual): handle it like an unfragmented one.
                let nal = self.cur.split_off(start + 4);
                self.cur.truncate(start);
                self.add_nal(&nal);
            }
        }
    }

    /// Drop a fragmented NAL that never got its last fragment.
    fn fu_abort(&mut self) {
        if let Some(start) = self.fu.take() {
            self.cur.truncate(start);
        }
    }

    fn classify(&self, nal: &[u8]) -> Nal {
        // Parameter sets go into the init segment; delimiters are not needed in MP4.
        match self.kind {
            Kind::H264 => match nal[0] & 0x1f {
                7 => Nal::Sps,
                8 => Nal::Pps,
                9 => Nal::Skip,
                t => Nal::Data { key: t == 5 },
            },
            Kind::H265 => match (nal[0] >> 1) & 0x3f {
                32 => Nal::Vps,
                33 => Nal::Sps,
                34 => Nal::Pps,
                35 => Nal::Skip,
                t => Nal::Data { key: (16..=21).contains(&t) }, // IRAP pictures (IDR, CRA, BLA)
            },
        }
    }

    fn add_nal(&mut self, nal: &[u8]) {
        if nal.is_empty() {
            return;
        }
        self.fu_abort();
        let slot = match self.classify(nal) {
            Nal::Skip => return,
            Nal::Data { key } => {
                self.cur_key |= key;
                self.open_frame();
                self.cur.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                self.cur.extend_from_slice(nal);
                return;
            }
            Nal::Vps => &mut self.vps,
            Nal::Sps => &mut self.sps,
            Nal::Pps => &mut self.pps,
        };
        if slot.as_deref() != Some(nal) {
            *slot = Some(nal.to_vec());
            self.params_gen += 1;
        }
    }

    fn finish_frame(&mut self) {
        let ts = self.cur_ts.take();
        self.fu_abort();
        if self.cur.len() <= SEGMENT_HEADER {
            self.cur.clear();
            self.cur_key = false;
            return;
        }
        let mut data = std::mem::take(&mut self.cur);
        self.last_len = data.len() - SEGMENT_HEADER;
        if data.capacity() - data.len() > data.len() / 2 {
            // Sized for a big keyframe but got a small frame: the GOP cache would hold the slack.
            data.shrink_to_fit();
        }
        let key = std::mem::replace(&mut self.cur_key, false);
        if key {
            self.broken = false;
        }
        let missing = self.sps.is_none() || self.pps.is_none() || (self.kind == Kind::H265 && self.vps.is_none());
        if self.broken || missing {
            return;
        }
        if let Some(ts) = ts {
            self.ready.push(Frame { rtp_ts: ts, key, data });
        }
    }
}

enum Nal {
    Vps,
    Sps,
    Pps,
    Skip,
    Data { key: bool },
}

pub struct RtpHeader {
    pub marker: bool,
    pub seq: u16,
    pub ts: u32,
}

pub fn parse_rtp(p: &[u8]) -> Option<(RtpHeader, &[u8])> {
    if p.len() < 12 || p[0] >> 6 != 2 {
        return None;
    }
    let padding = p[0] & 0x20 != 0;
    let ext = p[0] & 0x10 != 0;
    let cc = usize::from(p[0] & 0x0f);
    let hdr = RtpHeader {
        marker: p[1] & 0x80 != 0,
        seq: u16::from_be_bytes([p[2], p[3]]),
        ts: u32::from_be_bytes([p[4], p[5], p[6], p[7]]),
    };
    let mut off = 12 + cc * 4;
    if ext {
        if p.len() < off + 4 {
            return None;
        }
        let words = usize::from(u16::from_be_bytes([p[off + 2], p[off + 3]]));
        off += 4 + words * 4;
    }
    let mut end = p.len();
    if padding {
        let pad = usize::from(*p.last()?);
        end = end.checked_sub(pad)?;
    }
    if off > end {
        return None;
    }
    Some((hdr, &p[off..end]))
}

/// Bit reader over an RBSP (emulation-prevention bytes removed).
pub(crate) struct Bits {
    d: Vec<u8>,
    pos: usize,
}

impl Bits {
    pub(crate) fn new(nal: &[u8]) -> Self {
        let mut d = Vec::with_capacity(nal.len());
        let mut zeros = 0;
        for &b in nal {
            if zeros >= 2 && b == 3 {
                zeros = 0;
                continue;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            d.push(b);
        }
        Bits { d, pos: 0 }
    }
    pub(crate) fn bit(&mut self) -> Option<u32> {
        let byte = *self.d.get(self.pos / 8)?;
        let v = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(u32::from(v))
    }
    pub(crate) fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Some(v)
    }
    pub(crate) fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some(((1u64 << zeros) - 1 + u64::from(self.bits(zeros)?)) as u32)
    }
    pub(crate) fn se(&mut self) -> Option<i32> {
        let k = self.ue()?;
        Some(if k & 1 == 1 { k.div_ceil(2) as i32 } else { -((k / 2) as i32) })
    }
}

/// Width and height in pixels from an SPS NAL (including NAL header byte).
pub fn sps_dimensions(sps: &[u8]) -> Option<(u32, u32)> {
    let mut b = Bits::new(sps.get(1..)?);
    let profile = b.bits(8)?;
    b.bits(16)?; // constraint flags + level
    b.ue()?; // sps id
    let mut chroma_format = 1;
    if matches!(profile, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        chroma_format = b.ue()?;
        if chroma_format == 3 {
            b.bit()?; // separate colour plane
        }
        b.ue()?; // bit depth luma
        b.ue()?; // bit depth chroma
        b.bit()?; // qpprime
        if b.bit()? == 1 {
            let n = if chroma_format == 3 { 12 } else { 8 };
            for i in 0..n {
                if b.bit()? == 1 {
                    let size = if i < 6 { 16 } else { 64 };
                    let (mut last, mut next) = (8i32, 8i32);
                    for _ in 0..size {
                        if next != 0 {
                            next = (last + b.se()? + 256) % 256;
                        }
                        last = if next == 0 { last } else { next };
                    }
                }
            }
        }
    }
    b.ue()?; // log2_max_frame_num
    let poc_type = b.ue()?;
    if poc_type == 0 {
        b.ue()?;
    } else if poc_type == 1 {
        b.bit()?;
        b.se()?;
        b.se()?;
        let n = b.ue()?;
        for _ in 0..n.min(256) {
            b.se()?;
        }
    }
    b.ue()?; // max ref frames
    b.bit()?; // gaps allowed
    let w_mbs = b.ue()? + 1;
    let h_map = b.ue()? + 1;
    let frame_mbs_only = b.bit()?;
    if frame_mbs_only == 0 {
        b.bit()?;
    }
    b.bit()?; // direct 8x8
    let (mut cl, mut cr, mut ct, mut cb) = (0, 0, 0, 0);
    if b.bit()? == 1 {
        cl = b.ue()?;
        cr = b.ue()?;
        ct = b.ue()?;
        cb = b.ue()?;
    }
    let (sub_w, sub_h) = match chroma_format {
        0 => (1, 1),
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    let crop_x = if chroma_format == 0 { 1 } else { sub_w };
    let crop_y = (if chroma_format == 0 { 1 } else { sub_h }) * (2 - frame_mbs_only);
    let w = (w_mbs * 16).checked_sub((cl + cr) * crop_x)?;
    let h = (h_map * 16 * (2 - frame_mbs_only)).checked_sub((ct + cb) * crop_y)?;
    Some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    // SPS of a 320x240 Baseline stream (generated by x264).
    const SPS_320: &[u8] = &[
        0x67, 0x42, 0xc0, 0x0c, 0xd9, 0x01, 0x41, 0xfb, 0x01, 0x10, 0x00, 0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x03,
        0x01, 0xe0, 0xf1, 0x42, 0xa4, 0x80,
    ];

    #[test]
    fn sps_size() {
        assert_eq!(sps_dimensions(SPS_320), Some((320, 240)));
    }

    fn rtp(seq: u16, ts: u32, marker: bool, payload: &[u8]) -> Vec<u8> {
        let mut p = vec![0x80, 96 | if marker { 0x80 } else { 0 }];
        p.extend_from_slice(&seq.to_be_bytes());
        p.extend_from_slice(&ts.to_be_bytes());
        p.extend_from_slice(&[0, 0, 0, 1]);
        p.extend_from_slice(payload);
        p
    }

    #[test]
    fn fu_a_and_stap_a() {
        let mut d = Depacketizer::new(Kind::H264, None, None, None);
        // STAP-A carrying SPS + PPS
        let mut stap = vec![24];
        stap.extend_from_slice(&(SPS_320.len() as u16).to_be_bytes());
        stap.extend_from_slice(SPS_320);
        stap.extend_from_slice(&[0, 2, 0x68, 0xce]);
        d.push_rtp(&rtp(1, 1000, false, &stap));
        // IDR split into FU-A
        d.push_rtp(&rtp(2, 1000, false, &[0x7c, 0x85, 1, 2, 3]));
        d.push_rtp(&rtp(3, 1000, true, &[0x7c, 0x45, 4, 5]));
        let f = d.pop().expect("frame");
        assert!(f.key);
        assert_eq!(f.payload(), [0, 0, 0, 6, 0x65, 1, 2, 3, 4, 5]);
        assert_eq!(d.params().unwrap().dimensions(), (320, 240));
        // P frame, then a gap -> frames dropped until next IDR
        d.push_rtp(&rtp(4, 4000, true, &[0x41, 9]));
        assert!(!d.pop().unwrap().key);
        d.push_rtp(&rtp(6, 7000, true, &[0x41, 9]));
        assert!(d.pop().is_none());
        d.push_rtp(&rtp(7, 10000, true, &[0x65, 9]));
        assert!(d.pop().unwrap().key);
    }
}
