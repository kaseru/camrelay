//! H.265 / HEVC: SPS parsing, codec string and `hvcC` configuration record.
//! The video itself is passed through untouched; the browser decodes it.

use crate::video::Bits;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpsInfo {
    pub width: u32,
    pub height: u32,
    pub profile_space: u8,
    pub tier: u8,
    pub profile_idc: u8,
    pub compat: u32,
    pub constraint: [u8; 6],
    pub level_idc: u8,
    pub chroma_format: u32,
    pub bit_depth_luma_minus8: u32,
    pub bit_depth_chroma_minus8: u32,
    pub max_sub_layers: u32,
    pub temporal_id_nesting: bool,
}

/// Parse an SPS NAL unit (including its 2-byte NAL header).
pub fn parse_sps(nal: &[u8]) -> Option<SpsInfo> {
    let mut b = Bits::new(nal.get(2..)?);
    b.bits(4)?; // sps_video_parameter_set_id
    let max_sub_layers_minus1 = b.bits(3)?;
    let temporal_id_nesting = b.bit()? == 1;

    // profile_tier_level(1, max_sub_layers_minus1)
    let profile_space = b.bits(2)? as u8;
    let tier = b.bits(1)? as u8;
    let profile_idc = b.bits(5)? as u8;
    let compat = b.bits(32)?;
    let mut constraint = [0u8; 6];
    for c in &mut constraint {
        *c = b.bits(8)? as u8;
    }
    let level_idc = b.bits(8)? as u8;
    let n = max_sub_layers_minus1 as usize;
    let mut profile_present = [false; 8];
    let mut level_present = [false; 8];
    for i in 0..n {
        profile_present[i] = b.bit()? == 1;
        level_present[i] = b.bit()? == 1;
    }
    if n > 0 {
        for _ in n..8 {
            b.bits(2)?;
        }
    }
    for i in 0..n {
        if profile_present[i] {
            for _ in 0..11 {
                b.bits(8)?; // 88 bits of sub-layer profile
            }
        }
        if level_present[i] {
            b.bits(8)?;
        }
    }

    b.ue()?; // sps_seq_parameter_set_id
    let chroma_format = b.ue()?;
    if chroma_format == 3 {
        b.bit()?; // separate_colour_plane_flag
    }
    let w = b.ue()?;
    let h = b.ue()?;
    let (mut cl, mut cr, mut ct, mut cb) = (0, 0, 0, 0);
    if b.bit()? == 1 {
        cl = b.ue()?;
        cr = b.ue()?;
        ct = b.ue()?;
        cb = b.ue()?;
    }
    let bit_depth_luma_minus8 = b.ue()?;
    let bit_depth_chroma_minus8 = b.ue()?;
    let sub_w = if chroma_format == 1 || chroma_format == 2 { 2 } else { 1 };
    let sub_h = if chroma_format == 1 { 2 } else { 1 };
    Some(SpsInfo {
        width: w.checked_sub(sub_w * (cl + cr))?,
        height: h.checked_sub(sub_h * (ct + cb))?,
        profile_space,
        tier,
        profile_idc,
        compat,
        constraint,
        level_idc,
        chroma_format,
        bit_depth_luma_minus8,
        bit_depth_chroma_minus8,
        max_sub_layers: max_sub_layers_minus1 + 1,
        temporal_id_nesting,
    })
}

/// RFC 6381 / ISO 14496-15 codec string, e.g. `hvc1.1.6.L93.B0`.
pub fn codec_string(i: &SpsInfo) -> String {
    let space = match i.profile_space {
        1 => "A",
        2 => "B",
        3 => "C",
        _ => "",
    };
    let mut s = format!(
        "hvc1.{space}{}.{:X}.{}{}",
        i.profile_idc,
        i.compat.reverse_bits(),
        if i.tier == 1 { 'H' } else { 'L' },
        i.level_idc
    );
    let used = i.constraint.iter().rposition(|&c| c != 0).map_or(0, |p| p + 1);
    for c in &i.constraint[..used] {
        s.push_str(&format!(".{c:X}"));
    }
    s
}

/// Body of the `hvcC` box (HEVCDecoderConfigurationRecord) with one VPS, SPS and PPS.
pub fn hvcc(i: &SpsInfo, vps: &[u8], sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(32 + vps.len() + sps.len() + pps.len());
    v.push(1);
    v.push((i.profile_space << 6) | (i.tier << 5) | (i.profile_idc & 0x1f));
    v.extend_from_slice(&i.compat.to_be_bytes());
    v.extend_from_slice(&i.constraint);
    v.push(i.level_idc);
    v.extend_from_slice(&0xf000u16.to_be_bytes()); // min_spatial_segmentation_idc = 0
    v.push(0xfc); // parallelismType = 0
    v.push(0xfc | (i.chroma_format as u8 & 3));
    v.push(0xf8 | (i.bit_depth_luma_minus8 as u8 & 7));
    v.push(0xf8 | (i.bit_depth_chroma_minus8 as u8 & 7));
    v.extend_from_slice(&0u16.to_be_bytes()); // avgFrameRate
    // constantFrameRate 0, numTemporalLayers, temporalIdNested, lengthSizeMinusOne = 3
    v.push((((i.max_sub_layers & 7) as u8) << 3) | (u8::from(i.temporal_id_nesting) << 2) | 3);
    v.push(3);
    for (kind, nal) in [(32u8, vps), (33, sps), (34, pps)] {
        v.push(0x80 | kind); // array_completeness = 1
        v.extend_from_slice(&1u16.to_be_bytes());
        v.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        v.extend_from_slice(nal);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    // SPS of a 640x360 Main-profile stream produced by x265.
    const SPS_640: &[u8] = &[
        0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x3f,
        0xa0, 0x05, 0x02, 0x01, 0x69, 0x65, 0x95, 0x9a, 0x49, 0x32, 0xbc, 0x05, 0xa0, 0x20, 0x00, 0x00, 0x03, 0x00,
        0x20, 0x00, 0x00, 0x03, 0x01, 0xe1,
    ];

    #[test]
    fn sps_640x360() {
        let i = parse_sps(SPS_640).expect("parse");
        assert_eq!((i.width, i.height), (640, 360));
        assert_eq!(i.profile_idc, 1);
        assert_eq!(codec_string(&i), "hvc1.1.6.L63.90");
    }
}
