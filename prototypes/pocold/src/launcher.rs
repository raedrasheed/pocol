//! One shared, bounded public network invitation; all secrets and state stay on the device.
//! A `pocol-network-v2` invitation binds a home to the consensus rules revision it runs (VA-SPEC §2.1), not to a build
//! digest, so a release that changes only the digest starts on existing homes, and fork entries of any version the
//! runtime schedule accepts can be appended (future-only, append-only). No other schema is accepted.
use crate::{identity, keyfile, keyfile::backup, node, testnet, types};
use pocol_lp4_execution::txsign::Key;
use revm::primitives::Address;
use zeroize::Zeroizing;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{BufReader, Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
};
pub const MAX_INVITATION: usize = 1 << 20;
const FILES: [&str; 3] = ["alloc.json", "devnet.json", "genesis.spec.hex"];
const UPGRADE_PENDING: &str = "network-upgrade.pending.json";
/// The only invitation schema (plan §1.7); its fingerprint is stable across digest-only releases.
pub const SCHEMA_V2: &str = "pocol-network-v2";

/// Public data only (seeds and genesis files), so Debug prints nothing secret.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Invitation {
    schema: String,
    /// The consensus rules revision (`identity::CONSENSUS_RULES_VERSION`) the network runs.
    consensus_rules_version: u32,
    seeds: Vec<SocketAddr>,
    files: BTreeMap<String, String>,
    /// Advisory bootstrap addresses (VA-SPEC §1a.9, D17), community listeners that agreed to be listed. Not
    /// part of the network (`content_key`): a newer file with another list is the same network, which `pocol upgrade`
    /// rebinds to. Skipped when empty, so files without it keep their bytes and fingerprints.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    bootstrap: Vec<SocketAddr>,
    /// The seeds are retired (VA-SPEC §1a.8, D23): nodes dial none of them. Not part of the network either;
    /// skipped when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    seeds_retired: bool,
}
/// A network file of a schema this release does not read (the schema is echoed only when it is a short plain name).
fn unsupported_schema(schema: &str) -> String {
    let shown = if schema.len() <= 64 && schema.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) { schema } else { "unknown" };
    format!("this network file uses schema {shown}, which this release does not read ({SCHEMA_V2}); move the old network files aside (keep your wallet key) and import the current network file")
}
impl Invitation {
    /// A well-formed invitation whose consensus rules are this release's.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let value = Self::parse_saved(bytes)?;
        let rules = value.consensus_rules_version;
        if rules != identity::CONSENSUS_RULES_VERSION {
            return Err(format!("network invitation requires a different PoCol consensus release (rules {rules}; this release runs rules {})", identity::CONSENSUS_RULES_VERSION));
        }
        Ok(value)
    }
    // Well-formed only, whatever its rules: the explicit upgrade checks the saved binding's rules itself.
    fn parse_saved(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_INVITATION {
            return Err("network invitation exceeds 1 MiB".into());
        }
        let value: Self = serde_json::from_slice(bytes).map_err(|_| {
            // A file of another schema has other fields, so the strict decode fails first: name the schema then,
            // not a malformed file.
            match serde_json::from_slice::<serde_json::Value>(bytes).ok().as_ref().and_then(|v| v.get("schema")?.as_str()) {
                Some(schema) if schema != SCHEMA_V2 => unsupported_schema(schema),
                _ => "invalid network invitation".into(),
            }
        })?;
        value.validate()?;
        Ok(value)
    }
    fn validate(&self) -> Result<(), String> {
        if self.schema != SCHEMA_V2 {
            return Err(unsupported_schema(&self.schema));
        }
        if self.consensus_rules_version < 1 {
            return Err("network invitation requires a different PoCol release".into());
        }
        if self.files.len() != FILES.len() || FILES.iter().any(|n| !self.files.contains_key(*n)) {
            return Err("invitation must contain exactly the three public genesis files".into());
        }
        let unique: HashSet<_> = self.seeds.iter().collect();
        if !(1..=7).contains(&self.seeds.len())
            || unique.len() != self.seeds.len()
            || self
                .seeds
                .iter()
                .any(|a| a.port() == 0 || a.ip().is_unspecified() || a.ip().is_multicast())
        {
            return Err("provide 1..7 distinct reachable seed addresses".into());
        }
        // D17: a bootstrap list holds at most 16 distinct learnable addresses (ports >= 1024, VA-SPEC §1a.3), none a seed.
        let distinct: HashSet<_> = self.bootstrap.iter().collect();
        if self.bootstrap.len() > crate::node::BOOTSTRAP_MAX || distinct.len() != self.bootstrap.len()
            || self.bootstrap.iter().any(|a| a.port() < 1024 || a.ip().is_unspecified() || a.ip().is_multicast() || self.seeds.contains(a))
        {
            return Err("provide at most 16 distinct bootstrap addresses with ports >= 1024, none a seed".into());
        }
        let info = self.info()?;
        if info["keyMode"] != "independent-key-files" {
            return Err("standalone networks require independently generated keys".into());
        }
        // FN-5: the schedule and its cap raise, with the node's messages (`configured_cap_raise` checks the schedule
        // first), so a malformed or partial capRaise is refused at parse and import, not first at boot.
        crate::configured_cap_raise(&info)?;
        Ok(())
    }
    fn info(&self) -> Result<serde_json::Value, String> {
        serde_json::from_str(self.files.get("devnet.json").map_or("", String::as_str)).map_err(|_| "invalid network metadata".into())
    }
    pub fn fingerprint(&self) -> String {
        format!(
            "{:x}",
            Sha256::digest(&serde_json::to_vec(self).expect("invitation serialization"))
        )
    }
    /// What a home is bound to: the seeds and the three files. A newer file of the same network (another bootstrap list,
    /// retired seeds) has the same key, so importing it is the same network (plan §1.7).
    pub fn content_key(&self) -> String {
        #[derive(Serialize)]
        struct Content<'a> { seeds: &'a [SocketAddr], files: &'a BTreeMap<String, String> }
        format!("{:x}", Sha256::digest(&serde_json::to_vec(&Content { seeds: &self.seeds, files: &self.files }).expect("invitation serialization")))
    }
    /// The consensus identity a pinned release build has on this network (VA-SPEC §2.1: no caps-test or unpinned
    /// flag), which its status reports as `consensusIdentity` once it runs. None when devnet.json, its fork schedule
    /// or its genesis hash cannot be read.
    fn published_identity(&self) -> Option<String> {
        let info = self.info().ok()?;
        let forks = crate::configured_forks(&info).ok()?;
        let raise = crate::configured_cap_raise(&info).ok()?;
        let genesis: [u8; 32] = types::unhex(info["genesisHash"].as_str()?).ok()?.try_into().ok()?;
        Some(identity::Consensus::raised(info["chainId"].as_u64()?, genesis, &forks, raise, self.consensus_rules_version, 0, None).hex())
    }
    pub fn describe(&self) -> serde_json::Value {
        let info = self.info().unwrap_or_default();
        let forks = crate::configured_forks(&info).unwrap_or_default();
        let activations: Vec<&(u16, u64)> = forks.iter().filter(|(version, _)| *version > 1).collect();
        let mut out = serde_json::json!({"networkFingerprint":self.fingerprint(),"invitationSchema":self.schema,
            "consensusRulesVersion":self.consensus_rules_version,"consensusIdentity":self.published_identity(),"chainId":info["chainId"],"genesisHash":info["genesisHash"],
            "forkSchedule":forks,"activations":activations,"seeds":self.seeds,"bootstrap":self.bootstrap,"seedsRetired":self.seeds_retired,
            // The release's deployment label (build-info's `scope`, owner decision 7 of 2026-11-16), not an admission
            // scope: the launcher admits nothing, so it reports no `networkScope` (readiness.rs).
            "scope":"mainnet"});
        // FN-5: a scheduled cap raise, its four new caps and its fork-3 height (as pocol_getParams `capRaise`), so a
        // dry run shows what the caps become, not only that fork 3 activates. Absent without one.
        if let (Ok(Some(raise)), Some(&(_, at))) = (crate::configured_cap_raise(&info), forks.iter().find(|(v, _)| *v == pocol_lp4_execution::profile::CAP_RAISE_VERSION)) {
            let mut value = crate::cap_raise_json(&raise);
            value["height"] = at.into();
            out["capRaise"] = value;
        }
        crate::readiness::annotate(&mut out, &self.readiness(&info));
        crate::network_display::annotate_genesis(out, &self.files["genesis.spec.hex"])
    }
    /// V3-28 H1, OWNER-DECISIONS-2026-11-20 D4: this build's approval and readiness for the invitation's network, from
    /// what genesis.spec.hex commits to (chain, genesis hash, spec version); v3 is active by specVersion 2 whatever the
    /// fork schedule. The launcher boots nothing, so it is never approved and always reports `admission-not-booted`,
    /// whatever devnet.json records about its own admission (never evidence, D-V3-28) and whatever this release pins.
    /// It reports this release's pin of the network (the approval reference, the expected admission in the
    /// `admission-not-booted` detail), and its technical readiness is that pinned expected admission's, or, unpinned,
    /// devnet.json's record. A node booted on the network (pocol_status) computes the approval.
    fn readiness(&self, info: &serde_json::Value) -> crate::readiness::Readiness {
        self.readiness_for(&crate::readiness::Build::this(), info)
    }
    fn readiness_for(&self, build: &crate::readiness::Build, info: &serde_json::Value) -> crate::readiness::Readiness {
        use crate::readiness::{readiness, Admission, AdmissionFacts, Network, Subject};
        let genesis = types::unhex(self.files.get("genesis.spec.hex").map_or("", |s| s.trim())).and_then(|bytes| {
            if bytes.len() > crate::genesis_spec::MAX_SPEC_BYTES { return Err("genesis specification exceeds its bound".into()) }
            let spec = crate::genesis_spec::decode(&bytes).map_err(|e| format!("genesis specification: {e:?}"))?;
            Ok((spec, crate::genesis_spec::genesis_hash(&bytes)))
        });
        match genesis {
            Err(why) => readiness(build, Subject::Unreadable(why)),
            Ok((spec, genesis_hash)) => readiness(build, Subject::Network(&Network { chain_id: spec.chain_id, genesis_hash,
                // Phase 6a: only a specVersion-2 genesis is v3. Fork 3 is the cap raise (FN-5), admitted only on such a
                // genesis, so no schedule makes a spec-1 invitation v3: it reports `v3-inactive` here, and pack, start
                // and the boot admission refuse it (`testnet::local_for_network`, R24).
                v3_active: spec.spec_version >= 2,
                admission: Admission::Recorded(AdmissionFacts::recorded(info, spec.chain_id)) })),
        }
    }
    /// What `pocol network` writes: bound to this release's consensus rules, with its bootstrap list and whether the
    /// seeds are retired.
    fn new_v2(seeds: Vec<SocketAddr>, bootstrap: Vec<SocketAddr>, seeds_retired: bool, files: BTreeMap<String, String>) -> Self {
        Self { schema: SCHEMA_V2.into(), consensus_rules_version: identity::CONSENSUS_RULES_VERSION, seeds, files, bootstrap, seeds_retired }
    }
    /// The network's genesis specification (the bytes of `genesis.spec.hex`), which fixes its chain id, genesis hash and
    /// consensus parameters (`pocol register` reads B_reg, M_max and the inactivity windows from it).
    pub fn genesis_spec(&self) -> Result<Vec<u8>, String> {
        let bytes = types::unhex(self.files.get("genesis.spec.hex").map_or("", |s| s.trim()))?;
        if bytes.len() > crate::genesis_spec::MAX_SPEC_BYTES { return Err("genesis specification exceeds its bound".into()) }
        Ok(bytes)
    }
    /// D17: the advisory bootstrap addresses.
    pub fn bootstrap(&self) -> &[SocketAddr] { &self.bootstrap }
    /// D23: whether the seeds are retired.
    pub fn seeds_retired(&self) -> bool { self.seeds_retired }
    /// VA-SPEC §1a.8 (D23, D27), what a home runs with: the configured peers (the static `peers`, then the seeds), the
    /// seeds, and whether this host is a seed. No seed at all once the invitation retires them; a seed that is this
    /// host's own listener (`node::is_own_seed`) is dropped and makes the node a seed host, which keeps the others; a
    /// seed also given as a static peer stays static.
    pub fn launch_peers(&self, listen: Option<SocketAddr>, peers: &[SocketAddr]) -> (Vec<SocketAddr>, Vec<SocketAddr>, bool) {
        if self.seeds_retired { return (peers.to_vec(), vec![], false) }
        let is_seed = self.seeds.iter().any(|s| node::is_own_seed(listen, *s));
        let seeds: Vec<SocketAddr> = self.seeds.iter().copied().filter(|a| !node::is_own_seed(listen, *a) && !peers.contains(a)).collect();
        let mut all = peers.to_vec(); all.extend(seeds.iter().copied());
        (all, seeds, is_seed)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpgradeIntent {
    before: Invitation,
    after: Invitation,
}

/// The entries `next` appends to `prev`: append-only, of any version the runtime schedule accepts (future-only is
/// checked against the stored chain by the upgrade). Empty is a rebind: the same schedule in a newer file.
pub fn schedule_transition(prev: &[(u16, u64)], next: &[(u16, u64)]) -> Result<Vec<(u16, u64)>, String> {
    if !next.starts_with(prev) {
        return Err("upgrade may only append future activations; changing or removing an activation is forbidden".into());
    }
    Ok(next[prev.len()..].to_vec())
}

/// The appended fork entries of an upgrade from `before` to `after`. Both bind this release's consensus rules, and only
/// the fork schedule may change (the genesis, allocations, seeds and the rest of devnet.json stay).
fn upgrade_transition(before: &Invitation, after: &Invitation) -> Result<Vec<(u16, u64)>, String> {
    before.validate()?;
    after.validate()?;
    let ours = identity::CONSENSUS_RULES_VERSION;
    for (which, invitation) in [("saved", before), ("new", after)] {
        let rules = invitation.consensus_rules_version;
        if rules != ours {
            return Err(format!("the {which} network invitation runs consensus rules {rules}; this release runs rules {ours}"));
        }
    }
    if before.seeds != after.seeds
        || ["alloc.json", "genesis.spec.hex"].iter().any(|n| before.files[*n] != after.files[*n])
    {
        return Err("upgrade must preserve the genesis, allocations and seed addresses".into());
    }
    let mut old = before.info()?;
    let mut new = after.info()?;
    let appended = schedule_transition(&crate::configured_forks(&old)?, &crate::configured_forks(&new)?)?;
    // FN-5: a cap raise comes with its fork-3 entry (`configured_forks`), so appending that entry adds it; once
    // scheduled it never changes (the entry itself can never be changed or removed).
    let (old_raise, new_raise) = (crate::configured_cap_raise(&old)?, crate::configured_cap_raise(&new)?);
    if old_raise.is_some() && old_raise != new_raise {
        return Err("upgrade may not change a scheduled cap raise".into());
    }
    for info in [&mut old, &mut new] {
        let o = info.as_object_mut().ok_or("invalid network metadata")?;
        o.remove("forks");
        o.remove("capRaise");
    }
    if old != new {
        return Err("upgrade may change only the fork schedule".into());
    }
    Ok(appended)
}
/// Where an upgrade keeps the binding it replaces: keyed by that binding's fingerprint, so every upgrade has its own.
fn backup_name(before: &Invitation) -> String { format!("network.pocol.json.before-{}", &before.fingerprint()[..16]) }
/// An interrupted upgrade's intent. One this release cannot finish (its saved binding runs other consensus rules) is
/// refused with the instruction to finish it with the release that started it.
fn read_intent(pending: &Path) -> Result<UpgradeIntent, String> {
    real_file(pending)?;
    if fs::metadata(pending).map_err(|e| e.to_string())?.len() > (4 * MAX_INVITATION + 4096) as u64 {
        return Err("upgrade intent is too large".into());
    }
    let intent: UpgradeIntent = serde_json::from_slice(&fs::read(pending).map_err(|e| e.to_string())?)
        .map_err(|_| "invalid interrupted upgrade intent; keep the original configuration backup")?;
    match intent.before.consensus_rules_version {
        rules if rules == identity::CONSENSUS_RULES_VERSION => Ok(intent),
        rules => Err(format!("an interrupted upgrade for consensus rules {rules} is pending; finish this upgrade with the PoCol release that started it first")),
    }
}
/// The pending `intent` resumes only with its own file, from a home still bound to its `before` or already to `after`.
fn resumable(intent: UpgradeIntent, saved: &Invitation, after: &Invitation) -> Result<UpgradeIntent, String> {
    if intent.after.fingerprint() != after.fingerprint() || (saved.fingerprint() != intent.before.fingerprint() && saved.fingerprint() != after.fingerprint()) {
        return Err("resume the interrupted upgrade with the same network invitation".into());
    }
    Ok(intent)
}

fn real_file(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(format!("expected a regular non-symlink file: {}", path.display()));
    }
    Ok(())
}

