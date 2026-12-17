//! Network convergence hardening (B3), PR #139 review item 4: wallet command and mining responsiveness of a real
//! `pocol wallet` process (the shipped binary, run as a child process, its JSON command pipe on stdin/stdout) while an
//! orphan cascade runs on its in-process node. RPC latency is not measured here (tests/orphan_release.rs
//! `b3_release_responsiveness` does that); nothing here substitutes for it or is substituted by it.
//!
//! Set-up (every step through the shipped binaries, as tests/../deploy/standalone/test_wallet.py does): three identities
//! (`pocol identity`), a v3 test genesis with them as the miners (`pocold init-testnet`), an invitation whose only seed
//! is this harness (`pocol network --seed`). The harness builds, against that genesis, the fixture of
//! tests/orphan_release.rs: a canonical chain of 40 fallbacks, two heavier side branches holding the side_max side
//! states, and a valid lighter branch (10 blocks forked at 20, or 25 forked at 10). The wallet process (identity `a`, a
//! genesis miner) connects to the harness as its seed; the harness answers its Hello and sends the canonical chain and the
//! side branches parent first; the wallet is switched to the miner role and mining is enabled; once its miner is seen
//! working (its shares, templates or blocks arrive at the harness), the lighter branch is sent tip first (orphans), and
//! 1 s (POCOL_MEASURE_BASELINE_MS) after the miner's first frame its first block, which starts the release while the miner hashes.
//!
//! Measured, from outside the process only:
//! - wallet: the round trip of `quote_send` (a real wallet command: it reads the pending pool and the head state, and
//!   prices a transfer) written to the wallet's stdin until its `quote` line is read from stdout, back to back, without
//!   pause, before, across and after the release. The wallet handles one command per event-loop turn of its node
//!   (`wallet::stdio`), so a command that arrives during the release waits for it.
//! - mining: every frame the wallet's node sends the harness, timestamped on arrival: its miner's shares (`Share`), its
//!   signed templates (`Template`) and the blocks it mines (`Block`), which its event loop forwards from the hashing
//!   threads; the largest gap between consecutive mining frames in each phase, and the gap that spans the release; the
//!   wallet's `blocksMined` before and after; and the forwarding delay of the shares its miner found during the release,
//!   dated by their nonces (the one hashing thread scans its slice in order; see `measure`).
//! - the release: the blocks of the lighter branch the node relays back after importing them (an orphan child is imported
//!   with no source peer, so it is relayed to every peer, this harness included): how many, and when the last one arrived.
//!
//! Run explicitly (release build, one at a time):
//!   cargo test --release --test cascade_wallet_mining -- --ignored --exact --nocapture --test-threads=1 wallet_and_mining_during_release
//! POCOL_MEASURE_BINS="label=DIR,label=DIR" compares builds (each DIR holds `pocol` and `pocold`); the runs alternate
//! between them. Default: this build's binaries. POCOL_MEASURE_REPEAT (default 3) runs per build and branch length.
//! Printed, not asserted (beyond the set-up's own positive controls): these are measurements.
#![cfg(unix)]
use std::{collections::HashMap,io::{BufRead,BufReader,Read,Write},net::{TcpListener,TcpStream},path::{Path,PathBuf},
    process::{Child,ChildStdin,Command,Stdio},sync::{Arc,Mutex,mpsc,atomic::{AtomicBool,Ordering}},time::{Duration,Instant,SystemTime,UNIX_EPOCH}};
use pocold::{chain::{Chain,Spec},types::*,hashes,net::Msg};
use pocol_lp4_execution::txsign::Key;
use revm::primitives::{Address,B256};
use serde_json::{json,Value};

mod lp1hdr{pub use pocold::header::Header;}
struct Net{chain:Chain,keys:HashMap<Address,Key>}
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
fn fallback(n:&Net,parent:[u8;32])->Block{let p=n.chain.full_entry(&parent).unwrap();
    for a in 0..16{let (h,_,_)=n.chain.build_fallback(&p,a).unwrap();if let Some(b)=try_seal(n,h,Body::default(),a){return b}}panic!("no fallback solution")}
