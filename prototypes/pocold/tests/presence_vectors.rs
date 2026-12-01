//! Presence vectors (VA-SPEC §8, PR B1): the golden file `tests/data/presence-vectors.json`, made by
//! `tests/presence_vectors.py`, checked against the node's own primitives on every CI platform. These are vector
//! self-checks, not the presence library (B2-B6 implement it against the same file):
//! - every test key, domain prefix, root-set hash and the beacon address;
//! - every recorded signature: its digest from its payload, `hashes::recover_address`, and the RFC 6979 signature
//!   of `txsign::Key` byte for byte (the Python generator and k256 agree);
//! - every signature entry of every configuration, revocation and beacon document, recomputed from the document's
//!   own body under its domain;
//! - challenge, presence and batch digests recomputed from the frames with `rlp`;
//! - the answer-filter classes against `net::group_of`, the X encoding, the assignment scores and order, and the
//!   recommended ticket MACs.
use pocol_lp4_execution::txsign::Key;
use pocold::{hashes, net, rlp};
use revm::primitives::B256;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::IpAddr;

const FILE: &str = include_str!("data/presence-vectors.json");

fn unhex(s: &str) -> Vec<u8> {
    let s = s.strip_prefix("0x").expect("0x prefix");
    assert!(s.len() % 2 == 0 && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)), "lowercase hex: {s}");
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}
fn hex(b: &[u8]) -> String {
    let mut s = String::from("0x");
    for x in b { s.push_str(&format!("{x:02x}")) }
    s
}
fn domain(tag: &str) -> Vec<u8> { [&[0x19u8][..], tag.as_bytes(), &[0x0a]].concat() }
fn h32(b: &[u8]) -> [u8; 32] { b.try_into().expect("32 bytes") }
fn s<'a>(v: &'a Value, k: &str) -> &'a str { v[k].as_str().unwrap_or_else(|| panic!("string {k} in {v}")) }
fn vectors() -> Value { serde_json::from_str(FILE).expect("presence-vectors.json parses") }

struct Keys { by_addr: HashMap<String, [u8; 32]> }
impl Keys {
    fn new(doc: &Value) -> Self {
        let mut by_addr = HashMap::new();
        for k in doc["keys"].as_array().unwrap() {
            let secret = h32(&unhex(s(k, "secret")));
            let key = Key::from_secret(&secret).expect("valid test key");
            assert_eq!(hex(key.address().as_slice()), s(k, "address"), "address of test key {}", s(k, "name"));
            by_addr.insert(s(k, "address").to_string(), secret);
        }
        Keys { by_addr }
    }
    /// The RFC 6979 low-s signature of the node's signer for `addr` over `digest`.
    fn sign(&self, addr: &str, digest: &[u8; 32]) -> Option<Vec<u8>> {
        self.by_addr.get(addr).map(|sec| Key::from_secret(sec).unwrap().sign_hash(&B256::from(*digest)).to_vec())
    }
}

#[test]
fn keys_domains_root_sets_and_beacon_address() {
    let doc = vectors();
    assert_eq!(s(&doc, "schema"), "pocol-presence-vectors-v1");
    Keys::new(&doc);
    let mut seen = std::collections::HashSet::new();
    for d in doc["domains"].as_array().unwrap() {
        assert_eq!(s(d, "prefix"), hex(&domain(s(d, "tag"))));
        assert!(!s(d, "tag").contains('\n'), "a tag never contains 0x0a, so the prefixes are prefix-free");
        assert!(seen.insert(s(d, "prefix").to_string()), "distinct domain {}", s(d, "tag"));
    }
    for t in ["PoCol template", "PoCol winner"] { assert!(seen.contains(&hex(&domain(t))), "consensus tag {t} listed") }
    assert_eq!(hashes::sig_msg_preimage(&[0; 32])[..16], domain("PoCol template")[..], "hashes.rs tags unchanged");
    for r in doc["rootSets"].as_array().unwrap() {
        assert_eq!(hex(&hashes::keccak256(s(r, "canonical").as_bytes())), s(r, "hash"));
    }
    let b = &doc["beacon"];
    assert_eq!(hex(&hashes::keccak256(s(b, "addressPreimage").as_bytes())[12..]), s(b, "address"));
    assert_eq!(unhex(s(b, "prefix")), b"PoCol beacon v1\n");
}

