//! V3-20/24 on disposable fixtures, and FN-2a (owner decision 10d, 2026-11-13): no creation fee. New accounts,
//! nonzero slots and code pay ordinary gas only; ACCT_CAP and SLOT_CAP stay A03 halts that charge the declared gas
//! (owner answer 11), and CODE_CAP still fails the CREATE. No production profile or coefficients.
#[path="support/members.rs"] mod members_sweep;
use pocol_lp4_execution::fees;
use revm::primitives::U256;

#[test]
fn fee_floor_has_no_legacy_shortcut(){
    let floor=U256::from(10_000_000);let mut old=U256::from(1_000_000_000);let mut new=old;
    for _ in 0..1000{old=fees::next_base_fee(old,0,8_000_000,U256::ZERO).unwrap();new=fees::next_base_fee(new,0,8_000_000,floor).unwrap();assert!(new>=floor)}
    assert_eq!(old,U256::from(7));assert_eq!(new,floor);
}

mod on_chain {
    use super::*;
    use pocol_lp4_execution::{apply,devnet::{self,DevnetConfig},native::{self,NativeBlockContext},receipts,state_summary::Summary,txsign::Tx,user_phase::{self,Halt,PoolMeter},view::View,wire};
    use revm::{InMemoryDB,primitives::{AccountInfo,Address,B256,Bytecode,Bytes,alloy_primitives::U512}};

