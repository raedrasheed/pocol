//! PR B5: the observer's wire layer (`pocold::node::observer::wire`) against B1's golden vectors
//! (`tests/data/presence-vectors.json`, VA-SPEC §8.16): every frame (valid ones encoded byte for byte and decoded back,
//! invalid ones refused with their code), the Hello X rule, every Challenge as a miner checks it, every Presence as
//! the observer checks it, every batch with its verdicts as the aggregator checks it, and the recommended ticket.
use pocold::node::observer::wire::{self, Challenge, Msg};
use pocold::node::presence::config::{Observer, Tier};
use serde_json::Value;
use std::collections::HashSet;

const FILE: &str = include_str!("data/presence-vectors.json");

fn doc() -> Value {
    serde_json::from_str(FILE).unwrap()
}
fn unhex(s: &str) -> Vec<u8> {
    let s = s.strip_prefix("0x").unwrap();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}
fn hex(b: &[u8]) -> String {
    format!("0x{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>())
}
fn arr<const N: usize>(v: &Value) -> [u8; N] {
    unhex(v.as_str().unwrap()).try_into().unwrap()
}
fn u(v: &Value) -> u64 {
    v.as_u64().unwrap()
}

fn observer(v: &Value) -> Observer {
    Observer {
        id: v["id"].as_str().unwrap().into(),
        operator: v["operator"].as_str().unwrap().into(),
        label: v["label"].as_str().unwrap().into(),
        tier: if v["tier"] == "trusted" { Tier::Trusted } else { Tier::Federated },
        keys: v["keys"].as_array().unwrap().iter().map(arr::<20>).collect(),
        endpoints: v["endpoints"].as_array().unwrap().iter().map(|e| e.as_str().unwrap().to_string()).collect(),
        active_from: u(&v["activeFrom"]),
        not_after: u(&v["notAfter"]),
        revoked: v["revoked"].as_bool().unwrap(),
    }
}

fn challenge(m: &Value) -> Challenge {
    Challenge {
        chain_id: u(&m["chainId"]),
        genesis_hash: arr(&m["genesisHash"]),
        observer_id: m["observerId"].as_str().unwrap().into(),
        key: arr(&m["key"]),
        config_sequence: u(&m["configSequence"]),
        anchor_hash: arr(&m["anchorHash"]),
        anchor_time: u(&m["anchorTime"]),
        not_after: u(&m["notAfter"]),
        c_nonce: arr(&m["cNonce"]),
        x: arr(&m["x"]),
        s_nonce: arr(&m["sNonce"]),
        sig: arr(&m["sig"]),
    }
}

fn message(m: &Value) -> Msg {
    match u(&m["type"]) {
        1 => Msg::Hello { c_nonce: arr(&m["cNonce"]), x: arr(&m["x"]), ticket: unhex(m["ticket"].as_str().unwrap()) },
        2 => Msg::Challenge(Box::new(challenge(m))),
        3 => Msg::Presence { record: arr(&m["record"]), sig: arr(&m["sig"]) },
        4 => Msg::Result { status: u(&m["status"]), retry_after: u(&m["retryAfter"]), ticket: unhex(m["ticket"].as_str().unwrap()) },
        5 => Msg::GetConfig { from_root_set_hash: arr(&m["fromRootSetHash"]), have_sequence: u(&m["haveSequence"]) },
        _ => Msg::Config { kind: u(&m["kind"]), document: unhex(m["document"].as_str().unwrap()) },
    }
}

fn expect_of(v: &Value) -> Vec<u64> {
    v["expect"].as_array().unwrap().iter().map(u).collect()
}

#[test]
fn every_frame_vector() {
    let d = doc();
    for v in d["frames"]["valid"].as_array().unwrap() {
        let name = v["name"].as_str().unwrap();
        let frame = unhex(v["frame"].as_str().unwrap());
        let m = message(&v["message"]);
        assert_eq!(wire::encode(&m), frame, "{name}: encoded byte for byte");
        assert_eq!(wire::decode(&frame, &expect_of(v)).unwrap_or_else(|e| panic!("{name}: {e}")), m, "{name}");
    }
    for v in d["frames"]["invalid"].as_array().unwrap() {
        let name = v["name"].as_str().unwrap();
        let frame = unhex(v["frame"].as_str().unwrap());
        assert_eq!(wire::decode(&frame, &expect_of(v)).err(), Some(v["result"]["error"].as_str().unwrap()), "{name}");
    }
}

#[test]
fn every_hello_vector() {
    for v in doc()["hellos"].as_array().unwrap() {
        let name = v["name"].as_str().unwrap();
        let Msg::Hello { x, .. } = wire::decode(&unhex(v["frame"].as_str().unwrap()), &[wire::MSG_HELLO]).unwrap() else { panic!("{name}") };
        let local: Vec<[u8; 18]> = v["context"]["localS"].as_array().unwrap().iter().map(arr::<18>).collect();
        let got = if local.contains(&x) { None } else { Some("x-not-local") };
        assert_eq!(got, v["expect"]["error"].as_str(), "{name}");
    }
}

#[test]
fn every_challenge_vector_as_a_miner_checks_it() {
    for v in doc()["challenges"].as_array().unwrap() {
        let name = v["name"].as_str().unwrap();
        let ctx = &v["context"];
        let c = challenge(&v["message"]);
        let entry = observer(&ctx["entry"]);
        let revoked: Vec<[u8; 20]> = ctx["revoked"].as_array().unwrap().iter().map(arr::<20>).collect();
        let is_revoked = |k: &[u8; 20]| revoked.contains(k);
        let mc = wire::MinerContext {
            chain_id: u(&ctx["chainId"]),
            genesis_hash: arr(&ctx["genesisHash"]),
            entry: &entry,
            revoked: &is_revoked,
            now: u(&ctx["now"]),
            c_nonce: arr(&ctx["cNonce"]),
            x: arr(&ctx["x"]),
            // The vectors' configFetchOnly cases are the expired-file fetch path: both allowances.
            accept_standby: ctx["configFetchOnly"].as_bool().unwrap_or(false),
            skip_window: ctx["configFetchOnly"].as_bool().unwrap_or(false),
        };
        match (wire::miner_check_challenge(&c, &mc), v["expect"]["error"].as_str()) {
            (Ok(d), None) => assert_eq!(hex(&d), v["expect"]["challengeDigest"].as_str().unwrap(), "{name}"),
            (Err(e), Some(want)) => assert_eq!(e, want, "{name}"),
            (got, want) => panic!("{name}: {got:?} vs {want:?}"),
        }
        // The frame round-trips.
        if let Some(f) = v["frame"].as_str() {
            assert_eq!(wire::encode(&Msg::Challenge(Box::new(c.clone()))), unhex(f), "{name}");
        }
    }
}

#[test]
fn every_presence_vector_as_the_observer_checks_it() {
    for v in doc()["presences"].as_array().unwrap() {
        let name = v["name"].as_str().unwrap();
        let ctx = &v["context"];
        let c = challenge(&ctx["challenge"]);
        let used: Vec<[u8; 32]> = ctx["usedSNonces"].as_array().unwrap().iter().map(arr::<32>).collect();
        let eligible: Vec<[u8; 20]> = ctx["eligibleRecords"].as_array().unwrap().iter().map(arr::<20>).collect();
        let r = wire::observer_check_presence(
            &c,
            &arr(&v["message"]["record"]),
            &arr(&v["message"]["sig"]),
            u(&ctx["challengeSentAt"]),
            u(&ctx["receivedAt"]),
            &|s| used.contains(s),
            &|r| eligible.contains(r),
        );
        match (r, v["expect"]["error"].as_str()) {
            (Ok(d), None) => assert_eq!(hex(&d), v["expect"]["presenceDigest"].as_str().unwrap(), "{name}"),
            (Err(e), Some(want)) => assert_eq!(e, want, "{name}"),
            (got, want) => panic!("{name}: {got:?} vs {want:?}"),
        }
    }
}

#[test]
fn every_batch_vector_as_the_aggregator_checks_it() {
    let mut checked = 0;
    for v in doc()["batches"].as_array().unwrap() {
        let name = v["name"].as_str().unwrap();
        let ctx = &v["context"];
        let raw = match v["batch"].as_str() {
            Some(b) => unhex(b),
            // A constructed oversized input: `repeatHex` repeated `count` times.
            None => unhex(&format!("0x{}", v["construct"]["repeatHex"].as_str().unwrap())).repeat(u(&v["construct"]["count"]) as usize),
        };
        let observers: Vec<Observer> = ctx["observers"].as_array().unwrap().iter().map(observer).collect();
        let revoked: Vec<[u8; 20]> = ctx["revoked"].as_array().map(|a| a.iter().map(arr::<20>).collect()).unwrap_or_default();
        let anchors: Vec<([u8; 32], u64)> = ctx["canonicalAnchors"].as_object().unwrap().iter().map(|(k, t)| (unhex(k).try_into().unwrap(), u(t))).collect();
        let accepted: HashSet<[u8; 32]> = ctx["acceptedSNonces"].as_array().map(|a| a.iter().map(arr::<32>).collect()).unwrap_or_default();
        // The aggregator's last accepted batchSeq for this batch's observer and key (D3: supplied by it).
        let last = wire::decode_batch(&raw).ok().and_then(|b| ctx["lastBatchSeq"][format!("{}/{}", b.observer_id, hex(&b.key))].as_u64());
        let bc = wire::BatchContext {
            chain_id: u(&ctx["chainId"]),
            genesis_hash: arr(&ctx["genesisHash"]),
            observers: &observers,
            revoked: &|k| revoked.contains(k),
            min_release: ctx["minRelease"].as_str().unwrap(),
            now: u(&ctx["now"]),
            fresh_sec: u(&ctx["freshSec"]),
            anchor: &|h| anchors.iter().find(|(a, _)| a == h).map(|(_, t)| *t),
            last_batch_seq: last,
            accepted: &|s| accepted.contains(s),
        };
        match (wire::verify_batch(&raw, &bc), v["expect"]["error"].as_str()) {
            (Ok((b, verdicts)), None) => {
                let want: Vec<&str> = v["expect"]["verdicts"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
                assert_eq!(verdicts, want, "{name}");
                assert_eq!(b.encode(), raw, "{name}: canonical round trip");
            }
            (Err(e), Some(want)) => assert_eq!(e, want, "{name}"),
            (got, want) => panic!("{name}: {:?} vs {want:?}", got.map(|x| x.1)),
        }
        checked += 1;
    }
    assert!(checked >= 35);
}

#[test]
fn the_recommended_ticket_vector() {
    for t in doc()["tickets"].as_array().unwrap() {
        let (a, b) = wire::ticket_macs(
            &arr(&t["observerSecret"]),
            u(&t["chainId"]),
            &arr(&t["genesisHash"]),
            t["observerId"].as_str().unwrap(),
            &arr(&t["record"]),
            &arr(&t["ticketId"]),
            u(&t["expiry"]),
        );
        assert_eq!((hex(&a), hex(&b)), (t["macA"].as_str().unwrap().to_string(), t["macB"].as_str().unwrap().to_string()));
        let ticket = unhex(t["ticket"].as_str().unwrap());
        let (id, exp, ma, mb) = wire::ticket_parts(&ticket).unwrap();
        assert_eq!((id, exp, ma, mb), (arr(&t["ticketId"]), u(&t["expiry"]), a, b));
    }
    // RFC 4231 test case 2 for the HMAC itself.
    assert_eq!(hex(&wire::hmac_sha256(b"Jefe", b"what do ya want for nothing?")), "0x5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
}
