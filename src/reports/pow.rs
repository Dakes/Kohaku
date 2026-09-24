//! Proof of work: challenges MACed under a per-boot key, their verification and the
//! used-nonce set (report-submission: Proof of work; change report-submission D3).
//!
//! A challenge is the base64url (no padding) of `purpose(1) ‖ project_id(8) ‖
//! report(8) ‖ nonce(16) ‖ difficulty(1) ‖ expiry(8) ‖ MAC(32)`, integers big-endian.
//! A solution is `<challenge>.<counter>`, the counter 1 to 20 ASCII digits, such that
//! SHA-256 of the challenge text followed by the counter text has at least the
//! purpose's number of leading zero bits.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

use crate::keys::{KEY_BYTES, PerBootKey, Purpose, RandomSourceError, random_bytes};

/// A challenge is valid this long after it is issued.
pub const LIFETIME: i64 = 10 * 60;

/// Consumed nonces held at most, all purposes together.
pub const USED_CAP: usize = 200_000;

/// Leading zero bits a `submit` solution needs: 2^19 digests on average. Measured over
/// 200 challenges in headless Chrome 151 with 6x CPU throttling (Lighthouse's low-end
/// phone profile): median 0.64 s, p95 2.23 s, max 3.63 s; 20 bits would double that.
pub const SUBMIT_DIFFICULTY: u8 = 19;

/// Leading zero bits a `plus_one` solution needs: a quarter of `submit`'s work, so,
/// extrapolated from its measurement, a median of 0.16 s and a p95 of 0.56 s; a vote is
/// lighter than a report but still costs every voter something.
pub const PLUS_ONE_DIFFICULTY: u8 = 17;

pub const NONCE_BYTES: usize = 16;
const SIGNED_BYTES: usize = 1 + 8 + 8 + NONCE_BYTES + 1 + 8;
const CHALLENGE_BYTES: usize = SIGNED_BYTES + KEY_BYTES;

/// What a solved challenge buys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowPurpose {
    Submit,
    /// Sending an email code (reporter-verification): the same cost as a submission.
    EmailCode,
    /// A "+1", bound to the report number (plus-one).
    PlusOne,
}

impl PowPurpose {
    fn byte(self) -> u8 {
        match self {
            PowPurpose::Submit => 1,
            PowPurpose::EmailCode => 2,
            PowPurpose::PlusOne => 3,
        }
    }

    /// The difficulty the server checks; the one in a challenge is only a hint.
    pub fn difficulty(self) -> u8 {
        match self {
            PowPurpose::Submit | PowPurpose::EmailCode => SUBMIT_DIFFICULTY,
            PowPurpose::PlusOne => PLUS_ONE_DIFFICULTY,
        }
    }

    /// The name in `?purpose=`.
    pub fn parse(text: &str) -> Option<PowPurpose> {
        match text {
            "submit" => Some(PowPurpose::Submit),
            "email_code" => Some(PowPurpose::EmailCode),
            "plus_one" => Some(PowPurpose::PlusOne),
            _ => None,
        }
    }
}

/// What a challenge is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub purpose: PowPurpose,
    pub project_id: i64,
    /// The report number for purposes about one report; 0 otherwise.
    pub report: i64,
}

/// A refused solution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowError {
    /// Malformed, forged, for something else, expired, unsolved or already used.
    Invalid,
    /// The used set is full of unexpired nonces: 503.
    Full,
}

/// The per-boot challenge key and the consumed nonces.
pub struct Pow {
    key: PerBootKey,
    used: Mutex<HashMap<[u8; NONCE_BYTES], i64>>,
}

impl Pow {
    pub fn new() -> Result<Pow, RandomSourceError> {
        Ok(Pow {
            key: PerBootKey::generate()?,
            used: Mutex::new(HashMap::new()),
        })
    }

