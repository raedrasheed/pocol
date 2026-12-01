//! `pocol-observer-config`: the owner tool for the signed observer configuration, rotation statements and
//! revocation notices (revision 4 §6.4, revision 5 §2, VA-SPEC §8.4–§8.9). Built from the reviewed tag on a trusted
//! machine and carried to the offline signing device; never shipped in the miner packages.
//!
//! - It always hashes the exact canonical body bytes under the domain its schema names and never accepts a digest.
//! - Root keys come only from their passphrase-encrypted backups (`--backup`, passphrase on stdin); the devnet
//!   `--account` keys and plaintext key files are refused.
//! - A configuration with an IP-literal endpoint is refused unless `--allow-ip-literal-endpoints` acknowledges that
//!   any signed file can be copied onto the public chain beacon, where the address stays public for good.
//! - The verification is the node's own (`pocold::node::presence`), so the tool and the clients run the same code.
//! - Output files are new files only; an existing path is never replaced.
use pocol_lp4_execution::txsign::Key;
use pocold::keyfile;
use pocold::node::presence::config::{self, Channel, Config, Context, Roots, KIND_CONFIG, KIND_REVOCATION};
use pocold::node::presence::json::{self, cjson, hex, hex_of, parse_canonical, Json, SigEntry};
use revm::primitives::B256;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;

const USAGE: &str = "usage: pocol-observer-config COMMAND [OPTIONS]
  canonical     --in JSON --out BODY                 strict JSON (whitespace allowed) to canonical body bytes
  digest        --body BODY                          summary, body SHA-256 and the digest the roots sign
  sign          --body BODY --backup ROOT-BACKUP --out SIG [--allow-ip-literal-endpoints]
                                                     signs with one root key (passphrase read from stdin)
  combine       --body BODY --sig SIG... --out DOC [--allow-ip-literal-endpoints]
                [--root ADDR... --threshold N]       (revocation notices: the signing set; rotation statements:
                                                     the old set, as --old-root/--old-threshold)
  verify        --doc DOC --chain-id N --genesis-hash 0x.. --root-epoch E --root ADDR... --threshold N
                [--sequence S] [--now UNIX] [--head-time UNIX] [--revoked ADDR...] [--kind config|revocation]
                [--beacon-baseline DOC]              (the signed configuration clients hold: the beacon's rules;
                                                     --sequence is its own or 0; run once per baseline in use)
  revoke-notice --chain-id N --genesis-hash 0x.. --root-epoch E --root ADDR... --threshold N --key ADDR --out BODY
  beacon        --doc DOC --out CALLDATA             the chain beacon transaction's address, calldata and gas";

