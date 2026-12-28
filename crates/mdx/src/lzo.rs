//! LZO1X decompression. Every length and distance is checked against what is
//! really there, so damaged data gives an error.

use anyhow::{anyhow, bail, Result};

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(n).ok_or_else(|| anyhow!("LZO: the data ends too early"))?;
        self.0 = rest;
        Ok(part)
    }
    fn byte(&mut self) -> Result<usize> {
        Ok(self.take(1)?[0] as usize)
    }
    fn u16(&mut self) -> Result<usize> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]) as usize)
    }
    /// A length that didn't fit into its instruction: 255 for every zero byte, and the byte after them.
    fn long(&mut self, base: usize) -> Result<usize> {
        let zeros = self.0.iter().take_while(|&&b| b == 0).count();
        self.take(zeros)?;
        let last = self.byte()?;
        zeros.checked_mul(255).and_then(|n| n.checked_add(base + last)).ok_or_else(|| anyhow!("LZO: impossible length"))
    }
}

/// `expected` is how much to allocate at first. The output is at most about 255
/// times as long as `data`.
pub fn decompress(data: &[u8], expected: usize) -> Result<Vec<u8>> {
    let mut d = Input(data);
    let mut out = Vec::with_capacity(expected);
    // How many literals the last instruction copied; 4 stands for 4 or more.
    let mut state = 0;
    match data.first() {
        Some(&b) if b >= 18 => {
            let n = d.byte()? - 17;
            out.extend_from_slice(d.take(n)?);
            state = n.min(4);
        }
        _ => {}
    }
    loop {
        let inst = d.byte()?;
        // A copy of `len` bytes from `distance` back, then up to 3 literals.
        let (len, distance, literals) = if inst >= 64 {
            ((inst >> 5) + 1, (d.byte()? << 3) + (inst >> 2 & 7) + 1, inst & 3)
        } else if inst >= 32 {
            let len = if inst & 31 == 0 { d.long(31)? } else { inst & 31 };
            let n = d.u16()?;
            (len + 2, (n >> 2) + 1, n & 3)
        } else if inst >= 16 {
            let len = if inst & 7 == 0 { d.long(7)? } else { inst & 7 };
            let n = d.u16()?;
            let distance = ((inst & 8) << 11) + (n >> 2);
            if distance == 0 {
                if len != 1 {
                    bail!("LZO: wrong end");
                }
                return Ok(out);
            }
            (len + 2, distance + 16384, n & 3)
        } else if state == 0 {
            let len = if inst == 0 { d.long(15)? } else { inst };
            out.extend_from_slice(d.take(len + 3)?);
            state = 4;
            continue;
        } else {
            let distance = (d.byte()? << 2) + (inst >> 2);
            if state == 4 { (3, distance + 2049, inst & 3) } else { (2, distance + 1, inst & 3) }
        };
        let Some(from) = out.len().checked_sub(distance) else { bail!("LZO: a copy from before the start") };
        if distance >= len {
            out.extend_from_within(from..from + len);
        } else {
            // The copy repeats what it has just written.
            out.reserve(len);
            for i in from..from + len {
                out.push(out[i]);
            }
        }
        out.extend_from_slice(d.take(literals)?);
        state = literals;
    }
}
