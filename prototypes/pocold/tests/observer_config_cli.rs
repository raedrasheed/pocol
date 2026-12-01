//! PR B2: the owner tool `pocol-observer-config` and `pocol-sign --tip`, run as binaries. Root keys are the B1 test
//! keys in the 98-byte passphrase backup format: `sign` then `combine` must rebuild the B1 golden documents byte for
//! byte (RFC 6979 signatures). Also the tool's refusals (IP literals without the acknowledgement, devnet accounts,
//! raw digests, existing outputs, wrong passphrases, foreign signers) and that no miner package ships it.
use pocold::keyfile::backup;
use pocold::node::presence::config;
use pocold::node::presence::json::{self, cjson, hex, Json};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const FILE: &str = include_str!("data/presence-vectors.json");
const PASS: &str = "Observer roots: test only 4711";

fn vectors() -> Value {
    serde_json::from_str(FILE).unwrap()
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_else(|| panic!("{k}"))
}

struct Dir(PathBuf);
impl Dir {
    fn new(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("pocol-observer-cli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn p(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_string()
    }
    fn write(&self, name: &str, bytes: &[u8]) -> String {
        std::fs::write(self.0.join(name), bytes).unwrap();
        self.p(name)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(bin: &str, args: &[&str], stdin: &str) -> Output {
    use std::io::Write;
    let mut child = Command::new(bin).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    // A command refused before its prompt may exit before reading stdin: a broken pipe is not a test failure.
    if let Err(e) = child.stdin.take().unwrap().write_all(stdin.as_bytes()) {
        assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe, "{e}");
    }
    child.wait_with_output().unwrap()
}
fn tool(args: &[&str], stdin: &str) -> Output {
    run(env!("CARGO_BIN_EXE_pocol-observer-config"), args, stdin)
}
fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}
#[track_caller]
fn ok(o: &Output) -> String {
    assert!(o.status.success(), "stdout: {}\nstderr: {}", out(o), err(o));
    out(o)
}
#[track_caller]
fn refused(o: &Output, want: &str) {
    assert_eq!(o.status.code(), Some(1), "stdout: {}\nstderr: {}", out(o), err(o));
    assert!(err(o).contains(want), "{want}: {}", err(o));
}

/// Backups of every B1 test key, by name.
fn backups(d: &Dir, doc: &Value) -> std::collections::BTreeMap<String, (String, String)> {
    doc["keys"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|k| s(k, "name").starts_with("root") || s(k, "name") == "attacker")
        .map(|k| {
            let secret: [u8; 32] = json::unhex_exact(s(k, "secret")).unwrap();
            let file = backup::seal(&secret, PASS.as_bytes()).unwrap();
            let path = d.write(&format!("{}.pocol-backup", s(k, "name")), &file);
            (s(k, "address").to_string(), (s(k, "name").to_string(), path))
        })
        .collect()
}

fn named<'a>(doc: &'a Value, group: &str, name: &str) -> &'a Value {
    doc[group].as_array().unwrap().iter().find(|e| e["name"] == name).unwrap()
}

/// `sign` the body with each root that signed `golden`, then `combine`; returns the output path.
fn sign_and_combine(d: &Dir, bk: &std::collections::BTreeMap<String, (String, String)>, golden: &[u8], tag: &str, extra: &[&str]) -> String {
    let (body, sigs) = json::parse_envelope(golden).unwrap();
    let body_path = d.write(&format!("{tag}.body"), &body);
    let mut sig_paths = Vec::new();
    for (root, _) in &sigs {
        let (name, backup) = &bk[&hex(root)];
        let sp = d.p(&format!("{tag}.{name}.sig"));
        let mut args = vec!["sign", "--body", &body_path, "--backup", backup, "--out", &sp];
        args.extend_from_slice(extra);
        let o = tool(&args, &format!("{PASS}\n"));
        let text = ok(&o);
        assert!(text.contains(&format!("Signed by root {}", hex(root))), "{text}");
        sig_paths.push(sp);
    }
    let doc_path = d.p(&format!("{tag}.doc"));
    let mut args = vec!["combine", "--body", &body_path, "--out", &doc_path];
    for sp in &sig_paths {
        args.extend_from_slice(&["--sig", sp]);
    }
    args.extend_from_slice(extra);
    ok(&tool(&args, ""));
    doc_path
}