#[test]
fn every_recorded_signature_matches_the_node_signer_and_recovery() {
    let doc = vectors();
    let keys = Keys::new(&doc);
    let sigs = doc["signatures"].as_array().unwrap();
    assert!(sigs.len() >= 100, "signature records: {}", sigs.len());
    for r in sigs {
        let digest = hashes::keccak256(&[domain(s(r, "tag")), unhex(s(r, "payload"))].concat());
        assert_eq!(hex(&digest), s(r, "digest"), "{}", s(r, "name"));
        let sig = unhex(s(r, "sig"));
        assert_eq!(hex(&hashes::recover_address(&digest, &sig).expect("recovers")), s(r, "signer"), "{}", s(r, "name"));
        assert_eq!(keys.sign(s(r, "signer"), &digest).unwrap(), sig, "RFC 6979 bytes of {}", s(r, "name"));
    }
}

/// Every (root, sig) entry of a document, recomputed under `tag`; returns how many recovered to their root.
fn document_entries(keys: &Keys, doc_text: &str, tag: &str, name: &str, must_all_verify: bool) -> usize {
    let Ok(env) = serde_json::from_str::<Value>(doc_text) else { assert!(!must_all_verify, "{name}"); return 0 };
    let (Some(body), Some(entries)) = (env["body"].as_str(), env["signatures"].as_array()) else { return 0 };
    let digest = hashes::keccak256(&[domain(tag), body.as_bytes().to_vec()].concat());
    let mut good = 0;
    for e in entries {
        let (Some(root), Some(sig)) = (e["root"].as_str(), e["sig"].as_str()) else { continue };
        if !sig.starts_with("0x") || sig.len() != 132 { continue }
        let sig = unhex(sig);
        match hashes::recover_address(&digest, &sig) {
            Ok(a) if hex(&a) == root => {
                assert_eq!(keys.sign(root, &digest).expect("a test key"), sig, "RFC 6979 bytes in {name}");
                good += 1;
            }
            _ => assert!(!must_all_verify, "{name}: entry for {root} does not verify"),
        }
    }
    good
}

#[test]
fn every_document_signature_entry_recomputes_from_its_body() {
    let doc = vectors();
    let keys = Keys::new(&doc);
    let mut good = 0;
    for v in doc["configs"].as_array().unwrap() {
        let Some(text) = v["document"].as_str() else { continue };
        good += document_entries(&keys, text, "PoCol observer config v1", s(v, "name"), v["expect"]["ok"] == true);
        if v["expect"]["ok"] == true {
            let body = serde_json::from_str::<Value>(text).unwrap()["body"].as_str().unwrap().to_string();
            assert_eq!(hex(&hashes::keccak256(body.as_bytes())), s(&v["expect"], "bodyHash"), "{}", s(v, "name"));
        }
    }
    for v in doc["revocations"].as_array().unwrap() {
        good += document_entries(&keys, s(v, "document"), "PoCol observer revocation v1", s(v, "name"), v["expect"]["ok"] == true);
    }
    let prefix = unhex(s(&doc["beacon"], "prefix"));
    for v in doc["beacon"]["vectors"].as_array().unwrap() {
        let tag = match s(v, "kind") { "config" => "PoCol observer config v1", "revocation" => "PoCol observer revocation v1", _ => continue };
        let data = unhex(s(v, "calldata"));
        assert_eq!(data[..prefix.len()], prefix[..], "{}", s(v, "name"));
        let text = std::str::from_utf8(&data[prefix.len() + 1..]).unwrap();
        good += document_entries(&keys, text, tag, s(v, "name"), v["expect"]["ok"] == true);
    }
    assert!(good >= 200, "verified document signature entries: {good}");
}

fn frame_items(frame: &[u8]) -> Vec<Vec<u8>> {
    let n = u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize;
    assert_eq!(n, frame.len() - 4, "length prefix");
    let item = rlp::decode(&frame[4..]).expect("strict RLP");
    assert_eq!(rlp::encode(&item), frame[4..].to_vec(), "canonical round trip");
    item.list().expect("a list").iter().map(|i| i.raw.to_vec()).collect()
}
fn rlp_bytes_of(raw: &[u8]) -> Vec<u8> { rlp::decode(raw).unwrap().bytes().unwrap().to_vec() }
fn list_of(raws: &[Vec<u8>]) -> Vec<u8> { let mut o = Vec::new(); rlp::encode_list_payload(&raws.concat(), &mut o); o }

