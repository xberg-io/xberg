//! ICC profiles and compiled transforms shared by every page and image of one document.

use std::sync::atomic::{AtomicU64, Ordering};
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
    /// Moved on by `clear`, so a profile parsed from what was readable before it is not stored after it.
    epoch: AtomicU64,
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
            epoch: AtomicU64::new(0),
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
        let epoch = self.epoch.load(Ordering::Acquire);
        let profile = parse().map(Arc::new);
        let mut profiles = self.profiles.lock_or_recover();
        if self.epoch.load(Ordering::Acquire) == epoch {
            profiles.insert(key, profile.clone());
        }
        drop(profiles);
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
        self.epoch.fetch_add(1, Ordering::AcqRel);
        self.profiles.lock_or_recover().clear();
        self.transforms.lock_or_recover().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmyk_profile() -> Option<IccProfile> {
        sized_cmyk_profile(128, 0)
    }

    /// A header-only profile padded to `size` bytes; `tag` makes its content its own.
    fn sized_cmyk_profile(size: usize, tag: u8) -> Option<IccProfile> {
        let mut header = vec![tag; size];
        header[..128].fill(0);
        header[40] = tag;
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
    fn a_profile_parsed_across_a_clear_is_not_stored() {
        let cache = DocumentIccCache::new();
        let reference = ObjectRef { id: 4, generation: 0 };
        assert!(
            cache
                .profile(reference, 4, || {
                    cache.clear();
                    None
                })
                .is_none()
        );
        assert!(parses(&cache, 4, || None), "the stale result was stored");
        assert!(!parses(&cache, 4, || None));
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

    /// Whether the cache parses the profile of stream `id` again, storing `profile` if so.
    fn parses(cache: &DocumentIccCache, id: u32, profile: impl FnOnce() -> Option<IccProfile>) -> bool {
        let mut parsed = false;
        cache.profile(ObjectRef { id, generation: 0 }, 4, || {
            parsed = true;
            profile()
        });
        parsed
    }

    #[test]
    fn the_65th_profile_evicts_the_least_recently_used() {
        let cache = DocumentIccCache::new();
        for id in 0..64 {
            assert!(parses(&cache, id, cmyk_profile));
        }
        assert!(!parses(&cache, 0, cmyk_profile), "64 profiles fit");
        assert!(parses(&cache, 64, cmyk_profile));
        assert!(!parses(&cache, 0, cmyk_profile), "a profile just used stays");
        assert!(parses(&cache, 1, cmyk_profile), "the least recently used one went");
    }

    #[test]
    fn the_65th_transform_evicts_the_least_recently_used() {
        let cache = DocumentIccCache::new();
        let built = |tag: u8| {
            let profile = Arc::new(sized_cmyk_profile(128, tag).expect("profile parses"));
            cache.transform(&profile, RenderingIntent::Perceptual).1
        };
        for tag in 0..64 {
            assert!(built(tag));
        }
        assert!(!built(0), "64 transforms fit");
        assert!(built(64));
        assert!(!built(0), "a transform just used stays");
        assert!(built(1), "the least recently used one went");
    }

    /// Two profiles of 12 MiB fit the 32 MiB budget of each map, a third does not.
    #[test]
    fn profiles_past_the_byte_budget_evict_earlier_ones() {
        const SIZE: usize = 12 * 1024 * 1024;
        let cache = DocumentIccCache::new();
        let large = |tag: u8| sized_cmyk_profile(SIZE, tag);
        assert!(parses(&cache, 1, || large(1)));
        assert!(parses(&cache, 2, || large(2)));
        assert!(!parses(&cache, 1, || large(1)), "two fit");
        assert!(parses(&cache, 3, || large(3)));
        assert!(!parses(&cache, 1, || large(1)), "a profile just used stays");
        assert!(parses(&cache, 2, || large(2)), "the least recently used one went");
    }

    /// The transform map holds its source profiles, so the same budget applies to it.
    #[test]
    fn transforms_past_the_byte_budget_evict_earlier_ones() {
        const SIZE: usize = 12 * 1024 * 1024;
        let cache = DocumentIccCache::new();
        let profiles = [1, 2, 3].map(|tag| Arc::new(sized_cmyk_profile(SIZE, tag).expect("profile parses")));
        let built = |index: usize| cache.transform(&profiles[index], RenderingIntent::Perceptual).1;
        assert!(built(0));
        assert!(built(1));
        assert!(!built(0), "two fit");
        assert!(built(2));
        assert!(!built(0), "a transform just used stays");
        assert!(built(1), "the least recently used one went");
    }
}