#[test]
fn sign_and_combine_rebuild_the_golden_configurations_byte_for_byte() {
    let doc = vectors();
    let d = Dir::new("configs");
    let bk = backups(&d, &doc);
    for name in ["valid", "valid-three-signatures", "valid-multi-observer-federation", "valid-rotation-walked", "valid-new-root-epoch"] {
        let e = named(&doc, "configs", name);
        let golden = s(e, "document").as_bytes();
        let (body, _) = json::parse_envelope(golden).unwrap();
        let c = config::parse_body(&body).unwrap();
        let extra: &[&str] = if c.ip_literal_endpoints().is_empty() { &[] } else { &["--allow-ip-literal-endpoints"] };
        let path = sign_and_combine(&d, &bk, golden, name, extra);
        assert_eq!(std::fs::read(&path).unwrap(), golden, "{name}: rebuilt byte for byte");
        // verify against the vector's context (the published anchors).
        let ctx = &e["context"];
        let mut args: Vec<String> = ["verify", "--doc", &path].iter().map(|x| x.to_string()).collect();
        for (k, v) in [("--chain-id", ctx["chainId"].to_string()), ("--genesis-hash", s(ctx, "genesisHash").into()), ("--root-epoch", ctx["rootEpoch"].to_string()),
            ("--threshold", ctx["roots"]["threshold"].to_string()), ("--sequence", ctx["storedSequence"].to_string()), ("--now", ctx["wallClock"].to_string()),
            ("--head-time", ctx["headTime"].to_string())] {
            args.push(k.into());
            args.push(v);
        }
        for r in ctx["roots"]["keys"].as_array().unwrap() {
            args.push("--root".into());
            args.push(r.as_str().unwrap().into());
        }
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let text = ok(&tool(&argv, ""));
        assert!(text.contains(&format!("OK: configuration sequence {}", e["expect"]["sequence"])), "{name}: {text}");
        assert!(text.contains(s(&e["expect"], "bodyHash")), "{name}: {text}");
        // The same file as a replay (stored sequence at its own): refused with the vector code.
        let pos = argv.iter().position(|a| *a == "--sequence").unwrap() + 1;
        let seq = e["expect"]["sequence"].to_string();
        let mut replay = argv.clone();
        replay[pos] = &seq;
        refused(&tool(&replay, ""), "refused: sequence-old");
    }
}

#[test]
fn ip_literal_endpoints_need_the_explicit_acknowledgement() {
    let doc = vectors();
    let d = Dir::new("ip");
    let bk = backups(&d, &doc);
    let golden = s(named(&doc, "configs", "valid"), "document").as_bytes();
    let (body, sigs) = json::parse_envelope(golden).unwrap();
    assert!(!config::parse_body(&body).unwrap().ip_literal_endpoints().is_empty(), "the base lists an IP endpoint");
    let b = d.write("ip.body", &body);
    let (_, backup) = &bk[&hex(&sigs[0].0)];
    let o = tool(&["sign", "--body", &b, "--backup", backup, "--out", &d.p("ip.sig")], &format!("{PASS}\n"));
    refused(&o, "IP-literal endpoints");
    assert!(err(&o).contains("--allow-ip-literal-endpoints"));
    assert!(!Path::new(&d.p("ip.sig")).exists(), "refused before the passphrase: nothing written");
    let o = tool(&["sign", "--body", &b, "--backup", backup, "--out", &d.p("ip.sig"), "--allow-ip-literal-endpoints"], &format!("{PASS}\n"));
    assert!(ok(&o).contains("WARNING: IP-literal endpoints acknowledged"));
    refused(&tool(&["combine", "--body", &b, "--sig", &d.p("ip.sig"), "--out", &d.p("ip.doc")], ""), "IP-literal endpoints");
}

#[test]
fn revocation_notices_and_rotation_statements_are_rebuilt_from_the_tool() {
    let doc = vectors();
    let d = Dir::new("notices");
    let bk = backups(&d, &doc);
    for name in ["valid", "valid-standby"] {
        let e = named(&doc, "revocations", name);
        let golden = s(e, "document").as_bytes();
        let (body, sigs) = json::parse_envelope(golden).unwrap();
        let fields = config::revocation_fields(&json::parse(&body).unwrap()).unwrap();
        let ctx = &e["context"];
        let roots: Vec<String> = ctx["roots"]["keys"].as_array().unwrap().iter().map(|k| k.as_str().unwrap().to_string()).collect();
        let mut args = vec!["revoke-notice".to_string()];
        for (k, v) in [("--chain-id", fields.chain_id.to_string()), ("--genesis-hash", hex(&fields.genesis_hash)), ("--root-epoch", fields.root_epoch.to_string()),
            ("--threshold", ctx["roots"]["threshold"].to_string()), ("--key", hex(&fields.key)), ("--out", d.p(&format!("{name}.nbody")))] {
            args.push(k.into());
            args.push(v);
        }
        for r in roots.iter().rev() {
            args.push("--root".into());
            args.push(r.clone());
        }
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        ok(&tool(&argv, ""));
        assert_eq!(std::fs::read(d.p(&format!("{name}.nbody"))).unwrap(), body, "{name}: notice body");
        let mut sig_paths = Vec::new();
        for (root, _) in &sigs {
            let (n, backup) = &bk[&hex(root)];
            let sp = d.p(&format!("{name}.{n}.nsig"));
            ok(&tool(&["sign", "--body", &d.p(&format!("{name}.nbody")), "--backup", backup, "--out", &sp], &format!("{PASS}\n")));
            sig_paths.push(sp);
        }
        let out_path = d.p(&format!("{name}.notice"));
        let mut c = vec!["combine", "--body", argv[argv.iter().position(|a| *a == "--out").unwrap() + 1], "--out", &out_path, "--threshold", argv[argv.iter().position(|a| *a == "--threshold").unwrap() + 1]];
        for r in &roots {
            c.extend_from_slice(&["--root", r]);
        }
        for sp in &sig_paths {
            c.extend_from_slice(&["--sig", sp]);
        }
        ok(&tool(&c, ""));
        assert_eq!(std::fs::read(&out_path).unwrap(), golden, "{name}: notice rebuilt byte for byte");
        // A notice for a root key is refused by the tool.
        let mut bad = argv.clone();
        let k = bad.iter().position(|a| *a == "--key").unwrap() + 1;
        bad[k] = &roots[0];
        let o = d.p(&format!("{name}.rootkey"));
        let p = bad.iter().position(|a| *a == "--out").unwrap() + 1;
        bad[p] = &o;
        refused(&tool(&bad, ""), "is a root key");
    }
    // A rotation statement: signed and combined with the old set named, it equals the golden statement.
    let e = named(&doc, "configs", "valid-rotation-walked");
    let (body, _) = json::parse_envelope(s(e, "document").as_bytes()).unwrap();
    let v = json::parse(&body).unwrap();
    let stmt = &v.get("rotation").unwrap().arr().unwrap()[0];
    let st_body = d.write("rot.body", &cjson(stmt.get("statement").unwrap()).unwrap());
    let mut c = vec!["combine".to_string(), "--body".into(), st_body.clone(), "--out".into(), d.p("rot.stmt"), "--old-threshold".into(), e["context"]["roots"]["threshold"].to_string()];
    for r in e["context"]["roots"]["keys"].as_array().unwrap() {
        c.push("--old-root".into());
        c.push(r.as_str().unwrap().into());
    }
    for sig in stmt.get("signatures").unwrap().arr().unwrap() {
        let root = sig.get("root").unwrap().str().unwrap();
        let (n, backup) = &bk[root];
        let sp = d.p(&format!("rot.{n}.sig"));
        ok(&tool(&["sign", "--body", &st_body, "--backup", backup, "--out", &sp], &format!("{PASS}\n")));
        c.push("--sig".into());
        c.push(sp);
    }
    let argv: Vec<&str> = c.iter().map(String::as_str).collect();
    ok(&tool(&argv, ""));
    assert_eq!(std::fs::read(d.p("rot.stmt")).unwrap(), cjson(stmt).unwrap(), "rotation statement rebuilt byte for byte");
}

