//! Local wallet commands. No signing/control method is exposed to P2P or HTTP RPC.
//! A quote is immutable, expires, and is consumed exactly once by an explicit confirmation.
//!
//! Rejoin (client side only; the Registry rules are unchanged). A status-1 member whose last share
//! and grace start are both older than W_act is outside A_h and gets no nonce range; only
//! `reactivate()` resets graceStart, and it requires an exited record. One confirmed rejoin quote
//! therefore covers, with the fee cap it shows:
//! 1. `deregister()` now (HELD, status 1, more than M_min active; status 2, exit=h, due=h+U);
//! 2. `reactivate()` once the next block is in [exit+W_act, due), at most REACTIVATE_ATTEMPTS
//!    signatures, one per new head (R_max can let another registration take the block's slot);
//! 3. mining on once the account is in A_{h+1} again.
//! If the window passes, the Registry sweep refunds the bond and erases the record at `due`.
//!
//! Registration at a full set (FN-2b C4, owner decision Q2(a) of 2026-11-13). There is no
//! seat contest and no probation pool: a newcomer that finds all M_max seats taken registers with
//! registerReplacing(reward, victim) into the seat of a member the registry could remove as inactive at the next block
//! (no credited share and no (re)activation within Theta_inact). `quote_register` does it: it lists the removable
//! members of the head state (`removable_members`, also served by the node's pocol_getRemovable RPC), picks one at
//! random (two newcomers in one block then rarely name the same victim, which would refuse the second), asks the
//! registry's own removalStatus view on the head state at the next height, and quotes the call. The victim exits as by
//! deregister (its bond refunded after U, no penalty) and may return; the registry decides again at inclusion.
//!
//! The v3 rejoin clock and bond. On the v3 network every live member is in A_next whatever its recent shares (D-V3-01:
//! admission takes only nonceMode 1 (R24), so the nonce domain is unbounded and `Chain::membership` lists every live
//! member), so a status-1 record is always `Active` and
//! Rejoin mining applies only after a voluntary exit (deregister); a member replaced at a full set gets `Full`. Rejoin
//! reads the record's own reactivation clock (V3-09, `rejoin_step_with`): one reactivation per C_react blocks, so the
//! window after an exit opens at max(exit + W_act, lastReactHeight + C_react), and a window the clock leaves empty is
//! reported at once with that cause (`RejoinStep::ClockMissed`). The `Exit` and `Cooldown` steps of a status-1 record
//! outside A_next never arise on an admitted node (every live member is in A_next); they are kept as defensive code,
//! which only the pure-function tests reach. The status adds the bond an active ACCRUING record still earns from its
//! mining rewards (no deadline, FN-2b C3) and the clock (`v3_status`); a top-up refusal says why (the bond is HELD, the
//! record exited, there is no record, or a top-up or reward-address change of this account is still pending: the
//! registry takes one such maintenance operation per identity per block, V3-08).
//!
//! Device role (owner decision of 2026-11-16). The Android and Windows apps run this engine on their own local
//! validating node, and the user chooses in Settings whether the device is wallet only (the default) or wallet and
//! miner (`set_mode`). The choice is kept per home in `app-mode.json`; a missing, damaged or unexpected file means
//! wallet only. In wallet-only mode the engine never mines: it refuses `mining` on, the registration, top-up and rejoin
//! quotes and the confirmation of any quote but a transfer, turns off a miner it finds running, and a switch to wallet
//! only stops mining at once, even when the choice cannot be saved. A registered member that is wallet only is told,
//! in the status `roleWarning` the apps show on the wallet card and the Settings role card, that it earns no mining
//! rewards and can be replaced. Miner mode is the earlier behaviour: mining still starts off and the user enables it.
//! A device-local client setting only: no block, rule or registry record changes.
use crate::{launcher::Home,node::Node,types};
/// `pocol register` (Stage 4 PR A1): registration for a Linux server miner over its node's local RPC.
pub mod register;
use pocol_lp4_execution::{apply,txsign::{Key,Tx},view::View};
use revm::primitives::{Address,B256,Bytes,U256,keccak256};
use serde::Deserialize;
use serde_json::{json,Value};
use std::{collections::VecDeque,time::{Duration,Instant},io::{BufRead,Write},sync::mpsc};

pub const MAX_COMMAND:usize=4096;
#[derive(Deserialize)]
#[serde(tag="method",rename_all="snake_case",deny_unknown_fields)]
pub enum Command {
    Status,
    Mining { enabled:bool },
    QuoteSend { to:String, amount:String },
    /// Wallet UX-02: the largest amount an ordinary account transfer to `to` can carry now (the spendable balance less
    /// the maximum fee at 21,000 gas), computed and returned only: no quote is created or replaced, nothing is signed.
    MaxSend { to:String },
    /// `bond`: the PCOL locked now: 0..B (default 0: the rest is earned from rewards).
    QuoteRegister { #[serde(default)] bond:Option<String> },
    QuoteRejoin,
    /// Fill an ACCRUING bond (default: the whole remainder).
    QuoteTopUp { #[serde(default)] amount:Option<String> },
    Confirm { quote_id:String },
    Cancel,
    Stop,
    /// The device role chosen in Settings: "wallet" (only) or "miner" (wallet and miner).
    SetMode { mode:AppMode },
    /// Stage 4 PR B6 (VA-SPEC §8.13): the miner's location-sharing consent, given or withdrawn after the disclosure
    /// `disclosure_version` was shown (only the current DISCLOSURE_VERSION is accepted; withdrawing never needs it to
    /// match). Never preselected: nothing is shared until this is sent with `consent: true`.
    SetPresence { consent:bool, disclosure_version:u64 },
}
/// The device role (owner decision of 2026-11-16): wallet only (the default: the local node validates and never mines)
/// or wallet and miner (mining available, still off until the user enables it).
#[derive(Deserialize,Clone,Copy,PartialEq,Eq,Debug)]
#[serde(rename_all="lowercase")]
pub enum AppMode { Wallet, Miner }
impl AppMode{
    pub fn as_str(self)->&'static str{match self{AppMode::Wallet=>"wallet",AppMode::Miner=>"miner"}}
}
/// The device role's file in the engine home: {"mode":"wallet"|"miner"}.
pub const MODE_FILE:&str="app-mode.json";
/// The largest mode file read; a longer one is not ours and means wallet only.
const MODE_FILE_MAX:u64=64;
/// What the engine answers to a mining action in wallet-only mode.
pub const WALLET_ONLY:&str="This device is set to wallet only, so it does not mine. Choose Wallet and miner in Settings first.";
/// The status `roleWarning` of an active registered member (HELD or ACCRUING) in wallet-only mode; empty otherwise.
pub const REGISTERED_WALLET_ONLY:&str="This account is registered to mine, but this device is wallet only: it earns no mining rewards, and once every seat is taken a new registration can replace it as an inactive member (its bond is refunded later). To keep its seat, choose Wallet and miner and turn mining on.";
/// The error of a switch to wallet only whose choice could not be saved: mining has stopped all the same.
pub const WALLET_ONLY_NOT_SAVED:&str="Mining has stopped and this device is wallet only until the app restarts, but the choice could not be saved, so the app may open as Wallet and miner next time (mining still off). Free some storage and choose Wallet only again.";
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModeFile { mode:AppMode }
/// The device role stored in `dir`. Fail-safe: a missing file (every install before the choice existed), a symbolic
/// link or other non-regular file, a file over 64 bytes, invalid JSON, an extra field or an unknown value all mean
/// wallet only, never an error.
pub fn read_mode(dir:&std::path::Path)->AppMode{
    use std::io::Read;
    let path=dir.join(MODE_FILE);
    let regular=std::fs::symlink_metadata(&path).is_ok_and(|m|m.file_type().is_file()&&m.len()<=MODE_FILE_MAX);
    if !regular{return AppMode::Wallet}
    let mut bytes=Vec::new();
    match std::fs::File::open(&path).and_then(|f|f.take(MODE_FILE_MAX+1).read_to_end(&mut bytes)){
        // Only a JSON object: serde would also take the struct from a one-element array.
        Ok(n) if n as u64<=MODE_FILE_MAX=>serde_json::from_slice::<Value>(&bytes).ok().filter(Value::is_object)
            .and_then(|v|serde_json::from_value::<ModeFile>(v).ok()).map_or(AppMode::Wallet,|f|f.mode),
        _=>AppMode::Wallet,
    }
}
/// Stores the device role in `dir` atomically (a crash leaves the old file or the new one, never a partial one).
pub fn write_mode(dir:&std::path::Path,mode:AppMode)->Result<(),String>{
    save_file(&dir.join(MODE_FILE),"app-mode",json!({"mode":mode.as_str()}).to_string().as_bytes())
}
/// Why the engine refuses to switch to `to`, or None. A switch to wallet only while a confirmed rejoin is under way is
/// refused: its exit is already on chain, and dropping the plan would forfeit the reactivation (Disconnect remains the
/// explicit way to abandon it).
pub fn mode_change_refusal(to:AppMode,rejoin_in_progress:bool)->Option<&'static str>{
    (to==AppMode::Wallet&&rejoin_in_progress).then_some("Rejoining is in progress: switching to wallet only now would lose the reactivation. Wait until the account is back in the active set or the rejoin stops, then switch.")
}
/// Stage 4 PR C1 (owner decision D2): a withdrawal's outcome for the wallet protocol's `withdrawal` field: `saved`
/// (both records confirmed on disk), `partly` (one confirmed, which alone keeps sharing off), `unconfirmed` (written,
/// in force now, neither confirmed) or `not-saved` (nothing written).
pub fn withdrawal_field(outcome:&Result<crate::node::presence::client::Withdrawn,String>)->&'static str{
    use crate::node::presence::client::Withdrawn;
    match outcome{Ok(Withdrawn::Saved)=>"saved",Ok(Withdrawn::SavedPartly)=>"partly",Ok(Withdrawn::Unconfirmed(_))=>"unconfirmed",Err(_)=>"not-saved"}
}
/// Whether a reviewed quote of `kind` may still be confirmed in `mode`: wallet only keeps transfers alone (a
/// registration, top-up, rejoin or reactivation is mining).
pub fn quote_allowed(mode:AppMode,kind:&str)->bool{mode==AppMode::Miner||kind=="transfer"}
/// `tx` is signed on confirmation; `rejoin` starts the confirmed rejoin plan with the quoted fee cap.
struct Quote { id:String, tx:Option<Tx>, deadline:Instant, kind:&'static str, rejoin:Option<(U256,U256)> }
/// Reactivation signatures one rejoin confirmation allows (each counted in its maximum fee).
pub const REACTIVATE_ATTEMPTS:u8=3;
/// The gas ceiling of the v3 registry maintenance calls the wallet signs (topUp, deregister, reactivate), and the gas of
/// each transaction a rejoin quote's maximum fee counts. lp4-execution tests/v3_contracts.rs measures every such call
/// below 200,000 gas.
const REGISTRY_CALL_GAS:u64=1_000_000;
/// Registration (register(address), any bond 0..B_reg): more than 2x the 174,447 gas a zero-bond first registration
/// measures on the V3 programs (lp4-execution tests/v3_contracts.rs
/// `wallet_bond_features_keep_their_write_ceilings_and_gas_on_the_v3_set`; 194,172 on the earn-in programs phase 6a
/// deleted), so 0.002 PCOL (the rehearsal fee faucet's amount, or any first transfer on mainnet) covers its maximum fee.
pub const EARNIN_REGISTER_GAS:u64=400_000;
/// FN-2b C4 registerReplacing: about 2x the largest replacement measured (217,381 gas, the victim in the middle of the
/// active list with a full-bond newcomer; lp4-execution tests/v3_contracts.rs replacing_write_ceilings_gas_and_user_sys_keys),
/// so that a zero-bond newcomer's 0.002 PCOL first fee (the rehearsal faucet's amount) covers its maximum fee while the base fee stays below 1.5 gwei
/// (deploy/faucet/README.md).
pub const REPLACE_GAS:u64=500_000;
/// Heads the exit may stay unincluded before the plan stops (nothing changed on chain then).
pub const EXIT_WAIT_BLOCKS:u64=30;
struct Rejoin { exit:Option<(B256,u64)>, max_fee:U256, priority:U256, attempts:u8, last:Option<B256>, tried_at:Option<u64> }
pub struct Wallet<'a> { home:&'a Home,key:Key,quote:Option<Quote>,rejoin:Option<Rejoin>,activity:VecDeque<Value>,mode:AppMode,mode_saved:bool,pub stopped:bool,network_checks:bool }

