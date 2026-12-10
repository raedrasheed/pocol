//! Network convergence hardening (B3): a valid lighter branch delivered tip-first through the orphan pool while
//! the node's side_max (2 on a single-host devnet, `pocold::SIDE_MAX`) side states are held by heavier side
//! branches. Mainnet E2E (e2e_devnet.py section 4c, job 147737989934) saw node f store none of a relayed
//! lighter branch within 60 s; development/reports/NETWORK-CONVERGENCE-INVESTIGATION-2026-12-09.md has the evidence.
//!
//! The release of orphans is synchronous (`import_with` → `take_orphans` → `import_with`), and each released
//! block is inserted and then settled (`Chain::settle`) BEFORE its own orphan children are taken: a lighter side
//! block ranks below the heavier side states, so its state is pruned at once, and its child then needs a deep
//! TrieRebuild charged to the unsolicited bucket (REBUILD_BURST tokens). A branch longer than the burst loses
//! its tip as `Reject::Evicted`, and every rebuild re-executes the branch from its fork point.
#[path="support/members.rs"] mod members_sweep;
use std::collections::HashMap;
use pocold::{chain::{Chain,Reject,Spec},types::*,hashes};
use pocol_lp4_execution::{devnet::{self,DevnetConfig},txsign::Key};
use revm::primitives::{Address,B256};