fn sync_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    File::open(path).and_then(|f| f.sync_all()).map_err(|e| e.to_string())?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

// A leftover temporary file is reusable only when it is these public bytes or a
// strict prefix left by an interrupted write. Unexpected data is never discarded.
fn replace_public(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temp = path.with_extension("upgrade-tmp");
    match fs::symlink_metadata(&temp) {
        Ok(_) => {
            real_file(&temp)?;
            let mut options = OpenOptions::new(); options.read(true).write(true);
            #[cfg(unix)]
            { use std::os::unix::fs::OpenOptionsExt; options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK); }
            let mut file = options.open(&temp).map_err(|e| e.to_string())?;
            let meta = file.metadata().map_err(|e| e.to_string())?;
            #[cfg(unix)]
            { use std::os::unix::fs::MetadataExt;
              if meta.nlink() != 1 { return Err("upgrade temporary file must have one link".into()); } }
            if !meta.is_file() || meta.len() > bytes.len() as u64 {
                return Err(format!("unexpected interrupted upgrade file: {}", temp.display()));
            }
            let mut saved = Vec::new(); file.read_to_end(&mut saved).map_err(|e| e.to_string())?;
            if !bytes.starts_with(&saved) { return Err(format!("unexpected interrupted upgrade file: {}", temp.display())); }
            if saved != bytes {
                use std::io::{Seek, SeekFrom};
                file.set_len(0).and_then(|_| file.seek(SeekFrom::Start(0))).map_err(|e| e.to_string())?;
                file.write_all(bytes).and_then(|_| file.sync_all()).map_err(|e| e.to_string())?;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => write_new(&temp, bytes)?,
        Err(e) => return Err(e.to_string()),
    }
    fs::rename(&temp, path).map_err(|e| e.to_string())?;
    sync_directory(path.parent().ok_or("upgrade path has no parent")?)
}

// Read only. A torn/corrupt journal must be recovered by the existing release first.
// Count every stored branch, including a complete uncommitted tail, conservatively.
fn stored_max_height(home: &Path, before: &Invitation) -> Result<(u64, Option<File>), String> {
    let state = home.join("state");
    let meta = match fs::symlink_metadata(&state) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((0, None)),
        Err(e) => return Err(e.to_string()),
    };
    if !meta.is_dir() || meta.file_type().is_symlink() { return Err("state must be a real directory".into()); }
    let lock_path = state.join("LOCK");
    real_file(&lock_path)?;
    let lock = OpenOptions::new().read(true).write(true).open(&lock_path).map_err(|e| e.to_string())?;
    lock.try_lock().map_err(|_| "stop the node before upgrading its network configuration")?;
    let path = state.join("blocks.journal");
    real_file(&path)?;
    let mut reader = BufReader::new(File::open(path).map_err(|e| e.to_string())?);
    let mut head = [0u8; 40];
    reader.read_exact(&mut head).map_err(|_| "incomplete journal; recover with the existing release before upgrading")?;
    let info: serde_json::Value = serde_json::from_str(&before.files["devnet.json"]).map_err(|e| e.to_string())?;
    let genesis = types::unhex(info["genesisHash"].as_str().ok_or("missing genesis hash")?)?;
    if &head[..8] != b"POCOLJ2\n" || head[8..] != genesis {
        return Err("journal identity/version differs; recover with the existing release before upgrading".into());
    }
    let forks = pocol_lp4_execution::profile::ForkSchedule::new(&crate::configured_forks(&info)?).map_err(|e| format!("fork schedule: {e:?}"))?;
    let mut highest = 0;
    loop {
        let mut frame = [0u8; 8];
        if reader.read(&mut frame[..1]).map_err(|e| e.to_string())? == 0 { break; }
        reader.read_exact(&mut frame[1..]).map_err(|_| "incomplete journal record; recover before upgrading")?;
        let length = u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize;
        let mut check = Sha256::new(); check.update(b"POCOL-REC-LEN"); check.update(&frame[..4]);
        if length > crate::store::MAX_RECORD || check.finalize()[..4] != frame[4..] {
            return Err("invalid journal frame; upgrade did not change chain state".into());
        }
        let mut content = vec![0; 32 + length + 1];
        reader.read_exact(&mut content).map_err(|_| "incomplete journal record; recover before upgrading")?;
        let payload = &content[32..32 + length];
        if content[32 + length] != 1 || Sha256::digest(payload)[..] != content[..32] {
            return Err("invalid journal checksum; upgrade did not change chain state".into());
        }
        let (header, _, _) = crate::store::decode_record(payload)?;
        let header = types::decode_header(&header)?;
        if header.genesis_hash.as_slice() != genesis || Some(header.chain_id) != info["chainId"].as_u64()
            || header.protocol_version != forks.active_version(header.h)
        {
            return Err("stored header does not match the existing network schedule".into());
        }
        highest = highest.max(header.h);
    }
    Ok((highest, Some(lock)))
}
pub fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("expected a regular file".into());
    }
    let bytes = read_capped(file).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_INVITATION {
        return Err("file exceeds 1 MiB".into());
    }
    Ok(bytes)
}
/// At most MAX_INVITATION + 1 bytes of `r`, into a buffer reserved at exactly that size, so the read never grows it
/// (A13 counts MAX_INVITATION + 1 for the address book's read, `resources::derive`): `Take` gives `read_to_end` no
/// size hint, and a buffer grown by doubling reaches 2 MiB for any file of 1 MiB or more.
fn read_capped(r: impl Read) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(MAX_INVITATION + 1);
    r.take((MAX_INVITATION + 1) as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}
pub fn pack(network: &Path, seeds: Vec<SocketAddr>, bootstrap: Vec<SocketAddr>, seeds_retired: bool, out: &Path) -> Result<(), String> {
    let mut files = BTreeMap::new();
    for name in FILES {
        files.insert(
            name.into(),
            String::from_utf8(read_bounded(&network.join(name))?)
                .map_err(|_| "genesis files must be UTF-8")?,
        );
    }
    let invitation = Invitation::new_v2(seeds, bootstrap, seeds_retired, files);
    let bytes = serde_json::to_vec_pretty(&invitation).map_err(|e| e.to_string())?;
    Invitation::parse(&bytes)?;
    // Full admission still runs on each device, including its local storage measurement.
    crate::load_spec_for(network, &testnet::local_for_network(network)?, None)?;
    write_new(out, &bytes)?;
    println!("{}", invitation.describe());
    Ok(())
}
fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(path)
        .map_err(|e| format!("create {}: {e}", path.display()))?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())
}
pub fn default_home() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(|p| PathBuf::from(p).join("PoCol"))
            .ok_or("LOCALAPPDATA unavailable; specify --home".into())
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .map(|p| PathBuf::from(p).join(".local/share/pocol"))
            .ok_or("HOME unavailable; specify --home".into())
    }
}
pub struct Home {
    pub path: PathBuf,
    _lock: File,
    /// Set by [`Home::with_key_credential`]: the key comes from this systemd credential, never from the key file.
    credential: Option<Credential>,
}
/// A systemd credential holding this home's key (K1): `name` in `dir`, the service's `$CREDENTIALS_DIRECTORY`.
struct Credential {
    dir: Option<PathBuf>,
    name: String,
}
const KEY_FILE: &str = "identity.pocol-key";
const ADDRESS_FILE: &str = "identity.address";
/// The wallet's own transfer history; it belongs to the account in [`ADDRESS_FILE`].
pub(crate) const ACTIVITY_FILE: &str = "wallet-activity.json";
/// The restored key, written before the swap (`import_key_backup`).
const STAGED_KEY: &str = "identity.pocol-key.restoring";
/// The restored account's address while a restore swaps files; renamed onto [`ADDRESS_FILE`] as the last step, so
/// an interrupted restore is finished, not undone, by the next [`Home::key`] (or the next restore).
const RESTORE_RECORD: &str = "identity.address.restoring";
#[cfg(test)]
thread_local! {
    /// Test hook: `import_key_backup` stops (as a crash would) right before step N of its swap.
    static CRASH_BEFORE: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}
