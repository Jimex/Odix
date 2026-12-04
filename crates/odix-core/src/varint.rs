//! LEB128 unsigned varints, as used by MULT, HWRD, TMPL, TOCS and FTSP.

use crate::error::{corrupt, Result};

pub fn write(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

#[inline]
pub fn read(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        let Some(&b) = buf.get(*pos) else {
            return corrupt("truncated varint");
        };
        *pos += 1;
        result |= ((b & 0x7f) as u64) << shift;
        if b < 0x80 {
            return Ok(result);
        }
        shift += 7;
        if shift > 63 {
            return corrupt("varint too long");
        }
    }
}

#[inline]
pub fn read_usize(buf: &[u8], pos: &mut usize) -> Result<usize> {
    read(buf, pos).map(|v| v as usize)
}
