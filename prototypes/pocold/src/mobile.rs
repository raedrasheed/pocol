//! Narrow C ABI used by the Android JNI bridge. Java never receives a private key.
use crate::{
    launcher::{self, Home, Invitation},
    threads,
};
use std::{
    ffi::{c_char, CStr, CString},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
static STOP: AtomicBool = AtomicBool::new(false);
static STATUS: Mutex<String> = Mutex::new(String::new());
/// Set once the engine loop has decided to stop (review C2): from then on no command is accepted, since nothing would
/// run it; a withdrawal accepted before that is still carried out (the loop drains them after setting this).
static CLOSING: AtomicBool = AtomicBool::new(false);
/// Accepted wallet commands, oldest first (VA-SPEC §8.24 item 2).
static COMMANDS: Mutex<std::collections::VecDeque<Queued>> = Mutex::new(std::collections::VecDeque::new());
/// Answers kept for the app to read by request id (VA-SPEC §8.24 item 2).
static RESULTS: Mutex<Results> = Mutex::new(Results::new());
/// The request id the next accepted command gets (unique within this engine run, from 1).
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// Queued commands beyond which a new one is refused ("Wallet busy"); a withdrawal is accepted all the same.
pub(crate) const QUEUE_MAX: usize = 8;
/// Answers kept per history.
pub(crate) const RESULTS_MAX: usize = 16;

/// One accepted command (Stage 4 PR C2, owner decisions C2 A1-A2): the request ids it answers (a withdrawal can stand
/// for several identical requests), its text, and for `set_presence` the consent it asks for.
pub(crate) struct Queued {
    pub(crate) ids: Vec<u64>,
    pub(crate) text: String,
    pub(crate) presence: Option<bool>,
}

/// The answers the app reads by request id: every command's in `general`, presence commands' also in `presence` (so
/// that no other traffic can push them out), and the latest withdrawal's in `withdrawal` (never pushed out). With them
/// go the highest id accepted and the ids still queued, taken together: an id at or below `accepted` that is neither
/// queued nor in a history was answered and pushed out, never silently (commands do not run in id order, since a
/// withdrawal goes first, so the histories' oldest id alone cannot tell).
pub(crate) struct Results {
    general: std::collections::VecDeque<serde_json::Value>,
    presence: std::collections::VecDeque<serde_json::Value>,
    withdrawal: serde_json::Value,
    accepted: u64,
    queued: Vec<u64>,
}
impl Results {
    pub(crate) const fn new() -> Self {
        Results { general: std::collections::VecDeque::new(), presence: std::collections::VecDeque::new(), withdrawal: serde_json::Value::Null, accepted: 0, queued: Vec::new() }
    }
    fn record(&mut self, id: u64, method: &str, presence: Option<bool>, response: &serde_json::Value) {
        self.queued.retain(|q| *q != id);
        let entry = serde_json::json!({"id":id,"method":method,"response":compact(response)});
        if self.general.len() >= RESULTS_MAX {
            self.general.pop_front();
        }
        self.general.push_back(entry.clone());
        if presence.is_some() {
            if self.presence.len() >= RESULTS_MAX {
                self.presence.pop_front();
            }
            self.presence.push_back(entry.clone());
        }
        if presence == Some(false) {
            self.withdrawal = entry;
        }
    }
    fn publish(&self, v: &mut serde_json::Value) {
        v["responses"] = serde_json::Value::Array(self.general.iter().cloned().collect());
        v["presenceResponses"] = serde_json::Value::Array(self.presence.iter().cloned().collect());
        v["lastWithdrawal"] = self.withdrawal.clone();
        v["accepted"] = serde_json::json!(self.accepted);
        v["queued"] = serde_json::json!(self.queued);
    }
}

/// An answer as kept in the histories: a status-shaped answer (the full status follows anyway) keeps only its type and,
/// for a withdrawal, its outcome; anything else is kept whole (quotes, errors, submissions are small).
fn compact(response: &serde_json::Value) -> serde_json::Value {
    match response["type"].as_str() {
        Some(t @ ("status" | "mode" | "mining" | "presence")) => {
            let mut c = serde_json::json!({"type": t});
            if let Some(w) = response.get("withdrawal") {
                c["withdrawal"] = w.clone();
            }
            c
        }
        _ => response.clone(),
    }
}

/// This engine run's identifier (random, fixed for the process): answers and statuses of an earlier run never match it.
pub(crate) fn run_id() -> &'static str {
    static RUN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    RUN.get_or_init(|| {
        let mut b = [0u8; 16];
        if getrandom::getrandom(&mut b).is_err() {
            // No system randomness: still distinct per process and start (never a fixed value).
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            b[..8].copy_from_slice(&(t as u64).to_le_bytes());
            b[8..12].copy_from_slice(&std::process::id().to_le_bytes());
        }
        b.iter().map(|x| format!("{x:02x}")).collect()
    })
}

/// Request ids one queued withdrawal answers at most; a further withdrawal before it runs gets the first of them.
const WITHDRAWAL_IDS: usize = 16;

/// Accepts one command (Stage 4 PR C2, owner decision C2 A2): a withdrawal (`set_presence` off) goes first, is accepted
/// even when the queue is full, and cancels every queued consent (`set_presence` on) ahead of it, which then never
/// runs (its answer says it was superseded); a withdrawal already queued answers the new request too. Nothing else is
/// reordered or cancelled. Returns the request id.
pub(crate) fn enqueue(q: &mut std::collections::VecDeque<Queued>, results: &mut Results, text: String, presence: Option<bool>) -> Result<u64, String> {
    if presence != Some(false) && q.len() >= QUEUE_MAX {
        return Err("Wallet busy, try again".into());
    }
    if presence == Some(false) {
        // Review C2: every queued consent is cancelled first, also when the withdrawal then joins a full one, so no
        // consent queued before this request can run after it.
        cancel_consents(q, results);
        if let Some(w) = q.iter().find(|c| c.presence == Some(false) && c.ids.len() >= WITHDRAWAL_IDS) {
            return Ok(w.ids[0]);
        }
    }
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    results.accepted = results.accepted.max(id);
    results.queued.push(id);
    if presence == Some(false) {
        if let Some(w) = q.iter_mut().find(|c| c.presence == Some(false)) {
            w.ids.push(id);
        } else {
            q.push_front(Queued { ids: vec![id], text, presence });
        }
    } else {
        q.push_back(Queued { ids: vec![id], text, presence });
    }
    Ok(id)
}