fn signed(n:&Net,parent:[u8;32])->Block{
    let p=n.chain.full_entry(&parent).unwrap();let ctx=n.chain.child_ctx(&p,0).unwrap();
    for off in 0..u64::from(n.chain.spec.cp().D_att){let (h,_,_)=n.chain.build_signed(&p,&n.keys[&ctx.proposer],ctx.window.lower()+off,Body::default(),vec![]).unwrap();
        if let Some(b)=try_seal(n,h,Body::default(),0){return b}}panic!("no signed solution")
}
fn import(n:&mut Net,b:&Block){let (e,_)=n.chain.validate(b,None,0).unwrap_or_else(|e|panic!("h={} {e:?}",b.header.h));n.chain.insert(e);}
fn branch(m:&mut Net,parent:[u8;32],len:usize)->Vec<Block>{
    let mut out=vec![];let mut p=parent;
    for i in 0..len{let b=if i==0{signed(m,p)}else{fallback(m,p)};import(m,&b);p=b.hash();out.push(b);}out
}
const CANON:usize=40;
/// The baseline before the release, from the miner's first frame (POCOL_MEASURE_BASELINE_MS, default 1000): a shorter
/// one makes it likelier that the miner is still hashing its template when the release starts.
fn baseline_ms()->u64{std::env::var("POCOL_MEASURE_BASELINE_MS").ok().map(|s|s.parse().unwrap()).unwrap_or(1000)}
struct Fixture{canon:Vec<Block>,sides:Vec<Vec<Block>>,lights:Vec<(usize,usize,Vec<Block>)>,newest_ts:u64}
/// The fixture of tests/orphan_release.rs on this genesis, with both lighter branches (10 forked at 20, 25 forked at 10).
fn fixture(spec:Spec,keys:&HashMap<Address,Key>)->Fixture{
    let mut m=Net{chain:Chain::new(spec),keys:keys.iter().map(|(a,k)|(*a,Key::from_secret(&k.secret()).unwrap())).collect()};
    let mut canon=vec![];
    for _ in 0..CANON{let h=m.chain.head;let b=fallback(&m,h);import(&mut m,&b);canon.push(b);}
    let at=|i:usize|canon[i-1].hash();
    let sides=vec![branch(&mut m,at(CANON-3),2),branch(&mut m,at(CANON-4),3)];
    let lights:Vec<(usize,usize,Vec<Block>)>=[(20usize,10usize),(10,25)].into_iter().map(|(fork,len)|(fork,len,branch(&mut m,at(fork),len))).collect();
    let w=|b:&Block|m.chain.blocks[&b.hash()].total_work;
    let head_w=w(canon.last().unwrap());let lightest_side=sides.iter().map(|s|w(s.last().unwrap())).min().unwrap();
    assert!(sides.iter().all(|s|w(s.last().unwrap())<head_w),"positive control: the side branches stay side branches");
    for (_,_,l) in &lights{assert!(l.iter().all(|b|w(b)<lightest_side),"positive control: every lighter block ranks below both side states");}
    let newest_ts=canon.iter().chain(sides.iter().flatten()).chain(lights.iter().flat_map(|l|l.2.iter())).map(|b|b.header.ts).max().unwrap();
    Fixture{canon,sides,lights,newest_ts}
}

