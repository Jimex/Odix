//! Fixed-width bit packing for postings groups of 128 values, least
//! significant bit first.

use crate::error::{corrupt, Result};

pub const GROUP: usize = 128;

/// Bits needed for the largest value (0 when every value is 0).
pub fn width(values: &[u32]) -> u8 {
    let all = values.iter().fold(0u32, |a, &v| a | v);
    (32 - all.leading_zeros()) as u8
}

pub fn packed_len(n: usize, width: u8) -> usize {
    (n * width as usize + 7) / 8
}

pub fn pack(values: &[u32], width: u8, out: &mut Vec<u8>) {
    if width == 0 {
        return;
    }
    let mut acc: u64 = 0;
    let mut bits = 0u32;
    for &v in values {
        acc |= (v as u64) << bits;
        bits += width as u32;
        while bits >= 8 {
            out.push(acc as u8);
            acc >>= 8;
            bits -= 8;
        }
    }
    if bits > 0 {
        out.push(acc as u8);
    }
}

pub fn unpack(buf: &[u8], pos: &mut usize, width: u8, out: &mut [u32]) -> Result<()> {
    if width == 0 {
        out.fill(0);
        return Ok(());
    }
    if width > 32 {
        return corrupt("bit width over 32");
    }
    let len = packed_len(out.len(), width);
    let Some(src) = buf.get(*pos..*pos + len) else {
        return corrupt("truncated bit-packed group");
    };
    let mask: u64 = (1u64 << width) - 1;
    let mut acc: u64 = 0;
    let mut bits = 0u32;
    let mut i = 0usize;
    for o in out.iter_mut() {
        while bits < width as u32 {
            acc |= (src[i] as u64) << bits;
            i += 1;
            bits += 8;
        }
        *o = (acc & mask) as u32;
        acc >>= width;
        bits -= width as u32;
    }
    *pos += len;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        for w in 0..=32u8 {
            let max = if w == 32 { u32::MAX } else { (1u64 << w) as u32 - 1 };
            let vals: Vec<u32> = (0..GROUP as u32).map(|i| if w == 0 { 0 } else { (i.wrapping_mul(2654435761)) & max }).collect();
            let mut buf = Vec::new();
            pack(&vals, w, &mut buf);
            assert_eq!(buf.len(), packed_len(GROUP, w));
            let mut out = vec![0u32; GROUP];
            let mut pos = 0;
            unpack(&buf, &mut pos, w, &mut out).unwrap();
            assert_eq!(vals, out);
        }
    }
}