/// Removes every queued consent (`set_presence` on), each answered as superseded: it never runs.
fn cancel_consents(q: &mut std::collections::VecDeque<Queued>, results: &mut Results) {
    let superseded = serde_json::json!({"type":"error","superseded":true,"message":"A newer request turned location sharing off before this one ran: sharing stays off."});
    q.retain(|c| {
        if c.presence == Some(true) {
            for i in &c.ids {
                results.record(*i, "set_presence", Some(true), &superseded);
            }
            false
        } else {
            true
        }
    });
}
fn reply(result: Result<serde_json::Value, String>) -> *mut c_char {
    let value = result.unwrap_or_else(|e| serde_json::json!({"error":e}));
    CString::new(value.to_string())
        .expect("JSON contains no NUL")
        .into_raw()
}
unsafe fn text<'a>(s: *const c_char) -> Result<&'a str, String> {
    if s.is_null() {
        return Err("missing native argument".into());
    }
    unsafe { CStr::from_ptr(s) }
        .to_str()
        .map_err(|_| "native argument must be UTF-8".into())
}
#[no_mangle]
pub unsafe extern "C" fn pocol_mobile_identity(home: *const c_char) -> *mut c_char {
    reply(std::panic::catch_unwind(|| {
        let home = Home::open(Path::new(unsafe { text(home)? }))?;
        use crate::identity as id;
        Ok(serde_json::json!({"address":home.address()?,"compatibilitySha256":id::COMPATIBILITY_HEX,"consensusRulesVersion":id::CONSENSUS_RULES_VERSION,
            "protocolVersion":id::PROTOCOL_VERSION,"protocolVersionMin":id::PROTOCOL_VERSION_MIN}))
    }).unwrap_or_else(|_| Err("identity failed".into())))
}
#[no_mangle]
pub unsafe extern "C" fn pocol_mobile_import(
    home: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    reply(
        std::panic::catch_unwind(|| {
            let bytes = launcher::read_bounded(Path::new(unsafe { text(path)? }))?;
            Ok(Home::open(Path::new(unsafe { text(home)? }))?
                .import(&bytes)?
                .describe())
        })
        .unwrap_or_else(|_| Err("network import failed".into())),
    )
}
/// Public configuration preview. It cannot import, upgrade or start a wallet.
#[no_mangle]
pub unsafe extern "C" fn pocol_mobile_inspect_network(path: *const c_char) -> *mut c_char {
    reply(std::panic::catch_unwind(|| {
        let bytes = launcher::read_bounded(Path::new(unsafe { text(path)? }))?;
        Ok(Invitation::parse(&bytes)?.describe())
    }).unwrap_or_else(|_| Err("network inspection failed".into())))
}
/// Explicit user-confirmed upgrade; Home's lock refuses a running wallet.
#[no_mangle]
pub unsafe extern "C" fn pocol_mobile_upgrade(home: *const c_char, path: *const c_char) -> *mut c_char {
    reply(std::panic::catch_unwind(|| {
        let home = Path::new(unsafe { text(home)? });
        if !home.is_dir() { return Err("upgrade requires an existing PoCol home".into()); }
        let bytes = launcher::read_bounded(Path::new(unsafe { text(path)? }))?;
        Ok(Home::open(home)?.upgrade(&bytes)?.describe())
    }).unwrap_or_else(|_| Err("network upgrade failed".into())))
}
/// Read-only dry run of an upgrade (`Home::inspect_upgrade`): what applying the file would change, for the confirmation.
#[no_mangle]
pub unsafe extern "C" fn pocol_mobile_inspect_upgrade(home: *const c_char, path: *const c_char) -> *mut c_char {
    reply(std::panic::catch_unwind(|| {
        let home = Path::new(unsafe { text(home)? });
        if !home.is_dir() { return Err("upgrade inspection requires an existing PoCol home".into()); }
        let bytes = launcher::read_bounded(Path::new(unsafe { text(path)? }))?;
        Home::open(home)?.inspect_upgrade(&bytes)
    }).unwrap_or_else(|_| Err("network upgrade inspection failed".into())))
}
/// Borrowed bytes from the bridge (a passphrase or a backup file), bounded so a bad length cannot read far.
unsafe fn bytes<'a>(p: *const u8, len: usize, max: usize) -> Result<&'a [u8], String> {
    if p.is_null() || len > max {
        return Err("missing or oversized native argument".into());
    }
    Ok(unsafe { std::slice::from_raw_parts(p, len) })
}
const MAX_BACKUP_FILE: usize = 4096;
/// A passphrase-encrypted key backup (`keyfile::backup`, CRY-02). Only ciphertext crosses to Java (hex in
/// `backup`), which writes it where the user chose; the plaintext key never leaves Rust or touches a disk.
#[no_mangle]
pub unsafe extern "C" fn pocol_mobile_export_key(home: *const c_char, pass: *const u8, pass_len: usize) -> *mut c_char {
    reply(std::panic::catch_unwind(|| {
        let home = Path::new(unsafe { text(home)? });
        if !home.is_dir() { return Err("key backup requires an existing PoCol wallet".into()); }
        let pass = unsafe { bytes(pass, pass_len, crate::keyfile::backup::MAX_PASSPHRASE_BYTES)? };
        let (file, address) = Home::open(home)?.export_key_backup(pass)?;
        let name = format!("pocol-key-{}.{}", &address[..10], crate::keyfile::backup::EXTENSION);
        Ok(serde_json::json!({"address": address, "backup": crate::types::hex(&file), "fileName": name}))
    }).unwrap_or_else(|_| Err("key backup failed".into())))
}
/// Read-only: the backup's address and whether restoring it replaces this wallet's account (`Home::inspect_key_backup`).
#[no_mangle]
pub unsafe extern "C" fn pocol_mobile_inspect_key_backup(home: *const c_char, file: *const u8, file_len: usize, pass: *const u8, pass_len: usize) -> *mut c_char {
    reply(std::panic::catch_unwind(|| {
        let home = Path::new(unsafe { text(home)? });
        let (file, pass) = unsafe { (bytes(file, file_len, MAX_BACKUP_FILE)?, bytes(pass, pass_len, crate::keyfile::backup::MAX_PASSPHRASE_BYTES)?) };
        Home::open_existing(home, "key backup inspection")?.inspect_key_backup(file, pass)
    }).unwrap_or_else(|_| Err("key backup inspection failed".into())))
}
/// Restores a backup. `replace` is "" or the current address the user confirmed replacing (`Home::import_key_backup`).
#[no_mangle]
pub unsafe extern "C" fn pocol_mobile_import_key(home: *const c_char, file: *const u8, file_len: usize, pass: *const u8, pass_len: usize, replace: *const c_char) -> *mut c_char {
    reply(std::panic::catch_unwind(|| {
        let home = Path::new(unsafe { text(home)? });
        let (file, pass) = unsafe { (bytes(file, file_len, MAX_BACKUP_FILE)?, bytes(pass, pass_len, crate::keyfile::backup::MAX_PASSPHRASE_BYTES)?) };
        let replace = unsafe { text(replace)? };
        Home::open(home)?.import_key_backup(file, pass, (!replace.is_empty()).then_some(replace))
    }).unwrap_or_else(|_| Err("key restore failed".into())))
}
/// What one pass of the mobile engine loop drives: the wallet engine (`crate::wallet::Wallet`), as the desktop stdio loop
/// drives it.
pub(crate) trait Engine<N> {
    fn handle(&mut self, n: &mut N, raw: &str) -> serde_json::Value;
    fn status(&self, n: &N) -> serde_json::Value;
    fn advance(&mut self, n: &mut N) -> Option<serde_json::Value>;
}
impl Engine<crate::node::Node> for crate::wallet::Wallet<'_> {
    fn handle(&mut self, n: &mut crate::node::Node, raw: &str) -> serde_json::Value { crate::wallet::Wallet::handle(self, n, raw) }
    fn status(&self, n: &crate::node::Node) -> serde_json::Value { crate::wallet::Wallet::status(self, n) }
    fn advance(&mut self, n: &mut crate::node::Node) -> Option<serde_json::Value> { crate::wallet::Wallet::advance(self, n) }
}
/// The Android engine loop (`pocol_mobile_run`). A command's answer is published at once as `response` (with
/// `responseId`); every 2 s, as in the desktop stdio loop, `advance` moves a confirmed rejoin forward (it signs the
/// reactivation when the window opens) and its event, if any, is published as `event` (with `eventId`), apart from the
/// command answers so neither hides the other.
#[derive(Default)]
pub(crate) struct MobileLoop {
    response: serde_json::Value,
    response_id: u64,
    event: serde_json::Value,
    event_id: u64,
    next: Option<Instant>,
    /// Statuses published (C2 A1, `statusSeq`): its advance tells the service the engine is alive and its status fresh.
    status_seq: u64,
}
impl MobileLoop {
    /// One pass with the queued `command`, if any; the status text to publish when one is due.
    pub(crate) fn tick<N>(&mut self, wallet: &mut impl Engine<N>, node: &mut N, command: Option<Queued>, results: &Mutex<Results>, now: Instant) -> Option<String> {
        if let Some(command) = command {
            self.response = wallet.handle(node, &command.text);
            self.response_id += 1;
            self.next = Some(now);
            let method = serde_json::from_str::<serde_json::Value>(&command.text).ok().and_then(|v| v["method"].as_str().map(str::to_owned)).unwrap_or_default();
            if let Ok(mut r) = results.lock() {
                for id in &command.ids {
                    r.record(*id, &method, command.presence, &self.response);
                }
            }
        }
        if self.next.is_some_and(|t| now < t) {
            return None;
        }
        if let Some(event) = wallet.advance(node) {
            self.event = event;
            self.event_id += 1;
        }
        let mut v = wallet.status(node);
        v["response"] = self.response.clone();
        v["responseId"] = serde_json::json!(self.response_id);
        v["event"] = self.event.clone();
        v["eventId"] = serde_json::json!(self.event_id);
        self.status_seq += 1;
        v["run"] = serde_json::json!(run_id());
        v["statusSeq"] = serde_json::json!(self.status_seq);
        if let Ok(r) = results.lock() {
            r.publish(&mut v);
        }
        self.next = Some(now + Duration::from_secs(2));
        Some(v.to_string())
    }
}
#[no_mangle]
pub unsafe extern "C" fn pocol_mobile_run(home: *const c_char) -> *mut c_char {
    let result = std::panic::catch_unwind(|| {
        let path = unsafe { text(home)? }.to_owned();
        let handle = threads::spawn("consensus", threads::CONSENSUS_STACK, move || {
            CLOSING.store(false, Ordering::SeqCst);
            // Review C2: however this thread ends (a stop, the node ending its own loop, an error, a panic), no
            // command is accepted afterwards; requests already accepted and not run end as "restarted" in the app.
            struct Closing;
            impl Drop for Closing { fn drop(&mut self) { CLOSING.store(true, Ordering::SeqCst); } }
            let _closing = Closing;
            let home = Home::open(Path::new(&path))?;
            let mut wallet=crate::wallet::Wallet::new(&home)?;
            let mut engine=MobileLoop::default();
            home.run_mode(None, None, &[], false, |node| {
                let command=COMMANDS.lock().ok().and_then(|mut q|q.pop_front());
                if let Some(text)=engine.tick(&mut wallet,node,command,&RESULTS,Instant::now()){
                    if let Ok(mut status) = STATUS.lock() {*status=text;}
                }
                let stop=STOP.load(Ordering::Relaxed)||wallet.stopped;
                // C2 A2: a withdrawal accepted before the stop is still carried out and recorded (they run first); none
                // is accepted after this point (pocol_mobile_command checks CLOSING under the same queue lock).
                if stop{CLOSING.store(true,Ordering::SeqCst);}
                while stop{
                    let w=COMMANDS.lock().ok().and_then(|mut q|if q.front().is_some_and(|c|c.presence==Some(false)){q.pop_front()}else{None});
                    let Some(w)=w else{break};
                    if let Some(text)=engine.tick(&mut wallet,node,Some(w),&RESULTS,Instant::now()){
                        if let Ok(mut status) = STATUS.lock() {*status=text;}
                    }
                }
                stop
            })?;
            Ok(serde_json::json!({"state":"stopped"}))
        })
        .map_err(|e| e.to_string())?;
        handle
            .join()
            .map_err(|_| "node thread failed".to_string())?
    })
    .unwrap_or_else(|_| Err("native node failed".into()));
    reply(result)
}
#[no_mangle]
pub unsafe extern "C" fn pocol_mobile_command(command:*const c_char)->*mut c_char{
    reply(std::panic::catch_unwind(||{
        let command=unsafe{text(command)?};
        if command.len()>crate::wallet::MAX_COMMAND{return Err("Command exceeds 4 KiB".into())}
        let parsed=serde_json::from_str::<crate::wallet::Command>(command).map_err(|_|"Invalid wallet command")?;
        let presence=match parsed{crate::wallet::Command::SetPresence{consent,..}=>Some(consent),_=>None};
        let mut q=COMMANDS.lock().map_err(|_|"Wallet unavailable")?;
        if CLOSING.load(Ordering::SeqCst){return Err(if presence==Some(false){"The wallet is stopping and could not record this. After it restarts, check that location sharing is off and turn it off again if needed."}else{"The wallet is stopping"}.into())}
        let mut r=RESULTS.lock().map_err(|_|"Wallet unavailable")?;
        let id=enqueue(&mut q,&mut r,command.to_owned(),presence)?;
        // C2 A1: the request id this command's answer carries, and the engine run that will answer it.
        Ok(serde_json::json!({"queued":true,"id":id,"run":run_id()}))
    }).unwrap_or_else(|_|Err("Wallet command failed".into())))
}
#[no_mangle]
pub extern "C" fn pocol_mobile_stop() {
    STOP.store(true, Ordering::Relaxed);
}
#[no_mangle]
pub extern "C" fn pocol_mobile_status() -> *mut c_char {
    let text = STATUS
        .lock()
        .ok()
        .map(|s| s.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "{\"state\":\"starting\"}".into());
    CString::new(text).expect("JSON contains no NUL").into_raw()
}
#[no_mangle]
pub unsafe extern "C" fn pocol_mobile_free(s: *mut c_char) {
    if !s.is_null() {
        drop(unsafe { CString::from_raw(s) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, path::PathBuf};
    #[test]
    fn explicit_upgrade_does_not_create_a_missing_wallet() {
        let path = std::env::temp_dir().join(format!("pocol-mobile-upgrade-missing-{}", std::process::id()));
        assert!(!path.exists());
        let home = CString::new(path.to_str().unwrap()).unwrap();
        let input = CString::new("not-a-network-file").unwrap();
        // The dry run (plan §1.7) is read-only too: it never creates a home either.
        for call in [pocol_mobile_upgrade, pocol_mobile_inspect_upgrade] {
            unsafe {
                let result = call(home.as_ptr(), input.as_ptr());
                let value: serde_json::Value = serde_json::from_str(CStr::from_ptr(result).to_str().unwrap()).unwrap();
                pocol_mobile_free(result);
                assert!(value["error"].as_str().unwrap().contains("existing PoCol home"));
            }
        }
        assert!(!path.exists());
    }
    /// The bridge's JSON reply to `call(home, file)`.
    fn ask(call: unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_char, home: &Path, file: &Path) -> serde_json::Value {
        let (home, file) = (CString::new(home.to_str().unwrap()).unwrap(), CString::new(file.to_str().unwrap()).unwrap());
        unsafe {
            let result = call(home.as_ptr(), file.as_ptr());
            let value = serde_json::from_str(CStr::from_ptr(result).to_str().unwrap()).unwrap();
            pocol_mobile_free(result);
            value
        }
    }
    #[test]
    fn inspect_upgrade_reports_none_rebind_activation_and_an_interrupted_upgrade_to_resume() {
        // T33: a generated continuous v3 network (`pocold init-testnet`) under pocol-network-v2 (this release's rules), as
        // `pocol network` packs it from R1 on.
        let dir = std::env::temp_dir().join(format!("pocol-mobile-inspect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let miner = pocol_lp4_execution::devnet::miner_identity("mobile-inspect");
        let config = serde_json::json!({"chainId":777918,"genesisTime":1_800_000_000u64,"registrationPerBlock":1,
            "miners":[{"id":miner.id,"reward":miner.reward}],
            "accounts":[{"address":pocol_lp4_execution::devnet::account_key("mobile-inspect").address(),"wei":"1000000000000000000000000"}]});
        crate::testnet::prepare(config.to_string().as_bytes(), &dir.join("genesis")).unwrap();
        let files: serde_json::Map<String, serde_json::Value> = ["genesis.spec.hex", "alloc.json", "devnet.json"].iter()
            .map(|n| (n.to_string(), std::fs::read_to_string(dir.join("genesis").join(n)).unwrap().into())).collect();
        let v2 = serde_json::json!({"schema": launcher::SCHEMA_V2, "consensusRulesVersion": crate::identity::CONSENSUS_RULES_VERSION,
            "seeds": ["127.0.0.1:30300"], "files": files});
        let devnet = |forks: serde_json::Value, pretty: bool| {
            let mut info: serde_json::Value = serde_json::from_str(v2["files"]["devnet.json"].as_str().unwrap()).unwrap();
            info["forks"] = forks;
            let mut file = v2.clone();
            file["files"]["devnet.json"] = if pretty { serde_json::to_string_pretty(&info) } else { serde_json::to_string(&info) }.unwrap().into();
            file
        };
        let write = |name: &str, value: &serde_json::Value| { let p = dir.join(name); std::fs::write(&p, value.to_string()).unwrap(); p };
        let base = write("base.json", &devnet(serde_json::json!([[1, 0]]), false));
        let rebind = write("rebind.json", &devnet(serde_json::json!([[1, 0]]), true));
        let activation = write("activation.json", &devnet(serde_json::json!([[1, 0], [2, 1000]]), false));
        let home = dir.join("home");
        let identity = CString::new(home.to_str().unwrap()).unwrap();
        unsafe { pocol_mobile_free(pocol_mobile_identity(identity.as_ptr())) };
        assert!(ask(pocol_mobile_import, &home, &base).get("error").is_none(), "the v2 file imports into a fresh home");
        let files = |dir: &Path| -> BTreeMap<PathBuf, Vec<u8>> {
            let mut out = BTreeMap::new(); let mut stack = vec![dir.to_path_buf()];
            while let Some(d) = stack.pop() { for e in std::fs::read_dir(&d).unwrap() { let p = e.unwrap().path();
                if p.is_dir() { stack.push(p) } else { out.insert(p.clone(), std::fs::read(&p).unwrap()); } } }
            out
        };
        let before = files(&home);
        for (file, change, appended) in [(&base, "none", serde_json::json!([])), (&rebind, "rebind", serde_json::json!([])),
                                         (&activation, "activation", serde_json::json!([[2, 1000]]))] {
            let dry = ask(pocol_mobile_inspect_upgrade, &home, file);
            assert_eq!((dry["change"].as_str(), &dry["appended"]), (Some(change), &appended), "{dry}");
            assert_eq!(files(&home), before, "the dry run writes nothing ({change})");
        }
        // The identity a pinned release node reports on the activated schedule (identity.rs pins the formula, T11).
        let info: serde_json::Value = serde_json::from_str(v2["files"]["devnet.json"].as_str().unwrap()).unwrap();
        let genesis: [u8; 32] = crate::types::unhex(info["genesisHash"].as_str().unwrap()).unwrap().try_into().unwrap();
        let expected = crate::identity::Consensus::new(777918, genesis, &[(1, 0), (2, 1000)], crate::identity::CONSENSUS_RULES_VERSION, 0, None).hex();
        assert_eq!(ask(pocol_mobile_inspect_upgrade, &home, &activation)["consensusIdentity"], expected.as_str());
        assert_ne!(ask(pocol_mobile_inspect_upgrade, &home, &base)["consensusIdentity"], expected.as_str(), "the activation changes the identity");
        // An upgrade killed after its intent (the app has no CLI): the same file's dry run offers to resume it, so the
        // confirm dialog opens and the upgrade finishes; another file is refused.
        let read = |p: &Path| -> serde_json::Value { serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap() };
        std::fs::write(home.join("network-upgrade.pending.json"), serde_json::json!({"before": read(&base), "after": read(&activation)}).to_string()).unwrap();
        std::fs::write(home.join("network/devnet.json"), read(&activation)["files"]["devnet.json"].as_str().unwrap()).unwrap();
        let dry = ask(pocol_mobile_inspect_upgrade, &home, &activation);
        assert_eq!((dry["change"].as_str(), &dry["resuming"]), (Some("activation"), &serde_json::json!(true)), "{dry}");
        assert!(ask(pocol_mobile_inspect_upgrade, &home, &rebind)["error"].as_str().unwrap().contains("same network invitation"));
        assert!(ask(pocol_mobile_upgrade, &home, &activation).get("error").is_none());
        assert!(!home.join("network-upgrade.pending.json").exists());
        assert_eq!(ask(pocol_mobile_inspect_upgrade, &home, &activation)["change"], "none");
        std::fs::remove_dir_all(&dir).unwrap();
    }
    fn json(result: *mut c_char) -> serde_json::Value {
        let value = serde_json::from_str(unsafe { CStr::from_ptr(result) }.to_str().unwrap()).unwrap();
        unsafe { pocol_mobile_free(result) };
        value
    }
    #[test]
    fn key_backup_round_trips_through_the_bridge_and_only_ciphertext_crosses_it() {
        let dir = std::env::temp_dir().join(format!("pocol-mobile-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (old, new) = (CString::new(dir.join("old").to_str().unwrap()).unwrap(), CString::new(dir.join("new").to_str().unwrap()).unwrap());
        let pass = "a long backup passphrase".as_bytes();
        unsafe {
            // Export never creates a wallet.
            let missing = json(pocol_mobile_export_key(old.as_ptr(), pass.as_ptr(), pass.len()));
            assert!(missing["error"].as_str().unwrap().contains("existing PoCol wallet"));
            assert!(!dir.join("old").exists());
            let address = json(pocol_mobile_identity(old.as_ptr()))["address"].as_str().unwrap().to_owned();
            let secret = std::fs::read(dir.join("old/identity.pocol-key")).unwrap();
            let short = json(pocol_mobile_export_key(old.as_ptr(), pass.as_ptr(), 5));
            assert!(short["error"].as_str().unwrap().contains("at least 12"));
            let out = json(pocol_mobile_export_key(old.as_ptr(), pass.as_ptr(), pass.len()));
            assert_eq!(out["address"], address.as_str());
            assert_eq!(out["fileName"], format!("pocol-key-{}.pocol-backup", &address[..10]));
            let hex = out["backup"].as_str().unwrap();
            let file = crate::types::unhex(hex).unwrap();
            assert_eq!(file.len(), crate::keyfile::backup::LEN);
            assert!(!hex.contains(&crate::types::hex(&secret)[2..]), "the plaintext key never crosses the bridge");
            let new_identity = json(pocol_mobile_identity(new.as_ptr()))["address"].as_str().unwrap().to_owned();
            let preview = json(pocol_mobile_inspect_key_backup(new.as_ptr(), file.as_ptr(), file.len(), pass.as_ptr(), pass.len()));
            assert_eq!((&preview["address"], &preview["current"], &preview["replaces"]), (&serde_json::json!(address), &serde_json::json!(new_identity), &serde_json::json!(true)));
            let none = CString::new("").unwrap();
            let refused = json(pocol_mobile_import_key(new.as_ptr(), file.as_ptr(), file.len(), pass.as_ptr(), pass.len(), none.as_ptr()));
            assert!(refused["error"].as_str().unwrap().contains("Confirm replacing it"));
            let wrong = json(pocol_mobile_import_key(new.as_ptr(), file.as_ptr(), file.len(), pass.as_ptr(), pass.len() - 1, none.as_ptr()));
            assert!(wrong["error"].as_str().unwrap().contains("Wrong passphrase"));
            let confirm = CString::new(new_identity.as_str()).unwrap();
            let done = json(pocol_mobile_import_key(new.as_ptr(), file.as_ptr(), file.len(), pass.as_ptr(), pass.len(), confirm.as_ptr()));
            assert_eq!(done["changed"], true, "{done}");
            assert_eq!(json(pocol_mobile_identity(new.as_ptr()))["address"], address.as_str());
            let oversized = json(pocol_mobile_inspect_key_backup(new.as_ptr(), file.as_ptr(), 4097, pass.as_ptr(), pass.len()));
            assert!(oversized["error"].as_str().unwrap().contains("oversized"));
            let null = json(pocol_mobile_inspect_key_backup(new.as_ptr(), std::ptr::null(), 0, pass.as_ptr(), pass.len()));
            assert!(null["error"].is_string());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
    /// The Android engine loop advances a confirmed rejoin on its 2 s tick, as the desktop stdio loop does (review: Rejoin
    /// signed the exit but never the reactivation on Android), and publishes the event apart from the command answers.
    #[test]
    fn the_mobile_loop_advances_a_rejoin_and_publishes_its_events() {
        #[derive(Default)]
        struct Fake { advances: u32, events: std::collections::VecDeque<serde_json::Value>, handled: Vec<String> }
        impl Engine<()> for Fake {
            fn handle(&mut self, _: &mut (), raw: &str) -> serde_json::Value { self.handled.push(raw.to_owned()); serde_json::json!({"type":"answer","to":raw}) }
            fn status(&self, _: &()) -> serde_json::Value { serde_json::json!({"type":"status","address":"0x01"}) }
            fn advance(&mut self, _: &mut ()) -> Option<serde_json::Value> { self.advances += 1; self.events.pop_front() }
        }
        let parse = |t: Option<String>| serde_json::from_str::<serde_json::Value>(&t.expect("a status is due")).unwrap();
        let (mut engine, mut wallet, t0, results) = (MobileLoop::default(), Fake::default(), Instant::now(), Mutex::new(Results::new()));
        wallet.events.push_back(serde_json::json!({"type":"rejoin","state":"Reactivating","message":"submitted"}));
        let first = parse(engine.tick(&mut wallet, &mut (), None, &results, t0));
        assert_eq!((wallet.advances, &first["event"]["state"], &first["eventId"], &first["responseId"]), (1, &serde_json::json!("Reactivating"), &serde_json::json!(1), &serde_json::json!(0)));
        assert!(engine.tick(&mut wallet, &mut (), None, &results, t0 + Duration::from_millis(500)).is_none(), "nothing due before 2 s");
        assert_eq!(wallet.advances, 1);
        let second = parse(engine.tick(&mut wallet, &mut (), None, &results, t0 + Duration::from_secs(2)));
        assert_eq!((wallet.advances, &second["eventId"]), (2, &serde_json::json!(1)), "advance runs on every tick; the last event stays published");
        // A command is answered at once; an event in the same pass does not hide the answer.
        wallet.events.push_back(serde_json::json!({"type":"rejoin","state":"Stopped","message":"window passed"}));
        let third = parse(engine.tick(&mut wallet, &mut (), Some(Queued { ids: vec![7], text: "{\"method\":\"status\"}".into(), presence: None }), &results, t0 + Duration::from_secs(3)));
        assert_eq!((&third["response"]["type"], &third["responseId"], &third["event"]["state"], &third["eventId"]), (&serde_json::json!("answer"), &serde_json::json!(1), &serde_json::json!("Stopped"), &serde_json::json!(2)));
        assert_eq!((wallet.advances, wallet.handled.len()), (3, 1));
        // C2 A1: the answer is also kept under the request id it was accepted with, and the run and status count go out.
        assert_eq!((&third["responses"][0]["id"], &third["responses"][0]["method"], &third["run"], &third["statusSeq"]), (&serde_json::json!(7), &serde_json::json!("status"), &serde_json::json!(run_id()), &serde_json::json!(3)));
        assert_eq!(third["presenceResponses"], serde_json::json!([]));
    }

    fn presence(on: bool) -> String { format!("{{\"method\":\"set_presence\",\"consent\":{on},\"disclosure_version\":1}}") }

    /// C2 A1: ids are assigned on acceptance, unique and increasing whatever order the commands later run in.
    #[test]
    fn request_ids_are_unique_and_assigned_on_acceptance() {
        let (mut q, mut r) = (std::collections::VecDeque::new(), Results::new());
        let a = enqueue(&mut q, &mut r, "{\"method\":\"status\"}".into(), None).unwrap();
        let b = enqueue(&mut q, &mut r, presence(true), Some(true)).unwrap();
        let c = enqueue(&mut q, &mut r, presence(false), Some(false)).unwrap();
        assert!(a < b && b < c, "{a} {b} {c}");
        // The withdrawal runs first, yet keeps the id it was accepted with.
        assert_eq!(q.iter().map(|x| x.ids.clone()).collect::<Vec<_>>(), vec![vec![c], vec![a]]);
        assert_eq!(run_id().len(), 32);
        assert_eq!(run_id(), run_id(), "fixed for the engine run");
    }

    /// C2 A2: a withdrawal goes first even with the queue full, cancels every earlier queued consent (which never runs and
    /// is answered as superseded), and leaves unrelated commands queued in order.
    #[test]
    fn a_withdrawal_jumps_a_full_queue_and_cancels_earlier_consents_only() {
        let (mut q, mut r) = (std::collections::VecDeque::new(), Results::new());
        let on1 = enqueue(&mut q, &mut r, presence(true), Some(true)).unwrap();
        let send = enqueue(&mut q, &mut r, "{\"method\":\"quote\",\"to\":\"0x01\",\"amount\":\"1\"}".into(), None).unwrap();
        let on2 = enqueue(&mut q, &mut r, presence(true), Some(true)).unwrap();
        for _ in 0..QUEUE_MAX - 3 {
            enqueue(&mut q, &mut r, "{\"method\":\"status\"}".into(), None).unwrap();
        }
        assert_eq!(q.len(), QUEUE_MAX);
        assert_eq!(enqueue(&mut q, &mut r, "{\"method\":\"status\"}".into(), None).unwrap_err(), "Wallet busy, try again");
        assert_eq!(enqueue(&mut q, &mut r, presence(true), Some(true)).unwrap_err(), "Wallet busy, try again", "a consent is never forced in");
        let off = enqueue(&mut q, &mut r, presence(false), Some(false)).expect("a withdrawal is accepted with the queue full");
        assert_eq!(q.len(), QUEUE_MAX - 1, "both consents gone, the withdrawal added");
        assert_eq!(q[0].presence, Some(false));
        assert_eq!(q[0].ids, vec![off]);
        assert!(q.iter().all(|c| c.presence != Some(true)));
        assert_eq!(q[1].ids, vec![send], "the financial command keeps its place, ahead of later ones");
        let mut v = serde_json::json!({});
        r.publish(&mut v);
        let superseded: Vec<u64> = v["presenceResponses"].as_array().unwrap().iter().map(|e| e["id"].as_u64().unwrap()).collect();
        assert_eq!(superseded, vec![on1, on2]);
        assert!(v["presenceResponses"].as_array().unwrap().iter().all(|e| e["response"]["superseded"] == true && e["response"]["type"] == "error"));
        assert!(v["responses"].as_array().unwrap().iter().all(|e| e["method"] == "set_presence"), "only the cancelled consents are answered");
        // Accepted and queued go out together: the cancelled consents are no longer queued, the rest still are.
        assert_eq!(v["accepted"], off);
        let queued: Vec<u64> = v["queued"].as_array().unwrap().iter().map(|x| x.as_u64().unwrap()).collect();
        assert!(!queued.contains(&on1) && !queued.contains(&on2) && queued.contains(&send) && queued.contains(&off), "{queued:?}");
        // A second withdrawal before the first runs joins it: one execution answers both ids.
        let off2 = enqueue(&mut q, &mut r, presence(false), Some(false)).unwrap();
        assert_eq!((q.len(), &q[0].ids), (QUEUE_MAX - 1, &vec![off, off2]));
        // A consent accepted after the withdrawal is newer: it stays queued behind it.
        let on3 = enqueue(&mut q, &mut r, presence(true), Some(true)).unwrap();
        assert_eq!(q.back().unwrap().ids, vec![on3]);
        // A withdrawal standing for many requests answers further ones with its first id, still accepted at once.
        for _ in 0..20 {
            enqueue(&mut q, &mut r, presence(false), Some(false)).unwrap();
        }
        assert_eq!((q[0].ids.len(), enqueue(&mut q, &mut r, presence(false), Some(false)).unwrap()), (WITHDRAWAL_IDS, off));
        // Review C2: a consent queued behind that full withdrawal is still cancelled by a newer withdrawal.
        assert!(q.iter().all(|c| c.presence != Some(true)), "the consent queued before the last withdrawal survived");
        let on4 = enqueue(&mut q, &mut r, presence(true), Some(true));
        if let Ok(on4) = on4 {
            assert_eq!(q.back().unwrap().ids, vec![on4]);
            enqueue(&mut q, &mut r, presence(false), Some(false)).unwrap();
            assert!(q.iter().all(|c| c.presence != Some(true)), "a consent queued before a capped withdrawal ran after it");
        }
    }

    /// C2 A1: a withdrawal's answer is never lost when the histories fill: presence answers have their own history, the
    /// latest withdrawal is kept apart, and every history entry carries its id so a gap is visible.
    #[test]
    fn a_withdrawal_answer_survives_full_histories() {
        #[derive(Default)]
        struct Fake;
        impl Engine<()> for Fake {
            fn handle(&mut self, _: &mut (), raw: &str) -> serde_json::Value {
                if raw.contains("set_presence") { serde_json::json!({"type":"presence","withdrawal":"saved"}) } else { serde_json::json!({"type":"status","big":"x"}) }
            }
            fn status(&self, _: &()) -> serde_json::Value { serde_json::json!({"type":"status"}) }
            fn advance(&mut self, _: &mut ()) -> Option<serde_json::Value> { None }
        }
        let (mut engine, mut wallet, results, mut t) = (MobileLoop::default(), Fake, Mutex::new(Results::new()), Instant::now());
        let mut q = std::collections::VecDeque::new();
        let off = enqueue(&mut q, &mut results.lock().unwrap(), presence(false), Some(false)).unwrap();
        engine.tick(&mut wallet, &mut (), q.pop_front(), &results, t);
        let mut last = None;
        for _ in 0..3 * RESULTS_MAX {
            enqueue(&mut q, &mut results.lock().unwrap(), "{\"method\":\"status\"}".into(), None).unwrap();
            t += Duration::from_millis(1);
            last = engine.tick(&mut wallet, &mut (), q.pop_front(), &results, t);
        }
        let v: serde_json::Value = serde_json::from_str(&last.unwrap()).unwrap();
        assert_eq!(v["responses"].as_array().unwrap().len(), RESULTS_MAX);
        assert!(v["responses"][0]["id"].as_u64().unwrap() > off, "pushed out of the general history, visibly");
        assert_eq!((&v["presenceResponses"][0]["id"], &v["presenceResponses"][0]["response"]), (&serde_json::json!(off), &serde_json::json!({"type":"presence","withdrawal":"saved"})));
        assert_eq!(v["lastWithdrawal"]["id"], off);
        assert_eq!(v["queued"], serde_json::json!([]), "every accepted command ran");
        assert!(v["accepted"].as_u64().unwrap() > off);
        assert_eq!(v["responses"][0]["response"], serde_json::json!({"type":"status"}), "status-shaped answers are compacted");
    }
    /// The Android engine's mining path, run natively on the host (OWNER-DECISIONS-2026-11-20 D6 E, device compatibility):
    /// the same Rust code the ARM64 `libpocold.so` exports, driven through the bridge's own entry points as the JNI
    /// bridge drives it (`pocol_mobile_import`, `pocol_mobile_run` on its thread, `pocol_mobile_command`,
    /// `pocol_mobile_status`, `pocol_mobile_stop`). The genesis is a ceremony-filled copy of deploy/mainnet/v3-profile.json
    /// on its own chain (2656089850) in a temp dir only: this home's fresh key is founder 1, the other founders are the
    /// public test identities, and the launch second and the hash rate are throwaway test values, so it is never a launch
    /// genesis. The engine's preview and import of the invitation report what the desktop launcher reports for it
    /// (`Invitation::describe`: not approved, admission-not-booted, environment mainnet); in the miner role with mining
    /// enabled it mines blocks of that chain, and its PCOL is not a test currency. This is not an Android device or
    /// emulator run: none exists for this release (the APK is built, unsigned, by five-device-build.yml).
    /// The caps-test build admits only a simnet profile on a simnet node (validation.md:2065), so it cannot boot this
    /// genesis; `a_caps_test_engine_refuses_the_public_network_genesis` checks that refusal in that build.
    #[cfg(not(feature = "caps-test"))]
    #[test]
    fn the_android_engine_mines_a_public_network_genesis_natively_on_the_host() {
        let dir = std::env::temp_dir().join(format!("pocol-mobile-mine-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let home_path = dir.join("home");
        let address = Home::open(&home_path).unwrap().address().unwrap();
        let (profile, chain) = filled_mainnet_profile(&address);
        crate::testnet::prepare(profile.to_string().as_bytes(), &dir.join("net")).unwrap();
        let invitation = dir.join("network.pocol.json");
        launcher::pack(&dir.join("net"), vec!["127.0.0.1:9".parse().unwrap()], vec![], false, &invitation).unwrap();
        let desktop = Invitation::parse(&std::fs::read(&invitation).unwrap()).unwrap().describe();
        let preview = json(unsafe { pocol_mobile_inspect_network(CString::new(invitation.to_str().unwrap()).unwrap().as_ptr()) });
        let imported = ask(pocol_mobile_import, &home_path, &invitation);
        for (label, seen) in [("preview", &preview), ("import", &imported)] {
            for k in ["chainId", "genesisHash", "consensusIdentity", "publicLaunchApproved", "launchApprovalReference", "publicLaunchReady", "launchBlockers",
                      "technicalReadiness", "networkName", "networkEnvironment", "networkScope"] {
                assert_eq!(seen[k], desktop[k], "{label} {k}: the Android engine reports what the desktop launcher reports");
            }
        }
        assert_eq!((desktop["chainId"].as_u64(), desktop["networkEnvironment"].as_str(), desktop["publicLaunchApproved"].as_bool()), (Some(chain), Some("mainnet"), Some(false)));
        assert!(desktop["launchBlockers"].as_array().unwrap().iter().any(|b| b["id"] == "admission-not-booted"), "{desktop}");
        // The engine thread, as the JNI bridge starts it.
        STOP.store(false, Ordering::Relaxed);
        let run_home = home_path.to_str().unwrap().to_owned();
        let engine = std::thread::spawn(move || json(unsafe { pocol_mobile_run(CString::new(run_home).unwrap().as_ptr()) }));
        let status = || json(pocol_mobile_status());
        let command = |c: &str| json(unsafe { pocol_mobile_command(CString::new(c).unwrap().as_ptr()) });
        let wait = |what: &str, done: &dyn Fn(&serde_json::Value) -> bool| {
            let t = Instant::now();
            loop {
                let s = status();
                if done(&s) { return s; }
                assert!(!engine.is_finished(), "the engine stopped while waiting for {what}: {s}");
                assert!(t.elapsed() < Duration::from_secs(240), "{what} within 240 s: {s}");
                std::thread::sleep(Duration::from_millis(200));
            }
        };
        wait("the engine's first status", &|s| s["type"] == "status");
        let accepted = command(r#"{"method":"set_mode","mode":"miner"}"#);
        assert_eq!((&accepted["queued"], &accepted["run"]), (&serde_json::json!(true), &serde_json::json!(run_id())), "C2 A1: {accepted}");
        let mode_id = accepted["id"].as_u64().expect("a request id");
        let moded = wait("the miner role", &|s| s["appMode"] == "miner");
        // C2 A1 on the real engine: the run, an advancing count, and the answer kept under its request id.
        let answered = wait("the set_mode answer by id", &|s| s["responses"].as_array().is_some_and(|r| r.iter().any(|e| e["id"] == mode_id)));
        assert_eq!(answered["run"], run_id());
        assert!(answered["statusSeq"].as_u64().unwrap() >= moded["statusSeq"].as_u64().unwrap() && answered["accepted"].as_u64().unwrap() >= mode_id, "{answered}");
        assert_eq!(command(r#"{"method":"mining","enabled":true}"#)["queued"], true);
        let mined = wait("two blocks mined by the Android engine", &|s| s["miningEnabled"] == true && s["blocksMined"].as_u64().is_some_and(|n| n >= 2));
        assert_eq!((mined["chainId"].as_u64(), mined["address"].as_str(), mined["currency"].as_str(), mined["testCurrency"].as_bool()), (Some(chain), Some(address.as_str()), Some("PCOL"), Some(false)));
        assert_eq!(mined["genesisHash"], desktop["genesisHash"]);
        assert!(mined["height"].as_u64().unwrap() >= 2 && mined["miningActive"] == true, "{mined}");
        pocol_mobile_stop();
        let stopped = engine.join().unwrap();
        // Review C2: once the loop has stopped, nothing is accepted that nothing would run (a withdrawal says so).
        let late = command(r#"{"method":"set_presence","consent":false,"disclosure_version":1}"#);
        assert!(late["error"].as_str().is_some_and(|e| e.contains("stopping")), "{late}");
        STOP.store(false, Ordering::Relaxed);
        assert_eq!(stopped, serde_json::json!({"state":"stopped"}));
        std::fs::remove_dir_all(&dir).unwrap();
    }
    /// A ceremony-filled copy of deploy/mainnet/v3-profile.json on its own chain, for a test in a temp dir only: founder 1
    /// is `address`, the other founders are the public test identities, and the launch second and the hash rate are
    /// throwaway test values, so it is never a launch genesis. Returns the profile and its chain.
    fn filled_mainnet_profile(address: &str) -> (serde_json::Value, u64) {
        let mut profile: serde_json::Value = serde_json::from_str(include_str!("../../../deploy/mainnet/v3-profile.json")).unwrap();
        let chain = profile["chainId"].as_u64().unwrap();
        assert!(pocol_lp4_execution::profile::PUBLIC_NETWORK_CHAINS.contains(&chain), "the mainnet profile's own chain");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        profile["genesisTime"] = serde_json::json!(now);
        profile["hashRate"]["hashesPerSecond"] = serde_json::json!(16);
        for (i, f) in profile["founders"].as_array_mut().unwrap().iter_mut().enumerate() {
            let (id, reward) = if i == 0 { (address.to_owned(), address.to_owned()) } else { let t = crate::testnet::test_founder(i); (format!("{:#x}", t.id), format!("{:#x}", t.reward)) };
            f["id"] = serde_json::json!(id);
            f["reward"] = serde_json::json!(reward);
        }
        (profile, chain)
    }
    /// The caps-test build (validation.md:2065) admits only a simnet profile on a simnet node, so the engine's
    /// network preparation refuses the public network genesis that the normal build mines
    /// (`the_android_engine_mines_a_public_network_genesis_natively_on_the_host`), with the caps-test rule, and writes
    /// no network.
    #[cfg(feature = "caps-test")]
    #[test]
    fn a_caps_test_engine_refuses_the_public_network_genesis() {
        let dir = std::env::temp_dir().join(format!("pocol-mobile-caps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let address = Home::open(&dir.join("home")).unwrap().address().unwrap();
        let (profile, _) = filled_mainnet_profile(&address);
        let e = crate::testnet::prepare(profile.to_string().as_bytes(), &dir.join("net")).unwrap_err();
        assert!(e.contains("ParamGate rejected [caps-test]") && e.contains("admits only a simnet profile on a simnet node"), "{e}");
        assert!(!dir.join("net").exists(), "no network directory is written");
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn network_preview_rejects_missing_input_without_side_effects() {
        unsafe {
            let result = pocol_mobile_inspect_network(std::ptr::null());
            let value: serde_json::Value = serde_json::from_str(CStr::from_ptr(result).to_str().unwrap()).unwrap();
            pocol_mobile_free(result);
            assert_eq!(value["error"], "missing native argument");
        }
    }
}
