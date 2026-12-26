//! The process-wide [`CryptoProvider`] every PDF crypto operation routes through.

use std::sync::{Arc, OnceLock};

use super::provider::CryptoProvider;
use super::rust_provider::RustCryptoProvider;

static ACTIVE: OnceLock<Arc<dyn CryptoProvider>> = OnceLock::new();

/// Returns the active provider, installing [`RustCryptoProvider`] on first call.
pub fn active() -> &'static Arc<dyn CryptoProvider> {
    ACTIVE.get_or_init(|| Arc::new(RustCryptoProvider::new()))
}

#[cfg(test)]
mod tests {
    use super::super::HashAlgorithm;
    use super::*;

    /// `active()` must succeed for a fresh process and return the
    /// permissive default (which permits MD5).
    #[test]
    fn lazy_default_is_rust_crypto() {
        let p = active();
        assert_eq!(p.name(), "rust-crypto");
        assert!(p.is_legacy_allowed());
        let mut h = p.hasher(HashAlgorithm::Md5).unwrap();
        h.update(b"abc");
        let out = h.finalize();
        assert_eq!(out.len(), 16);
    }
}