struct Net{chain:Chain,keys:HashMap<Address,Key>}
impl Drop for Net{fn drop(&mut self){crate::members_sweep::sweep_on_drop(&self.chain);}}
fn cfg()->DevnetConfig{let mut c=DevnetConfig::new(777910,1_700_000_000,&["a","b","c"]);c.hash_rate=1024;c.d_att=73;c.tau=40;c.c=8;c}
fn admitted()->Spec{members_sweep::oracle();let d=devnet::build(&cfg()).unwrap();Spec::new(d.admit(&pocold::single_host_local()).unwrap_or_else(|e|panic!("{e}")).0)}
fn net()->Net{
    let d=devnet::build(&cfg()).unwrap();let mut keys=HashMap::new();
    for m in &d.miners{keys.insert(m.id,Key::from_secret(&m.key.secret()).unwrap());}
    Net{chain:Chain::new(admitted()),keys}
}
mod lp1hdr{pub use pocold::header::Header;}
fn try_seal(n:&Net,mut h:lp1hdr::Header,body:Body,attempt:u32)->Option<Block>{
    let p=n.chain.full_entry(&h.parent_hash).unwrap();let ctx=n.chain.child_ctx(&p,attempt).unwrap();
    let tid=template_id(&h.ut_raw);let mut shares=vec![];let mut found=None;
    'ranges:for r in ctx.assignment.ranges(){
        if !n.keys.contains_key(&addr(&r.id())){continue}
        let mut x=r.start();
        while x<r.end_exclusive(){let ph=pow_hash(&tid,x as u64);if le_target(&ph,&ctx.t_share){if le_target(&ph,&ctx.target){found=Some(x as u64);break 'ranges}shares.push(x as u64);}x+=1;}
    }
    let x=found?;let owner=addr(&ctx.assignment.owner(x).unwrap());
    h.nonce=x;shares.truncate(256);h.shares=shares;reseal(&mut h);
    h.winner_sig=n.keys[&owner].sign_hash(&B256::from(hashes::win_msg(&tid,x,&share_root(&h))));reseal(&mut h);
    Some(Block{header:h,body})
}
fn fallback(n:&Net,parent:[u8;32],a:u32)->Block{let p=n.chain.full_entry(&parent).unwrap();
    for a in a..a+16{let (h,_,_)=n.chain.build_fallback(&p,a).unwrap();if let Some(b)=try_seal(n,h,Body::default(),a){return b}}panic!("no fallback solution")}
fn signed(n:&Net,parent:[u8;32],ts_offset:u64)->Block{
    let p=n.chain.full_entry(&parent).unwrap();let ctx=n.chain.child_ctx(&p,0).unwrap();
    for off in ts_offset..u64::from(n.chain.spec.cp().D_att){let (h,_,_)=n.chain.build_signed(&p,&n.keys[&ctx.proposer],ctx.window.lower()+off,Body::default(),vec![]).unwrap();
        if let Some(b)=try_seal(n,h,Body::default(),0){return b}}panic!("no signed solution")
}
fn import(n:&mut Net,b:&Block){let (e,_)=n.chain.validate(b,None,0).unwrap_or_else(|e|panic!("h={} {e:?}",b.header.h));n.chain.insert(e);}
/// `len` blocks from `parent` (the first one signed, so it differs from the canonical fallback child), imported
/// into the mirror `m` (which keeps every state: no retain).
fn branch(m:&mut Net,parent:[u8;32],len:usize)->Vec<Block>{
    let mut out=vec![];let mut p=parent;
    for i in 0..len{let b=if i==0{signed(m,p,0)}else{fallback(m,p,0)};import(m,&b);p=b.hash();out.push(b);}out
}
/// A node, optionally with a P2P listener and an RPC port (the responsiveness measurement runs its own event loop).
fn node_on(tag:&str,listen:Option<std::net::SocketAddr>,rpc:Option<std::net::SocketAddr>)->(pocold::node::Node,std::path::PathBuf){
    use pocold::node::{Config,Node};
    let dir=std::env::temp_dir().join(format!("pocold-orphan-{tag}-{}",std::process::id()));let _=std::fs::remove_dir_all(&dir);
    let mut n=Node::open(Config{dir:dir.clone(),name:tag.into(),miner:None,listen,peers:vec![],rpc,stop_at:None,log:false,limits:Default::default()},admitted()).unwrap();
    n.import_clock=Some(1_700_000_000_000);(n,dir)
}

/// The fixture: a canonical chain of CANON fallbacks; two heavier side branches (forked near the head, so their
/// tips outweigh every block of the lighter branch) holding the side_max side states; a short LOW side branch
/// forked near genesis (its tip outweighs no lighter block: the stand-in for a sync session's protected state in the
/// tests that protect it, which check it is lighter than every block delivered); and the lighter branch `light` of `len` blocks forked at height `fork` (within K_hist = 32
/// of the head, as in section 4c). The mirror `m` holds every block with its state, for building more blocks.
const CANON:usize=40;
/// The low branch forks here: its blocks (heights 13 and 14) stay within the K_hist = 32 trie window of the head (a
/// side state below it is pruned whatever its protection), and below every block of a lighter branch forked at 20.
const LOW_FORK:usize=12;
struct Fixture{m:Net,canon:Vec<Block>,sides:Vec<Vec<Block>>,low:Vec<Block>,light:Vec<Block>}
fn fixture(fork:usize,len:usize)->Fixture{
    let mut m=net();let mut canon=vec![];
    for _ in 0..CANON{let h=m.chain.head;let b=fallback(&m,h,0);import(&mut m,&b);canon.push(b);}
    let at=|i:usize|canon[i-1].hash();
    let sides=vec![branch(&mut m,at(CANON-3),2),branch(&mut m,at(CANON-4),3)];
    let low=branch(&mut m,at(LOW_FORK),2);
    let light=branch(&mut m,at(fork),len);
    // Preconditions, checked here (not assumed): the canonical head outweighs both side tips, and each side tip
    // outweighs every block of the lighter branch (so settle ranks them below the side states). The tests that protect
    // the low tip also check that every block they deliver outweighs it (not true of every fixture: a branch forked at
    // 10 starts below it).
    let w=|b:&Block|m.chain.blocks[&b.hash()].total_work;
    let head_w=w(canon.last().unwrap());let lightest_side=sides.iter().map(|s|w(s.last().unwrap())).min().unwrap();
    assert!(sides.iter().all(|s|w(s.last().unwrap())<head_w),"positive control: the side branches stay side branches");
    assert!(light.iter().all(|b|w(b)<lightest_side),"positive control: every lighter block ranks below both side states");
    Fixture{m,canon,sides,low,light}
}
/// The node holds the canonical chain, the low branch and both side branches, side_max side states (the two side
/// tips), and a full unsolicited rebuild bucket. Loading rebuilds the low branch's deep fork point (2 tokens) with the
/// bucket's clock held still; the bucket is then full again, as on any node REBUILD_BURST seconds later, so every
/// delivery and its control start from the same state whatever the wall clock did (the controls compare tokens).
fn loaded(tag:&str,f:&Fixture)->(pocold::node::Node,std::path::PathBuf){
    let (n,dir)=load_protected(tag,f,&[]);
    for s in &f.sides{assert!(!n.chain.blocks[&s.last().unwrap().hash()].pruned,"a side tip keeps its state");}
    (n,dir)
}
/// As `loaded`, with `protect` (blocks of the low branch or a side branch) protected before they are imported, as a
/// sync session protects the blocks it fetches: they keep their states from their import on.
fn load_protected(tag:&str,f:&Fixture,protect:&[[u8;32]])->(pocold::node::Node,std::path::PathBuf){load_on(tag,f,protect,None,None)}
fn load_on(tag:&str,f:&Fixture,protect:&[[u8;32]],listen:Option<std::net::SocketAddr>,rpc:Option<std::net::SocketAddr>)->(pocold::node::Node,std::path::PathBuf){
    let (mut n,dir)=node_on(tag,listen,rpc);n.rebuild_clock=Some(pocold::node::now_ms());
    // Each protected block is protected just before its own import (retain keeps only stored blocks protected), so it
    // is protected at its import's settle, as a session's block is.
    for b in f.canon.iter().chain(f.low.iter()).chain(f.sides.iter().flatten()){
        if protect.contains(&b.hash()){n.chain.protect.insert(b.hash());}
        n.import(b.clone(),None).unwrap_or_else(|e|panic!("h={} {e:?}",b.header.h));}
    assert_eq!(n.chain.head,f.canon.last().unwrap().hash());
    let (side,with_state)=n.chain.side_counts();
    assert_eq!((side,with_state),(7,pocold::SIDE_MAX as usize),"positive control: side_max side states held");
    n.rebuild_tokens=pocold::node::REBUILD_BURST;
    (n,dir)
}
/// Control: the unsolicited tokens `first` costs on its own (its parent is a canonical block 20 or 30 deep whose
/// state the node rebuilds; the original code charged it too). The branch's own blocks must cost nothing beyond it.
fn first_block_cost(tag:&str,f:&Fixture,first:&Block)->u32{
    let (mut n,dir)=loaded(tag,f);n.rebuild_clock=Some(pocold::node::now_ms());
    n.import(first.clone(),None).expect("the first block's parent is canonical");
    let spent=pocold::node::REBUILD_BURST-n.rebuild_tokens;drop(n);let _=std::fs::remove_dir_all(&dir);spent
}
/// The heavier side tips that still hold a state.
fn side_tips_with_state(n:&pocold::node::Node,f:&Fixture)->usize{f.sides.iter().filter(|s|!n.chain.blocks[&s.last().unwrap().hash()].pruned).count()}
#[derive(Debug)]
#[allow(dead_code)]
struct Outcome{stored:usize,tip_stored:bool,missing:Vec<u64>,rebuilds:u64,tokens_left:u32,invalid:usize,orphans:(usize,usize,usize),ms:u128,side_states:usize,dropped:Vec<(u64,String)>}
/// Delivers `blocks` (the branch's first block first in the slice) tip-first: each block is an orphan until its
/// parent arrives, as from a relaying peer that answers GetBlock walking back; `extra` orphans (junk siblings) are
/// queued after them. The unsolicited bucket's clock is held still: no token comes back during delivery.
fn deliver_with(n:&mut pocold::node::Node,blocks:&[Block],extra:&[Block])->Outcome{
    n.rebuild_clock=Some(pocold::node::now_ms());
    let rb=n.chain.rebuilds;let t=std::time::Instant::now();
    for b in blocks.iter().skip(1).rev().chain(extra.iter()){assert_eq!(n.import(b.clone(),None),Err(Reject::UnknownParent),"h={}: an orphan until its parent arrives",b.header.h);}
    assert_eq!(n.orphan_stats().1,blocks.len()-1+extra.len(),"every block but the first waits in the orphan pool");
    n.import(blocks[0].clone(),None).expect("the first block's parent is held");
    let ms=t.elapsed().as_millis();
    let missing:Vec<u64>=blocks.iter().filter(|b|!n.chain.blocks.contains_key(&b.hash())).map(|b|b.header.h).collect();
    let tip_stored=n.chain.blocks.contains_key(&blocks.last().unwrap().hash());
    let (orphans,invalid,side_states,rebuilds,tokens_left)=(n.orphan_stats(),blocks.iter().filter(|b|n.chain.invalid.contains_key(&b.hash())).count(),n.chain.side_counts().1,n.chain.rebuilds-rb,n.rebuild_tokens);
    // Why each missing block is missing (diagnostics only, after every count above): not invalid, and re-offered with
    // the clock still held, the answer is the budget's (Evicted) or a parent that never came (UnknownParent).
    let lost:Vec<&Block>=blocks.iter().filter(|b|!n.chain.blocks.contains_key(&b.hash())).collect();
    let mut dropped=vec![];
    for b in lost{let r=n.import(b.clone(),None);dropped.push((b.header.h,format!("{r:?}")));}
    Outcome{stored:blocks.len()-missing.len(),tip_stored,missing,rebuilds,tokens_left,invalid,orphans,ms,side_states,dropped}
}
fn deliver(n:&mut pocold::node::Node,blocks:&[Block])->Outcome{deliver_with(n,blocks,&[])}
fn stored_whole(tag:&str,fork:usize,len:usize){
    use pocold::node::REBUILD_BURST;
    let f=fixture(fork,len);let cost=first_block_cost(&format!("{tag}-control"),&f,&f.light[0]);
    let (mut n,dir)=loaded(tag,&f);
    let o=deliver(&mut n,&f.light);
    eprintln!("B3 {tag} (fork {fork}, {len} blocks; the first block alone costs {cost} token(s)): {o:?}");
    assert_eq!(o.invalid,0,"no block of a valid branch is marked invalid");
    assert!(o.stored==f.light.len()&&o.tip_stored,"FAIL-ON-ORIGINAL: {}/{} stored (missing heights {:?}), {} blocks re-executed, {} of {REBUILD_BURST} tokens left, dropped {:?}",
        o.stored,f.light.len(),o.missing,o.rebuilds,o.tokens_left,o.dropped);
    assert_eq!(o.orphans,(0,0,0),"the orphan pool is empty after the release");
    assert_eq!(o.rebuilds,0,"a branch whose parents were just validated re-executes none of its blocks");
    assert_eq!(REBUILD_BURST-o.tokens_left,cost,"the branch's own blocks cost no unsolicited token beyond its first block's");
    // One pin at a time displaces at most one heavier side state.
    assert!(side_tips_with_state(&n,&f)>=f.sides.len()-1,"at most one heavier side state displaced: {} of {} kept",side_tips_with_state(&n,&f),f.sides.len());
    // Nothing the release pinned outlives it: the protected set is a sync session's alone.
    assert!(n.chain.protect.is_empty(),"temporary protection released: {} left",n.chain.protect.len());
    drop(n);let _=std::fs::remove_dir_all(&dir);
}

/// B3 regression: a 10-block valid lighter branch (section 4c relayed 9-10) delivered tip-first under side-state
/// retention pressure is stored whole, without spending the unsolicited rebuild budget on its own blocks.
/// FAIL-ON-ORIGINAL (main adc74c60, this fixture): 9/10 stored, the tip (30) dropped as Evicted with the budget spent;
/// 36 blocks re-executed (1+2+...+8: each rebuild replays the branch so far).
#[test] fn b3_a_lighter_branch_released_from_the_orphan_pool_is_stored_whole(){stored_whole("b3-10",20,10)}
/// The same for a branch three times the burst (25 blocks, fork 30 deep: within K_hist).
#[test] fn b3_a_long_lighter_branch_is_stored_whole(){stored_whole("b3-25",10,25)}

/// Two branches from one released parent (the orphan pool holds a fork). Both branches are stored, nothing stays
/// protected, and the release costs at most one charged rebuild (of the shared parent p, one block re-executed) beyond
/// the first block's own cost: every block of both branches but the second branch's first costs nothing. With the one
/// moving pin, p's pin passes to the first branch's block as soon as that block has children waiting, so the second
/// branch's first block draws exactly that one rebuild (a design that kept p's state would draw none).
#[test] fn b3_two_branches_from_one_orphan_parent_are_both_stored(){
    use pocold::node::REBUILD_BURST;
    let mut f=fixture(20,1);let cost=first_block_cost("b3-fork-control",&f,&f.light[0]);
    let p=f.light[0].hash();let a=branch(&mut f.m,p,3);
    let b={let mut out=vec![];let mut q=p;for i in 0..3{let x=if i==0{fallback(&f.m,q,1)}else{fallback(&f.m,q,0)};import(&mut f.m,&x);q=x.hash();out.push(x);}out};
    assert_ne!(a[0].hash(),b[0].hash());
    let (mut n,dir)=loaded("b3-fork",&f);n.rebuild_clock=Some(pocold::node::now_ms());let rb=n.chain.rebuilds;
    for x in a.iter().rev().chain(b.iter().rev()){assert_eq!(n.import(x.clone(),None),Err(Reject::UnknownParent));}
    n.import(f.light[0].clone(),None).unwrap();
    let all:Vec<&Block>=a.iter().chain(b.iter()).collect();
    let stored=all.iter().filter(|x|n.chain.blocks.contains_key(&x.hash())).count();
    let (spent,rebuilt)=(REBUILD_BURST-n.rebuild_tokens,n.chain.rebuilds-rb);
    eprintln!("B3 fork: {stored}/6 stored, {rebuilt} re-executed, {spent} token(s) spent (first block alone {cost}), side states {}",n.chain.side_counts().1);
    assert_eq!(stored,6,"both branches stored");
    assert!(spent<=cost+1&&rebuilt<=1&&spent.saturating_sub(cost)==rebuilt as u32,"at most one rebuild (of the shared parent) beyond the first block's cost: {spent} tokens, {rebuilt} re-executed");
    assert_eq!(n.orphan_stats(),(0,0,0));assert!(n.chain.protect.is_empty());
    drop(n);let _=std::fs::remove_dir_all(&dir);
}

/// A PoW-valid child of `p` that is invalid only with the parent's state: a validly signed template by a member
/// that is not Draw(h,0) (item 12). The signer is the lowest other address (deterministic).
fn post_gate_invalid(m:&Net,p:[u8;32])->Block{
    let e=m.chain.full_entry(&p).unwrap();let ctx=m.chain.child_ctx(&e,0).unwrap();let other=*m.keys.keys().filter(|k|**k!=ctx.proposer).min().unwrap();
    for off in 0..u64::from(m.chain.spec.cp().D_att){
        let (mut h,_,_)=m.chain.build_signed(&e,&m.keys[&ctx.proposer],ctx.window.lower()+off,Body::default(),vec![]).unwrap();
        h.proposer=other.to_vec();reseal(&mut h);h.sig=m.keys[&other].sign_hash(&B256::from(hashes::sig_msg(&template_id(&h.ut_raw)))).to_vec();reseal(&mut h);
        if let Some(b)=try_seal(m,h,Body::default(),0){return b}
    }
    panic!("no solution")
}
/// A block that names `parent` and fails every check once its parent is known (the PoW and signatures are for
/// the original header): junk a flooding peer makes for free (an unknown parent is answered before any PoW check).
fn junk_child(b:&Block,parent:[u8;32])->Block{let mut h=b.header.clone();h.parent_hash=parent;reseal(&mut h);Block{header:h,body:b.body.clone()}}

/// Malformed branches: a valid prefix l0..l3, then a block invalid with its parent's state under l3, with junk
/// children under it; and under each of l0..l2 a second, PoW-valid child that is invalid only with its parent's state
/// (it must read the state) plus a free junk child. The valid prefix is stored; every invalid block gets its verdict
/// (none is dropped unjudged by the budget beyond what the bucket allows); the junk is refused or stays an orphan
/// within the pool's bounds; nothing stays protected; at most one rebuild per invalid sibling is charged.
#[test] fn b3_a_malformed_branch_releases_every_pin(){
    use pocold::node::REBUILD_BURST;
    let f=fixture(20,4);let cost=first_block_cost("b3-bad-control",&f,&f.light[0]);
    let bad=post_gate_invalid(&f.m,f.light[3].hash());
    let under:Vec<Block>=(0..3).map(|i|junk_child(&f.light[i],bad.hash())).collect();
    let costly:Vec<Block>=(0..3).map(|i|post_gate_invalid(&f.m,f.light[i].hash())).collect();
    let junk:Vec<Block>=(1..4).map(|i|junk_child(&f.canon[i],f.light[i-1].hash())).collect();
    let (mut n,dir)=loaded("b3-bad",&f);n.rebuild_clock=Some(pocold::node::now_ms());let rb=n.chain.rebuilds;
    for x in under.iter().chain([&bad]).chain(f.light[1..].iter().rev()).chain(costly.iter()).chain(junk.iter()){assert_eq!(n.import(x.clone(),None),Err(Reject::UnknownParent));}
    n.import(f.light[0].clone(),None).unwrap();
    let spent=REBUILD_BURST-n.rebuild_tokens;
    let verdicts=costly.iter().chain([&bad]).filter(|x|matches!(n.chain.invalid.get(&x.hash()),Some(s) if s.starts_with("12 proposer"))).count();
    eprintln!("B3 malformed: valid {}/4 stored, {verdicts}/4 invalid blocks judged, orphans {:?}, {} re-executed, {spent} token(s) (first block alone {cost})",
        f.light.iter().filter(|x|n.chain.blocks.contains_key(&x.hash())).count(),n.orphan_stats(),n.chain.rebuilds-rb);
    assert!(f.light.iter().all(|x|n.chain.blocks.contains_key(&x.hash())),"the valid prefix is stored");
    assert_eq!(verdicts,4,"every PoW-valid invalid block has its verdict");
    assert!(junk.iter().chain(costly.iter()).chain([&bad]).all(|x|!n.chain.blocks.contains_key(&x.hash())),"no invalid or junk block stored");
    assert_eq!(n.orphan_stats().0,1,"only the junk under the invalid block waits (its parent never arrives)");
    assert_eq!(n.orphan_stats().1,under.len());
    assert!(spent<=cost+costly.len() as u32,"at most one rebuild per state-reading invalid sibling: {spent}");
    // Review round 2: the shape where pins could stack (parents with several waiting children). One pin at a time
    // displaces at most one heavier side state (round 1's stacked pins displaced both).
    assert!(side_tips_with_state(&n,&f)>=f.sides.len()-1,"at most one heavier side state displaced: {} of {} kept",side_tips_with_state(&n,&f),f.sides.len());
    assert!(n.chain.protect.is_empty(),"every pin released");
    drop(n);let _=std::fs::remove_dir_all(&dir);
}

