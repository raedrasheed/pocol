//! The local administrative end of the configuration hold (owner decision 2026-12-03; VA-SPEC §8.19, KEYS.md).
//!
//! An administrator of the machine ends the hold with a signed configuration through
//! `pocold presence-import --home DIR --end-hold FILE`, without a check-in, so observer and non-mining nodes can use it
//! and no miner address is disclosed. The command only writes a request file into the node's private presence home;
//! the beacon worker (the only writer of the state) verifies it in full ([`State::end_hold`]) and writes a result
//! file. There is no network or RPC endpoint.
//!
//! - **Authorization is the operating system's.** The request directory and file must be the node's own (same user
//!   on Unix, private: no group or other permissions, no symbolic link); anything else is refused unread. On Windows
//!   the presence home's access control list is relied on.
//! - **One time, atomic.** The request names its creation time and a random id; the state records the last one
//!   processed in the same write that ends the hold, and a request must be newer, so a request is processed at most
//!   once and an old one cannot be replayed. A request older than [`REQUEST_WINDOW`] when the node reads it is refused.
//! - **Audit.** The result (and the node's status) names the request id, the outcome code, the sequence and the
//!   SHA-256 of the document; the document itself is public and nothing secret is involved.
//!
//! [`State::end_hold`]: super::store::State::end_hold
use super::json::{self, cjson, hex, hex_of, Json};
use super::store::{unhex, write_atomic};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The request directory inside the presence home.
pub const DIR: &str = "presence-admin";
pub const REQUEST_FILE: &str = "end-hold.request";
pub const RESULT_FILE: &str = "end-hold.result";
const REQUEST_TMP: &str = ".end-hold.request.tmp";
const RESULT_TMP: &str = ".end-hold.result.tmp";
pub const SCHEMA_REQUEST: &str = "pocol-presence-admin-v1";
pub const SCHEMA_RESULT: &str = "pocol-presence-admin-result-v1";
/// The largest request read (a document of [`json::MAX_DOCUMENT`] bytes in hex, plus the other fields).
pub const REQUEST_MAX: usize = 2 * json::MAX_DOCUMENT + 512;
/// A request read more than this many seconds after its creation is refused (`request-expired`).
pub const REQUEST_WINDOW: u64 = 600;
/// A request created more than this many seconds in the future is refused (`request-expired`).
pub const REQUEST_AHEAD: u64 = 60;

/// An administrative request: end the hold with this signed configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub created_at: u64,
    pub id: [u8; 32],
    pub document: Vec<u8>,
}

impl Request {
    /// The request file's canonical bytes.
    pub fn encode(&self) -> Vec<u8> {
        let v = Json::Obj(
            [
                ("action".to_string(), Json::Str("end-hold".into())),
                ("createdAt".to_string(), Json::Int(self.created_at)),
                ("document".to_string(), Json::Str(hex(&self.document))),
                ("requestId".to_string(), Json::Str(hex(&self.id))),
                ("schema".to_string(), Json::Str(SCHEMA_REQUEST.into())),
            ]
            .into(),
        );
        cjson(&v).unwrap_or_default()
    }

    /// A request file: canonical JSON with exactly these keys, the end-hold action and a document of 1 to
    /// [`json::MAX_DOCUMENT`] bytes.
    pub fn decode(raw: &[u8]) -> Result<Request, String> {
        let v = json::parse(raw).map_err(|e| format!("not JSON: {e}"))?;
        if !v.has_exactly(&["action", "createdAt", "document", "requestId", "schema"]) || cjson(&v).ok().as_deref() != Some(raw) {
            return Err("not a canonical request".into());
        }
        if v.get("schema").and_then(Json::str) != Some(SCHEMA_REQUEST) || v.get("action").and_then(Json::str) != Some("end-hold") {
            return Err("another schema or action".into());
        }
        let document = v.get("document").and_then(Json::str).and_then(unhex).filter(|d| !d.is_empty() && d.len() <= json::MAX_DOCUMENT);
        match (v.get("createdAt").and_then(Json::int), v.get("requestId").and_then(hex_of::<32>), document) {
            // An all-zero id is the empty record's: never a request's.
            (Some(created_at), Some(id), Some(document)) if id != [0; 32] => Ok(Request { created_at, id, document }),
            _ => Err("a field is malformed".into()),
        }
    }
}