/// The largest input the tool reads: a document, or a formatted body before `canonical`.
const MAX_INPUT: u64 = 1 << 20;
const IP_FLAG: &str = "--allow-ip-literal-endpoints";

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let result = match a.first().map(String::as_str) {
        Some("canonical") => opts(&a[1..], &["--in", "--out"], &[]).and_then(|o| canonical(&o)),
        Some("digest") => opts(&a[1..], &["--body"], &[]).and_then(|o| digest(&o)),
        Some("sign") => opts(&a[1..], &["--body", "--backup", "--out"], &[IP_FLAG]).and_then(|o| sign(&o)),
        Some("combine") => opts(
            &a[1..],
            &["--body", "--sig", "--out", "--root", "--threshold", "--old-root", "--old-threshold"],
            &[IP_FLAG],
        )
        .and_then(|o| combine(&o)),
        Some("verify") => opts(
            &a[1..],
            &[
                "--doc", "--chain-id", "--genesis-hash", "--root-epoch", "--root", "--threshold", "--sequence", "--now",
                "--head-time", "--revoked", "--beacon-baseline", "--kind",
            ],
            &[],
        )
        .and_then(|o| verify(&o)),
        Some("revoke-notice") => opts(
            &a[1..],
            &["--chain-id", "--genesis-hash", "--root-epoch", "--root", "--threshold", "--key", "--out"],
            &[],
        )
        .and_then(|o| revoke_notice(&o)),
        Some("beacon") => opts(&a[1..], &["--doc", "--out"], &[]).and_then(|o| beacon(&o)),
        _ => Err(USAGE.to_string()),
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Options.
// ---------------------------------------------------------------------------------------------------------------

struct Opts {
    values: Vec<(String, String)>,
    flags: BTreeSet<String>,
}

/// `--name value` pairs (names in `valued`, repeatable) and the switches in `switches`; anything else is refused.
fn opts(args: &[String], valued: &[&str], switches: &[&str]) -> Result<Opts, String> {
    let mut o = Opts { values: Vec::new(), flags: BTreeSet::new() };
    let mut i = 0;
    while i < args.len() {
        let k = args[i].as_str();
        if switches.contains(&k) {
            o.flags.insert(k.to_string());
            i += 1;
        } else if valued.contains(&k) {
            let v = args.get(i + 1).ok_or_else(|| format!("{k} needs a value\n{USAGE}"))?;
            o.values.push((k.to_string(), v.clone()));
            i += 2;
        } else {
            return Err(format!("unknown or misplaced option {k:?} (keys come only from --backup; a digest is never accepted)\n{USAGE}"));
        }
    }
    Ok(o)
}

impl Opts {
    fn all(&self, k: &str) -> Vec<&str> {
        self.values.iter().filter(|(n, _)| n == k).map(|(_, v)| v.as_str()).collect()
    }
    fn one(&self, k: &str) -> Result<&str, String> {
        match self.all(k).as_slice() {
            [v] => Ok(v),
            [] => Err(format!("{k} is required")),
            _ => Err(format!("{k} is given more than once")),
        }
    }
    fn opt(&self, k: &str) -> Result<Option<&str>, String> {
        match self.all(k).as_slice() {
            [] => Ok(None),
            [v] => Ok(Some(v)),
            _ => Err(format!("{k} is given more than once")),
        }
    }
    fn int(&self, k: &str) -> Result<u64, String> {
        parse_int(k, self.one(k)?)
    }
    fn int_or(&self, k: &str, default: u64) -> Result<u64, String> {
        self.opt(k)?.map_or(Ok(default), |v| parse_int(k, v))
    }
    fn flag(&self, k: &str) -> bool {
        self.flags.contains(k)
    }
}

fn parse_int(k: &str, v: &str) -> Result<u64, String> {
    match v.parse::<u64>() {
        Ok(n) if n <= json::MAX_JSON_INT && v.bytes().all(|c| c.is_ascii_digit()) => Ok(n),
        _ => Err(format!("{k}: a non-negative decimal integer at most 2^53-1")),
    }
}

fn addr(k: &str, v: &str) -> Result<[u8; 20], String> {
    json::unhex_exact::<20>(v).ok_or_else(|| format!("{k}: an address as 0x and 40 lowercase hex digits"))
}

/// The root set from `--root` (any order) and `--threshold`, with the root-set rules applied.
fn roots_from(o: &Opts, root: &str, threshold: &str) -> Result<Roots, String> {
    let mut keys = o.all(root).iter().map(|v| addr(root, v)).collect::<Result<Vec<_>, _>>()?;
    keys.sort();
    let roots = Roots { keys, threshold: o.int(threshold)? };
    Roots::from_json(&roots.to_json()).ok_or_else(|| format!("{root}/{threshold}: 2 to 7 distinct non-zero roots and a threshold of 2 to their number"))
}

// ---------------------------------------------------------------------------------------------------------------
// Files.
// ---------------------------------------------------------------------------------------------------------------

fn read(path: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let f = std::fs::File::open(path).map_err(|e| format!("cannot open {path}: {e}"))?;
    let mut out = Vec::new();
    f.take(MAX_INPUT + 1).read_to_end(&mut out).map_err(|e| format!("cannot read {path}: {e}"))?;
    if out.len() as u64 > MAX_INPUT {
        return Err(format!("{path} is larger than {MAX_INPUT} bytes"));
    }
    Ok(out)
}

fn refuse_existing(path: &str) -> Result<(), String> {
    if std::fs::symlink_metadata(path).is_ok() {
        return Err(format!("{path} exists; an existing file is never replaced"));
    }
    Ok(())
}

fn write_new(path: &str, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("cannot create {path}: {e} (an existing file is never replaced)"))?;
    f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|e| format!("cannot write {path}: {e}"))
}