fn now_s()->u64{SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()}
fn call(bin:&Path,args:&[&str])->String{
    let o=Command::new(bin).args(args).output().unwrap_or_else(|e|panic!("{}: {e}",bin.display()));
    assert!(o.status.success(),"{} {:?}: {}",bin.display(),args,String::from_utf8_lossy(&o.stderr));String::from_utf8(o.stdout).unwrap()
}
fn identity(pocol:&Path,home:&Path)->(String,Key){
    let id:Value=serde_json::from_str(&call(pocol,&["identity","--home",home.to_str().unwrap()])).unwrap();
    let raw=std::fs::read(home.join("identity.pocol-key")).unwrap();
    let secret:[u8;32]=raw.as_slice().try_into().unwrap_or_else(|_|panic!("identity.pocol-key holds {} bytes, not a raw 32-byte secret",raw.len()));
    let key=Key::from_secret(&secret).unwrap();
    let a=id["address"].as_str().unwrap().to_string();assert_eq!(a.to_lowercase(),format!("{:?}",key.address()).to_lowercase(),"the key file is the identity's key");
    (a,key)
}
fn genesis(pocold_bin:&Path,root:&Path,tag:&str,ids:&[String],genesis_time:u64,hash_rate:Option<u64>)->PathBuf{
    let dir=root.join(format!("genesis-{tag}"));let cfg=root.join(format!("config-{tag}.json"));
    let mut c=json!({"chainId":777941,"genesisTime":genesis_time,"registrationPerBlock":1,
        "miners":ids.iter().map(|a|json!({"id":a,"reward":a})).collect::<Vec<_>>(),
        "accounts":ids.iter().map(|a|json!({"address":a,"wei":"1000000000000000000000000"})).collect::<Vec<_>>()});
    // H_cal: the calibration the block target is derived from (a synthetic fixture value, recorded as such).
    if let Some(h)=hash_rate{c["hashRate"]=json!({"hashesPerSecond":h,"class":"synthetic-fixture"});}
    std::fs::write(&cfg,c.to_string()).unwrap();
    call(pocold_bin,&["init-testnet","--config",cfg.to_str().unwrap(),"--out",dir.to_str().unwrap()]);dir
}
fn spec_of(dir:&Path)->Spec{pocold::load_spec_for(dir,&pocold::testnet::local_for_network(dir).unwrap(),None).unwrap()}

/// What the harness saw arrive from the wallet's node: (ms since the run's start, kind, header bytes for a block).
#[derive(Clone)] struct Seen{ms:f64,kind:&'static str,header:Vec<u8>,share:Option<([u8;32],u64)>}
struct Peer{writer:Arc<Mutex<Option<TcpStream>>>,seen:Arc<Mutex<Vec<Seen>>>,conns:Arc<Mutex<usize>>}
fn read_frame(s:&mut TcpStream)->Option<Vec<u8>>{let mut l=[0u8;4];s.read_exact(&mut l).ok()?;let n=u32::from_be_bytes(l) as usize;if n>64<<20{return None}let mut b=vec![0;n];s.read_exact(&mut b).ok()?;Some(b)}
fn write_frame(s:&mut TcpStream,m:&Msg){let b=m.encode();let mut out=(b.len() as u32).to_be_bytes().to_vec();out.extend_from_slice(&b);s.write_all(&out).unwrap();}
fn peer(listener:TcpListener,t0:Instant)->Peer{
    let p=Peer{writer:Arc::new(Mutex::new(None)),seen:Arc::new(Mutex::new(vec![])),conns:Arc::new(Mutex::new(0))};
    let (writer,seen,conns)=(p.writer.clone(),p.seen.clone(),p.conns.clone());
    std::thread::spawn(move||{for s in listener.incoming(){let Ok(mut s)=s else{continue};
        let (writer,seen,conns)=(writer.clone(),seen.clone(),conns.clone());
        std::thread::spawn(move||{
            let Some(first)=read_frame(&mut s) else{return};
            let Ok(Msg::Hello{chain_id,genesis,protocol,compatibility,..})=Msg::decode(&first) else{return};
            // The harness claims genesis with no work: the node starts no sync session with it (as b3_release_responsiveness).
            write_frame(&mut s,&Msg::Hello{chain_id,genesis,head:genesis,height:0,work:[0;32],node:"measure-peer".into(),protocol,compatibility,listen_port:0,nonce:0x5eed_0f_ca5cade});
            *conns.lock().unwrap()+=1;
            {let mut w=writer.lock().unwrap();if w.is_none(){*w=Some(s.try_clone().unwrap());}}
            while let Some(f)=read_frame(&mut s){
                let ms=t0.elapsed().as_secs_f64()*1000.0;
                let (kind,header,share)=match Msg::decode(&f){Ok(Msg::Share{tid,nonce})=>("share",vec![],Some((tid,nonce))),Ok(Msg::Template{..})=>("template",vec![],None),
                    // A mined block is dated like a share: its template id and winning nonce.
                    Ok(Msg::Block{header,..})=>{let s=pocold::header::decode(&header).ok().map(|h|(template_id(&h.ut_raw),h.nonce));("block",header,s)},
                    _=>("other",vec![],None)};
                seen.lock().unwrap().push(Seen{ms,kind,header,share});
            }
        });}});
    p
}

