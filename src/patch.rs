//! In-tree binary delta patches for the self-updater (no extra crates).
//!
//! A patch stores the source/target version names, sizes and SHA-256 hashes
//! followed by COPY (offset, length in the old executable) and LITERAL
//! commands. The generator indexes fixed-size windows of the old executable
//! and scans the new one with a rolling hash, so shifted PE sections and data
//! tables still become cheap copies. Applying a patch verifies both the old
//! file hash and the reconstructed file hash.

use crate::sha256::Sha256;
use std::collections::HashMap;

const MAGIC: &[u8; 10] = b"JPDFPATCH\x01";
const COMMAND_COPY: u8 = 1;
const COMMAND_LITERAL: u8 = 2;
const WINDOW: usize = 16;
const HASH_BASE: u64 = 0x0000_0100_0000_01B3;
const MAX_TARGET_SIZE: u64 = 512 * 1024 * 1024;
const MAX_VERSION_LEN: usize = 64;
const DAMAGED: &str = "The update patch is damaged.";
const SOURCE_MISMATCH: &str = "The update patch doesn't match this version of jpdf.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchMetadata {
    pub source_version: String,
    pub target_version: String,
    pub source_size: u64,
    pub target_size: u64,
    pub source_sha256: [u8; 32],
    pub target_sha256: [u8; 32],
}

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize()
}

fn normalize_version(version: &str) -> String {
    let trimmed = version.trim();
    trimmed.strip_prefix('v').unwrap_or(trimmed).to_string()
}

fn window_hash(bytes: &[u8]) -> u64 {
    let mut hash = 0u64;
    for &byte in bytes {
        hash = hash.wrapping_mul(HASH_BASE).wrapping_add(byte as u64);
    }
    hash
}

fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn write_string(out: &mut Vec<u8>, value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > MAX_VERSION_LEN {
        return Err("The update patch version name is invalid.".to_string());
    }
    out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

fn write_copy(out: &mut Vec<u8>, offset: usize, len: usize) {
    out.push(COMMAND_COPY);
    write_varint(out, offset as u64);
    write_varint(out, len as u64);
}

fn write_literal(out: &mut Vec<u8>, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    out.push(COMMAND_LITERAL);
    write_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// Build a patch that reconstructs `new` from `old`.
pub fn create_patch(
    old: &[u8],
    new: &[u8],
    source_version: &str,
    target_version: &str,
) -> Result<Vec<u8>, String> {
    if new.len() as u64 > MAX_TARGET_SIZE {
        return Err("The new executable is too large for an update patch.".to_string());
    }
    let source_version = normalize_version(source_version);
    let target_version = normalize_version(target_version);
    let source_hash = sha256_bytes(old);
    let target_hash = sha256_bytes(new);
    let mut out = Vec::with_capacity(128 + new.len() / 16);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(old.len() as u64).to_le_bytes());
    out.extend_from_slice(&(new.len() as u64).to_le_bytes());
    out.extend_from_slice(&source_hash);
    out.extend_from_slice(&target_hash);
    write_string(&mut out, &source_version)?;
    write_string(&mut out, &target_version)?;

    if new.len() < WINDOW {
        write_literal(&mut out, new);
        return Ok(out);
    }
    let mut index: HashMap<u64, usize> =
        HashMap::with_capacity((old.len() / WINDOW).saturating_add(1));
    if old.len() >= WINDOW {
        for offset in (0..=old.len() - WINDOW).step_by(WINDOW) {
            index
                .entry(window_hash(&old[offset..offset + WINDOW]))
                .or_insert(offset);
        }
    }
    if index.is_empty() {
        write_literal(&mut out, new);
        return Ok(out);
    }

    let high_power = HASH_BASE.wrapping_pow((WINDOW - 1) as u32);
    let mut hash = window_hash(&new[..WINDOW]);
    let mut pos = 0usize;
    let mut literal_start = 0usize;
    while pos + WINDOW <= new.len() {
        if let Some(&old_offset) = index.get(&hash)
            && old[old_offset..old_offset + WINDOW] == new[pos..pos + WINDOW]
        {
            let mut len = WINDOW;
            while old_offset + len < old.len()
                && pos + len < new.len()
                && old[old_offset + len] == new[pos + len]
            {
                len += 1;
            }
            if pos > literal_start {
                write_literal(&mut out, &new[literal_start..pos]);
            }
            write_copy(&mut out, old_offset, len);
            pos += len;
            literal_start = pos;
            if pos + WINDOW <= new.len() {
                hash = window_hash(&new[pos..pos + WINDOW]);
            }
            continue;
        }
        if pos + WINDOW < new.len() {
            hash = hash
                .wrapping_sub((new[pos] as u64).wrapping_mul(high_power))
                .wrapping_mul(HASH_BASE)
                .wrapping_add(new[pos + WINDOW] as u64);
        }
        pos += 1;
    }
    if literal_start < new.len() {
        write_literal(&mut out, &new[literal_start..]);
    }
    Ok(out)
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Reader { data, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| DAMAGED.to_string())?;
        if end > self.data.len() {
            return Err(DAMAGED.to_string());
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let slice = self.take(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.array::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.array::<2>()?))
    }

    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.array::<8>()?))
    }

    fn varint(&mut self) -> Result<u64, String> {
        let mut result = 0u64;
        let mut shift = 0u32;
        loop {
            let byte = self.u8()?;
            if shift >= 64 || (shift == 63 && byte > 1) {
                return Err(DAMAGED.to_string());
            }
            result |= ((byte & 0x7F) as u64) << shift;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
        }
    }

    fn version(&mut self) -> Result<String, String> {
        let len = self.u16()? as usize;
        if len == 0 || len > MAX_VERSION_LEN {
            return Err(DAMAGED.to_string());
        }
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| DAMAGED.to_string())
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }
}