/// An orphan flood: ORPHAN_PARENTS_MAX unknown parents with ORPHANS_PER_PARENT junk children each (the pool full,
/// checked), then the valid lighter branch tip-first. The pool's bounds hold throughout, the branch (whose blocks push
/// the oldest flood parents out) is stored whole, the flood costs no rebuild, and nothing stays protected.
#[test] fn b3_an_orphan_flood_neither_pins_nor_blocks_a_valid_branch(){
    use pocold::node::{ORPHAN_PARENTS_MAX,ORPHANS_PER_PARENT,ORPHAN_BYTES_MAX,REBUILD_BURST};
    let f=fixture(20,10);let cost=first_block_cost("b3-flood-control",&f,&f.light[0]);
    let (mut n,dir)=loaded("b3-flood",&f);n.rebuild_clock=Some(pocold::node::now_ms());let rb=n.chain.rebuilds;
    for p in 0..ORPHAN_PARENTS_MAX{for k in 0..ORPHANS_PER_PARENT{
        let mut parent=[0u8;32];parent[..8].copy_from_slice(&(p as u64).to_be_bytes());parent[31]=0xee;
        assert_eq!(n.import(junk_child(&f.canon[k],parent),None),Err(Reject::UnknownParent));}}
    let (parents,count,bytes)=n.orphan_stats();
    assert_eq!((parents,count),(ORPHAN_PARENTS_MAX,ORPHAN_PARENTS_MAX*ORPHANS_PER_PARENT),"positive control: the flood fills the pool");
    assert!(bytes<=ORPHAN_BYTES_MAX);
    for b in f.light.iter().skip(1).rev(){assert_eq!(n.import(b.clone(),None),Err(Reject::UnknownParent));}
    let (p2,c2,b2)=n.orphan_stats();assert!(p2<=ORPHAN_PARENTS_MAX&&c2<=ORPHAN_PARENTS_MAX*ORPHANS_PER_PARENT&&b2<=ORPHAN_BYTES_MAX,"bounds hold: {:?}",(p2,c2,b2));
    n.import(f.light[0].clone(),None).unwrap();
    let stored=f.light.iter().filter(|x|n.chain.blocks.contains_key(&x.hash())).count();let spent=REBUILD_BURST-n.rebuild_tokens;
    eprintln!("B3 flood: pool {:?} after the flood, branch {stored}/10 stored, {} re-executed, {spent} token(s) (first block alone {cost})",(parents,count,bytes),n.chain.rebuilds-rb);
    assert_eq!(stored,f.light.len(),"the valid branch is stored whole after the flood");
    assert_eq!(spent,cost);assert_eq!(n.chain.rebuilds-rb,0);assert!(n.chain.protect.is_empty());
    let (parents,count,bytes)=n.orphan_stats();
    assert!(parents<=ORPHAN_PARENTS_MAX&&count<=ORPHAN_PARENTS_MAX*ORPHANS_PER_PARENT&&bytes<=ORPHAN_BYTES_MAX);
    drop(n);let _=std::fs::remove_dir_all(&dir);
}

