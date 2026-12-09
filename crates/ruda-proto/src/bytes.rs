//! Fixed-size fields off the front of a byte slice.

/// The first `N` bytes as an array, and the rest; `None` if too short.
pub(crate) fn split_array<const N: usize>(bytes: &[u8]) -> Option<([u8; N], &[u8])> {
    let (head, tail) = bytes.split_first_chunk::<N>()?;
    Some((*head, tail))
}