/// Where a registry record stands for rejoining, at the next block `next`. `member` is whether the
/// account is in A_next (consensus membership from the head state).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum RejoinStep {
    /// No record, a tomb, a bond that is not HELD, or a closing record.
    Unavailable,
    /// In the active set: it has a nonce range.
    Active,
    /// Status 1 but outside A_next: exit, then reactivate. Unreachable on an admitted node, where every live member is in
    /// A_next (D-V3-01, nonceMode 1); pure-function tests only.
    Exit,
    /// Exited: reactivation opens at `opens`; the sweep refunds at `closes`.
    Wait { opens:u64, closes:u64 },
    /// Exited and the next block may reactivate (`next` < `closes`).
    Reactivate { closes:u64 },
    /// Exited and past the window: the sweep refunds the bond and erases the record.
    Missed,
    /// V3-09: exited, but the identity reactivated less than C_react blocks before the window would
    /// open, so the registry's clock allows the next reactivation only from `allowed_from`, at or after the refund at
    /// `refund` (dueHeight): the window never opens, and the sweep refunds the bond at `refund`.
    ClockMissed { refund:u64, allowed_from:u64 },
    /// FN-2b C4 (owner decision Q2(a)): exited while every seat is taken (active = M_max), as a member
    /// replaced by registerReplacing is: reactivate() reverts (Capacity) while the set stays full, so the wallet offers no
    /// rejoin; the bond is refunded at `refund` (dueHeight), after which the account registers again (by replacement while
    /// the set is full).
    Full { refund:u64 },
    /// V3-09: status 1 outside A_next, but the identity reactivated less than C_react blocks ago, so an exit now would
    /// leave too short a reactivation window before its refund at dueHeight; exiting is useful from `exit_from`.
    /// Defensive code: like `Exit`, unreachable on an admitted node, where a status-1 record is always in A_next
    /// (pure-function tests only).
    Cooldown { exit_from:u64 },
}
/// V3-09: an identity reactivates at most once per C_react blocks, counted from its previous
/// reactivation (the per-record clock lastReactHeight, w1 bits 160..223; 0 before its first reactivation).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct ReactClock{pub last:u64,pub c_react:u64,pub u:u64}
impl ReactClock{
    /// The first height at which the clock allows a reactivation (0: any).
    pub fn allows_from(&self)->u64{if self.last==0{0}else{self.last.saturating_add(self.c_react)}}
    /// The status's "next one allowed from" height: only while it is still ahead of the next block `next`.
    pub fn allowed_from_ahead(&self,next:u64)->Option<u64>{(self.last!=0&&self.allows_from()>next).then_some(self.allows_from())}
}
/// The registry's per-record reactivation clock (V3-09; PoColSystemV3.sol reactClock): lastReactHeight in w1 bits
/// 160..223, 0 for an identity that never reactivated or has no record.
pub fn react_clock(v:&dyn View,id:Address)->u64{
    let w1=v.slot(&apply::program_address(0),&(apply::record_slot(id)+U256::from(1)));
    (w1>>160usize).as_limbs()[0]
}
/// The reactivation clock of `id` (V3-09) on `v`: always Some (the Option is kept for the callers that may have no
/// state to read it from, and for `rejoin_step`'s clock-free rule).
pub fn reactivation_clock(chain:&crate::chain::Chain,v:&dyn View,id:Address)->Option<ReactClock>{
    let cp=chain.spec.cp();Some(ReactClock{last:react_clock(v,id),c_react:u64::from(cp.C_react),u:u64::from(cp.U)})
}
/// FN-2b C4: `step` at a full set (`seats_full`: active = M_max at the head): an exited record
/// waiting for or inside its reactivation window cannot reactivate, so it is `Full` until its refund at dueHeight.
pub fn at_full_set(step:RejoinStep,seats_full:bool)->RejoinStep{
    match step{
        RejoinStep::Wait{closes,..}|RejoinStep::Reactivate{closes} if seats_full=>RejoinStep::Full{refund:closes},
        other=>other,
    }
}
/// The rejoin step of `id` at the head's next block on `chain` (what the wallet's status and Rejoin mining use): its
/// record, its membership of A_{head+1}, the v3 reactivation clock and the full-set rule.
pub fn chain_rejoin_step(chain:&crate::chain::Chain,id:Address)->RejoinStep{
    let head=chain.head();let Some(state)=chain.view_of(&head.hash) else{return RejoinStep::Unavailable};
    let record=apply::miner_record(state.v(),id);
    let Ok(m)=chain.membership(head,head.height+1) else{return RejoinStep::Unavailable};
    // No probation deadline: the V3 set has none (FN-2b C3).
    let step=rejoin_step_with(record.as_ref(),head.height+1,m.ids().contains(&types::raw_addr(id)),u64::from(chain.spec.cp().W_act),
        reactivation_clock(chain,state.v(),id));
    at_full_set(step,seats_full(chain,state.v()))
}
/// Whether every seat is taken: active = M_max (FN-2b C4).
pub fn seats_full(chain:&crate::chain::Chain,v:&dyn View)->bool{
    apply::active_list(v).len() as u64>=u64::from(chain.spec.cp().M_max)
}
/// Why Rejoin mining cannot be quoted at `step`, or None when it can (exit or reactivation).
pub fn rejoin_refusal(step:RejoinStep)->Option<String>{
    match step{
        RejoinStep::Exit|RejoinStep::Wait{..}|RejoinStep::Reactivate{..}=>None,
        RejoinStep::Active=>Some("This account is already in the active mining set".into()),
        RejoinStep::Missed=>Some("The reactivation window has passed. The bond is refunded when the record is removed; register again after that.".into()),
        RejoinStep::ClockMissed{refund,allowed_from}=>Some(clock_missed_message(refund,allowed_from)),
        RejoinStep::Full{refund}=>Some(full_message(refund)),
        RejoinStep::Cooldown{exit_from}=>Some(cooldown_message(exit_from)),
        RejoinStep::Unavailable=>Some("Rejoining needs a registry record with a held bond. Register first.".into()),
    }
}
fn full_message(refund:u64)->String{format!("All seats are taken, so reactivation would be refused. The bond is refunded at block {refund}; register again after that.")}
fn clock_missed_message(refund:u64,allowed_from:u64)->String{format!("This identity reactivated recently, and the registry allows one reactivation per cooldown period: the next one is allowed from block {allowed_from}, but the bond is refunded at block {refund}, so this exit cannot be reactivated. Register again after the refund.")}
fn cooldown_message(exit_from:u64)->String{format!("This identity reactivated recently, and the registry allows one reactivation per cooldown period: an exit now could not be reactivated before the bond is refunded. Rejoin mining from block {exit_from}.")}
/// The rule without a reactivation clock; `rejoin_step_with` adds the v3 clock. The V3 set has no probation deadline
/// (FN-2b C3).
pub fn rejoin_step(record:Option<&apply::MinerRecord>,next:u64,member:bool,w_act:u64)->RejoinStep{
    rejoin_step_with(record,next,member,w_act,None)
}
/// The rejoin step with the v3 reactivation clock (`clock`, V3-09; None gives `rejoin_step`'s clock-free rule).
/// reactivate() is valid at height h only when exit + W_act <= h < due (strictly before the refund sweep) and, once the
/// identity has reactivated, at or after lastReactHeight + C_react. So with a clock:
/// - an exited record's window opens at max(exit + W_act, lastReactHeight + C_react), and a window the clock leaves
///   empty is `ClockMissed` at once (the sweep refunds at due), unless it has already passed (`Missed`);
/// - a status-1 record outside A_next (never on an admitted node, where every live member is in A_next) is
///   told to exit only when the window after an exit at `next` would hold `exit_window_need` blocks: the whole
///   U - W_act, or REACTIVATE_ATTEMPTS + 1 if that is shorter (so that the plan's attempts fit, one per head, with
///   the last one still able to land); before that it is `Cooldown` until the first such exit height.
pub fn rejoin_step_with(record:Option<&apply::MinerRecord>,next:u64,member:bool,w_act:u64,clock:Option<ReactClock>)->RejoinStep{
    let Some(r)=record else{return RejoinStep::Unavailable};
    if r.tomb||!matches!(r.bond_state,1|4){return RejoinStep::Unavailable}
    let gate=clock.map_or(0,|c|c.allows_from());
    // V3-09: an exit at `next` leaves [max(next + W_act, gate), next + U), which holds `need` blocks once
    // next + U >= gate + need.
    match r.status{
        1 if member=>RejoinStep::Active,
        1=>match clock.map(|c|(c,gate.saturating_add(exit_window_need(w_act,c.u)))).filter(|(c,least)|*least>next.saturating_add(c.u)){
            Some((c,least))=>RejoinStep::Cooldown{exit_from:least-c.u},None=>RejoinStep::Exit},
        2=>{let opens=r.exit_height.saturating_add(w_act).max(gate);let closes=r.due_height;
            if next>=closes{RejoinStep::Missed}
            else if clock.is_some()&&gate>=closes{RejoinStep::ClockMissed{refund:closes,allowed_from:gate}}
            else if clock.is_some()&&opens>=closes{RejoinStep::Missed}
            else if next<opens{RejoinStep::Wait{opens,closes}}else{RejoinStep::Reactivate{closes}}},
        _=>RejoinStep::Unavailable,
    }
}
/// V3-09 (for the `Exit` step, which an admitted node never produces): the least reactivation window, in blocks, an exit must leave
/// before the wallet offers it: the whole U - W_act, or REACTIVATE_ATTEMPTS + 1 if that is shorter. ParamGate R8 admits
/// U - W_act >= 2, so this is at least 2.
pub fn exit_window_need(w_act:u64,u:u64)->u64{u.saturating_sub(w_act).min(u64::from(REACTIVATE_ATTEMPTS)+1)}
/// V3 (`clock` Some): the reactivation window [opens, closes) the rejoin review states. For `Exit`, the window an exit
/// included at `next` leaves: max(next + W_act, lastReactHeight + C_react) .. next + U (the `Exit` arm is defensive code:
/// on an admitted node a status-1 record is never `Exit`); for `Wait`/`Reactivate`, the record's own window. None without
/// a clock (no head state to read it from: the review keeps the W_act/U wording) and for every other step.
pub fn v3_rejoin_window(step:RejoinStep,next:u64,w_act:u64,u:u64,clock:Option<ReactClock>)->Option<(u64,u64)>{
    let c=clock?;
    match step{
        RejoinStep::Exit=>Some((next.saturating_add(w_act).max(c.allows_from()),next.saturating_add(u))),
        RejoinStep::Wait{opens,closes}=>Some((opens,closes)),
        RejoinStep::Reactivate{closes}=>Some((next,closes)),
        _=>None,
    }
}
fn step_json(step:RejoinStep)->Value{
    match step{
        RejoinStep::Unavailable=>json!({"step":"unavailable"}),
        RejoinStep::Active=>json!({"step":"active"}),
        RejoinStep::Exit=>json!({"step":"exit"}),
        RejoinStep::Wait{opens,closes}=>json!({"step":"wait","opensAt":opens,"closesAt":closes}),
        RejoinStep::Reactivate{closes}=>json!({"step":"reactivate","closesAt":closes}),
        RejoinStep::Missed=>json!({"step":"missed"}),
        RejoinStep::ClockMissed{refund,allowed_from}=>json!({"step":"missed","cause":"cooldown","refundAt":refund,"allowedFrom":allowed_from}),
        RejoinStep::Full{refund}=>json!({"step":"full","refundAt":refund}),
        RejoinStep::Cooldown{exit_from}=>json!({"step":"cooldown","exitFrom":exit_from}),
    }
}
fn selector(signature:&str)->Bytes{keccak256(signature)[..4].to_vec().into()}
/// register(address reward): the registration both wallets and `pocol register` sign below a full set.
pub fn register_calldata(reward:Address)->Bytes{
    let mut d=keccak256("register(address)")[..4].to_vec();d.extend_from_slice(reward.into_word().as_slice());d.into()
}
/// FN-2b C4 registerReplacing(reward, victim): the account registers with itself as the reward address, as
/// quote_register does.
pub fn replacing_calldata(reward:Address,victim:Address)->Bytes{
    let mut d=keccak256("registerReplacing(address,address)")[..4].to_vec();d.extend_from_slice(reward.into_word().as_slice());d.extend_from_slice(victim.into_word().as_slice());d.into()
}
/// FN-2b C4: the members the registry could remove as inactive at height `next` on `v` (the state of block next - 1), in
/// ActList order: none unless the set is full (active = M_max) with more than M_min active;
/// otherwise each live active record whose last credited share and (re)activation are both at least Theta_inact blocks
/// before `next` (next >= max(lastShare, graceStart) + Theta_inact), where `credited` are the owners of template next - 1
/// (block next - 1's header shares and winner), whose lastShare block next's phase 0 raises to next - 1 before any
/// transaction runs. Late shares carried by block next can credit more; the registry judges again at inclusion. A
/// restatement of PoColSystemV3.sol `removal` for listing; the wallet's quote asks the registry's own removalStatus view
/// for the member it picks.
pub fn removable_members(chain:&crate::chain::Chain,v:&dyn View,next:u64,credited:&[Address])->Vec<Address>{
    let cp=chain.spec.cp();let active=apply::active_list(v);let n=active.len() as u64;
    if n<u64::from(cp.M_max)||n<=u64::from(cp.M_min){return vec![]}
    active.into_iter().filter(|id|apply::miner_record(v,*id).is_some_and(|r|{
        let last=if credited.contains(id){r.last_share.max(next.saturating_sub(1))}else{r.last_share};
        r.status==1&&!r.tomb&&matches!(r.bond_state,1|4)&&next>=last.max(r.grace_start).saturating_add(u64::from(cp.Theta_inact))})).collect()
}
/// The owners of the head's template (its header shares and winner), which the next block's phase 0 credits.
pub fn head_credited(chain:&crate::chain::Chain)->Vec<Address>{chain.head().result.as_ref().map(|r|r.owner_sequence()).unwrap_or_default()}
/// The node's pocol_getRemovable answer for the head: the next height, whether the set is full, and the removable members.
pub fn removable_json(chain:&crate::chain::Chain)->Result<Value,String>{
    let head=chain.head();let state=chain.view_of(&head.hash).ok_or("The head state is not available")?;
    let active=apply::active_list(state.v()).len() as u64;
    let list=removable_members(chain,state.v(),head.height+1,&head_credited(chain));
    Ok(json!({"height":head.height+1,"active":active,"seats":chain.spec.cp().M_max,"full":active>=u64::from(chain.spec.cp().M_max),
        "removable":list.iter().map(|a|format!("{a:#x}")).collect::<Vec<_>>()}))
}
/// `removable_json` with `pendingVictims`: at a full set, the members already named by registerReplacing transactions
/// among `raw` (the node's pool, `pending_victims`), which a newcomer leaves out of its draw as the wallets do (`pocol
/// register`, PR A1); below a full set none (the pool is not scanned).
pub fn removable_json_pending<'b>(chain:&crate::chain::Chain,raw:impl Iterator<Item=&'b [u8]>)->Result<Value,String>{
    let mut out=removable_json(chain)?;
    // Below a full set no replacement can land (registerReplacing refuses every victim), so the pool is not scanned.
    let victims=if out["full"].as_bool()==Some(true){pending_victims(chain,raw)}else{vec![]};
    out["pendingVictims"]=json!(victims.iter().map(|a|format!("{a:#x}")).collect::<Vec<_>>());
    Ok(out)
}
/// FN-2b C4: the registry's removalStatus(victim) view, run on `state` (a head state) at height `next` with timestamp `ts`,
/// as an eth_call would run it: the program's own rule (0 removable; 1 not a live active record; 2 the set not full; 3 no
/// more than M_min active; 4 a share or (re)activation within Theta_inact).
pub fn removal_view_on(state:&dyn View,profile:&pocol_lp4_execution::profile::ProfileIdentity,next:u64,ts:u64,caller:Address,victim:Address)->Result<u64,String>{
    let cp=profile.cp();
    let mut data=keccak256("removalStatus(address)")[..4].to_vec();data.extend_from_slice(victim.into_word().as_slice());
    let tx=revm::primitives::TxEnv{caller,transact_to:revm::primitives::TxKind::Call(apply::program_address(0)),gas_limit:cp.GAS_LIMIT.clamp(1_000_000,30_000_000),gas_price:U256::ZERO,
        value:U256::ZERO,data:data.into(),nonce:None,chain_id:Some(profile.spec().chain_id),..Default::default()};
    let ctx=pocol_lp4_execution::native::NativeBlockContext{height:U256::from(next),timestamp:U256::from(ts),gas_limit:U256::from(cp.GAS_LIMIT.clamp(1_000_000,30_000_000)),base_fee:U256::ZERO,prevrandao:B256::ZERO};
    let st=pocol_lp4_execution::view::Overlay::new(state);
    let r=pocol_lp4_execution::native::simulate_for_profile(&st,tx,&ctx,profile,std::rc::Rc::new(||false)).map_err(|e|format!("The registry could not be read: {e:?}"))?;
    match r.result{
        revm::primitives::ExecutionResult::Success{output,..} if output.data().len()==32=>Ok(U256::from_be_slice(output.data()).to::<u64>()),
        other=>Err(format!("The registry could not judge the member: {other:?}")),
    }
}
/// What a registration by replacement signs and states, decided from the head state alone (no fee, no peers), so that
/// tests can drive the whole quote decision on a real chain.
#[derive(Clone,Debug)]
pub struct ReplacePlan{pub victim:Address,pub value:U256,pub full:U256,pub candidates:usize,pub theta_inact:u64,pub u:u64,pub m_max:u64}
/// FN-2b C4: the registration `me` would send at a full set with `value` (its bond, at most B_reg): a victim chosen by
/// `pick(n)` (an index below n; the wallet draws it at random) among the members removable at the next block, confirmed by
/// the registry's removalStatus view. None when the set is not full (an ordinary register lands).
pub fn replace_plan(chain:&crate::chain::Chain,me:Address,value:U256,pick:impl FnOnce(usize)->usize)->Result<Option<ReplacePlan>,String>{
    replace_plan_excluding(chain,me,value,&[],pick)
}
/// The victims named by registerReplacing transactions among `raw` (the node's pool): each a transaction to the registry
/// with the registerReplacing selector and its 68-byte call shape, decoded for this network. A newcomer's quote leaves
/// them out, so that it does not name a member another pending replacement already takes (that transaction would revert).
pub fn pending_victims<'b>(chain:&crate::chain::Chain,raw:impl Iterator<Item=&'b [u8]>)->Vec<Address>{
    let sel=&keccak256("registerReplacing(address,address)")[..4];
    // RLP keeps the call data contiguous, so a transaction whose bytes never hold the selector is not decoded (and its
    // signature not recovered): pocol_getRemovable answers this for any caller, over a pool of up to 32 MiB.
    raw.filter(|r|r.windows(4).any(|w|w==sel)).filter_map(|r|pocol_lp4_execution::wire::decode_for_profile(r,chain.spec.profile()).ok()).filter_map(|e|{
        let t=e.tx_env();
        (t.transact_to==revm::primitives::TxKind::Call(apply::program_address(0))&&t.data.len()==68&&&t.data[..4]==sel).then(||Address::from_slice(&t.data[48..68]))
    }).collect()
}
/// `replace_plan` with the members in `exclude` (victims of pending replacements, `pending_victims`) left out of the draw.
pub fn replace_plan_excluding(chain:&crate::chain::Chain,me:Address,value:U256,exclude:&[Address],pick:impl FnOnce(usize)->usize)->Result<Option<ReplacePlan>,String>{
    let head=chain.head();let cp=chain.spec.cp();
    let state=chain.view_of(&head.hash).ok_or("The head state is not available")?;
    let active=apply::active_list(state.v()).len() as u64;
    if active<u64::from(cp.M_max){return Ok(None)}
    if apply::miner_record(state.v(),me).is_some(){return Err("This identity already has a registry record".into())}
    let list=removable_members(chain,state.v(),head.height+1,&head_credited(chain));
    if list.is_empty(){return Err(format!("All {} seats are taken and every member has mined or joined within the last {} blocks, so none can be replaced yet. Try again later.",cp.M_max,cp.Theta_inact))}
    let list:Vec<Address>=list.into_iter().filter(|x|!exclude.contains(x)).collect();
    if list.is_empty(){return Err("Every removable member is already named by a pending replacement. Try again after the next block.".into())}
    let victim=list[pick(list.len())%list.len()];
    let code=removal_view_on(state.v(),chain.spec.profile(),head.height+1,head.ts+1,me,victim)?;
    if code!=0{return Err(format!("The registry refused the replacement (code {code}). Try again."))}
    Ok(Some(ReplacePlan{victim,value,full:crate::chain::from_fixed_lp4(&cp.B_reg),candidates:list.len(),theta_inact:u64::from(cp.Theta_inact),u:u64::from(cp.U),m_max:u64::from(cp.M_max)}))
}
impl ReplacePlan{
    /// The quote's fields: what the confirmed registerReplacing does, in the wallet's words.
    pub fn describe(&self)->Value{
        let v=self.victim;
        json!({"replacing":{"victim":format!("{v:#x}"),"removable":self.candidates,"refundAfterBlocks":self.u},
            "steps":[format!("All {} seats are taken. The member {v:#x} has no credited share in the last {} blocks, so the registry can remove it (chosen at random among {} such members).",self.m_max,self.theta_inact,self.candidates),
                format!("It leaves the active set; its bond is refunded after {} blocks (no penalty), and it may register again.",self.u),
                format!("You take its seat with a {} PCOL bond{}.",grouped(self.value),if self.value<self.full{format!(", filled from your rewards up to {} PCOL",grouped(self.full))}else{String::new()})],
            "note":"Checked against the current head. The registry judges the member again when the transaction is included; if it has mined or another newcomer replaced it first, the transaction reverts and only the fee is spent."})
    }
}
/// The status flags at a full set: whether the seats are all taken, how many members are removable
/// at the next block, and whether a newcomer would register by replacement.
/// The count scans the active list (up to M_max records), so it is made only for an identity without a record, the one
/// that could register (by replacement); a registered identity gets 0.
pub fn seat_flags(chain:&crate::chain::Chain,v:&dyn View,next:u64,registered:bool)->(bool,usize,bool){
    let seats_full=seats_full(chain,v);
    let removable=if seats_full&&!registered{removable_members(chain,v,next,&head_credited(chain)).len()}else{0};
    (seats_full,removable,seats_full&&!registered&&removable>0)
}
/// A uniform index below n from the system's secure randomness (the replacement victim).
fn random_index(n:usize)->usize{let mut b=[0u8;8];if getrandom::getrandom(&mut b).is_err(){return 0}(u64::from_le_bytes(b)%(n.max(1) as u64)) as usize}
/// V3: why the registry's topUp() would refuse this record (BadState), in the wallet's words; None
/// for a live, active ACCRUING record (topUp's own condition; the v3 set has no deadline).
pub fn v3_top_up_refusal(record:Option<&apply::MinerRecord>,full:U256)->Option<String>{
    let Some(r)=record.filter(|r|!r.tomb&&matches!(r.bond_state,1|4)) else{return Some("Top-up needs a registry record that is still earning its bond. Register first (the bond can start at 0 PCOL and is earned from your mining rewards).".into())};
    if r.bond_state==1{return Some(format!("The bond is already held in full ({} PCOL): there is nothing to top up.",grouped(full)))}
    if r.status!=1{return Some("This record has exited (by its own exit, or replaced at a full set), and the registry accepts a top-up only from an active record. Its earned bond is refunded at its due height; reactivate it first to keep filling it.".into())}
    None
}
/// V3-08: whether `raw` (pooled transactions) holds a maintenance operation of `me` (topUp() or
/// setRewardAddress(address) sent to the Registry). The registry takes one per identity per block (a second in the same
/// block reverts RegOpsLimit, and a top-up after the bond became HELD reverts BadState), so the wallet offers no top-up
/// while one is pending: a second would be included as a status-0 receipt and cost its fee.
pub fn pending_maintenance<'b>(chain:&crate::chain::Chain,me:Address,raw:impl Iterator<Item=&'b [u8]>)->bool{
    let (top,reward)=(selector("topUp()"),selector("setRewardAddress(address)"));
    raw.filter_map(|r|pocol_lp4_execution::wire::decode_for_profile(r,chain.spec.profile()).ok()).any(|e|{
        let t=e.tx_env();
        e.sender()==me&&t.transact_to==revm::primitives::TxKind::Call(apply::program_address(0))&&t.data.len()>=4&&(t.data[..4]==top[..]||t.data[..4]==reward[..])
    })
}
/// V3: the status fields the wallet adds for `id` with registry record `record` at the next block
/// `next`: bondRemaining (the bond an active ACCRUING record still earns from its rewards or a top-up, no deadline; null
/// for an exited record, which earns nothing more: its bond is refunded at dueHeight unless it reactivates, and its rejoin
/// step says when) and reactivation (the V3-09 clock: lastAt, cooldownBlocks and allowedFrom while it is still ahead).
/// Always Some.
pub fn v3_status(chain:&crate::chain::Chain,v:&dyn View,id:Address,record:Option<&apply::MinerRecord>,next:u64)->Option<Value>{
    let target=crate::chain::from_fixed_lp4(&chain.spec.cp().B_reg);
    let clock=reactivation_clock(chain,v,id);
    Some(json!({
        "bondRemaining":record.filter(|r|r.status==1&&!r.tomb&&r.bond_state==apply::SystemPrograms::ACCRUING).map(|r|coins(target.saturating_sub(r.bond))),
        // allowedFrom only while it is still ahead of the next block: a past height allows nothing new.
        "reactivation":clock.map(|c|json!({"lastAt":(c.last!=0).then_some(c.last),"cooldownBlocks":c.c_react,"allowedFrom":c.allowed_from_ahead(next)}))}))
}
/// Registry calls of a rejoin, sent by the member itself to `apply::program_address(0)` with value 0.
pub fn exit_calldata()->Bytes{selector("deregister()")}
pub fn reactivate_calldata()->Bytes{selector("reactivate()")}
#[derive(Debug,PartialEq,Eq)]
enum Action { Wait, Stop(String), Done, Reactivate }
/// One step of a confirmed rejoin. `exit`/`last` are the local states (tx_state) of the exit and of
/// the latest reactivation; `head` is the local head height.
fn decide(step:RejoinStep,plan:&Rejoin,head:u64,exit:Option<&str>,last:Option<&str>,has_record:bool)->Action{
    match step{
        // Active while the exit is still unresolved (the empty-set fallback lists every live member):
        // finishing now would leave the exit to land with no reactivation behind it.
        RejoinStep::Active=>match plan.exit{
            Some((_,since)) if matches!(exit,Some("Pending"|"Unconfirmed"))&&head<=since.saturating_add(EXIT_WAIT_BLOCKS)=>Action::Wait,
            _=>Action::Done,
        },
        RejoinStep::Exit=>match plan.exit{
            None=>Action::Stop("The account has not exited yet. Review Rejoin mining again.".into()),
            Some(_) if exit==Some("Reverted")=>Action::Stop("The exit transaction reverted. Nothing changed; review Rejoin mining again.".into()),
            Some((_,since)) if head>since.saturating_add(EXIT_WAIT_BLOCKS)=>Action::Stop("The exit transaction was not included. Nothing changed; review Rejoin mining again.".into()),
            Some(_)=>Action::Wait,
        },
        RejoinStep::Wait{..}=>Action::Wait,
        RejoinStep::Reactivate{closes}=>{
            // An included reactivation shows as Active from the state; one in the pool is left to land.
            if matches!(last,Some("Pending"|"Included"))||plan.tried_at==Some(head){Action::Wait}
            else if plan.attempts>=REACTIVATE_ATTEMPTS{Action::Stop(format!("Reactivation did not succeed after {REACTIVATE_ATTEMPTS} attempts. The bond is refunded at block {closes}; register again after that."))}
            else{Action::Reactivate}
        }
        RejoinStep::Missed=>Action::Stop("The reactivation window passed. The bond is refunded when the record is removed; register again after that.".into()),
        RejoinStep::ClockMissed{refund,allowed_from}=>Action::Stop(clock_missed_message(refund,allowed_from)),
        // The set filled while the plan waited (or the member was replaced): reactivate() would revert, so stop.
        RejoinStep::Full{refund}=>Action::Stop(full_message(refund)),
        // V3-09 (defensive: never on an admitted node): the identity reactivated recently (an exit now would leave too short a
        // window): no plan step, say when to review.
        RejoinStep::Cooldown{exit_from}=>Action::Stop(format!("This identity reactivated recently; review Rejoin mining again from block {exit_from}.")),
        RejoinStep::Unavailable=>Action::Stop(if has_record{"The registry record can no longer be reactivated."}else{"The registry record was removed and its bond refunded. Register again to mine."}.into()),
    }
}
/// A transaction's local state: in the pool, or its canonical receipt (Included/Reverted at a height).
fn tx_state(n:&Node,hash:&B256)->(&'static str,Option<u64>){
    let state=if n.pool.txs.iter().any(|(h,_)|h==hash){"Pending"}else{"Unconfirmed"};
    if let Ok(locations)=n.history.tx_locations(hash){
        for (block,index) in locations{
            // C-1 S5: the canonical block, held in memory or below the window (canonical index).
            if let Ok(Some(height))=n.canon_height(&block){
                if let Ok(Some(full))=n.view_by_hash(&block,crate::node::Want{receipts:true}){if let Some(raw)=full.receipts.get(index){
                    // EIP-2718 receipts: the first RLP field is the execution status.
                    let bytes=if raw.first().is_some_and(|b|*b<0x80){&raw[1..]}else{raw.as_slice()};
                    let success=crate::rlp::decode(bytes).ok().is_some_and(|r|r.list().and_then(|l|l.first()).and_then(|v|v.bytes())==Some(&[1]));
                    return (if success{"Included"}else{"Reverted"},Some(height));
                }}break;
            }
        }
    }
    (state,None)
}