fn sha256_hex(b: &[u8]) -> String {
    let d = Sha256::digest(b);
    hex(&d)
}

// ---------------------------------------------------------------------------------------------------------------
// Bodies.
// ---------------------------------------------------------------------------------------------------------------

/// The three signed kinds, told apart by their schema; each has its domain (VA-SPEC §8.2).
enum Body {
    Config(Config),
    Rotation(config::RotationFields),
    Revocation(config::NoticeFields),
}

impl Body {
    fn tag(&self) -> &'static str {
        match self {
            Body::Config(_) | Body::Rotation(_) => config::TAG_CONFIG,
            Body::Revocation(_) => config::TAG_REVOCATION,
        }
    }
    fn name(&self) -> &'static str {
        match self {
            Body::Config(_) => "configuration",
            Body::Rotation(_) => "rotation statement",
            Body::Revocation(_) => "revocation notice",
        }
    }
}

/// The body's kind and fields after the structural checks; a body that is not canonical is refused.
fn body_of(raw: &[u8]) -> Result<(Json, Body), String> {
    let v = parse_canonical(raw, "body-canonical").map_err(|e| {
        format!("{e}: the body must be the exact canonical bytes (no whitespace or final newline; ASCII only, so Arabic and other display texts belong to the apps' translated disclosure, not to the signed file). Run `pocol-observer-config canonical` first.")
    })?;
    let body = match v.get("schema").and_then(Json::str) {
        Some(config::SCHEMA_CONFIG) => Body::Config(config::check_structure(&v).map_err(|e| format!("configuration refused: {e}"))?),
        Some(config::SCHEMA_ROTATION) => Body::Rotation(config::rotation_fields(&v).ok_or("rotation statement refused: fields")?),
        Some(config::SCHEMA_REVOCATION) => Body::Revocation(config::revocation_fields(&v).ok_or("revocation notice refused: fields")?),
        _ => return Err(format!("unknown schema; expected {}, {} or {}", config::SCHEMA_CONFIG, config::SCHEMA_ROTATION, config::SCHEMA_REVOCATION)),
    };
    Ok((v, body))
}

/// Refuses IP-literal endpoints unless acknowledged; lists them either way.
fn ip_literals(body: &Body, allowed: bool) -> Result<(), String> {
    let Body::Config(c) = body else { return Ok(()) };
    let ips = c.ip_literal_endpoints();
    if ips.is_empty() {
        return Ok(());
    }
    let list = ips.join(", ");
    if !allowed {
        return Err(format!(
            "IP-literal endpoints: {list}. Any signed configuration can be copied onto the public chain beacon, where these addresses stay public for good. Use hostnames, or pass {IP_FLAG} to acknowledge this."
        ));
    }
    println!("WARNING: IP-literal endpoints acknowledged ({IP_FLAG}): {list}. Once signed they can become permanently public on the chain beacon.");
    Ok(())
}

