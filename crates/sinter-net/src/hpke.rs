//! Pure-Rust HPKE (RFC 9180) provider for rustls Encrypted Client Hello.
//!
//! rustls ships HPKE only for its aws-lc-rs backend; sinter uses the `ring`
//! backend, so this adapts the RustCrypto-based `hpke` crate to rustls' `Hpke`
//! trait. Suites: DHKEM(X25519, HKDF-SHA256) with HKDF-SHA256 and
//! AES-128-GCM, AES-256-GCM or ChaCha20-Poly1305 — what ECH deployments
//! (Cloudflare and others) publish today.

use std::fmt;
use std::marker::PhantomData;

use hpke::aead::{Aead as AeadTrait, AeadCtxR, AeadCtxS, AesGcm128, AesGcm256, ChaCha20Poly1305};
use hpke::kdf::HkdfSha256;
use hpke::kem::X25519HkdfSha256;
use hpke::{Deserializable, Kem as KemTrait, OpModeR, OpModeS, Serializable};
use rand_core::{OsRng, UnwrapErr};
use rustls::Error;
use rustls::crypto::hpke::{
    EncapsulatedSecret, Hpke, HpkeOpener, HpkePrivateKey, HpkePublicKey, HpkeSealer, HpkeSuite,
};
// rustls exposes the HPKE identifiers only through its `internal` module.
use rustls::internal::msgs::enums::{HpkeAead, HpkeKdf, HpkeKem};
use rustls::internal::msgs::handshake::HpkeSymmetricCipherSuite;

type Kem = X25519HkdfSha256;
type Kdf = HkdfSha256;

fn hpke_err(e: hpke::HpkeError) -> Error {
    Error::General(format!("hpke: {e}"))
}

/// One HPKE suite over X25519 / HKDF-SHA256 with AEAD `A`.
pub struct X25519Suite<A> {
    aead: HpkeAead,
    _aead: PhantomData<fn() -> A>,
}

impl<A> fmt::Debug for X25519Suite<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "X25519Suite({:?})", self.aead)
    }
}

pub static X25519_AES128: X25519Suite<AesGcm128> = X25519Suite {
    aead: HpkeAead::AES_128_GCM,
    _aead: PhantomData,
};
pub static X25519_AES256: X25519Suite<AesGcm256> = X25519Suite {
    aead: HpkeAead::AES_256_GCM,
    _aead: PhantomData,
};
pub static X25519_CHACHA: X25519Suite<ChaCha20Poly1305> = X25519Suite {
    aead: HpkeAead::CHACHA20_POLY_1305,
    _aead: PhantomData,
};

/// All supported suites, in preference order.
pub static ALL_SUITES: &[&dyn Hpke] = &[&X25519_AES128, &X25519_AES256, &X25519_CHACHA];

struct Sealer<A: AeadTrait>(AeadCtxS<A, Kdf, Kem>);
struct Opener<A: AeadTrait>(AeadCtxR<A, Kdf, Kem>);

impl<A: AeadTrait> fmt::Debug for Sealer<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HpkeSealer")
    }
}

impl<A: AeadTrait> fmt::Debug for Opener<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HpkeOpener")
    }
}

impl<A: AeadTrait + 'static> HpkeSealer for Sealer<A>
where
    AeadCtxS<A, Kdf, Kem>: Send + Sync,
{
    fn seal(&mut self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.seal(plaintext, aad).map_err(hpke_err)
    }
}

impl<A: AeadTrait + 'static> HpkeOpener for Opener<A>
where
    AeadCtxR<A, Kdf, Kem>: Send + Sync,
{
    fn open(&mut self, aad: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.open(ciphertext, aad).map_err(hpke_err)
    }
}

fn public_key(pk: &HpkePublicKey) -> Result<<Kem as KemTrait>::PublicKey, Error> {
    <Kem as KemTrait>::PublicKey::from_bytes(&pk.0).map_err(hpke_err)
}

fn private_key(sk: &HpkePrivateKey) -> Result<<Kem as KemTrait>::PrivateKey, Error> {
    <Kem as KemTrait>::PrivateKey::from_bytes(sk.secret_bytes()).map_err(hpke_err)
}

fn encapped(enc: &EncapsulatedSecret) -> Result<<Kem as KemTrait>::EncappedKey, Error> {
    <Kem as KemTrait>::EncappedKey::from_bytes(&enc.0).map_err(hpke_err)
}

