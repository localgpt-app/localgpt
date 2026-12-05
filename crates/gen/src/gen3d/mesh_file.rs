//! Mesh files named by their content.
//!
//! The package rules (`package.md`): a stored file is named by the
//! lowercase hex SHA-256 of its bytes plus its extension, sits directly in
//! `assets/`, and its bytes never change. Only such a name promises its
//! bytes, so only such a name may be looked for in more than one folder.

/// The lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The name a mesh file with this digest is stored under.
pub fn stored_name(digest: &str) -> String {
    format!("{digest}.glb")
}

/// Whether a reference is hash-named: no folder, and the part before the
/// first `.` is 64 lowercase hex digits.
pub fn is_hash_named(reference: &str) -> bool {
    if reference.contains('/') || reference.contains('\\') {
        return false;
    }
    let stem = reference.split('.').next().unwrap_or_default();
    stem.len() == 64
        && stem
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The digest a hash-named reference promises.
pub fn digest_of(reference: &str) -> Option<&str> {
    is_hash_named(reference).then(|| reference.split('.').next().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_names_are_64_lowercase_hex_and_flat() {
        let d = sha256_hex(b"x");
        assert!(is_hash_named(&stored_name(&d)));
        assert_eq!(digest_of(&stored_name(&d)), Some(d.as_str()));
        assert!(!is_hash_named(&format!("meshes/{d}.glb")));
        assert!(!is_hash_named(&stored_name(&d.to_uppercase())));
        assert!(!is_hash_named("rock.glb"));
        assert!(!is_hash_named(&format!("{}.glb", &d[..63])));
        assert_eq!(digest_of("rock.glb"), None);
    }
}
