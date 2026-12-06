//! Presence (Stage 4, VA-SPEC §8): node-local only, never consensus. PR B2 adds the signed observer configuration
//! and revocation notices: canonical JSON and the envelope ([`json`]), their acceptance rules, the rotation walk and
//! the chain beacon's decoding, pre-filter and non-expansion rules ([`config`]), and the persistent adopted state
//! with the revoked set ([`store`]). The chain beacon reader (B3, `node::beacon`) calls it when a release compiles
//! presence anchors (none does yet); the observer (B5) and the check-in client (B6) call it in later PRs.
pub mod config;
pub mod json;
pub mod store;
pub mod admin;
pub mod client;
pub mod checkin;
#[cfg(windows)]
pub mod winacl;

/// A refused document, message or state: `code` is the normative code of VA-SPEC §8 (the `expect` of the golden
/// vectors), `detail` a human explanation for logs and the owner tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub code: &'static str,
    pub detail: String,
}

impl Refused {
    pub fn new(code: &'static str) -> Self {
        Refused { code, detail: String::new() }
    }
    pub fn with(code: &'static str, detail: impl Into<String>) -> Self {
        Refused { code, detail: detail.into() }
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.detail.is_empty() {
            write!(f, "{}", self.code)
        } else {
            write!(f, "{} ({})", self.code, self.detail)
        }
    }
}

impl std::error::Error for Refused {}
