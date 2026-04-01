// Copyright 2026, The Android Open Source Project
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Secretkeeper Public Key derivation utility.
//! Utility to generate a serialized CBOR-encoded public key from a seed.
extern crate alloc;

use alloc::vec::Vec;
use bssl_crypto::{
    ec::P256,
    ecdsa,
    hkdf::{HkdfSha256, Salt},
};
use coset::{iana, AsCborValue, CborOrdering, CoseKeyBuilder};
use log::error;

/// Salt for the pseudorandom key derived from the seed blob.
const SECRETKEEPER_PRK_SALT: &[u8; 12] = b"Secretkeeper";
/// Context for the key material expansion.
const SECRETKEEPER_KEYPAIR_CONTEXT: &[u8; 33] = b"AuthGraph Identity Key Derivation";

pub fn derive_secretkeeper_public_key(seed_blob: &[u8]) -> Option<Vec<u8>> {
    if seed_blob.is_empty() {
        error!("Received empty seed for Secretkeeper identity key derivation; cannot proceed.");
        return None;
    }

    let key_material: [u8; 32] = HkdfSha256::derive(
        seed_blob,
        Salt::NonEmpty(SECRETKEEPER_PRK_SALT),
        SECRETKEEPER_KEYPAIR_CONTEXT,
    );
    let priv_key = ecdsa::PrivateKey::<P256>::from_big_endian(&key_material).or_else(|| {
        error!("Failed to parse PrivateKey: invalid material");
        None
    })?;
    let pub_key = priv_key.to_public_key();
    let binding = pub_key.to_x962_uncompressed();
    let point = binding.as_ref();
    let cose_pub_key_builder =
        CoseKeyBuilder::new_ec2_pub_key_sec1_octet_string(iana::EllipticCurve::P_256, point)
            .map_err(|e| {
                error!("Failed to parse SEC1 octet string into cose key: {e}");
            })
            .ok()?;
    let mut cose_pub_key = cose_pub_key_builder.algorithm(iana::Algorithm::ES256).build();

    // This key will be compared byte-by-byte, so guarantee deterministic ordering.
    cose_pub_key.canonicalize(CborOrdering::Lexicographic);

    let cbor_value = cose_pub_key
        .to_cbor_value()
        .map_err(|e| {
            error!("Failed to generate CBOR value: {e:?}");
        })
        .ok()?;
    let mut serialized_bytes = Vec::new();

    ciborium::ser::into_writer(&cbor_value, &mut serialized_bytes)
        .map_err(|e| {
            error!("Failed to serialize COSE Key: {e}");
        })
        .ok()?;

    Some(serialized_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use coset::CoseKey;

    const SAMPLE_SEED_BLOB: &str =
        "cb6b1f17f4e68c2c8d766907bc0f7e18f4923afdea88f05efd2c072770fb71cd";
    const SAMPLE_CBOR_PUBLIC_KEY: &str =
        "a5010203262001215820a643d36b7b67c3bc9b0387284c2ed031969ba87f93306dda78042b32fd8e5ca9225820874c9a2389ac1239a20efea5bffc07cecfbb175063cb28e6fb1a29d199eb120e";

    #[test]
    fn test_derive_empty_seed_fails() {
        assert_eq!(
            derive_secretkeeper_public_key(b""),
            None,
            "Function should handle empty seeds by returning None"
        );
    }

    #[test]
    fn test_derive_is_deterministic() {
        let seed = hex::decode(SAMPLE_SEED_BLOB).expect("Failed to decode sample seed blob");
        let expected_cbor_public_key =
            hex::decode(SAMPLE_CBOR_PUBLIC_KEY).expect("Failed to decode expected CBOR public key");

        assert_eq!(derive_secretkeeper_public_key(&seed), Some(expected_cbor_public_key));
    }

    #[test]
    fn test_output_is_valid_cose_key() {
        let seed = b"test seed";
        let bytes = derive_secretkeeper_public_key(seed).unwrap();

        let value = ciborium::de::from_reader::<coset::cbor::Value, _>(&bytes[..])
            .expect("Failed to parse CBOR");
        let cose_key =
            CoseKey::from_cbor_value(value).expect("Failed to decode COSE_Key from CBOR");

        assert_eq!(cose_key.alg, Some(coset::Algorithm::Assigned(iana::Algorithm::ES256)));
    }
}
