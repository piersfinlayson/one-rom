// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! PKCS#8 PEM key files for tests, generated on each run so that no private
//! key is committed. The library's tests and the binary's tests each include
//! this file.
//!
//! The tests of a key the CLI rejects read only its algorithm or PEM label, so
//! random bytes stand in for its key and its encrypted data.

use ed25519_dalek::SigningKey;
use ed25519_dalek::pkcs8::EncodePrivateKey;
use pkcs8::der::asn1::{AnyRef, ObjectIdentifier, OctetStringRef};
use pkcs8::der::pem::{self, LineEnding, PemLabel};
use pkcs8::der::{Encode, Tag};
use pkcs8::pkcs5::{self, pbes1, pbes2};
use pkcs8::{EncryptedPrivateKeyInfo, EncryptedPrivateKeyInfoRef, PrivateKeyInfoRef};

const DES_EDE3_CBC_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.3.7");
const X25519_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.101.110");
const EC_PUBLIC_KEY_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
const PRIME256V1_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");

/// openssl's default PBKDF2 iteration count.
const ITERATIONS: u32 = 2048;

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).unwrap();
    bytes
}

fn der(value: impl Encode) -> Vec<u8> {
    value.to_der().unwrap()
}

fn octets(bytes: &[u8]) -> Vec<u8> {
    der(OctetStringRef::new(bytes).unwrap())
}

fn sequence(parts: &[Vec<u8>]) -> Vec<u8> {
    der(AnyRef::new(Tag::Sequence, &parts.concat()).unwrap())
}

fn to_pem(label: &str, der: &[u8]) -> String {
    pem::encode_string(label, LineEnding::LF, der).unwrap()
}

/// `key` encrypted with `pin` under `params`.
fn encrypted(key: &SigningKey, pin: &str, params: pbes2::Parameters) -> String {
    let der = key.to_pkcs8_der().unwrap();
    let document = PrivateKeyInfoRef::try_from(der.as_bytes())
        .unwrap()
        .encrypt_with_params(params, pin)
        .unwrap();
    to_pem(EncryptedPrivateKeyInfoRef::PEM_LABEL, document.as_bytes())
}

/// `key` encrypted with `pin` as `openssl pkcs8 -topk8 -scrypt` does, with
/// scrypt and AES-256-CBC.
pub fn scrypt(key: &SigningKey, pin: &str) -> String {
    let scrypt = pkcs5::scrypt::Params::new(14, 8, 1).unwrap();
    let params =
        pbes2::Parameters::generate_scrypt_aes256cbc(scrypt, &random::<16>(), random()).unwrap();
    encrypted(key, pin, params)
}

/// `key` encrypted with `pin` as `openssl genpkey -aes-256-cbc` does, with
/// PBKDF2-SHA256 and AES-256-CBC.
pub fn pbkdf2(key: &SigningKey, pin: &str) -> String {
    let params =
        pbes2::Parameters::generate_pbkdf2_sha256_aes256cbc(ITERATIONS, &random::<16>(), random())
            .unwrap();
    encrypted(key, pin, params)
}

/// An encrypted key file using PBES1 with MD5 and DES.
pub fn pbes1() -> String {
    let data = random::<48>();
    let info = EncryptedPrivateKeyInfo {
        encryption_algorithm: pkcs5::EncryptionScheme::Pbes1(pbes1::Algorithm {
            encryption: pbes1::EncryptionScheme::PbeWithMd5AndDesCbc,
            parameters: pbes1::Parameters {
                salt: random(),
                iteration_count: ITERATIONS as u16,
            },
        }),
        encrypted_data: OctetStringRef::new(&data).unwrap(),
    };
    to_pem(EncryptedPrivateKeyInfoRef::PEM_LABEL, &der(info))
}

/// An encrypted key file using PBES2 with PBKDF2-SHA256 and triple DES. It's
/// built by hand because pkcs5 can't build it without enabling its `3des`
/// feature, which would also let the CLI under test decrypt it.
pub fn triple_des() -> String {
    let kdf =
        pbes2::Kdf::from(pbes2::Pbkdf2Params::hmac_sha256(ITERATIONS, &random::<16>()).unwrap());
    let scheme = sequence(&[der(DES_EDE3_CBC_OID), octets(&random::<8>())]);
    let algorithm = sequence(&[der(pbes2::PBES2_OID), sequence(&[der(kdf), scheme])]);
    let info = sequence(&[algorithm, octets(&random::<48>())]);
    to_pem(EncryptedPrivateKeyInfoRef::PEM_LABEL, &info)
}

/// An unencrypted PKCS#8 key file with the algorithm identifier `algorithm`.
fn private_key_info(algorithm: Vec<u8>, key: Vec<u8>) -> String {
    let info = sequence(&[der(0u8), algorithm, octets(&key)]);
    to_pem("PRIVATE KEY", &info)
}

/// A SEC1 EC private key.
fn ec_private_key() -> Vec<u8> {
    sequence(&[der(1u8), octets(&random::<32>())])
}

/// An X25519 key file.
pub fn x25519() -> String {
    private_key_info(sequence(&[der(X25519_OID)]), octets(&random::<32>()))
}

/// A P-256 key file.
pub fn p256() -> String {
    let algorithm = sequence(&[der(EC_PUBLIC_KEY_OID), der(PRIME256V1_OID)]);
    private_key_info(algorithm, ec_private_key())
}

/// A P-256 key file in SEC1's form rather than PKCS#8's.
pub fn sec1() -> String {
    to_pem("EC PRIVATE KEY", &ec_private_key())
}