fn parse_header(reader: &mut Reader<'_>) -> Result<PatchMetadata, String> {
    if reader.take(MAGIC.len())? != MAGIC {
        return Err("The update patch has an unsupported format.".to_string());
    }
    let source_size = reader.u64()?;
    let target_size = reader.u64()?;
    if target_size > MAX_TARGET_SIZE {
        return Err("The update patch is too large.".to_string());
    }
    let source_sha256 = reader.array::<32>()?;
    let target_sha256 = reader.array::<32>()?;
    let source_version = reader.version()?;
    let target_version = reader.version()?;
    Ok(PatchMetadata {
        source_version,
        target_version,
        source_size,
        target_size,
        source_sha256,
        target_sha256,
    })
}

/// Read and validate a patch header without applying the patch.
pub fn patch_metadata(patch: &[u8]) -> Result<PatchMetadata, String> {
    let mut reader = Reader::new(patch);
    parse_header(&mut reader)
}

/// Validate the full command stream before reserving the output buffer so a
/// damaged header can't trigger a huge allocation before failing.
fn validate_commands(
    reader: &mut Reader<'_>,
    source_len: u64,
    target_size: usize,
) -> Result<(), String> {
    let mut produced = 0usize;
    while produced < target_size {
        let tag = reader.u8()?;
        match tag {
            COMMAND_COPY => {
                let offset = reader.varint()?;
                let len = reader.varint()?;
                if len == 0 {
                    return Err(DAMAGED.to_string());
                }
                let end = offset.checked_add(len).ok_or_else(|| DAMAGED.to_string())?;
                if end > source_len {
                    return Err(DAMAGED.to_string());
                }
                let len = usize::try_from(len).map_err(|_| DAMAGED.to_string())?;
                if len > target_size - produced {
                    return Err(DAMAGED.to_string());
                }
                produced += len;
            }
            COMMAND_LITERAL => {
                let len = reader.varint()?;
                if len == 0 {
                    return Err(DAMAGED.to_string());
                }
                let len = usize::try_from(len).map_err(|_| DAMAGED.to_string())?;
                if len > target_size - produced {
                    return Err(DAMAGED.to_string());
                }
                reader.take(len)?;
                produced += len;
            }
            _ => return Err(DAMAGED.to_string()),
        }
    }
    if reader.remaining() != 0 {
        return Err(DAMAGED.to_string());
    }
    Ok(())
}