struct Wallet{child:Child,stdin:ChildStdin,rx:mpsc::Receiver<(Instant,Value)>}
impl Wallet{
    fn start(pocol:&Path,home:&Path,inv:&Path,log:&Path)->Self{
        let mut child=Command::new(pocol).args(["wallet","--home",home.to_str().unwrap(),"--network",inv.to_str().unwrap()])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(std::fs::File::create(log).unwrap()).spawn().unwrap();
        let stdin=child.stdin.take().unwrap();let out=child.stdout.take().unwrap();let (tx,rx)=mpsc::channel();
        std::thread::spawn(move||{for line in BufReader::new(out).lines(){let Ok(line)=line else{break};
            if let Ok(v)=serde_json::from_str::<Value>(&line){if tx.send((Instant::now(),v)).is_err(){break}}}});
        Wallet{child,stdin,rx}
    }
    fn until(&self,secs:u64,mut f:impl FnMut(&Value)->bool)->(Instant,Value){
        let end=Instant::now()+Duration::from_secs(secs);
        loop{let left=end.saturating_duration_since(Instant::now());assert!(!left.is_zero(),"wallet: no awaited answer within {secs} s");
            match self.rx.recv_timeout(left){Ok((t,v))=>{if f(&v){return (t,v)}},Err(mpsc::RecvTimeoutError::Timeout)=>{},Err(e)=>panic!("wallet exited: {e}")}}
    }
    /// One command, its answer of type `ty` (lines of other types, the 2 s status included, are skipped); the round trip
    /// from the write to the answer's arrival.
    fn request(&mut self,cmd:&Value,ty:&str)->(Value,Duration){
        while self.rx.try_recv().is_ok(){}
        let t=Instant::now();writeln!(self.stdin,"{cmd}").unwrap();self.stdin.flush().unwrap();
        let (at,v)=self.until(60,|v|v["type"]==ty||v["type"]=="error");assert_eq!(v["type"],ty,"{cmd}: {v}");(v,at-t)
    }
    fn stop(mut self){let _=writeln!(self.stdin,"{{\"method\":\"stop\"}}");let _=self.stdin.flush();
        let end=Instant::now()+Duration::from_secs(20);while Instant::now()<end{if self.child.try_wait().unwrap().is_some(){return}std::thread::sleep(Duration::from_millis(50));}
        let _=self.child.kill();let _=self.child.wait();}
}

fn pct(v:&[f64],p:f64)->f64{let mut v=v.to_vec();v.sort_by(|a,b|a.partial_cmp(b).unwrap());v[((v.len() as f64-1.0)*p).round() as usize]}
fn summary(v:&[f64])->String{if v.is_empty(){return "none".into()}format!("n={} p50 {:.1} ms p99 {:.1} ms max {:.1} ms",v.len(),pct(v,0.5),pct(v,0.99),pct(v,1.0))}

struct Run{label:String,len:usize,stored:usize,release_ms:f64,cmd:[Vec<f64>;3],cmd_span:f64,mine_gap:[f64;3],mine_span:f64,mine_frames:[usize;3],mined:(u64,u64),fwd:Option<(usize,f64,f64)>,blk:Option<(f64,f64)>}