/// Legitimate heavier-branch synchronization through the same path: a heavier branch delivered tip-first is adopted
/// (its blocks are side blocks, pinned in turn, until it overtakes the head), with no block re-executed and no token
/// beyond its first block's, and nothing stays protected. FAIL-ON-ORIGINAL: its blocks re-executed (see the report).
#[test] fn b3_a_heavier_branch_delivered_tip_first_is_adopted(){
    use pocold::node::REBUILD_BURST;
    let mut f=fixture(20,1);
    let fork=f.canon[CANON-6].hash();let heavy=branch(&mut f.m,fork,9);
    assert!(f.m.chain.blocks[&heavy.last().unwrap().hash()].total_work>f.m.chain.blocks[&f.canon.last().unwrap().hash()].total_work,"positive control: heavier");
    let cost=first_block_cost("b3-heavy-control",&f,&heavy[0]);
    let (mut n,dir)=loaded("b3-heavy",&f);
    let o=deliver(&mut n,&heavy);
    eprintln!("B3 heavier (first block alone {cost}): {o:?}");
    assert_eq!(n.chain.head,heavy.last().unwrap().hash(),"the heavier branch is adopted");
    assert_eq!(o.stored,heavy.len());assert_eq!(o.orphans,(0,0,0));
    assert_eq!(o.rebuilds,0,"no block of the adopted branch re-executed");assert_eq!(REBUILD_BURST-o.tokens_left,cost);
    assert!(n.chain.protect.is_empty());
    drop(n);let _=std::fs::remove_dir_all(&dir);
}