/// Apply `patch` to `old`, verifying source/target hashes and sizes.
pub fn apply_patch(old: &[u8], patch: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = Reader::new(patch);
    let metadata = parse_header(&mut reader)?;
    if metadata.source_size != old.len() as u64 || sha256_bytes(old) != metadata.source_sha256 {
        return Err(SOURCE_MISMATCH.to_string());
    }
    let target_size = usize::try_from(metadata.target_size).map_err(|_| DAMAGED.to_string())?;
    let source_len = old.len() as u64;
    let command_start = reader.pos;
    validate_commands(&mut reader, source_len, target_size)?;
    reader.pos = command_start;
    let mut out = Vec::new();
    out.try_reserve_exact(target_size)
        .map_err(|_| "Not enough memory to apply the update patch.".to_string())?;
    while out.len() < target_size {
        let tag = reader.u8()?;
        match tag {
            COMMAND_COPY => {
                let offset = reader.varint()?;
                let len = reader.varint()?;
                if len == 0 {
                    return Err(DAMAGED.to_string());
                }
                let end = offset.checked_add(len).ok_or_else(|| DAMAGED.to_string())?;
                if end > source_len {
                    return Err(DAMAGED.to_string());
                }
                let len = usize::try_from(len).map_err(|_| DAMAGED.to_string())?;
                if len > target_size - out.len() {
                    return Err(DAMAGED.to_string());
                }
                let offset = usize::try_from(offset).map_err(|_| DAMAGED.to_string())?;
                out.extend_from_slice(&old[offset..offset + len]);
            }
            COMMAND_LITERAL => {
                let len = reader.varint()?;
                if len == 0 {
                    return Err(DAMAGED.to_string());
                }
                let len = usize::try_from(len).map_err(|_| DAMAGED.to_string())?;
                if len > target_size - out.len() {
                    return Err(DAMAGED.to_string());
                }
                let bytes = reader.take(len)?;
                out.extend_from_slice(bytes);
            }
            _ => return Err(DAMAGED.to_string()),
        }
    }
    if reader.remaining() != 0 {
        return Err(DAMAGED.to_string());
    }
    if sha256_bytes(&out) != metadata.target_sha256 {
        return Err(DAMAGED.to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sha256::hex_digest;

    fn pattern(len: usize, seed: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        let mut state = seed as u64 | 1;
        for _ in 0..len {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            out.push((state >> 33) as u8);
        }
        out
    }

    #[test]
    fn patch_round_trips_shifted_and_edited_data() {
        let mut old = b"MZ".to_vec();
        old.extend_from_slice(&pattern(200_000, 7));
        let mut new = b"MZ".to_vec();
        // Changed code plus an insertion that shifts the rest of the image.
        new.extend_from_slice(&pattern(1_200, 9));
        new.extend_from_slice(&pattern(8_000, 11));
        new.extend_from_slice(&old[2..80_000]);
        new[20_000] ^= 0x55;
        new.extend_from_slice(&pattern(600, 13));
        new.extend_from_slice(&old[81_000..]);
        let patch = create_patch(&old, &new, "v1.0.1", "v1.0.2").unwrap();
        let metadata = patch_metadata(&patch).unwrap();
        assert_eq!(metadata.source_version, "1.0.1");
        assert_eq!(metadata.target_version, "1.0.2");
        assert_eq!(metadata.source_size, old.len() as u64);
        assert_eq!(metadata.target_size, new.len() as u64);
        assert_eq!(metadata.source_sha256, sha256_bytes(&old));
        assert_eq!(metadata.target_sha256, sha256_bytes(&new));
        assert!(
            patch.len() < new.len() / 4,
            "patch {} should be much smaller than {}",
            patch.len(),
            new.len()
        );
        assert_eq!(apply_patch(&old, &patch).unwrap(), new);
    }

    #[test]
    fn patch_handles_tiny_and_identical_inputs() {
        let tiny = b"MZtiny".to_vec();
        let patch = create_patch(&tiny, &tiny, "1.0.0", "1.0.1").unwrap();
        assert_eq!(apply_patch(&tiny, &patch).unwrap(), tiny);
        let old = pattern(4096, 3);
        let patch = create_patch(&old, &old, "1.0.0", "1.0.1").unwrap();
        assert!(
            patch.len() < 200,
            "identical patch was {} bytes",
            patch.len()
        );
        assert_eq!(apply_patch(&old, &patch).unwrap(), old);
        let empty_old: Vec<u8> = Vec::new();
        let patch = create_patch(&empty_old, b"MZnew", "1.0.0", "1.0.1").unwrap();
        assert_eq!(apply_patch(&empty_old, &patch).unwrap(), b"MZnew");
    }

    #[test]
    fn patch_rejects_wrong_source_corruption_and_truncation() {
        let old = pattern(32_000, 1);
        let mut new = old.clone();
        new[100] ^= 0xFF;
        let patch = create_patch(&old, &new, "1.0.0", "1.0.1").unwrap();
        let mut wrong_old = old.clone();
        wrong_old[123] ^= 1;
        assert_eq!(
            apply_patch(&wrong_old, &patch).unwrap_err(),
            SOURCE_MISMATCH
        );

        let mut corrupted = patch.clone();
        let last = corrupted.len() - 1;
        corrupted[last] ^= 0x40;
        assert_eq!(apply_patch(&old, &corrupted).unwrap_err(), DAMAGED);

        for cut in [0, 5, patch.len() - 1] {
            assert!(apply_patch(&old, &patch[..cut]).is_err());
        }
        assert!(patch_metadata(b"not a patch").is_err());
        assert!(patch_metadata(&patch[..12]).is_err());
        let digest = format!(
            "sha256:{}",
            hex_digest(&patch_metadata(&patch).unwrap().target_sha256)
        );
        assert!(digest.starts_with("sha256:"));
    }

    #[test]
    fn patch_rejects_malformed_commands_before_allocating() {
        let old = pattern(64, 2);
        let raw_patch = |target_size: u64, commands: &[u8]| {
            let mut patch = Vec::new();
            patch.extend_from_slice(MAGIC);
            patch.extend_from_slice(&(old.len() as u64).to_le_bytes());
            patch.extend_from_slice(&target_size.to_le_bytes());
            patch.extend_from_slice(&sha256_bytes(&old));
            patch.extend_from_slice(&[0u8; 32]);
            write_string(&mut patch, "1.0.0").unwrap();
            write_string(&mut patch, "1.0.1").unwrap();
            patch.extend_from_slice(commands);
            patch
        };

        // An empty command stream claiming a 512 MiB target is rejected
        // before any output capacity is reserved.
        assert_eq!(
            apply_patch(&old, &raw_patch(MAX_TARGET_SIZE, &[])).unwrap_err(),
            DAMAGED
        );

        let mut zero_copy = vec![COMMAND_COPY];
        write_varint(&mut zero_copy, 0);
        write_varint(&mut zero_copy, 0);
        assert_eq!(
            apply_patch(&old, &raw_patch(1, &zero_copy)).unwrap_err(),
            DAMAGED
        );

        let mut out_of_bounds = vec![COMMAND_COPY];
        write_varint(&mut out_of_bounds, 0);
        write_varint(&mut out_of_bounds, old.len() as u64 + 1);
        assert_eq!(
            apply_patch(&old, &raw_patch(1, &out_of_bounds)).unwrap_err(),
            DAMAGED
        );

        assert_eq!(
            apply_patch(&old, &raw_patch(1, &[COMMAND_LITERAL, 0])).unwrap_err(),
            DAMAGED
        );
        assert_eq!(
            apply_patch(
                &old,
                &raw_patch(1, &[COMMAND_LITERAL, 1, b'X', COMMAND_LITERAL])
            )
            .unwrap_err(),
            DAMAGED
        );

        let mut too_large = raw_patch(MAX_TARGET_SIZE + 1, &[]);
        assert_eq!(
            apply_patch(&old, &too_large).unwrap_err(),
            "The update patch is too large."
        );
        too_large.truncate(12);
        assert!(patch_metadata(&too_large).is_err());
    }
}