#[test]
fn frames_challenge_presence_and_batch_digests() {
    let doc = vectors();
    for v in doc["frames"]["valid"].as_array().unwrap() { frame_items(&unhex(s(v, "frame"))); }
    let bad = doc["frames"]["invalid"].as_array().unwrap().iter().find(|v| s(v, "name") == "rlp-noncanonical-uint").unwrap();
    assert!(rlp::decode(&unhex(s(bad, "frame"))[4..]).is_err(), "0x8101 is refused by the strict decoder");
    let mut valid_challenge = None;
    for v in doc["challenges"].as_array().unwrap().iter().filter(|v| v["expect"]["ok"] == true) {
        let items = frame_items(&unhex(s(v, "frame")));
        assert_eq!(items.len(), 14);
        let digest = hashes::keccak256(&[domain("PoCol presence challenge v1"), list_of(&items[..13])].concat());
        assert_eq!(hex(&digest), s(&v["expect"], "challengeDigest"), "{}", s(v, "name"));
        let key = rlp_bytes_of(&items[5]);
        assert_eq!(hashes::recover_address(&digest, &rlp_bytes_of(&items[13])).unwrap().to_vec(), key);
        if s(v, "name") == "valid" { valid_challenge = Some(digest) }
    }
    let c = &doc["constants"];
    let (chain, genesis) = (c["chainId"].as_u64().unwrap(), unhex(s(c, "genesisHash")));
    for v in doc["presences"].as_array().unwrap().iter().filter(|v| v["expect"]["ok"] == true) {
        let items = frame_items(&unhex(s(v, "frame")));
        let record = rlp_bytes_of(&items[2]);
        let pre = [domain("PoCol presence v1"), chain.to_be_bytes().to_vec(), genesis.clone(), valid_challenge.unwrap().to_vec(), record.clone()].concat();
        let digest = hashes::keccak256(&pre);
        assert_eq!(hex(&digest), s(&v["expect"], "presenceDigest"));
        assert_eq!(hashes::recover_address(&digest, &rlp_bytes_of(&items[3])).unwrap().to_vec(), record);
    }
    let (mut batches, mut attestations) = (0, 0);
    for v in doc["batches"].as_array().unwrap().iter().filter(|v| v["expect"]["ok"] == true) {
        let raw = unhex(s(v, "batch"));
        let item = rlp::decode(&raw).expect("strict RLP");
        let items: Vec<Vec<u8>> = item.list().unwrap().iter().map(|i| i.raw.to_vec()).collect();
        assert_eq!(items.len(), 9);
        let digest = hashes::keccak256(&[domain("PoCol presence attestation v1"), list_of(&items[..8])].concat());
        assert_eq!(hashes::recover_address(&digest, &rlp_bytes_of(&items[8])).unwrap().to_vec(), rlp_bytes_of(&items[4]), "{}", s(v, "name"));
        batches += 1;
        // Each accepted attestation: the challenge digest from the batch's network and id and the attestation's own
        // fields (its challenge key included), then the miner's presence signature over it.
        let atts = item.list().unwrap()[7].list().unwrap();
        for (a, verdict) in atts.iter().zip(v["expect"]["verdicts"].as_array().unwrap()) {
            if !["located", "not-locatable"].contains(&verdict.as_str().unwrap()) { continue }
            let f: Vec<Vec<u8>> = a.list().unwrap().iter().map(|i| i.raw.to_vec()).collect();
            assert_eq!(f.len(), 13);
            let ch = [vec![0x02], vec![0x01], items[1].clone(), items[2].clone(), items[3].clone(), f[5].clone(), f[4].clone(),
                f[6].clone(), f[7].clone(), f[8].clone(), f[9].clone(), f[10].clone(), f[11].clone()];
            let cdigest = hashes::keccak256(&[domain("PoCol presence challenge v1"), list_of(&ch)].concat());
            let record = rlp_bytes_of(&f[0]);
            let pre = [domain("PoCol presence v1"), chain.to_be_bytes().to_vec(), genesis.clone(), cdigest.to_vec(), record.clone()].concat();
            assert_eq!(hashes::recover_address(&hashes::keccak256(&pre), &rlp_bytes_of(&f[12])).unwrap().to_vec(), record, "{}", s(v, "name"));
            attestations += 1;
        }
    }
    assert!(batches >= 5);
    assert!(attestations >= 6, "verified attestations: {attestations}");
}