#[test]
fn canonical_digest_and_beacon_outputs() {
    let doc = vectors();
    let d = Dir::new("helpers");
    let golden = s(named(&doc, "configs", "valid"), "document").as_bytes().to_vec();
    let (body, _) = json::parse_envelope(&golden).unwrap();
    // A formatted body (as an editor leaves it) becomes the exact canonical bytes.
    let pretty: Value = serde_json::from_slice(&body).unwrap();
    let p = d.write("pretty.json", format!("{}\n", serde_json::to_string_pretty(&pretty).unwrap()).as_bytes());
    let text = ok(&tool(&["canonical", "--in", &p, "--out", &d.p("canon.body")], ""));
    assert!(text.contains("NOTE: IP-literal endpoints"), "{text}");
    assert_eq!(std::fs::read(d.p("canon.body")).unwrap(), body);
    // The formatted file itself is not a body: sign and digest want the canonical bytes.
    refused(&tool(&["digest", "--body", &p], ""), "Run `pocol-observer-config canonical` first");
    let text = ok(&tool(&["digest", "--body", &d.p("canon.body")], ""));
    assert!(text.contains(&hex(&config::digest(config::TAG_CONFIG, &body))), "{text}");
    assert!(text.contains("Domain: PoCol observer config v1"));
    // Non-ASCII display texts are refused with the pointer to the apps' translated texts.
    let arabic = d.write("arabic.json", "{\"label\":\"\u{645}\u{631}\u{627}\u{642}\u{628}\"}".as_bytes());
    refused(&tool(&["canonical", "--in", &arabic, "--out", &d.p("arabic.body")], ""), "translated disclosure");
    let escaped = d.write("escaped.json", b"{\"label\":\"\\u0645\"}");
    refused(&tool(&["canonical", "--in", &escaped, "--out", &d.p("escaped.body")], ""), "translated disclosure");
    // Beacon calldata, address and gas.
    let dp = d.write("valid.doc", &golden);
    let text = ok(&tool(&["beacon", "--doc", &dp, "--out", &d.p("valid.calldata")], ""));
    let data = config::beacon_calldata(config::KIND_CONFIG, &golden);
    assert_eq!(std::fs::read_to_string(d.p("valid.calldata")).unwrap(), format!("{}\n", hex(&data)));
    assert!(text.contains(&format!("Beacon address (--to): {}", hex(&config::beacon_address()))), "{text}");
    assert!(text.contains(&format!("Intrinsic gas (--gas): {}", config::intrinsic_gas(&data))), "{text}");
    let notice = s(named(&doc, "revocations", "valid"), "document").as_bytes();
    let np = d.write("valid.notice", notice);
    ok(&tool(&["beacon", "--doc", &np, "--out", &d.p("notice.calldata")], ""));
    assert_eq!(std::fs::read_to_string(d.p("notice.calldata")).unwrap(), format!("{}\n", hex(&config::beacon_calldata(config::KIND_REVOCATION, notice))));
}