    /// The v3 devnet (its retired spec-1 earn-in twin was deleted in phase 6a).
    fn net(tune:impl FnOnce(&mut DevnetConfig))->devnet::Devnet{
        let mut c=DevnetConfig::new(777938,1_800_000_000,&["execution"]);
        c.nonce_mode=1;
        tune(&mut c);devnet::build(&c).unwrap()
    }
    fn ctx(n:&devnet::Devnet)->NativeBlockContext{NativeBlockContext{height:U256::from(1),timestamp:U256::from(1_800_000_004u64),gas_limit:U256::from(n.profile.cp().GAS_LIMIT),base_fee:U256::from(100),prevrandao:B256::ZERO}}
    fn tx(nonce:u64,to:Option<Address>,value:u64,data:Vec<u8>,gas:u64)->Vec<u8>{
        Tx{chain_id:777938,nonce,max_priority:U256::from(7),max_fee:U256::from(200),gas,to,value:U256::from(value),data:Bytes::from(data)}.sign_1559(&devnet::account_key("alice"))
    }
    fn run(n:&devnet::Devnet,db:&InMemoryDB,raw:&[Vec<u8>])->user_phase::UserCandidate{
        user_phase::execute_for_block(db,raw,&ctx(n),2_000_000,1000,&n.profile,user_phase::UserContext::default()).unwrap()
    }
    fn code(db:&mut InMemoryDB,a:Address,bytes:Vec<u8>){let b=Bytecode::new_raw(Bytes::from(bytes));db.insert_account_info(a,AccountInfo{nonce:1,code_hash:b.hash_slow(),code:Some(b),..Default::default()});}
    fn count(db:&InMemoryDB)->Summary{Summary::scan(db,32768)}
    fn sum(db:&InMemoryDB)->U512{db.accounts.values().filter_map(|a|a.info()).map(|a|U512::from(a.balance)).sum()}
    fn new_address(i:u8)->Address{Address::from([i;20])}
    fn init(runtime:&[u8])->Vec<u8>{assert!(runtime.len()<256);let len=runtime.len() as u8;let mut b=vec![0x60,len,0x60,12,0x60,0,0x39,0x60,len,0x60,0,0xf3];b.extend_from_slice(runtime);b}
    struct Temp(std::path::PathBuf);
    impl Temp{fn new()->Self{use std::sync::atomic::{AtomicU64,Ordering};static N:AtomicU64=AtomicU64::new(0);Self(std::env::temp_dir().join(format!("pocol-v3-execution-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed))))}}
    impl Drop for Temp{fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}
    fn node_config(dir:&Temp,store:bool)->pocold::node::Config{pocold::node::Config{dir:dir.0.clone(),name:"execution-test".into(),miner:None,listen:None,rpc:None,peers:vec![],stop_at:None,log:false,
        limits:pocold::node::Limits{r_keep:4,side_cap:2,state_store:store,history_window:Some(2),slim_depth:Some(4),pool_sender_gas_max:Some(8_000_000),..Default::default()}}}
    /// The v3 devnet a node boots (its retired spec-1 earn-in twin was deleted in phase 6a).
    fn node_cfg(tune:impl FnOnce(&mut DevnetConfig))->DevnetConfig{
        let mut c=DevnetConfig::new(777938,1_700_000_000,&["execution"]);
        c.nonce_mode=1;c.hash_rate=16;c.c=8;c.d_att=91;c.r_max=1;
        tune(&mut c);c
    }
    fn node_spec(c:&DevnetConfig)->pocold::chain::Spec{crate::members_sweep::oracle();pocold::chain::Spec::new(devnet::build(c).unwrap().admit(&pocold::single_host_local()).unwrap().0)}
    fn node_tx(node:&pocold::node::Node,key:&pocol_lp4_execution::txsign::Key,nonce:u64,to:Address,gas:u64)->Vec<u8>{
        let head=node.chain.full_entry(&node.chain.head).unwrap();let base=node.chain.child_ctx(&head,0).unwrap().base_fee;
        Tx{chain_id:777938,nonce,max_priority:U256::from(7),max_fee:base*U256::from(2)+U256::from(7),gas,to:Some(to),value:U256::from(1),data:Default::default()}.sign_1559(key)
    }
    fn rpc(node:&mut pocold::node::Node,method:&str,params:serde_json::Value)->serde_json::Value{
        serde_json::from_str(&pocold::rpc::handle(node,serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string().as_bytes())).unwrap()
    }
    fn solve(node:&pocold::node::Node,raw:Vec<Vec<u8>>,clock:u64)->pocold::types::Block{
        solve_chain(&node.chain,raw,clock)
    }
    fn solve_chain(chain:&pocold::chain::Chain,raw:Vec<Vec<u8>>,clock:u64)->pocold::types::Block{
        use pocold::types::*;let p=chain.full_entry(&chain.head).unwrap();let key=devnet::miner_identity("execution").key;let body=Body{txs:raw,evidence:vec![]};
        let (mut h,_,ctx)=chain.build_signed(&p,&key,clock,body.clone(),vec![]).unwrap();let tid=template_id(&h.ut_raw);
        // Only a nonce in the signer's own range wins (rule 13): a wallet-registered member (a random key) also holds a
        // range, so the search is the fixture miner's range, not every nonce from 0.
        let (lo,hi)=pocold::chain::assignment_range(&ctx,key.address()).expect("the fixture miner holds a range");
        for nonce in lo..=hi.min(lo.saturating_add(1_000_000)){if le_target(&pow_hash(&tid,nonce),&ctx.target){h.nonce=nonce;reseal(&mut h);h.winner_sig=key.sign_hash(&B256::from(pocold::hashes::win_msg(&tid,nonce,&share_root(&h))));reseal(&mut h);return Block{header:h,body}}}
        panic!("private fixture solution not found");
    }

    /// Wallet UX-02 revalidation on the public path (owner decision 5.2): a new head (an empty block) while the pool holds
    /// more than one revalidation slice of transactions. With a zero `Limits::pool_slice` the head revalidates one of them
    /// (`rebuild_pool` runs one slice) and leaves the rest queued, so `Node::pool_pending` holds until `pool_settle`, as
    /// a running node sees it between its background steps. The slice is restored afterwards.
    fn unsettled_head(node:&mut pocold::node::Node,clock:&std::cell::Cell<u64>){
        let pooled=node.pool.txs.len();assert!(pooled>=2,"more than one transaction to revalidate: {pooled}");
        let slice=node.cfg.limits.pool_slice;node.cfg.limits.pool_slice=std::time::Duration::ZERO;
        clock.set(clock.get()+4);let b=solve(node,Vec::new(),clock.get());assert!(node.import(b,None).unwrap());
        node.cfg.limits.pool_slice=slice;
        assert!(node.pool_pending(),"the new head left revalidation to do");
    }

    /// The A03 identity of a USER phase without a creation fee: the sender's balance falls by exactly
    /// gas_used·effective_price + value, Escrow (the coinbase) gains the tips, and the supply falls by exactly
    /// gas_used·base_fee, the EIP-1559 base burn. No receipt carries a log a transaction did not emit.
    fn pays_gas_only(db:&InMemoryDB,o:&user_phase::UserCandidate,value:u64){
        let gas=o.commitments().gas_used;let alice=devnet::account_key("alice").address();
        assert_eq!(sum(db)-sum(o.state()),U512::from(gas*100),"the supply falls by the base burn only");
        assert_eq!(db.accounts[&alice].info.balance-o.state().accounts[&alice].info.balance,U256::from(gas*107+value),"the sender pays gas and value only");
        assert_eq!(o.tips(),U256::from(gas*7));
    }

    #[test]
    fn account_creation_pays_ordinary_gas_only_in_both_domains(){
        let n=net(|c|c.acct_cap=8);let db=n.genesis.state();let before=count(db);
        let raw:Vec<_>=(0..3).map(|i|tx(i,Some(new_address(40+i as u8)),1,vec![],21000)).collect();let o=run(&n,db,&raw);
        assert!(o.halts().is_empty());assert_eq!(o.commitments().gas_used,63000);assert_eq!(o.log_bytes(),0);
        for i in 0..3{assert_eq!(o.receipts()[i as usize],receipts::encode(2,true,(i+1)*21000,&[]).unwrap(),"no annotation log");}
        assert_eq!(o.commitments().logs_bloom,[0u8;256]);pays_gas_only(db,&o,3);
        assert_eq!(count(o.state()).user_accounts,before.user_accounts+3);
        for i in 0..3u8{assert_eq!(o.state().accounts[&new_address(40+i)].info.balance,U256::from(1));}
    }

    /// Without the creation fee, v3 adds nothing to a creation: the transactions pay gas only (the v3 log caps only raise
    /// limits these transactions stay under). (Before phase 6a the same three transactions ran on the spec-1 earn-in twin
    /// and gave the same receipts, gas and created units.)
    #[test]
    fn creations_execute_on_v3_paying_gas_only(){
        let target=new_address(63);let runtime=vec![0;80];
        let raws=||vec![tx(0,Some(new_address(64)),5,vec![],21000),tx(1,None,0,init(&runtime),200000),tx(2,Some(target),0,vec![],100000)];
        let n=net(|_|{});let mut db=n.genesis.state().clone();code(&mut db,target,vec![0x60,1,0x60,0,0x55,0x60,2,0x60,1,0x55,0]);
        let o=run(&n,&db,&raws());assert!(o.halts().is_empty());pays_gas_only(&db,&o,5);
        let (a,b)=(count(&db),count(o.state()));
        assert_eq!((b.user_accounts-a.user_accounts,b.user_slots-a.user_slots),(2,2),"the transfer's new account and the creation's account; the target's two slots");
    }

    #[test]
    fn slot_replacement_at_a_full_cap_succeeds_and_is_independent_of_write_order(){
        let n=net(|c|c.slot_cap=1);let a=new_address(61);let mut db=n.genesis.state().clone();
        // Clear slot0 then insert slot1: the live count stays one, within the cap, and only gas is paid.
        code(&mut db,a,vec![0x60,0,0x60,0,0x55,0x60,9,0x60,1,0x55,0]);db.insert_account_storage(a,U256::ZERO,U256::from(5)).unwrap();
        let o=run(&n,&db,&[tx(0,Some(a),0,vec![],100000)]);assert!(o.halts().is_empty());assert_eq!(count(o.state()).user_slots,1);pays_gas_only(&db,&o,0);
        assert_eq!(o.state().slot(&a,&U256::ZERO),U256::ZERO);assert_eq!(o.state().slot(&a,&U256::from(1)),U256::from(9));
        // Reverse the independent writes: the live-count accounting is a function of committed additions and removals,
        // never revm's map order or transient opcode order. Inserting first passes the cap only transiently.
        code(&mut db,a,vec![0x60,9,0x60,1,0x55,0x60,0,0x60,0,0x55,0]);
        let r=run(&n,&db,&[tx(0,Some(a),0,vec![],100000)]);assert!(r.halts().is_empty());assert_eq!(r.state().slot(&a,&U256::from(1)),U256::from(9));
        assert_eq!(r.commitments().gas_used,o.commitments().gas_used);
    }

    #[test]
    fn native_reverts_and_temporary_slot_creations_leave_nothing(){
        for tail in [vec![0x60,0,0x60,0,0xfd],vec![0x60,0,0x60,0,0x55,0]]{
            let n=net(|_|{});let a=new_address(62);let mut db=n.genesis.state().clone();let mut runtime=vec![0x60,1,0x60,0,0x55];runtime.extend(tail);code(&mut db,a,runtime);
            let o=run(&n,&db,&[tx(0,Some(a),0,vec![],100000)]);assert!(o.halts().is_empty());assert_eq!(o.log_bytes(),0);
            assert_eq!(o.state().slot(&a,&U256::ZERO),U256::ZERO);pays_gas_only(&db,&o,0);
        }
    }

    /// A deployment (its account and every logical code byte) and a chunk-sized deployment burn nothing beyond gas.
    #[test]
    fn a_deployment_burns_nothing_beyond_gas(){
        let n=net(|_|{});let db=n.genesis.state();let before=count(db);let runtime=vec![0;80];
        let o=run(&n,db,&[tx(0,None,0,init(&runtime),200000),tx(1,None,0,init(&runtime),200000)]);assert!(o.halts().is_empty());
        assert_eq!(count(o.state()).inventory(),before.inventory()+160,"identical code at two addresses counts twice toward CODE_CAP");
        assert_eq!(count(o.state()).user_accounts,before.user_accounts+2);assert_eq!(o.log_bytes(),0);pays_gas_only(db,&o,0);
        // The largest runtime (B_code_max bytes), deployed with the same init prefix: still gas only.
        let bmax=n.profile.cp().B_code_max as usize;let big=vec![0x5b;bmax];
        let mut initcode=vec![0x61,(bmax>>8) as u8,(bmax&255) as u8,0x60,14,0x60,0,0x39,0x61,(bmax>>8) as u8,(bmax&255) as u8,0x60,0,0xf3];initcode.extend(&big);
        let o=run(&n,db,&[tx(0,None,0,initcode,8_000_000)]);assert!(o.halts().is_empty(),"{:?}",o.halts());
        assert_eq!(count(o.state()).inventory(),before.inventory()+bmax as u64);pays_gas_only(db,&o,0);
    }

    #[test]
    fn pool_pending_state_and_block_execution_agree_on_creations(){
        let n=net(|c|c.acct_cap=10);let start=n.genesis.state();let mut db=start.clone();let mut meter=PoolMeter::of(&db,&n.profile);let context=ctx(&n);
        let raw:Vec<_>=(0..4).map(|i|tx(i,Some(new_address(70+i as u8)),1,vec![],21000)).collect();
        for r in &raw{
            let env=wire::decode_for_profile(r,&n.profile).unwrap().tx_env();let total=count(&db).inventory();
            let result=native::execute_on_validated(&db,total,env.clone(),&context,&n.profile).unwrap();assert!(result.result.logs().is_empty());
            meter.admit(&db,&result.state).unwrap();
            user_phase::commit_tx(&mut db,result.state,true);let actual=count(&db);assert_eq!(meter.live(),(actual.user_slots,actual.user_accounts,actual.sys_slots));
        }
        let block=run(&n,start,&raw);assert_eq!(block.commitments().logs_bloom,[0u8;256]);
        assert_eq!(block.state_root(100,100).unwrap(),apply::state_root(&db).unwrap());assert_eq!(sum(block.state()),sum(&db));
    }

    #[test]
    fn a_front_loaded_32k_log_does_not_halt_a_later_transfer_log_on_v3(){
        let n=net(|_|{});let mut db=n.genesis.state().clone();let front=new_address(81);let transfer=new_address(82);
        // LOG0 charges 36+32732=32768 bytes. A fixed-transfer token fixture
        // moves one unit between balances and emits ERC-20 Transfer.
        code(&mut db,front,vec![0x61,0x7f,0xdc,0x60,0,0xa0,0]);
        let mut token=vec![0x60,99,0x60,0,0x55,0x60,1,0x60,1,0x55,0x60,1,0x60,0,0x52,0x73];
        token.extend_from_slice(devnet::account_key("bob").address().as_slice());token.push(0x73);token.extend_from_slice(devnet::account_key("alice").address().as_slice());token.push(0x7f);
        token.extend_from_slice(revm::primitives::keccak256("Transfer(address,address,uint256)").as_slice());token.extend_from_slice(&[0x60,32,0x60,0,0xa3,0]);code(&mut db,transfer,token);
        db.insert_account_storage(transfer,U256::ZERO,U256::from(100)).unwrap();
        let o=run(&n,&db,&[tx(0,Some(front),0,vec![],1000000),tx(1,Some(transfer),0,vec![],100000)]);
        assert!(o.halts().is_empty());assert_eq!(o.log_bytes(),32768+36+96+32,"no annotation log");
        assert_eq!(o.state().slot(&transfer,&U256::ZERO),U256::from(99));assert_eq!(o.state().slot(&transfer,&U256::from(1)),U256::from(1));
    }


    /// ACCT_CAP and SLOT_CAP stay A03 halts (FN-2a keeps them): a creation past a full cap halts, charges
    /// all of its declared gas (owner answer 11 of 2026-11-13: the other A03 cap halts charge declared gas), keeps only
    /// the nonce and the fee, and creates nothing.
    #[test]
    fn full_live_caps_halt_and_charge_the_declared_gas(){
        let alice=devnet::account_key("alice").address();
        // ACCT_CAP: three genesis accounts fill a cap of 3.
        let n=net(|c|c.acct_cap=3);let db=n.genesis.state();assert_eq!(count(db).user_accounts,3);let to=new_address(91);
        let o=run(&n,db,&[tx(0,Some(to),1,vec![],50000)]);
        assert_eq!(o.halts(),&[(0,Halt::AcctCap)]);assert_eq!(o.commitments().gas_used,50000,"the declared gas, not the 21000 executed");
        assert_eq!(o.receipts()[0],receipts::encode(2,false,50000,&[]).unwrap());assert!(!o.state().accounts.contains_key(&to));
        assert_eq!(o.state().accounts[&alice].info.nonce,1);pays_gas_only(db,&o,0);
        // SLOT_CAP: one live slot fills a cap of 1; the clear that would earn a refund is discarded with the halt.
        let n=net(|c|c.slot_cap=1);let a=new_address(93);let mut db=n.genesis.state().clone();
        code(&mut db,a,vec![0x60,1,0x60,1,0x55,0]);db.insert_account_storage(a,U256::ZERO,U256::from(1)).unwrap();
        let o=run(&n,&db,&[tx(0,Some(a),0,vec![],100000)]);assert_eq!(o.halts(),&[(0,Halt::SlotCap)]);assert_eq!(o.commitments().gas_used,100000);
        assert_eq!(count(o.state()).user_slots,1);assert_eq!(o.state().slot(&a,&U256::from(1)),U256::ZERO);pays_gas_only(&db,&o,0);
    }

    /// C3-8: both domains fill the SAME caps. A dust-filled cap halts v1 and v3 alike; the same raised cap admits
    /// both, and neither charges anything beyond gas.
    #[test]
    fn dust_filled_account_and_slot_caps_halt_in_both_domains_and_raised_caps_admit_both(){
        for (cap,full) in [(3,true),(10,false)]{
            let n=net(|c|c.acct_cap=cap);let db=n.genesis.state();
            let o=run(&n,db,&[tx(0,Some(new_address(92)),1,vec![],50000)]);
            if full{assert_eq!(o.halts(),&[(0,Halt::AcctCap)],"cap {cap}");pays_gas_only(db,&o,0);}
            else{assert!(o.halts().is_empty(),"cap {cap}");pays_gas_only(db,&o,1);}
        }
        for (cap,full) in [(1,true),(4,false)]{
            let n=net(|c|c.slot_cap=cap);let mut db=n.genesis.state().clone();let a=new_address(93);
            code(&mut db,a,vec![0x60,1,0x60,1,0x55,0]);db.insert_account_storage(a,U256::ZERO,U256::from(1)).unwrap();
            let o=run(&n,&db,&[tx(0,Some(a),0,vec![],100000)]);
            if full{assert_eq!(o.halts(),&[(0,Halt::SlotCap)],"cap {cap}");assert_eq!(count(o.state()).user_slots,1);}
            else{assert!(o.halts().is_empty(),"cap {cap}");assert_eq!(count(o.state()).user_slots,2);}
            pays_gas_only(&db,&o,0);
        }
    }

    #[test]
    fn dust_filled_code_cap_halts_a_deployment_in_both_domains(){
        let baseline=net(|_|{});let sys=count(baseline.genesis.state()).inventory();
        // The ChainCaps appended words have a fixed width, so changing the
        // cap does not change its own logical runtime length.
        for (room,full) in [(100,true),(200,false)]{
            let n=net(|c|c.code_cap=sys+room);let mut db=n.genesis.state().clone();
            assert_eq!(count(&db).inventory(),sys);code(&mut db,new_address(94),vec![0;100]);
            let o=run(&n,&db,&[tx(0,None,0,init(&[0;80]),200000)]);
            if full{assert_eq!(count(o.state()).inventory(),sys+100,"room {room}");assert_eq!(o.receipts()[0],receipts::encode(2,false,200000,&[]).unwrap());}
            else{assert!(o.halts().is_empty(),"room {room}");assert_eq!(count(o.state()).inventory(),sys+180);}
            pays_gas_only(&db,&o,0);
        }
    }

    /// The supply invariant over real blocks with creations: initial balances plus issuance equal the balances plus
    /// the EIP-1559 base burn, nothing else, on the copy, incremental and stored (node trie) paths.
    #[test]
    fn creations_conserve_supply_and_escrow_on_copy_overlay_and_stored_views(){
        use pocol_lp4_execution::{node_trie::{Batch,MemStore,NodeTrie,TrieState},state_trie::StateTrie,view::Overlay};
        let n=net(|c|c.acct_cap=20);let mut db=n.genesis.state().clone();let initial=sum(&db);let mut issued=U512::ZERO;let mut external=U512::ZERO;let mut parent_result=None;
        for height in 1..=12{
            let raw=vec![tx(height-1,Some(new_address(100+((height-1)%6) as u8)),1,vec![],21000)];
            let input=apply::BlockInput{height,timestamp:1_800_000_000+height*4,base_fee:U256::from(100),gas_limit:n.profile.cp().GAS_LIMIT,prevrandao:B256::ZERO,
                proposer:apply::Proposer::Fallback,parent_result:parent_result.clone(),evidence:vec![],evidence_raw:&[],transactions:&raw,ancestors:vec![(0,n.genesis_hash)],cum_log_bytes:0};
            let before=count(&db);let trie=StateTrie::build(&db);
            let reference=apply::apply_block(&db,&n.genesis,&n.profile,&input).unwrap();
            let incremental=apply::apply_block_with(&db,Some(&trie),Some(&before),&n.genesis,&n.profile,&input).unwrap();
            let mut store=MemStore::default();let mut batch=Batch::default();let nt=NodeTrie::build(&db,&store,&mut batch);store.commit(&batch,nt.world);
            let block_hashes=Default::default();let stored=TrieState{store:&store,trie:nt,block_hashes:&block_hashes};
            let run=apply::apply_block_on(&stored,&before,&n.genesis,&n.profile,&input).unwrap();
            assert_eq!(run.facts,reference.facts);assert_eq!(run.receipts,reference.receipts);assert_eq!(run.receipts_root,reference.receipts_root);
            let merged=Overlay::from_layer(&db,run.layer).merge();
            assert_eq!(apply::state_root(&merged).unwrap(),reference.state_root);assert_eq!(incremental.state_root,reference.state_root);
            assert_eq!(incremental.receipts,reference.receipts);assert_eq!(incremental.facts,reference.facts);assert_eq!(incremental.summary,count(&reference.state));
            assert_eq!(sum(&merged),sum(&reference.state));
            assert_eq!(count(&reference.state).user_accounts,before.user_accounts+u64::from(height<=6),"height {height}: a new account at heights 1..6");
            issued+=U512::from(reference.issued);external+=U512::from(reference.gas_used*100);
            assert_eq!(sum(&reference.state)+external,initial+issued,"height {height}: only the base burn leaves the supply");
            apply::check_escrow_invariant(&reference.state,&n.profile,height,false).unwrap();
            assert_eq!(reference.facts,apply::chain_facts(&reference.state),"block facts stay pure state facts: no per-block burn field");
            db=reference.state;parent_result=Some(apply::ParentResult{block_hash:B256::from(U256::from(height)),winner:n.miners[0].id,shares:vec![]});
        }
    }

    #[test]
    fn node_pool_builder_rpc_receipts_and_restart_agree_on_a_creation(){
        for stored in [false,true]{let dir=Temp::new();let cfg=node_cfg(|c|c.base_fee_min=U256::from(2_000_000_000u64));
            let mut node=pocold::node::Node::open(node_config(&dir,stored),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");let to=new_address(121);
            let head=node.chain.full_entry(&node.chain.head).unwrap();let child=node.chain.child_ctx(&head,0).unwrap();assert_eq!(child.base_fee,U256::from(2_000_000_000u64));
            assert_eq!(rpc(&mut node,"eth_gasPrice",serde_json::json!([]))["result"],"0xb2d05e00");
            let estimate=rpc(&mut node,"eth_estimateGas",serde_json::json!([{"from":alice.address(),"to":to,"value":"0x1"},"latest"]));
            assert!(estimate.get("error").is_none(),"{estimate}");let gas=u64::from_str_radix(estimate["result"].as_str().unwrap().trim_start_matches("0x"),16).unwrap();assert!((21000..=22000).contains(&gas));
            let raw=node_tx(&node,&alice,0,to,21000);let hash=node.submit_tx(raw.clone(),false).unwrap();
            let head=node.chain.full_entry(&node.chain.head).unwrap();let selection=node.template_selection(&head,cfg.g_ts+4);assert_eq!(selection.txs,vec![raw.clone()]);assert_eq!(selection.counted,21000);
            let b=solve(&node,selection.txs,cfg.g_ts+4);assert!(node.import(b,None).unwrap());
            // FN-3b positive control: the import ran the member oracle (switched on in `node_spec`).
            assert!(node.chain.member_oracle&&node.chain.member_counters().oracle_checks>0,"FN-3: the import ran the member oracle");
            let receipt=rpc(&mut node,"eth_getTransactionReceipt",serde_json::json!([hash]));assert!(receipt.get("error").is_none(),"{receipt}");assert_eq!(receipt["result"]["status"],"0x1");
            assert_eq!(receipt["result"]["gasUsed"],"0x5208");assert_eq!(receipt["result"]["logs"],serde_json::json!([]),"no creation-fee annotation");
            assert_eq!(balance(&node,to),U256::from(1));
            let head_hash=node.chain.head;let root=node.chain.head().header.state_root;if stored{node.checkpoint_now().unwrap();}drop(node);
            let mut reopened=pocold::node::Node::open(node_config(&dir,stored),node_spec(&cfg)).unwrap();assert_eq!(reopened.chain.head,head_hash);assert_eq!(reopened.chain.head().header.state_root,root);
            assert_eq!(rpc(&mut reopened,"eth_getTransactionReceipt",serde_json::json!([hash])),receipt);
        }
    }

    /// At a full ACCT_CAP the estimate and the pool refuse a creating transfer with the cap halt (AcctCap), while
    /// eth_call stays a query and a no-sender read is estimated.
    #[test]
    fn estimation_and_pool_refuse_a_creation_at_a_full_cap_but_an_unpriced_call_remains_a_query(){
        let dir=Temp::new();let cfg=node_cfg(|c|c.acct_cap=8);let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        let fills:Vec<_>=(0..5u8).map(|i|node_tx(&node,&alice,u64::from(i),new_address(130+i),21000)).collect();
        let b=solve(&node,fills,cfg.g_ts+4);assert!(node.import(b,None).unwrap());assert_eq!(node.chain.head().summary.as_ref().unwrap().user_accounts,8);
        let to=new_address(122);
        let raw=node_tx(&node,&alice,5,to,21000);assert_eq!(node.submit_tx(raw,false).unwrap_err(),"-32000 pending state would exceed a cap (AcctCap)");assert!(node.pool.txs.is_empty());
        let request=serde_json::json!([{"from":alice.address(),"to":to,"value":"0x1"},"latest"]);
        let estimate=rpc(&mut node,"eth_estimateGas",request.clone());assert_eq!(estimate["error"]["code"],-32000);assert_eq!(estimate["error"]["data"]["reason"],"AcctCap","{estimate}");
        let call=rpc(&mut node,"eth_call",request);assert_eq!(call["result"],"0x");
        let read=rpc(&mut node,"eth_estimateGas",serde_json::json!([{"to":devnet::account_key("bob").address()},"latest"]));assert!(read.get("error").is_none(),"{read}");
    }

    /// An EIP-2930 (type 1) envelope with an empty access list: 0x01 || RLP([chainId, nonce, gasPrice,
    /// gas, to, value, data, accessList, yParity, r, s]).
    fn sign_2930(t:&Tx,key:&pocol_lp4_execution::txsign::Key)->Vec<u8>{
        use pocold::rlp::{encode_bytes,encode_list_payload};
        let uint=|v:U256,p:&mut Vec<u8>|{let b=v.to_be_bytes::<32>();let i=b.iter().position(|x|*x!=0).unwrap_or(32);encode_bytes(&b[i..],p)};
        let list=|p:&[u8]|{let mut o=Vec::new();encode_list_payload(p,&mut o);o};
        let mut p=Vec::new();uint(U256::from(t.chain_id),&mut p);uint(U256::from(t.nonce),&mut p);uint(t.max_fee,&mut p);uint(U256::from(t.gas),&mut p);
        match t.to{Some(a)=>encode_bytes(a.as_slice(),&mut p),None=>encode_bytes(&[],&mut p)}
        uint(t.value,&mut p);encode_bytes(&t.data,&mut p);p.extend(list(&[]));
        let sig=key.sign_hash(&revm::primitives::keccak256([&[1u8][..],&list(&p)].concat()));
        uint(U256::from(sig[64]),&mut p);uint(U256::from_be_slice(&sig[..32]),&mut p);uint(U256::from_be_slice(&sig[32..64]),&mut p);
        [&[1u8][..],&list(&p)].concat()
    }


    /// FN-2a for transaction types 0, 1 and 2: a transfer creating the last free account (ACCT_CAP 4, three genesis
    /// accounts), signed with a plain 21000-gas wallet maximum, is included and pays exactly 21000·effective_price plus
    /// its value: no burn, so no bound beyond the gas the sender signed. (Under D-V3-21 option A it halted with
    /// CreationFee: a 21000-gas maximum could not carry the last unit's burn.)
    #[test]
    fn the_last_free_account_costs_only_gas_for_every_type(){
        let alice=devnet::account_key("alice");let value=U256::from(10u128.pow(21));let (max_fee,base)=(200u64,100u64);
        for kind in [0u8,1,2]{
            let effective=if kind==2{base+7}else{max_fee};let tip=effective-base;
            let n=net(|c|c.acct_cap=4);let db=n.genesis.state();assert_eq!(count(db).user_accounts,3);
            let to=new_address(140+kind);let t=Tx{chain_id:777938,nonce:0,max_priority:U256::from(7),max_fee:U256::from(max_fee),gas:21000,to:Some(to),value,data:Default::default()};
            let raw=match kind{0=>t.sign_legacy(&alice),1=>sign_2930(&t,&alice),_=>t.sign_1559(&alice)};assert_eq!(wire::decode_for_profile(&raw,&n.profile).unwrap().kind(),kind);
            let o=run(&n,db,&[raw]);let lost=db.accounts[&alice.address()].info.balance-o.state().accounts[&alice.address()].info.balance;
            assert!(o.halts().is_empty(),"type {kind}");assert_eq!(o.commitments().gas_used,21000);assert_eq!(o.tips(),U256::from(21000*tip));
            assert_eq!(lost,U256::from(21000*effective)+value,"type {kind}: gas and value only");assert_eq!(o.state().accounts[&to].info.balance,value);
            assert_eq!(o.receipts()[0],receipts::encode(kind,true,21000,&[]).unwrap());assert_eq!(count(o.state()).user_accounts,4);
            assert_eq!(sum(db)-sum(o.state()),U512::from(21000*base));
        }
    }

    /// A 1559 transfer with explicit fee fields, signed by `key`.
    fn priced_tx(key:&pocol_lp4_execution::txsign::Key,nonce:u64,to:Address,value:U256,gas:u64,max_fee:U256)->Vec<u8>{
        Tx{chain_id:777938,nonce,max_priority:U256::from(7),max_fee,gas,to:Some(to),value,data:Default::default()}.sign_1559(key)
    }
    fn next_base(node:&pocold::node::Node)->U256{let head=node.chain.full_entry(&node.chain.head).unwrap();node.chain.child_ctx(&head,0).unwrap().base_fee}
    fn balance(node:&pocold::node::Node,a:Address)->U256{node.chain.view_of(&node.chain.head).unwrap().account(&a).map(|x|x.info.balance).unwrap_or_default()}
    fn quantity(v:&serde_json::Value)->U256{U256::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"),16).unwrap()}


    /// Without a creation fee eth_estimateGas needs only the gas: transfers to new accounts are estimated within the
    /// search's 1000-gas resolution of 21000 up to the last free account (ACCT_CAP 8), and a plain 21000-gas wallet
    /// transfer creating it is admitted, included and pays exactly 21000·price + value. The next one is AcctCap.
    #[test]
    fn estimated_creations_need_only_gas_up_to_the_last_free_account(){
        let dir=Temp::new();let cfg=node_cfg(|c|c.acct_cap=8);
        let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        assert_eq!(node.chain.head().summary.as_ref().unwrap().user_accounts,3);
        let max_fee=U256::from(100_000_000_000u64);
        let request=|to:Address|serde_json::json!([{"from":alice.address(),"to":to,"value":"0x1","maxFeePerGas":format!("{max_fee:#x}"),"maxPriorityFeePerGas":"0x7"},"latest"]);
        let estimate=|node:&mut pocold::node::Node,to:Address|{let e=rpc(node,"eth_estimateGas",request(to));assert!(e.get("error").is_none(),"{e}");quantity(&e["result"]).to::<u64>()};
        let mut fills=Vec::new();
        for i in 0..4u64{let to=new_address(150+i as u8);let gas=estimate(&mut node,to);assert!((21000..=22000).contains(&gas),"{gas}");
            let raw=priced_tx(&alice,i,to,U256::from(1),21000,max_fee);node.submit_tx(raw.clone(),false).unwrap();fills.push(raw);}
        let p=node.chain.full_entry(&node.chain.head).unwrap();let selection=node.template_selection(&p,cfg.g_ts+4);assert_eq!(selection.txs,fills);
        let b=solve(&node,selection.txs,cfg.g_ts+4);assert!(node.import(b,None).unwrap());assert_eq!(node.chain.head().summary.as_ref().unwrap().user_accounts,7);
        let price=next_base(&node)+U256::from(7);let to=new_address(160);
        let gas=estimate(&mut node,to);assert!((21000..=22000).contains(&gas),"the last free account: {gas}");
        let raw=priced_tx(&alice,4,to,U256::from(1),21000,max_fee);let hash=node.submit_tx(raw.clone(),false).unwrap();
        let before=balance(&node,alice.address());let p=node.chain.full_entry(&node.chain.head).unwrap();let selection=node.template_selection(&p,cfg.g_ts+8);assert_eq!(selection.txs,vec![raw]);
        let b=solve(&node,selection.txs,cfg.g_ts+8);assert!(node.import(b,None).unwrap());
        let receipt=rpc(&mut node,"eth_getTransactionReceipt",serde_json::json!([hash]));assert_eq!(receipt["result"]["status"],"0x1","{receipt}");assert_eq!(receipt["result"]["gasUsed"],"0x5208");
        assert_eq!(receipt["result"]["logs"],serde_json::json!([]));
        assert_eq!(before-balance(&node,alice.address()),price*U256::from(21000)+U256::from(1));
        assert_eq!(node.chain.head().summary.as_ref().unwrap().user_accounts,8);
        let full=rpc(&mut node,"eth_estimateGas",request(new_address(161)));assert_eq!(full["error"]["data"]["reason"],"AcctCap","{full}");
    }

    /// Slot and code creations are estimated at their gas alone too: SSTORE(CALLER, 1) and an 80-byte deployment.
    #[test]
    fn estimated_slot_and_code_creations_need_only_gas(){
        let dir=Temp::new();let cfg=node_cfg(|_|{});let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();
        let x=deploy(&mut node,&[vec![0x60,1,0x33,0x55,0x00]],cfg.g_ts+4)[0];let alice=devnet::account_key("alice");
        let price=next_base(&node)+U256::from(7);
        for (to,data) in [(Some(x),vec![]),(None,init(&[0;80]))]{
            let mut call=serde_json::json!({"from":alice.address(),"data":format!("0x{}",data.iter().map(|b|format!("{b:02x}")).collect::<String>()),"maxFeePerGas":format!("{price:#x}"),"maxPriorityFeePerGas":"0x7"});
            if let Some(to)=to{call["to"]=serde_json::json!(to);}
            let e=rpc(&mut node,"eth_estimateGas",serde_json::json!([call,"latest"]));assert!(e.get("error").is_none(),"{e}");let gas=quantity(&e["result"]).to::<u64>();
            // SSTORE of a fresh slot is about 43k gas, the 80-byte deployment about 70k: no burn allowance is added.
            assert!(gas<100_000,"{gas}");
        }
    }

    /// The wallet engine on a v3 node, through Wallet::handle (G3b'): the status carries the v3 fields (bondRemaining, the
    /// reactivation clock) and the FN-2b seat fields, and no creation-burn field (FN-2a); a transfer quote signs the plain
    /// 21000 gas at the wallet's max fee, the confirmed transaction is exactly the reviewed one and lands; fee_bound is no
    /// longer a field; top-up and Rejoin mining without a record are refused with the reason. A fresh home is wallet only
    /// (the device role default), which refuses them first; transfers need no role.
    #[test]
    fn the_wallet_engine_on_a_v3_node_shows_the_v3_fields_and_signs_plain_transfers(){
        let dir=Temp::new();let cfg=node_cfg(|_|{});
        let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        let home_dir=Temp::new();let home=pocold::launcher::Home::open(&home_dir.0).unwrap();let key=home.key().unwrap();let me=key.address();
        let fund=priced_tx(&alice,0,me,U256::from(10u128.pow(18)),21_000,next_base(&node)*U256::from(2)+U256::from(7));node.submit_tx(fund.clone(),false).unwrap();
        let p=node.chain.full_entry(&node.chain.head).unwrap();let selection=node.template_selection(&p,cfg.g_ts+4);assert_eq!(selection.txs,vec![fund]);
        let b=solve(&node,selection.txs,cfg.g_ts+4);assert!(node.import(b,None).unwrap());assert_eq!(balance(&node,me),U256::from(10u128.pow(18)));
        let mut wallet=pocold::wallet::Wallet::new(&home).unwrap().without_network_checks();
        let status=wallet.status(&node);
        assert_eq!((&status["bondRemaining"],&status["registryStatus"],&status["seatsFull"],&status["removableSeats"],&status["registerReplaces"]),
            (&serde_json::Value::Null,&serde_json::json!("none"),&serde_json::json!(false),&serde_json::json!(0),&serde_json::json!(false)),"{status}");
        assert_eq!(status["reactivation"],serde_json::json!({"lastAt":null,"cooldownBlocks":node.chain.spec.cp().C_react,"allowedFrom":null}),"{status}");
        for k in ["creationBurn","poolContested","reactivationBlocked","contestAvailable","probationSeatsFull"]{assert!(status.get(k).is_none(),"{k}: {status}");}
        let to=new_address(172);
        let send=serde_json::json!({"method":"quote_send","to":format!("{to:#x}"),"amount":"0.001"}).to_string();
        let q=wallet.handle(&mut node,&send);
        assert_eq!(q["type"],"quote","{q}");
        for k in ["creationBurn","feeBound","gasLimit"]{assert!(q.get(k).is_none(),"{k}: {q}");}
        let refused=wallet.handle(&mut node,&serde_json::json!({"method":"quote_send","to":format!("{to:#x}"),"amount":"0.001","fee_bound":"0.01"}).to_string());
        assert_eq!((refused["type"].as_str(),refused["message"].as_str()),(Some("error"),Some("Invalid wallet command")),"{refused}");
        assert_eq!(status["appMode"],"wallet","{status}");
        for raw in [r#"{"method":"quote_top_up"}"#,r#"{"method":"quote_rejoin"}"#]{
            let e=wallet.handle(&mut node,raw);assert_eq!((e["type"].as_str(),e["message"].as_str()),(Some("error"),Some(pocold::wallet::WALLET_ONLY)),"{raw}: {e}");
        }
        assert_eq!(wallet.handle(&mut node,r#"{"method":"set_mode","mode":"miner"}"#)["appMode"],"miner");
        let top=wallet.handle(&mut node,r#"{"method":"quote_top_up"}"#);
        assert!(top["type"]=="error"&&top["message"].as_str().unwrap().contains("Register first"),"{top}");
        let rejoin=wallet.handle(&mut node,r#"{"method":"quote_rejoin"}"#);
        assert!(rejoin["type"]=="error"&&rejoin["message"].as_str().unwrap().contains("Register first"),"{rejoin}");
        // Confirm a fresh quote: the pooled transaction is exactly the reviewed one (21000 gas) and lands.
        let q=wallet.handle(&mut node,&send);let max_fee=pocold::wallet::amount(q["maximumFee"].as_str().unwrap()).unwrap()/U256::from(21_000u64);
        let done=wallet.handle(&mut node,&serde_json::json!({"method":"confirm","quote_id":q["quoteId"]}).to_string());assert_eq!(done["type"],"submitted","{done}");
        let expected=Tx{chain_id:777938,nonce:0,max_priority:U256::from(1_000_000_000u64),max_fee,gas:21_000,to:Some(to),value:U256::from(10u128.pow(15)),data:Default::default()}.sign_1559(&key);
        let p=node.chain.full_entry(&node.chain.head).unwrap();let selection=node.template_selection(&p,cfg.g_ts+8);assert_eq!(selection.txs,vec![expected],"the signed transaction is the reviewed one");
        let before=balance(&node,me);let b=solve(&node,selection.txs,cfg.g_ts+8);assert!(node.import(b,None).unwrap());
        let lost=before-balance(&node,me);assert!(lost<=pocold::wallet::amount(q["maximumTotal"].as_str().unwrap()).unwrap()&&lost>U256::from(10u128.pow(15)),"{lost} {q}");
        assert_eq!(balance(&node,to),U256::from(10u128.pow(15)),"a new account receives the value; no creation fee");
    }

    /// Wallet UX-02 `max_send` on a v3 node through Wallet::handle: the largest ordinary transfer is the conservative
    /// spendable balance less exactly 21,000 x the wallet's maximum fee (exact wei, the approved reply fields); nothing
    /// is quoted, replaced, signed or pooled by it, so a reviewed quote still confirms; this account's pending outgoing
    /// transactions are reserved at gas limit x max fee + value and pending incoming funds are never counted; Review
    /// (quote_send) accepts the MAX amount and refuses a stale one after the balance dropped; a balance equal to the
    /// maximum fee, an empty account, invalid and unsupported recipients and an offline wallet are refused.
    #[test]
    fn the_wallet_max_send_reserves_the_maximum_fee_and_changes_nothing(){
        let dir=Temp::new();let cfg=node_cfg(|_|{});
        let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        let home_dir=Temp::new();let home=pocold::launcher::Home::open(&home_dir.0).unwrap();let me=home.key().unwrap().address();
        let clock=std::cell::Cell::new(cfg.g_ts);
        let mine=|node:&mut pocold::node::Node,want:usize|{clock.set(clock.get()+4);let p=node.chain.full_entry(&node.chain.head).unwrap();let selection=node.template_selection(&p,clock.get());
            assert_eq!(selection.txs.len(),want);let b=solve(node,selection.txs,clock.get());assert!(node.import(b,None).unwrap());};
        let mut wallet=pocold::wallet::Wallet::new(&home).unwrap().without_network_checks();
        let to=new_address(173);
        let max=|w:&mut pocold::wallet::Wallet,n:&mut pocold::node::Node,to:&str|w.handle(n,&serde_json::json!({"method":"max_send","to":to}).to_string());
        let send=|w:&mut pocold::wallet::Wallet,n:&mut pocold::node::Node,amount:&str|w.handle(n,&serde_json::json!({"method":"quote_send","to":format!("{to:#x}"),"amount":amount}).to_string());
        let wei=|v:&serde_json::Value,k:&str|pocold::wallet::amount(v[k].as_str().unwrap()).unwrap();
        let fee_now=|node:&pocold::node::Node|(next_base(node)*U256::from(2)+U256::from(1_000_000_000u64))*U256::from(21_000u64);
        let t=format!("{to:#x}");
        // An empty account: nothing to send.
        let e=max(&mut wallet,&mut node,&t);assert!(e["type"]=="error"&&e["message"].as_str().unwrap().starts_with("Not enough PCOL to send"),"{e}");
        let fund=priced_tx(&alice,0,me,U256::from(10u128.pow(18)),21_000,next_base(&node)*U256::from(2)+U256::from(7));node.submit_tx(fund,false).unwrap();
        mine(&mut node,1);
        // Normal: exact wei, the approved fields only.
        let (bal,cost)=(balance(&node,me),fee_now(&node));
        let m=max(&mut wallet,&mut node,&t);
        assert_eq!(m,serde_json::json!({"type":"max_send","to":t,"amount":pocold::wallet::coins(bal-cost),"amountWei":(bal-cost).to_string(),
            "maximumFee":pocold::wallet::coins(cost),"balance":pocold::wallet::coins(bal),"basisHeight":node.chain.head().height}),"{m}");
        // Read only: a reviewed quote survives MAX and still confirms; nothing was pooled by MAX.
        let q=send(&mut wallet,&mut node,"0.001");assert_eq!(q["type"],"quote","{q}");
        let pooled=node.pool.txs.len();
        assert_eq!(max(&mut wallet,&mut node,&t),m,"the same state gives the same answer");assert_eq!(node.pool.txs.len(),pooled,"MAX signs and pools nothing");
        let done=wallet.handle(&mut node,&serde_json::json!({"method":"confirm","quote_id":q["quoteId"]}).to_string());assert_eq!(done["type"],"submitted","the quote reviewed before MAX confirms: {done}");
        // Pending outgoing: reserved at gas limit x max fee + value (the pool's overdraft rule), not at its expected cost.
        let spendable=bal-U256::from(10u128.pow(15))-wei(&q,"maximumFee");
        let m3=max(&mut wallet,&mut node,&t);
        assert_eq!((m3["amountWei"].as_str().unwrap(),m3["balance"].as_str().unwrap()),((spendable-cost).to_string().as_str(),pocold::wallet::coins(spendable).as_str()),"{m3}");
        // Pending incoming: never counted.
        let gift=priced_tx(&alice,1,me,U256::from(5*10u128.pow(17)),21_000,next_base(&node)*U256::from(2)+U256::from(7));node.submit_tx(gift,false).unwrap();
        assert_eq!(max(&mut wallet,&mut node,&t),m3,"pending incoming funds do not raise MAX");
        // Review revalidates: the MAX amount is quoted as is (never changed), with the same maximum fee.
        let r=send(&mut wallet,&mut node,m3["amount"].as_str().unwrap());
        assert_eq!((&r["type"],&r["amount"],&r["maximumFee"],&r["maximumTotal"]),(&serde_json::json!("quote"),&m3["amount"],&m3["maximumFee"],&serde_json::json!(pocold::wallet::coins(spendable))),"{r}");
        // A stale MAX after another outgoing transfer is refused at review, not reduced.
        let q2=send(&mut wallet,&mut node,"0.002");
        assert_eq!(wallet.handle(&mut node,&serde_json::json!({"method":"confirm","quote_id":q2["quoteId"]}).to_string())["type"],"submitted");
        let stale=send(&mut wallet,&mut node,m3["amount"].as_str().unwrap());
        assert_eq!((stale["type"].as_str(),stale["message"].as_str()),(Some("error"),Some("Insufficient available balance for the amount and maximum fee")),"{stale}");
        mine(&mut node,3);
        // After inclusion: the new head balance (the gift now counts) and the head's fee.
        let (bal,cost)=(balance(&node,me),fee_now(&node));
        let m4=max(&mut wallet,&mut node,&t);assert_eq!((wei(&m4,"amount"),wei(&m4,"maximumFee"),m4["basisHeight"].as_u64()),(bal-cost,cost,Some(node.chain.head().height)),"{m4}");
        // A balance equal to the maximum fee leaves nothing to send: pool a transfer leaving exactly that.
        let leave=send(&mut wallet,&mut node,&pocold::wallet::coins(bal-cost-cost));
        assert_eq!(wallet.handle(&mut node,&serde_json::json!({"method":"confirm","quote_id":leave["quoteId"]}).to_string())["type"],"submitted");
        let e=max(&mut wallet,&mut node,&t);assert!(e["type"]=="error"&&e["message"].as_str().unwrap().starts_with("Not enough PCOL to send"),"{e}");
        // While a new head's revalidation is still to do, this account's own unmined transaction is in neither the pool
        // nor the pending state: MAX and Review wait instead of ignoring it; once settled it is reserved. The public path
        // (owner decision 5.2: no test hook in the library): the pool holds more than one revalidation slice when a new
        // head arrives (here a zero slice, Limits::pool_slice, and three pooled transactions), as a running node sees it
        // between its background steps. The unit test node::wallet_revalidation_tests covers the same waits.
        let key=home.key().unwrap();let nonce=node.pool_view().account(&me).map(|a|a.info.nonce).unwrap();
        let other=priced_tx(&alice,2,new_address(176),U256::from(1u64),21_000,next_base(&node)*U256::from(2)+U256::from(7));node.submit_tx(other,false).unwrap();
        let own=Tx{chain_id:777938,nonce,max_priority:U256::from(1_000_000_000u64),max_fee:cost/U256::from(21_000u64),gas:21_000,to:Some(to),value:U256::ZERO,data:Default::default()}.sign_1559(&key);
        node.submit_tx(own.clone(),false).unwrap();
        unsettled_head(&mut node,&clock);
        assert!(node.pool_pending()&&!node.pool.txs.iter().any(|(_,r)|r==&own),"the own transaction waits for revalidation");
        for e in [max(&mut wallet,&mut node,&t),send(&mut wallet,&mut node,"0.000000000000000001")]{
            assert_eq!(e["message"],"The node is still checking pending transactions after a new block. Try again in a moment.","{e}");
        }
        node.pool_settle();assert!(!node.pool_pending()&&node.pool.txs.iter().any(|(_,r)|r==&own),"settled");
        let e=max(&mut wallet,&mut node,&t);assert!(e["type"]=="error"&&e["message"].as_str().unwrap().starts_with("Not enough PCOL to send"),"the own transaction is reserved: {e}");
        // Recipients: the send screen's rule (full address, not zero, precompile, system program or contract).
        let contract=alice.address().create(3);
        let deploy=Tx{chain_id:777938,nonce:3,max_priority:U256::from(7),max_fee:next_base(&node)*U256::from(2)+U256::from(7),gas:200_000,to:None,value:U256::ZERO,
            data:Bytes::from(vec![0x60,0x00,0x60,0x00,0x53,0x60,0x01,0x60,0x00,0xf3])}.sign_1559(&alice);
        node.submit_tx(deploy,false).unwrap();mine(&mut node,4);
        assert!(node.chain.view_of(&node.chain.head).unwrap().account(&contract).is_some_and(|a|a.info.code.as_ref().is_some_and(|c|!c.is_empty())),"the fixture contract has code");
        for (bad,why) in [("0x1234","Enter the full 0x address (42 characters)"),(&format!("0x{}","zz".repeat(20)) as &str,"Invalid recipient address"),
            (&format!("{:#x}",Address::ZERO),"Cannot send to zero, precompile or reserved system addresses"),(&format!("{:#x}",Address::with_last_byte(1)),"Cannot send to zero, precompile or reserved system addresses"),
            (&format!("{:#x}",apply::program_address(0)),"Cannot send to zero, precompile or reserved system addresses"),(&format!("{contract:#x}"),"This send screen supports account transfers only")]{
            let e=max(&mut wallet,&mut node,bad);assert_eq!((e["type"].as_str(),e["message"].as_str()),(Some("error"),Some(why)),"{bad}: {e}");
        }
        // Offline (the engine's own checks, as for quote_send): refused before any arithmetic.
        let mut online=pocold::wallet::Wallet::new(&home).unwrap();
        let e=max(&mut online,&mut node,&t);assert_eq!(e["message"],"Connect to the network before sending","{e}");
    }

    /// Wallet UX-02: a bond is held by the registry, never in the account balance MAX starts from.
    #[test]
    fn the_wallet_max_send_never_counts_a_locked_bond(){
        let dir=Temp::new();let cfg=node_cfg(|_|{});
        let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        let home_dir=Temp::new();let home=pocold::launcher::Home::open(&home_dir.0).unwrap();let me=home.key().unwrap().address();
        let mut clock=cfg.g_ts;
        let mut mine=|node:&mut pocold::node::Node,want:usize|{clock+=4;let p=node.chain.full_entry(&node.chain.head).unwrap();let selection=node.template_selection(&p,clock);
            assert_eq!(selection.txs.len(),want);let b=solve(node,selection.txs,clock);assert!(node.import(b,None).unwrap());};
        let fund=priced_tx(&alice,0,me,U256::from(10u128.pow(18)),21_000,next_base(&node)*U256::from(2)+U256::from(7));node.submit_tx(fund,false).unwrap();
        mine(&mut node,1);
        let mut wallet=pocold::wallet::Wallet::new(&home).unwrap().without_network_checks();
        assert_eq!(wallet.handle(&mut node,r#"{"method":"set_mode","mode":"miner"}"#)["type"],"mode");
        let q=wallet.handle(&mut node,r#"{"method":"quote_register","bond":"0.5"}"#);assert_eq!(q["type"],"quote","{q}");
        assert_eq!(wallet.handle(&mut node,&serde_json::json!({"method":"confirm","quote_id":q["quoteId"]}).to_string())["type"],"submitted");
        mine(&mut node,1);
        let status=wallet.status(&node);assert_eq!(status["bondHeld"],"0.5","{status}");
        let m=wallet.handle(&mut node,&serde_json::json!({"method":"max_send","to":format!("{:#x}",new_address(174))}).to_string());
        let bal=balance(&node,me);
        assert_eq!((&m["balance"],&status["balance"]),(&serde_json::json!(pocold::wallet::coins(bal)),&serde_json::json!(pocold::wallet::coins(bal))),"{m}");
        assert!(bal<U256::from(5*10u128.pow(17)),"the 0.5 PCOL bond left the account: {bal}");
        assert_eq!(pocold::wallet::amount(m["amount"].as_str().unwrap()).unwrap()+pocold::wallet::amount(m["maximumFee"].as_str().unwrap()).unwrap(),bal,"{m}");
    }

    /// Owner decision 5.1 (2027-01), the engine side of one number format: the max_send answer's amountWei is exactly its
    /// `amount` (the canonical text both apps put in the field unchanged), Review (quote_send) with that text quotes the
    /// same wei with the same maximum fee, and the transaction Confirm signs, the pool holds and the chain includes
    /// carries exactly that value, the recipient receiving it. MAX follows the fee of each new head (a reviewed amount is
    /// never changed), a recipient change answers the same amount for the new recipient, another account has its own
    /// basis, and this account's pooled and deferred (parked for the next block) transactions are each deducted exactly
    /// once, at gas limit x max fee + value, while unconfirmed incoming funds count for nothing.
    #[test]
    fn the_wallet_max_send_wei_is_the_field_the_review_and_the_signed_value(){
        let dir=Temp::new();let cfg=node_cfg(|c|{c.accounts.push(("filler".into(),U256::from(10u128.pow(24))));});
        let gl=node_spec(&cfg).cp().GAS_LIMIT;
        let mut config=node_config(&dir,false);config.limits.pool_gas_max=Some(gl+42_000);
        let mut node=pocold::node::Node::open(config,node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        let home_dir=Temp::new();let home=pocold::launcher::Home::open(&home_dir.0).unwrap();let key=home.key().unwrap();let me=key.address();
        let clock=std::cell::Cell::new(cfg.g_ts);
        let mine=|node:&mut pocold::node::Node,want:usize|{clock.set(clock.get()+4);let p=node.chain.full_entry(&node.chain.head).unwrap();let selection=node.template_selection(&p,clock.get());
            assert_eq!(selection.txs.len(),want);let b=solve(node,selection.txs.clone(),clock.get());assert!(node.import(b,None).unwrap());selection.txs};
        let mut wallet=pocold::wallet::Wallet::new(&home).unwrap().without_network_checks();
        let (r1,r2)=(new_address(177),new_address(178));let (t1,t2)=(format!("{r1:#x}"),format!("{r2:#x}"));
        let max=|w:&mut pocold::wallet::Wallet,n:&mut pocold::node::Node,to:&str|w.handle(n,&serde_json::json!({"method":"max_send","to":to}).to_string());
        let wei=|v:&serde_json::Value,k:&str|pocold::wallet::amount(v[k].as_str().unwrap()).unwrap();
        let fee_now=|node:&pocold::node::Node|(next_base(node)*U256::from(2)+U256::from(1_000_000_000u64))*U256::from(21_000u64);
        let fund=|node:&mut pocold::node::Node,nonce:u64|{let raw=priced_tx(&alice,nonce,me,U256::from(10u128.pow(18)),21_000,next_base(node)*U256::from(2)+U256::from(7));node.submit_tx(raw,false).unwrap();};
        fund(&mut node,0);mine(&mut node,1);
        // The field is the answer's amount; its wei is amountWei; Review quotes exactly it; Confirm signs exactly it.
        let bal=balance(&node,me);let m=max(&mut wallet,&mut node,&t1);assert_eq!(m["type"],"max_send","{m}");
        let field=m["amount"].as_str().unwrap().to_string();
        assert!(!field.contains(',')&&field.bytes().all(|c|c.is_ascii_digit()||c==b'.'),"canonical digits and a point: {field}");
        assert_eq!((pocold::wallet::amount(&field).unwrap().to_string(),wei(&m,"amount")+wei(&m,"maximumFee")),(m["amountWei"].as_str().unwrap().to_string(),bal),"{m}");
        let q=wallet.handle(&mut node,&serde_json::json!({"method":"quote_send","to":t1,"amount":field}).to_string());
        assert_eq!((q["type"].as_str(),q["amount"].as_str(),&q["maximumFee"],wei(&q,"maximumTotal")),(Some("quote"),Some(field.as_str()),&m["maximumFee"],bal),"{q}");
        let done=wallet.handle(&mut node,&serde_json::json!({"method":"confirm","quote_id":q["quoteId"]}).to_string());assert_eq!(done["type"],"submitted","{done}");
        let value=U256::from_str_radix(m["amountWei"].as_str().unwrap(),10).unwrap();
        let expected=Tx{chain_id:777938,nonce:0,max_priority:U256::from(1_000_000_000u64),max_fee:wei(&m,"maximumFee")/U256::from(21_000u64),gas:21_000,to:Some(r1),value,data:Default::default()}.sign_1559(&key);
        assert_eq!(mine(&mut node,1),vec![expected],"the signed and included transaction carries exactly amountWei");
        assert_eq!(balance(&node,r1),value,"the recipient receives exactly amountWei");
        assert!(balance(&node,me)<=wei(&m,"maximumFee"),"only the unused part of the reserved fee is left: {}",balance(&node,me));
        // The fee of each new head: MAX follows it exactly; an amount reviewed at another fee is quoted unchanged or refused.
        fund(&mut node,1);mine(&mut node,1);
        let (bal,f1)=(balance(&node,me),fee_now(&node));let m1=max(&mut wallet,&mut node,&t1);
        assert_eq!((wei(&m1,"amount"),wei(&m1,"maximumFee")),(bal-f1,f1),"{m1}");
        clock.set(clock.get()+4);let b=solve(&node,Vec::new(),clock.get());assert!(node.import(b,None).unwrap());
        let (bal2,f2)=(balance(&node,me),fee_now(&node));assert_eq!(bal2,bal);assert_ne!(f1,f2,"an empty block changes the next base fee");
        let m2=max(&mut wallet,&mut node,&t1);assert_eq!((wei(&m2,"amount"),wei(&m2,"maximumFee")),(bal-f2,f2),"{m2}");
        let (lower,higher)=if f2<f1{(&m1,&m2)}else{(&m2,&m1)};
        let ok=wallet.handle(&mut node,&serde_json::json!({"method":"quote_send","to":t1,"amount":lower["amount"]}).to_string());
        assert_eq!((ok["type"].as_str(),&ok["amount"]),(Some("quote"),&lower["amount"]),"the smaller MAX is quoted unchanged: {ok}");
        let stale=wallet.handle(&mut node,&serde_json::json!({"method":"quote_send","to":t1,"amount":higher["amount"]}).to_string());
        if f2<f1{assert_eq!(stale["type"],"quote","the fee fell: the earlier MAX still fits, unchanged: {stale}")}
        else{assert_eq!(stale["message"],"Insufficient available balance for the amount and maximum fee","the fee rose: the earlier MAX is refused, not reduced: {stale}")}
        assert_eq!(wallet.handle(&mut node,r#"{"method":"cancel"}"#)["type"],"cancelled");
        // Another recipient: the same amount, answered for it. Another account: its own basis (nothing yet).
        let m3=max(&mut wallet,&mut node,&t2);assert_eq!((&m3["to"],&m3["amount"],&m3["amountWei"]),(&serde_json::json!(t2),&m2["amount"],&m2["amountWei"]),"{m3}");
        let other_dir=Temp::new();let other=pocold::launcher::Home::open(&other_dir.0).unwrap();
        let mut second=pocold::wallet::Wallet::new(&other).unwrap().without_network_checks();
        let e=max(&mut second,&mut node,&t1);assert!(e["type"]=="error"&&e["message"].as_str().unwrap().starts_with("Not enough PCOL to send"),"{e}");
        assert_eq!(max(&mut wallet,&mut node,&t1),m2,"the other account's request changes nothing for this one");
        // Pooled and deferred (parked) outgoing transactions, each deducted once at its worst case; incoming ignored.
        let (c1,c2)=(fee_now(&node)/U256::from(21_000u64),fee_now(&node)/U256::from(21_000u64)+U256::from(3u64));
        let pooled=Tx{chain_id:777938,nonce:1,max_priority:U256::from(1_000_000_000u64),max_fee:c1,gas:21_000,to:Some(r2),value:U256::from(10u128.pow(17)),data:Default::default()}.sign_1559(&key);
        node.submit_tx(pooled,false).unwrap();
        node.submit_tx(priced_tx(&alice,2,me,U256::from(5*10u128.pow(17)),21_000,next_base(&node)*U256::from(2)+U256::from(7)),false).unwrap();
        node.submit_tx(priced_tx(&devnet::account_key("filler"),0,r2,U256::from(1u64),gl,next_base(&node)*U256::from(2)+U256::from(7)),false).unwrap();
        let deferred=Tx{chain_id:777938,nonce:2,max_priority:U256::from(1_000_000_000u64),max_fee:c2,gas:21_000,to:Some(r2),value:U256::from(2*10u128.pow(17)),data:Default::default()}.sign_1559(&key);
        assert_eq!(node.submit_tx(deferred.clone(),false).unwrap_err(),pocold::node::POOL_PARKED,"held for the next block");
        assert!(node.pool_parked().contains(&deferred));
        let committed=U256::from(21_000u64)*c1+U256::from(10u128.pow(17))+U256::from(21_000u64)*c2+U256::from(2*10u128.pow(17));
        let m4=max(&mut wallet,&mut node,&t1);
        assert_eq!((wei(&m4,"balance"),wei(&m4,"amount"),wei(&m4,"maximumFee")),(bal-committed,bal-committed-fee_now(&node),fee_now(&node)),"each once: {m4}");
        let r=wallet.handle(&mut node,&serde_json::json!({"method":"quote_send","to":t1,"amount":m4["amount"]}).to_string());
        assert_eq!((r["type"].as_str(),&r["amount"],wei(&r,"maximumTotal")),(Some("quote"),&m4["amount"],bal-committed),"{r}");
        let over=wallet.handle(&mut node,&serde_json::json!({"method":"quote_send","to":t1,"amount":pocold::wallet::coins(wei(&m4,"amount")+U256::from(1u64))}).to_string());
        assert_eq!(over["message"],"Insufficient available balance for the amount and maximum fee","one wei more: {over}");
    }

    /// Wallet UX-02 review basis on the other Wallet::quote callers: registration and bond top-up keep working on the
    /// conservative basis (with this account's own transfer pending, and exactly at its boundary); an amount covered
    /// only by an unconfirmed incoming transfer is refused at Review, as the pool's overdraft rule refuses the same
    /// signed transaction at Confirm (so no quote that could have been submitted is lost); and while the pool is being
    /// revalidated they ask to try again a moment later, then work.
    #[test]
    fn registration_and_top_up_keep_working_on_the_conservative_review_basis(){
        let dir=Temp::new();let cfg=node_cfg(|_|{});
        let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        let home_dir=Temp::new();let home=pocold::launcher::Home::open(&home_dir.0).unwrap();let key=home.key().unwrap();let me=key.address();
        let clock=std::cell::Cell::new(cfg.g_ts);
        let mine=|node:&mut pocold::node::Node,want:usize|{clock.set(clock.get()+4);let p=node.chain.full_entry(&node.chain.head).unwrap();let selection=node.template_selection(&p,clock.get());
            assert_eq!(selection.txs.len(),want);let b=solve(node,selection.txs,clock.get());assert!(node.import(b,None).unwrap());};
        // A new head with revalidation still to do (the public path, owner decision 5.2): two of alice's transfers pooled.
        let mut alice_nonce=1u64;
        let unsettled=|node:&mut pocold::node::Node,nonce:&mut u64|{
            for _ in 0..2{let raw=priced_tx(&alice,*nonce,new_address(176),U256::from(1u64),21_000,next_base(node)*U256::from(2)+U256::from(7));node.submit_tx(raw,false).unwrap();*nonce+=1;}
            unsettled_head(node,&clock);};
        let fund=priced_tx(&alice,0,me,U256::from(10u128.pow(18)),21_000,next_base(&node)*U256::from(2)+U256::from(7));node.submit_tx(fund,false).unwrap();
        mine(&mut node,1);
        let mut wallet=pocold::wallet::Wallet::new(&home).unwrap().without_network_checks();
        assert_eq!(wallet.handle(&mut node,r#"{"method":"set_mode","mode":"miner"}"#)["type"],"mode");
        let confirm=|w:&mut pocold::wallet::Wallet,n:&mut pocold::node::Node,q:&serde_json::Value|w.handle(n,&serde_json::json!({"method":"confirm","quote_id":q["quoteId"]}).to_string());
        let wei=|v:&serde_json::Value,k:&str|pocold::wallet::amount(v[k].as_str().unwrap()).unwrap();
        const WAIT:&str="The node is still checking pending transactions after a new block. Try again in a moment.";
        // Revalidation still to do: registration waits, then works once settled.
        unsettled(&mut node,&mut alice_nonce);
        assert_eq!(wallet.handle(&mut node,r#"{"method":"quote_register","bond":"0.5"}"#)["message"],WAIT);
        node.pool_settle();assert!(!node.pool_pending());
        // This account's own transfer pending: registration with a bond is quoted, confirmed and included.
        let t=wallet.handle(&mut node,&serde_json::json!({"method":"quote_send","to":format!("{:#x}",new_address(175)),"amount":"0.1"}).to_string());
        assert_eq!(confirm(&mut wallet,&mut node,&t)["type"],"submitted");
        let q=wallet.handle(&mut node,r#"{"method":"quote_register","bond":"0.5"}"#);assert_eq!(q["type"],"quote","{q}");
        assert_eq!(confirm(&mut wallet,&mut node,&q)["type"],"submitted");
        mine(&mut node,4);
        let status=wallet.status(&node);assert_eq!((&status["registryStatus"],&status["bondHeld"]),(&serde_json::json!("probation"),&serde_json::json!("0.5")),"{status}");
        // Top-up: waits during revalidation, then quoted, confirmed and included.
        unsettled(&mut node,&mut alice_nonce);
        assert_eq!(wallet.handle(&mut node,r#"{"method":"quote_top_up","amount":"0.001"}"#)["message"],WAIT);
        node.pool_settle();assert!(!node.pool_pending());
        let q=wallet.handle(&mut node,r#"{"method":"quote_top_up","amount":"0.001"}"#);assert_eq!(q["type"],"quote","{q}");
        assert_eq!(confirm(&mut wallet,&mut node,&q)["type"],"submitted");
        mine(&mut node,3);
        assert_eq!(wallet.status(&node)["bondHeld"],"0.501");
        // Exactly at the boundary: the whole balance less the maximum fee is quoted; one wei more is not.
        let probe=wallet.handle(&mut node,r#"{"method":"quote_top_up","amount":"0.001"}"#);let cost=wei(&probe,"maximumFee");
        let bal=balance(&node,me);
        let edge=wallet.handle(&mut node,&serde_json::json!({"method":"quote_top_up","amount":pocold::wallet::coins(bal-cost)}).to_string());
        assert_eq!((edge["type"].as_str(),wei(&edge,"maximumTotal")),(Some("quote"),bal),"{edge}");
        let over=wallet.handle(&mut node,&serde_json::json!({"method":"quote_top_up","amount":pocold::wallet::coins(bal-cost+U256::from(1))}).to_string());
        assert_eq!(over["message"],"Insufficient available balance for the amount and maximum fee","{over}");
        // Covered only by an unconfirmed incoming transfer: refused at Review, and the pool refuses the same signed
        // top-up at Confirm too (the overdraft rule), so the stricter Review loses nothing that could be submitted.
        let gift=priced_tx(&alice,alice_nonce,me,U256::from(10u128.pow(17)),21_000,next_base(&node)*U256::from(2)+U256::from(7));node.submit_tx(gift,false).unwrap();
        let more=bal-cost+U256::from(10u128.pow(16));
        let r=wallet.handle(&mut node,&serde_json::json!({"method":"quote_top_up","amount":pocold::wallet::coins(more)}).to_string());
        assert_eq!(r["message"],"Insufficient available balance for the amount and maximum fee","{r}");
        let fee=cost/U256::from(1_000_000u64);
        let nonce=node.pool_view().account(&me).map(|a|a.info.nonce).unwrap();
        let signed=Tx{chain_id:777938,nonce,max_priority:U256::from(1_000_000_000u64),max_fee:fee,gas:1_000_000,to:Some(apply::program_address(0)),value:more,
            data:Bytes::from(revm::primitives::keccak256("topUp()")[..4].to_vec())}.sign_1559(&key);
        assert_eq!(node.submit_tx(signed,false).unwrap_err(),pocold::node::POOL_OVERDRAFT,"the pool refuses what Review now refuses");
    }

    /// V3-08 in the wallet engine (G3b' review): the registry takes one maintenance operation per identity per block, so
    /// while a confirmed top-up is still in the node's pool the status hides Top up bond and a second quote_top_up is
    /// refused with the reason (a second would revert and cost its fee); once the top-up is included both return. Another
    /// sender's pooled topUp() does not count.
    #[test]
    fn the_wallet_offers_no_second_top_up_while_one_is_pending(){
        let dir=Temp::new();let cfg=node_cfg(|_|{});
        let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        let home_dir=Temp::new();let home=pocold::launcher::Home::open(&home_dir.0).unwrap();let me=home.key().unwrap().address();
        let mut clock=cfg.g_ts;
        let mut mine=|node:&mut pocold::node::Node,want:usize|{clock+=4;let p=node.chain.full_entry(&node.chain.head).unwrap();let selection=node.template_selection(&p,clock);
            assert_eq!(selection.txs.len(),want);let b=solve(node,selection.txs,clock);assert!(node.import(b,None).unwrap());};
        let fund=priced_tx(&alice,0,me,U256::from(10u128.pow(18)),21_000,next_base(&node)*U256::from(2)+U256::from(7));node.submit_tx(fund,false).unwrap();
        mine(&mut node,1);
        let mut wallet=pocold::wallet::Wallet::new(&home).unwrap().without_network_checks();
        assert_eq!(wallet.handle(&mut node,r#"{"method":"set_mode","mode":"miner"}"#)["type"],"mode","the device mines only as wallet and miner");
        let q=wallet.handle(&mut node,r#"{"method":"quote_register"}"#);assert_eq!((q["type"].as_str(),q["amount"].as_str()),(Some("quote"),Some("0")),"{q}");
        let done=wallet.handle(&mut node,&serde_json::json!({"method":"confirm","quote_id":q["quoteId"]}).to_string());assert_eq!(done["type"],"submitted","{done}");
        mine(&mut node,1);
        let status=wallet.status(&node);
        assert_eq!((&status["registryStatus"],&status["topUpAvailable"],&status["bondRemaining"]),(&serde_json::json!("probation"),&serde_json::json!(true),&serde_json::json!("20")),"{status}");
        let q=wallet.handle(&mut node,r#"{"method":"quote_top_up","amount":"0.001"}"#);assert_eq!(q["type"],"quote","{q}");
        assert!(q["note"].as_str().unwrap().contains("one bond top-up or reward-address change per identity per block"),"{q}");
        let done=wallet.handle(&mut node,&serde_json::json!({"method":"confirm","quote_id":q["quoteId"]}).to_string());assert_eq!(done["type"],"submitted","{done}");
        assert!(pocold::wallet::pending_maintenance(&node.chain,me,node.pool.sender_raw(me)),"the pooled top-up is this account's maintenance operation");
        assert_eq!(wallet.status(&node)["topUpAvailable"],false,"Top up bond is hidden while the top-up is pending");
        let again=wallet.handle(&mut node,r#"{"method":"quote_top_up","amount":"0.001"}"#);
        assert!(again["type"]=="error"&&again["message"].as_str().unwrap().contains("still pending"),"{again}");
        // Another sender's topUp() in the pool is not this account's.
        let other=Tx{chain_id:777938,nonce:1,max_priority:U256::from(7),max_fee:next_base(&node)*U256::from(2)+U256::from(7),gas:1_000_000,to:Some(apply::program_address(0)),value:U256::from(1),
            data:Bytes::from(revm::primitives::keccak256("topUp()")[..4].to_vec())}.sign_1559(&alice);
        assert!(!pocold::wallet::pending_maintenance(&node.chain,me,[other.as_slice()].into_iter()));
        assert!(pocold::wallet::pending_maintenance(&node.chain,alice.address(),[other.as_slice()].into_iter()));
        mine(&mut node,1);
        let status=wallet.status(&node);
        assert_eq!((&status["topUpAvailable"],&status["bondHeld"]),(&serde_json::json!(true),&serde_json::json!("0.001")),"included: Top up bond returns {status}");
        assert_eq!(wallet.handle(&mut node,r#"{"method":"quote_top_up","amount":"0.001"}"#)["type"],"quote");
    }

    /// The device role (owner decision of 2026-11-16) in the wallet engine the Android and Windows apps run: a fresh home is
    /// wallet only, which validates but refuses every mining action (mining on, registration, top-up) with the wallet-only
    /// reason; Wallet and miner stores the role and allows them as before; switching back to wallet only stops the
    /// running miner at once, hides Rejoin and Top up, drops the reviewed top-up and refuses mining again; and the role
    /// survives a restart of the engine on the same home, which always starts with mining off. A miner found running in
    /// wallet-only mode (as an earlier stored "mining on" could leave it) is turned off by the engine loop.
    #[test]
    fn the_wallet_engine_is_wallet_only_until_the_user_chooses_miner(){
        let dir=Temp::new();let cfg=node_cfg(|_|{});
        let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        let home_dir=Temp::new();let home=pocold::launcher::Home::open(&home_dir.0).unwrap();let key=home.key().unwrap();let me=key.address();
        let mode_file=home_dir.0.join(pocold::wallet::MODE_FILE);
        let mut clock=cfg.g_ts;
        let mut mine=|node:&mut pocold::node::Node,want:usize|{clock+=4;let p=node.chain.full_entry(&node.chain.head).unwrap();let selection=node.template_selection(&p,clock);
            assert_eq!(selection.txs.len(),want);let b=solve(node,selection.txs,clock);assert!(node.import(b,None).unwrap());};
        let fund=priced_tx(&alice,0,me,U256::from(10u128.pow(18)),21_000,next_base(&node)*U256::from(2)+U256::from(7));node.submit_tx(fund,false).unwrap();
        mine(&mut node,1);
        let mut wallet=pocold::wallet::Wallet::new(&home).unwrap().without_network_checks();
        let s=wallet.status(&node);
        assert_eq!((&s["appMode"],&s["miningEnabled"]),(&serde_json::json!("wallet"),&serde_json::json!(false)),"the default is wallet only: {s}");
        assert!(s["miningState"].as_str().unwrap().starts_with("Wallet only — this device validates blocks and never mines"),"{s}");
        assert_eq!(s["roleWarning"],"","an unregistered account has nothing to be warned about: {s}");
        assert!(!mode_file.exists(),"the default needs no file");
        let refused=|r:serde_json::Value|{assert_eq!((r["type"].as_str(),r["message"].as_str()),(Some("error"),Some(pocold::wallet::WALLET_ONLY)),"{r}");};
        // Wallet only: the wallet-only reason, not the eligibility one, and nothing is quoted.
        refused(wallet.handle(&mut node,r#"{"method":"mining","enabled":true}"#));
        refused(wallet.handle(&mut node,r#"{"method":"quote_register"}"#));
        assert!(node.cfg.miner.is_none());
        assert_eq!(wallet.handle(&mut node,r#"{"method":"mining","enabled":false}"#)["type"],"mining","turning mining off is always allowed");
        // Wallet and miner: stored, and mining works as before (off until enabled; registration first).
        let m=wallet.handle(&mut node,r#"{"method":"set_mode","mode":"miner"}"#);
        assert_eq!((&m["type"],&m["appMode"],&m["miningEnabled"]),(&serde_json::json!("mode"),&serde_json::json!("miner"),&serde_json::json!(false)),"{m}");
        assert_eq!(std::fs::read(&mode_file).unwrap(),br#"{"mode":"miner"}"#);
        assert_eq!(pocold::wallet::read_mode(&home_dir.0),pocold::wallet::AppMode::Miner);
        let e=wallet.handle(&mut node,r#"{"method":"mining","enabled":true}"#);assert!(e["message"].as_str().unwrap().contains("not eligible"),"{e}");
        let q=wallet.handle(&mut node,r#"{"method":"quote_register"}"#);assert_eq!(q["type"],"quote","{q}");
        assert_eq!(wallet.handle(&mut node,&serde_json::json!({"method":"confirm","quote_id":q["quoteId"]}).to_string())["type"],"submitted");
        mine(&mut node,1);
        let s=wallet.status(&node);assert_eq!((&s["miningEligible"],&s["topUpAvailable"]),(&serde_json::json!(true),&serde_json::json!(true)),"{s}");
        let on=wallet.handle(&mut node,r#"{"method":"mining","enabled":true}"#);assert_eq!((&on["type"],&on["miningEnabled"]),(&serde_json::json!("mining"),&serde_json::json!(true)),"{on}");
        assert!(node.cfg.miner.as_ref().is_some_and(|k|k.address()==me),"the node mines with this account");
        assert_eq!(wallet.status(&node)["roleWarning"],"","a miner-mode member is not warned");
        // A role that cannot be saved (here a directory at app-mode.json; full or read-only storage alike). Wallet only
        // stops mining and drops a reviewed top-up all the same; wallet and miner then changes nothing.
        let top=wallet.handle(&mut node,r#"{"method":"quote_top_up","amount":"0.001"}"#);assert_eq!(top["type"],"quote","{top}");
        std::fs::remove_file(&mode_file).unwrap();std::fs::create_dir(&mode_file).unwrap();std::fs::write(mode_file.join("x"),b"x").unwrap();
        let failed=wallet.handle(&mut node,r#"{"method":"set_mode","mode":"wallet"}"#);
        assert_eq!(failed["type"],"error","{failed}");assert!(failed["message"].as_str().unwrap().starts_with(pocold::wallet::WALLET_ONLY_NOT_SAVED),"{failed}");
        assert!(node.cfg.miner.is_none(),"a switch to wallet only stops mining even when it cannot be saved");
        assert_eq!(wallet.mode(),pocold::wallet::AppMode::Wallet);
        let s=wallet.status(&node);assert_eq!((&s["appMode"],&s["miningEnabled"],&s["appModeSaved"]),(&serde_json::json!("wallet"),&serde_json::json!(false),&serde_json::json!(false)),"{s}");
        let late=wallet.handle(&mut node,&serde_json::json!({"method":"confirm","quote_id":top["quoteId"]}).to_string());
        assert_eq!(late["message"],"Review a transaction first","the reviewed top-up was dropped: {late}");
        refused(wallet.handle(&mut node,r#"{"method":"mining","enabled":true}"#));
        assert!(wallet.advance(&mut node).is_none());assert!(node.cfg.miner.is_none());
        let failed=wallet.handle(&mut node,r#"{"method":"set_mode","mode":"miner"}"#);
        assert!(failed["message"].as_str().unwrap().starts_with("The device role could not be saved"),"{failed}");
        assert_eq!(wallet.mode(),pocold::wallet::AppMode::Wallet,"an unsaved wallet-and-miner choice changes nothing");
        assert!(!wallet.mode_saved(),"the unsaved wallet-only role is still reported as unsaved");
        refused(wallet.handle(&mut node,r#"{"method":"mining","enabled":true}"#));
        std::fs::remove_dir_all(&mode_file).unwrap();
        // Storage fixed: choosing wallet only again (the role already in use) saves it, as the error message advises.
        let again=wallet.handle(&mut node,r#"{"method":"set_mode","mode":"wallet"}"#);
        assert_eq!((&again["type"],&again["appMode"],&again["appModeSaved"]),(&serde_json::json!("mode"),&serde_json::json!("wallet"),&serde_json::json!(true)),"{again}");
        assert_eq!(std::fs::read(&mode_file).unwrap(),br#"{"mode":"wallet"}"#);
        assert_eq!(wallet.handle(&mut node,r#"{"method":"set_mode","mode":"miner"}"#)["appMode"],"miner");
        assert_eq!(wallet.handle(&mut node,r#"{"method":"mining","enabled":true}"#)["miningEnabled"],true);
        assert!(node.cfg.miner.as_ref().is_some_and(|k|k.address()==me));
        let top=wallet.handle(&mut node,r#"{"method":"quote_top_up","amount":"0.001"}"#);assert_eq!(top["type"],"quote","{top}");
        // Back to wallet only: mining stops at once and the reviewed top-up can no longer be confirmed.
        let w=wallet.handle(&mut node,r#"{"method":"set_mode","mode":"wallet"}"#);
        assert_eq!((&w["type"],&w["appMode"],&w["miningEnabled"]),(&serde_json::json!("mode"),&serde_json::json!("wallet"),&serde_json::json!(false)),"{w}");
        assert!(node.cfg.miner.is_none(),"switching to wallet only stops mining");
        assert_eq!((&w["rejoinAvailable"],&w["topUpAvailable"],&w["miningEligible"],&w["registered"]),
            (&serde_json::json!(false),&serde_json::json!(false),&serde_json::json!(true),&serde_json::json!(true)),"no mining action is offered; the chain facts stay: {w}");
        // The warning the apps show on the wallet card and the Settings role card (wallet only has no Mining tab).
        assert_eq!(w["roleWarning"],pocold::wallet::REGISTERED_WALLET_ONLY,"{w}");
        assert!(w["roleWarning"].as_str().unwrap().contains("earns no mining rewards")&&w["roleWarning"].as_str().unwrap().contains("can replace it"),"{w}");
        assert!(w["miningState"].as_str().unwrap().ends_with(pocold::wallet::REGISTERED_WALLET_ONLY),"{w}");
        let late=wallet.handle(&mut node,&serde_json::json!({"method":"confirm","quote_id":top["quoteId"]}).to_string());
        assert_eq!(late["message"],"Review a transaction first","{late}");
        assert!(node.pool.sender_raw(me).next().is_none(),"nothing was signed");
        refused(wallet.handle(&mut node,r#"{"method":"mining","enabled":true}"#));
        refused(wallet.handle(&mut node,r#"{"method":"quote_top_up","amount":"0.001"}"#));
        refused(wallet.handle(&mut node,r#"{"method":"quote_rejoin"}"#));
        assert!(node.cfg.miner.is_none());
        assert_eq!(wallet.handle(&mut node,r#"{"method":"set_mode","mode":"wallet"}"#)["type"],"mode","idempotent");
        // A restart of the engine on the same home keeps wallet only. A miner found running is turned off by the loop.
        drop(wallet);
        let mut wallet=pocold::wallet::Wallet::new(&home).unwrap().without_network_checks();
        assert_eq!((wallet.mode(),&wallet.status(&node)["appMode"]),(pocold::wallet::AppMode::Wallet,&serde_json::json!("wallet")));
        node.set_mining_key(Some(home.key().unwrap()));assert!(node.cfg.miner.is_some());
        assert!(wallet.advance(&mut node).is_none());
        assert!(node.cfg.miner.is_none(),"wallet only never mines, whatever started the miner");
        assert_eq!(wallet.status(&node)["miningEnabled"],false);
        // Wallet and miner survives a restart too, with mining off until the user enables it.
        assert_eq!(wallet.handle(&mut node,r#"{"method":"set_mode","mode":"miner"}"#)["appMode"],"miner");
        drop(wallet);
        let mut wallet=pocold::wallet::Wallet::new(&home).unwrap().without_network_checks();
        let s=wallet.status(&node);
        assert_eq!((&s["appMode"],&s["miningEnabled"]),(&serde_json::json!("miner"),&serde_json::json!(false)),"{s}");
        assert!(wallet.advance(&mut node).is_none());
        assert_eq!(wallet.handle(&mut node,r#"{"method":"mining","enabled":true}"#)["miningEnabled"],true,"miner mode keeps mining as before");
        assert!(wallet.advance(&mut node).is_none());assert!(node.cfg.miner.is_some(),"the loop leaves a miner-mode miner running");
        assert_eq!(wallet.handle(&mut node,r#"{"method":"mining","enabled":false}"#)["miningEnabled"],false);
    }

    /// Stage 4 PR C1 (owner decision D2): `set_presence` off reports its outcome in `withdrawal`, with the replies' types
    /// and messages unchanged for existing apps: `saved` (the presence status), `partly` (only the withdrawal record
    /// could be written; the status as well), `not-saved` (nothing could be written: the same error object and message
    /// as before, plus the field). `unconfirmed` needs a failed flush, which the library's own tests inject. Giving
    /// consent carries no such field. Mining is untouched by every outcome.
    #[test]
    fn a_withdrawal_reports_its_outcome_as_a_field(){
        let dir=Temp::new();let cfg=node_cfg(|_|{});
        let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();
        let home_dir=Temp::new();let home=pocold::launcher::Home::open(&home_dir.0).unwrap();
        let mut wallet=pocold::wallet::Wallet::new(&home).unwrap().without_network_checks();
        let v=pocold::node::presence::client::DISCLOSURE_VERSION;
        let on=wallet.handle(&mut node,&serde_json::json!({"method":"set_presence","consent":true,"disclosure_version":v}).to_string());
        assert_eq!((&on["type"],on.get("withdrawal")),(&serde_json::json!("presence"),None),"{on}");
        assert_eq!(on["presence"]["consent"],true,"{on}");
        let off=|w:&mut pocold::wallet::Wallet,n:&mut pocold::node::Node|w.handle(n,&serde_json::json!({"method":"set_presence","consent":false,"disclosure_version":v}).to_string());
        let saved=off(&mut wallet,&mut node);
        assert_eq!((&saved["type"],&saved["withdrawal"],&saved["presence"]["consent"]),(&serde_json::json!("presence"),&serde_json::json!("saved"),&serde_json::json!(false)),"{saved}");
        // presence.json cannot be rewritten, removed or rewritten in place (a directory in the way of each): the record alone.
        let h=&home_dir.0;let block=|p:std::path::PathBuf|{std::fs::create_dir_all(p.join("x")).unwrap();};
        std::fs::remove_file(h.join("presence.json")).unwrap();
        block(h.join("presence.json"));block(h.join("presence.json.tmp"));
        let partly=off(&mut wallet,&mut node);
        assert_eq!((&partly["type"],&partly["withdrawal"],&partly["presence"]["consent"]),(&serde_json::json!("presence"),&serde_json::json!("partly"),&serde_json::json!(false)),"{partly}");
        // Nothing writable: no record before, none can be written.
        std::fs::remove_file(h.join("presence-withdrawn")).unwrap();block(h.join("presence-withdrawn.tmp"));
        let none=off(&mut wallet,&mut node);
        assert_eq!((&none["type"],&none["withdrawal"]),(&serde_json::json!("error"),&serde_json::json!("not-saved")),"{none}");
        assert!(none["message"].as_str().unwrap().starts_with("Location sharing is off now for this run, but the choice could NOT be saved anywhere"),"the message is unchanged: {none}");
        assert!(node.cfg.miner.is_none()&&wallet.status(&node)["type"]=="status","the wallet still answers");
    }

    /// Deploys each runtime from bob (nonces 0, 1, ...) in one imported block at `clock`; their addresses.
    fn deploy(node:&mut pocold::node::Node,runtimes:&[Vec<u8>],clock:u64)->Vec<Address>{
        let bob=devnet::account_key("bob");
        let raw:Vec<_>=runtimes.iter().enumerate().map(|(i,rt)|Tx{chain_id:777938,nonce:i as u64,max_priority:U256::from(7),max_fee:U256::from(1_000_000_000_000u64),gas:500_000,to:None,value:U256::ZERO,data:Bytes::from(init(rt))}.sign_1559(&bob)).collect();
        let b=solve(node,raw,clock);assert!(node.import(b,None).unwrap());
        let out:Vec<_>=(0..runtimes.len() as u64).map(|i|bob.address().create(i)).collect();
        let view=node.chain.view_of(&node.chain.head).unwrap();assert!(out.iter().all(|a|view.account(a).is_some_and(|x|x.info.code_hash!=revm::primitives::KECCAK_EMPTY)),"deployed");out
    }


    /// The append round (B5) executes its candidates only in `build_signed`, which accepts halts. A user fills the
    /// block's log count with one included call and uses the selection's execution budget with four heavy one-log calls
    /// that B4 then leaves out (they stay pooled); a one-log call with a large gas limit is held for the append round.
    /// Appended after the filler it would halt with LogCount and pay its whole declared gas; under v3 the honest builder
    /// drops it instead, and it stays pooled.
    #[test]
    fn the_v3_append_round_drops_an_appended_transaction_that_would_halt(){
        let dir=Temp::new();let senders=["carol","h1","h2","h3","h4"];
        let cfg=node_cfg(|c|{for s in senders{c.accounts.push((s.into(),U256::from(10u128.pow(24))));}});
        let mut config=node_config(&dir,false);let k=devnet::miner_identity("execution").key;config.miner=Some(pocol_lp4_execution::txsign::Key::from_secret(&k.secret()).unwrap());
        let mut node=pocold::node::Node::open(config,node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        // F: 4368 x LOG0. H: a 150000-iteration loop, then one LOG0. O: one LOG0.
        let filler=vec![0x61,0x11,0x10,0x5b,0x60,0,0x60,0,0xa0,0x60,1,0x90,0x03,0x80,0x60,3,0x57,0x00];
        let heavy=vec![0x62,0x02,0x49,0xf0,0x5b,0x60,1,0x90,0x03,0x80,0x60,4,0x57,0x60,0,0x60,0,0xa0,0x00];
        let one=vec![0x60,0,0x60,0,0xa0,0x00];
        let d=deploy(&mut node,&[filler,heavy,one],cfg.g_ts+4);let (fa,ha,oa)=(d[0],d[1],d[2]);
        let price=next_base(&node)+U256::from(7);
        let call=|k:&str,to:Address,gas:u64|Tx{chain_id:777938,nonce:0,max_priority:U256::from(7),max_fee:price*U256::from(2),gas,to:Some(to),value:U256::ZERO,data:Default::default()}.sign_1559(&devnet::account_key(k));
        let f=call("carol",fa,2_000_000);node.submit_tx(f.clone(),false).unwrap();
        for h in ["h1","h2","h3","h4"]{node.submit_tx(call(h,ha,3_990_000),false).unwrap();}
        let v=Tx{chain_id:777938,nonce:0,max_priority:U256::from(7),max_fee:price*U256::from(2),gas:1_000_000,to:Some(oa),value:U256::ZERO,data:Default::default()}.sign_1559(&alice);
        node.submit_tx(v.clone(),false).unwrap();
        let p=node.chain.full_entry(&node.chain.head).unwrap();let clock=cfg.g_ts+8;let sel=node.template_selection(&p,clock);
        assert_eq!(sel.txs,vec![f.clone()],"only the filler is selected; B4 leaves the heavy calls out");
        assert!(sel.rest.iter().any(|c|c.raw==v),"the one-log call is held for the append round");
        let (_,body)=node.build_template_unrecorded(&p,sel,clock).expect("a template");
        assert_eq!(body.txs,vec![f.clone()],"the honest append round leaves out the call that would halt");
        assert!(node.pool.txs.iter().any(|(_,r)|*r==v),"it stays pooled");
        // The template is valid and charges alice nothing.
        let before=balance(&node,alice.address());let b=solve(&node,body.txs,clock);assert!(node.import(b,None).unwrap());
        assert_eq!(balance(&node,alice.address()),before);
    }

    /// FN-2a: pocol_quoteCreationBurn is gone. A v3 node answers it exactly as any unknown method.
    #[test]
    fn the_creation_burn_quote_is_unknown_to_every_node(){
        let c=node_cfg(|_|{});let dir=Temp::new();let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&c)).unwrap();
        assert!(node.chain.spec.v3_active(u64::MAX));
        let call=serde_json::json!([{"to":new_address(162)}]);
        let quote=rpc(&mut node,"pocol_quoteCreationBurn",call.clone());let unknown=rpc(&mut node,"pocol_quoteCreationBurx",call);
        assert_eq!(quote["error"]["code"],-32601,"{quote}");assert_eq!(quote["error"]["message"],"method pocol_quoteCreationBurn not found");assert_eq!(unknown["error"]["code"],-32601);
    }

    #[test]
    fn log_count_and_byte_boundaries_are_inclusive_in_both_domains(){
        let n=net(|_|{});let limits=user_phase::log_caps(true);let target=new_address(125);
        for extra in [0,1]{let mut db=n.genesis.state().clone();let count=limits.count+extra;let mut runtime=Vec::new();
            for _ in 0..count{runtime.extend_from_slice(&[0x60,0,0x60,0,0xa0])}runtime.push(0);code(&mut db,target,runtime);
            let o=run(&n,&db,&[tx(0,Some(target),0,vec![],5_000_000)]);
            if extra==0{assert!(o.halts().is_empty());assert_eq!(o.log_bytes(),36*count)}else{assert_eq!(o.halts(),&[(0,Halt::LogCount)]);assert_eq!(o.log_bytes(),0)}
            let bytes=limits.bytes-36+extra;let mut runtime=vec![0x62,((bytes>>16)&255) as u8,((bytes>>8)&255) as u8,(bytes&255) as u8,0x60,0,0xa0,0];code(&mut db,target,std::mem::take(&mut runtime));
            let o=run(&n,&db,&[tx(0,Some(target),0,vec![],5_000_000)]);
            if extra==0{assert!(o.halts().is_empty());assert_eq!(o.log_bytes(),limits.bytes)}else{assert_eq!(o.halts(),&[(0,Halt::LogBytes)]);assert_eq!(o.log_bytes(),0)}
        }
    }


    /// A slot creation adds no log: a call that creates a slot and emits a log of exactly the remaining v3 block bytes
    /// succeeds; one more byte halts with LogBytes, reverts the slot and charges the declared gas.
    #[test]
    fn a_creation_adds_no_log_to_the_log_caps(){
        let n=net(|_|{});let target=new_address(126);
        for extra in [0,1]{let mut db=n.genesis.state().clone();let bytes=256*1024-36+extra;
            let mut runtime=vec![0x60,1,0x60,0,0x55,0x62,((bytes>>16)&255) as u8,((bytes>>8)&255) as u8,(bytes&255) as u8,0x60,0,0xa0,0];
            code(&mut db,target,std::mem::take(&mut runtime));let o=run(&n,&db,&[tx(0,Some(target),0,vec![],5_000_000)]);
            if extra==0{assert!(o.halts().is_empty());assert_eq!(o.log_bytes(),256*1024);assert_eq!(o.state().slot(&target,&U256::ZERO),U256::from(1))}else{
                assert_eq!(o.halts(),&[(0,Halt::LogBytes)]);assert_eq!(o.log_bytes(),0);assert_eq!(o.state().slot(&target,&U256::ZERO),U256::ZERO);assert_eq!(o.commitments().gas_used,5_000_000);
            }
            pays_gas_only(&db,&o,0);
        }
    }

    #[test]
    fn create_collision_preserves_copied_storage_and_counts_no_fictitious_creations(){
        let n=net(|c|c.slot_cap=1);let mut db=n.genesis.state().clone();let alice=devnet::account_key("alice").address();let contract=alice.create(0);
        db.insert_account_info(contract,AccountInfo{balance:U256::from(1),..Default::default()});db.insert_account_storage(contract,U256::from(99),U256::from(7)).unwrap();
        // LP4-CREATE-01 deliberately includes nonzero storage in the collision
        // check, even with nonce zero and empty code. V3 preserves this rule.
        let raw=vec![tx(0,None,0,init(&[0x60,1,0x60,0,0x55,0]),200000),tx(1,Some(contract),0,vec![],100000)];
        let o=run(&n,&db,&raw);assert!(o.halts().is_empty(),"{:?}",o.halts());
        assert_eq!(o.state().slot(&contract,&U256::from(99)),U256::from(7));assert_eq!(o.state().slot(&contract,&U256::ZERO),U256::ZERO);assert_eq!(count(o.state()).user_slots,1);
        assert_eq!(o.state().accounts[&contract].info.nonce,0);assert_eq!(o.receipts()[0],receipts::encode(2,false,200000,&[]).unwrap());assert_eq!(o.receipts()[1],receipts::encode(2,true,221000,&[]).unwrap());
        let mut state=db.clone();let mut meter=PoolMeter::of(&state,&n.profile);let context=ctx(&n);
        for raw in raw{let env=wire::decode_for_profile(&raw,&n.profile).unwrap().tx_env();let total=count(&state).inventory();let r=native::execute_on_validated(&state,total,env.clone(),&context,&n.profile).unwrap();
            meter.admit(&state,&r.state).unwrap();user_phase::commit_tx(&mut state,r.state,true);let summary=count(&state);assert_eq!(meter.live(),(summary.user_slots,summary.user_accounts,summary.sys_slots));}
        assert_eq!(apply::state_root(&state).unwrap(),o.state_root(100,100).unwrap());
    }


    #[test]
    fn estimation_needs_only_affordable_transaction_gas_and_accepts_no_sender_reads_at_a_full_cap(){
        // No creation fee: at 1 gwei a transfer to a new account needs exactly 21000 gas. The balance covers 21000 gas
        // plus the value and nothing more: far below a block's gas, which the search must not require.
        let dir=Temp::new();let cfg=node_cfg(|c|c.accounts[0].1=U256::from(21_000_000_000_001u64));
        let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");let to=new_address(128);
        let params=serde_json::json!([{"from":alice.address(),"to":to,"value":"0x1","gasPrice":"0x3b9aca00"},"latest"]);
        let estimate=rpc(&mut node,"eth_estimateGas",params);assert_eq!(estimate["result"],"0x5208","{estimate}");
        let signed=|gas|Tx{chain_id:777938,nonce:0,max_priority:U256::ZERO,max_fee:U256::from(1_000_000_000u64),gas,to:Some(to),value:U256::from(1),data:Default::default()}.sign_1559(&alice);
        node.submit_tx(signed(21000),false).unwrap();
        // Boot with calibration headroom, then fill the cap through actual
        // paid transactions. A cap below the calibration fixture cannot boot.
        let dir=Temp::new();let cfg=node_cfg(|c|c.acct_cap=8);let mut full=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();
        let mut raw=Vec::new();for i in 0..5{let tx=node_tx(&full,&alice,i,new_address(130+i as u8),21000);full.submit_tx(tx.clone(),false).unwrap();raw.push(tx);}
        let block=solve(&full,raw,cfg.g_ts+4);assert!(full.import(block,None).unwrap());
        for from in [None,Some(serde_json::Value::Null)]{let mut request=serde_json::json!({"to":devnet::account_key("bob").address()});if let Some(from)=from{request["from"]=from;}
            let result=rpc(&mut full,"eth_estimateGas",serde_json::json!([request,"latest"]));assert!(result.get("error").is_none(),"a virtual query caller uses no live account unit: {result}");}
        assert_eq!(full.chain.head().summary.as_ref().unwrap().user_accounts,8);
    }

    /// N4 (V3-24): a v3 estimate models the v3 log caps (256 KiB / 4,368 per block). A call whose one LOG0 carries
    /// 32 KiB of data (past the retired spec-1 block cap of 32,768 B) is estimated; one whose
    /// LOG0 charges past 256 KiB is refused (LogBytes), and so is one that emits 4,369 logs (LogCount).
    #[test]
    fn v3_estimate_models_the_v3_log_caps(){
        let dir=Temp::new();let cfg=node_cfg(|_|{});let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        let caps=user_phase::log_caps(true);
        // PUSH3 size; PUSH1 0; LOG0; STOP.
        let one=|size:u64|vec![0x62,(size>>16) as u8,(size>>8) as u8,size as u8,0x60,0,0xa0,0];
        // PUSH2 count; loop: LOG0(0, 0); count-1; JUMPI loop while nonzero; STOP.
        let count=caps.count+1;let many=vec![0x61,(count>>8) as u8,(count&255) as u8,0x5b,0x60,0,0x60,0,0xa0,0x60,1,0x90,0x03,0x80,0x60,3,0x57,0];
        let head=node.chain.full_entry(&node.chain.head).unwrap();let fee=node.chain.child_ctx(&head,0).unwrap().base_fee*U256::from(2)+U256::from(7);
        let deploy=|nonce:u64,r:&[u8]|Tx{chain_id:777938,nonce,max_priority:U256::from(7),max_fee:fee,gas:300_000,to:None,value:U256::ZERO,data:Bytes::from(init(r))}.sign_1559(&alice);
        let b=solve(&node,vec![deploy(0,&one(32768)),deploy(1,&one(caps.bytes)),deploy(2,&many)],cfg.g_ts+4);assert!(node.import(b,None).unwrap());
        let est=|node:&mut pocold::node::Node,i:u64|rpc(node,"eth_estimateGas",serde_json::json!([{"from":alice.address(),"to":alice.address().create(i)},"latest"]));
        let r=est(&mut node,0);assert!(r.get("error").is_none(),"32 KiB of logs fit a v3 block: {r}");
        let r=est(&mut node,1);assert_eq!(r["error"]["code"],-32000,"{r}");assert_eq!(r["error"]["data"]["reason"],"LogBytes","{r}");
        let r=est(&mut node,2);assert_eq!(r["error"]["code"],-32000,"{r}");assert_eq!(r["error"]["data"]["reason"],"LogCount","{r}");
    }

    #[test]
    fn a_thousand_validated_empty_blocks_keep_the_v3_floor_and_legacy_london_decay(){
        let cfg=node_cfg(|_|{});let mut chain=pocold::chain::Chain::new(node_spec(&cfg));
        for height in 1..=1000{let clock=cfg.g_ts+height*u64::from(cfg.t_blk);let block=solve_chain(&chain,vec![],clock);
            let (entry,_)=chain.validate(&block,None,0).unwrap();assert_eq!(entry.gas_used,0);assert!(entry.base_fee>=cfg.base_fee_min,"height {height}");
            assert!(chain.insert(entry));assert_eq!(chain.head().height,height);
        }
        assert_eq!(chain.head().base_fee,cfg.base_fee_min);
    }

    /// C3-2: one v3 transaction may emit every block log (here 4,368 LOG0 of 24 bytes, 262,080 charged
    /// bytes). Its JSON receipt exceeds LIGHT_RESP_MAX, so a v3 node serves eth_getTransactionReceipt on
    /// the heavy lane (RESP_MAX).
    #[test]
    fn a_maximal_log_v3_receipt_is_served_on_the_heavy_lane(){
        let dir=Temp::new();let cfg=node_cfg(|_|{});let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        assert!(node.cfg.limits.rpc.heavy_receipts,"the v3 domain serves receipts heavy");
        let caps=user_phase::log_caps(true);let (count,data)=(caps.count,24u64);assert!(count*(36+data)<=caps.bytes&&count*(36+data+1)>caps.bytes);
        // PUSH2 count; loop: LOG0(0, 24); count-1; JUMPI loop while nonzero; STOP.
        let runtime=[0x61,(count>>8) as u8,(count&255) as u8,0x5b,0x60,data as u8,0x60,0,0xa0,0x60,1,0x90,0x03,0x80,0x60,3,0x57,0];
        let fee=|n:&pocold::node::Node|{let head=n.chain.full_entry(&n.chain.head).unwrap();n.chain.child_ctx(&head,0).unwrap().base_fee*U256::from(2)+U256::from(7)};
        let deploy=Tx{chain_id:777938,nonce:0,max_priority:U256::from(7),max_fee:fee(&node),gas:300_000,to:None,value:U256::ZERO,data:Bytes::from(init(&runtime))}.sign_1559(&alice);
        node.submit_tx(deploy.clone(),false).unwrap();let b=solve(&node,vec![deploy],cfg.g_ts+4);assert!(node.import(b,None).unwrap());
        let call=Tx{chain_id:777938,nonce:1,max_priority:U256::from(7),max_fee:fee(&node),gas:3_000_000,to:Some(alice.address().create(0)),value:U256::ZERO,data:Default::default()}.sign_1559(&alice);
        let before=node.chain.head().cum_log_bytes;let hash=node.submit_tx(call.clone(),false).unwrap();let b=solve(&node,vec![call],cfg.g_ts+8);assert!(node.import(b,None).unwrap());
        assert_eq!(node.chain.head().cum_log_bytes-before,count*(36+data),"the receipt holds every block log");
        let body=serde_json::json!({"jsonrpc":"2.0","id":1,"method":"eth_getTransactionReceipt","params":[hash]}).to_string();
        assert!(pocold::rpc::is_light(body.as_bytes()),"the legacy row is light");
        let light=pocold::rpc::is_light_for(body.as_bytes(),node.cfg.limits.rpc.heavy_receipts);assert!(!light,"the v3 connection queues it heavy");
        let ask=|node:&mut pocold::node::Node,light:bool|{let (t,_r)=std::sync::mpsc::channel();
            pocold::rpc::answer(node,&pocold::rpc::Request::local(body.clone().into_bytes(),t,std::time::Instant::now()+std::time::Duration::from_secs(60),light)).body};
        let served=ask(&mut node,light);assert!(served.len()>pocold::rpc::LIGHT_RESP_MAX&&served.len()<=pocold::rpc::RESP_MAX,"{}",served.len());
        assert!(served.len() as u64<=r26_receipt_bound(),"the v3 R26 receipt bound covers it: {}",served.len());
        let v:serde_json::Value=serde_json::from_str(&served).unwrap();assert_eq!(v["result"]["status"],"0x1","{}",&served[..200]);
        let logs=v["result"]["logs"].as_array().unwrap();assert_eq!(logs.len() as u64,count);assert_eq!(logs[0]["data"].as_str().unwrap().len(),2+2*data as usize);
        assert_eq!(logs[count as usize-1]["logIndex"],format!("{:#x}",count-1));
        // The light reservation cannot hold it: the reason the v3 row is heavy.
        let forced=ask(&mut node,true);assert!(forced.contains("resultBytes")&&!forced.contains("\"result\""),"{forced}");
        // The in-process handler applies the same v3 answer limit.
        assert_eq!(rpc(&mut node,"eth_getTransactionReceipt",serde_json::json!([hash]))["result"]["logs"].as_array().unwrap().len() as u64,count);
    }

    /// The v3 R26 receipt row (param_gate.rs satisfies_r26_for, network.md (B)):
    /// 2·V3_LOG_BLOCK_MAX + V3_LOG_COUNT_MAX·512 B + 2 KiB.
    fn r26_receipt_bound()->u64{let c=user_phase::log_caps(true);2*c.bytes+c.count*512+2048}

    /// C3-2, topics and data: a v3 receipt whose logs carry four topics and data each (720 LOG4 of
    /// 200 bytes, 262,080 charged bytes) exercises the 2·charged-bytes term of the R26 receipt bound.
    #[test]
    fn a_full_topic_and_data_v3_receipt_stays_within_the_r26_receipt_bound(){
        let dir=Temp::new();let cfg=node_cfg(|_|{});let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        let caps=user_phase::log_caps(true);let data=200u64;let per=36+4*32+data;let count=caps.bytes/per;assert!(count<=caps.count&&count*per+per>caps.bytes);
        // PUSH2 count; loop: LOG4(0, data, n, n, n, n); count-1; JUMPI loop while nonzero; STOP.
        let runtime=[0x61,(count>>8) as u8,(count&255) as u8,0x5b,0x80,0x80,0x80,0x80,0x60,data as u8,0x60,0,0xa4,0x60,1,0x90,0x03,0x80,0x60,3,0x57,0];
        let fee=|n:&pocold::node::Node|{let head=n.chain.full_entry(&n.chain.head).unwrap();n.chain.child_ctx(&head,0).unwrap().base_fee*U256::from(2)+U256::from(7)};
        let deploy=Tx{chain_id:777938,nonce:0,max_priority:U256::from(7),max_fee:fee(&node),gas:300_000,to:None,value:U256::ZERO,data:Bytes::from(init(&runtime))}.sign_1559(&alice);
        node.submit_tx(deploy.clone(),false).unwrap();let b=solve(&node,vec![deploy],cfg.g_ts+4);assert!(node.import(b,None).unwrap());
        let call=Tx{chain_id:777938,nonce:1,max_priority:U256::from(7),max_fee:fee(&node),gas:3_000_000,to:Some(alice.address().create(0)),value:U256::ZERO,data:Default::default()}.sign_1559(&alice);
        let before=node.chain.head().cum_log_bytes;let hash=node.submit_tx(call.clone(),false).unwrap();let b=solve(&node,vec![call],cfg.g_ts+8);assert!(node.import(b,None).unwrap());
        assert_eq!(node.chain.head().cum_log_bytes-before,count*per,"the receipt holds every block log");
        let body=serde_json::json!({"jsonrpc":"2.0","id":1,"method":"eth_getTransactionReceipt","params":[hash]}).to_string();
        let light=pocold::rpc::is_light_for(body.as_bytes(),node.cfg.limits.rpc.heavy_receipts);assert!(!light);
        let (t,_r)=std::sync::mpsc::channel();
        let served=pocold::rpc::answer(&mut node,&pocold::rpc::Request::local(body.into_bytes(),t,std::time::Instant::now()+std::time::Duration::from_secs(60),light)).body;
        assert!(served.len()>pocold::rpc::LIGHT_RESP_MAX&&served.len() as u64<=r26_receipt_bound(),"{}",served.len());
        let v:serde_json::Value=serde_json::from_str(&served).unwrap();assert_eq!(v["result"]["status"],"0x1","{}",&served[..200]);
        let logs=v["result"]["logs"].as_array().unwrap();assert_eq!(logs.len() as u64,count);
        assert_eq!(logs[0]["topics"].as_array().unwrap().len(),4);assert_eq!(logs[0]["data"].as_str().unwrap().len(),2+2*data as usize);
    }


    /// An estimate observes the next block's real GASLIMIT (8M), not the larger eth_call ceiling: the runtime below
    /// writes a slot only when GASLIMIT differs from 8M. SLOT_CAP is full (the init code wrote slot 5), so at the
    /// 30M ceiling the estimate would answer SlotCap; at the real limit it is a read.
    #[test]
    fn estimation_uses_the_actual_block_gaslimit_opcode(){
        let dir=Temp::new();let cfg=node_cfg(|c|c.slot_cap=1);let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        assert_eq!(node.chain.head().summary.as_ref().unwrap().user_slots,0);
        let runtime=[0x45,0x62,0x7a,0x12,0x00,0x14,0x60,15,0x57,0x60,1,0x60,0,0x55,0,0x5b,0];
        // SSTORE(5, 1), then the init of `init`, with its code offset moved past the 5-byte prefix.
        let len=runtime.len() as u8;let mut initcode=vec![0x60,1,0x60,5,0x55,0x60,len,0x60,17,0x60,0,0x39,0x60,len,0x60,0,0xf3];initcode.extend_from_slice(&runtime);
        let raw=Tx{chain_id:777938,nonce:0,max_priority:U256::from(7),max_fee:U256::from(2_000_000_007u64),gas:200000,to:None,value:U256::ZERO,data:Bytes::from(initcode)}.sign_1559(&alice);
        node.submit_tx(raw.clone(),false).unwrap();let block=solve(&node,vec![raw],cfg.g_ts+4);assert!(node.import(block,None).unwrap());
        assert_eq!(node.chain.head().summary.as_ref().unwrap().user_slots,1,"the cap is full");
        let result=rpc(&mut node,"eth_estimateGas",serde_json::json!([{"from":alice.address(),"to":alice.address().create(0)},"latest"]));
        assert!(result.get("error").is_none(),"the next block has an 8M GASLIMIT and creates no slot: {result}");
    }

    /// A 1559 transfer of 1 wei with an explicit tip and gas limit.
    fn tipped(key:&pocol_lp4_execution::txsign::Key,nonce:u64,tip:u64,max_fee:U256,to:Address,gas:u64)->Vec<u8>{
        Tx{chain_id:777938,nonce,max_priority:U256::from(tip),max_fee,gas,to:Some(to),value:U256::from(1),data:Default::default()}.sign_1559(key)
    }

    /// N4 x D-V3-21 review, documented (network.md, Replace-by-fee): a pooled replacement is checked at the pending
    /// state's utilisation, which counts what the old transaction creates, so near a cap it counts as if one more unit
    /// were taken. bob's four creations bring the pending state to 7 of 8 accounts; alice's transfer creating the 8th
    /// is pooled and selected, but her fee bump of it (same gas limit and recipient) is refused (AcctCap) and the
    /// original stays pooled and selected.
    #[test]
    fn a_replacement_creating_the_last_free_account_is_counted_with_its_predecessor(){
        let dir=Temp::new();let cfg=node_cfg(|c|c.acct_cap=8);
        let mut node=pocold::node::Node::open(node_config(&dir,false),node_spec(&cfg)).unwrap();let alice=devnet::account_key("alice");
        assert_eq!(node.chain.head().summary.as_ref().unwrap().user_accounts,3);
        let max_fee=U256::from(100_000_000_000u64);let to=new_address(180);
        let bob=devnet::account_key("bob");for i in 0..4u8{node.submit_tx(priced_tx(&bob,u64::from(i),new_address(170+i),U256::from(1),100_000,max_fee),false).unwrap();}
        let first=priced_tx(&alice,0,to,U256::from(1),100_000,max_fee);node.submit_tx(first.clone(),false).unwrap();
        let bumped=Tx{chain_id:777938,nonce:0,max_priority:U256::from(100),max_fee:max_fee*U256::from(2),gas:100_000,to:Some(to),value:U256::from(1),data:Default::default()}.sign_1559(&alice);
        assert_eq!(node.submit_tx(bumped,false).unwrap_err(),"-32000 pending state would exceed a cap (AcctCap)");
        assert_eq!((node.pool.txs.len(),node.stats.pool_replaced),(5,0));
        let p=node.chain.full_entry(&node.chain.head).unwrap();assert!(node.template_selection(&p,cfg.g_ts+4).txs.contains(&first));
    }

    /// N4 x D-V3-21 re-review: neither the head nor the pending state has a parked transaction's effects, so under v3 a
    /// transaction behind its sender's parked ones evicts nothing, whatever it would pay: alice's parked creation of X
    /// and her follow-up transfer to X (valid in sequence; with free room it is parked) at a full parked set would evict
    /// `low` by fee, and so would her plain transfer to a funded account. Both are refused "pool full (gas)", counted in
    /// evictRefused, and low stays.
    #[test]
    fn a_parked_run_member_evicts_nothing_under_v3(){
        let cfg=node_cfg(|c|{c.acct_cap=64;for s in ["filler","low"]{c.accounts.push((s.into(),U256::from(10u128.pow(24))));}});
        let open=|dir:&Temp|{let mut config=node_config(dir,false);config.limits.pool_gas_max=Some(8_000_000);pocold::node::Node::open(config,node_spec(&cfg)).unwrap()};
        let max_fee=U256::from(100_000_000_000u64);let sink=devnet::account_key("bob").address();let key=|s:&str|devnet::account_key(s);
        let x=new_address(232);let alice=key("alice");
        let (d1,d2)=(Temp::new(),Temp::new());let (mut node,mut free)=(open(&d1),open(&d2));
        let gl=node.chain.spec.cp().GAS_LIMIT;
        let g=100_000u64;
        let create=tipped(&alice,0,5_000_000_000,max_fee,x,g);let follow=tipped(&alice,1,3_000_000_000,max_fee,x,21000);
        let low=tipped(&key("low"),0,1_000_000_000,max_fee,sink,21000);
        for n in [&mut node,&mut free]{
            n.submit_tx(tipped(&key("filler"),0,1_000_000_000,max_fee,sink,gl),false).unwrap();
            assert_eq!(n.submit_tx(low.clone(),false).unwrap_err(),pocold::node::POOL_PARKED);
            assert_eq!(n.submit_tx(create.clone(),false).unwrap_err(),pocold::node::POOL_PARKED);
        }
        free.set_pool_parked_max(3);assert_eq!(free.submit_tx(follow.clone(),false).unwrap_err(),pocold::node::POOL_PARKED,"with room it is parked");
        node.set_pool_parked_max(2);
        let refused=node.stats.evict_refused;
        assert_eq!(node.submit_tx(follow.clone(),false).unwrap_err(),pocold::node::POOL_FULL_GAS);
        assert_eq!(node.submit_tx(tipped(&alice,1,3_000_000_000,max_fee,sink,21000),false).unwrap_err(),pocold::node::POOL_FULL_GAS);
        assert_eq!((node.stats.parked_fee_evicted,node.stats.parked_evicted,node.stats.evict_refused),(0,0,refused+2));
        assert_eq!(node.pool_parked().len(),2);assert!(node.pool_parked().contains(&low));node.pool_audit().unwrap();
    }

    /// A node fixture, with `funded` accounts and "cap" added, whose ACCT_CAP leaves CAP_FREE accounts free on the
    /// genesis head (the fewest the admission calibration, which adds its sender and spin contract, accepts).
    const CAP_FREE:u64=2;
    fn capped_cfg(funded:&[String])->DevnetConfig{
        let tune=|c:&mut DevnetConfig|{for s in funded.iter().map(|s|s.as_str()).chain(["cap"]){c.accounts.push((s.into(),U256::from(10u128.pow(24))));}};
        let mut cfg=node_cfg(|c|{c.acct_cap=64;tune(c)});
        let used=count(devnet::build(&cfg).unwrap().genesis.state()).user_accounts;cfg.acct_cap=used+CAP_FREE;cfg
    }
    /// Pools `n` transfers from "cap" (5 gwei) that each create an account, so the pending state leaves
    /// CAP_FREE - n accounts free under ACCT_CAP; returns them.
    fn take_free(node:&mut pocold::node::Node,n:u64)->Vec<Vec<u8>>{
        let cap=node.chain.spec.cp().ACCT_CAP;assert_eq!(node.chain.head().summary.as_ref().unwrap().user_accounts+CAP_FREE,cap);
        let key=devnet::account_key("cap");let max_fee=U256::from(100_000_000_000u64);
        (0..n).map(|i|{let raw=tipped(&key,i,5_000_000_000,max_fee,new_address(150+i as u8),21000);node.submit_tx(raw.clone(),false).unwrap();raw}).collect()
    }
    fn names(v:&[&str])->Vec<String>{v.iter().map(|s|(*s).to_string()).collect()}
    const AT_CAP:&str="-32000 pending state would exceed a cap (AcctCap)";

    /// FN-2a conversion of the D-V3-21 count-bound test, on a live cap: the pool's checks run before the victim leaves,
    /// so a newcomer that would pass ACCT_CAP evicts nothing. Pooled creations fill ACCT_CAP in the pending state and the
    /// pool is full by count (the rest transfers to an existing account at 1 gwei); zed outbids them at 3 gwei with a 21000-gas transfer
    /// to a new account: refused AcctCap by the head checks (counted in evictRefused), and the pool, its ghost gas and
    /// the eviction count are unchanged. The same bid to an existing account evicts one.
    #[test]
    fn an_over_cap_newcomer_at_the_count_bound_evicts_nothing(){
        use pocold::node::POOL_MAX_TXS;
        let senders:Vec<String>=(0..16).map(|i|format!("s{i}")).collect();let mut funded=senders.clone();funded.push("zed".into());
        let cfg=capped_cfg(&funded);
        let dir=Temp::new();let mut config=node_config(&dir,false);config.limits.pool_gas_max=Some(POOL_MAX_TXS as u64*21000+2*21000);
        let mut node=pocold::node::Node::open(config,node_spec(&cfg)).unwrap();take_free(&mut node,CAP_FREE);
        let max_fee=U256::from(100_000_000_000u64);assert!(next_base(&node)+U256::from(3_000_000_000u64)<max_fee);let sink=devnet::account_key("alice").address();
        let mut nonce=vec![0u64;senders.len()];let mut k=0;
        while node.pool.txs.len()<POOL_MAX_TXS{let i=k%senders.len();node.submit_tx(tipped(&devnet::account_key(&senders[i]),nonce[i],1_000_000_000,max_fee,sink,21000),false).unwrap();nonce[i]+=1;k+=1;}
        node.pool_audit().unwrap();
        let zed=devnet::account_key("zed");let refused=node.stats.evict_refused;
        assert_eq!(node.submit_tx(tipped(&zed,0,3_000_000_000,max_fee,new_address(190),21000),false).unwrap_err(),AT_CAP);
        assert_eq!((node.pool.txs.len(),node.pool.ghost_gas,node.stats.pool_evicted,node.stats.evict_refused),(POOL_MAX_TXS,0,0,refused+1),"nothing evicted");
        node.pool_audit().unwrap();
        node.submit_tx(tipped(&zed,0,3_000_000_000,max_fee,sink,21000),false).unwrap();
        assert_eq!((node.pool.txs.len(),node.pool.ghost_gas,node.stats.pool_evicted),(POOL_MAX_TXS,21000,1),"the same bid within the cap evicts one");node.pool_audit().unwrap();
    }

    /// FN-2a conversion of the D-V3-21 ghost-write test, on a live cap: a replaced (or evicted) transaction's writes
    /// stay in the pending state until the next head, so there a creation can look done. ACCT_CAP has one free account in
    /// the pending state;
    /// alice pools a transfer creating account A (the pending state is then at the cap) and replaces it with a plain
    /// transfer; A stays in the pending state and in its utilisation. At the count bound a newcomer that would evict
    /// also passes the pool's checks on the head state: 21000-gas transfers to A, which create nothing on the pending
    /// state but create A on the head, are refused AcctCap and evict nothing (counted in evictRefused); so is one to
    /// a new account. The same bid to a funded account evicts one.
    #[test]
    fn a_ghost_write_lets_no_over_cap_newcomer_evict(){
        use pocold::node::POOL_MAX_TXS;
        let senders:Vec<String>=(0..16).map(|i|format!("s{i}")).collect();let attackers:Vec<String>=(0..8).map(|i|format!("a{i}")).collect();
        let funded:Vec<String>=senders.iter().chain(attackers.iter()).cloned().chain(["zed".to_string()]).collect();
        let cfg=capped_cfg(&funded);let max_fee=U256::from(100_000_000_000u64);
        let dir=Temp::new();let mut config=node_config(&dir,false);config.limits.pool_gas_max=Some(POOL_MAX_TXS as u64*21000+10_000_000);
        let mut node=pocold::node::Node::open(config,node_spec(&cfg)).unwrap();take_free(&mut node,CAP_FREE-1);
        assert!(next_base(&node)+U256::from(6_000_000_000u64)<max_fee);
        let sink=devnet::account_key("alice").address();let a_new=new_address(220);let alice=devnet::account_key("alice");
        node.submit_tx(tipped(&alice,0,5_000_000_000,max_fee,a_new,21000),false).unwrap();
        let plain=tipped(&alice,0,6_000_000_000,max_fee*U256::from(2),sink,21000);node.submit_tx(plain.clone(),false).unwrap();assert_eq!(node.stats.pool_replaced,1);
        let mut nonce=vec![0u64;senders.len()];let mut k=0;
        while node.pool.txs.len()<POOL_MAX_TXS{let i=k%senders.len();node.submit_tx(tipped(&devnet::account_key(&senders[i]),nonce[i],1_000_000_000,max_fee,sink,21000),false).unwrap();nonce[i]+=1;k+=1;}
        node.pool_audit().unwrap();let refused=node.stats.evict_refused;
        assert_eq!(node.submit_tx(tipped(&devnet::account_key("zed"),0,3_000_000_000,max_fee,new_address(221),21000),false).unwrap_err(),AT_CAP);
        for a in &attackers{
            assert_eq!(node.submit_tx(tipped(&devnet::account_key(a),0,3_000_000_000,max_fee,a_new,21000),false).unwrap_err(),AT_CAP,"on the head a transfer to A creates it");
        }
        assert_eq!((node.pool.txs.len(),node.stats.pool_evicted,node.pool.ghost_gas,node.stats.evict_refused),(POOL_MAX_TXS,0,0,refused+1+attackers.len() as u64),"nothing evicted");
        node.pool_audit().unwrap();
        let p=node.chain.full_entry(&node.chain.head).unwrap();assert!(node.template_txs(&p).contains(&plain));
        // The same bid to a funded account evicts one, as before.
        node.submit_tx(tipped(&devnet::account_key(&attackers[0]),0,3_000_000_000,max_fee,sink,21000),false).unwrap();
        assert_eq!((node.pool.txs.len(),node.stats.pool_evicted,node.pool.ghost_gas),(POOL_MAX_TXS,1,21000));node.pool_audit().unwrap();
    }

    /// FN-2a conversion, on a live cap: a parked transaction is not executed, so before one evicts a parked one by fee
    /// it passes the pool's checks. Pooled creations fill ACCT_CAP; a 21000-gas transfer to a new account at a full parked set is
    /// refused AcctCap (counted in evictRefused) and the valid parked transaction stays and is selected. The same bid
    /// to a funded account evicts it. With free parked room the over-cap one is still parked (it is not executed;
    /// network.md, Parked set), and the selection skips it.
    #[test]
    fn a_parked_over_cap_newcomer_evicts_nothing_by_fee(){
        let cfg=capped_cfg(&names(&["filler","low","hi"]));
        let dir=Temp::new();let mut config=node_config(&dir,false);config.limits.pool_gas_max=Some(8_000_000);
        let mut node=pocold::node::Node::open(config,node_spec(&cfg)).unwrap();
        let gl=node.chain.spec.cp().GAS_LIMIT;assert_eq!(gl,8_000_000);take_free(&mut node,CAP_FREE);
        let max_fee=U256::from(100_000_000_000u64);let sink=devnet::account_key("alice").address();let key=|s:&str|devnet::account_key(s);
        node.submit_tx(tipped(&key("filler"),0,1_000_000_000,max_fee,sink,gl-CAP_FREE*21000),false).unwrap();
        assert_eq!(node.pool.gas,node.pool.gas_max,"the gas bound is held");
        node.set_pool_parked_max(1);
        let low=tipped(&key("low"),0,1_000_000_000,max_fee,sink,21000);
        assert_eq!(node.submit_tx(low.clone(),false).unwrap_err(),pocold::node::POOL_PARKED);
        let hi=tipped(&key("hi"),0,3_000_000_000,max_fee,new_address(199),21000);let refused=node.stats.evict_refused;
        assert_eq!(node.submit_tx(hi.clone(),false).unwrap_err(),AT_CAP);
        assert_eq!((node.pool_parked(),node.stats.parked_fee_evicted,node.stats.parked_evicted,node.stats.evict_refused),(vec![low.clone()],0,0,refused+1),"nothing evicted");
        node.pool_audit().unwrap();
        let p=node.chain.full_entry(&node.chain.head).unwrap();assert!(node.template_selection(&p,cfg.g_ts+4).txs.contains(&low));
        // The same bid within the cap evicts it, as before.
        let hi2=tipped(&key("bob"),0,3_000_000_000,max_fee,sink,21000);
        assert_eq!(node.submit_tx(hi2.clone(),false).unwrap_err(),pocold::node::POOL_PARKED);
        assert_eq!((node.pool_parked(),node.stats.parked_fee_evicted),(vec![hi2.clone()],1));node.pool_audit().unwrap();
        // Free parked room: the over-cap one is held (two reads, no execution) but never selected.
        node.set_pool_parked_max(2);
        assert_eq!(node.submit_tx(hi.clone(),false).unwrap_err(),pocold::node::POOL_PARKED);
        let sel=node.template_selection(&p,cfg.g_ts+4);assert!(sel.txs.contains(&hi2)&&!sel.txs.contains(&hi));
    }

    /// FN-2a conversion, on a live cap: the same for PR6's declared-gas eviction, which comes first. Honest parked
    /// transactions: one declaring the most gas (PR6's first victim) and four cheap transfers, all to funded accounts,
    /// with ACCT_CAP filled by pooled creations. 21000-gas transfers to new accounts at a higher tip are refused AcctCap and evict none of
    /// them; the template is unchanged. A valid newcomer still evicts the large one by PR6's rule.
    #[test]
    fn parked_over_cap_newcomers_evict_no_honest_parked_ones(){
        let honest=["h0","h1","h2","h3"];let spam=["z0","z1","z2","z3","z4"];
        let cfg=capped_cfg(&names(&[&honest[..],&spam[..],&["filler","maker","valid"][..]].concat()));
        let spec=node_spec(&cfg);let gl=spec.cp().GAS_LIMIT;
        let dir=Temp::new();let mut config=node_config(&dir,false);config.limits.pool_gas_max=Some(gl);config.limits.pool_sender_gas_max=Some(gl);
        let mut node=pocold::node::Node::open(config,spec).unwrap();node.set_pool_parked_max(5);take_free(&mut node,CAP_FREE);
        let max_fee=U256::from(100_000_000_000u64);assert!(next_base(&node)+U256::from(3_000_000_000u64)<max_fee);
        let sink=devnet::account_key("alice").address();let key=|s:&str|devnet::account_key(s);
        let filler=tipped(&key("filler"),0,2_000_000_000,max_fee,sink,gl-CAP_FREE*21000);node.submit_tx(filler.clone(),false).unwrap();
        assert_eq!(node.pool.gas,gl,"the gas bound is held");
        let made=tipped(&key("maker"),0,2_000_000_000,max_fee,sink,200_000);
        assert_eq!(node.submit_tx(made.clone(),false).unwrap_err(),pocold::node::POOL_PARKED);
        for h in honest{assert_eq!(node.submit_tx(tipped(&key(h),0,1_000_000_000,max_fee,sink,21000),false).unwrap_err(),pocold::node::POOL_PARKED);}
        let parked=node.pool_parked();assert_eq!(parked.len(),5);node.pool_audit().unwrap();
        let p=node.chain.full_entry(&node.chain.head).unwrap();let before=node.template_txs(&p);
        assert_eq!(before.len(),8,"the two creations, the filler and the 5 honest parked ones");
        let refused=node.stats.evict_refused;
        for (i,z) in spam.iter().enumerate(){
            assert_eq!(node.submit_tx(tipped(&key(z),0,3_000_000_000,max_fee,new_address(210+i as u8),21000),false).unwrap_err(),AT_CAP);
        }
        assert_eq!((node.pool_parked(),node.stats.parked_evicted,node.stats.parked_fee_evicted,node.stats.evict_refused),(parked.clone(),0,0,refused+spam.len() as u64),"no honest parked one was evicted");
        node.pool_audit().unwrap();assert_eq!(node.template_txs(&p),before);
        // A valid newcomer declaring less gas evicts the large one by PR6's rule, as before.
        let valid=tipped(&key("valid"),0,3_000_000_000,max_fee,sink,21000);
        assert_eq!(node.submit_tx(valid.clone(),false).unwrap_err(),pocold::node::POOL_PARKED);
        let now=node.pool_parked();assert!(now.contains(&valid)&&!now.contains(&made));assert_eq!(node.stats.parked_evicted,1);node.pool_audit().unwrap();
    }

    /// FN-2a conversion, on a live cap: a parked transaction whose cap use depends on a pooled transaction a block
    /// takes before it. tx1 (pooled, 3 gwei) sends 1 wei to X; tx2 (3 gwei) is a creation whose init code writes two
    /// slots only when the address it reads has a balance, with SLOT_CAP 1. On the head X is empty, so the head checks
    /// alone pass it; every block takes tx1 first, so tx2 would pass SLOT_CAP. At a full parked set it would evict
    /// `low` by fee: it is also checked on the pending state (which has tx1's effects), so it is refused SlotCap, low
    /// stays and is selected, and the refusal counts in evictRefused. The same holds when tx1 is another sender's.
    /// The control (the init code reads an address no one funds) evicts low and is selected.
    fn predecessor_case(watch:u8,same_sender:bool)->Result<(),String>{
        let cfg=node_cfg(|c|{c.slot_cap=1;for s in ["filler","low","ann"]{c.accounts.push((s.into(),U256::from(10u128.pow(24))));}});
        let dir=Temp::new();let mut config=node_config(&dir,false);config.limits.pool_gas_max=Some(8_000_000);
        let mut node=pocold::node::Node::open(config,node_spec(&cfg)).unwrap();
        assert_eq!(node.chain.head().summary.as_ref().unwrap().user_slots,0);
        let max_fee=U256::from(100_000_000_000u64);assert!(next_base(&node)+U256::from(3_000_000_000u64)<max_fee);
        let sink=devnet::account_key("alice").address();let key=|s:&str|devnet::account_key(s);
        let ann=key("ann");let first=if same_sender{key("ann")}else{key("bob")};
        let tx1=tipped(&first,0,3_000_000_000,max_fee,new_address(230),100_000);node.submit_tx(tx1.clone(),false).unwrap();
        let filler=tipped(&key("filler"),0,3_000_000_000,max_fee,sink,8_000_000-150_000);node.submit_tx(filler.clone(),false).unwrap();
        node.set_pool_parked_max(1);
        let low=tipped(&key("low"),0,1_000_000_000,max_fee,sink,60_000);
        assert_eq!(node.submit_tx(low.clone(),false).unwrap_err(),pocold::node::POOL_PARKED);
        // PUSH20 watch; BALANCE; JUMPI 26; STOP; 26: JUMPDEST; SSTORE(0, 1); SSTORE(1, 1); STOP.
        let mut code=vec![0x73];code.extend_from_slice(new_address(watch).as_slice());code.extend_from_slice(&[0x31,0x60,26,0x57,0x00,0x5b,0x60,1,0x60,0,0x55,0x60,1,0x60,1,0x55,0x00]);
        assert_eq!(code[26],0x5b);
        let tx2=Tx{chain_id:777938,nonce:u64::from(same_sender),max_priority:U256::from(3_000_000_000u64),max_fee,gas:200_000,to:None,value:U256::ZERO,data:Bytes::from(code)}.sign_1559(&ann);
        let refused=node.stats.evict_refused;
        let e=node.submit_tx(tx2.clone(),false).unwrap_err();
        let p=node.chain.full_entry(&node.chain.head).unwrap();let sel=node.template_selection(&p,cfg.g_ts+4).txs;
        assert!(sel.contains(&tx1)&&sel.contains(&filler));node.pool_audit().unwrap();
        if e==pocold::node::POOL_PARKED{
            assert_eq!((node.pool_parked(),node.stats.parked_fee_evicted,node.stats.evict_refused),(vec![tx2.clone()],1,refused));
            assert!(sel.contains(&tx2),"the control is selected");
            return Ok(())
        }
        assert_eq!((node.pool_parked(),node.stats.parked_fee_evicted,node.stats.evict_refused),(vec![low.clone()],0,refused+1),"nothing evicted");
        assert!(sel.contains(&low));
        Err(e)
    }
    #[test]
    fn a_parked_newcomer_whose_cap_use_depends_on_a_pooled_predecessor_evicts_nothing(){
        for same in [true,false]{
            assert_eq!(predecessor_case(231,same),Ok(()),"control: the init code reads an address no one funds");
            assert_eq!(predecessor_case(230,same).unwrap_err(),"-32000 pending state would exceed a cap (SlotCap)","same sender: {same}");
        }
    }

    /// FN-2a conversion, on a live cap: a replacement of a sender's first parked transaction passes the checks an
    /// evicting one passes, so a transaction cannot evict by fee and then be swapped for one that could not have
    /// evicted. Pooled creations fill ACCT_CAP. hi's valid transfer at 3 gwei evicts `low`; its bumped replacement (4 gwei, 2x
    /// max_fee, 21000 gas) to a new account is refused AcctCap, and the parked set stays [good], which is selected. A
    /// bumped replacement within the cap replaces it.
    #[test]
    fn a_parked_replacement_passes_the_eviction_checks(){
        let cfg=capped_cfg(&names(&["filler","low","hi"]));
        let dir=Temp::new();let mut config=node_config(&dir,false);config.limits.pool_gas_max=Some(8_000_000);
        let mut node=pocold::node::Node::open(config,node_spec(&cfg)).unwrap();
        let gl=node.chain.spec.cp().GAS_LIMIT;take_free(&mut node,CAP_FREE);
        let max_fee=U256::from(100_000_000_000u64);let sink=devnet::account_key("alice").address();let key=|s:&str|devnet::account_key(s);
        node.submit_tx(tipped(&key("filler"),0,1_000_000_000,max_fee,sink,gl-CAP_FREE*21000),false).unwrap();
        node.set_pool_parked_max(1);
        let low=tipped(&key("low"),0,1_000_000_000,max_fee,sink,21000);
        assert_eq!(node.submit_tx(low.clone(),false).unwrap_err(),pocold::node::POOL_PARKED);
        let good=tipped(&key("hi"),0,3_000_000_000,max_fee,sink,21000);
        assert_eq!(node.submit_tx(good.clone(),false).unwrap_err(),pocold::node::POOL_PARKED);
        assert_eq!((node.pool_parked(),node.stats.parked_fee_evicted),(vec![good.clone()],1),"low evicted by a valid one");
        let bad=tipped(&key("hi"),0,4_000_000_000,max_fee*U256::from(2),new_address(231),21000);
        assert_eq!(node.submit_tx(bad.clone(),false).unwrap_err(),AT_CAP);
        assert_eq!((node.pool_parked(),node.stats.pool_replaced),(vec![good.clone()],0),"the parked one stays");node.pool_audit().unwrap();
        let p=node.chain.full_entry(&node.chain.head).unwrap();assert!(node.template_selection(&p,cfg.g_ts+4).txs.contains(&good));
        let ok=tipped(&key("hi"),0,4_000_000_000,max_fee*U256::from(2),sink,21000);
        node.submit_tx(ok.clone(),false).unwrap();
        assert_eq!((node.pool_parked(),node.stats.pool_replaced),(vec![ok.clone()],1));node.pool_audit().unwrap();
    }

    /// FN-2a conversion, documented (network.md, Lowest-fee eviction): the eviction checks run a newcomer on the head
    /// state too, where its sender's own earlier pooled transactions have not run. ACCT_CAP has one free account in the
    /// pending state, which
    /// alice's pooled transfer creating X takes in the pending state. Her follow-up (a 21000-gas transfer to X) is
    /// valid in sequence and, below the bounds, admitted and selected after it; at the count bound, with cheaper
    /// victims, it is a creation on the head past the pending utilisation and refused (AcctCap) until the next head,
    /// and nothing is evicted. The same bid to a funded account evicts one.
    #[test]
    fn a_follow_up_to_its_senders_pooled_creation_is_checked_on_the_head_at_the_bound(){
        use pocold::node::POOL_MAX_TXS;
        let senders:Vec<String>=(0..16).map(|i|format!("s{i}")).collect();
        let cfg=capped_cfg(&senders);let max_fee=U256::from(100_000_000_000u64);
        let open=|dir:&Temp|{let mut config=node_config(dir,false);config.limits.pool_gas_max=Some(POOL_MAX_TXS as u64*21000+10_000_000);pocold::node::Node::open(config,node_spec(&cfg)).unwrap()};
        let (d1,d2)=(Temp::new(),Temp::new());let (mut node,mut below)=(open(&d1),open(&d2));
        for n in [&mut node,&mut below]{take_free(n,CAP_FREE-1);}
        let sink=devnet::account_key("bob").address();let x=new_address(230);let alice=devnet::account_key("alice");
        let create=tipped(&alice,0,5_000_000_000,max_fee,x,21000);let follow=tipped(&alice,1,3_000_000_000,max_fee,x,21000);
        below.submit_tx(create.clone(),false).unwrap();below.submit_tx(follow.clone(),false).unwrap();
        let p=below.chain.full_entry(&below.chain.head).unwrap();let sel=below.template_txs(&p);
        assert!(sel.contains(&create)&&sel.contains(&follow),"valid in sequence");
        node.submit_tx(create.clone(),false).unwrap();
        let mut nonce=vec![0u64;senders.len()];let mut k=0;
        while node.pool.txs.len()<POOL_MAX_TXS{let i=k%senders.len();node.submit_tx(tipped(&devnet::account_key(&senders[i]),nonce[i],1_000_000_000,max_fee,sink,21000),false).unwrap();nonce[i]+=1;k+=1;}
        let refused=node.stats.evict_refused;
        assert_eq!(node.submit_tx(follow.clone(),false).unwrap_err(),AT_CAP);
        assert_eq!((node.stats.pool_evicted,node.stats.evict_refused,node.pool.txs.len()),(0,refused+1,POOL_MAX_TXS),"nothing evicted");node.pool_audit().unwrap();
        node.submit_tx(tipped(&alice,1,3_000_000_000,max_fee,sink,21000),false).unwrap();assert_eq!(node.stats.pool_evicted,1);node.pool_audit().unwrap();
    }
}