fn answer_class(ip: IpAddr) -> &'static str {
    match ip {
        IpAddr::V4(a) => if net::group_of(IpAddr::V4(a)).is_some() { "v4" } else { "v4-not-public" },
        IpAddr::V6(a) => {
            let (o, sg) = (a.octets(), a.segments());
            if sg[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                let v4 = std::net::Ipv4Addr::new(o[12], o[13], o[14], o[15]);
                return if net::group_of(IpAddr::V4(v4)).is_some() { "nat64" } else { "nat64-not-public" };
            }
            if sg[0] & 0xe000 != 0x2000 { return "v6-not-2000::/3" }
            if sg[0] == 0x2002 { return "v6-6to4" }
            if sg[0] == 0x2001 && sg[1] == 0 { return "v6-teredo" }
            if net::group_of(IpAddr::V6(a)).is_some() { "v6" } else { "v6-not-global" }
        }
    }
}

#[test]
fn answer_filter_matches_group_of_and_x_encoding() {
    let doc = vectors();
    for r in doc["addresses"].as_array().unwrap() {
        let ip: IpAddr = s(r, "ip").parse().unwrap();
        assert_eq!(answer_class(ip), s(r, "class"), "{ip}");
        let mut x = match ip { IpAddr::V4(a) => a.to_ipv6_mapped().octets().to_vec(), IpAddr::V6(a) => a.octets().to_vec() };
        x.extend_from_slice(&7470u16.to_be_bytes());
        assert_eq!(hex(&x), s(r, "x"), "X of {ip}");
    }
    for d in doc["dialing"].as_array().unwrap() {
        let mut dial: Vec<String> = Vec::new();
        for a in d["answers"].as_array().unwrap() {
            let ip: IpAddr = a.as_str().unwrap().parse().unwrap();
            if ["v4", "nat64", "v6"].contains(&answer_class(ip)) && !dial.contains(&ip.to_string()) { dial.push(ip.to_string()) }
        }
        dial.truncate(4);
        let want: Vec<String> = d["dial"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
        assert_eq!(dial, want);
    }
}

#[test]
fn assignment_scores_and_order() {
    let doc = vectors();
    for r in doc["assignment"].as_array().unwrap() {
        let record = unhex(s(r, "record"));
        let mut scored: Vec<([u8; 32], String)> = Vec::new();
        for (id, score) in r["scores"].as_object().unwrap() {
            let pre = [b"PoCol presence assignment v1\n".to_vec(), record.clone(), vec![id.len() as u8], id.as_bytes().to_vec()].concat();
            let h = hashes::keccak256(&pre);
            assert_eq!(hex(&h), score.as_str().unwrap(), "{}", s(r, "name"));
            scored.push((h, id.clone()));
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let order: Vec<String> = scored.into_iter().map(|x| x.1).collect();
        let e = &r["expect"];
        let want: Vec<String> = e["sticky"].as_array().unwrap().iter().chain(e["failover"].as_array().unwrap()).map(|x| x.as_str().unwrap().to_string()).collect();
        assert_eq!(order, want, "{}", s(r, "name"));
    }
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    k[..key.len()].copy_from_slice(key);
    let inner = Sha256::digest(&[k.iter().map(|x| x ^ 0x36).collect::<Vec<u8>>(), msg.to_vec()].concat());
    let outer = Sha256::digest(&[k.iter().map(|x| x ^ 0x5c).collect::<Vec<u8>>(), inner.to_vec()].concat());
    outer.into()
}

#[test]
fn recommended_ticket_macs() {
    let doc = vectors();
    for t in doc["tickets"].as_array().unwrap() {
        let secret = unhex(s(t, "observerSecret"));
        let id = s(t, "observerId");
        let base = [domain("PoCol presence ticket v1"), t["chainId"].as_u64().unwrap().to_be_bytes().to_vec(), unhex(s(t, "genesisHash")),
            vec![id.len() as u8], id.as_bytes().to_vec()].concat();
        let (tid, exp) = (unhex(s(t, "ticketId")), t["expiry"].as_u64().unwrap().to_be_bytes().to_vec());
        let a = hmac_sha256(&secret, &[base.clone(), vec![1], tid.clone(), exp.clone()].concat());
        let b = hmac_sha256(&secret, &[base, vec![2], unhex(s(t, "record")), tid.clone(), exp.clone()].concat());
        assert_eq!(hex(&a[..16]), s(t, "macA"));
        assert_eq!(hex(&b[..16]), s(t, "macB"));
        assert_eq!(hex(&[tid, exp, a[..16].to_vec(), b[..16].to_vec()].concat()), s(t, "ticket"));
    }
}