#[test]
fn the_tool_refuses_unsafe_inputs() {
    let doc = vectors();
    let d = Dir::new("refusals");
    let bk = backups(&d, &doc);
    let golden = s(named(&doc, "configs", "valid-multi-observer-federation"), "document").as_bytes().to_vec();
    let (body, sigs) = json::parse_envelope(&golden).unwrap();
    let ack: &[&str] = if config::parse_body(&body).unwrap().ip_literal_endpoints().is_empty() { &[] } else { &["--allow-ip-literal-endpoints"] };
    let b = d.write("b.body", &body);
    let (_, backup) = &bk[&hex(&sigs[0].0)];
    let sign = |out: &str, extra: &[&str], stdin: &str| {
        let mut a = vec!["sign", "--body", &b, "--out", out];
        a.extend_from_slice(extra);
        a.extend_from_slice(ack);
        tool(&a, stdin)
    };
    // Devnet accounts, plaintext key files and raw digests are not options.
    refused(&sign(&d.p("x.sig"), &["--account", "alice"], ""), "unknown or misplaced option \"--account\"");
    refused(&sign(&d.p("x.sig"), &["--key-file", "k"], ""), "unknown or misplaced option \"--key-file\"");
    refused(&sign(&d.p("x.sig"), &["--backup", backup, "--digest", "0x00"], ""), "unknown or misplaced option \"--digest\"");
    // A wrong passphrase signs nothing.
    refused(&sign(&d.p("x.sig"), &["--backup", backup], "not the passphrase at all\n"), "error:");
    assert!(!Path::new(&d.p("x.sig")).exists());
    // A key outside the configuration's roots signs nothing.
    let (_, attacker) = bk.values().find(|(n, _)| n == "attacker").unwrap();
    refused(&sign(&d.p("x.sig"), &["--backup", attacker], &format!("{PASS}\n")), "is not a root of this configuration");
    assert!(!Path::new(&d.p("x.sig")).exists());
    // An existing output is never replaced (checked before the passphrase is asked for).
    let existing = d.write("exists.sig", b"keep");
    refused(&sign(&existing, &["--backup", backup], ""), "an existing file is never replaced");
    assert_eq!(std::fs::read(&existing).unwrap(), b"keep");
    // A body with a final newline is not the signed bytes.
    let nl = d.write("nl.body", &[&body[..], b"\n"].concat());
    refused(&tool(&[&["sign", "--body", &nl, "--backup", backup, "--out", &d.p("y.sig")][..], ack].concat(), ""), "body-canonical");
    // combine: one signature is below the threshold; a signature over another body is refused.
    ok(&sign(&d.p("one.sig"), &["--backup", backup], &format!("{PASS}\n")));
    refused(&tool(&[&["combine", "--body", &b, "--sig", &d.p("one.sig"), "--out", &d.p("one.doc")][..], ack].concat(), ""), "needs 2");
    let other = d.write("other.body", &json::parse_envelope(s(named(&doc, "configs", "valid-three-signatures"), "document").as_bytes()).unwrap().0);
    refused(&tool(&["combine", "--body", &other, "--sig", &d.p("one.sig"), "--out", &d.p("o.doc"), "--allow-ip-literal-endpoints"], ""), "signs another body");
    refused(&tool(&["combine", "--body", &b, "--sig", &d.p("one.sig"), "--sig", &d.p("one.sig"), "--out", &d.p("dup.doc"), "--allow-ip-literal-endpoints"], ""), "same root");
    // verify reports the code of a refused document.
    let bad = d.write("bad.doc", &golden[..golden.len() - 1]);
    refused(&tool(&["verify", "--doc", &bad, "--chain-id", "1", "--genesis-hash", &hex(&[0; 32]), "--root-epoch", "1", "--root", &hex(&sigs[0].0), "--root", &hex(&[1; 20]), "--threshold", "2"], ""), "refused: envelope");
    // No miner package lists the tool (revision 4 §6.4: not shipped to miners).
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for f in ["deploy/standalone/package.py", "deploy/release/double_build.py"] {
        let text = std::fs::read_to_string(root.join(f)).unwrap();
        assert!(text.contains("'pocol-sign'"), "{f} lists the shipped tools");
        assert!(!text.contains("pocol-observer-config"), "{f} must not ship the owner tool");
    }
}

/// The fields of a signed EIP-1559 envelope 0x02 ‖ rlp([...]).
fn tx_fields(hex_tx: &str) -> Vec<Vec<u8>> {
    let t = hex_tx.trim().strip_prefix("0x").unwrap();
    let raw: Vec<u8> = (0..t.len()).step_by(2).map(|i| u8::from_str_radix(&t[i..i + 2], 16).unwrap()).collect();
    assert_eq!(raw[0], 2);
    match pocold::rlp::decode(&raw[1..]).expect("rlp").kind {
        pocold::rlp::Kind::List(items) => items
            .into_iter()
            .map(|i| match i.kind {
                pocold::rlp::Kind::Bytes(b) => b.to_vec(),
                pocold::rlp::Kind::List(_) => Vec::new(),
            })
            .collect(),
        _ => panic!("list"),
    }
}

