//! ICC profiles and compiled transforms shared by every page and image of one document.

use std::sync::{Arc, Mutex};

use super::{IccProfile, RenderingIntent, Transform};
use crate::cache::{BoundedEntryCache, MutexExt as _};
use crate::object::ObjectRef;

const MAX_ENTRIES: usize = 64;
/// Bound on the profile bytes each of the two maps keeps alive.
const MAX_PROFILE_BYTES: usize = 32 * 1024 * 1024;

type Profiles = BoundedEntryCache<(ObjectRef, i64), Option<Arc<IccProfile>>>;
type Transforms = BoundedEntryCache<(u64, RenderingIntent), Arc<Transform>>;

/// Parsed `/ICCBased` profiles keyed by stream reference and declared `/N`, and source-to-sRGB
/// transforms keyed by profile content hash and rendering intent.
///
/// No lock is held while a profile is parsed or a transform compiled, so two threads may both do
/// the work once; the later insert replaces the earlier.
pub(crate) struct DocumentIccCache {
    profiles: Mutex<Profiles>,
    transforms: Mutex<Transforms>,
}

impl DocumentIccCache {
    pub(crate) fn new() -> Self {
        Self {
            profiles: Mutex::new(BoundedEntryCache::with_byte_budget(
                MAX_ENTRIES,
                MAX_PROFILE_BYTES,
                |profile| profile.as_ref().map_or(0, |profile| profile.bytes.len()),
            )),
            transforms: Mutex::new(BoundedEntryCache::with_byte_budget(
                MAX_ENTRIES,
                MAX_PROFILE_BYTES,
                |transform| transform.source_profile.bytes.len(),
            )),
        }
    }

    /// The profile of the stream `reference` declaring `n` components, built by `parse` on the
    /// first request only. A failed parse is remembered too.
    pub(crate) fn profile(
        &self,
        reference: ObjectRef,
        n: i64,
        parse: impl FnOnce() -> Option<IccProfile>,
    ) -> Option<Arc<IccProfile>> {
        let key = (reference, n);
        if let Some(hit) = self.profiles.lock_or_recover().get(&key) {
            return hit.clone();
        }
        let profile = parse().map(Arc::new);
        self.profiles.lock_or_recover().insert(key, profile.clone());
        profile
    }

    /// The source-to-sRGB transform for `profile` under `intent`, and whether this call had to
    /// compile it.
    pub(crate) fn transform(&self, profile: &Arc<IccProfile>, intent: RenderingIntent) -> (Arc<Transform>, bool) {
        let key = (profile.content_hash(), intent);
        if let Some(hit) = self.transforms.lock_or_recover().get(&key) {
            return (Arc::clone(hit), false);
        }
        let transform = Arc::new(Transform::new_srgb_target(Arc::clone(profile), intent));
        self.transforms.lock_or_recover().insert(key, Arc::clone(&transform));
        (transform, true)
    }

    pub(crate) fn clear(&self) {
        self.profiles.lock_or_recover().clear();
        self.transforms.lock_or_recover().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmyk_profile() -> Option<IccProfile> {
        let mut header = vec![0u8; 128];
        header[8..12].copy_from_slice(&0x0400_0000u32.to_be_bytes());
        header[12..16].copy_from_slice(b"prtr");
        header[16..20].copy_from_slice(b"CMYK");
        header[20..24].copy_from_slice(b"Lab ");
        header[36..40].copy_from_slice(b"acsp");
        IccProfile::parse(header, 4)
    }

    #[test]
    fn profile_is_parsed_once_per_reference_and_declared_n_until_cleared() {
        let cache = DocumentIccCache::new();
        let reference = ObjectRef { id: 4, generation: 0 };
        let parses = std::cell::Cell::new(0);
        let parse = || {
            parses.set(parses.get() + 1);
            None
        };
        assert!(cache.profile(reference, 4, parse).is_none());
        assert!(cache.profile(reference, 4, parse).is_none());
        assert_eq!(parses.get(), 1, "a failed parse is remembered");
        assert!(cache.profile(reference, 3, parse).is_none());
        assert_eq!(parses.get(), 2, "the declared /N is part of the key");
        cache.clear();
        assert!(cache.profile(reference, 4, parse).is_none());
        assert_eq!(parses.get(), 3);
    }

    #[test]
    fn transform_is_compiled_once_per_profile_and_intent() {
        let cache = DocumentIccCache::new();
        let profile = Arc::new(cmyk_profile().expect("header-only profile parses"));
        let (first, built) = cache.transform(&profile, RenderingIntent::RelativeColorimetric);
        assert!(built);
        let (again, built) = cache.transform(&profile, RenderingIntent::RelativeColorimetric);
        assert!(!built);
        assert!(Arc::ptr_eq(&first, &again));
        let (_, built) = cache.transform(&profile, RenderingIntent::Perceptual);
        assert!(built, "the intent is part of the key");
    }
}