fn crash_point(_step: u8) -> Result<(), String> {
    #[cfg(test)]
    if CRASH_BEFORE.with(|c| c.get()) == _step {
        return Err(format!("simulated crash before restore step {_step}"));
    }
    Ok(())
}
struct Current {
    address: String,
    readable: bool,
}
fn backup_address(secret: &[u8; 32]) -> Result<String, String> {
    Ok(format!("{:#x}", Key::from_secret(secret).map_err(|_| "key backup holds an invalid secp256k1 secret")?.address()))
}
/// `stem` + `suffix` in `dir`, or the first `stem.N` + `suffix` (N < 100) that does not exist yet.
fn free_name(dir: &Path, stem: &str, suffix: &str) -> Result<String, String> {
    (0..100)
        .map(|n| if n == 0 { format!("{stem}{suffix}") } else { format!("{stem}.{n}{suffix}") })
        .find(|name| fs::symlink_metadata(dir.join(name)).is_err())
        .ok_or_else(|| format!("too many files named {stem}*{suffix}; move old ones aside"))
}
/// The address in the identity marker at `marker`, which must be a real file holding `0x` and 40 hex digits.
fn read_marker(marker: &Path) -> Result<String, String> {
    real_file(marker)?;
    let text = String::from_utf8(read_bounded(marker)?).map_err(|_| "invalid identity address marker")?;
    if text.len() != 42 || !text.starts_with("0x") || !text[2..].bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid identity address marker".into());
    }
    Ok(text)
}
/// Rewrites the public identity address marker atomically (temporary file, then rename).
fn set_marker(dir: &Path, address: &str) -> Result<(), String> {
    let marker = dir.join(ADDRESS_FILE);
    if fs::symlink_metadata(&marker).is_ok() {
        real_file(&marker)?;
        if read_bounded(&marker)? == address.as_bytes() {
            return Ok(());
        }
    }
    let temp = dir.join(format!("{ADDRESS_FILE}.tmp"));
    if fs::symlink_metadata(&temp).is_ok() {
        real_file(&temp)?;
        fs::remove_file(&temp).map_err(|e| e.to_string())?;
    }
    write_new(&temp, address.as_bytes())?;
    fs::rename(&temp, &marker).map_err(|e| e.to_string())
}
/// The key of the credential `credential` for the home at `home` ([`Home::with_key_credential`]): its address marker must
/// exist and name the credential's account. Nothing is generated or written, and the key file is never opened, so an
/// interrupted key restore (which `finish_restore` completes from the key file) is refused.
fn credential_key_in(home: &Path, credential: &Credential) -> Result<Key, String> {
    if fs::symlink_metadata(home.join(RESTORE_RECORD)).is_ok() {
        return Err("a key restore is unfinished in this home; finish it with its key file (without --key-credential) first".into());
    }
    let key = keyfile::load_credential(credential.dir.as_deref(), &credential.name)?;
    let marker = home.join(ADDRESS_FILE);
    if fs::symlink_metadata(&marker).is_err() {
        return Err("a key credential serves an existing home only: this home has no identity address marker".into());
    }
    if read_marker(&marker)? != format!("{:#x}", key.address()) {
        return Err("key credential does not match this home's original public identity".into());
    }
    Ok(key)
}
/// An existing home read beside the node that runs it (`pocol register`, Stage 4 PR A1): `pocol start` and the Linux
/// service hold `launcher.lock` while they run, so this view takes no lock. It creates, repairs and writes nothing: it
/// never generates a key, never writes the address marker and never finishes an interrupted key restore (it refuses
/// one, which the node or `pocol identity` finishes). It checks the home as [`Home::open`] does (a real directory owned
/// by this user, mode 0700), so it reads another user's home only as that user.
pub struct HomeReader {
    pub path: PathBuf,
    credential: Option<Credential>,
}
impl HomeReader {
    pub fn open(path: &Path) -> Result<Self, String> {
        let meta = fs::symlink_metadata(path).map_err(|_| format!("{} is not an existing PoCol home", path.display()))?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err("home must be a real directory".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
                return Err("PoCol home must be owned by this user, mode 0700 (run the command as the user the node runs as)".into());
            }
        }
        Ok(Self { path: path.to_path_buf(), credential: None })
    }
    /// As [`Home::with_key_credential`]: the key is the systemd credential `name` in `dir`, never the key file.
    pub fn with_key_credential(mut self, name: &str, dir: Option<PathBuf>) -> Result<Self, String> {
        keyfile::credential_name(name)?;
        self.credential = Some(Credential { dir, name: name.into() });
        Ok(self)
    }
    fn no_restore(&self) -> Result<(), String> {
        if [RESTORE_RECORD, STAGED_KEY].iter().any(|name| fs::symlink_metadata(self.path.join(name)).is_ok()) {
            return Err("a key restore is unfinished in this home; start the node (or run pocol identity) once to finish it, then try again".into());
        }
        Ok(())
    }
    /// The home's public address, from its identity marker alone (no key is read).
    pub fn address(&self) -> Result<Address, String> {
        self.no_restore()?;
        let marker = self.path.join(ADDRESS_FILE);
        if fs::symlink_metadata(&marker).is_err() {
            return Err("this home has no identity yet; run pocol identity (or start the node) first".into());
        }
        read_marker(&marker)?.parse().map_err(|_| "invalid identity address marker".into())
    }
    /// The home's key (its key file, or its credential), which must belong to the address marker's account.
    pub fn key(&self) -> Result<Key, String> {
        let address = self.address()?;
        let key = match &self.credential {
            Some(credential) => credential_key_in(&self.path, credential)?,
            None => {
                let path = self.path.join(KEY_FILE);
                if fs::symlink_metadata(&path).is_err() {
                    return Err("this home's key file is missing (a key held in a systemd credential is read with --key-credential NAME)".into());
                }
                keyfile::load(&path)?
            }
        };
        if key.address() != address {
            return Err("key does not match this home's original public identity".into());
        }
        Ok(key)
    }
    /// The network this home is bound to (its saved `network.pocol.json`), checked as `pocol start` checks it.
    pub fn invitation(&self) -> Result<Invitation, String> {
        let saved = self.path.join("network.pocol.json");
        if fs::symlink_metadata(&saved).is_err() {
            return Err("this home has no network file yet; start the node once first".into());
        }
        real_file(&saved)?;
        Invitation::parse(&read_bounded(&saved)?)
    }
}
impl Home {
    /// [`Home::open`] for a command that must never create a wallet: `path` must already be a directory, so a
    /// mistyped `--home` creates no directory and no lock file.
    pub fn open_existing(path: &Path, command: &str) -> Result<Self, String> {
        if !path.is_dir() {
            return Err(format!("{command} requires an existing PoCol home; it never creates a wallet"));
        }
        Self::open(path)
    }
    pub fn open(path: &Path) -> Result<Self, String> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(path).map_err(|e| e.to_string())?;
        let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err("home must be a real directory".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
                return Err("PoCol home must be owned by this user, mode 0700".into());
            }
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let lock = options
            .open(path.join("launcher.lock"))
            .map_err(|e| e.to_string())?;
        if !lock.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err("invalid launcher lock".into());
        }
        lock.try_lock()
            .map_err(|_| "PoCol is already running or the home cannot be locked")?;
        Ok(Self {
            path: path.to_path_buf(),
            _lock: lock,
            credential: None,
        })
    }
    /// This home's key is read from the systemd credential `name` in `dir` (`$CREDENTIALS_DIRECTORY`, set by
    /// `LoadCredentialEncrypted=`) instead of `identity.pocol-key` (`pocol start --key-credential NAME`, K1). From then on
    /// [`Home::key`] never opens the key file and never falls back to it: an unset directory or a missing credential is
    /// refused (`keyfile::load_credential`). The credential must hold this home's account (its address marker).
    pub fn with_key_credential(mut self, name: &str, dir: Option<PathBuf>) -> Result<Self, String> {
        keyfile::credential_name(name)?;
        self.credential = Some(Credential { dir, name: name.into() });
        Ok(self)
    }
    /// The key of the home's credential ([`Home::with_key_credential`]). Only an existing home holds one: its address
    /// marker must exist and name the credential's account, and nothing is generated or written. The key file is
    /// never opened, so an interrupted key restore (which `finish_restore` completes from the key file) is refused.
    fn credential_key(&self, credential: &Credential) -> Result<Key, String> {
        credential_key_in(&self.path, credential)
    }
    /// Commands that rewrite or inspect the key file have no credential form.
    fn no_credential(&self, command: &str) -> Result<(), String> {
        match self.credential {
            Some(_) => Err(format!("{command} works on the key file; it has no --key-credential form")),
            None => Ok(()),
        }
    }
    pub fn key(&self) -> Result<Key, String> {
        if let Some(credential) = &self.credential {
            return self.credential_key(credential);
        }
        self.finish_restore()?;
        let path = self.path.join("identity.pocol-key");
        // Any existing path, including a bad file or dangling link, must fail rather than rotate identity.
        let marker = self.path.join("identity.address");
        let key = match fs::symlink_metadata(&path) {
            Ok(_) => keyfile::load(&path)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if marker.exists()
                    || self.path.join("state").exists()
                    || self.path.join("network.pocol.json").exists()
                {
                    return Err("existing identity key is missing; restore its backup, never silently replace it (a key held in a systemd credential is read with --key-credential NAME)".into());
                }
                keyfile::generate(&path)?
            }
            Err(e) => return Err(e.to_string()),
        };
        let address = format!("{:#x}", key.address());
        if marker.exists() {
            if read_bounded(&marker)? != address.as_bytes() {
                return Err("key does not match this home's original public identity".into());
            }
        } else {
            write_new(&marker, address.as_bytes())?;
        }
        Ok(key)
    }
    pub fn address(&self) -> Result<String, String> {
        Ok(format!("{:#x}", self.key()?.address()))
    }
    /// A passphrase-encrypted backup of this home's key (`keyfile::backup`, CRY-02) and its address. The
    /// file is opened again before it is returned, so a backup that would not restore is never handed out.
    /// The plaintext key is never written anywhere; the caller stores the returned ciphertext.
    pub fn export_key_backup(&self, passphrase: &[u8]) -> Result<(Vec<u8>, String), String> {
        backup::check_new_passphrase(passphrase)?;
        let key = self.key()?;
        let secret = Zeroizing::new(key.secret());
        let file = backup::seal_checked(&secret, passphrase)?;
        Ok((file, format!("{:#x}", key.address())))
    }
    /// What restoring `file` would do, without writing anything: the backup's address, the account this home
    /// holds now (`null` for a new home) and whether restoring replaces it (then `import_key_backup` needs
    /// `replace` = `current`).
    pub fn inspect_key_backup(&self, file: &[u8], passphrase: &[u8]) -> Result<serde_json::Value, String> {
        self.no_credential("inspect-key-backup")?;
        let address = backup_address(&*backup::open(file, passphrase)?)?;
        let current = self.current_identity()?;
        let replaces = current.as_ref().is_some_and(|c| !c.address.eq_ignore_ascii_case(&address));
        Ok(serde_json::json!({"address": address, "current": current.as_ref().map(|c| &c.address),
            "currentKeyReadable": current.as_ref().map(|c| c.readable), "replaces": replaces}))
    }
    /// Restores the key in `file` into this home. Restoring the account the home already holds only repairs a
    /// missing key file or address marker. Another account replaces the current one only when `replace` names
    /// the current address (the confirmation the user saw); the old key file is kept beside it as
    /// `identity.pocol-key.replaced-<address>`, never deleted, and its wallet activity moves aside with it.
    pub fn import_key_backup(&self, file: &[u8], passphrase: &[u8], replace: Option<&str>) -> Result<serde_json::Value, String> {
        self.no_credential("import-key")?;
        let secret = backup::open(file, passphrase)?;
        self.finish_restore()?;
        let address = backup_address(&secret)?;
        let current = self.current_identity()?;
        let key_path = self.path.join(KEY_FILE);
        let same = current.as_ref().is_some_and(|c| c.address.eq_ignore_ascii_case(&address));
        match &current {
            // The key file already holds this account: only the marker can need repair.
            Some(c) if same && c.readable => {
                set_marker(&self.path, &c.address)?;
                return Ok(serde_json::json!({"address": c.address, "changed": false}));
            }
            Some(c) if !same && !replace.is_some_and(|r| r.eq_ignore_ascii_case(&c.address)) => {
                return Err(format!("This wallet holds account {}. Confirm replacing it to restore {address}", c.address));
            }
            _ => {}
        }
        // Stage the restored key and the record naming its address, move the current key aside, swap, then
        // rename the record onto the marker. The directory is synced after every step, and a crash at any point
        // leaves a state the next `key()` finishes (`finish_restore`): before the old key moves, nothing changed;
        // after, the restore completes. A staged key or record left by an interrupted restore that never reached
        // the swap holds a key from a backup file, so it is replaced.
        let (staged, record) = (self.path.join(STAGED_KEY), self.path.join(RESTORE_RECORD));
        if let Some(c) = &current {
            // The marker names the account being replaced, so a finished restore knows whose activity moves aside.
            set_marker(&self.path, &c.address)?;
        }
        for leftover in [&staged, &record] {
            if fs::symlink_metadata(leftover).is_ok() {
                real_file(leftover)?;
                fs::remove_file(leftover).map_err(|e| e.to_string())?;
            }
        }
        keyfile::store(&staged, &secret)?;
        write_new(&record, address.as_bytes())?;
        sync_directory(&self.path)?;
        crash_point(1)?;
        let mut retired = serde_json::Value::Null;
        if let Some(c) = &current {
            if fs::symlink_metadata(&key_path).is_ok() {
                let name = free_name(&self.path, &format!("{KEY_FILE}.replaced-{}", c.address), "")?;
                fs::rename(&key_path, self.path.join(&name)).map_err(|e| e.to_string())?;
                sync_directory(&self.path)?;
                retired = name.into();
            }
            crash_point(2)?;
            self.retire_activity(&address)?;
        }
        crash_point(3)?;
        fs::rename(&staged, &key_path).map_err(|e| e.to_string())?;
        sync_directory(&self.path)?;
        crash_point(4)?;
        fs::rename(&record, self.path.join(ADDRESS_FILE)).map_err(|e| e.to_string())?;
        sync_directory(&self.path)?;
        Ok(serde_json::json!({"address": address, "changed": true,
            "previous": current.map(|c| c.address), "previousKeyFile": retired}))
    }
    /// Finishes a restore that a crash interrupted after the current key was moved aside: the staged key takes
    /// the key file's place if that is still empty, and the record becomes the address marker once the key file
    /// holds the recorded account, the replaced account's activity moving aside first. A record whose restore
    /// never reached the swap is left for the next restore to replace; nothing is ever deleted here.
    fn finish_restore(&self) -> Result<(), String> {
        let record = self.path.join(RESTORE_RECORD);
        if fs::symlink_metadata(&record).is_err() {
            return Ok(());
        }
        real_file(&record)?;
        let recorded = read_bounded(&record)?;
        let address_of = |path: &Path| keyfile::load(path).ok().map(|k| format!("{:#x}", k.address()));
        let (key_path, staged) = (self.path.join(KEY_FILE), self.path.join(STAGED_KEY));
        if fs::symlink_metadata(&key_path).is_err() && fs::symlink_metadata(&staged).is_ok() {
            real_file(&staged)?;
            if address_of(&staged).is_some_and(|a| a.as_bytes() == recorded) {
                fs::rename(&staged, &key_path).map_err(|e| e.to_string())?;
                sync_directory(&self.path)?;
            }
        }
        if address_of(&key_path).is_some_and(|a| a.as_bytes() == recorded) {
            self.retire_activity(&String::from_utf8_lossy(&recorded))?;
            fs::rename(&record, self.path.join(ADDRESS_FILE)).map_err(|e| e.to_string())?;
            sync_directory(&self.path)?;
        }
        Ok(())
    }
    /// Another account's transfers are not `restored`'s history: while the marker still names the replaced
    /// account, its `wallet-activity.json` moves aside as `wallet-activity.replaced-<address>.json` (a lost or
    /// unreadable key of the same account keeps it). Idempotent, and run before the record becomes the marker
    /// by both the restore and [`Home::finish_restore`], so no crash point leaves the old history in place.
    fn retire_activity(&self, restored: &str) -> Result<(), String> {
        let (marker, activity) = (self.path.join(ADDRESS_FILE), self.path.join(ACTIVITY_FILE));
        if fs::symlink_metadata(&marker).is_err() || fs::symlink_metadata(&activity).is_err() {
            return Ok(());
        }
        let old = read_marker(&marker)?;
        if old.eq_ignore_ascii_case(restored) {
            return Ok(());
        }
        let name = free_name(&self.path, &format!("wallet-activity.replaced-{old}"), ".json")?;
        fs::rename(&activity, self.path.join(name)).map_err(|e| e.to_string())?;
        sync_directory(&self.path)
    }
    /// The account this home is bound to: its key file's address, or, when the key file is missing or cannot
    /// be read (another Windows profile, a damaged file), the address marker's. `None` for a new home.
    fn current_identity(&self) -> Result<Option<Current>, String> {
        let (key_path, marker) = (self.path.join(KEY_FILE), self.path.join(ADDRESS_FILE));
        let readable = match fs::symlink_metadata(&key_path) {
            Ok(_) => keyfile::load(&key_path).ok().map(|k| format!("{:#x}", k.address())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        if let Some(address) = readable {
            return Ok(Some(Current { address, readable: true }));
        }
        match fs::symlink_metadata(&marker) {
            Ok(_) => Ok(Some(Current { address: read_marker(&marker)?, readable: false })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if fs::symlink_metadata(&key_path).is_ok() {
                    return Err("the identity key cannot be read and no address marker names it; nothing changed".into());
                }
                Ok(None)
            }
            Err(e) => Err(e.to_string()),
        }
    }
    /// Explicit, resumable public configuration upgrade. Never opens the wallet key or
    /// the state database for writing, and never creates a new identity or chain.
    pub fn upgrade(&self, bytes: &[u8]) -> Result<Invitation, String> {
        let after = Invitation::parse(bytes)?;
        let saved = self.saved()?;
        let binding = self.path.join("network.pocol.json");
        let pending = self.path.join(UPGRADE_PENDING);
        let resuming = fs::symlink_metadata(&pending).is_ok();
        if !resuming && saved.fingerprint() == after.fingerprint() {
            self.network_files(&after, None)?;
            return Ok(after);
        }
        let intent = if resuming { resumable(read_intent(&pending)?, &saved, &after)? } else { UpgradeIntent { before: saved, after: after.clone() } };
        let network = self.path.join("network");
        let (_appended, _state_lock) = self.plan(&intent.before, &after, resuming)?;
        let original = serde_json::to_vec_pretty(&intent.before).map_err(|e| e.to_string())?;
        let backup = self.path.join(backup_name(&intent.before));
        if !self.backup_kept(&intent.before)? { replace_public(&backup, &original)?; }
        if !resuming {
            replace_public(&pending, &serde_json::to_vec(&intent).map_err(|e| e.to_string())?)?;
        }
        crate::crash_point("network-upgrade-intent");
        replace_public(&network.join("devnet.json"), after.files["devnet.json"].as_bytes())?;
        crate::crash_point("network-upgrade-metadata");
        replace_public(&binding, bytes)?;
        crate::crash_point("network-upgrade-binding");
        fs::remove_file(pending).map_err(|e| e.to_string())?;
        sync_directory(&self.path)?;
        Ok(after)
    }
    /// A read-only dry run of `upgrade` under the state lock (plan §1.7): `change` is "none" (already applied),
    /// "rebind" (the same rules and schedule in a newer file) or "activation" (`appended` lists the new entries),
    /// beside the new invitation's `describe()`. It makes every check `upgrade` makes before it writes. An upgrade this
    /// release left pending is finished only by `upgrade` with the same file, so for that file the dry run reports the
    /// interrupted transition (from the intent's binding) with `resuming: true` and the wallets confirm and resume it;
    /// any other file is refused, as `upgrade` refuses it. Refusing the same file left a wallet with no way to resume.
    pub fn inspect_upgrade(&self, bytes: &[u8]) -> Result<serde_json::Value, String> {
        let after = Invitation::parse(bytes)?;
        let saved = self.saved()?;
        let pending = self.path.join(UPGRADE_PENDING);
        let resuming = fs::symlink_metadata(&pending).is_ok();
        let before = if resuming { resumable(read_intent(&pending)?, &saved, &after)?.before } else { saved };
        let appended = if !resuming && before.fingerprint() == after.fingerprint() {
            self.network_files(&after, None)?;
            None
        } else {
            let (appended, _state_lock) = self.plan(&before, &after, resuming)?;
            self.backup_kept(&before)?;
            Some(appended)
        };
        let mut out = after.describe();
        out["change"] = match &appended { None => "none", Some(a) if a.is_empty() => "rebind", Some(_) => "activation" }.into();
        out["appended"] = serde_json::json!(appended.unwrap_or_default());
        out["resuming"] = resuming.into();
        // A7 (D17): what changes beside the network itself, to compare with the published list and fingerprint.
        out["bootstrapBefore"] = serde_json::json!(before.bootstrap);out["bootstrapAfter"] = serde_json::json!(after.bootstrap);
        out["seedsRetiredBefore"] = before.seeds_retired.into();out["seedsRetiredAfter"] = after.seeds_retired.into();
        out["fingerprintBefore"] = before.fingerprint().into();out["fingerprintAfter"] = after.fingerprint().into();
        Ok(out)
    }
    /// Whether `before`'s backup exists. One that exists must be a regular file holding `before`, or nothing is written.
    fn backup_kept(&self, before: &Invitation) -> Result<bool, String> {
        let backup = self.path.join(backup_name(before));
        if fs::symlink_metadata(&backup).is_err() { return Ok(false) }
        real_file(&backup)?;
        if Invitation::parse_saved(&read_bounded(&backup)?)?.fingerprint() != before.fingerprint() {
            return Err("existing original-invitation backup differs; nothing changed".into());
        }
        Ok(true)
    }
    /// The saved binding, after the checks every upgrade path makes first: the key, its address and the binding
    /// are regular files (with a key credential, the credential holds the marker's account instead). Well-formed only;
    /// the transition checks its rules.
    fn saved(&self) -> Result<Invitation, String> {
        match self.credential {
            Some(_) => drop(self.key()?),
            None => real_file(&self.path.join("identity.pocol-key"))?,
        }
        real_file(&self.path.join("identity.address"))?;
        let binding = self.path.join("network.pocol.json");
        real_file(&binding)?;
        Invitation::parse_saved(&read_bounded(&binding)?)
    }
    /// The local network files equal `expected`'s, or, while resuming, devnet.json may already be `resumed`'s.
    fn network_files(&self, expected: &Invitation, resumed: Option<&Invitation>) -> Result<(), String> {
        let network = self.path.join("network");
        let meta = fs::symlink_metadata(&network).map_err(|e| e.to_string())?;
        if !meta.is_dir() || meta.file_type().is_symlink() { return Err("network must be a real directory".into()); }
        for name in FILES {
            let path = network.join(name);
            real_file(&path)?;
            let actual = read_bounded(&path)?;
            if actual != expected.files[name].as_bytes() && !(name == "devnet.json" && resumed.is_some_and(|a| actual == a.files[name].as_bytes())) {
                return Err(format!("local network file changed: {name}"));
            }
        }
        Ok(())
    }
    /// Everything an upgrade checks before it writes, shared with the dry run: the transition, the upgraded profile,
    /// the local network files and, when entries are appended, that the first is above every stored block. The
    /// state lock is always taken and is held by the returned file until the caller drops it.
    fn plan(&self, before: &Invitation, after: &Invitation, resuming: bool) -> Result<(Vec<(u16, u64)>, Option<File>), String> {
        let appended = upgrade_transition(before, after)?;
        let info = after.info()?;
        let genesis: [u8; 32] = types::unhex(info["genesisHash"].as_str().ok_or("missing genesis hash")?)?
            .try_into().map_err(|_| "invalid genesis hash")?;
        let chain_id = info["chainId"].as_u64().ok_or("missing chain ID")?;
        // The kinds a node boots this chain with (`boot_admission`, OWNER-DECISIONS-2026-11-20 D5).
        let (kind, node, _) = crate::boot_admission(chain_id);
        pocol_lp4_execution::profile::ProfileIdentity::validate_with_raise(
            &types::unhex(after.files["genesis.spec.hex"].trim())?, &genesis,
            chain_id,
            kind,
            node,
            &crate::configured_forks(&info)?,
            crate::configured_cap_raise(&info)?.as_ref(),
        ).map_err(|e| format!("upgraded network profile: {e:?}"))?;
        self.network_files(before, resuming.then_some(after))?;
        let (height, lock) = stored_max_height(&self.path, before)?;
        if let Some(&(_, first)) = appended.first() {
            if first <= height {
                return Err(format!("activation {first} must be above every stored block (highest {height})"));
            }
        }
        Ok((appended, lock))
    }
    /// Binds a new home to `bytes`, or checks that an existing binding is the same network (`content_key`): a newer
    /// file of the saved network is accepted read-only. An existing binding is never rewritten here.
    pub fn import(&self, bytes: &[u8]) -> Result<Invitation, String> {
        let pending = self.path.join(UPGRADE_PENDING);
        if fs::symlink_metadata(&pending).is_ok() {
            read_intent(&pending)?;
            return Err("network upgrade is incomplete; resume the explicit upgrade command with the same invitation".into());
        }
        let invitation = Invitation::parse(bytes)?;
        let binding = self.path.join("network.pocol.json");
        if binding.exists() {
            let saved = Invitation::parse(&read_bounded(&binding)?)?;
            if saved.content_key() != invitation.content_key() {
                return Err("this home is bound to another invitation; if this is the same network in a newer form run `pocol upgrade`; otherwise use a separate home".into());
            }
        } else {
            write_new(&binding, bytes)?;
        }
        let network = self.path.join("network");
        fs::create_dir_all(&network).map_err(|e| e.to_string())?;
        for name in FILES {
            let path = network.join(name);
            let expected = invitation.files[name].as_bytes();
            if path.exists() {
                if read_bounded(&path)? != expected {
                    return Err(format!("local network file changed: {name}"));
                }
            } else {
                write_new(&path, expected)?;
            }
        }
        Ok(invitation)
    }
    /// `pocol start`: the node with `peers` as static configured peers (`--peer`) besides the invitation's seeds.
    pub fn run(
        &self,
        listen: Option<SocketAddr>,
        rpc: Option<SocketAddr>,
        peers: &[SocketAddr],
        stop: impl FnMut(&mut node::Node) -> bool,
    ) -> Result<(), String> {
        self.run_mode(listen,rpc,peers,true,stop)
    }
    pub fn run_mode(
        &self, listen: Option<SocketAddr>, rpc: Option<SocketAddr>, peers: &[SocketAddr], mining: bool,
        mut stop: impl FnMut(&mut node::Node) -> bool,
    ) -> Result<(), String> {
        let key = self.key()?;
        let invitation = self.import(&read_bounded(&self.path.join("network.pocol.json"))?)?;
        if rpc.is_some_and(|a| !a.ip().is_loopback()) {
            return Err("native RPC must remain loopback-only".into());
        }
        let data = self.path.join("state");
        let spec =
            crate::load_spec_for(&self.path.join("network"), &testnet::local_for_network(&self.path.join("network"))?, Some(&data))?;
        let declared: serde_json::Value =
            serde_json::from_str(&invitation.files["devnet.json"]).map_err(|e| e.to_string())?;
        if declared["genesisHash"] != types::hex(&spec.genesis_hash()) {
            return Err("invitation genesis hash mismatch".into());
        }
        let (peers, seeds, is_seed) = invitation.launch_peers(listen, peers);
        let bootstrap = invitation.bootstrap().to_vec();
        let (k_safe, k_alarm) = confirmation_from(|k| std::env::var(k).ok())?;
        let cfg = node::Config {
            dir: data,
            name: "pocol".into(),
            miner: mining.then_some(key),
            listen,
            peers,
            rpc,
            stop_at: None,
            log: true,
            limits: node::Limits {
                state_store: true,
                mem_budget: std::env::var("POCOL_MEMORY_BUDGET_BYTES").ok().map(|s|s.parse::<u64>().map_err(|_|"Invalid POCOL_MEMORY_BUDGET_BYTES")).transpose()?.unwrap_or(node::MEM_BUDGET),
                // V3-26: the depth of the RPC `safe` tag and the reorg alarm depth (node-local, never validity).
                k_safe,
                k_alarm,
                // Local P2P policy (net::Limits::peers_max, per_group_max): the established inbound peers, and inbound
                // peers per public address group. A13 counts every inbound place against POCOL_MEMORY_BUDGET_BYTES, so an
                // operator who lowers the budget lowers POCOL_PEERS_MAX with it.
                net: crate::net::Limits {
                    // An empty value counts as unset.
                    peers_max: std::env::var("POCOL_PEERS_MAX").ok().filter(|s|!s.trim().is_empty()).map(|s|crate::net::parse_peers_max(&s).map_err(|_|"Invalid POCOL_PEERS_MAX")).transpose()?.unwrap_or(crate::net::Limits::default().peers_max),
                    // An empty value counts as unset.
                    per_group_max: std::env::var("POCOL_PER_GROUP_MAX").ok().filter(|s|!s.trim().is_empty()).map(|s|s.trim().parse::<usize>().map_err(|_|"Invalid POCOL_PER_GROUP_MAX")).transpose()?.unwrap_or(crate::net::Limits::default().per_group_max),
                    ..Default::default()
                },
                // Peer discovery (VA-SPEC §1a): POCOL_DISCOVERY, POCOL_DISCOVER_LOCAL and POCOL_OUTBOUND, as for `pocold run`;
                // the invitation's seeds and bootstrap addresses.
                discovery: { let mut d = node::Discovery::default(); d.env(false, false)?; d.outbound_env(false)?;
                    d.seeds = seeds; d.is_seed = is_seed; d.bootstrap = bootstrap; d.seeds_retired = invitation.seeds_retired(); d },
                // Stage 4 PR B6: the presence check-in client (inert without `beacon`, which no build sets before compiled
                // anchors, G3; then off until the miner consents). `pocol start` is the miner role; the apps start in
                // the role saved in Settings and switch it with set_mode.
                presence: Some(node::presence::checkin::Settings {
                    home: self.path.clone(),
                    miner_role: mining || crate::wallet::read_mode(&self.path) == crate::wallet::AppMode::Miner,
                    tune: Default::default(),
                }),
                ..Default::default()
            },
        };
        let mut node = node::Node::open(cfg, spec)?;
        // The booted admission's identity, approval and readiness, computed (readiness::start_line), never a label.
        eprintln!("{}", crate::readiness::start_line(node.chain.spec.admission()));
        node.start_network()?;
        node.run_controlled(|n| stop(n));
        node.checkpoint_now()?;
        Ok(())
    }
}

/// V3-26 (owner decision 12; node-local, never validity): the confirmation settings `pocol start` passes to its node,
/// read from POCOL_K_SAFE and POCOL_K_ALARM as `pocold run` reads them when its flags are absent (defaults node::K_SAFE
/// and node::K_ALARM). A value that is not a number (an empty one included) is refused here; Node::open then refuses a
/// pair outside 1 <= k_safe <= k_alarm with k_safe < K_hist (`node::check_confirmation`).
fn confirmation_from(var: impl Fn(&str) -> Option<String>) -> Result<(u64, u64), String> {
    let get = |name: &str, default: u64| -> Result<u64, String> {
        var(name).map(|s| s.parse::<u64>().map_err(|_| format!("Invalid {name}"))).transpose().map(|v| v.unwrap_or(default))
    };
    Ok((get("POCOL_K_SAFE", node::K_SAFE)?, get("POCOL_K_ALARM", node::K_ALARM)?))
}

#[cfg(test)]
mod confirmation_tests {
    use super::*;
    fn read(vars: &[(&str, &str)]) -> Result<(u64, u64), String> {
        let m: std::collections::HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        confirmation_from(|k| m.get(k).cloned())
    }
    /// Review N2 (owner decision 12): `pocol start` reads POCOL_K_SAFE and POCOL_K_ALARM, each on its own, and a pair
    /// with POCOL_K_ALARM below POCOL_K_SAFE is refused by the open's check.
    #[test]
    fn pocol_start_reads_k_safe_and_k_alarm_from_the_environment() {
        let k_hist = crate::single_host_local().k_hist as u64;
        assert_eq!(read(&[]), Ok((node::K_SAFE, node::K_ALARM)), "the defaults when unset");
        assert_eq!(read(&[("POCOL_K_SAFE", "7")]), Ok((7, node::K_ALARM)));
        assert_eq!(read(&[("POCOL_K_ALARM", "90")]), Ok((node::K_SAFE, 90)));
        let pair = read(&[("POCOL_K_SAFE", "8"), ("POCOL_K_ALARM", "7")]).unwrap();
        assert_eq!(pair, (8, 7), "both variables are read");
        assert!(node::check_confirmation(pair.0, pair.1, k_hist).unwrap_err().contains("k_safe 8 exceeds k_alarm 7"));
        let pair = read(&[("POCOL_K_ALARM", "5")]).unwrap();
        assert!(node::check_confirmation(pair.0, pair.1, k_hist).unwrap_err().contains("k_safe 6 exceeds k_alarm 5"));
        let pair = read(&[("POCOL_K_SAFE", "40"), ("POCOL_K_ALARM", "60")]).unwrap();
        assert!(node::check_confirmation(pair.0, pair.1, k_hist).unwrap_err().contains("k_safe 40 must be below K_hist 32"));
        for bad in ["x", "", "-1", "6.0"] {
            assert_eq!(read(&[("POCOL_K_SAFE", bad)]), Err("Invalid POCOL_K_SAFE".into()), "{bad:?}");
            assert_eq!(read(&[("POCOL_K_ALARM", bad)]), Err("Invalid POCOL_K_ALARM".into()), "{bad:?}");
        }
    }
}
#[cfg(test)]
mod upgrade_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!("pocol-upgrade-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Scratch { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
    fn invitation() -> Invitation {
        let info = serde_json::json!({"keyMode":"independent-key-files", "chainId":777915,
            "genesisHash":types::hex(&[7; 32]), "forks":[[1,0]]});
        Invitation { schema: SCHEMA_V2.into(), consensus_rules_version: identity::CONSENSUS_RULES_VERSION,
            seeds: vec!["127.0.0.1:30300".parse().unwrap()], files: BTreeMap::from([
                ("alloc.json".into(), "{}".into()), ("genesis.spec.hex".into(), "00".into()),
                ("devnet.json".into(), info.to_string()),
            ]), bootstrap: vec![], seeds_retired: false }
    }
    #[test]
    fn description_does_not_relabel_fixture_networks_or_change_invitation_identity() {
        let invitation = invitation();
        let bytes = serde_json::to_vec(&invitation).unwrap();
        let fingerprint = invitation.fingerprint();
        let description = invitation.describe();
        // Its genesis cannot be read, so nothing supports a name, an environment or a scope.
        for k in ["networkName", "networkEnvironment", "networkScope", "launchApprovalReference"] { assert!(description[k].is_null(), "{k}: {description}"); }
        assert!(description.get("networkName").is_none(), "an unsupported name is left out (the wallets show their own label)");
        assert_eq!((description["publicLaunchApproved"].clone(), description["publicLaunchReady"].clone()), (false.into(), false.into()));
        let ids: Vec<&str> = description["launchBlockers"].as_array().unwrap().iter().map(|b| b["id"].as_str().unwrap()).collect();
        assert_eq!(ids.last(), Some(&"genesis-unreadable"), "{ids:?}");
        assert_eq!(description["networkFingerprint"], fingerprint);
        assert_eq!(serde_json::to_vec(&invitation).unwrap(), bytes);
        assert_eq!(invitation.fingerprint(), fingerprint);
    }
    /// V3-28 H1, OWNER-DECISIONS-2026-11-20 D4: a network `pocold init-testnet` generated is not approved, for computed
    /// reasons, and its technical readiness reflects the admission devnet.json records.
    #[test]
    fn a_generated_network_reports_computed_launch_blockers() {
        let invitation = generated(serde_json::Value::Null);
        let description = invitation.describe();
        assert!(description["networkName"].is_null() && description["networkScope"].is_null(), "not a pinned public network; nothing booted");
        assert_eq!(description["networkEnvironment"], "devnet");
        assert_eq!((description["publicLaunchApproved"].clone(), description["publicLaunchReady"].clone()), (false.into(), false.into()));
        let blockers = description["launchBlockers"].as_array().unwrap();
        let ids: Vec<&str> = blockers.iter().map(|b| b["id"].as_str().unwrap()).collect();
        let pending: Vec<&str> = description["technicalReadiness"]["pending"].as_array().unwrap().iter().map(|b| b["id"].as_str().unwrap()).collect();
        for id in ["network-not-release-pinned", "launch-not-approved", "admission-not-booted"] { assert!(ids.contains(&id), "{id}: {ids:?}"); }
        for id in ["plan-gate-Q1", "admission-scope", "profile-kind"] { assert!(pending.contains(&id) && !ids.contains(&id), "{id}: {pending:?}"); }
        assert_eq!(description["technicalReadiness"]["complete"], false);
        // Phase 6a: the generated network is v3 from genesis (specVersion 2), so v3-inactive is not among them.
        assert!(!ids.contains(&"no-network") && !ids.contains(&"genesis-unreadable") && !ids.contains(&"spec-version") && !ids.contains(&"v3-inactive"), "{ids:?}");
        let info = invitation.info().unwrap();
        let (chain_id, genesis) = computed(&invitation);
        let pinned = blockers.iter().find(|b| b["id"] == "network-not-release-pinned").unwrap()["detail"].as_str().unwrap().to_string();
        assert!(pinned.contains(&chain_id.to_string()) && pinned.contains(&genesis), "{pinned}");
        // Exactly the computed fields: build facts, then the network's (devnet.json's recorded admission).
        let forks = crate::configured_forks(&info).unwrap();
        let want = crate::readiness::json(&invitation.readiness(&info));
        for k in ["publicLaunchApproved", "launchApprovalReference", "publicLaunchReady", "launchBlockers", "technicalReadiness"] { assert_eq!(description[k], want[k], "{k}"); }
        // The v3 rules are active by the genesis' specVersion 2; the schedule here has no cap raise (fork 3).
        assert!(forks.iter().all(|&(v, _)| v < 3));
        assert!(description.get("fullNonceActivationHeight").is_none());
    }
    /// V3-28 H1 (review), OWNER-DECISIONS-2026-11-20 D4: a devnet.json that records a cleared admission and the network
    /// profile, with every build fact cleared, is never approved in the launcher, pinned or not, with whatever pin: it
    /// boots nothing, and nothing commits to what devnet.json says about itself. Its record does not change the blockers.
    #[test]
    fn a_forged_recorded_admission_clears_nothing_in_the_launcher() {
        use crate::readiness::{ExpectedAdmission, NetworkProfile, PUBLIC_MAINNET_APPROVAL};
        use pocol_lp4_execution::admission::Scope;
        let honest = generated(serde_json::Value::Null);
        let (chain_id, _) = computed(&honest);
        let ids = |i: &Invitation, build: &crate::readiness::Build| -> (bool, Vec<String>) {
            let r = i.readiness_for(build, &i.info().unwrap());
            (r.approved, r.blockers.into_iter().map(|b| b.id).collect())
        };
        let forged = forged_admission(&honest);
        for admission in [ExpectedAdmission { scope: Scope::ExperimentalDevnet, ..ExpectedAdmission::LAUNCH }, ExpectedAdmission::LAUNCH, ExpectedAdmission::PUBLIC_MAINNET, ExpectedAdmission::FRESH_NETWORK] {
            for approval in [None, Some(PUBLIC_MAINNET_APPROVAL)] {
                let pinned = pinned_build(&honest, admission, approval);
                let want: Vec<String> = if approval.is_some() && admission.approvable() { vec!["admission-not-booted".into()] }
                    else { vec!["launch-not-approved".into(), "admission-not-booted".into()] };
                for i in [&honest, &forged] { assert_eq!(ids(i, &pinned), (false, want.clone()), "{admission:?} {approval:?}"); }
            }
        }
        assert!(!pocol_lp4_execution::profile::network_chain(chain_id));
        // Unpinned (this release's NETWORK_PROFILES, empty), the forged file also keeps the blocker.
        let unpinned = crate::readiness::Build { network_profiles: vec![], ..pinned_build(&honest, ExpectedAdmission::LAUNCH, Some(PUBLIC_MAINNET_APPROVAL)) };
        assert_eq!(ids(&forged, &unpinned).1, ["network-not-release-pinned", "launch-not-approved", "admission-not-booted"]);
        // Its technical readiness is the record's then: a forged record drops its own items, never a blocker, and its
        // network profile does not count off a network chain (R22).
        let pending: Vec<String> = forged.readiness_for(&unpinned, &forged.info().unwrap()).pending.into_iter().map(|b| b.id).collect();
        assert_eq!(pending, ["profile-kind"]);
        // The public description of the forged file says the same, and is false.
        let description = forged.describe();
        assert_eq!((description["publicLaunchApproved"].clone(), description["publicLaunchReady"].clone()), (false.into(), false.into()));
        assert!(description["launchBlockers"].as_array().unwrap().iter().any(|b| b["id"] == "admission-not-booted"));
        // A pin of another genesis on the same chain is no pin of this network.
        let mut other = pinned_build(&honest, ExpectedAdmission::LAUNCH, Some(PUBLIC_MAINNET_APPROVAL));
        other.network_profiles = vec![NetworkProfile { genesis_hash: [0; 32], ..other.network_profiles[0] }];
        assert_eq!(ids(&forged, &other).1, ["network-not-release-pinned", "launch-not-approved", "admission-not-booted"]);
    }
    /// OWNER-DECISIONS-2026-11-20 D4: a pin of the network, whatever its expected admission, never drops
    /// `admission-not-booted` in the launcher (it boots nothing). The pin replaces devnet.json in technical readiness:
    /// the honest experimental record and a forged cleared one give the same pending items, the pinned expected
    /// admission's, and the description reports the pin's approval reference and names its expected admission.
    #[test]
    fn a_pinned_admission_never_clears_admission_not_booted() {
        use crate::readiness::{ExpectedAdmission, PUBLIC_MAINNET_APPROVAL};
        let honest = generated(serde_json::Value::Null);
        let (chain_id, _) = computed(&honest);
        for (admission, approval) in [(ExpectedAdmission::LAUNCH, Some(PUBLIC_MAINNET_APPROVAL)), (ExpectedAdmission::PUBLIC_MAINNET, Some(PUBLIC_MAINNET_APPROVAL)), (ExpectedAdmission::FRESH_NETWORK, None)] {
            let pinned = pinned_build(&honest, admission, approval);
            for invitation in [honest.clone(), forged_admission(&honest)] {
                let r = invitation.readiness_for(&pinned, &invitation.info().unwrap());
                assert!(!r.approved && !r.ready());
                assert!(r.blockers.iter().any(|b| b.id == "admission-not-booted" && b.detail.contains(&format!("This release pins {} for it, approval reference {}", admission.name(), approval.unwrap_or("none")))), "{r:?}");
                assert_eq!(r.approval_reference, approval);
                // The pinned admission's items (the build here has no open plan gate).
                let f = admission.facts(chain_id);
                let mut want: Vec<String> = vec![];
                if f.scope != "specification" { want.push("admission-scope".into()) }
                want.extend(f.conditions.iter().map(|c| format!("admission-condition-{c}")));
                want.extend(f.waivers.iter().map(|x| format!("admission-waiver-{x}")));
                if !f.network_profile { want.push("profile-kind".into()) }
                assert_eq!(r.pending.into_iter().map(|b| b.id).collect::<Vec<_>>(), want, "{admission:?}");
            }
        }
        // This release pins no network with an approvable admission, and not this invitation's: with this build's facts
        // the invitation keeps admission-not-booted.
        assert!(crate::readiness::NETWORK_PROFILES.iter().all(|p| p.admission != ExpectedAdmission::LAUNCH));
        let info = honest.info().unwrap();
        assert!(honest.readiness(&info).blockers.iter().any(|b| b.id == "admission-not-booted"));
    }
    /// A build with every build fact cleared and no open plan gate that pins this invitation's network with `admission`
    /// and `approval`.
    fn pinned_build(i: &Invitation, admission: crate::readiness::ExpectedAdmission, approval: Option<&'static str>) -> crate::readiness::Build {
        let (chain_id, genesis) = computed(i);
        let genesis_hash: [u8; 32] = types::unhex(&genesis).unwrap().try_into().unwrap();
        crate::readiness::Build { spec_version: 2, consensus_pinned: true, test_features: vec![], v3_launch_blockers: vec![],
            plan_gates_open: vec![], network_profiles: vec![crate::readiness::NetworkProfile { chain_id, genesis_hash, admission, approval }] }
    }
    /// The invitation with a devnet.json that records a cleared specification admission and the network profile.
    fn forged_admission(honest: &Invitation) -> Invitation {
        let mut forged = honest.clone();
        let mut info = forged.info().unwrap();
        info["admission"] = serde_json::json!({"scope":"specification","conditions":[],"waivers":[]});
        info["profileKind"] = "Network".into();
        forged.files.insert("devnet.json".into(), info.to_string());
        forged
    }
    /// Phase 6a: a spec-1 invitation still decodes, and no schedule makes it v3. With the cap-raise schedule
    /// [(1,0),(2,H'),(3,H)] and its capRaise (`configured_forks` accepts the form; it never sees the genesis) the dry
    /// run still reports `v3-inactive`, naming the retired spec-1 rule set; the same files with a v3 genesis do not.
    #[test]
    fn a_spec1_invitation_is_v3_inactive_under_any_schedule() {
        use pocol_lp4_execution::{devnet, genesis_spec as gs};
        let mut cfg = devnet::DevnetConfig::new(777936, 1_700_000_000, &["one"]);
        cfg.spec_version = 1;
        cfg.nonce_mode = 0;
        let m = devnet::miner_identity("one");
        let spec = gs::GenesisSpec { spec_version: 1, chain_id: 777936, cp: cfg.cp(), alloc_root: [0; 32],
            m0_list: vec![gs::Member { id: m.id.0 .0, reward_addr: m.reward.0 .0 }], sys_code_hash: [0; 32] };
        let raise = serde_json::json!({"ACCT_CAP":1u64 << 40,"SLOT_CAP":1u64 << 40,"CODE_CAP":1u64 << 40,"SYS_SLOT_MAX":1u32 << 30});
        let v3 = generated(serde_json::Value::Null);
        for forks in [serde_json::json!([[1, 0]]), serde_json::json!([[1, 0], [2, 5]]), serde_json::json!([[1, 0], [2, 5], [3, 9]])] {
            let fork3 = forks.as_array().unwrap().len() == 3;
            let ids = |genesis: &str| -> (Vec<String>, String) {
                let mut i = v3.clone();
                let mut info = i.info().unwrap();
                info["forks"] = forks.clone();
                if fork3 { info["capRaise"] = raise.clone(); }
                i.files.insert("devnet.json".into(), info.to_string());
                i.files.insert("genesis.spec.hex".into(), genesis.into());
                assert_eq!(crate::configured_forks(&i.info().unwrap()).unwrap().len(), forks.as_array().unwrap().len());
                let description = i.describe();
                assert_eq!(description["publicLaunchReady"], false);
                let blockers = description["launchBlockers"].as_array().unwrap();
                let detail = blockers.iter().find(|b| b["id"] == "v3-inactive").map_or(String::new(), |b| b["detail"].as_str().unwrap().to_string());
                (blockers.iter().map(|b| b["id"].as_str().unwrap().to_string()).collect(), detail)
            };
            let (old, detail) = ids(&types::hex(&gs::encode(&spec)));
            assert!(old.iter().any(|b| b == "v3-inactive") && !old.iter().any(|b| b == "genesis-unreadable"), "{forks}: {old:?}");
            assert!(detail.contains("spec-1 rule set is retired") && !detail.contains("fork to version 3"), "{detail}");
            let (new, _) = ids(&v3.files["genesis.spec.hex"]);
            assert!(!new.iter().any(|b| b == "v3-inactive" || b == "genesis-unreadable"), "{forks}: {new:?}");
        }
    }
    fn journal(path: &Path, heights: &[u64]) -> Vec<u8> { journal_of(path, heights, 777915, [7; 32]) }
    fn journal_of(path: &Path, heights: &[u64], chain_id: u64, genesis: [u8; 32]) -> Vec<u8> {
        let state = path.join("state"); fs::create_dir(&state).unwrap();
        fs::write(state.join("LOCK"), b"").unwrap();
        let mut bytes = b"POCOLJ2\n".to_vec(); bytes.extend(genesis);
        for &height in heights {
            let mut h = types::blank_header(); h.h = height; h.chain_id = chain_id; h.genesis_hash = genesis;
            types::reseal(&mut h);
            bytes.extend(crate::store::encode_frame(&crate::store::encode_record(&h.encoded, &types::EMPTY_BODY, b"")));
        }
        fs::write(state.join("blocks.journal"), &bytes).unwrap(); bytes
    }
    #[test]
    fn upgrade_scans_all_branches_without_mutating_journal_and_holds_lock() {
        let t = Scratch::new(); let original = journal(&t.0, &[1, 20, 3]);
        let (max, lock) = stored_max_height(&t.0, &invitation()).unwrap();
        assert_eq!(max, 20);
        assert!(stored_max_height(&t.0, &invitation()).is_err());
        drop(lock);
        assert_eq!(stored_max_height(&t.0, &invitation()).unwrap().0, 20);
        assert_eq!(fs::read(t.0.join("state/blocks.journal")).unwrap(), original);
    }
    #[test]
    fn upgrade_refuses_torn_corrupt_or_wrong_identity_journal_without_repair() {
        let t = Scratch::new(); let original = journal(&t.0, &[1]);
        let path = t.0.join("state/blocks.journal");
        for changed in [original[..original.len()-1].to_vec(), {
            let mut b = original.clone(); b[8] ^= 1; b
        }, {
            let mut b = original.clone(); b[50] ^= 1; b
        }] {
            fs::write(&path, &changed).unwrap();
            assert!(stored_max_height(&t.0, &invitation()).is_err());
            assert_eq!(fs::read(&path).unwrap(), changed);
        }
    }
    /// A13 (`queues/discovery: address-book file buffers`): the read's buffer stays within the MAX_INVITATION + 1
    /// counted for it, also for a file of exactly 1 MiB, one byte more and one far larger.
    #[test]
    fn a_bounded_read_never_grows_its_buffer_past_the_counted_bound() {
        let t = Scratch::new(); let path = t.0.join("file");
        for len in [0, 240_000, MAX_INVITATION, MAX_INVITATION + 1, 3 * MAX_INVITATION] {
            fs::write(&path, vec![b'x'; len]).unwrap();
            let bytes = read_capped(File::open(&path).unwrap()).unwrap();
            assert!(bytes.len() == len.min(MAX_INVITATION + 1) && bytes.capacity() <= MAX_INVITATION + 1, "{len} B: capacity {}", bytes.capacity());
            assert_eq!(read_bounded(&path).ok().map(|b| b.len()), (len <= MAX_INVITATION).then_some(len), "{len} B");
        }
    }
    #[test]
    fn upgrade_transition_is_append_only_and_metadata_preserving() {
        let before = invitation(); let mut after = before.clone();
        let mut info: serde_json::Value = serde_json::from_str(&after.files["devnet.json"]).unwrap();
        info["forks"] = serde_json::json!([[1,0],[2,21]]);
        after.files.insert("devnet.json".into(), info.to_string());
        assert_eq!(upgrade_transition(&before, &after).unwrap(), [(2, 21)]);
        assert!(upgrade_transition(&after, &before).is_err());
        // The same schedule appends nothing: a rebind (the same fingerprint is a no-op before this runs).
        assert_eq!(upgrade_transition(&after, &after).unwrap(), []);
        info["extra"] = serde_json::json!(true);
        after.files.insert("devnet.json".into(), info.to_string());
        assert!(upgrade_transition(&before, &after).is_err());
    }
    #[test]
    fn upgrade_public_write_resumes_partial_temp_and_preserves_unexpected_data() {
        let t = Scratch::new(); let path = t.0.join("devnet.json"); let temp = path.with_extension("upgrade-tmp");
        fs::write(&path, b"old").unwrap(); fs::write(&temp, b"ne").unwrap();
        replace_public(&path, b"new metadata").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new metadata");
        fs::write(&temp, b"unexpected").unwrap();
        assert!(replace_public(&path, b"replacement").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"new metadata");
        assert_eq!(fs::read(&temp).unwrap(), b"unexpected");
        #[cfg(unix)]
        {
            fs::remove_file(&temp).unwrap();
            let protected = t.0.join("protected"); fs::write(&protected, b"ne").unwrap();
            fs::hard_link(&protected, &temp).unwrap();
            assert!(replace_public(&path, b"new contents").is_err());
            assert_eq!(fs::read(&protected).unwrap(), b"ne");
        }
    }

    // ---- The upgrade path (plan §1.7, §3): T20-T26 ----

    /// A real simnet genesis (v3: specVersion 2, the full nonce domain, schedule [[1,0]]) that `pocold init-testnet` generates once, as
    /// `pocol network` packs it; `forks`, when given, replaces the schedule in devnet.json.
    fn generated(forks: serde_json::Value) -> Invitation {
        static GENERATED: std::sync::OnceLock<BTreeMap<String, String>> = std::sync::OnceLock::new();
        let files = GENERATED.get_or_init(|| {
            let t = Scratch::new();
            let miner = pocol_lp4_execution::devnet::miner_identity("launcher-upgrade-tests");
            let config = serde_json::json!({"chainId":777916,"genesisTime":1_800_000_000u64,"registrationPerBlock":1,
                "miners":[{"id":miner.id,"reward":miner.reward}],
                "accounts":[{"address":pocol_lp4_execution::devnet::account_key("launcher-upgrade-tests").address(),"wei":"1000000000000000000000000"}]});
            let out = t.0.join("genesis");
            testnet::prepare(config.to_string().as_bytes(), &out).unwrap();
            FILES.iter().map(|n| (n.to_string(), fs::read_to_string(out.join(n)).unwrap())).collect()
        });
        let mut i = Invitation::new_v2(vec!["127.0.0.1:30300".parse().unwrap()], vec![], false, files.clone());
        if !forks.is_null() { let mut info = i.info().unwrap(); info["forks"] = forks; i.files.insert("devnet.json".into(), info.to_string()); }
        i
    }
    /// The chain id and genesis hash genesis.spec.hex itself commits to (A1-10).
    fn computed(i: &Invitation) -> (u64, String) {
        let bytes = types::unhex(i.files["genesis.spec.hex"].trim()).unwrap();
        (crate::genesis_spec::decode(&bytes).unwrap().chain_id, types::hex(&crate::genesis_spec::genesis_hash(&bytes)))
    }
    /// The consensus identity a pinned release node reports on `i`'s network with `forks` (VA-SPEC §2.1).
    fn identity_on(i: &Invitation, forks: &[(u16, u64)]) -> String {
        let (chain_id, genesis) = computed(i);
        identity::Consensus::new(chain_id, types::unhex(&genesis).unwrap().try_into().unwrap(), forks, identity::CONSENSUS_RULES_VERSION, 0, None).hex()
    }
    fn bytes(i: &Invitation) -> Vec<u8> { serde_json::to_vec_pretty(i).unwrap() }
    /// A home bound to `saved` the way `import` leaves one: key, address, binding and the three network files.
    fn home_with(t: &Scratch, saved: &[u8]) -> Home {
        let home = Home::open(&t.0.join("home")).unwrap();
        home.key().unwrap();
        fs::write(home.path.join("network.pocol.json"), saved).unwrap();
        let invitation = Invitation::parse_saved(saved).unwrap();
        fs::create_dir(home.path.join("network")).unwrap();
        for name in FILES { fs::write(home.path.join("network").join(name), &invitation.files[name]).unwrap(); }
        home
    }
    /// Every file under `dir` with its bytes, except `launcher.lock`, which the open `Home` holds locked: a Windows
    /// byte-range lock is mandatory, so reading it through a second handle fails with ERROR_LOCK_VIOLATION (33). The
    /// launcher never writes to it, so its length stands in for its bytes.
    fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut out = BTreeMap::new();
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() { out.extend(snapshot(&p)); continue }
            let bytes = if p.file_name() == Some("launcher.lock".as_ref()) { fs::metadata(&p).unwrap().len().to_le_bytes().to_vec() } else { fs::read(&p).unwrap() };
            out.insert(p, bytes);
        }
        out
    }
    /// K1: with --key-credential the upgrade checks the credential (it must hold the marker's account) in place of the
    /// key file, so a home whose plaintext key file was removed still upgrades; without the flag it is refused.
    #[cfg(unix)]
    #[test]
    fn an_upgrade_with_a_key_credential_needs_no_key_file() {
        use std::os::unix::fs::PermissionsExt;
        let t = Scratch::new();
        let (before, after) = (generated(serde_json::json!([[1, 0]])), generated(serde_json::json!([[1, 0], [2, 1000]])));
        let home = home_with(&t, &bytes(&before));
        let creds = t.0.join("creds");
        fs::create_dir(&creds).unwrap();
        fs::rename(home.path.join(KEY_FILE), creds.join("pocol-identity")).unwrap();
        fs::set_permissions(creds.join("pocol-identity"), fs::Permissions::from_mode(0o400)).unwrap();
        let path = home.path.clone();
        assert!(home.inspect_upgrade(&bytes(&after)).unwrap_err().contains("identity.pocol-key"), "the key file is required without the flag");
        let home = home.with_key_credential("pocol-identity", None).unwrap();
        assert!(home.inspect_upgrade(&bytes(&after)).unwrap_err().contains("needs $CREDENTIALS_DIRECTORY"));
        drop(home);
        let home = Home::open(&path).unwrap().with_key_credential("pocol-identity", Some(creds)).unwrap();
        assert_eq!(home.inspect_upgrade(&bytes(&after)).unwrap()["change"], "activation");
        home.upgrade(&bytes(&after)).unwrap();
        assert_eq!(fs::read(path.join("network.pocol.json")).unwrap(), bytes(&after));
        assert!(fs::symlink_metadata(path.join(KEY_FILE)).is_err(), "no key file is created");
    }
    #[test]
    fn every_upgrade_keeps_its_own_backup() {
        // T22: a backup is named by the replaced binding's fingerprint, so a second upgrade never collides with the first.
        let t = Scratch::new();
        let (before, after) = (generated(serde_json::json!([[1, 0]])), generated(serde_json::json!([[1, 0], [2, 1000]])));
        let home = home_with(&t, &bytes(&before));
        assert_eq!(home.inspect_upgrade(&bytes(&after)).unwrap()["change"], "activation");
        home.upgrade(&bytes(&after)).unwrap();
        let first = home.path.join(backup_name(&before));
        assert_eq!(Invitation::parse_saved(&fs::read(&first).unwrap()).unwrap().fingerprint(), before.fingerprint());
        assert_eq!(fs::read(home.path.join("network.pocol.json")).unwrap(), bytes(&after));
        assert!(!home.path.join(UPGRADE_PENDING).exists());
        assert_eq!(home.inspect_upgrade(&bytes(&after)).unwrap()["change"], "none");
        let listed = Invitation { bootstrap: vec!["81.2.0.9:30300".parse().unwrap()], ..after.clone() };
        assert_eq!(home.inspect_upgrade(&bytes(&listed)).unwrap()["change"], "rebind");
        home.upgrade(&bytes(&listed)).unwrap();
        let second = home.path.join(backup_name(&after));
        assert_ne!(first, second);
        assert_eq!(Invitation::parse_saved(&fs::read(&first).unwrap()).unwrap().fingerprint(), before.fingerprint(), "the first backup stays");
        assert_eq!(Invitation::parse_saved(&fs::read(&second).unwrap()).unwrap().fingerprint(), after.fingerprint());
        assert_eq!(fs::read(home.path.join("network.pocol.json")).unwrap(), bytes(&listed));
    }
    #[test]
    fn a_v2_binding_does_not_depend_on_the_build_digest() {
        // T23: what `pocol network` writes names the rules, not a digest, so a release with another digest (R2) parses
        // and imports it unchanged.
        let packed = generated(serde_json::Value::Null);
        let text = String::from_utf8(bytes(&packed)).unwrap();
        assert!(text.contains("\"schema\": \"pocol-network-v2\"") && text.contains("\"consensusRulesVersion\": 2"), "{text}");
        assert!(!text.contains("compatibilitySha256") && !text.contains(identity::COMPATIBILITY_HEX));
        Invitation::parse(&bytes(&packed)).unwrap();
        let t = Scratch::new();
        let home = home_with(&t, &bytes(&packed));
        home.import(&bytes(&packed)).unwrap();
        assert_eq!(packed.describe()["consensusIdentity"], identity_on(&packed, &[(1, 0)]));
        // The deployment label (owner decision 7, 2026-11-16).
        assert_eq!(packed.describe()["scope"], "mainnet");
        // Only this schema and a rules revision bind a home: no other schema, no build digest, no missing rules.
        let value: serde_json::Value = serde_json::from_slice(&bytes(&packed)).unwrap();
        let mut v1 = value.clone(); v1["schema"] = "pocol-network-v1".into();
        let mut digest = value.clone(); digest["compatibilitySha256"] = "6c".repeat(32).into();
        let mut unbound = value.clone(); unbound.as_object_mut().unwrap().remove("consensusRulesVersion");
        let mut zero = value; zero["consensusRulesVersion"] = 0.into();
        // A file of another schema is named as such, whether or not it carries that schema's other fields; a v2 file
        // with an unknown field is malformed.
        let mut v1_digest = v1.clone(); v1_digest["compatibilitySha256"] = "6c".repeat(32).into();
        let mut odd = v1.clone(); odd["schema"] = "x\u{1b}y".into();
        let err = |v: &serde_json::Value| Invitation::parse(&serde_json::to_vec(v).unwrap()).unwrap_err();
        for v in [&v1, &v1_digest] {
            assert!(err(v).starts_with("this network file uses schema pocol-network-v1, which this release does not read"), "{}", err(v));
        }
        assert!(err(&odd).starts_with("this network file uses schema unknown,"), "{}", err(&odd));
        assert_eq!(err(&digest), "invalid network invitation");
        for (what, v) in [("v1", v1), ("digest", digest), ("unbound", unbound), ("rules 0", zero)] {
            assert!(Invitation::parse(&serde_json::to_vec(&v).unwrap()).is_err(), "{what}");
        }
        let mut other = packed.clone();
        other.consensus_rules_version = identity::CONSENSUS_RULES_VERSION + 1;
        assert!(Invitation::parse(&bytes(&other)).unwrap_err().contains("different PoCol consensus release"));
        // An invitation of the old network's rules (1) is refused at import, not only at peering.
        other.consensus_rules_version = 1;
        let old = Invitation::parse(&bytes(&other)).unwrap_err();
        assert!(old.contains("different PoCol consensus release (rules 1; this release runs rules 2)"), "{old}");
        assert!(home.import(&bytes(&other)).unwrap_err().contains("rules 1"));
    }
    /// D17, D23: the bootstrap list and the seeds' retirement are v2 fields outside the network's identity: an empty
    /// list and `false` are not written (a file without them keeps its bytes and fingerprint), the content key ignores
    /// them, and a list holds at most 16 distinct addresses with ports >= 1024, none a seed.
    #[test]
    fn the_bootstrap_list_is_validated_and_kept_out_of_the_content_key() {
        let plain = generated(serde_json::Value::Null);
        let b: Vec<SocketAddr> = (0..16).map(|i| SocketAddr::new([81, 2, 0, i + 1].into(), 30300)).collect();
        let text = String::from_utf8(bytes(&plain)).unwrap();assert!(!text.contains("bootstrap") && !text.contains("seedsRetired"), "absent when empty");
        let listed = Invitation { bootstrap: b.clone(), seeds_retired: true, ..plain.clone() };
        let again = Invitation::parse_saved(&bytes(&listed)).unwrap();
        assert_eq!((again.bootstrap(), again.seeds_retired()), (&b[..], true));
        assert_eq!(listed.content_key(), plain.content_key(), "the same network");
        assert_ne!(listed.fingerprint(), plain.fingerprint(), "another file");
        assert_eq!(listed.describe()["bootstrap"].as_array().map(Vec::len), Some(16));
        let bad = |i: Invitation| Invitation::parse_saved(&bytes(&i)).unwrap_err();
        let mut more = b.clone(); more.push("81.3.0.1:30300".parse().unwrap());
        for (why, i) in [("17", Invitation { bootstrap: more, ..plain.clone() }), ("twice", Invitation { bootstrap: vec![b[0], b[0]], ..plain.clone() }),
            ("port 80", Invitation { bootstrap: vec!["81.2.0.1:80".parse().unwrap()], ..plain.clone() }),
            ("a seed", Invitation { bootstrap: vec![plain.seeds[0]], ..plain.clone() })] {
            assert!(bad(i).contains("at most 16 distinct bootstrap addresses"), "{why}");
        }
    }
    /// D17, D23 (A7): an upgrade may change only the bootstrap list or retire the seeds: a rebind (no activation), which
    /// `inspect-upgrade` shows with both lists, both flags and both fingerprints.
    #[test]
    fn an_upgrade_may_change_only_the_bootstrap_list_or_retire_the_seeds() {
        let t = Scratch::new();
        let before = generated(serde_json::Value::Null);
        let home = home_with(&t, &bytes(&before));
        let b: SocketAddr = "81.2.0.9:30300".parse().unwrap();
        let after = Invitation { bootstrap: vec![b], ..before.clone() };
        let shown = home.inspect_upgrade(&bytes(&after)).unwrap();
        assert_eq!((shown["change"].as_str(), shown["bootstrapBefore"].clone(), shown["bootstrapAfter"].clone()), (Some("rebind"), serde_json::json!([]), serde_json::json!([b])));
        assert_eq!((shown["fingerprintBefore"].as_str(), shown["fingerprintAfter"].as_str()), (Some(before.fingerprint().as_str()), Some(after.fingerprint().as_str())));
        home.upgrade(&bytes(&after)).unwrap();
        let retired = Invitation { seeds_retired: true, ..after.clone() };
        let shown = home.inspect_upgrade(&bytes(&retired)).unwrap();
        assert_eq!((shown["change"].as_str(), shown["seedsRetiredBefore"].as_bool(), shown["seedsRetiredAfter"].as_bool()), (Some("rebind"), Some(false), Some(true)));
        home.upgrade(&bytes(&retired)).unwrap();
        assert_eq!(fs::read(home.path.join("network.pocol.json")).unwrap(), bytes(&retired));
    }
    /// D23, D27 (B12): with retired seeds a home dials none of them; otherwise its own seed is dropped and makes it a
    /// seed host, and a seed also given with `--peer` stays a static peer.
    #[test]
    fn retired_seeds_are_not_dialed() {
        let seeds: Vec<SocketAddr> = ["127.0.0.1:30311", "81.2.0.1:30300", "81.2.0.2:30300"].iter().map(|s| s.parse().unwrap()).collect();
        let i = Invitation { seeds: seeds.clone(), ..generated(serde_json::Value::Null) };
        let p: SocketAddr = "81.9.0.1:30300".parse().unwrap();
        assert_eq!(i.launch_peers(Some(seeds[0]), &[p, seeds[2]]), (vec![p, seeds[2], seeds[1]], vec![seeds[1]], true), "own seed dropped, a static one stays static");
        assert_eq!(i.launch_peers(None, &[]), (seeds.clone(), seeds.clone(), false));
        let r = Invitation { seeds_retired: true, ..i };
        assert_eq!(r.launch_peers(Some(seeds[0]), &[p]), (vec![p], vec![], false), "retired: no seed at all");
    }
    #[test]
    fn schedule_transition_returns_exactly_the_appended_entries() {
        // T24: any number of entries of any version; existing entries never change.
        assert_eq!(schedule_transition(&[(1, 0), (2, 100)], &[(1, 0), (2, 100), (3, 200)]), Ok(vec![(3, 200)]));
        assert_eq!(schedule_transition(&[(1, 0)], &[(1, 0), (2, 100), (3, 200)]), Ok(vec![(2, 100), (3, 200)]));
        assert_eq!(schedule_transition(&[(1, 0), (2, 100)], &[(1, 0), (2, 100)]), Ok(vec![]));
        for next in [&[(1, 0)][..], &[(1, 0), (2, 101)], &[(1, 0), (3, 100)], &[(1, 0), (2, 101), (3, 200)]] {
            assert!(schedule_transition(&[(1, 0), (2, 100)], next).unwrap_err().contains("forbidden"), "{next:?}");
        }
    }
    #[test]
    fn importing_a_newer_file_of_the_saved_network_changes_nothing() {
        // T25: the same seeds and files are the same network; the binding stays the saved file.
        let t = Scratch::new();
        let saved = generated(serde_json::Value::Null);
        let home = home_with(&t, &bytes(&saved));
        let before = snapshot(&home.path);
        let newer = Invitation { bootstrap: vec!["81.2.0.9:30300".parse().unwrap()], ..saved.clone() };
        assert_eq!(newer.content_key(), saved.content_key());
        assert_ne!(newer.fingerprint(), saved.fingerprint());
        home.import(&bytes(&newer)).unwrap();
        assert_eq!(snapshot(&home.path), before);
        let other = generated(serde_json::json!([[1, 0], [2, 1001]]));
        assert!(home.import(&bytes(&other)).unwrap_err().contains("bound to another invitation; if this is the same network in a newer form run `pocol upgrade`"));
        assert_eq!(snapshot(&home.path), before);
    }
    #[test]
    fn an_upgrade_refuses_every_change_but_appended_future_activations() {
        // T26.
        let t = Scratch::new();
        let before = generated(serde_json::json!([[1, 0]]));
        let home = home_with(&t, &bytes(&before));
        let binding = fs::read(home.path.join("network.pocol.json")).unwrap();
        let at = |forks| bytes(&generated(forks));
        assert!(home.upgrade(&at(serde_json::json!([[1, 0], [2, 100], [3, 200]]))).unwrap_err().contains("version 3 is a cap raise and needs capRaise"), "fork 3 without capRaise is refused");
        let mut rules = generated(serde_json::json!([[1, 0], [2, 100]]));
        rules.consensus_rules_version = identity::CONSENSUS_RULES_VERSION + 1;
        assert!(home.upgrade(&bytes(&rules)).unwrap_err().contains("different PoCol consensus release"));
        assert!(upgrade_transition(&before, &rules).unwrap_err().contains(&format!("runs consensus rules {}", identity::CONSENSUS_RULES_VERSION + 1)));
        let changed = |edit: &dyn Fn(&mut Invitation)| { let mut i = generated(serde_json::json!([[1, 0], [2, 100]])); edit(&mut i); i };
        for (what, i) in [
            ("seeds", changed(&|i| i.seeds = vec!["127.0.0.1:30301".parse().unwrap()])),
            ("alloc", changed(&|i| { i.files.get_mut("alloc.json").unwrap().push(' '); })),
            ("spec", changed(&|i| { i.files.get_mut("genesis.spec.hex").unwrap().push('\n'); })),
            ("devnet.json key", changed(&|i| { let mut info = i.info().unwrap(); info["genesisTime"] = 1.into(); i.files.insert("devnet.json".into(), info.to_string()); })),
        ] {
            assert!(upgrade_transition(&before, &i).is_err(), "{what}");
        }
        // Future-only: an activation at or below a stored block is refused, and nothing is written.
        let (chain_id, genesis) = computed(&before);
        journal_of(&home.path, &[1, 20], chain_id, types::unhex(&genesis).unwrap().try_into().unwrap());
        assert!(home.upgrade(&at(serde_json::json!([[1, 0], [2, 20]]))).unwrap_err().contains("activation 20 must be above every stored block (highest 20)"));
        assert!(home.inspect_upgrade(&at(serde_json::json!([[1, 0], [2, 20]]))).is_err(), "the dry run refuses it too");
        assert_eq!(fs::read(home.path.join("network.pocol.json")).unwrap(), binding);
        assert!(!home.path.join(UPGRADE_PENDING).exists());
        assert_eq!(home.inspect_upgrade(&at(serde_json::json!([[1, 0], [2, 21]]))).unwrap()["appended"], serde_json::json!([[2, 21]]));
        // A running wallet holds the home's lock.
        assert!(Home::open(&home.path).is_err());
    }
    /// FN-5: a cap raise (`capRaise` beside the schedule) is added only with its appended fork-3 entry and never changes
    /// once scheduled; the published identity commits to it.
    #[test]
    fn an_upgrade_adds_a_cap_raise_only_with_its_fork_3_entry_and_never_changes_it() {
        let raise = |acct: u64| serde_json::json!({"ACCT_CAP":acct,"SLOT_CAP":50000,"CODE_CAP":2097152,"SYS_SLOT_MAX":65536});
        let with = |forks: serde_json::Value, r: Option<serde_json::Value>| {
            let mut i = generated(forks);
            if let Some(r) = r { let mut info = i.info().unwrap(); info["capRaise"] = r; i.files.insert("devnet.json".into(), info.to_string()); }
            i
        };
        let before = with(serde_json::json!([[1, 0], [2, 100]]), None);
        let after = with(serde_json::json!([[1, 0], [2, 100], [3, 200]]), Some(raise(30_000)));
        assert_eq!(upgrade_transition(&before, &after), Ok(vec![(3, 200)]));
        assert_eq!(upgrade_transition(&after, &after), Ok(vec![]), "a rebind keeps the raise");
        assert!(upgrade_transition(&after, &with(serde_json::json!([[1, 0], [2, 100], [3, 200]]), Some(raise(30_001)))).unwrap_err().contains("may not change a scheduled cap raise"));
        assert!(upgrade_transition(&after, &before).unwrap_err().contains("forbidden"), "the fork-3 entry and its raise cannot be removed");
        assert!(with(serde_json::json!([[1, 0], [2, 100]]), Some(raise(30_000))).validate().unwrap_err().contains("capRaise needs a fork version 3"));
        assert!(with(serde_json::json!([[1, 0], [2, 100], [3, 200]]), None).validate().unwrap_err().contains("needs capRaise"));
        // A malformed or partial capRaise is refused at parse (and so at import) with the node's message, not first at boot.
        for bad in [serde_json::json!({"ACCT_CAP":1}), serde_json::json!({"ACCT_CAP":"x","SLOT_CAP":50000,"CODE_CAP":2097152,"SYS_SLOT_MAX":65536}),
                    serde_json::json!({"ACCT_CAP":30000,"SLOT_CAP":50000,"CODE_CAP":2097152,"SYS_SLOT_MAX":1u64 << 32}), serde_json::json!(null)] {
            let i = with(serde_json::json!([[1, 0], [2, 100], [3, 200]]), Some(bad.clone()));
            assert!(i.validate().unwrap_err().contains("invalid capRaise"), "{bad}");
            assert!(Invitation::parse(&bytes(&i)).unwrap_err().contains("invalid capRaise"), "{bad}");
        }
        assert!(Invitation::parse(&bytes(&after)).is_ok());
        // describe() (and so the inspect-upgrade dry run built on it) shows the four new caps and their height.
        assert_eq!(after.describe()["capRaise"], serde_json::json!({"ACCT_CAP":30000,"SLOT_CAP":50000,"CODE_CAP":2097152,"SYS_SLOT_MAX":65536,"height":200}));
        assert!(before.describe().get("capRaise").is_none(), "absent without a raise");
        let (chain_id, genesis) = computed(&after);
        let r = crate::configured_cap_raise(&after.info().unwrap()).unwrap();
        assert_eq!(after.published_identity().unwrap(), identity::Consensus::raised(chain_id, types::unhex(&genesis).unwrap().try_into().unwrap(),
            &[(1, 0), (2, 100), (3, 200)], r, identity::CONSENSUS_RULES_VERSION, 0, None).hex());
        assert_ne!(after.published_identity(), with(serde_json::json!([[1, 0], [2, 100], [3, 200]]), Some(raise(30_001))).published_identity());
        assert_eq!(before.published_identity().unwrap(), identity_on(&before, &[(1, 0), (2, 100)]), "without a raise the identity is unchanged");
    }
    #[test]
    fn the_dry_run_of_an_interrupted_upgrade_offers_to_resume_it_with_the_same_file() {
        // The wallets run the dry run before every upgrade, so refusing the interrupted upgrade's own file left them no
        // way to resume it (and an Android home no way out but clearing the key). Both crash windows: before and after
        // the binding is written.
        let (before, after) = (generated(serde_json::json!([[1, 0]])), generated(serde_json::json!([[1, 0], [2, 1000]])));
        for bound in [&before, &after] {
            let t = Scratch::new();
            let home = home_with(&t, &bytes(&before));
            // What `upgrade` leaves at network-upgrade-metadata (or -binding): the backup, the intent and the new devnet.json.
            fs::write(home.path.join(backup_name(&before)), serde_json::to_vec_pretty(&before).unwrap()).unwrap();
            fs::write(home.path.join(UPGRADE_PENDING), serde_json::to_vec(&UpgradeIntent { before: before.clone(), after: after.clone() }).unwrap()).unwrap();
            fs::write(home.path.join("network").join("devnet.json"), &after.files["devnet.json"]).unwrap();
            fs::write(home.path.join("network.pocol.json"), bytes(bound)).unwrap();
            let interrupted = snapshot(&home.path);
            let dry = home.inspect_upgrade(&bytes(&after)).unwrap();
            assert_eq!((dry["change"].as_str(), &dry["appended"], &dry["resuming"]), (Some("activation"), &serde_json::json!([[2, 1000]]), &serde_json::json!(true)), "{dry}");
            let other = generated(serde_json::json!([[1, 0], [2, 1001]]));
            assert_eq!(home.inspect_upgrade(&bytes(&other)).unwrap_err(), "resume the interrupted upgrade with the same network invitation");
            assert_eq!(home.upgrade(&bytes(&other)).unwrap_err(), "resume the interrupted upgrade with the same network invitation");
            assert_eq!(snapshot(&home.path), interrupted, "neither the dry run nor a refused file writes");
            home.upgrade(&bytes(&after)).unwrap();
            assert!(!home.path.join(UPGRADE_PENDING).exists());
            assert_eq!(fs::read(home.path.join("network.pocol.json")).unwrap(), bytes(&after));
            let done = home.inspect_upgrade(&bytes(&after)).unwrap();
            assert_eq!((done["change"].as_str(), &done["resuming"]), (Some("none"), &serde_json::json!(false)));
        }
    }
    #[test]
    fn a_pending_upgrade_for_other_rules_must_be_finished_by_its_release() {
        let t = Scratch::new();
        let saved = generated(serde_json::json!([[1, 0]]));
        let home = home_with(&t, &bytes(&saved));
        let mut before = saved.clone(); before.consensus_rules_version = identity::CONSENSUS_RULES_VERSION + 1;
        let after = generated(serde_json::json!([[1, 0], [2, 1001]]));
        fs::write(home.path.join(UPGRADE_PENDING), serde_json::to_vec(&UpgradeIntent { before, after: after.clone() }).unwrap()).unwrap();
        let interrupted = snapshot(&home.path);
        for e in [home.upgrade(&bytes(&after)).map(|_| ()), home.import(&bytes(&saved)).map(|_| ()), home.inspect_upgrade(&bytes(&after)).map(|_| ())] {
            assert!(e.unwrap_err().contains("finish this upgrade with the PoCol release that started it first"));
        }
        assert_eq!(snapshot(&home.path), interrupted, "nothing is written");
        fs::write(home.path.join(UPGRADE_PENDING), b"{\"before\":{\"schema\":\"pocol-network-v1\"}}").unwrap();
        assert!(home.import(&bytes(&saved)).unwrap_err().contains("invalid interrupted upgrade intent"));
    }
}

