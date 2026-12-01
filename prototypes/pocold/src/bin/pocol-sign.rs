//! pocol-sign: signs EIP-1559 transactions with a deterministic disposable
//! devnet account key (never a funded key), a key file (--key-file FILE) or a
//! passphrase-encrypted key backup (--backup FILE, passphrase read from stdin,
//! never an argument). Prints one 0x-hex envelope per line.
//! --tip WEI sets the priority fee (default 1 gwei), so an emergency beacon notice
//! can outbid a full pool (revision 5 §2.2); it never exceeds --max-fee. Calldata
//! comes from --data HEX or --data-file FILE (the same hex in a file: a 64 KiB beacon
//! document is longer than one command-line argument may be). --nonce, --gas and --count take decimal or 0x
//! hexadecimal and refuse anything else; --value and --max-fee take decimal or 0x-hexadecimal wei. An option given
//! without a value, with an empty value or more than once is refused, never read as absent or as one of its values;
//! so are empty calldata, --count 0 and a nonce range that would pass 2^64 − 2 (EIP-2681). Every option is checked
//! before a backup's passphrase is asked for.
use pocol_lp4_execution::txsign::Tx;
use revm::primitives::{Address,Bytes,U256};
fn fail(e:&str)->!{eprintln!("error: {e}");std::process::exit(1)}
/// The value after `k`, or None when `k` is absent. `k` given twice, as the last argument, or followed by an empty
/// value or by another option is refused (an unset shell variable must not become a default, and a second value
/// must not be ignored).
fn arg(a:&[String],k:&str)->Option<String>{
    let i=a.iter().position(|x|x==k)?;
    if a.iter().filter(|x|*x==k).count()>1{fail(&format!("{k} is given more than once"))}
    match a.get(i+1){Some(v) if !v.is_empty()&&!v.starts_with("--")=>Some(v.clone()),_=>fail(&format!("{k} needs a value"))}
}
/// An amount of wei in decimal or 0x hexadecimal; anything else is refused.
fn wei(a:&[String],k:&str)->Option<U256>{
    arg(a,k).map(|s|{let v=match s.strip_prefix("0x"){Some(h) if !h.is_empty()&&h.bytes().all(|c|c.is_ascii_hexdigit())=>U256::from_str_radix(h,16).ok(),Some(_)=>None,None if s.bytes().all(|c|c.is_ascii_digit())=>U256::from_str_radix(&s,10).ok(),None=>None};
        v.unwrap_or_else(||fail(&format!("{k}: an amount of wei in decimal or 0x hexadecimal")))})
}
/// A decimal or 0x-hexadecimal u64 (eth_getTransactionCount answers in hex); anything else is refused, never
/// replaced by a default.
fn num(a:&[String],k:&str,default:u64)->u64{
    match arg(a,k){
        None=>default,
        Some(s)=>{let v=match s.strip_prefix("0x"){Some(h) if !h.is_empty()&&h.bytes().all(|c|c.is_ascii_hexdigit())=>u64::from_str_radix(h,16).ok(),Some(_)=>None,None if !s.is_empty()&&s.bytes().all(|c|c.is_ascii_digit())=>s.parse().ok(),None=>None};
            v.unwrap_or_else(||fail(&format!("{k}: a decimal or 0x-hexadecimal integer")))}
    }
}
fn main(){
    let a:Vec<String>=std::env::args().collect();
    let chain_id:u64=arg(&a,"--chain-id").and_then(|v|v.parse().ok()).expect("--chain-id");
    // Every option is checked before a backup's passphrase is asked for.
    let to:Option<Address>=arg(&a,"--to").map(|s|s.parse().expect("--to address"));
    let value:U256=wei(&a,"--value").unwrap_or_default();
    let count=num(&a,"--count",1);
    if count==0{fail("--count is at least 1")}
    let nonce=num(&a,"--nonce",0);
    let gas=num(&a,"--gas",21000);
    if nonce.checked_add(count).is_none(){fail("--nonce and --count: the last nonce would pass 2^64 - 2")}
    let data=match(arg(&a,"--data"),arg(&a,"--data-file")){
        (Some(_),Some(_))=>fail("--data and --data-file exclude each other"),
        (Some(s),None)=>{let d=pocold::types::unhex(&s).unwrap_or_else(|e|fail(&format!("--data: {e}")));if d.is_empty(){fail("--data is empty; leave it out for a transfer without calldata")}d}
        (None,Some(f))=>{
            let text=std::fs::read_to_string(&f).unwrap_or_else(|e|fail(&format!("--data-file {f}: {e}")));
            let d=pocold::types::unhex(text.trim()).unwrap_or_else(|e|fail(&format!("--data-file {f}: {e}")));
            if d.is_empty(){fail(&format!("--data-file {f} holds no calldata"))}
            d
        }
        (None,None)=>Vec::new(),
    };
    let max_fee:U256=wei(&a,"--max-fee").unwrap_or(U256::from(100_000_000_000u64));
    let tip:U256=match arg(&a,"--tip"){
        None=>{let t=U256::from(1_000_000_000u64);if t>max_fee{fail("the default tip of 1 gwei is above --max-fee; pass a lower --tip")}t}
        Some(s)=>match s.parse::<u128>(){Ok(v) if s.bytes().all(|c|c.is_ascii_digit())=>U256::from(v),_=>fail("--tip: the priority fee in wei, a decimal integer")},
    };
    if tip>max_fee{fail("--tip is above --max-fee: the priority fee can never exceed the maximum fee")}
    // The key options are read by keyfile::signer; the same value rules apply to them here first.
    for k in ["--account","--key-file","--backup"]{let _=arg(&a,k);}
    if a.iter().filter(|x|*x=="--address").count()>1{fail("--address is given more than once")}
    let key=match pocold::keyfile::signer(&a){Ok(key)=>key,Err(e)=>fail(&e)};
    if a.iter().any(|x|x=="--address"){println!("{:#x}",key.address());return}
    for i in 0..count{
        let tx=Tx{chain_id,nonce:nonce+i,max_priority:tip,max_fee,gas,to,value,data:Bytes::from(data.clone())};
        println!("{}",pocold::types::hex(&tx.sign_1559(&key)));
    }
}
