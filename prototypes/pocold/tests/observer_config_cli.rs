//! PR B2: the owner tool `pocol-observer-config` and `pocol-sign --tip`, run as binaries. Root keys are the B1 test
//! keys in the 98-byte passphrase backup format: `sign` then `combine` must rebuild the B1 golden documents byte for
//! byte (RFC 6979 signatures). Also the tool's refusals (IP literals without the acknowledgement, devnet accounts,
//! raw digests, existing outputs, wrong passphrases, foreign signers) and that no miner package ships it.
use pocold::keyfile::backup;
use pocold::node::presence::config;
use pocold::node::presence::json::{self, cjson, hex};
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
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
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
}