/// The request directory of a presence home.
pub fn dir(home: &Path) -> PathBuf {
    home.join(DIR)
}

/// The path is the node's own and private: a directory or a regular file (never a symbolic link), and on Unix owned
/// by this process's user with no group or other permissions.
pub fn check_private(path: &Path, is_dir: bool) -> Result<(), String> {
    let m = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let t = m.file_type();
    if t.is_symlink() || (is_dir && !t.is_dir()) || (!is_dir && !t.is_file()) {
        return Err(format!("{}: not a plain {}", path.display(), if is_dir { "directory" } else { "file" }));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let me = unsafe { libc::geteuid() };
        if m.uid() != me || m.mode() & 0o077 != 0 {
            return Err(format!("{}: must belong to the node's user with no group or other permissions", path.display()));
        }
    }
    Ok(())
}

/// Writes a request (the CLI): the private directory is created if needed; one request at a time.
pub fn submit(home: &Path, r: &Request) -> Result<PathBuf, String> {
    let d = dir(home);
    if !d.exists() {
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        b.create(&d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    check_private(&d, true)?;
    let path = d.join(REQUEST_FILE);
    if std::fs::symlink_metadata(&path).is_ok() {
        return Err(format!("{} exists: a request is pending (the node processes it, or remove it)", path.display()));
    }
    write_atomic(&path, &d.join(REQUEST_TMP), &r.encode()).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// The pending request, if any (the worker): None when there is none; Err when one is there but is not the node's
/// own, cannot be read, or does not decode (the caller answers it and removes it).
pub fn take(home: &Path) -> Option<Result<Request, String>> {
    let path = dir(home).join(REQUEST_FILE);
    std::fs::symlink_metadata(&path).ok()?;
    Some((|| {
        check_private(&dir(home), true)?;
        check_private(&path, false)?;
        let mut raw = Vec::new();
        std::fs::File::open(&path)
            .and_then(|f| f.take(REQUEST_MAX as u64 + 1).read_to_end(&mut raw))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if raw.len() > REQUEST_MAX {
            return Err("the request is too large".into());
        }
        Request::decode(&raw)
    })())
}

/// Writes the result (`bytes`, JSON) and removes the request (also when the result cannot be written, so a request
/// is answered once).
pub fn finish(home: &Path, bytes: &[u8]) -> Result<(), String> {
    let d = dir(home);
    let written = write_atomic(&d.join(RESULT_FILE), &d.join(RESULT_TMP), bytes).map(|_| ()).map_err(|e| format!("{}: {e}", d.display()));
    let removed = match std::fs::remove_file(d.join(REQUEST_FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", d.display())),
        _ => Ok(()),
    };
    written.and(removed)
}

/// The last result written, if any (the CLI).
pub fn read_result(home: &Path) -> Option<serde_json::Value> {
    let raw = std::fs::read(dir(home).join(RESULT_FILE)).ok()?;
    (raw.len() <= 8192).then(|| serde_json::from_slice(&raw).ok())?
}

/// The SHA-256 of a document, for the audit record.
pub fn document_sha256(doc: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(doc).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_round_trips_and_only_its_canonical_form_decodes() {
        let r = Request { created_at: 1_800_000_000, id: [7; 32], document: b"{\"body\":\"{}\",\"signatures\":[]}".to_vec() };
        let raw = r.encode();
        assert_eq!(Request::decode(&raw), Ok(r.clone()));
        let text = String::from_utf8(raw).unwrap();
        for bad in [
            text.replace("\"end-hold\"", "\"import\""),
            text.replace(SCHEMA_REQUEST, "pocol-presence-admin-v2"),
            text.replacen('{', "{ ", 1),
            text.replace("\"createdAt\"", "\"created\""),
            text.replace(&hex(&r.document), "0x"),
            text.replace(&hex(&r.id), "0x07"),
            text.replace(&hex(&r.id), &hex(&[0u8; 32])),
        ] {
            assert!(Request::decode(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