#[test]
fn pocol_sign_tip_and_data_file() {
    let sign = env!("CARGO_BIN_EXE_pocol-sign");
    let d = Dir::new("tip");
    let base = ["--chain-id", "1001", "--account", "publisher", "--to", "0x30a63fc1602f32c7f3400d4caa327e03c35cf219", "--gas", "30000"];
    let default = ok(&run(sign, &base, ""));
    assert_eq!(tx_fields(&default)[2], 1_000_000_000u64.to_be_bytes().iter().copied().skip_while(|b| *b == 0).collect::<Vec<_>>(), "1 gwei by default");
    let tipped = ok(&run(sign, &[&base[..], &["--tip", "25000000000"]].concat(), ""));
    let f = tx_fields(&tipped);
    assert_eq!(f[2], 25_000_000_000u64.to_be_bytes().iter().copied().skip_while(|b| *b == 0).collect::<Vec<_>>());
    assert_eq!(f[3], 100_000_000_000u64.to_be_bytes().iter().copied().skip_while(|b| *b == 0).collect::<Vec<_>>(), "max fee unchanged");
    refused(&run(sign, &[&base[..], &["--tip", "100000000001"]].concat(), ""), "--tip is above --max-fee");
    refused(&run(sign, &[&base[..], &["--tip", "-1"]].concat(), ""), "--tip");
    refused(&run(sign, &[&base[..], &["--tip", "1e9"]].concat(), ""), "--tip");
    // --data-file carries the same bytes as --data (a long beacon document does not fit one argument).
    let data = config::beacon_calldata(config::KIND_REVOCATION, b"{}");
    let file = d.write("calldata", format!("{}\n", hex(&data)).as_bytes());
    let a = ok(&run(sign, &[&base[..], &["--data", &hex(&data)]].concat(), ""));
    let b = ok(&run(sign, &[&base[..], &["--data-file", &file]].concat(), ""));
    assert_eq!(a, b);
    assert_eq!(tx_fields(&b)[7], data);
    refused(&run(sign, &[&base[..], &["--data", "0x00", "--data-file", &file]].concat(), ""), "exclude each other");
    // The nonce eth_getTransactionCount reports (hex) is taken as it is; anything unparseable is refused, never 0.
    assert_eq!(tx_fields(&ok(&run(sign, &[&base[..], &["--nonce", "0x3"]].concat(), "")))[1], vec![3]);
    assert_eq!(tx_fields(&ok(&run(sign, &[&base[..], &["--nonce", "3"]].concat(), "")))[1], vec![3]);
    let no_gas = &base[..base.len() - 2];
    for (k, v) in [("--nonce", "three"), ("--nonce", "0x"), ("--gas", "46,552"), ("--count", "-1")] {
        refused(&run(sign, &[no_gas, &[k, v]].concat(), ""), &format!("{k}: a decimal or 0x-hexadecimal integer"));
    }
    // A sign after 0x, and a valueless option (an unset shell variable) are refused, never read as a default.
    refused(&run(sign, &[no_gas, &["--nonce", "0x+5"]].concat(), ""), "--nonce: a decimal or 0x-hexadecimal integer");
    for k in ["--nonce", "--gas", "--count", "--tip"] {
        refused(&run(sign, &[no_gas, &[k]].concat(), ""), &format!("{k} needs a value"));
        refused(&run(sign, &[no_gas, &[k, "--max-fee", "1"]].concat(), ""), &format!("{k} needs a value"));
    }
    // An empty value (a quoted unset variable), a repeated option, empty calldata and --count 0 are refused.
    for (k, v) in [("--nonce", ""), ("--value", ""), ("--max-fee", ""), ("--data", ""), ("--tip", "")] {
        refused(&run(sign, &[no_gas, &[k, v]].concat(), ""), &format!("{k} needs a value"));
    }
    for (k, v) in [("--value", "0x"), ("--value", "1e18"), ("--max-fee", "0x"), ("--max-fee", "-1")] {
        refused(&run(sign, &[no_gas, &[k, v]].concat(), ""), &format!("{k}: an amount of wei"));
    }
    refused(&run(sign, &[no_gas, &["--data", "0x"]].concat(), ""), "--data is empty");
    let empty = d.write("empty-calldata", b"0x\n");
    refused(&run(sign, &[no_gas, &["--data-file", &empty]].concat(), ""), "holds no calldata");
    refused(&run(sign, &[&base[..], &["--tip", "5", "--tip", "7"]].concat(), ""), "--tip is given more than once");
    refused(&run(sign, &[no_gas, &["--nonce", "1", "--nonce", "2"]].concat(), ""), "--nonce is given more than once");
    refused(&run(sign, &[no_gas, &["--count", "0"]].concat(), ""), "--count is at least 1");
    // The key options follow the same rules before keyfile::signer reads them.
    refused(&run(sign, &["--chain-id", "1", "--account", "", "--to", "0x30a63fc1602f32c7f3400d4caa327e03c35cf219"], ""), "--account needs a value");
    refused(&run(sign, &["--chain-id", "1", "--account", "publisher", "--address", "--address"], ""), "--address is given more than once");
    // --value and --max-fee in hexadecimal sign the same transaction as in decimal.
    let dec = ok(&run(sign, &[no_gas, &["--value", "4096", "--max-fee", "2000000000"]].concat(), ""));
    assert_eq!(dec, ok(&run(sign, &[no_gas, &["--value", "0x1000", "--max-fee", "0x77359400"]].concat(), "")));
    // A nonce range that would wrap past 2^64 - 1 is refused; the last valid nonce (2^64 - 2) is signed.
    refused(&run(sign, &[no_gas, &["--nonce", "0xffffffffffffffff", "--count", "2"]].concat(), ""), "the last nonce would pass");
    refused(&run(sign, &[no_gas, &["--nonce", "0xfffffffffffffffe", "--count", "2"]].concat(), ""), "the last nonce would pass");
    assert_eq!(ok(&run(sign, &[no_gas, &["--nonce", "0xfffffffffffffffe"]].concat(), "")).lines().count(), 1);
    refused(&run(sign, &[&base[..], &["--max-fee", "500000000"]].concat(), ""), "the default tip of 1 gwei is above --max-fee");
}

