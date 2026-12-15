//! Length-prefixed canonical byte codec helpers shared by the worker
//! envelope formats. Big-endian, fixed field order, hard length caps — a
//! malformed byte is a typed reject, never an overflow or a silent accept.

/// Canonical byte failures (shared shape between meta + envelope codecs).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CanonError {
    #[error("canonical form too short ({got} bytes, need at least {need})")]
    Short { need: usize, got: usize },
    #[error("bad canonical magic (found {found:?})")]
    Magic { found: [u8; 4] },
    #[error("unsupported canonical version {got} (want {want})")]
    Version { want: u8, got: u8 },
    #[error("canonical field of {got} bytes exceeds its cap {cap}")]
    TooLong { cap: usize, got: usize },
    #[error("canonical form has {extra} unconsumed trailing bytes")]
    Trailing { extra: usize },
    #[error("integrity trailer mismatch: computed {got:#018x}, stored {want:#018x}")]
    Digest { got: u64, want: u64 },
}

/// A bounded reader walking a canonical byte form left to right.
pub struct Canon<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> Canon<'a> {
    /// New reader over the whole form.
    pub fn new(src: &'a [u8]) -> Self {
        Self { src, pos: 0 }
    }
    /// Read 1 byte (BE order for multi-byte fields via the other readers).
    pub fn u8(&mut self) -> Result<u8, CanonError> {
        debug_assert!(
            self.pos <= self.src.len(),
            "the cursor never leaves the form"
        );
        let b = self.block(1)?;
        debug_assert_eq!(b.len(), 1, "the block read is exact");
        Ok(b[0])
    }
    /// Read a big-endian `u16`.
    pub fn u16(&mut self) -> Result<u16, CanonError> {
        debug_assert!(
            self.pos <= self.src.len(),
            "the cursor never leaves the form"
        );
        let b = self.block(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    /// Read a big-endian `u32`.
    pub fn u32(&mut self) -> Result<u32, CanonError> {
        debug_assert!(
            self.pos <= self.src.len(),
            "the cursor never leaves the form"
        );
        let b = self.block(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    /// Read a big-endian `u64`.
    pub fn u64(&mut self) -> Result<u64, CanonError> {
        debug_assert!(
            self.pos <= self.src.len(),
            "the cursor never leaves the form"
        );
        let b = self.block(8)?;
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
    /// Read a length-prefixed block of at most `cap` bytes.
    pub fn block_capped(&mut self, cap: usize) -> Result<&'a [u8], CanonError> {
        let len = self.u32()?;
        if len as usize > cap {
            return Err(CanonError::TooLong {
                cap,
                got: len as usize,
            });
        }
        self.block(len as usize)
    }
    /// Read exactly `n` bytes.
    pub fn block(&mut self, n: usize) -> Result<&'a [u8], CanonError> {
        let end = self.pos + n;
        if end > self.src.len() {
            return Err(CanonError::Short {
                need: n,
                got: self.src.len() - self.pos,
            });
        }
        let out = &self.src[self.pos..end];
        self.pos = end;
        Ok(out)
    }
    /// Require exact consumption — trailing bytes are a loud reject.
    pub fn exact(&self) -> Result<(), CanonError> {
        let extra = self.src.len() - self.pos;
        if extra != 0 {
            return Err(CanonError::Trailing { extra });
        }
        Ok(())
    }
}

/// Push a big-endian u32.
pub fn put_u32(dst: &mut Vec<u8>, v: u32) {
    let before = dst.len();
    dst.extend_from_slice(&v.to_be_bytes());
    assert_eq!(dst.len() - before, 4, "u32 rides as four bytes");
}

/// Push a big-endian u64.
pub fn put_u64(dst: &mut Vec<u8>, v: u64) {
    let before = dst.len();
    dst.extend_from_slice(&v.to_be_bytes());
    assert_eq!(dst.len() - before, 8, "u64 rides as eight bytes");
}

/// Push `len || bytes` with the length as big-endian u32.
pub fn put_block(dst: &mut Vec<u8>, bytes: &[u8]) {
    let before = dst.len();
    put_u32(dst, bytes.len() as u32);
    dst.extend_from_slice(bytes);
    assert_eq!(
        dst.len() - before,
        4 + bytes.len(),
        "the block rides length-prefixed"
    );
}