    /// A new challenge for `binding`, valid [`LIFETIME`] from `now`.
    pub fn challenge(&self, binding: Binding, now: i64) -> Result<String, RandomSourceError> {
        let mut nonce = [0u8; NONCE_BYTES];
        random_bytes(&mut nonce)?;
        let mut bytes = Vec::with_capacity(CHALLENGE_BYTES);
        bytes.push(binding.purpose.byte());
        bytes.extend_from_slice(&binding.project_id.to_be_bytes());
        bytes.extend_from_slice(&binding.report.to_be_bytes());
        bytes.extend_from_slice(&nonce);
        bytes.push(binding.purpose.difficulty());
        bytes.extend_from_slice(&(now + LIFETIME).to_be_bytes());
        let mac = self.key.mac(Purpose::Pow, &[&bytes]);
        bytes.extend_from_slice(&mac);
        Ok(URL_SAFE_NO_PAD.encode(bytes))
    }

    /// Checks `solution` against `binding` at `now`, then consumes its nonce: at most
    /// one call ever accepts a given challenge.
    pub fn verify(&self, solution: &str, binding: Binding, now: i64) -> Result<(), PowError> {
        let (challenge, counter) = solution.split_once('.').ok_or(PowError::Invalid)?;
        if counter.is_empty() || counter.len() > 20 || !counter.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(PowError::Invalid);
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(challenge)
            .map_err(|_| PowError::Invalid)?;
        if bytes.len() != CHALLENGE_BYTES {
            return Err(PowError::Invalid);
        }
        let (signed, mac) = bytes.split_at(SIGNED_BYTES);
        if !self.key.verify(Purpose::Pow, &[signed], mac) {
            return Err(PowError::Invalid);
        }
        let field = |range: std::ops::Range<usize>| {
            i64::from_be_bytes(signed[range].try_into().expect("an 8-byte field"))
        };
        let nonce: [u8; NONCE_BYTES] = signed[17..33].try_into().expect("a 16-byte field");
        let expiry = field(34..42);
        let bound = signed[0] == binding.purpose.byte()
            && field(1..9) == binding.project_id
            && field(9..17) == binding.report;
        if !bound || expiry <= now {
            return Err(PowError::Invalid);
        }
        if leading_zero_bits(challenge, counter) < u32::from(binding.purpose.difficulty()) {
            return Err(PowError::Invalid);
        }
        self.consume(nonce, expiry, now)
    }

    /// Marks a single-use value other than a nonce (a verification id) used until
    /// `expiry`, in the same capped set; [`Pow::release`] undoes it.
    pub fn reserve(&self, key: [u8; NONCE_BYTES], expiry: i64, now: i64) -> Result<(), PowError> {
        self.consume(key, expiry, now)
    }