fn utc(t: u64) -> String {
    let (days, secs) = ((t / 86_400) as i64, t % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC", secs / 3600, secs / 60 % 60, secs % 60)
}

fn roots_line(r: &Roots) -> String {
    format!("{} of [{}] (root-set hash {})", r.threshold, r.keys.iter().map(|k| hex(k)).collect::<Vec<_>>().join(", "), hex(&r.hash()))
}

fn print_summary(body: &Body) {
    println!("Kind: {}", body.name());
    match body {
        Body::Config(c) => {
            println!("Network: chainId {}, genesis {}", c.chain_id, hex(&c.genesis_hash));
            println!("Root epoch {}, sequence {}", c.root_epoch, c.sequence);
            println!("Valid: {} to {} ({} days)", utc(c.issued_at), utc(c.not_after), (c.not_after.saturating_sub(c.issued_at)) / 86_400);
            println!("Roots: {}", roots_line(&c.roots));
            println!("Rotation statements: {}", c.rotation.len());
            let p = &c.policy;
            println!(
                "Policy: interval {} s, jitter {} s, fresh {} s, {} per check-in, majority at {}, retry cap {} s, fetch {} s, federated in draw {}",
                p.interval_sec, p.jitter_sec, p.fresh_sec, p.observers_per_checkin, p.majority_at, p.retry_cap_sec, p.config_fetch_sec, p.federated_in_draw
            );
            println!("GeoIP minimum release: {}", c.geoip_min_release);
            println!("Configuration URLs: {}", c.config_urls.join(", "));
            for (id, url) in &c.aggregators {
                println!("Aggregator {id}: {url}");
            }
            for o in &c.observers {
                println!(
                    "Observer {} ({:?}{}): operator {:?}, label {:?}, keys [{}], endpoints [{}], active {} to {}",
                    o.id,
                    o.tier,
                    if o.revoked { ", REVOKED" } else { "" },
                    o.operator,
                    o.label,
                    o.keys.iter().map(|k| hex(k)).collect::<Vec<_>>().join(", "),
                    o.endpoints.join(", "),
                    utc(o.active_from),
                    utc(o.not_after)
                );
            }
        }
        Body::Rotation(r) => {
            println!("Network: chainId {}, genesis {}", r.chain_id, hex(&r.genesis_hash));
            println!("Root epoch {}, statement index {}", r.root_epoch, r.index);
            println!("From the root set with hash {}", hex(&r.old_root_set_hash));
            println!("To the root set {}", roots_line(&r.new_roots));
        }
        Body::Revocation(n) => {
            println!("Network: chainId {}, genesis {}", n.chain_id, hex(&n.genesis_hash));
            println!("Root epoch {}, signing root set hash {}", n.root_epoch, hex(&n.root_set_hash));
            println!("Revokes observer key {}", hex(&n.key));
        }
    }
}

fn print_hashes(raw: &[u8], body: &Body) -> [u8; 32] {
    let d = config::digest(body.tag(), raw);
    println!("Body SHA-256: {}", sha256_hex(raw));
    println!("Domain: {}", body.tag());
    println!("Digest (keccak256 of the domain and the body): {}", hex(&d));
    d
}

// ---------------------------------------------------------------------------------------------------------------
// Commands.
// ---------------------------------------------------------------------------------------------------------------

fn canonical(o: &Opts) -> Result<(), String> {
    let out = o.one("--out")?;
    refuse_existing(out)?;
    let v = json::parse(&read(o.one("--in")?)?).map_err(|e| {
        let hint = if e == "non-ASCII byte" { " (the signed formats are ASCII: Arabic and other display texts belong to the apps' translated disclosure, not to the signed file)" } else { "" };
        format!("not strict JSON: {e}{hint}")
    })?;
    let raw = cjson(&v).map_err(|e| {
        format!("{e}: the signed formats hold ASCII strings without quote or backslash (Arabic and other display texts belong to the apps' translated disclosure, not to the signed file)")
    })?;
    let (_, body) = body_of(&raw)?;
    print_summary(&body);
    if let Body::Config(c) = &body {
        let ips = c.ip_literal_endpoints();
        if !ips.is_empty() {
            println!("NOTE: IP-literal endpoints {}; sign and combine refuse them without {IP_FLAG}.", ips.join(", "));
        }
    }
    print_hashes(&raw, &body);
    write_new(out, &raw)?;
    println!("Wrote the canonical body ({} bytes) to {out}", raw.len());
    Ok(())
}

fn digest(o: &Opts) -> Result<(), String> {
    let raw = read(o.one("--body")?)?;
    let (_, body) = body_of(&raw)?;
    print_summary(&body);
    print_hashes(&raw, &body);
    Ok(())
}

/// One signature file: `{"digest","root","sig"}` in canonical form.
fn sig_file(digest: &[u8; 32], root: &[u8; 20], sig: &[u8; 65]) -> Vec<u8> {
    let v = Json::Obj(
        [
            ("digest".to_string(), Json::Str(hex(digest))),
            ("root".to_string(), Json::Str(hex(root))),
            ("sig".to_string(), Json::Str(hex(sig))),
        ]
        .into(),
    );
    cjson(&v).expect("canonical")
}

fn sign(o: &Opts) -> Result<(), String> {
    let out = o.one("--out")?;
    refuse_existing(out)?;
    let backup = o.one("--backup")?;
    let raw = read(o.one("--body")?)?;
    let (_, body) = body_of(&raw)?;
    print_summary(&body);
    ip_literals(&body, o.flag(IP_FLAG))?;
    let d = print_hashes(&raw, &body);
    let secret = keyfile::open_backup(Path::new(backup))?;
    let key = Key::from_secret(&secret).map_err(|_| "the backup does not hold a valid secp256k1 key".to_string())?;
    let root = pocold::types::raw_addr(key.address());
    if let Body::Config(c) = &body {
        if !c.roots.keys.contains(&root) {
            return Err(format!("{} is not a root of this configuration; nothing was signed", hex(&root)));
        }
    }
    let sig = key.sign_hash(&B256::from(d));
    if pocold::hashes::recover_address(&d, &sig) != Ok(root) {
        return Err("the signature does not verify; nothing was written".into());
    }
    write_new(out, &sig_file(&d, &root, &sig))?;
    println!("Signed by root {}; wrote {out}", hex(&root));
    Ok(())
}

fn read_sig(path: &str, d: &[u8; 32]) -> Result<SigEntry, String> {
    let v = parse_canonical(&read(path)?, "sig").map_err(|e| format!("{path}: not a signature file ({e})"))?;
    let (true, Some(dg), Some(root), Some(sig)) = (
        v.has_exactly(&["digest", "root", "sig"]),
        v.get("digest").and_then(hex_of::<32>),
        v.get("root").and_then(hex_of::<20>),
        v.get("sig").and_then(hex_of::<65>),
    ) else {
        return Err(format!("{path}: not a signature file"));
    };
    if dg != *d {
        return Err(format!("{path}: signs another body (digest {})", hex(&dg)));
    }
    match pocold::hashes::recover_address(d, &sig) {
        Ok(who) if who == root => Ok((root, sig)),
        Ok(_) => Err(format!("{path}: the signature recovers another address than {}", hex(&root))),
        Err(f) => Err(format!("{path}: invalid signature ({f:?})")),
    }
}

fn count_in(sigs: &[SigEntry], set: &Roots) -> u64 {
    sigs.iter().filter(|(r, _)| set.keys.contains(r)).count() as u64
}

fn combine(o: &Opts) -> Result<(), String> {
    let out = o.one("--out")?;
    refuse_existing(out)?;
    let raw = read(o.one("--body")?)?;
    let (v, body) = body_of(&raw)?;
    print_summary(&body);
    ip_literals(&body, o.flag(IP_FLAG))?;
    let d = print_hashes(&raw, &body);
    let mut sigs = o.all("--sig").iter().map(|p| read_sig(p, &d)).collect::<Result<Vec<_>, _>>()?;
    sigs.sort();
    if sigs.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err("two signature files of the same root".into());
    }
    let doc = match &body {
        Body::Config(c) => {
            check_signers(&sigs, &c.roots, "the configuration's root set")?;
            json::envelope_bytes(&raw, &sigs)
        }
        Body::Revocation(n) => {
            let signers = roots_from(o, "--root", "--threshold")?;
            if signers.hash() != n.root_set_hash {
                return Err("--root/--threshold do not hash to the notice's rootSetHash".into());
            }
            check_signers(&sigs, &signers, "the signing root set")?;
            json::envelope_bytes(&raw, &sigs)
        }
        Body::Rotation(r) => {
            let signers = roots_from(o, "--old-root", "--old-threshold")?;
            if signers.hash() != r.old_root_set_hash {
                return Err("--old-root/--old-threshold do not hash to the statement's oldRootSetHash".into());
            }
            if sigs.iter().any(|(k, _)| !signers.keys.contains(k) && !r.new_roots.keys.contains(k)) {
                return Err("a signature from a key in neither the old nor the new root set".into());
            }
            for (set, what) in [(&signers, "old"), (&r.new_roots, "new")] {
                if count_in(&sigs, set) < set.threshold {
                    return Err(format!("{} of the {what} set's threshold {} signed", count_in(&sigs, set), set.threshold));
                }
            }
            let entries = sigs.iter().map(|(k, s)| Json::Obj([("root".into(), Json::Str(hex(k))), ("sig".into(), Json::Str(hex(s)))].into())).collect();
            cjson(&Json::Obj([("signatures".into(), Json::Arr(entries)), ("statement".into(), v)].into())).expect("canonical")
        }
    };
    if doc.len() > json::MAX_DOCUMENT {
        return Err(format!("the document is {} bytes, over the {} limit", doc.len(), json::MAX_DOCUMENT));
    }
    write_new(out, &doc)?;
    println!("Document SHA-256: {}", sha256_hex(&doc));
    println!("Wrote {} ({} bytes, {} signatures). Run `verify` against the published roots before publishing.", out, doc.len(), sigs.len());
    Ok(())
}