/// The signed envelope of `body` under `tag` by the test keys `secrets`.
fn signed(body: &[u8], tag: &str, secrets: &[[u8; 32]]) -> Vec<u8> {
    use pocol_lp4_execution::txsign::Key;
    let d = config::digest(tag, body);
    let mut sigs: Vec<([u8; 20], [u8; 65])> = secrets
        .iter()
        .map(|sec| {
            let k = Key::from_secret(sec).unwrap();
            (pocold::types::raw_addr(k.address()), k.sign_hash(&revm::primitives::B256::from(d)))
        })
        .collect();
    sigs.sort();
    json::envelope_bytes(body, &sigs)
}

fn secret_of(doc: &Value, addr: &str) -> [u8; 32] {
    let k = doc["keys"].as_array().unwrap().iter().find(|k| s(k, "address") == addr).unwrap();
    json::unhex_exact(s(k, "secret")).unwrap()
}

/// `verify` arguments for a vector context.
fn verify_args(ctx: &Value, doc_path: &str) -> Vec<String> {
    let mut a: Vec<String> = vec!["verify".into(), "--doc".into(), doc_path.into()];
    for (k, v) in [
        ("--chain-id", ctx["chainId"].to_string()),
        ("--genesis-hash", s(ctx, "genesisHash").into()),
        ("--root-epoch", ctx["rootEpoch"].to_string()),
        ("--threshold", ctx["roots"]["threshold"].to_string()),
        ("--sequence", ctx["storedSequence"].to_string()),
        ("--now", ctx["wallClock"].to_string()),
        ("--head-time", ctx["headTime"].to_string()),
    ] {
        a.push(k.into());
        a.push(v);
    }
    for r in ctx["roots"]["keys"].as_array().unwrap() {
        a.extend(["--root".to_string(), r.as_str().unwrap().to_string()]);
    }
    for r in ctx["revoked"].as_array().unwrap() {
        a.extend(["--revoked".to_string(), r.as_str().unwrap().to_string()]);
    }
    a
}

#[test]
fn verify_follows_the_vectors_for_notices_and_beacon_configurations() {
    let doc = vectors();
    let d = Dir::new("verify-vectors");
    let mut checked = (0, 0);
    // Revocation notices (the vectors that need the store's unlisted count are the store's to check).
    for e in doc["revocations"].as_array().unwrap() {
        if e["context"].get("listedKeys").is_some() {
            continue;
        }
        let p = d.write(&format!("{}.notice", s(e, "name")), s(e, "document").as_bytes());
        let mut args = verify_args(&e["context"], &p);
        args.extend(["--kind".to_string(), "revocation".to_string()]);
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let o = tool(&argv, "");
        match e["expect"].get("error") {
            None => assert!(ok(&o).contains(&format!("OK: revocation notice for {}", s(&e["expect"], "key"))), "{}", s(e, "name")),
            Some(code) => refused(&o, &format!("refused: {}", code.as_str().unwrap())),
        }
        checked.0 += 1;
    }
    // Beacon configurations against their baseline, signed as clients hold it (the pre-filter is the reader's).
    let beacon = hex(&config::beacon_address());
    for e in doc["beacon"]["vectors"].as_array().unwrap() {
        let (Some(cd), Some(base)) = (e.get("calldata").and_then(Value::as_str), e["context"].get("adopted").filter(|a| !a.is_null())) else { continue };
        let t = cd.strip_prefix("0x").unwrap();
        let data: Vec<u8> = (0..t.len()).step_by(2).map(|i| u8::from_str_radix(&t[i..i + 2], 16).unwrap()).collect();
        // Skips and decoding refusals belong to the reader (decode_beacon, the pre-filter), not to `verify`.
        let decoding = matches!(e["expect"].get("error").and_then(Value::as_str), Some("beacon-to" | "beacon-prefix" | "beacon-kind"));
        let skip = e["expect"].get("skip").is_some() || decoding;
        if skip || s(e, "to") != beacon || !data.starts_with(config::BEACON_PREFIX) || data.get(config::BEACON_PREFIX.len()) != Some(&config::KIND_CONFIG) {
            continue;
        }
        let ctx = &e["context"];
        let body = cjson(&json::parse(serde_json::to_string(base).unwrap().as_bytes()).unwrap()).unwrap();
        let roots: Vec<&str> = ctx["roots"]["keys"].as_array().unwrap().iter().map(|k| k.as_str().unwrap()).collect();
        let secrets: Vec<[u8; 32]> = roots.iter().take(ctx["roots"]["threshold"].as_u64().unwrap() as usize).map(|r| secret_of(&doc, r)).collect();
        let bp = d.write(&format!("{}.baseline", s(e, "name")), &signed(&body, config::TAG_CONFIG, &secrets));
        let dp = d.write(&format!("{}.doc", s(e, "name")), &data[config::BEACON_PREFIX.len() + 1..]);
        let mut args = verify_args(ctx, &dp);
        args.extend(["--beacon-baseline".to_string(), bp.clone()]);
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let o = tool(&argv, "");
        match e["expect"].get("error") {
            None => assert!(ok(&o).contains("passes the beacon's non-expansion rules"), "{}", s(e, "name")),
            Some(code) => refused(&o, &format!("refused: {}", code.as_str().unwrap())),
        }
        checked.1 += 1;
        // A baseline that is not signed by the given roots is refused, not trusted.
        let unsigned = d.write(&format!("{}.unsigned", s(e, "name")), &json::envelope_bytes(&body, &[]));
        let mut bad = args.clone();
        *bad.last_mut().unwrap() = unsigned;
        let argv: Vec<&str> = bad.iter().map(String::as_str).collect();
        refused(&tool(&argv, ""), "--beacon-baseline is not a configuration");
    }
    assert!(checked.0 >= 10 && checked.1 >= 15, "{checked:?}");
}