    /// Forgets a reserved value whose use failed.
    pub fn release(&self, key: [u8; NONCE_BYTES]) {
        self.used
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key);
    }

    /// Records `nonce` until `expiry`; refuses one already recorded.
    fn consume(&self, nonce: [u8; NONCE_BYTES], expiry: i64, now: i64) -> Result<(), PowError> {
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        if used.contains_key(&nonce) {
            return Err(PowError::Invalid);
        }
        if used.len() >= USED_CAP {
            used.retain(|_, until| *until > now);
            if used.len() >= USED_CAP {
                return Err(PowError::Full);
            }
        }
        used.insert(nonce, expiry);
        Ok(())
    }

    /// Forgets expired nonces (the scheduler's sweep).
    pub fn sweep(&self, now: i64) {
        self.used
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, until| *until > now);
    }

    /// Nonces held.
    pub fn used_len(&self) -> usize {
        self.used
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

/// Leading zero bits of SHA-256(`challenge` ‖ `counter`).
pub fn leading_zero_bits(challenge: &str, counter: &str) -> u32 {
    let mut hasher = Sha256::new();
    hasher.update(challenge.as_bytes());
    hasher.update(counter.as_bytes());
    let digest = hasher.finalize();
    let mut bits = 0;
    for byte in digest {
        if byte == 0 {
            bits += 8;
        } else {
            return bits + byte.leading_zeros();
        }
    }
    bits
}

/// Finds a counter for `challenge` with `difficulty` leading zero bits (tests, docs).
pub fn solve(challenge: &str, difficulty: u8) -> String {
    (0u64..)
        .map(|counter| counter.to_string())
        .find(|counter| leading_zero_bits(challenge, counter) >= u32::from(difficulty))
        .map(|counter| format!("{challenge}.{counter}"))
        .expect("some counter solves any challenge")
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn submit(project_id: i64) -> Binding {
        Binding {
            purpose: PowPurpose::Submit,
            project_id,
            report: 0,
        }
    }

    #[test]
    fn a_solution_is_accepted_once() {
        let pow = Pow::new().unwrap();
        let challenge = pow.challenge(submit(1), NOW).unwrap();
        assert_eq!(challenge.len(), 99);
        let solution = solve(&challenge, SUBMIT_DIFFICULTY);
        assert_eq!(pow.verify(&solution, submit(1), NOW), Ok(()));
        assert_eq!(
            pow.verify(&solution, submit(1), NOW),
            Err(PowError::Invalid)
        );
    }

    #[test]
    fn forged_misbound_expired_or_unsolved_challenges_fail() {
        let pow = Pow::new().unwrap();
        let other = Pow::new().unwrap();
        let challenge = pow.challenge(submit(1), NOW).unwrap();
        let solved = solve(&challenge, SUBMIT_DIFFICULTY);
        assert_eq!(pow.verify(&solved, submit(2), NOW), Err(PowError::Invalid));
        assert_eq!(
            pow.verify(&solved, submit(1), NOW + LIFETIME),
            Err(PowError::Invalid)
        );
        assert_eq!(
            other.verify(&solved, submit(1), NOW),
            Err(PowError::Invalid)
        );
        // A lowered difficulty byte breaks the MAC; a weak counter fails the check.
        let mut bytes = URL_SAFE_NO_PAD.decode(&challenge).unwrap();
        bytes[33] = 1;
        let lowered = URL_SAFE_NO_PAD.encode(&bytes);
        assert_eq!(
            pow.verify(&solve(&lowered, 1), submit(1), NOW),
            Err(PowError::Invalid)
        );
        let weak = (0u64..)
            .map(|c| c.to_string())
            .find(|c| leading_zero_bits(&challenge, c) < u32::from(SUBMIT_DIFFICULTY))
            .unwrap();
        assert_eq!(
            pow.verify(&format!("{challenge}.{weak}"), submit(1), NOW),
            Err(PowError::Invalid)
        );
        for malformed in [
            "",
            ".",
            "x.1",
            &format!("{challenge}."),
            &format!("{challenge}.1x"),
        ] {
            assert_eq!(
                pow.verify(malformed, submit(1), NOW),
                Err(PowError::Invalid),
                "{malformed}"
            );
        }
        assert_eq!(pow.verify(&solved, submit(1), NOW), Ok(()));
    }

    #[test]
    fn a_full_used_set_refuses_until_entries_expire() {
        let pow = Pow::new().unwrap();
        for i in 0..USED_CAP {
            let mut nonce = [0u8; NONCE_BYTES];
            nonce[..8].copy_from_slice(&(i as u64).to_be_bytes());
            pow.consume(nonce, NOW + 60, NOW).unwrap();
        }
        let challenge = pow.challenge(submit(1), NOW).unwrap();
        let solution = solve(&challenge, SUBMIT_DIFFICULTY);
        assert_eq!(pow.verify(&solution, submit(1), NOW), Err(PowError::Full));
        assert_eq!(pow.verify(&solution, submit(1), NOW + 60), Ok(()));
        assert_eq!(pow.used_len(), 1);
    }

    #[test]
    fn zero_bits() {
        // SHA-256("abc") starts 0xba: no leading zero bit.
        assert_eq!(leading_zero_bits("ab", "c"), 0);
        let solution = solve("x", 12);
        let (_, counter) = solution.split_once('.').unwrap();
        assert!(leading_zero_bits("x", counter) >= 12);
    }
}