#[cfg(test)]
pub(crate) mod key_backup_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    const PASS: &[u8] = b"a long backup passphrase";
    /// A new home in its own scratch directory; the directory goes when the guard drops.
    pub(crate) struct Scratch(pub(crate) PathBuf);
    impl Scratch {
        pub(crate) fn new() -> Self {
            let p = std::env::temp_dir().join(format!("pocol-key-backup-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            let _ = fs::remove_dir_all(&p);
            Self(p)
        }
        fn home(&self, name: &str) -> Home { Home::open(&self.0.join(name)).unwrap() }
    }
    impl Drop for Scratch { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
    fn names(home: &Home) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(&home.path).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }

    #[test]
    fn export_then_restore_into_a_new_home_gives_the_same_account() {
        let t = Scratch::new();
        let old = t.home("old");
        let address = old.address().unwrap();
        let (file, exported) = old.export_key_backup(PASS).unwrap();
        assert_eq!((file.len(), exported.as_str()), (backup::LEN, address.as_str()));
        assert!(!file.windows(32).any(|w| w == old.key().unwrap().secret()), "no plaintext key in the backup");
        assert!(old.export_key_backup(b"too short").is_err(), "the export passphrase policy applies");
        let new = t.home("new");
        let preview = new.inspect_key_backup(&file, PASS).unwrap();
        assert_eq!(preview, serde_json::json!({"address": address, "current": null, "currentKeyReadable": null, "replaces": false}));
        assert!(names(&new).iter().all(|n| n == "launcher.lock"), "inspecting writes nothing: {:?}", names(&new));
        assert_eq!(new.import_key_backup(&file, PASS, None).unwrap()["changed"], true);
        assert_eq!(new.address().unwrap(), address);
        assert_eq!(fs::read(new.path.join(ADDRESS_FILE)).unwrap(), address.as_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(new.path.join(KEY_FILE)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(new.import_key_backup(&file, b"a long backup passphrasE", None).unwrap_err().contains("Wrong passphrase"));
        assert_eq!(new.import_key_backup(&file, PASS, None).unwrap()["changed"], false, "restoring the same account again is a no-op");
    }
    #[test]
    fn restoring_another_account_needs_the_confirmed_current_address_and_keeps_the_old_key() {
        let t = Scratch::new();
        let source = t.home("source");
        let (file, restored) = source.export_key_backup(PASS).unwrap();
        let target = t.home("target");
        let current = target.address().unwrap();
        let old_key = fs::read(target.path.join(KEY_FILE)).unwrap();
        fs::write(target.path.join("wallet-activity.json"), b"[]").unwrap();
        let preview = target.inspect_key_backup(&file, PASS).unwrap();
        assert_eq!((&preview["current"], &preview["replaces"]), (&serde_json::json!(current), &serde_json::json!(true)));
        let before = names(&target);
        for replace in [None, Some("0x0000000000000000000000000000000000000000"), Some(restored.as_str())] {
            let e = target.import_key_backup(&file, PASS, replace).unwrap_err();
            assert!(e.contains("Confirm replacing it"), "{e}");
            assert_eq!(names(&target), before, "a refused restore changes nothing");
        }
        let done = target.import_key_backup(&file, PASS, Some(&current.to_uppercase().replace("0X", "0x"))).unwrap();
        assert_eq!((&done["changed"], &done["previous"]), (&serde_json::json!(true), &serde_json::json!(current)));
        assert_eq!(target.address().unwrap(), restored);
        let kept = format!("{KEY_FILE}.replaced-{current}");
        assert_eq!(done["previousKeyFile"], kept.as_str());
        assert_eq!(fs::read(target.path.join(&kept)).unwrap(), old_key, "the replaced key is kept, byte for byte");
        assert!(target.path.join(format!("wallet-activity.replaced-{current}.json")).is_file());
        assert!(!target.path.join("wallet-activity.json").exists());
        assert!(!target.path.join(format!("{KEY_FILE}.restoring")).exists());
        // Back again: the second replaced file gets its own name, nothing is overwritten.
        let (back, _) = { let s = t.home("again"); fs::copy(target.path.join(&kept), s.path.join(KEY_FILE)).unwrap();
            #[cfg(unix)] { use std::os::unix::fs::PermissionsExt; fs::set_permissions(s.path.join(KEY_FILE), fs::Permissions::from_mode(0o600)).unwrap(); }
            s.export_key_backup(PASS).unwrap() };
        target.import_key_backup(&back, PASS, Some(&restored)).unwrap();
        assert_eq!(target.address().unwrap(), current);
        target.import_key_backup(&file, PASS, Some(&current)).unwrap();
        assert!(target.path.join(format!("{kept}.1")).is_file());
    }
    #[test]
    fn a_lost_key_is_restored_only_from_its_own_backup() {
        let t = Scratch::new();
        let home = t.home("home");
        let address = home.address().unwrap();
        let (file, _) = home.export_key_backup(PASS).unwrap();
        let (other, _) = t.home("other").export_key_backup(PASS).unwrap();
        fs::remove_file(home.path.join(KEY_FILE)).unwrap();
        fs::create_dir(home.path.join("state")).unwrap();
        assert!(home.key().err().unwrap().contains("restore its backup"));
        let preview = home.inspect_key_backup(&other, PASS).unwrap();
        assert_eq!((&preview["current"], &preview["currentKeyReadable"], &preview["replaces"]), (&serde_json::json!(address), &serde_json::json!(false), &serde_json::json!(true)));
        assert!(home.import_key_backup(&other, PASS, None).is_err());
        assert_eq!(home.import_key_backup(&file, PASS, None).unwrap()["changed"], true);
        assert_eq!(home.address().unwrap(), address);
    }
    #[test]
    fn an_unreadable_key_file_is_moved_aside_by_its_own_backup() {
        let t = Scratch::new();
        let home = t.home("home");
        let address = home.address().unwrap();
        let (file, _) = home.export_key_backup(PASS).unwrap();
        fs::write(home.path.join(KEY_FILE), b"damaged").unwrap();
        assert!(home.key().is_err());
        assert_eq!(home.inspect_key_backup(&file, PASS).unwrap()["replaces"], false);
        let done = home.import_key_backup(&file, PASS, None).unwrap();
        assert_eq!(done["changed"], true);
        assert_eq!(home.address().unwrap(), address);
        assert_eq!(fs::read(home.path.join(format!("{KEY_FILE}.replaced-{address}"))).unwrap(), b"damaged");
    }
    #[test]
    fn read_only_commands_never_create_a_home() {
        let t = Scratch::new();
        let missing = t.0.join("typo");
        let e = Home::open_existing(&missing, "inspect-key-backup").err().unwrap();
        assert_eq!(e, "inspect-key-backup requires an existing PoCol home; it never creates a wallet");
        assert!(!missing.exists() && !t.0.exists(), "no directory and no lock file");
        let home = t.home("home");
        drop(home);
        assert!(Home::open_existing(&t.0.join("home"), "inspect-key-backup").is_ok());
    }
    /// The old account's wallet activity in [`crash_restore`].
    pub(crate) const OLD_ACTIVITY: &[u8] = br#"[{"hash":"0x01","kind":"transfer"}]"#;
    /// A restore of another account that stops (a crash) right before `step`, then the home opened again. With
    /// `lose_key` the current key file is gone first (only its marker names the account).
    pub(crate) fn crash_restore(step: u8, lose_key: bool) -> (String, String, Home, Scratch) {
        let t = Scratch::new();
        let (file, restored) = t.home("source").export_key_backup(PASS).unwrap();
        let target = t.home("target");
        let current = target.address().unwrap();
        fs::write(target.path.join(ACTIVITY_FILE), OLD_ACTIVITY).unwrap();
        if lose_key {
            fs::remove_file(target.path.join(KEY_FILE)).unwrap();
        }
        CRASH_BEFORE.with(|c| c.set(step));
        let e = target.import_key_backup(&file, PASS, Some(&current)).unwrap_err();
        CRASH_BEFORE.with(|c| c.set(0));
        assert!(e.contains("simulated crash"), "{e}");
        let path = target.path.clone();
        drop(target);
        (current, restored, Home::open(&path).unwrap(), t)
    }
    /// Every file under `dir` and its bytes, `launcher.lock` by length only (see `upgrade_tests::snapshot`).
    fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(dir).unwrap().map(|e| e.unwrap()).filter(|e| e.path().is_file()).map(|e| {
            let name = e.file_name().into_string().unwrap();
            let bytes = if name == "launcher.lock" { e.metadata().unwrap().len().to_be_bytes().to_vec() } else { fs::read(e.path()).unwrap() };
            (name, bytes)
        }).collect()
    }
    #[test]
    fn a_home_reader_reads_beside_the_running_node_and_writes_nothing() {
        // PR A1: `pocol register` reads the home the node holds locked; it takes no lock and changes no file.
        let t = Scratch::new();
        let home = t.home("home");
        let address = home.address().unwrap();
        let before = files(&home.path);
        let reader = HomeReader::open(&home.path).unwrap();
        assert_eq!(format!("{:#x}", reader.address().unwrap()), address);
        assert_eq!(format!("{:#x}", reader.key().unwrap().address()), address);
        assert!(reader.invitation().unwrap_err().contains("no network file"));
        assert!(Home::open(&home.path).is_err(), "the node's lock is still held");
        assert_eq!(files(&home.path), before, "nothing written");
        // A credential is the key's only source once named: an unset $CREDENTIALS_DIRECTORY is refused, never the key file
        // (Linux); a platform without systemd credentials refuses every credential (`keyfile::load_credential`).
        let credential = HomeReader::open(&home.path).unwrap().with_key_credential("pocol-identity", None).unwrap();
        let refused = credential.key().err().unwrap();
        let expected = if cfg!(unix) { "needs $CREDENTIALS_DIRECTORY" } else { "supported on Linux only" };
        assert!(refused.contains(expected), "{refused}");
        // A key that is not the marker's account is refused, and a missing key is never generated.
        let other = t.home("other");
        other.key().unwrap();
        fs::copy(other.path.join(KEY_FILE), home.path.join(KEY_FILE)).unwrap();
        assert!(reader.key().err().unwrap().contains("does not match"));
        fs::remove_file(home.path.join(KEY_FILE)).unwrap();
        assert!(reader.key().err().unwrap().contains("key file is missing"));
        assert!(!home.path.join(KEY_FILE).exists(), "no key generated");
        fs::remove_file(home.path.join(ADDRESS_FILE)).unwrap();
        assert!(reader.address().unwrap_err().contains("no identity yet"));
        assert!(!home.path.join(ADDRESS_FILE).exists(), "no marker written");
        // No home, or one that is not this user's 0700 directory, is refused and nothing is created.
        let absent = t.0.join("absent");
        assert!(HomeReader::open(&absent).is_err());
        assert!(!absent.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&other.path, fs::Permissions::from_mode(0o750)).unwrap();
            assert!(HomeReader::open(&other.path).err().unwrap().contains("mode 0700"));
        }
    }
    #[test]
    fn a_home_reader_refuses_an_unfinished_key_restore_and_leaves_it_for_the_node() {
        let (current, restored, home, _t) = crash_restore(3, false);
        let path = home.path.clone();
        drop(home);
        let before = files(&path);
        assert!(path.join(RESTORE_RECORD).exists());
        let reader = HomeReader::open(&path).unwrap();
        assert!(reader.address().unwrap_err().contains("key restore is unfinished"));
        assert!(reader.key().err().unwrap().contains("key restore is unfinished"));
        assert_eq!(files(&path), before, "the restore is neither finished nor undone");
        assert_ne!(restored, current);
        assert_eq!(Home::open(&path).unwrap().address().unwrap(), restored, "the node's next open finishes it");
    }
    #[test]
    fn a_restore_interrupted_after_the_swap_is_finished_on_the_next_open() {
        // Before the key moves aside nothing changed (a lost key has nothing to move); from then on the next
        // key() completes the restore. Before this was recorded, a crash between the key swap and the marker left the
        // wallet unable to start. The old account's activity moves aside too, whichever step the crash interrupted.
        for (step, lose_key) in (1..=4u8).flat_map(|s| [(s, false), (s, true)]) {
            let (current, restored, home, _t) = crash_restore(step, lose_key);
            let finished = step > 1 || lose_key;
            let expected = if finished { &restored } else { &current };
            let case = format!("crash before step {step}, lost key {lose_key}");
            assert_eq!(&home.address().unwrap(), expected, "{case}");
            assert_eq!(fs::read(home.path.join(ADDRESS_FILE)).unwrap(), expected.as_bytes(), "{case}");
            let moved = home.path.join(format!("wallet-activity.replaced-{current}.json"));
            let (kept, aside) = if finished { (&moved, home.path.join(ACTIVITY_FILE)) } else { (&home.path.join(ACTIVITY_FILE), moved.clone()) };
            assert_eq!(fs::read(kept).unwrap(), OLD_ACTIVITY, "{case}");
            assert!(!aside.exists(), "{case}");
            if finished {
                assert!(!home.path.join(RESTORE_RECORD).exists() && !home.path.join(STAGED_KEY).exists(), "{case}");
                assert_eq!(home.path.join(format!("{KEY_FILE}.replaced-{current}")).is_file(), !lose_key, "the old key is kept");
            }
        }
    }
    #[test]
    fn a_restore_interrupted_before_the_swap_is_repeated_cleanly() {
        let (current, restored, home, t) = crash_restore(1, false);
        assert_eq!(home.address().unwrap(), current);
        // The staged key and the record of the interrupted attempt are replaced by the next restore.
        let (file, _) = {
            let source = Home::open(&t.0.join("source")).unwrap();
            source.export_key_backup(PASS).unwrap()
        };
        let done = home.import_key_backup(&file, PASS, Some(&current)).unwrap();
        assert_eq!(done["address"], restored.as_str());
        assert_eq!(home.address().unwrap(), restored);
        assert!(!home.path.join(RESTORE_RECORD).exists() && !home.path.join(STAGED_KEY).exists());
    }
    #[test]
    fn a_running_wallet_holds_the_lock_so_no_backup_runs_beside_it() {
        let t = Scratch::new();
        let home = t.home("home");
        home.address().unwrap();
        assert!(Home::open(&home.path).is_err(), "export and import open the home, which a running wallet holds");
    }
}

#[cfg(all(test, unix))]
mod key_credential_tests {
    //! K1: `--key-credential NAME` reads the home's key from `$CREDENTIALS_DIRECTORY/NAME` only. The key file is never
    //! opened (watched with inotify on Linux), never used when the credential is absent, and never created.
    use super::*;
    use key_backup_tests::Scratch;
    use std::os::unix::fs::PermissionsExt;
    const NAME: &str = "pocol-identity";
    /// A home with a generated throwaway key, and a credentials directory holding that key as systemd places it.
    fn migrated(t: &Scratch) -> (PathBuf, PathBuf, String) {
        let path = t.0.join("home");
        let address = Home::open(&path).unwrap().address().unwrap();
        let creds = t.0.join("creds");
        fs::create_dir(&creds).unwrap();
        let secret = fs::read(path.join(KEY_FILE)).unwrap();
        fs::write(creds.join(NAME), &secret).unwrap();
        fs::set_permissions(creds.join(NAME), fs::Permissions::from_mode(0o400)).unwrap();
        (path, creds, address)
    }
    fn with(path: &Path, dir: Option<&Path>) -> Home {
        Home::open(path).unwrap().with_key_credential(NAME, dir.map(Path::to_path_buf)).unwrap()
    }

    #[test]
    fn the_credential_gives_the_key_files_address() {
        let t = Scratch::new();
        let (path, creds, address) = migrated(&t);
        let home = with(&path, Some(&creds));
        assert_eq!(home.address().unwrap(), address);
        assert_eq!(home.key().unwrap().address(), keyfile::load(&path.join(KEY_FILE)).unwrap().address());
        drop(home);
        // The plaintext key file can go: the credential alone serves, and no key file is generated in its place.
        fs::remove_file(path.join(KEY_FILE)).unwrap();
        let home = with(&path, Some(&creds));
        assert_eq!(home.address().unwrap(), address);
        assert!(fs::symlink_metadata(path.join(KEY_FILE)).is_err(), "no key file is created");
        drop(home);
        let plain = Home::open(&path).unwrap();
        assert!(plain.address().unwrap_err().contains("existing identity key is missing"), "without the flag the missing key is refused, never replaced");
        assert!(fs::symlink_metadata(path.join(KEY_FILE)).is_err());
    }
    #[test]
    fn an_absent_credential_is_refused_never_answered_from_the_key_file() {
        let t = Scratch::new();
        let (path, creds, _) = migrated(&t);
        let home = with(&path, None);
        assert!(home.address().unwrap_err().contains("needs $CREDENTIALS_DIRECTORY"));
        drop(home);
        let home = Home::open(&path).unwrap().with_key_credential("other-name", Some(creds.clone())).unwrap();
        assert!(home.address().unwrap_err().contains("key credential other-name is missing"));
        assert!(home.export_key_backup(b"a long backup passphrase").unwrap_err().contains("is missing"), "no export from the key file either");
        drop(home);
        assert!(Home::open(&path).unwrap().with_key_credential("../home/identity.pocol-key", Some(creds.clone())).is_err());
    }
    #[test]
    fn the_credential_must_hold_this_homes_account() {
        let t = Scratch::new();
        let (path, creds, _) = migrated(&t);
        // Another throwaway account's credential.
        let other = Home::open(&t.0.join("other")).unwrap();
        other.address().unwrap();
        fs::remove_file(creds.join(NAME)).unwrap();
        fs::write(creds.join(NAME), fs::read(other.path.join(KEY_FILE)).unwrap()).unwrap();
        fs::set_permissions(creds.join(NAME), fs::Permissions::from_mode(0o400)).unwrap();
        assert!(with(&path, Some(&creds)).address().unwrap_err().contains("does not match this home's original public identity"));
        // A home without an address marker (a new one) gets no identity from a credential, and nothing is written.
        let fresh = t.0.join("fresh");
        let home = with(&fresh, Some(&creds));
        assert!(home.address().unwrap_err().contains("existing home only"));
        assert!(fs::symlink_metadata(fresh.join(KEY_FILE)).is_err() && fs::symlink_metadata(fresh.join(ADDRESS_FILE)).is_err());
        // Commands that work on the key file have no credential form, and an unfinished restore of it is refused.
        let backup = other.export_key_backup(b"a long backup passphrase").unwrap().0;
        let home = with(&path, Some(&creds));
        assert!(home.import_key_backup(&backup, b"a long backup passphrase", None).unwrap_err().contains("no --key-credential form"));
        assert!(home.inspect_key_backup(&backup, b"a long backup passphrase").unwrap_err().contains("no --key-credential form"));
        fs::write(path.join(RESTORE_RECORD), b"0x0000000000000000000000000000000000000000").unwrap();
        assert!(home.key().err().unwrap().contains("restore is unfinished"));
    }
    /// The node's key path never opens the plaintext key file with the flag: an inotify watch on it sees no open, while
    /// the same watch sees the key-file mode open it (the control).
    #[cfg(target_os = "linux")]
    #[test]
    fn with_the_flag_the_key_file_is_never_opened() {
        let t = Scratch::new();
        let (path, creds, address) = migrated(&t);
        let key_path = std::ffi::CString::new(path.join(KEY_FILE).into_os_string().into_encoded_bytes()).unwrap();
        let opened = |action: &dyn Fn()| -> bool {
            unsafe {
                let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
                assert!(fd >= 0);
                assert!(libc::inotify_add_watch(fd, key_path.as_ptr(), libc::IN_OPEN | libc::IN_ACCESS) >= 0);
                action();
                let mut buf = [0u8; 4096];
                let n = libc::read(fd, buf.as_mut_ptr().cast(), buf.len());
                let err = std::io::Error::last_os_error();
                libc::close(fd);
                assert!(n > 0 || err.kind() == std::io::ErrorKind::WouldBlock, "{err}");
                n > 0
            }
        };
        let home = with(&path, Some(&creds));
        assert!(!opened(&|| {
            assert_eq!(home.address().unwrap(), address);
            assert_eq!(home.export_key_backup(b"a long backup passphrase").unwrap().1, address);
        }), "the credential path opened the key file");
        // An absent credential is refused without touching the key file either.
        drop(home);
        let home = Home::open(&path).unwrap().with_key_credential("absent", Some(creds.clone())).unwrap();
        assert!(!opened(&|| assert!(home.key().is_err())));
        drop(home);
        let home = Home::open(&path).unwrap();
        assert!(opened(&|| assert_eq!(home.address().unwrap(), address)), "control: the key-file path opens it");
    }
}