#[allow(clippy::too_many_arguments)]
fn measure(label:&str,bins:&Path,root:&Path,run:usize,home_src:&Path,inv_genesis:&Path,f:&Fixture,which:usize,b_addr:&str)->Run{
    let pocol=bins.join("pocol");
    let listener=TcpListener::bind("127.0.0.1:0").unwrap();let port=listener.local_addr().unwrap().port();
    let dir=root.join(format!("run{run}"));std::fs::create_dir_all(&dir).unwrap();
    let home=dir.join("home");std::fs::create_dir_all(&home).unwrap();
    // A fresh home for each run holding identity `a` (the launcher requires a 0700 home).
    {use std::os::unix::fs::PermissionsExt;std::fs::set_permissions(&home,std::fs::Permissions::from_mode(0o700)).unwrap();}
    for name in ["identity.pocol-key","identity.address"]{std::fs::copy(home_src.join(name),home.join(name)).unwrap();}
    let inv=dir.join("network.pocol.json");
    call(&pocol,&["network","--from",inv_genesis.to_str().unwrap(),"--out",inv.to_str().unwrap(),"--seed",&format!("127.0.0.1:{port}")]);
    let t0=Instant::now();let p=peer(listener,t0);
    let mut w=Wallet::start(&pocol,&home,&inv,&dir.join("wallet.log"));
    // The wallet's node connects to its only seed, this harness.
    let end=Instant::now()+Duration::from_secs(60);while p.writer.lock().unwrap().is_none(){assert!(Instant::now()<end,"the wallet never connected");std::thread::sleep(Duration::from_millis(20));}
    std::thread::sleep(Duration::from_millis(500));
    let mut s=p.writer.lock().unwrap().as_ref().unwrap().try_clone().unwrap();
    let block=|b:&Block|Msg::Block{header:b.header.encoded.clone(),body:b.body.encode()};
    for b in f.canon.iter().chain(f.sides.iter().flatten()){write_frame(&mut s,&block(b));}
    let (_,st)=w.request(&json!({"method":"status"}),"status");let _=st;
    w.until(120,|v|v["type"]=="status"&&v["height"].as_u64().unwrap_or(0)>=CANON as u64);
    let (m,_)=w.request(&json!({"method":"set_mode","mode":"miner"}),"mode");assert_eq!(m["appMode"],"miner");
    let (m,_)=w.request(&json!({"method":"mining","enabled":true}),"mining");assert!(m["miningEnabled"].as_bool().unwrap(),"{m}");
    let mined0=m["blocksMined"].as_u64().unwrap_or(0);
    let mining_frame=|x:&Seen,light:&std::collections::HashSet<Vec<u8>>|matches!(x.kind,"share"|"template")||(x.kind=="block"&&!light.contains(&x.header));
    let (fork,len,light)=(&f.lights[which].0,f.lights[which].1,&f.lights[which].2);let _=fork;
    let lightset:std::collections::HashSet<Vec<u8>>=light.iter().map(|b|b.header.encoded.clone()).collect();
    // The miner is working once its first frame arrives (90 s at most): the release starts baseline_ms() later, while it
    // hashes that template (with POCOL_MEASURE_HASH_RATE high enough, a template takes it seconds).
    let end=Instant::now()+Duration::from_secs(90);
    while !p.seen.lock().unwrap().iter().any(|x|mining_frame(x,&lightset)){assert!(Instant::now()<end,"the wallet's miner sent nothing in 90 s");std::thread::sleep(Duration::from_millis(50));}
    for b in light.iter().skip(1).rev(){write_frame(&mut s,&block(b));}
    // The command loop: quote_send back to back; the release's first block is sent baseline_ms() in, from another thread.
    let release_at=Arc::new(Mutex::new(None::<f64>));let done=Arc::new(AtomicBool::new(false));
    let sender={let (release_at,first,mut s2)=(release_at.clone(),block(&light[0]),s.try_clone().unwrap());std::thread::spawn(move||{
        std::thread::sleep(Duration::from_millis(baseline_ms()));*release_at.lock().unwrap()=Some(t0.elapsed().as_secs_f64()*1000.0);write_frame(&mut s2,&first);})};
    let cmd=json!({"method":"quote_send","to":b_addr,"amount":"1"});
    let mut samples:Vec<(f64,f64)>=vec![];let stop_at=Instant::now()+Duration::from_millis(baseline_ms()+5000);
    while Instant::now()<stop_at{let sent=t0.elapsed().as_secs_f64()*1000.0;let (_,d)=w.request(&cmd,"quote");samples.push((sent,d.as_secs_f64()*1000.0));}
    done.store(true,Ordering::SeqCst);sender.join().unwrap();
    let (st,_)=w.request(&json!({"method":"status"}),"status");let mined1=st["blocksMined"].as_u64().unwrap_or(0);
    let r0=release_at.lock().unwrap().unwrap();
    let seen=p.seen.lock().unwrap().clone();
    let echoed:Vec<f64>=seen.iter().filter(|x|x.kind=="block"&&lightset.contains(&x.header)).map(|x|x.ms).collect();
    // Stored: the first block (sent by the harness, so not relayed back to it) once a child of it was relayed, plus each relayed child.
    let stored=if echoed.is_empty(){0}else{echoed.len()+1};
    let r1=echoed.iter().cloned().fold(r0,f64::max);
    // Phases: 0 before the release's first block was sent, 1 every command whose round trip overlaps [send, last relayed
    // block], 2 after it.
    let mut cmd_ph:[Vec<f64>;3]=[vec![],vec![],vec![]];let mut cmd_span=0.0f64;
    for (sent,d) in &samples{let ph=if sent+d<r0{0}else if *sent>r1{2}else{1};cmd_ph[ph].push(*d);if *sent<=r0&&sent+d>=r0{cmd_span=cmd_span.max(*d);}}
    let mf:Vec<f64>=seen.iter().filter(|x|mining_frame(x,&lightset)).map(|x|x.ms).collect();
    let mut gap=[0.0f64;3];let mut frames=[0usize;3];let mut span=0.0f64;
    let win=[(r0-baseline_ms() as f64,r0),(r0,r1.max(r0)+1.0),(r1,r1+3000.0)];
    for (i,(a,b)) in win.iter().enumerate(){frames[i]=mf.iter().filter(|t|**t>=*a&&**t<*b).count();}
    for pair in mf.windows(2){let (a,b)=(pair[0],pair[1]);let g=b-a;
        for (i,(lo,hi)) in win.iter().enumerate(){if b>*lo&&a<*hi{gap[i]=gap[i].max(g);}}
        if a<=r0&&b>=r0{span=g;}}
    let own:Vec<f64>=seen.iter().filter(|x|x.kind=="block"&&!lightset.contains(&x.header)).map(|x|x.ms-r0).collect();
    let shares:Vec<f64>=seen.iter().filter(|x|x.kind=="share").map(|x|x.ms-r0).collect();
    let tl=|v:&[f64]|if v.is_empty(){"none".to_string()}else{format!("{} from {:.0} to {:.0} ms",v.len(),v[0],v[v.len()-1])};
    println!("  timeline (ms from the release's first frame): shares {}; own blocks at {:?}; templates {}",tl(&shares),own.iter().map(|x|x.round()).collect::<Vec<_>>(),
        seen.iter().filter(|x|x.kind=="template").count());
    // The miner's share forwarding: its one hashing thread scans its nonce slice in order (miner::scan), so a share's
    // nonce dates its finding. Arrival = a + b·nonce is fitted (least squares) on the template's shares that arrived
    // outside [release, last relayed block + 100 ms]; their residuals are the forwarding jitter. A share whose fitted
    // finding time falls in the release waited for the node's event loop: its delay is its arrival minus that time.
    let fwd={
        let near=seen.iter().filter(|x|x.kind=="share").min_by(|a,b|(a.ms-r0).abs().partial_cmp(&(b.ms-r0).abs()).unwrap()).and_then(|x|x.share).map(|x|x.0);
        let sh:Vec<(f64,f64)>=seen.iter().filter(|x|x.kind=="share").filter_map(|x|x.share.filter(|s|Some(s.0)==near).map(|s|(x.ms,s.1 as f64))).collect();
        let own:Vec<(f64,f64)>=seen.iter().filter(|x|x.kind=="block"&&!lightset.contains(&x.header)).filter_map(|x|x.share.filter(|s|Some(s.0)==near).map(|s|(x.ms,s.1 as f64))).collect();
        let calm:Vec<(f64,f64)>=sh.iter().copied().filter(|(t,_)|*t<r0||*t>r1+100.0).collect();
        if calm.len()<5{None}else{
            let n=calm.len() as f64;let (mx,my)=(calm.iter().map(|c|c.1).sum::<f64>()/n,calm.iter().map(|c|c.0).sum::<f64>()/n);
            let b=calm.iter().map(|c|(c.1-mx)*(c.0-my)).sum::<f64>()/calm.iter().map(|c|(c.1-mx).powi(2)).sum::<f64>();let a=my-b*mx;
            let jitter:Vec<f64>=calm.iter().map(|c|(c.0-(a+b*c.1)).abs()).collect();
            let held:Vec<f64>=sh.iter().filter(|(_,nn)|{let f=a+b*nn;f>=r0&&f<=r1}).map(|(t,nn)|t-(a+b*nn)).collect();
            // The template's own block, if mined: when its nonce was found (from the release's start) and how long after
            // that it arrived.
            let blk=own.first().map(|(t,nn)|(a+b*nn-r0,t-(a+b*nn)));
            Some((sh.len(),calm.len(),pct(&jitter,0.5),pct(&jitter,1.0),held.len(),held.iter().cloned().fold(0.0f64,f64::max),1.0/b,blk))
        }};
    match fwd{Some((n,c,j50,jmax,k,d,rate,blk))=>println!("  share forwarding (nonce clock, {:.0} nonces/ms): {n} shares of the template around the release, fit on {c}: jitter p50 {j50:.1} ms, max {jmax:.1} ms; {k} found during the release, forwarding delay max {d:.1} ms; own block: {}",rate,
            blk.map_or("none of this template".to_string(),|(f,d)|format!("found {f:.0} ms from the release's start, arrived {d:.1} ms after"))),
        None=>println!("  share forwarding: too few shares of one template around the release to fit")}
    let log=std::fs::read_to_string(dir.join("wallet.log")).unwrap_or_default();
    let tail:String=log.lines().filter(|l|l.contains("orphan")||l.contains("rebuild")||l.contains("evict")||l.contains("Evicted")).take(8).collect::<Vec<_>>().join(" | ");
    w.stop();
    println!("WALLET-MINING {label} len={len} run={run}: stored {stored}/{len}, last relayed {:.0} ms after the first block's frame; conns {}; wallet quote_send round trip: before {} | across the release {} | after {}; the command in flight when the release started waited {cmd_span:.1} ms; mining frames (shares, templates, own blocks) before/during/after: {:?}, largest gap {:.0}/{:.0}/{:.0} ms, the gap spanning the release {span:.0} ms; blocksMined {mined0} -> {mined1}; log: {tail}",
        r1-r0,*p.conns.lock().unwrap(),summary(&cmd_ph[0]),summary(&cmd_ph[1]),summary(&cmd_ph[2]),frames,gap[0],gap[1],gap[2]);
    Run{label:label.into(),len,stored,release_ms:r1-r0,cmd:cmd_ph,cmd_span,mine_gap:gap,mine_span:span,mine_frames:frames,mined:(mined0,mined1),fwd:fwd.map(|f|(f.4,f.5,f.3)),blk:fwd.and_then(|f|f.7)}
}