/// `body` with field `k` set to `v`, canonical.
fn with_field(body: &[u8], k: &str, v: Json) -> Vec<u8> {
    let Json::Obj(mut m) = json::parse(body).unwrap() else { panic!("object") };
    m.insert(k.into(), v);
    cjson(&Json::Obj(m)).unwrap()
}

fn key_named(doc: &Value, name: &str) -> (String, [u8; 32]) {
    let k = doc["keys"].as_array().unwrap().iter().find(|k| s(k, "name") == name).unwrap();
    (s(k, "address").to_string(), json::unhex_exact(s(k, "secret")).unwrap())
}

#[test]
fn verify_checks_the_beacon_baseline_it_is_given() {
    let doc = vectors();
    let d = Dir::new("verify-baseline");
    // The baseline carries a rotation (root-c out, root-d in) and is verified under the rotated set.
    let e = named(&doc, "configs", "valid-rotation-walked");
    let ctx = &e["context"];
    let (body, _) = json::parse_envelope(s(e, "document").as_bytes()).unwrap();
    let base = d.write("walked.baseline", s(e, "document").as_bytes());
    let (a, b, dd) = (key_named(&doc, "root-a"), key_named(&doc, "root-b"), key_named(&doc, "root-d"));
    let next = d.write("next.doc", &signed(&with_field(&body, "sequence", Json::Int(12)), config::TAG_CONFIG, &[a.1, b.1]));
    let args = |doc_path: &str, baseline: &str, sequence: Option<&str>| {
        let mut v: Vec<String> = ["verify", "--doc", doc_path, "--beacon-baseline", baseline, "--threshold", "2", "--now"].iter().map(|x| x.to_string()).collect();
        v.push(ctx["wallClock"].to_string());
        v.extend(["--chain-id".into(), ctx["chainId"].to_string(), "--genesis-hash".into(), s(ctx, "genesisHash").into(), "--root-epoch".into(), ctx["rootEpoch"].to_string()]);
        for r in [&a.0, &b.0, &dd.0] {
            v.extend(["--root".to_string(), r.clone()]);
        }
        if let Some(q) = sequence {
            v.extend(["--sequence".to_string(), q.to_string()]);
        }
        v
    };
    let run = |v: Vec<String>| tool(&v.iter().map(String::as_str).collect::<Vec<_>>(), "");
    assert!(ok(&run(args(&next, &base, Some("11")))).contains("passes the beacon's non-expansion rules"));
    // The node skips a document at or below its stored sequence, so the tool needs that sequence: the baseline's own
    // (clients that adopted it) or 0 (clients that hold it as their compiled default), nothing else.
    assert!(ok(&run(args(&next, &base, Some("0")))).contains("passes the beacon's non-expansion rules"));
    for wrong in [None, Some("12"), Some("3")] {
        refused(&run(args(&next, &base, wrong)), "--beacon-baseline needs --sequence 11");
    }
    refused(&run(args(&base, &base, Some("11"))), "refused: sequence-old");
    // Baselines of another network or epoch, or signed by keys outside the set, are refused, not trusted.
    let foreign = [
        ("chain", with_field(&body, "chainId", Json::Int(ctx["chainId"].as_u64().unwrap() + 1)), vec![a.1, b.1]),
        ("epoch", with_field(&body, "rootEpoch", Json::Int(ctx["rootEpoch"].as_u64().unwrap() + 1)), vec![a.1, b.1]),
        ("outsiders", body.clone(), vec![key_named(&doc, "attacker").1, key_named(&doc, "root-x").1]),
        ("one-root", body.clone(), vec![a.1]),
    ];
    for (name, fb, secrets) in foreign {
        let fp = d.write(&format!("{name}.baseline"), &signed(&fb, config::TAG_CONFIG, &secrets));
        refused(&run(args(&next, &fp, Some("11"))), "--beacon-baseline is not a configuration of this network and epoch");
    }
}