/// Review round 1 (2026-12-10): the release never prunes a sync session's protected state. Every block of the
/// lighter branch gets a free junk sibling queued AFTER its real child, the shape that kept a parent pinned while its
/// first child's subtree was released: with several pins at once, settle ranked them (all outweighing the protected
/// low tip) above it and pruned it. `protected` side states (the low tip, then also a heavier side tip) stand for a
/// session's branch. With one protected state the single pin still fits (1 + 1 <= side_max): the branch is stored
/// whole and the protected state keeps its state. With side_max protected states no pin is taken: the protected
/// states keep theirs, and the branch is left to the budget-bounded path, as before the correction.
fn session_states_kept(tag:&str,with_side:bool){
    use pocold::node::REBUILD_BURST;
    let f=fixture(20,10);let cost=first_block_cost(&format!("{tag}-control"),&f,&f.light[0]);
    let w=|b:&Block|f.m.chain.blocks[&b.hash()].total_work;
    assert!(f.light.iter().all(|b|w(b)>w(f.low.last().unwrap())),"positive control: every lighter block outweighs the low tip");
    // One protected state per session tip (its lower blocks unprotected, so they hold none).
    let mut protected=vec![f.low.last().unwrap().hash()];if with_side{protected.push(f.sides[0].last().unwrap().hash());}
    let (mut n,dir)=load_protected(tag,&f,&protected);
    let branch_blocks=protected.clone();
    for h in &protected{assert!(!n.chain.blocks[h].pruned,"positive control: a protected tip holds its state");}
    let branch_blocks:std::collections::HashSet<[u8;32]>=branch_blocks.into_iter().collect();
    assert_eq!(n.chain.protect,branch_blocks,"positive control: the session's blocks are protected");
    let junk:Vec<Block>=(0..f.light.len()-1).map(|i|junk_child(&f.canon[i],f.light[i].hash())).collect();
    let o=deliver_with(&mut n,&f.light,&junk);
    eprintln!("B3 {tag} ({} protected; first block alone {cost}): {o:?}",protected.len());
    for h in &protected{assert!(!n.chain.blocks[h].pruned,"FAIL-ON-ROUND-1: a protected (session) state was pruned by the release");}
    assert_eq!(n.chain.protect,branch_blocks,"the protected set is the session's alone afterwards");
    if with_side{
        // No pin: each released block's state goes to settle as before the correction, so its child draws a charged
        // deep rebuild (the budget-bounded path). A pin would have kept the states: no block re-executed.
        assert!(o.rebuilds>0&&REBUILD_BURST-o.tokens_left>cost,"no pin with side_max protected states: the budget-bounded path ({} re-executed, {} tokens)",o.rebuilds,REBUILD_BURST-o.tokens_left);
    }else{
        assert!(o.stored==f.light.len()&&o.tip_stored,"one protected state leaves room for the pin: {}/{} stored",o.stored,f.light.len());
        assert_eq!((o.rebuilds,REBUILD_BURST-o.tokens_left),(0,cost));
    }
    drop(n);let _=std::fs::remove_dir_all(&dir);
}
#[test] fn b3_junk_siblings_cannot_prune_a_protected_state(){session_states_kept("b3-session-1",false)}
#[test] fn b3_no_pin_when_protected_states_fill_side_max(){session_states_kept("b3-session-2",true)}