/// Human coin amounts are decimal strings, never IEEE754/JSON numbers.
pub fn amount(text:&str)->Result<U256,String>{
    if text.is_empty()||text.len()>80{return Err("Enter a positive amount with up to 18 decimal places".into())}
    let mut parts=text.split('.');let whole=parts.next().unwrap();let fraction=parts.next().unwrap_or("");
    if parts.next().is_some()||whole.is_empty()||!whole.bytes().all(|c|c.is_ascii_digit())||!fraction.bytes().all(|c|c.is_ascii_digit())||fraction.len()>18{return Err("Use digits and at most 18 decimal places".into())}
    let value=format!("{whole}{fraction}{}","0".repeat(18-fraction.len())).parse::<U256>().map_err(|_|"Amount is too large")?;
    if value.is_zero(){return Err("Amount must be greater than zero".into())}Ok(value)
}
pub fn coins(wei:U256)->String{
    let s=format!("{:0>19}",wei.to_string());let at=s.len()-18;let frac=s[at..].trim_end_matches('0');
    if frac.is_empty(){s[..at].to_owned()}else{format!("{}.{}",&s[..at],frac)}
}
/// Wallet UX-01: `coins` for text a person reads (messages, notes): the whole part grouped by thousands with commas,
/// every fraction digit kept. String operations only. Machine fields keep `coins` (canonical, no separators).
pub fn grouped(wei:U256)->String{
    let c=coins(wei);let (whole,rest)=c.split_at(c.find('.').unwrap_or(c.len()));
    let mut out=String::with_capacity(c.len()+whole.len()/3);
    for (i,d) in whole.chars().enumerate(){if i>0&&(whole.len()-i)%3==0{out.push(',')}out.push(d)}
    out.push_str(rest);out
}
/// The ordinary-transfer gas the send screen uses (and the only one `max_send` computes for).
const TRANSFER_GAS:u64=21_000;
impl<'a> Wallet<'a>{
    /// The key comes first: `Home::key` finishes an interrupted restore, which moves another account's activity aside.
    pub fn new(home:&'a Home)->Result<Self,String>{
        let key=home.key()?;let path=home.path.join(crate::launcher::ACTIVITY_FILE);
        let activity=if path.exists(){let bytes=crate::launcher::read_bounded(&path)?;let a:VecDeque<Value>=serde_json::from_slice(&bytes).map_err(|_|"Wallet activity is damaged; preserve it before recovery")?;if a.len()>100{return Err("Wallet activity exceeds limit".into())}a}else{VecDeque::new()};
        // The device role is read before the node starts; every start is mining off.
        Ok(Self{home,key,quote:None,rejoin:None,activity,mode:read_mode(&home.path),mode_saved:true,stopped:false,network_checks:true})
    }
    /// The device role this engine runs with.
    pub fn mode(&self)->AppMode{self.mode}
    /// Whether the role in use is the one saved in MODE_FILE (false after a switch to wallet only that could not be
    /// saved): the apps then send the same choice again, so the user can retry the save once storage is fixed.
    pub fn mode_saved(&self)->bool{self.mode_saved}
    /// The head's registry record, whether the account is in A_{head+1} (None if unknown) and the step.
    fn rejoin_view(&self,n:&Node)->(Option<apply::MinerRecord>,Option<bool>,RejoinStep){
        let addr=self.key.address();let head=n.chain.head();
        let record=n.chain.view_of(&head.hash).and_then(|s|apply::miner_record(s.v(),addr));
        let member=n.chain.membership(head,head.height+1).ok().map(|m|m.ids().contains(&types::raw_addr(addr)));
        // The step is chain_rejoin_step's, the function the on-chain tests check, so status and Rejoin mining cannot drift
        // from it (Unavailable without the head state or the membership).
        (record,member,chain_rejoin_step(&n.chain,addr))
    }
    pub fn status(&self,n:&Node)->Value{
        let addr=self.key.address();let head=n.chain.head();let state=n.chain.view_of(&head.hash);
        let account=state.as_ref().and_then(|s|s.v().account(&addr));
        let balance=account.map(|a|a.info.balance).unwrap_or_default();
        let (record,member,step)=self.rejoin_view(n);
        // A HELD or ACCRUING active record mines: probation keeps a nonce range.
        let eligible=record.as_ref().is_some_and(|r|r.status==1&&!r.tomb&&matches!(r.bond_state,1|4));
        let target=crate::chain::from_fixed_lp4(&n.chain.spec.cp().B_reg);
        let probation=record.as_ref().filter(|r|r.status==1&&!r.tomb&&r.bond_state==apply::SystemPrograms::ACCRUING);
        let mut activity=self.activity.clone();
        for item in &mut activity{
            let parsed=item["hash"].as_str().and_then(|s|s.parse::<B256>().ok());
            if let Some(hash)=parsed{
                let (state,height)=tx_state(n,&hash);item["state"]=json!(state);
                if let Some(h)=height{item["height"]=json!(h);item["confirmations"]=json!(head.height-h+1);}
            }
        }
        let enabled=n.cfg.miner.is_some();
        let mining_state=if let Some(plan)=&self.rejoin{
            match step{
                RejoinStep::Exit=>"Rejoining — waiting for the exit transaction".to_owned(),
                RejoinStep::Wait{opens,..}=>format!("Rejoining — reactivation opens at block {opens}"),
                RejoinStep::Reactivate{closes}=>format!("Rejoining — reactivation attempt {} of {REACTIVATE_ATTEMPTS}, before block {closes}",plan.attempts.max(1)),
                _=>"Rejoining — updating".to_owned(),
            }
        }else{match (enabled,step){
            (true,RejoinStep::Active)=>"Enabled — in the active set, mining assigned work".to_owned(),
            (false,RejoinStep::Active)=>"Off — in the active set; enable mining to keep the place".to_owned(),
            (_,RejoinStep::Exit)=>"Inactive — no recent shares, so no assigned work. Use Rejoin mining.".to_owned(),
            (_,RejoinStep::Wait{opens,closes})=>format!("Exited — reactivate between blocks {opens} and {} with Rejoin mining",closes-1),
            (_,RejoinStep::Reactivate{closes})=>format!("Exited — reactivate before block {closes} with Rejoin mining"),
            (_,RejoinStep::Missed)=>"Exited — the bond is being refunded; register again to mine".to_owned(),
            (_,RejoinStep::ClockMissed{refund,allowed_from})=>format!("Exited — this identity reactivated recently (next reactivation allowed from block {allowed_from}), so it cannot reactivate before the bond refund at block {refund}; register again after that"),
            (_,RejoinStep::Full{refund})=>format!("Exited — all seats are taken, so this account cannot reactivate; the bond is refunded at block {refund}, then register again"),
            // V3-09 (defensive: never on an admitted node): one reactivation per C_react blocks.
            (_,RejoinStep::Cooldown{exit_from})=>format!("Inactive — out of the active set. This identity reactivated recently (one reactivation per {} blocks): Rejoin mining opens at block {exit_from}",n.chain.spec.cp().C_react),
            (true,_)=>"Enabled — awaiting eligible membership".to_owned(),
            (false,_)=>"Off — wallet keeps validating".to_owned(),
        }};
        let wallet_only=self.mode==AppMode::Wallet;
        // Shown on the wallet card and the Settings role card: wallet only has no Mining tab.
        let role_warning=if wallet_only&&eligible{REGISTERED_WALLET_ONLY}else{""};
        let mining_state=if wallet_only{
            let mut text="Wallet only — this device validates blocks and never mines".to_owned();
            if !role_warning.is_empty(){text.push_str(" · ");text.push_str(role_warning);}
            text
        }else{mining_state};
        let mut rejoin=step_json(step);
        rejoin["inProgress"]=json!(self.rejoin.is_some());rejoin["attempts"]=json!(self.rejoin.as_ref().map(|p|p.attempts).unwrap_or(0));
        let registry=match &record{None=>"none",Some(r) if r.tomb=>"removed",Some(r) if !matches!(r.bond_state,1|4)=>"closed",
            Some(r) if r.status==1&&r.bond_state==apply::SystemPrograms::ACCRUING=>"probation",Some(r) if r.status==1=>"member",Some(r) if r.status==2=>"exited",Some(_)=>"closed"};
        // No deadline: the V3 set has none (FN-2b C3), so the bond fills from rewards without one.
        let mining_state=match probation{
            Some(r) if self.rejoin.is_none()&&!wallet_only=>format!("{mining_state} · Bond {} of {} PCOL, earned from your mining rewards (no deadline)",grouped(r.bond),grouped(target)),
            _=>mining_state,
        };
        let (seats_full,removable,replacing)=state.as_ref().map(|s|seat_flags(&n.chain,s.v(),head.height+1,record.is_some())).unwrap_or((false,0,false));
        let diag=n.incompatible_json();
        // V3: the bond still to earn and the reactivation clock.
        let v3=state.as_ref().and_then(|s|v3_status(&n.chain,s.v(),addr,record.as_ref(),head.height.saturating_add(1)));
        let mut status=json!({"type":"status","address":format!("{addr:#x}"),"balance":coins(balance),"balanceWei":balance.to_string(),
            "chainId":n.chain.spec.chain_id(),"genesisHash":types::hex(&n.chain.spec.genesis_hash()),"height":head.height,"peers":n.peer_count(),"headTime":head.ts,
            "appMode":self.mode.as_str(),"appModeSaved":self.mode_saved,"roleWarning":role_warning,"miningEnabled":enabled,"miningEligible":eligible,"registered":record.is_some(),
            "miningActive":member,"registryStatus":registry,"rejoin":rejoin,
            "rejoinAvailable":!wallet_only&&self.rejoin.is_none()&&matches!(step,RejoinStep::Exit|RejoinStep::Wait{..}|RejoinStep::Reactivate{..}),
            "miningState":mining_state,
            "blocksMined":n.stats.mined,"bond":coins(target),
            "bondHeld":record.as_ref().map(|r|coins(r.bond)),"bondTarget":coins(target),
            // V3-08: hidden while a top-up or reward-address change of this account is pending (QuoteTopUp refuses then).
            "topUpAvailable":!wallet_only&&probation.is_some()&&!pending_maintenance(&n.chain,addr,n.pool.sender_raw(addr)),
            // FN-2b C4: all seats taken, the members removable at the next block, and whether
            // quote_register would register this identity by replacing one of them.
            "seatsFull":seats_full,"removableSeats":removable,"registerReplaces":replacing,
            "lifetime":n.status_json()["lifetime"],"activity":activity,"currency":"PCOL",
            // Whether this chain's PCOL is a test currency: not on a public network chain (readiness::test_currency).
            "testCurrency":crate::readiness::test_currency(n.chain.spec.chain_id()),
            // Why peers were refused (VA-SPEC §2.5, attack A2-6), so the wallet can tell a lagging node what to do.
            "incompatiblePeers":diag["incompatiblePeers"],"lastIncompatibleReason":diag["lastIncompatibleReason"]});
        if let Some(Value::Object(fields))=v3{for (k,v) in fields{status[k]=v;}}
        // Stage 4 PR B6: the location-sharing choice and the client's state (no address, ticket or key in it).
        {
            use crate::node::presence::client::{read_consent,DISCLOSURE_VERSION};
            let client=n.presence_status();
            status["presence"]=json!({"consent":read_consent(&self.home.path),"disclosureVersion":DISCLOSURE_VERSION,
                "available":client.is_some(),"client":client});
        }
        crate::network_display::annotate(status)
    }
    pub fn handle(&mut self,n:&mut Node,raw:&str)->Value{
        let result=(||{
            if raw.len()>MAX_COMMAND{return Err("Command exceeds 4 KiB".into())}
            let command:Command=serde_json::from_str(raw).map_err(|_|"Invalid wallet command")?;
            self.execute(n,command)
        })();
        result.unwrap_or_else(|e:String|json!({"type":"error","message":e}))
    }
    fn execute(&mut self,n:&mut Node,command:Command)->Result<Value,String>{
        match command{
            Command::Status=>Ok(self.status(n)),
            Command::Stop=>{self.stopped=true;Ok(json!({"type":"stopping"}))},
            Command::Cancel=>{self.quote=None;Ok(json!({"type":"cancelled"}))},
            Command::SetMode{mode}=>{
                if let Some(why)=mode_change_refusal(mode,self.rejoin.is_some()){return Err(why.into())}
                let saved=write_mode(&self.home.path,mode);
                if mode==AppMode::Wallet{
                    // Wallet only stops mining at once, and a reviewed mining quote can no longer be confirmed, even
                    // when the file cannot be written (full or read-only storage): that only fails safe. The file then
                    // keeps its earlier role, and miner mode always starts with mining off.
                    self.mode=mode;self.mode_saved=saved.is_ok();n.set_mining_key(None);
                    if self.quote.as_ref().is_some_and(|q|!quote_allowed(mode,q.kind)){self.quote=None;}
                    saved.map_err(|e|format!("{WALLET_ONLY_NOT_SAVED} ({e})"))?;
                }else{
                    // Wallet and miner is stored first: if the file cannot be written nothing changes.
                    saved.map_err(|e|format!("The device role could not be saved: {e}"))?;
                    self.mode=mode;self.mode_saved=true;
                }
                // B6: the presence client follows the role (wallet only closes its gate at once).
                n.set_presence_role(self.mode==AppMode::Miner);
                let mut v=self.status(n);v["type"]=json!("mode");Ok(v)
            },
            Command::SetPresence{consent,disclosure_version}=>{
                use crate::node::presence::client::{withdraw_file,write_consent,Withdrawn};
                if consent{
                    // Giving consent needs the disclosure the user saw to be the current one, and the file saved. A
                    // write whose flush is unconfirmed can only be lost toward off (privacy-safe), so it is accepted.
                    let _unconfirmed=write_consent(&self.home.path,true,disclosure_version).map_err(|e|format!("The location-sharing choice could not be saved: {e}"))?;
                    n.presence_consent_changed();
                }else{
                    // Withdrawing always takes effect at once, even when storage fails: the file is rewritten, or
                    // removed (a missing file is off), and the running client stops for this run whatever happens.
                    // Off in memory for this run in every case (mining and the wallet are never affected), then on disk:
                    // the withdrawal record first, then presence.json. Not saved at all: the error says so plainly.
                    n.presence_withdraw();
                    // Stage 4 PR C1 (owner decision D2): the outcome as a field, `withdrawal`, so that an app never has
                    // to infer it from the English text. The replies keep their types and messages: a confirmed
                    // withdrawal is the `presence` status, the other two the same `error` objects as before.
                    let outcome=withdraw_file(&self.home.path);
                    let field=withdrawal_field(&outcome);
                    match outcome{
                        // Confirmed on disk: the disk keeps it off; the in-memory stop is lifted so a later consent
                        // counts again.
                        Ok(Withdrawn::Saved|Withdrawn::SavedPartly)=>n.presence_withdrawal_saved(),
                        // Written but not confirmed on disk: never reported as saved, and the in-memory stop stays.
                        Ok(Withdrawn::Unconfirmed(why))=>return Ok(json!({"type":"error","withdrawal":field,"message":format!("Location sharing is off now, and this app keeps it off until it restarts. The choice was written, but the device could not confirm that it reached storage ({why}). If the device crashes or loses power before it is stored, the choice could be lost: after a restart, check that sharing is off and turn it off again if needed.")})),
                        Err(e)=>return Ok(json!({"type":"error","withdrawal":field,"message":format!("Location sharing is off now for this run, but the choice could NOT be saved anywhere ({e}). This app stops sharing until it restarts. Nothing records this withdrawal, so after a restart sharing could resume if the PoCol home can be written by then (while it cannot, sharing stays off): turn it off again then.")})),
                    }
                    let mut v=self.status(n);v["type"]=json!("presence");v["withdrawal"]=json!(field);return Ok(v);
                }
                let mut v=self.status(n);v["type"]=json!("presence");Ok(v)
            },
            Command::Mining{enabled:true} if self.mode==AppMode::Wallet=>Err(WALLET_ONLY.into()),
            Command::QuoteRegister{..}|Command::QuoteTopUp{..}|Command::QuoteRejoin if self.mode==AppMode::Wallet=>Err(WALLET_ONLY.into()),
            Command::Mining{enabled}=>{
                if enabled&&!self.status(n)["miningEligible"].as_bool().unwrap_or(false){return Err("This account is not eligible to mine. Register and wait for inclusion and eligibility first.".into())}
                n.set_mining_key(if enabled{Some(self.home.key()?)}else{None});let mut v=self.status(n);v["type"]=json!("mining");Ok(v)
            },
            Command::QuoteSend{to,amount:a}=>{
                let to=transfer_recipient(n,&to)?;
                self.quote(n,"transfer",to,amount(&a)?,Bytes::new(),TRANSFER_GAS)
            },
            Command::MaxSend{to}=>{let to=transfer_recipient(n,&to)?;self.max_send(n,to)},
            Command::QuoteRegister{bond}=>{
                if self.status(n)["registered"].as_bool().unwrap_or(false){return Err("This identity already has a registry record".into())}
                let full=crate::chain::from_fixed_lp4(&n.chain.spec.cp().B_reg);
                let value=match bond.as_deref(){
                    None|Some("0")=>U256::ZERO,
                    Some(text)=>amount(text)?,
                };
                if value>full{return Err(format!("The bond is at most {} PCOL",grouped(full)))}
                // The v3 Registry accepts a self reward address without a prior transaction (R9).
                // FN-2b C4: at a full set, registerReplacing into the seat of a removable member chosen at random.
                let pending=pending_victims(&n.chain,n.pool.txs.iter().map(|(_,raw)|raw.as_slice()));
                if let Some(plan)=replace_plan_excluding(&n.chain,self.key.address(),value,&pending,random_index)?{
                    let mut q=self.quote(n,"registration",apply::program_address(0),value,replacing_calldata(self.key.address(),plan.victim),REPLACE_GAS)?;
                    if let Value::Object(fields)=plan.describe(){for (k,v) in fields{q[k]=v;}}
                    q["bondTarget"]=json!(coins(full));q["probation"]=json!(value<full);
                    return Ok(q)
                }
                let mut q=self.quote(n,"registration",apply::program_address(0),value,register_calldata(self.key.address()),EARNIN_REGISTER_GAS)?;
                q["bondTarget"]=json!(coins(full));q["probation"]=json!(value<full);
                Ok(q)
            },
            Command::QuoteTopUp{amount:requested}=>{
                let (record,_,_)=self.rejoin_view(n);let full=crate::chain::from_fixed_lp4(&n.chain.spec.cp().B_reg);
                // V3: the registry's topUp takes value only from a live, active ACCRUING record; say which of those the
                // record is missing.
                if let Some(why)=v3_top_up_refusal(record.as_ref(),full){return Err(why)}
                // V3-08: one maintenance operation per identity per block; a second top-up behind a pending one reverts.
                if pending_maintenance(&n.chain,self.key.address(),n.pool.sender_raw(self.key.address())){
                    return Err("A bond top-up or reward-address change from this account is still pending, and the registry takes one per block. Wait until it is included, then review the top-up again.".into())
                }
                let r=record.filter(|r|r.status==1&&!r.tomb&&r.bond_state==apply::SystemPrograms::ACCRUING).ok_or("Top-up needs an active probation record")?;
                let remaining=full-r.bond;
                let value=match requested.as_deref(){None=>remaining,Some(text)=>amount(text)?};
                if value>remaining{return Err(format!("At most {} PCOL remains to fill the bond",grouped(remaining)))}
                let mut q=self.quote(n,"topup",apply::program_address(0),value,keccak256("topUp()")[..4].to_vec().into(),REGISTRY_CALL_GAS)?;
                q["bondTarget"]=json!(coins(full));q["bondHeld"]=json!(coins(r.bond));
                // V3-08: topUp is a maintenance operation, at most one per identity per block.
                q["bondRemaining"]=json!(coins(remaining));
                q["note"]=json!(format!("The bond becomes HELD once it reaches {} PCOL; the rest of this top-up returns to you if rewards fill part of it first. The registry takes one bond top-up or reward-address change per identity per block, and eight such operations per block across the network (REG_MAINT_MAX): if they are used up before this one, the top-up reverts and only the fee is spent.",grouped(full)));
                Ok(q)
            },
            Command::QuoteRejoin=>self.quote_rejoin(n),
            Command::Confirm{quote_id}=>{
                let q=self.quote.take().ok_or("Review a transaction first")?;
                if !quote_allowed(self.mode,q.kind){return Err(WALLET_ONLY.into())}
                if q.id!=quote_id||Instant::now()>q.deadline{return Err("Review expired or changed. Review the transaction again.".into())}
                if q.rejoin.is_some()&&self.rejoin.is_some(){return Err("Rejoining is already in progress".into())}
                let submitted=match &q.tx{
                    Some(tx)=>{
                        if n.pool_view().account(&self.key.address()).map(|a|a.info.nonce).unwrap_or(0)!=tx.nonce{return Err("Account nonce changed. Review again.".into())}
                        let hash=n.submit_tx(tx.sign_1559(&self.key),true)?;
                        Some((hash,self.record_activity(hash,q.kind,tx)))
                    }
                    None=>None,
                };
                if let Some((max_fee,priority))=q.rejoin{
                    self.rejoin=Some(Rejoin{exit:submitted.map(|(h,_)|(h,n.chain.head().height)),max_fee,priority,attempts:0,last:None,tried_at:None});
                }
                Ok(match submitted{
                    Some((hash,saved))=>json!({"type":"submitted","hash":format!("{hash:#x}"),"historySaved":saved}),
                    None=>json!({"type":"rejoin","state":"Scheduled","message":"Reactivation is scheduled. Keep the wallet open until the account is back in the active set."}),
                })
            }
        }
    }
    /// Public history only. Failure does not pretend that an already relayed transaction was unsent.
    fn record_activity(&mut self,hash:B256,kind:&str,tx:&Tx)->bool{
        self.activity.push_front(json!({"hash":format!("{hash:#x}"),"kind":kind,"to":tx.to.map(|a|format!("{a:#x}")),"amount":coins(tx.value),"state":"Pending","time":crate::node::now_s()}));
        self.activity.truncate(100);
        let file=self.home.path.join("wallet-activity.json");
        serde_json::to_vec(&self.activity).ok().is_some_and(|bytes|save_file(&file,"wallet-activity",&bytes).is_ok())
    }
    fn quote_rejoin(&mut self,n:&Node)->Result<Value,String>{
        if self.rejoin.is_some(){return Err("Rejoining is already in progress".into())}
        let cp=n.chain.spec.cp();let (w_act,u)=(u64::from(cp.W_act),u64::from(cp.U));
        if w_act>=u{return Err("This network's registry leaves no reactivation window".into())}
        let (_,_,step)=self.rejoin_view(n);
        let (kind,tx_data)=match step{
            RejoinStep::Exit=>{
                let head=n.chain.head();
                let active=n.chain.view_of(&head.hash).map(|s|apply::active_list(s.v()).len()).unwrap_or(0);
                if active as u64<=u64::from(cp.M_min){return Err("The registry needs more active members before this account can exit and reactivate".into())}
                ("rejoin",Some(exit_calldata()))
            }
            RejoinStep::Wait{..}|RejoinStep::Reactivate{..}=>("reactivation",None),
            other=>return Err(rejoin_refusal(other).unwrap_or_default()),
        };
        let fee=self.fee(n)?;
        let count=u64::from(REACTIVATE_ATTEMPTS)+u64::from(tx_data.is_some());
        let cost=fee.max_fee.checked_mul(U256::from(REGISTRY_CALL_GAS*count)).ok_or("Fee overflow")?;
        if cost>fee.balance{return Err("Insufficient available balance for the maximum fees".into())}
        let to=apply::program_address(0);
        let tx=tx_data.map(|data|Tx{chain_id:n.chain.spec.chain_id(),nonce:fee.nonce,max_priority:fee.priority,max_fee:fee.max_fee,gas:REGISTRY_CALL_GAS,to:Some(to),value:U256::ZERO,data});
        let mut steps=Vec::new();
        let head=n.chain.head();let next=head.height.saturating_add(1);
        let clock=n.chain.view_of(&head.hash).and_then(|st|reactivation_clock(&n.chain,st.v(),self.key.address()));
        match (tx.is_some(),v3_rejoin_window(step,next,w_act,u,clock)){
            // V3-09: the window the record's own clock leaves, in block heights.
            (true,Some((opens,closes)))=>{steps.push("Sign now: leave the registry (deregister). The bond stays locked.".to_owned());
                // One signature per new head while the window is open: closes - opens of them at most.
                let tries=closes.saturating_sub(opens).min(u64::from(REACTIVATE_ATTEMPTS));
                steps.push(format!("If the exit is included in block {next}, the wallet signs reactivate() from block {opens} and it must be included before block {closes} ({} blocks, so up to {tries} attempt{}). If the exit is included later, the window closes later too.",closes.saturating_sub(opens),if tries==1{""}else{"s"}));}
            (true,None)=>{steps.push("Sign now: leave the registry (deregister). The bond stays locked.".to_owned());
                steps.push(format!("After {w_act} blocks, the wallet signs reactivate() and has {} blocks for it to be included.",u-w_act));}
            (false,Some((opens,closes)))=>steps.push(format!("The wallet signs reactivate() from block {} (up to {REACTIVATE_ATTEMPTS} times); it must be included before block {closes}.",opens.max(next))),
            (false,None)=>steps.push(format!("The wallet signs reactivate() when the window opens, up to {REACTIVATE_ATTEMPTS} times.")),
        }
        // V3-09: the reactivation starts the record's C_react clock. FN-2b C4: an exit frees a seat that a newcomer may
        // take; reactivate() reverts (Capacity) while every seat is taken, and the plan then stops.
        steps.push(format!("A reactivation starts a {}-block cooldown: this identity cannot reactivate again before it ends.",cp.C_react));
        if tx.is_some(){steps.push("While this account is out, a newcomer may take the free seat. If every seat is taken when the window opens, reactivation is refused: the wallet stops, the bond is refunded at the end of the window, and you register again.".to_owned());}
        steps.push("Mining turns on once this account is back in the active set. Keep the wallet open until then.".to_owned());
        steps.push(format!("If the window passes, the registry refunds the bond after {u} blocks and you register again."));
        let id=quote_id()?;
        let mut result=json!({"type":"quote","quoteId":id,"kind":kind,"to":format!("{to:#x}"),"from":format!("{:#x}",self.key.address()),"amount":"0",
            "maximumFee":coins(cost),"maximumTotal":coins(cost),"transactions":count,"steps":steps,"chainId":n.chain.spec.chain_id(),"expiresInSeconds":60});
        result["rejoin"]=step_json(step);
        self.quote=Some(Quote{id,deadline:Instant::now()+Duration::from_secs(60),kind,tx,rejoin:Some((fee.max_fee,fee.priority))});Ok(result)
    }
    /// Advances a confirmed rejoin from the head. Called by the event loop; returns an event to show.
    pub fn advance(&mut self,n:&mut Node)->Option<Value>{
        // Wallet only never mines, whatever started the node's miner.
        if self.mode==AppMode::Wallet&&n.cfg.miner.is_some(){n.set_mining_key(None);}
        let mut plan=self.rejoin.take()?;
        let (record,_,step)=self.rejoin_view(n);let head=n.chain.head().height;
        let exit=plan.exit.map(|(h,_)|tx_state(n,&h).0);let last=plan.last.map(|h|tx_state(n,&h).0);
        let stop=|message:String|Some(json!({"type":"rejoin","state":"Stopped","message":message}));
        match decide(step,&plan,head,exit,last,record.is_some()){
            Action::Wait=>{self.rejoin=Some(plan);None}
            Action::Stop(message)=>stop(message),
            // A rejoin cannot be under way in wallet-only mode (the switch is refused); kept off if it ever is.
            Action::Done if self.mode==AppMode::Wallet=>Some(json!({"type":"rejoin","state":"Rejoined","message":"Back in the active mining set. This device is set to wallet only, so mining stays off."})),
            Action::Done=>match self.home.key(){
                Ok(key)=>{n.set_mining_key(Some(key));Some(json!({"type":"rejoin","state":"Rejoined","message":"Back in the active mining set. Mining is on; keep it running to stay active."}))}
                Err(e)=>stop(format!("Back in the active set, but mining could not start: {e}")),
            },
            Action::Reactivate=>{
                plan.tried_at=Some(head);plan.attempts+=1;
                let nonce=n.pool_view().account(&self.key.address()).map(|a|a.info.nonce).unwrap_or(0);
                let tx=Tx{chain_id:n.chain.spec.chain_id(),nonce,max_priority:plan.priority,max_fee:plan.max_fee,gas:REGISTRY_CALL_GAS,to:Some(apply::program_address(0)),value:U256::ZERO,data:reactivate_calldata()};
                let event=match n.submit_tx(tx.sign_1559(&self.key),true){
                    Ok(hash)=>{plan.last=Some(hash);self.record_activity(hash,"reactivation",&tx);
                        json!({"type":"rejoin","state":"Reactivating","hash":format!("{hash:#x}"),"attempt":plan.attempts,"message":format!("Reactivation submitted (attempt {} of {REACTIVATE_ATTEMPTS}).",plan.attempts)})}
                    Err(e)=>json!({"type":"rejoin","state":"Retrying","attempt":plan.attempts,"message":format!("Reactivation was not accepted: {e}")}),
                };
                self.rejoin=Some(plan);Some(event)
            }
        }
    }
    /// Tests only (a single node on a fixture chain): quote without a peer and on an old head. The wallet engine never
    /// calls it.
    #[doc(hidden)]
    pub fn without_network_checks(mut self)->Self{self.network_checks=false;self}
    fn fee(&self,n:&Node)->Result<Fee,String>{
        let head=n.chain.head();
        if self.network_checks{
            if n.peer_count()==0{return Err("Connect to the network before sending".into())}
            if head.ts.saturating_add(180)<crate::node::now_s(){return Err("The local chain is behind. Wait for synchronization.".into())}
        }
        let pending=n.pool_view();let account=pending.account(&self.key.address());
        let nonce=account.as_ref().map(|a|a.info.nonce).unwrap_or(0);
        let balance=account.map(|a|a.info.balance).unwrap_or_default();
        let floor=n.chain.spec.base_fee_floor(head.height.saturating_add(1));
        let base=if head.height==0{crate::chain::from_fixed_lp4(&n.chain.spec.cp().baseFee0).max(floor)}else{pocol_lp4_execution::fees::next_base_fee(head.base_fee,head.gas_used,head.header.gas_limit,floor).map_err(|_|"Invalid base fee")?};
        let priority=U256::from(1_000_000_000u64);let max_fee=base.checked_mul(U256::from(2)).and_then(|b|b.checked_add(priority)).ok_or("Fee overflow")?;
        Ok(Fee{nonce,balance,priority,max_fee})
    }
    /// Wallet UX-02 `max_send`: read only (`&self`: the quote slot is neither created, replaced nor cleared; nothing is
    /// signed or queued). The same checks and fee rule as `quote_send` (connected and synchronized, the next base fee x2
    /// + 1 gwei priority, 21,000 gas). The balance basis is conservative: the smaller of the pending-state balance (what
    /// `quote_send` checks) and the node's head-state balance less every pooled and parked transaction of this account
    /// at gas limit x max fee + value (what the pool's overdraft rule admits). Pending incoming funds are never counted;
    /// bonds are held by the registry, never in this balance. Review revalidates with `quote_send`.
    fn max_send(&self,n:&Node,to:Address)->Result<Value,String>{
        let Fee{balance,max_fee,..}=self.fee(n)?;
        settled(n)?;
        let me=self.key.address();
        let spendable=n.spendable(me).unwrap_or_default().min(balance);
        let (value,cost)=max_transfer(spendable,max_fee,TRANSFER_GAS)?;
        Ok(json!({"type":"max_send","to":format!("{to:#x}"),"amount":coins(value),"amountWei":value.to_string(),"maximumFee":coins(cost),"balance":coins(spendable),"basisHeight":n.chain.head().height}))
    }
    fn quote(&mut self,n:&Node,kind:&'static str,to:Address,value:U256,data:Bytes,gas:u64)->Result<Value,String>{
        let Fee{nonce,balance,priority,max_fee:fee}=self.fee(n)?;
        let cost=fee.checked_mul(U256::from(gas)).ok_or("Fee overflow")?;
        // Wallet UX-02 review: the same conservative basis as `max_send`, which is what the pool's overdraft rule admits a
        // new submission against (the head-state balance less this account's pooled and parked transactions at gas limit
        // x max fee + value): an amount resting on unconfirmed incoming funds is refused here, at review, instead of by
        // the pool after signing. Never reduced: refused with the reason.
        settled(n)?;
        let available=n.spendable(self.key.address()).unwrap_or_default().min(balance);
        if value.checked_add(cost).ok_or("Total overflow")?>available{return Err("Insufficient available balance for the amount and maximum fee".into())}
        let id=quote_id()?;
        let result=json!({"type":"quote","quoteId":id,"kind":kind,"to":format!("{to:#x}"),"from":format!("{:#x}",self.key.address()),"amount":coins(value),"maximumFee":coins(cost),"maximumTotal":coins(value+cost),"chainId":n.chain.spec.chain_id(),"expiresInSeconds":60});
        self.quote=Some(Quote{id,deadline:Instant::now()+Duration::from_secs(60),kind,rejoin:None,tx:Some(Tx{chain_id:n.chain.spec.chain_id(),nonce,max_priority:priority,max_fee:fee,gas,to:Some(to),value,data})});Ok(result)
    }
}
struct Fee { nonce:u64, balance:U256, priority:U256, max_fee:U256 }
/// The send screen's recipient rule (shared by `quote_send` and `max_send`): a full 0x address, not zero, a precompile
/// or a reserved system address, and not an account with code (ordinary account transfers only).
fn transfer_recipient(n:&Node,to:&str)->Result<Address,String>{
    if to.len()!=42||!to.starts_with("0x"){return Err("Enter the full 0x address (42 characters)".into())}
    let to:Address=to.parse().map_err(|_|"Invalid recipient address")?;
    let numeric=U256::from_be_slice(to.as_slice());
    if to.is_zero()||numeric<=U256::from(0xffffu64)||(U256::from(0xc0c001u64)..=U256::from(0xc0c0ffu64)).contains(&numeric){return Err("Cannot send to zero, precompile or reserved system addresses".into())}
    let pending=n.pool_view();
    if pending.account(&to).is_some_and(|a|a.info.code_hash!=revm::primitives::KECCAK_EMPTY&&a.info.code_hash!=revm::primitives::B256::ZERO){return Err("This send screen supports account transfers only".into())}
    Ok(to)
}
/// Wallet UX-02 review: after a new head the node revalidates its pending transactions in slices; until that is done
/// this account's own unmined transactions may be in neither the pool nor the pending state, so no conservative basis
/// exists yet. MAX and Review wait for it (a moment) instead of offering or accepting an amount that ignores them.
fn settled(n:&Node)->Result<(),String>{
    if n.pool_pending(){return Err("The node is still checking pending transactions after a new block. Try again in a moment.".into())}
    Ok(())
}
/// Wallet UX-02 arithmetic, exact in wei: the largest value `v` with `v + gas x max_fee <= spendable`, or the reason
/// there is none. `spendable` is already the conservative basis (see `Wallet::max_send`).
fn max_transfer(spendable:U256,max_fee:U256,gas:u64)->Result<(U256,U256),String>{
    let cost=max_fee.checked_mul(U256::from(gas)).ok_or("Fee overflow")?;
    match spendable.checked_sub(cost){
        Some(v) if !v.is_zero()=>Ok((v,cost)),
        _=>Err(format!("Not enough PCOL to send: the maximum network fee ({} PCOL) uses all of the spendable balance ({} PCOL)",grouped(cost),grouped(spendable))),
    }
}
fn quote_id()->Result<String,String>{let mut id=[0u8;16];getrandom::getrandom(&mut id).map_err(|_|"Secure randomness unavailable")?;Ok(types::hex(&id))}
/// Replaces `path` atomically with `bytes`: a fresh owner-only temporary file named `<stem>-<random>.tmp`, synced,
/// renamed over `path`, and the directory synced.
fn save_file(path:&std::path::Path,stem:&str,bytes:&[u8])->Result<(),String>{
    let mut random=[0u8;16];getrandom::getrandom(&mut random).map_err(|_|"Secure randomness unavailable")?;
    let temp=path.with_file_name(format!("{stem}-{}.tmp",types::hex(&random)));
    let result=(||{
        let mut options=std::fs::OpenOptions::new();options.write(true).create_new(true);
        #[cfg(unix)]{use std::os::unix::fs::OpenOptionsExt;options.mode(0o600);}
        let mut file=options.open(&temp).map_err(|e|e.to_string())?;
        file.write_all(bytes).and_then(|_|file.sync_all()).map_err(|e|e.to_string())?;
        drop(file);std::fs::rename(&temp,path).map_err(|e|e.to_string())?;
        #[cfg(unix)]std::fs::File::open(path.parent().ok_or("Missing wallet directory")?).and_then(|d|d.sync_all()).map_err(|e|e.to_string())?;
        Ok(())
    })();
    if result.is_err(){let _=std::fs::remove_file(temp);}result
}
/// Desktop uses anonymous child-process pipes. EOF stops the engine, not an exposed TCP admin port.
pub fn stdio(home:&Home,stop:impl Fn()->bool)->Result<(),String>{
    let (tx,rx)=mpsc::sync_channel(8);
    crate::threads::spawn("wallet-input",crate::threads::IO_STACK,move||{
        let stdin=std::io::stdin();let mut input=stdin.lock();
        loop{let mut bytes=Vec::new();use std::io::Read;
            match input.by_ref().take((MAX_COMMAND+1) as u64).read_until(b'\n',&mut bytes){Ok(0)|Err(_)=>break,_=>{}}
            if bytes.len()>MAX_COMMAND{break}
            if tx.send(String::from_utf8(bytes).unwrap_or_default()).is_err(){return}
        }
    }).map_err(|e|e.to_string())?;
    let mut wallet=Wallet::new(home)?;let mut next=Instant::now();
    let emit=|v:Value|{println!("{v}");let _=std::io::stdout().flush();};
    home.run_mode(None,None,&[],false,|n|{
        match rx.try_recv(){Ok(command)=>emit(wallet.handle(n,&command)),Err(mpsc::TryRecvError::Disconnected)=>return true,Err(mpsc::TryRecvError::Empty)=>{}}
        if Instant::now()>=next{if let Some(event)=wallet.advance(n){emit(event)}emit(wallet.status(n));next=Instant::now()+Duration::from_secs(2)}
        wallet.stopped||stop()
    })
}
#[cfg(test)] mod tests{
    use super::*;
    #[test] fn a_finished_restore_never_shows_the_replaced_accounts_activity(){
        use crate::launcher::key_backup_tests::{crash_restore,OLD_ACTIVITY};
        for step in 1..=4u8{
            let (_,_,home,_t)=crash_restore(step,false);let w=Wallet::new(&home).unwrap();
            let old:VecDeque<Value>=serde_json::from_slice(OLD_ACTIVITY).unwrap();
            assert_eq!(w.activity,if step==1{old}else{VecDeque::new()},"crash before restore step {step}");
        }
    }
    #[test] fn withdrawal_outcomes_have_stable_field_values(){
        use crate::node::presence::client::Withdrawn;
        assert_eq!(withdrawal_field(&Ok(Withdrawn::Saved)),"saved");
        assert_eq!(withdrawal_field(&Ok(Withdrawn::SavedPartly)),"partly");
        assert_eq!(withdrawal_field(&Ok(Withdrawn::Unconfirmed("x".into()))),"unconfirmed");
        assert_eq!(withdrawal_field(&Err("x".into())),"not-saved");
    }
    /// Wallet UX-01: thousands grouping for text a person reads keeps every digit (no float, rounding or truncation).
    #[test] fn grouped_amounts_keep_every_digit(){
        for (wei,text) in [("0","0"),("1","0.000000000000000001"),("999000000000000000000","999"),("1000000000000000000000","1,000"),
            ("12500698776589600000000","12,500.6987765896"),("1000000123456789012345678","1,000,000.123456789012345678"),
            ("100000000000000000000000","100,000")]{
            assert_eq!(grouped(wei.parse().unwrap()),text,"{wei}");
        }
        let max=grouped(U256::MAX);let canonical=coins(U256::MAX);
        assert_eq!(max.replace(',',""),canonical,"the largest value round-trips");
        assert!(max.split('.').next().unwrap().split(',').skip(1).all(|g|g.len()==3));
        assert_eq!(amount(&max.replace(',',"")),Ok(U256::MAX),"the largest amount round-trips exactly");
        assert!(amount(&format!("{}0",coins(U256::MAX).split('.').next().unwrap())).is_err(),"one digit more is refused, never wrapped");
    }
    /// Wallet UX-02 arithmetic: the maximum is exact in wei, and none is offered when the fee uses everything.
    #[test] fn max_transfer_reserves_exactly_the_maximum_fee(){
        let fee=U256::from(2_000_000_007u64);let cost=fee*U256::from(21_000u64);
        assert_eq!(max_transfer(U256::from(10u128.pow(18)),fee,21_000),Ok((U256::from(10u128.pow(18))-cost,cost)));
        assert_eq!(max_transfer(cost+U256::from(1),fee,21_000),Ok((U256::from(1),cost)),"one wei above the fee");
        for spendable in [cost,cost-U256::from(1),U256::ZERO]{
            let e=max_transfer(spendable,fee,21_000).unwrap_err();assert!(e.starts_with("Not enough PCOL to send"),"{e}");
        }
        assert_eq!(max_transfer(U256::MAX,U256::MAX,21_000),Err("Fee overflow".into()),"overflow is refused, never wrapped");
        let (v,c)=max_transfer(U256::MAX,U256::from(1),21_000).unwrap();assert_eq!(v+c,U256::MAX,"no underflow at the top");
    }
    #[test] fn decimal_amounts_never_use_floats(){
        for s in ["1","0.000000000000000001","123456789.012345678901234567"]{assert_eq!(coins(amount(s).unwrap()),s)}
        for s in ["", "0", "-1", "NaN", "1e18", "1.0000000000000000001", ".1", "1..2", " 1"]{assert!(amount(s).is_err(),"{s}")}
        // The wallets' 80-character bound (Android WalletText.MAX_AMOUNT_CHARS, Windows Wallet.MaxAmountChars) is this
        // one: 80 characters are taken, with leading zeros, up to the largest value; 81 are refused.
        let max=coins(U256::MAX);
        for (text,wei) in [(format!("{}1","0".repeat(79)),U256::from(10u64.pow(18))),(format!("0{max}"),U256::MAX)]{
            assert_eq!((text.len(),amount(&text)),(80,Ok(wei)),"{text}");
        }
        for text in [format!("{}1","0".repeat(80)),format!("00{max}"),"0".repeat(81)]{assert!(text.len()==81&&amount(&text).is_err(),"{text}")}
    }
    fn record(status:u8,exit:u64,due:u64)->apply::MinerRecord{
        apply::MinerRecord{id:Address::repeat_byte(7),status,tomb:false,bond_state:1,last_share:5,reward:Address::repeat_byte(7),bond:U256::from(100u64),exit_height:exit,due_height:due,burn_height:0,grace_start:0,registered_at:0}
    }
    #[test] fn rejoin_step_follows_the_registry_window(){
        // Mainnet: W_act=32, U=40. Exit at 100 → reactivate() may be included at 132..=139; the sweep refunds at 140.
        // No probation deadline (the V3 set has none, FN-2b C3).
        let w=32;
        assert_eq!(rejoin_step(None,200,false,w),RejoinStep::Unavailable);
        assert_eq!(rejoin_step(Some(&record(1,0,0)),200,true,w),RejoinStep::Active);
        assert_eq!(rejoin_step(Some(&record(1,0,0)),200,false,w),RejoinStep::Exit);
        let exited=record(2,100,140);
        assert_eq!(rejoin_step(Some(&exited),101,false,w),RejoinStep::Wait{opens:132,closes:140});
        assert_eq!(rejoin_step(Some(&exited),131,false,w),RejoinStep::Wait{opens:132,closes:140});
        assert_eq!(rejoin_step(Some(&exited),132,false,w),RejoinStep::Reactivate{closes:140});
        assert_eq!(rejoin_step(Some(&exited),139,false,w),RejoinStep::Reactivate{closes:140});
        assert_eq!(rejoin_step(Some(&exited),140,false,w),RejoinStep::Missed);
        // An exited record is never "active", even on the empty-set fallback that lists every live member.
        assert_eq!(rejoin_step(Some(&exited),135,true,w),RejoinStep::Reactivate{closes:140});
        for r in [apply::MinerRecord{tomb:true,..record(1,0,0)},apply::MinerRecord{bond_state:2,..record(2,100,140)},apply::MinerRecord{bond_state:3,..record(1,0,0)},record(3,0,0)]{
            assert_eq!(rejoin_step(Some(&r),135,false,w),RejoinStep::Unavailable,"{r:?}");
        }
    }
    fn plan()->Rejoin{Rejoin{exit:Some((B256::repeat_byte(1),50)),max_fee:U256::from(3u64),priority:U256::from(1u64),attempts:0,last:None,tried_at:None}}
    #[test] fn rejoin_plan_decisions(){
        let reactivate=RejoinStep::Reactivate{closes:140};
        assert_eq!(decide(RejoinStep::Active,&plan(),60,Some("Included"),None,true),Action::Done);
        assert_eq!(decide(RejoinStep::Active,&Rejoin{exit:None,..plan()},60,None,None,true),Action::Done);
        assert_eq!(decide(RejoinStep::Active,&plan(),60,Some("Pending"),None,true),Action::Wait);
        assert_eq!(decide(RejoinStep::Active,&plan(),51+EXIT_WAIT_BLOCKS,Some("Unconfirmed"),None,true),Action::Done);
        // The exit: wait while pending or unconfirmed for EXIT_WAIT_BLOCKS heads; stop if it reverted.
        assert_eq!(decide(RejoinStep::Exit,&plan(),50+EXIT_WAIT_BLOCKS,Some("Pending"),None,true),Action::Wait);
        assert!(matches!(decide(RejoinStep::Exit,&plan(),51+EXIT_WAIT_BLOCKS,Some("Pending"),None,true),Action::Stop(_)));
        assert!(matches!(decide(RejoinStep::Exit,&plan(),51,Some("Reverted"),None,true),Action::Stop(_)));
        assert!(matches!(decide(RejoinStep::Exit,&Rejoin{exit:None,..plan()},51,None,None,true),Action::Stop(_)));
        assert_eq!(decide(RejoinStep::Wait{opens:132,closes:140},&plan(),120,Some("Included"),None,true),Action::Wait);
        // Reactivation: sign when the window is open, never twice per head, never while one is in flight.
        assert_eq!(decide(reactivate,&plan(),131,Some("Included"),None,true),Action::Reactivate);
        assert_eq!(decide(reactivate,&Rejoin{tried_at:Some(131),attempts:1,..plan()},131,None,Some("Reverted"),true),Action::Wait);
        assert_eq!(decide(reactivate,&Rejoin{tried_at:Some(131),attempts:1,..plan()},133,None,Some("Pending"),true),Action::Wait);
        assert_eq!(decide(reactivate,&Rejoin{tried_at:Some(131),attempts:1,..plan()},133,None,Some("Reverted"),true),Action::Reactivate);
        assert_eq!(decide(reactivate,&Rejoin{tried_at:Some(131),attempts:1,..plan()},133,None,Some("Unconfirmed"),true),Action::Reactivate);
        assert!(matches!(decide(reactivate,&Rejoin{tried_at:Some(135),attempts:REACTIVATE_ATTEMPTS,..plan()},136,None,Some("Reverted"),true),Action::Stop(_)));
        assert!(matches!(decide(RejoinStep::Missed,&plan(),140,None,None,true),Action::Stop(_)));
        assert!(matches!(decide(RejoinStep::Unavailable,&plan(),141,None,None,false),Action::Stop(m) if m.contains("refunded")));
        // FN-2b C4: the set filled (or the member was replaced) while the plan waited: reactivate() would revert, stop.
        assert!(matches!(decide(RejoinStep::Full{refund:140},&plan(),133,None,None,true),Action::Stop(m) if m.contains("seats are taken")&&m.contains("140")));
    }
    /// FN-2b C4: at a full set an exited record cannot reactivate (the registry's Capacity revert): its Wait and Reactivate
    /// steps become Full until the refund at dueHeight, Rejoin mining is refused with that reason, and every other step
    /// is unchanged; below a full set nothing changes.
    #[test] fn an_exited_record_at_a_full_set_waits_for_its_refund(){
        let (wait,react)=(RejoinStep::Wait{opens:132,closes:140},RejoinStep::Reactivate{closes:140});
        assert_eq!((at_full_set(wait,true),at_full_set(react,true)),(RejoinStep::Full{refund:140},RejoinStep::Full{refund:140}));
        for s in [wait,react,RejoinStep::Active,RejoinStep::Exit,RejoinStep::Missed,RejoinStep::Unavailable]{assert_eq!(at_full_set(s,false),s);}
        for s in [RejoinStep::Active,RejoinStep::Exit,RejoinStep::Missed,RejoinStep::Unavailable]{assert_eq!(at_full_set(s,true),s);}
        assert!(rejoin_refusal(RejoinStep::Full{refund:140}).is_some_and(|m|m.contains("All seats are taken")&&m.contains("140")));
        for s in [wait,react,RejoinStep::Exit]{assert_eq!(rejoin_refusal(s),None);}
        assert_eq!(step_json(RejoinStep::Full{refund:140}),json!({"step":"full","refundAt":140}));
    }
    #[test] fn rejoin_calls_match_the_registry_selectors(){
        assert_eq!(exit_calldata().as_ref(),&keccak256("deregister()")[..4]);
        assert_eq!(reactivate_calldata().as_ref(),&keccak256("reactivate()")[..4]);
    }
    #[test] fn an_accruing_record_rejoins_without_a_deadline(){
        // FN-2b C3: the V3 set has no probation deadline (`chain_rejoin_step` passes none), so an ACCRUING record keeps the
        // usual window and may exit at any height. (The retired earn-in set's T_PROB deadline went with it in phase 6a.)
        let t=60_480u64;
        let mut r=record(2,t+100,t+140);r.bond_state=apply::SystemPrograms::ACCRUING;r.registered_at=135;
        assert_eq!(rejoin_step(Some(&r),t+139,false,32),RejoinStep::Reactivate{closes:t+140},"no deadline on the v3 set");
        let mut active=record(1,0,0);active.bond_state=apply::SystemPrograms::ACCRUING;active.registered_at=200;
        assert_eq!(rejoin_step(Some(&active),t+10_000_000,false,32),RejoinStep::Exit);
        assert_eq!(rejoin_step(Some(&active),t+500,true,32),RejoinStep::Active);
    }
    /// FN-2b C4: the replacement calls the selector the v3 MinerRegistry dispatches, with the reward and the victim words,
    /// and the random index stays below its bound.
    #[test] fn replacing_calls_the_registry_selector(){
        let d=replacing_calldata(Address::repeat_byte(1),Address::repeat_byte(2));
        assert_eq!(&d[..4],&keccak256("registerReplacing(address,address)")[..4]);assert_eq!(d.len(),68);
        assert_eq!(&d[16..36],Address::repeat_byte(1).as_slice());assert_eq!(&d[48..68],Address::repeat_byte(2).as_slice());
        let seen:std::collections::BTreeSet<usize>=(0..200).map(|_|random_index(3)).collect();
        assert!(seen.iter().all(|i|*i<3)&&seen.len()>1,"{seen:?}");assert_eq!(random_index(1),0);
    }
    fn react(last:u64,c_react:u64,u:u64)->Option<ReactClock>{Some(ReactClock{last,c_react,u})}
    /// V3-09: the v3 rejoin step reads the record's reactivation clock; without a clock it is the clock-free rule.
    #[test] fn rejoin_step_reads_the_v3_reactivation_clock(){
        let w=32;
        let exited=record(2,100,140);let active=record(1,0,0);
        for (r,next,member) in [(&exited,101,false),(&exited,132,false),(&exited,140,false),(&active,200,false),(&active,200,true),(&exited,135,true)]{
            assert_eq!(rejoin_step_with(Some(r),next,member,w,None),rejoin_step(Some(r),next,member,w),"no clock: the clock-free rule");
            assert_eq!(rejoin_step_with(Some(r),next,member,w,react(0,40,40)),rejoin_step(Some(r),next,member,w),"a record that never reactivated");
        }
        // Reactivated at 95 with C_react 40: allowed from 135, inside the [132, 140) window.
        assert_eq!(rejoin_step_with(Some(&exited),133,false,w,react(95,40,40)),RejoinStep::Wait{opens:135,closes:140});
        assert_eq!(rejoin_step_with(Some(&exited),135,false,w,react(95,40,40)),RejoinStep::Reactivate{closes:140});
        assert_eq!(rejoin_step_with(Some(&exited),140,false,w,react(95,40,40)),RejoinStep::Missed);
        // Reactivated at 90 with C_react 200: the clock opens at 290, past the sweep at 140, so the window is gone now.
        assert_eq!(rejoin_step(Some(&exited),101,false,w),RejoinStep::Wait{opens:132,closes:140},"the clock-free rule would wait");
        let shut=RejoinStep::ClockMissed{refund:140,allowed_from:290};
        assert_eq!(rejoin_step_with(Some(&exited),101,false,w,react(90,200,40)),shut,"the v3 clock: missed at once, with its cause");
        assert_eq!(rejoin_step_with(Some(&exited),140,false,w,react(90,200,40)),RejoinStep::Missed,"at the refund the window has passed");
        assert_eq!(step_json(shut),json!({"step":"missed","cause":"cooldown","refundAt":140,"allowedFrom":290}));
        assert!(rejoin_refusal(shut).is_some_and(|m|m.contains("reactivated recently")&&m.contains("block 290")&&m.contains("block 140")&&!m.contains("has passed")),"the cause is the clock");
        assert!(matches!(decide(shut,&plan(),101,None,None,true),Action::Stop(m) if m.contains("block 290")&&!m.contains("window passed")));
        assert_eq!(at_full_set(shut,true),shut);
        // A status-1 member outside A_next (a pure-function input: on an admitted node every live member is in A_next)
        // that reactivated at 100 (C_react 200, U 40): an exit is offered from 264, when [max(e + 32, 300), e + 40) holds
        // REACTIVATE_ATTEMPTS + 1 = 4 blocks (U - W_act = 8 is longer).
        assert_eq!(exit_window_need(w,40),4);assert_eq!(exit_window_need(32,34),2,"the R8 boundary: the whole window");assert_eq!(exit_window_need(32,35),3);
        assert_eq!(rejoin_step_with(Some(&active),200,false,w,react(100,200,40)),RejoinStep::Cooldown{exit_from:264});
        assert_eq!(rejoin_step_with(Some(&active),263,false,w,react(100,200,40)),RejoinStep::Cooldown{exit_from:264});
        assert_eq!(rejoin_step_with(Some(&active),264,false,w,react(100,200,40)),RejoinStep::Exit);
        assert_eq!(v3_rejoin_window(RejoinStep::Exit,264,w,40,react(100,200,40)),Some((300,304)),"the first exit offered leaves 4 blocks");
        // U - W_act = 2 (the R8 boundary): the whole window is needed, as without the clock.
        assert_eq!(rejoin_step_with(Some(&active),267,false,32,react(100,200,34)),RejoinStep::Cooldown{exit_from:268});
        assert_eq!(rejoin_step_with(Some(&active),268,false,32,react(100,200,34)),RejoinStep::Exit);
        assert_eq!(rejoin_step_with(Some(&active),200,true,w,react(100,200,40)),RejoinStep::Active);
        // An ACCRUING record on the v3 set (no deadline) follows the same clock.
        let mut p=record(1,0,0);p.bond_state=apply::SystemPrograms::ACCRUING;
        assert_eq!(rejoin_step_with(Some(&p),200,false,w,react(100,200,40)),RejoinStep::Cooldown{exit_from:264});
        assert_eq!(rejoin_step_with(Some(&p),10_000_000,false,w,react(100,200,40)),RejoinStep::Exit,"no probation deadline on the v3 set");
        assert_eq!(step_json(RejoinStep::Cooldown{exit_from:264}),json!({"step":"cooldown","exitFrom":264}));
        // A cooldown is no plan step: a running plan stops and says when to review again; Rejoin mining is refused.
        assert!(matches!(decide(RejoinStep::Cooldown{exit_from:264},&plan(),200,None,None,true),Action::Stop(m) if m.contains("264")));
        assert!(rejoin_refusal(RejoinStep::Cooldown{exit_from:264}).is_some_and(|m|m.contains("reactivated recently")&&m.contains("264")));
        // The full-set rule leaves a cooldown as it is (the member is still active).
        assert_eq!(at_full_set(RejoinStep::Cooldown{exit_from:264},true),RejoinStep::Cooldown{exit_from:264});
    }
    /// The clock is read from the record word w1 (PoColSystemV3.sol reactClock: bits 160..223), apart from the reward
    /// address (bits 0..159) and the maintenance clock (bits 224..255).
    #[test] fn record_clock_bits(){
        let mut db=revm::InMemoryDB::default();let id=Address::repeat_byte(9);let r=apply::record_slot(id);let reg=apply::program_address(0);
        assert_eq!(react_clock(&db,id),0);
        let w1=(U256::from(0xdead_beefu64)<<224usize)|(U256::from(123_456_789u64)<<160usize)|U256::from_be_slice(Address::repeat_byte(7).as_slice());
        db.insert_account_storage(reg,r+U256::from(1),w1).unwrap();db.insert_account_storage(reg,r,U256::from(2u64)).unwrap();
        assert_eq!(react_clock(&db,id),123_456_789);
        assert_eq!(apply::miner_record(&db,id).unwrap().reward,Address::repeat_byte(7),"the host reads the reward address alone");
        assert_eq!(ReactClock{last:0,c_react:40,u:40}.allows_from(),0);assert_eq!(ReactClock{last:7,c_react:40,u:40}.allows_from(),47);
    }
    /// V3-09: the rejoin review states the window the clock leaves; the status shows "allowed from" only while ahead.
    #[test] fn the_rejoin_review_window_follows_the_clock(){
        let (w,u)=(32,40);
        // lastReact 100, C_react 200: an exit at 262 leaves [300, 302), two blocks, not U - W_act = 8.
        assert_eq!(v3_rejoin_window(RejoinStep::Exit,262,w,u,react(100,200,u)),Some((300,302)));
        // A clock that never ran (or one long past): the W_act/U window of an exit at next.
        assert_eq!(v3_rejoin_window(RejoinStep::Exit,262,w,u,react(0,200,u)),Some((294,302)));
        assert_eq!(v3_rejoin_window(RejoinStep::Wait{opens:135,closes:140},101,w,u,react(95,40,u)),Some((135,140)));
        assert_eq!(v3_rejoin_window(RejoinStep::Reactivate{closes:140},136,w,u,react(95,40,u)),Some((136,140)));
        assert_eq!(v3_rejoin_window(RejoinStep::Exit,262,w,u,None),None,"no clock: the W_act/U wording");
        for s in [RejoinStep::Active,RejoinStep::Full{refund:140},RejoinStep::Missed,RejoinStep::ClockMissed{refund:140,allowed_from:290},RejoinStep::Cooldown{exit_from:262},RejoinStep::Unavailable]{
            assert_eq!(v3_rejoin_window(s,262,w,u,react(100,200,u)),None,"{s:?}");
        }
        let c=ReactClock{last:120,c_react:200,u:40};
        assert_eq!((c.allowed_from_ahead(319),c.allowed_from_ahead(320),c.allowed_from_ahead(400)),(Some(320),None,None),"a past or current height allows nothing new");
        assert_eq!(ReactClock{last:0,c_react:200,u:40}.allowed_from_ahead(1),None);
    }
    /// V3: the registry's topUp() refusals, said before anything is signed.
    #[test] fn v3_top_up_refusals_name_the_reason(){
        let full=U256::from(20_000_000_000_000_000_000u128);let mut r=record(1,0,0);r.bond_state=apply::SystemPrograms::ACCRUING;
        assert_eq!(v3_top_up_refusal(Some(&r),full),None);
        assert!(v3_top_up_refusal(None,full).unwrap().contains("Register first"));
        assert!(v3_top_up_refusal(Some(&record(1,0,0)),full).unwrap().contains("already held in full (20 PCOL)"));
        let exited=apply::MinerRecord{status:2,..r};assert!(v3_top_up_refusal(Some(&exited),full).unwrap().contains("has exited"));
        assert!(v3_top_up_refusal(Some(&apply::MinerRecord{tomb:true,..r}),full).is_some());
    }
    #[test] fn command_surface_is_closed(){
        assert!(matches!(serde_json::from_str::<Command>(r#"{"method":"quote_rejoin"}"#),Ok(Command::QuoteRejoin)));
        assert!(matches!(serde_json::from_str::<Command>(r#"{"method":"quote_register"}"#),Ok(Command::QuoteRegister{bond:None})));
        assert!(matches!(serde_json::from_str::<Command>(r#"{"method":"quote_register","bond":"0"}"#),Ok(Command::QuoteRegister{bond:Some(b)}) if b=="0"));
        assert!(matches!(serde_json::from_str::<Command>(r#"{"method":"quote_top_up"}"#),Ok(Command::QuoteTopUp{amount:None})));
        // FN-2b: no contest command (quote_register replaces a removable member at a full set).
        assert!(serde_json::from_str::<Command>(r#"{"method":"quote_contest","victim":"0x01"}"#).is_err(),"the contest is gone");
        // FN-2a: no creation burn, so no maximum-fee field; the contest's candidate list is gone with it (FN-2b).
        assert!(serde_json::from_str::<Command>(r#"{"method":"quote_send","to":"0x01","amount":"1","fee_bound":"0.01"}"#).is_err(),"no fee_bound");
        assert!(serde_json::from_str::<Command>(r#"{"method":"contest_candidates"}"#).is_err(),"no contest candidates");
        // Wallet UX-02: max_send takes the recipient only.
        assert!(matches!(serde_json::from_str::<Command>(r#"{"method":"max_send","to":"0x01"}"#),Ok(Command::MaxSend{to}) if to=="0x01"));
        for raw in [r#"{"method":"max_send"}"#,r#"{"method":"max_send","to":"0x01","amount":"1"}"#,r#"{"method":"max_send","to":1}"#,r#"{"method":"max_send","to":"0x01","quote_id":"x"}"#]{
            assert!(serde_json::from_str::<Command>(raw).is_err(),"{raw}");
        }
        assert!(serde_json::from_str::<Command>(r#"{"method":"quote_register","bond":20}"#).is_err(),"amounts are decimal strings");
        assert!(serde_json::from_str::<Command>(r#"{"method":"quote_top_up","value":"1"}"#).is_err());
        assert!(serde_json::from_str::<Command>(r#"{"method":"reactivate"}"#).is_err());assert!(serde_json::from_str::<Command>(r#"{"method":"mining","enabled":true,"secret":"x"}"#).is_err());assert!(serde_json::from_str::<Command>(r#"{"method":"send","amount":1}"#).is_err());
        // The device role: exactly "wallet" or "miner", nothing else.
        assert!(matches!(serde_json::from_str::<Command>(r#"{"method":"set_mode","mode":"wallet"}"#),Ok(Command::SetMode{mode:AppMode::Wallet})));
        assert!(matches!(serde_json::from_str::<Command>(r#"{"method":"set_mode","mode":"miner"}"#),Ok(Command::SetMode{mode:AppMode::Miner})));
        for raw in [r#"{"method":"set_mode"}"#,r#"{"method":"set_mode","mode":"Miner"}"#,r#"{"method":"set_mode","mode":"x"}"#,r#"{"method":"set_mode","mode":1}"#,
            r#"{"method":"set_mode","mode":"miner","mining":true}"#,r#"{"method":"mode","mode":"miner"}"#,r#"{"method":"set_mode","mode":null}"#]{
            assert!(serde_json::from_str::<Command>(raw).is_err(),"{raw}");
        }
    }
    struct Dir(std::path::PathBuf);
    impl Dir{fn new()->Self{
        static NEXT:std::sync::atomic::AtomicU32=std::sync::atomic::AtomicU32::new(0);
        let p=std::env::temp_dir().join(format!("pocol-app-mode-{}-{}",std::process::id(),NEXT.fetch_add(1,std::sync::atomic::Ordering::Relaxed)));
        let _=std::fs::remove_dir_all(&p);std::fs::create_dir_all(&p).unwrap();Self(p)
    }}
    impl Drop for Dir{fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}
    /// The default is wallet only: an install from before the choice (no file) and anything but a well-formed
    /// {"mode":"miner"} (garbage, an unknown value, an extra field such as an old stored miningEnabled, an oversized
    /// file, a directory or a symbolic link) is wallet only and never fails the start.
    #[test] fn the_device_role_defaults_to_wallet_only(){
        let d=Dir::new();let file=d.0.join(MODE_FILE);
        assert_eq!(read_mode(&d.0),AppMode::Wallet,"no file: an earlier install");
        std::fs::write(&file,br#"{"mode":"miner"}"#).unwrap();assert_eq!(read_mode(&d.0),AppMode::Miner);
        std::fs::write(&file,br#"{"mode":"wallet"}"#).unwrap();assert_eq!(read_mode(&d.0),AppMode::Wallet);
        let padded=format!("{{\"mode\":\"miner\"}}{}",&" ".repeat(64-16));assert_eq!(padded.len(),64);
        std::fs::write(&file,&padded).unwrap();assert_eq!(read_mode(&d.0),AppMode::Miner,"64 bytes is the limit");
        for bad in [&b""[..],b"miner",b"{",br#"{"mode":"Miner"}"#,br#"{"mode":"x"}"#,br#"{"mode":1}"#,br#"{"mode":null}"#,br#"["miner"]"#,
            br#"{"mode":"miner","miningEnabled":true}"#,br#"{"miningEnabled":true}"#,b"\xff\xfe"]{
            std::fs::write(&file,bad).unwrap();assert_eq!(read_mode(&d.0),AppMode::Wallet,"{:?}",String::from_utf8_lossy(bad));
        }
        let big=format!("{{\"mode\":\"miner\"}}{}",&" ".repeat(64-15));assert_eq!(big.len(),65);
        std::fs::write(&file,&big).unwrap();assert_eq!(read_mode(&d.0),AppMode::Wallet,"over 64 bytes");
        std::fs::remove_file(&file).unwrap();std::fs::create_dir(&file).unwrap();assert_eq!(read_mode(&d.0),AppMode::Wallet,"a directory");
        std::fs::remove_dir(&file).unwrap();
        #[cfg(unix)]{
            let target=d.0.join("elsewhere.json");std::fs::write(&target,br#"{"mode":"miner"}"#).unwrap();
            std::os::unix::fs::symlink(&target,&file).unwrap();assert_eq!(read_mode(&d.0),AppMode::Wallet,"a symbolic link");
            std::fs::remove_file(&file).unwrap();
        }
        // Written atomically, read back; no temporary file stays behind.
        for mode in [AppMode::Miner,AppMode::Wallet,AppMode::Miner]{write_mode(&d.0,mode).unwrap();assert_eq!(read_mode(&d.0),mode);}
        assert_eq!(std::fs::read(&file).unwrap(),br#"{"mode":"miner"}"#);
        assert!(std::fs::read_dir(&d.0).unwrap().all(|e|!e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
        #[cfg(unix)]{use std::os::unix::fs::PermissionsExt;assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode()&0o777,0o600);}
        assert!(write_mode(&d.0.join("missing"),AppMode::Miner).is_err(),"a failed write is an error, not a silent change");
    }
    /// Switching to wallet only is refused only while a confirmed rejoin is under way; a reviewed quote survives the
    /// switch only if it is a transfer.
    #[test] fn wallet_only_refuses_a_running_rejoin_and_keeps_only_transfers(){
        assert!(mode_change_refusal(AppMode::Wallet,true).is_some_and(|m|m.contains("Rejoining is in progress")));
        for (to,busy) in [(AppMode::Wallet,false),(AppMode::Miner,false),(AppMode::Miner,true)]{assert_eq!(mode_change_refusal(to,busy),None,"{to:?} {busy}");}
        for kind in ["registration","topup","rejoin","reactivation"]{
            assert!(!quote_allowed(AppMode::Wallet,kind),"{kind}");assert!(quote_allowed(AppMode::Miner,kind),"{kind}");
        }
        assert!(quote_allowed(AppMode::Wallet,"transfer")&&quote_allowed(AppMode::Miner,"transfer"));
        assert_eq!((AppMode::Wallet.as_str(),AppMode::Miner.as_str()),("wallet","miner"));
    }
}