#[test]
fn combine_refuses_short_or_foreign_signature_sets() {
    let doc = vectors();
    let d = Dir::new("combine-refusals");
    let bk = backups(&d, &doc);
    let sign = |body: &str, root: &str, out: &str| {
        let (_, backup) = bk.values().find(|(n, _)| n == root).unwrap();
        ok(&tool(&["sign", "--body", body, "--backup", backup, "--out", out], &format!("{PASS}\n")));
    };
    // A rotation statement: one old root alone, and an outsider, are refused.
    let e = named(&doc, "configs", "valid-rotation-walked");
    let (body, _) = json::parse_envelope(s(e, "document").as_bytes()).unwrap();
    let v = json::parse(&body).unwrap();
    let stmt = &v.get("rotation").unwrap().arr().unwrap()[0];
    let st_body = d.write("rot.body", &cjson(stmt.get("statement").unwrap()).unwrap());
    let old: Vec<String> = e["context"]["roots"]["keys"].as_array().unwrap().iter().map(|k| k.as_str().unwrap().into()).collect();
    let signer = |addr: &str| bk[addr].0.clone();
    let first = signer(stmt.get("signatures").unwrap().arr().unwrap()[0].get("root").unwrap().str().unwrap());
    sign(&st_body, &first, &d.p("rot.1.sig"));
    sign(&st_body, "attacker", &d.p("rot.x.sig"));
    let combine = |sigs: &[&str], out: &str| {
        let mut a = vec!["combine".to_string(), "--body".into(), st_body.clone(), "--out".into(), d.p(out), "--old-threshold".into(), "2".into()];
        for r in &old {
            a.extend(["--old-root".to_string(), r.clone()]);
        }
        for sp in sigs {
            a.extend(["--sig".to_string(), d.p(sp)]);
        }
        let argv: Vec<String> = a;
        tool(&argv.iter().map(String::as_str).collect::<Vec<_>>(), "")
    };
    refused(&combine(&["rot.1.sig"], "rot.short"), "of the old set's threshold 2 signed");
    refused(&combine(&["rot.1.sig", "rot.x.sig"], "rot.outsider"), "neither the old nor the new root set");
    // One key that leaves (root-c) and one that joins (root-d): one old signature, below the old set's threshold.
    let new_keys: Vec<&str> = stmt.get("statement").unwrap().get("newRoots").unwrap().get("keys").unwrap().arr().unwrap().iter().map(|k| k.str().unwrap()).collect();
    let leaving = old.iter().find(|k| !new_keys.contains(&k.as_str())).unwrap();
    let joining = *new_keys.iter().find(|k| !old.contains(&k.to_string())).unwrap();
    sign(&st_body, &signer(leaving), &d.p("rot.c.sig"));
    sign(&st_body, &signer(joining), &d.p("rot.d.sig"));
    refused(&combine(&["rot.c.sig", "rot.d.sig"], "rot.cd"), "1 of the old set's threshold 2 signed");
    assert!(!Path::new(&d.p("rot.cd")).exists());
    // One key that stays and the one that leaves: the old set's threshold is met, the new set's is not.
    let staying = old.iter().find(|k| new_keys.contains(&k.as_str())).unwrap();
    sign(&st_body, &signer(staying), &d.p("rot.s.sig"));
    refused(&combine(&["rot.s.sig", "rot.c.sig"], "rot.sc"), "1 of the new set's threshold 2 signed");
    assert!(!Path::new(&d.p("rot.sc")).exists());
    // A notice combined with a root set that is not the one it names.
    let n = named(&doc, "revocations", "valid");
    let (nbody, nsigs) = json::parse_envelope(s(n, "document").as_bytes()).unwrap();
    let nb = d.write("n.body", &nbody);
    sign(&nb, &signer(&hex(&nsigs[0].0)), &d.p("n.1.sig"));
    sign(&nb, &signer(&hex(&nsigs[1].0)), &d.p("n.2.sig"));
    let o = tool(&["combine", "--body", &nb, "--sig", &d.p("n.1.sig"), "--sig", &d.p("n.2.sig"), "--out", &d.p("n.doc"), "--root", &old[0], "--root", &old[1], "--threshold", "2"], "");
    refused(&o, "do not hash to the notice's rootSetHash");
    assert!(!Path::new(&d.p("n.doc")).exists());
}

#[cfg(unix)]
#[test]
fn outputs_never_follow_a_symlink() {
    let d = Dir::new("symlink");
    let target = d.p("target-that-must-not-appear");
    let link = d.p("link.body");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let o = tool(&["revoke-notice", "--chain-id", "1001", "--genesis-hash", &hex(&[1; 32]), "--root-epoch", "1",
        "--root", &hex(&[1; 20]), "--root", &hex(&[2; 20]), "--threshold", "2", "--key", &hex(&[3; 20]), "--out", &link], "");
    refused(&o, "an existing file is never replaced");
    assert!(!Path::new(&target).exists());
}