/// Measurement (run explicitly, single-threaded, on the original and the corrected code; printed, not
/// asserted): blocks stored, blocks re-executed by deep rebuilds, unsolicited tokens spent, release time, and the
/// process's peak resident memory during the delivery (Linux: VmHWM after resetting it through clear_refs; the
/// figure is process-wide, so the test must run alone: `-- --ignored --exact b3_measure`).
#[test] #[ignore] fn b3_measure(){
    fn hwm()->u64{std::fs::read_to_string("/proc/self/status").ok().and_then(|s|s.lines().find(|l|l.starts_with("VmHWM:")).and_then(|l|l.split_whitespace().nth(1)?.parse().ok())).unwrap_or(0)}
    fn rss()->u64{std::fs::read_to_string("/proc/self/status").ok().and_then(|s|s.lines().find(|l|l.starts_with("VmRSS:")).and_then(|l|l.split_whitespace().nth(1)?.parse().ok())).unwrap_or(0)}
    for (fork,len) in [(20usize,10usize),(10,25)]{
        let f=fixture(fork,len);let (mut n,dir)=loaded(&format!("b3-measure-{len}"),&f);
        let _=std::fs::write("/proc/self/clear_refs","5");let base=rss();
        let o=deliver(&mut n,&f.light);let peak=hwm();
        println!("MEASURE len={len} fork={fork}: stored {}/{len} tip={} re-executed={} tokens_spent={} release_ms={} rss_before_kib={base} peak_kib={peak} peak_over_kib={}",
            o.stored,o.tip_stored,o.rebuilds,pocold::node::REBUILD_BURST-o.tokens_left,o.ms,peak.saturating_sub(base));
        drop(n);let _=std::fs::remove_dir_all(&dir);
    }
}

