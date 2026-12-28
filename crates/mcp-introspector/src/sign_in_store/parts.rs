//! How a secret is laid out in the parts of a slot.
//!
//! The first part starts with the number of parts and the SHA-256 of the secret. It is written
//! first and deleted last, so a slot without it holds nothing that was written here.

use sha2::{Digest as _, Sha256};

use super::SignInStoreError;
use super::{PartIndex, RecordKey, SecretBytes, SecretStore, SecretStoreError, Slot};

/// Largest part passed to a store; the smallest common limit of the OS stores is above it.
const MAX_PART_LEN: usize = 2048;

/// The number of parts (one byte) and the digest.
const HEADER_LEN: usize = 1 + 32;

/// Largest secret that fits one slot.
pub(super) const MAX_SECRET_LEN: usize = PartIndex::COUNT as usize * MAX_PART_LEN - HEADER_LEN;

/// The parts of one secret; it exists only for a secret that fits a slot.
pub(super) struct SlotImage(Vec<SecretBytes>);

impl SlotImage {
    /// Lays out `secret`.
    pub(super) fn of(secret: &SecretBytes) -> Result<Self, SignInStoreError> {
        let payload = secret.expose();
        let (head, tail) = payload.split_at(payload.len().min(MAX_PART_LEN - HEADER_LEN));
        let rest = tail.chunks(MAX_PART_LEN);
        let count = u8::try_from(1 + rest.len())
            .ok()
            .filter(|count| *count <= PartIndex::COUNT)
            .ok_or(SignInStoreError::TooLarge {
                len: payload.len(),
                max: MAX_SECRET_LEN,
            })?;

        let mut first = Vec::with_capacity(HEADER_LEN + head.len());
        first.push(count);
        first.extend_from_slice(&Sha256::digest(payload));
        first.extend_from_slice(head);
        Ok(Self(
            std::iter::once(SecretBytes::new(first))
                .chain(rest.map(|chunk| SecretBytes::new(chunk.to_vec())))
                .collect(),
        ))
    }

    /// Writes the parts to the empty `slot` and reads each back.
    pub(super) fn write<S: SecretStore>(
        &self,
        store: &S,
        key: &RecordKey,
        slot: Slot,
    ) -> Result<(), SignInStoreError> {
        let numbered = || {
            (0..PartIndex::COUNT)
                .filter_map(PartIndex::new)
                .zip(&self.0)
        };
        for (part, bytes) in numbered() {
            store
                .set(key, slot, part, bytes)
                .map_err(SignInStoreError::Secret)?;
        }
        for (part, bytes) in numbered() {
            let kept = store
                .get(key, slot, part)
                .map_err(SignInStoreError::Secret)?;
            if kept.is_none_or(|kept| kept.expose() != bytes.expose()) {
                return Err(SignInStoreError::ReadBackMismatch);
            }
        }
        Ok(())
    }
}

/// The number of parts the first part of a slot states, if it is well formed.
fn header(first: &[u8]) -> Option<(u8, &[u8; 32], &[u8])> {
    let (&count, rest) = first.split_first()?;
    let (digest, data) = rest.split_first_chunk::<32>()?;
    (1..=PartIndex::COUNT)
        .contains(&count)
        .then_some((count, digest, data))
}

/// Whether `part` is no longer than a part that was written here.
fn within_bound(part: &SecretBytes) -> bool {
    part.expose().len() <= MAX_PART_LEN
}

/// The secret in `slot`, or `None` when a part is missing or too long, or the digest does not
/// match.
pub(super) fn read<S: SecretStore>(
    store: &S,
    key: &RecordKey,
    slot: Slot,
) -> Result<Option<SecretBytes>, SecretStoreError> {
    let Some(first) = store.get(key, slot, PartIndex::FIRST)?.filter(within_bound) else {
        return Ok(None);
    };
    let Some((count, digest, data)) = header(first.expose()) else {
        return Ok(None);
    };
    // Room for every part at once: a buffer that grows leaves copies that are never wiped.
    let mut payload = SecretBytes::with_capacity(usize::from(count) * MAX_PART_LEN);
    payload.extend(data);
    for part in (1..count).filter_map(PartIndex::new) {
        let Some(next) = store.get(key, slot, part)?.filter(within_bound) else {
            return Ok(None);
        };
        payload.extend(next.expose());
    }
    Ok((Sha256::digest(payload.expose())[..] == digest[..]).then_some(payload))
}

/// Deletes the first `count` parts of `slot`, the first part last.
fn delete<S: SecretStore>(
    store: &S,
    key: &RecordKey,
    slot: Slot,
    count: u8,
) -> Result<(), SecretStoreError> {
    for part in (0..count).rev().filter_map(PartIndex::new) {
        store.delete(key, slot, part)?;
    }
    Ok(())
}

/// Deletes every part `slot` can have.
pub(super) fn clear_all<S: SecretStore>(
    store: &S,
    key: &RecordKey,
    slot: Slot,
) -> Result<(), SecretStoreError> {
    delete(store, key, slot, PartIndex::COUNT)
}

/// Deletes the parts the first part of `slot` accounts for: none without it, all of them when it
/// is malformed.
pub(super) fn clear_recorded<S: SecretStore>(
    store: &S,
    key: &RecordKey,
    slot: Slot,
) -> Result<(), SecretStoreError> {
    let Some(first) = store.get(key, slot, PartIndex::FIRST)? else {
        return Ok(());
    };
    let count = header(first.expose()).map_or(PartIndex::COUNT, |(count, _, _)| count);
    delete(store, key, slot, count)
}

#[cfg(test)]
mod tests {
    use super::super::MemorySecretStore;
    use super::*;

    #[test]
    fn the_largest_secret_fills_every_part() {
        assert_eq!(MAX_SECRET_LEN, 65_503);
        let image = SlotImage::of(&SecretBytes::new(vec![0; MAX_SECRET_LEN])).unwrap();
        assert_eq!(image.0.len(), usize::from(PartIndex::COUNT));
        assert!(
            image
                .0
                .iter()
                .all(|part| part.expose().len() == MAX_PART_LEN)
        );
    }

    #[test]
    fn reading_a_secret_never_grows_its_buffer() {
        let store = MemorySecretStore::default();
        let key = RecordKey::new(&url::Url::parse("https://example.test/mcp").unwrap());
        for len in [0, MAX_PART_LEN, MAX_SECRET_LEN] {
            let image = SlotImage::of(&SecretBytes::new(vec![7; len])).unwrap();
            image.write(&store, &key, Slot::A).unwrap();

            let payload = read(&store, &key, Slot::A).unwrap().unwrap();

            assert_eq!(payload.expose().len(), len);
            assert_eq!(payload.capacity(), image.0.len() * MAX_PART_LEN);
        }
    }
}
