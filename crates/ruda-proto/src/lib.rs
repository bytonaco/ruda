//! Wire types shared by every layer. No dependencies.

/// Protocol version spoken by this build.
pub const PROTOCOL_VERSION: u32 = 1;

#[cfg(test)]
mod tests {
    #[test]
    fn protocol_version_starts_at_one() {
        assert_eq!(super::PROTOCOL_VERSION, 1);
    }
}