#[test] #[ignore] fn wallet_and_mining_during_release(){
    pocold::members::test_oracle();
    let bins:Vec<(String,PathBuf)>=match std::env::var("POCOL_MEASURE_BINS"){
        Ok(v)=>v.split(',').map(|x|{let (l,d)=x.split_once('=').expect("label=DIR");(l.to_string(),PathBuf::from(d))}).collect(),
        Err(_)=>vec![("this-build".into(),PathBuf::from(env!("CARGO_BIN_EXE_pocol")).parent().unwrap().to_path_buf())]};
    let repeat:usize=std::env::var("POCOL_MEASURE_REPEAT").ok().map(|s|s.parse().unwrap()).unwrap_or(3);
    let root=std::env::temp_dir().join(format!("pocol-cascade-wallet-{}",std::process::id()));let _=std::fs::remove_dir_all(&root);std::fs::create_dir_all(&root).unwrap();
    let (pocol,pocold_bin)=(bins[0].1.join("pocol"),bins[0].1.join("pocold"));
    let homes:Vec<PathBuf>=(0..3).map(|i|root.join(format!("id{i}"))).collect();
    let ids:Vec<(String,Key)>=homes.iter().map(|h|identity(&pocol,h)).collect();
    let names:Vec<String>=ids.iter().map(|x|x.0.clone()).collect();
    let keys:HashMap<Address,Key>=ids.iter().map(|(_,k)|(k.address(),Key::from_secret(&k.secret()).unwrap())).collect();
    // Pass 1 (any genesis time): how far the fixture's newest timestamp lies after genesis. Pass 2: a genesis that far
    // back (plus 60 s), so every block is already valid by its timestamp when it is sent and the canonical head is recent.
    let g0=now_s()-86_400;let probe=genesis(&pocold_bin,&root,"probe",&names,g0,None);
    let t=Instant::now();let span=fixture(spec_of(&probe),&keys).newest_ts.saturating_sub(g0);
    println!("fixture span {span} s (probe built in {:.1} s)",t.elapsed().as_secs_f64());
    // POCOL_MEASURE_HASH_RATE (H_cal of the live genesis): high enough that the wallet's single mining thread hashes for
    // seconds per block, so its miner is working across the release; the default leaves it a few milliseconds per block.
    let hr:Option<u64>=std::env::var("POCOL_MEASURE_HASH_RATE").ok().map(|s|s.parse().unwrap());
    // The wallet quotes only on a head at most 180 s old (wallet.rs, "The local chain is behind"), so the live genesis is
    // placed for the fixture's newest block to fall due just after the build (POCOL_MEASURE_BUILD_S, the build's expected
    // length; the harness validates without a clock), and the runs start once it is due. With POCOL_MEASURE_REPEAT 1 the
    // four runs of an invocation finish while the canonical head is still recent; repeat by invoking again.
    let build_s:u64=std::env::var("POCOL_MEASURE_BUILD_S").ok().map(|s|s.parse().unwrap()).unwrap_or(30);
    let g=now_s()+build_s-span;let gen=genesis(&pocold_bin,&root,"live",&names,g,hr);
    let t=Instant::now();let f=fixture(spec_of(&gen),&keys);
    while now_s()<f.newest_ts+2{std::thread::sleep(Duration::from_millis(200));}
    let head_age=now_s() as i64-f.canon.last().unwrap().header.ts as i64;
    println!("fixture built in {:.1} s; newest block {} s ago, the canonical head {head_age} s ago",t.elapsed().as_secs_f64(),now_s() as i64-f.newest_ts as i64);
    assert!(head_age<120,"the canonical head is already {head_age} s old (the wallet refuses quotes past 180 s): raise POCOL_MEASURE_BUILD_S");
    let mut runs=vec![];let mut n=0;
    for _ in 0..repeat{for which in 0..f.lights.len(){for (label,dir) in &bins{n+=1;runs.push(measure(label,dir,&root,n,&homes[0],&gen,&f,which,&names[1]));}}}
    println!("SUMMARY (per build and branch length; ms):");
    for (label,_) in &bins{for which in 0..f.lights.len(){let len=f.lights[which].1;
        let rs:Vec<&Run>=runs.iter().filter(|r|&r.label==label&&r.len==len).collect();
        let all=|i:usize|rs.iter().flat_map(|r|r.cmd[i].iter().cloned()).collect::<Vec<f64>>();
        println!("  {label} len={len}: stored {:?}; release {:?} ms; quote_send before {} | across {} | after {}; in-flight wait {:?}; mining largest gap before {:?} across {:?} after {:?}; spanning {:?}; frames {:?}; blocksMined {:?}",
            rs.iter().map(|r|r.stored).collect::<Vec<_>>(),rs.iter().map(|r|r.release_ms.round()).collect::<Vec<_>>(),summary(&all(0)),summary(&all(1)),summary(&all(2)),
            rs.iter().map(|r|r.cmd_span.round()).collect::<Vec<_>>(),rs.iter().map(|r|r.mine_gap[0].round()).collect::<Vec<_>>(),rs.iter().map(|r|r.mine_gap[1].round()).collect::<Vec<_>>(),
            rs.iter().map(|r|r.mine_gap[2].round()).collect::<Vec<_>>(),rs.iter().map(|r|r.mine_span.round()).collect::<Vec<_>>(),rs.iter().map(|r|r.mine_frames).collect::<Vec<_>>(),rs.iter().map(|r|r.mined).collect::<Vec<_>>());
        println!("    share forwarding (shares found during the release, their max delay ms, calm jitter max ms): {:?}; own block (found ms from the release's start, arrival delay ms): {:?}",
            rs.iter().map(|r|r.fwd.map(|(k,d,j)|(k,d.round(),j.round()))).collect::<Vec<_>>(),rs.iter().map(|r|r.blk.map(|(f,d)|(f.round(),d.round()))).collect::<Vec<_>>());}}
    let _=std::fs::remove_dir_all(&root);
}