impl<A: AeadTrait + 'static> Hpke for X25519Suite<A>
where
    AeadCtxS<A, Kdf, Kem>: Send + Sync,
    AeadCtxR<A, Kdf, Kem>: Send + Sync,
{
    fn seal(
        &self,
        info: &[u8],
        aad: &[u8],
        plaintext: &[u8],
        pub_key: &HpkePublicKey,
    ) -> Result<(EncapsulatedSecret, Vec<u8>), Error> {
        let (enc, mut sealer) = self.setup_sealer(info, pub_key)?;
        Ok((enc, sealer.seal(aad, plaintext)?))
    }

    fn setup_sealer(
        &self,
        info: &[u8],
        pub_key: &HpkePublicKey,
    ) -> Result<(EncapsulatedSecret, Box<dyn HpkeSealer + 'static>), Error> {
        let pk = public_key(pub_key)?;
        let (enc, ctx) =
            hpke::setup_sender::<A, Kdf, Kem, _>(&OpModeS::Base, &pk, info, &mut UnwrapErr(OsRng))
                .map_err(hpke_err)?;
        Ok((
            EncapsulatedSecret(enc.to_bytes().to_vec()),
            Box::new(Sealer(ctx)),
        ))
    }

    fn open(
        &self,
        enc: &EncapsulatedSecret,
        info: &[u8],
        aad: &[u8],
        ciphertext: &[u8],
        secret_key: &HpkePrivateKey,
    ) -> Result<Vec<u8>, Error> {
        self.setup_opener(enc, info, secret_key)?
            .open(aad, ciphertext)
    }

    fn setup_opener(
        &self,
        enc: &EncapsulatedSecret,
        info: &[u8],
        secret_key: &HpkePrivateKey,
    ) -> Result<Box<dyn HpkeOpener + 'static>, Error> {
        let sk = private_key(secret_key)?;
        let enc = encapped(enc)?;
        let ctx = hpke::setup_receiver::<A, Kdf, Kem>(&OpModeR::Base, &sk, &enc, info)
            .map_err(hpke_err)?;
        Ok(Box::new(Opener(ctx)))
    }

    fn generate_key_pair(&self) -> Result<(HpkePublicKey, HpkePrivateKey), Error> {
        let (sk, pk) = Kem::gen_keypair(&mut UnwrapErr(OsRng));
        Ok((
            HpkePublicKey(pk.to_bytes().to_vec()),
            HpkePrivateKey::from(sk.to_bytes().to_vec()),
        ))
    }

    fn suite(&self) -> HpkeSuite {
        HpkeSuite {
            kem: HpkeKem::DHKEM_X25519_HKDF_SHA256,
            sym: HpkeSymmetricCipherSuite {
                kdf_id: HpkeKdf::HKDF_SHA256,
                aead_id: self.aead,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_all_suites() {
        for suite in ALL_SUITES {
            let (pk, sk) = suite.generate_key_pair().unwrap();
            let (enc, ct) = suite.seal(b"info", b"aad", b"hello ech", &pk).unwrap();
            assert_eq!(
                suite.open(&enc, b"info", b"aad", &ct, &sk).unwrap(),
                b"hello ech"
            );
            assert!(
                suite.open(&enc, b"info", b"other", &ct, &sk).is_err(),
                "aad is authenticated"
            );
        }
    }

    /// RFC 9180 test vector A.1.1 (X25519, HKDF-SHA256, AES-128-GCM), first sequence number.
    #[test]
    fn rfc9180_vector_open() {
        let hex = |s: &str| {
            (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect::<Vec<_>>()
        };
        let sk = HpkePrivateKey::from(hex(
            "4612c550263fc8ad58375df3f557aac531d26850903e55a9f23f21d8534e8ac8",
        ));
        let enc = EncapsulatedSecret(hex(
            "37fda3567bdbd628e88668c3c8d7e97d1d1253b6d4ea6d44c150f741f1bf4431",
        ));
        let info = hex("4f6465206f6e2061204772656369616e2055726e");
        let aad = hex("436f756e742d30");
        let ct = hex(
            "f938558b5d72f1a23810b4be2ab4f84331acc02fc97babc53a52ae8218a355a96d8770ac83d07bea87e13c512a",
        );
        let pt = X25519_AES128.open(&enc, &info, &aad, &ct, &sk).unwrap();
        assert_eq!(
            pt,
            hex("4265617574792069732074727574682c20747275746820626561757479")
        );
    }
}