fn check_signers(sigs: &[SigEntry], set: &Roots, what: &str) -> Result<(), String> {
    if let Some((k, _)) = sigs.iter().find(|(k, _)| !set.keys.contains(k)) {
        return Err(format!("{} is not in {what}", hex(k)));
    }
    if count_in(sigs, set) < set.threshold {
        return Err(format!("{} signatures; {what} needs {}", count_in(sigs, set), set.threshold));
    }
    Ok(())
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn verify(o: &Opts) -> Result<(), String> {
    let doc = read(o.one("--doc")?)?;
    let roots = roots_from(o, "--root", "--threshold")?;
    let genesis = json::unhex_exact::<32>(o.one("--genesis-hash")?).ok_or("--genesis-hash: 0x and 64 lowercase hex digits")?;
    let revoked = o.all("--revoked").iter().map(|v| addr("--revoked", v)).collect::<Result<BTreeSet<_>, _>>()?;
    let (chain_id, root_epoch) = (o.int("--chain-id")?, o.int("--root-epoch")?);
    // The baseline is what clients hold: a configuration of this network and epoch, signed by the given root set.
    let baseline = match o.opt("--beacon-baseline")? {
        None => None,
        Some(p) => {
            let raw = read(p)?;
            let (b, _) = json::parse_envelope(&raw).map_err(|e| format!("--beacon-baseline: {e}"))?;
            let seq = config::parse_body(&b).map_err(|e| format!("--beacon-baseline: {e}"))?.sequence;
            let c = config::verify_stored(&raw, chain_id, &genesis, root_epoch, seq, &roots)
                .map_err(|e| format!("--beacon-baseline is not a configuration of this network and epoch signed by these roots: {e}"))?;
            println!("Beacon baseline: sequence {}, body hash {}", c.sequence, hex(&pocold::hashes::keccak256(&b)));
            Some(c)
        }
    };
    if let Some(b) = &baseline {
        // The node skips a document at or below its stored sequence, so a pass under any other value would mislead:
        // a node holding the baseline stores its sequence, one holding it as its compiled default stores 0.
        let given = match o.opt("--sequence")? {
            None => None,
            Some(_) => Some(o.int("--sequence")?),
        };
        if given != Some(0) && given != Some(b.sequence) {
            return Err(format!(
                "--beacon-baseline needs --sequence {} (clients that adopted this baseline) or --sequence 0 (clients that \
                 hold it as their release's compiled default)",
                b.sequence
            ));
        }
    }
    let empty = BTreeSet::new();
    let ctx = Context {
        chain_id,
        genesis_hash: genesis,
        root_epoch,
        roots: &roots,
        stored_sequence: o.int_or("--sequence", 0)?,
        wall_clock: o.int_or("--now", now())?,
        head_time: o.int_or("--head-time", 0)?,
        revoked: &revoked,
        channel: if baseline.is_some() { Channel::Beacon } else { Channel::Import },
        baseline: baseline.as_ref(),
        listed: &empty,
        unlisted_in_epoch: 0,
    };
    // The kind: --kind; with a beacon baseline, a configuration (the beacon's kind byte 1); else the body's schema. A
    // document of another schema is refused by the rules of the kind chosen.
    let kind = match o.opt("--kind")? {
        Some("config") => KIND_CONFIG,
        Some("revocation") => KIND_REVOCATION,
        Some(k) => return Err(format!("--kind {k:?}: config or revocation")),
        None if baseline.is_some() => KIND_CONFIG,
        None => match json::parse_envelope(&doc).ok().and_then(|(b, _)| json::parse(&b).ok()).and_then(|v| v.get("schema").cloned()) {
            Some(Json::Str(s)) if s == config::SCHEMA_REVOCATION => KIND_REVOCATION,
            _ => KIND_CONFIG,
        },
    };
    if kind == KIND_REVOCATION && baseline.is_some() {
        return Err("--beacon-baseline applies to configurations only".into());
    }
    println!("Document SHA-256: {}", sha256_hex(&doc));
    if kind == KIND_REVOCATION {
        let r = config::verify_revocation(&doc, &ctx).map_err(|e| format!("refused: {e}"))?;
        println!("OK: revocation notice for {} under root epoch {}", hex(&r.key), r.root_epoch);
        return Ok(());
    }
    let a = config::verify_config(&doc, &ctx).map_err(|e| format!("refused: {e}"))?;
    let c = &a.config;
    println!(
        "OK: configuration sequence {}, valid until {}, root set hash {}, body hash {}{}",
        c.sequence,
        utc(c.not_after),
        hex(&a.root_set_hash),
        hex(&a.body_hash),
        if baseline.is_some() { ", passes the beacon's non-expansion rules against the baseline" } else { "" }
    );
    println!("Eligible observers at {}: [{}]", utc(ctx.now()), a.eligible.join(", "));
    let ips = c.ip_literal_endpoints();
    if !ips.is_empty() {
        println!("NOTE: IP-literal endpoints {} would become permanently public on the beacon.", ips.join(", "));
    }
    Ok(())
}

fn revoke_notice(o: &Opts) -> Result<(), String> {
    let out = o.one("--out")?;
    refuse_existing(out)?;
    let roots = roots_from(o, "--root", "--threshold")?;
    let key = addr("--key", o.one("--key")?)?;
    if roots.keys.contains(&key) {
        return Err("--key is a root key; notices revoke observer keys (a root key leaves by rotation)".into());
    }
    let genesis = json::unhex_exact::<32>(o.one("--genesis-hash")?).ok_or("--genesis-hash: 0x and 64 lowercase hex digits")?;
    let epoch = o.int("--root-epoch")?;
    if epoch < 1 {
        return Err("--root-epoch is at least 1".into());
    }
    let v = Json::Obj(
        [
            ("chainId".to_string(), Json::Int(o.int("--chain-id")?)),
            ("genesisHash".to_string(), Json::Str(hex(&genesis))),
            ("key".to_string(), Json::Str(hex(&key))),
            ("rootEpoch".to_string(), Json::Int(epoch)),
            ("rootSetHash".to_string(), Json::Str(hex(&roots.hash()))),
            ("schema".to_string(), Json::Str(config::SCHEMA_REVOCATION.into())),
        ]
        .into(),
    );
    let raw = cjson(&v).expect("canonical");
    let (_, body) = body_of(&raw)?;
    print_summary(&body);
    print_hashes(&raw, &body);
    write_new(out, &raw)?;
    println!("Wrote the notice body to {out}. Sign it with {} roots of {}, then combine with the same --root/--threshold.", roots.threshold, roots_line(&roots));
    Ok(())
}

fn beacon(o: &Opts) -> Result<(), String> {
    let out = o.one("--out")?;
    refuse_existing(out)?;
    let doc = read(o.one("--doc")?)?;
    let (b, _) = json::parse_envelope(&doc).map_err(|e| format!("not a signed document: {e}"))?;
    let (_, body) = body_of(&b)?;
    let kind = match body {
        Body::Config(_) => KIND_CONFIG,
        Body::Revocation(_) => KIND_REVOCATION,
        Body::Rotation(_) => return Err("a rotation statement travels inside a configuration, not alone".into()),
    };
    let data = config::beacon_calldata(kind, &doc);
    let to = config::beacon_address();
    config::decode_beacon(&to, &data).map_err(|e| format!("not a valid beacon transaction: {e}"))?;
    print_summary(&body);
    if let Body::Config(c) = &body {
        let ips = c.ip_literal_endpoints();
        if !ips.is_empty() {
            println!("WARNING: this transaction puts the IP-literal endpoints {} on the public chain for good.", ips.join(", "));
        }
    }
    println!("Beacon address (--to): {}", hex(&to));
    println!("Calldata: {} bytes (kind {kind}, document {} bytes, document SHA-256 {})", data.len(), doc.len(), sha256_hex(&doc));
    println!("Intrinsic gas (--gas): {}", config::intrinsic_gas(&data));
    write_new(out, format!("{}\n", hex(&data)).as_bytes())?;
    println!("Wrote the calldata as hex to {out} (pocol-sign --data-file).");
    Ok(())
}