/// Responsiveness during a release (run explicitly, single-threaded, on the original and the corrected code; printed,
/// not asserted beyond the branch's storage). The node runs its own event loop (`start_network` and `run` in a thread)
/// with a P2P listener and an RPC port. A raw peer sends the lighter branch tip-first over P2P (Hello, then the
/// blocks), the last frame being the branch's first block, which starts the release; meanwhile another thread asks
/// the RPC port without pause, alternating `eth_blockNumber` (a light-lane method) and `pocol_status` (a node-thread
/// one). The node answers both on its single event thread between events. What this measures is that RPC latency;
/// a wallet (which reads and submits over RPC) and the mining template (refreshed by the same thread on a new head;
/// the hashing threads run on) are not measured here, and what they would wait is only inferred from the code.
/// Reported per phase (idle before, the release, idle after): requests, p50, p99 and the maximum latency, and how many
/// blocks were stored. Branches of 10 and 25 blocks; the 64-parent bound of the orphan pool is not measured.
#[test] #[ignore] fn b3_release_responsiveness(){
    use std::io::{Read,Write};
    use std::sync::{Arc,Mutex,atomic::{AtomicBool,AtomicU8,Ordering}};
    fn free()->std::net::SocketAddr{std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap()}
    fn rpc(port:u16,method:&str)->Option<serde_json::Value>{
        let mut s=std::net::TcpStream::connect(("127.0.0.1",port)).ok()?;s.set_read_timeout(Some(std::time::Duration::from_secs(30))).ok()?;
        let body=format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":[]}}"#);
        write!(s,"POST / HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).ok()?;
        let mut o=String::new();s.read_to_string(&mut o).ok()?;serde_json::from_str::<serde_json::Value>(o.split("\r\n\r\n").nth(1)?).ok()
    }
    fn stats(mut v:Vec<f64>)->String{if v.is_empty(){return "no requests".into()}v.sort_by(|a,b|a.partial_cmp(b).unwrap());
        let q=|p:f64|v[((v.len() as f64-1.0)*p).round() as usize];format!("{} requests, p50 {:.2} ms, p99 {:.2} ms, max {:.2} ms",v.len(),q(0.5),q(0.99),v[v.len()-1])}
    for (fork,len) in [(20usize,10usize),(10,25)]{
        let f=fixture(fork,len);
        let (listen,rpc_at)=(free(),free());
        let (mut n,dir)=load_on(&format!("b3-resp-{len}"),&f,&[],Some(listen),Some(rpc_at));
        let (chain_id,genesis,compat)=(n.chain.spec.chain_id(),n.chain.spec.genesis_hash(),n.consensus.id);
        n.start_network().unwrap();
        let stop=Arc::new(AtomicBool::new(false));
        let node_thread={let stop=stop.clone();std::thread::spawn(move||{n.run_controlled(|_|stop.load(Ordering::SeqCst));drop(n);})};
        let port=rpc_at.port();
        while rpc(port,"eth_blockNumber").is_none(){std::thread::sleep(std::time::Duration::from_millis(20));}
        // The RPC poller: phase 0 idle before, 1 the release, 2 idle after.
        let phase=Arc::new(AtomicU8::new(0));let lat:Arc<Mutex<[Vec<f64>;3]>>=Arc::new(Mutex::new([vec![],vec![],vec![]]));let done=Arc::new(AtomicBool::new(false));
        let poller={let (phase,lat,done)=(phase.clone(),lat.clone(),done.clone());std::thread::spawn(move||{let mut i=0u64;while !done.load(Ordering::SeqCst){
            let p=phase.load(Ordering::SeqCst) as usize;let t=std::time::Instant::now();let ok=rpc(port,if i%2==0{"eth_blockNumber"}else{"pocol_status"}).is_some();i+=1;
            if ok{lat.lock().unwrap()[p].push(t.elapsed().as_secs_f64()*1000.0);}}})};
        std::thread::sleep(std::time::Duration::from_secs(2));
        // The raw peer: Hello (genesis head, no work: the node starts no session with it), then the blocks.
        let mut s=std::net::TcpStream::connect(listen).unwrap();
        let frame=|s:&mut std::net::TcpStream,m:pocold::net::Msg|{let b=m.encode();s.write_all(&(b.len() as u32).to_be_bytes()).unwrap();s.write_all(&b).unwrap();};
        frame(&mut s,pocold::net::Msg::Hello{chain_id,genesis,head:genesis,height:0,work:[0;32],node:"b3-peer".into(),protocol:pocold::identity::PROTOCOL_VERSION,compatibility:compat,listen_port:0,nonce:0});
        {let mut r=s.try_clone().unwrap();std::thread::spawn(move||{let _=std::io::copy(&mut r,&mut std::io::sink());});}
        let block=|b:&Block|pocold::net::Msg::Block{header:b.header.encoded.clone(),body:b.body.encode()};
        for b in f.light.iter().skip(1).rev(){frame(&mut s,block(b));}
        std::thread::sleep(std::time::Duration::from_millis(500));
        phase.store(1,Ordering::SeqCst);let t0=std::time::Instant::now();
        frame(&mut s,block(&f.light[0]));
        // The release is over once the node answers RPC again after taking the first block; wait for the branch (or 10 s).
        let has=|b:&Block|{let h=format!("0x{}",b.hash().iter().map(|x|format!("{x:02x}")).collect::<String>());
            let mut st=std::net::TcpStream::connect(("127.0.0.1",port)).unwrap();let body=format!(r#"{{"jsonrpc":"2.0","id":1,"method":"eth_getBlockByHash","params":["{h}",false]}}"#);
            write!(st,"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();let mut o=String::new();st.read_to_string(&mut o).unwrap();!o.contains("\"result\":null")};
        while t0.elapsed()<std::time::Duration::from_secs(10)&&!has(&f.light[0]){std::thread::sleep(std::time::Duration::from_millis(1));}
        let first_seen=t0.elapsed().as_secs_f64()*1000.0;
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let stored=f.light.iter().filter(|b|has(b)).count();
        phase.store(2,Ordering::SeqCst);std::thread::sleep(std::time::Duration::from_secs(2));
        done.store(true,Ordering::SeqCst);poller.join().unwrap();stop.store(true,Ordering::SeqCst);drop(s);
        let l=lat.lock().unwrap();
        println!("RESPONSIVENESS len={len} fork={fork}: stored {stored}/{len}; the branch's first block answered over RPC {first_seen:.0} ms after its frame; RPC latency idle before: {}; from the first block's frame for 1.5 s after: {}; idle after: {}",
            stats(l[0].clone()),stats(l[1].clone()),stats(l[2].clone()));
        node_thread.join().unwrap();let _=std::fs::remove_dir_all(&dir);
    }
}

