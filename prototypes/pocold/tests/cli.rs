//! The command line's exit status. A command this build does not have, or no command, fails
//! with status 2 and the usage on stderr, so a script cannot take a command that never ran for
//! success (for example `cutover`, which this build no longer has). `help`, `--help` and `-h` print
//! the usage on stdout with status 0. Every command the usage lists runs; its own errors exit 1.
use std::path::PathBuf;
use std::process::{Command,Output};

fn pocold(args:&[&str])->Output{Command::new(env!("CARGO_BIN_EXE_pocold")).args(args).output().unwrap()}
fn text(b:&[u8])->String{String::from_utf8_lossy(b).into_owned()}
fn tmp(tag:&str)->PathBuf{let d=std::env::temp_dir().join(format!("pocold-cli-{tag}-{}",std::process::id()));let _=std::fs::remove_dir_all(&d);d}
const EXIT_LINE:&str="Exit status: 0 done; 1 the command failed; 2 no command, or one this build does not have; 70 a local storage failure stopped the node; 101 an internal failure.";

#[test] fn an_unknown_command_exits_2_names_it_and_runs_nothing(){
    let d=tmp("unknown");std::fs::create_dir_all(&d).unwrap();
    let (net,data,config,out)=(d.join("old"),d.join("data"),d.join("new.json"),d.join("new"));
    std::fs::create_dir_all(&net).unwrap();std::fs::create_dir_all(&data).unwrap();std::fs::write(&config,"{}").unwrap();
    let path=|p:&PathBuf|p.to_str().unwrap().to_string();
    let rest=["--network".to_string(),path(&net),"--data".into(),path(&data),"--height".into(),"5".into(),"--config".into(),path(&config),"--out".into(),path(&out)];
    // cutover, export-chain and verify-export were removed with the old network (fresh-network phase 2a).
    for cmd in ["cutover","export-chain","verify-export","cutovr","Cutover","CUTOVER","cut-over","run2","stat","init","build_info","version","--version","-V","--network","-x","HELP","-help","--h",""," run","run ","تشغيل"]{
        for extra in [&[][..],&rest[..]]{
            let mut a=vec![cmd];a.extend(extra.iter().map(|s|s.as_str()));
            let o=pocold(&a);let err=text(&o.stderr);
            assert_eq!(o.status.code(),Some(2),"{a:?}: {err}");
            assert!(err.starts_with(&format!("error: unknown command {cmd:?}\nusage:\n")),"{a:?}: {err}");
            assert!(err.trim_end().ends_with(EXIT_LINE),"{a:?}: {err}");
            assert!(o.stdout.is_empty(),"{a:?}: {}",text(&o.stdout));
            assert!(!out.exists(),"{a:?}: an unknown command must not write anything");
        }
    }
    let _=std::fs::remove_dir_all(&d);
}

#[test] fn no_command_exits_2_with_the_usage_on_stderr(){
    let o=pocold(&[]);let err=text(&o.stderr);
    assert_eq!(o.status.code(),Some(2),"{err}");
    assert!(err.starts_with("usage:\n")&&err.trim_end().ends_with(EXIT_LINE),"{err}");
    assert!(o.stdout.is_empty(),"{}",text(&o.stdout));
    assert_eq!(err,text(&pocold(&["help"]).stdout),"the same usage text as help");
}

#[test] fn help_exits_0_with_the_usage_on_stdout(){
    for a in [&["help"][..],&["--help"],&["-h"],&["help","run"],&["--help","--network","x"]]{
        let o=pocold(a);let out=text(&o.stdout);
        assert_eq!(o.status.code(),Some(0),"{a:?}: {}",text(&o.stderr));
        assert!(out.starts_with("usage:\n")&&out.trim_end().ends_with(EXIT_LINE),"{a:?}: {out}");
        assert!(o.stderr.is_empty(),"{a:?}: {}",text(&o.stderr));
    }
}

/// The usage names exactly the commands this build runs, and each of them is dispatched: without
/// its options it fails as that command (status 1), not as an unknown one (status 2).
#[test] fn every_command_in_the_usage_runs(){
    let usage=text(&pocold(&["help"]).stdout);
    let mut listed:Vec<&str>=usage.lines().filter_map(|l|l.strip_prefix("  pocold ")).map(|l|l.split_whitespace().next().unwrap()).collect();
    listed.sort();
    assert_eq!(listed,["build-info","help","init-devnet","init-testnet","presence-import","run","status"],"{usage}");
    for cmd in listed{
        let o=pocold(&[cmd]);let err=text(&o.stderr);
        match cmd{
            "build-info"=>{
                assert_eq!(o.status.code(),Some(0),"{err}");
                let info:serde_json::Value=serde_json::from_slice(&o.stdout).unwrap_or_else(|e|panic!("build-info is JSON: {e}"));
                assert!(info.is_object(),"{info}");
            }
            "help"=>assert_eq!(o.status.code(),Some(0),"{err}"),
            _=>{
                assert_eq!(o.status.code(),Some(1),"{cmd}: {err}");
                assert!(err.starts_with("error: ")&&!err.contains("unknown command"),"{cmd}: {err}");
                assert!(o.stdout.is_empty(),"{cmd}: {}",text(&o.stdout));
            }
        }
    }
}

/// `presence-import` (owner decision 2026-12-03): every missing or bad argument fails with status 1 and names what
/// is wrong, before any request is written; a request is written privately and only once; with no running node to
/// answer, the command fails (status 1) after `--wait` and leaves the request for the node. It never prints to stdout
/// unless the node answered.
#[test] fn presence_import_refuses_bad_input_and_writes_one_private_request(){
    let d=tmp("presence-import");let home=d.join("home");std::fs::create_dir_all(&home).unwrap();
    let h=home.to_str().unwrap().to_string();
    let doc=d.join("doc.json");std::fs::write(&doc,b"{\"body\":\"{}\",\"signatures\":[]}").unwrap();
    let junk=d.join("junk.json");std::fs::write(&junk,b"not a document").unwrap();
    let big=d.join("big.json");std::fs::write(&big,vec![b'{';65_537]).unwrap();
    let missing=d.join("missing.json");
    let p=|f:&PathBuf|f.to_str().unwrap().to_string();
    let req=home.join("presence-admin").join("end-hold.request");
    let fail=|args:&[&str],want:&str|{
        let o=pocold(args);let err=text(&o.stderr);
        assert_eq!(o.status.code(),Some(1),"{args:?}: {err}");
        assert!(err.starts_with("error: ")&&err.contains(want),"{args:?}: want {want:?} in {err}");
        assert!(o.stdout.is_empty(),"{args:?}: {}",text(&o.stdout));
    };
    fail(&["presence-import"],"--home DIR");
    fail(&["presence-import","--end-hold",&p(&doc)],"--home DIR");
    fail(&["presence-import","--home",&h,"--end-hold",&p(&doc)],"no observers-state.json here");
    std::fs::write(home.join("observers-state.json"),b"{}").unwrap();
    fail(&["presence-import","--home",&h],"--end-hold FILE is required");
    fail(&["presence-import","--home",&h,"--end-hold",&p(&missing)],"missing.json");
    fail(&["presence-import","--home",&h,"--end-hold",&p(&junk)],"not a signed document");
    fail(&["presence-import","--home",&h,"--end-hold",&p(&big)],"not a signed document");
    assert!(!req.exists(),"nothing is written for a refused argument");
    // No node answers: the request stays, private, for the node to read within its window.
    let o=pocold(&["presence-import","--home",&h,"--end-hold",&p(&doc),"--wait","0"]);let err=text(&o.stderr);
    assert_eq!(o.status.code(),Some(1),"{err}");
    assert!(err.contains("no result within 0 s")&&err.contains("document SHA-256 0x"),"{err}");
    assert!(o.stdout.is_empty());
    let raw=std::fs::read(&req).unwrap();
    assert!(raw.starts_with(b"{\"action\":\"end-hold\",\"createdAt\":"),"{}",text(&raw));
    #[cfg(unix)]{
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&req).unwrap().permissions().mode()&0o777,0o600);
        assert_eq!(std::fs::metadata(req.parent().unwrap()).unwrap().permissions().mode()&0o777,0o700);
    }
    // One request at a time.
    fail(&["presence-import","--home",&h,"--end-hold",&p(&doc),"--wait","0"],"a request is pending");
    // A request directory others can write to is refused.
    #[cfg(unix)]{
        use std::os::unix::fs::PermissionsExt;
        std::fs::remove_file(&req).unwrap();
        std::fs::set_permissions(req.parent().unwrap(),std::fs::Permissions::from_mode(0o770)).unwrap();
        fail(&["presence-import","--home",&h,"--end-hold",&p(&doc),"--wait","0"],"no group or other permissions");
        assert!(!req.exists());
    }
    let _=std::fs::remove_dir_all(&d);
}

/// A first argument that is not valid text (bytes on Unix, an unpaired surrogate on Windows) is an
/// unknown command too, not a panic.
#[test] fn a_command_that_is_not_text_exits_2(){
    #[cfg(unix)] let arg={use std::os::unix::ffi::OsStrExt;std::ffi::OsStr::from_bytes(b"run\xff").to_os_string()};
    #[cfg(windows)] let arg={use std::os::windows::ffi::OsStringExt;std::ffi::OsString::from_wide(&[0x72,0x75,0x6e,0xD800])};
    let o=Command::new(env!("CARGO_BIN_EXE_pocold")).arg(&arg).output().unwrap();let err=text(&o.stderr);
    assert_eq!(o.status.code(),Some(2),"{err}");
    assert!(err.starts_with("error: unknown command ")&&err.trim_end().ends_with(EXIT_LINE)&&!err.contains("panicked"),"{err}");
    assert!(o.stdout.is_empty());
}

/// `help` into a pipe whose reader has already gone still exits 0, without a panic.
#[test] fn help_into_a_closed_pipe_exits_0(){
    use std::process::Stdio;
    for _ in 0..20{
        let mut c=Command::new(env!("CARGO_BIN_EXE_pocold")).arg("help").stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        drop(c.stdout.take());
        let o=c.wait_with_output().unwrap();
        assert_eq!(o.status.code(),Some(0),"{}",text(&o.stderr));assert!(o.stderr.is_empty(),"{}",text(&o.stderr));
    }
}

/// The inbound per-address-group limit is a local P2P setting: `--per-group-max N`, or for `run` (the only
/// command that opens the network) POCOL_PER_GROUP_MAX when the flag is absent, so a service changes it in
/// its environment. A bad value fails the command (status 1) before anything runs; the flag wins over the
/// environment; an empty value counts as unset; other commands do not read the environment.
#[test] fn per_group_max_comes_from_the_flag_or_the_environment(){
    let run=|args:&[&str],env:Option<&str>|{let mut c=Command::new(env!("CARGO_BIN_EXE_pocold"));c.args(args);
        match env{Some(v)=>{c.env("POCOL_PER_GROUP_MAX",v);}None=>{c.env_remove("POCOL_PER_GROUP_MAX");}}c.output().unwrap()};
    for (args,env,want) in [(&["run","--per-group-max","x"][..],None,"--per-group-max x:"),(&["run"][..],Some("y"),"POCOL_PER_GROUP_MAX y:"),
        (&["run","--per-group-max","-1"][..],Some("2"),"--per-group-max -1:"),(&["status","--per-group-max","z"][..],None,"--per-group-max z:")]{
        let o=run(args,env);let err=text(&o.stderr);
        assert_eq!(o.status.code(),Some(1),"{args:?} {env:?}: {err}");
        assert!(err.contains(want),"{args:?} {env:?}: {err}");
    }
    // A valid, empty or (outside run) ignored value passes the limits; the command fails later, on the missing --network.
    for (args,env) in [(&["run"][..],"0"),(&["run"][..],""),(&["run"][..],"  "),(&["run","--per-group-max","3"][..],"bad"),(&["status"][..],"bad")]{
        let o=run(args,Some(env));let err=text(&o.stderr);
        assert_eq!(o.status.code(),Some(1),"{args:?} {env:?}: {err}");
        assert!(!err.contains("per-group-max")&&!err.contains("PER_GROUP_MAX"),"{args:?} {env:?}: {err}");
    }
}

/// The established inbound peers are a local P2P setting (PR3): `--peers-max N`, 1..=128, or for `run` POCOL_PEERS_MAX
/// when the flag is absent. A value that is not a number, 0 or past 128 fails the command (status 1) before anything
/// runs, by flag and by environment; the flag wins over the environment; an empty value counts as unset; `status` does
/// not read the environment. What a running node took is read back from its pocol_status `inboundMax`.
#[test] fn peers_max_comes_from_the_flag_or_the_environment(){
    let cmd=|args:&[&str],env:Option<&str>|{let mut c=Command::new(env!("CARGO_BIN_EXE_pocold"));c.args(args);
        match env{Some(v)=>{c.env("POCOL_PEERS_MAX",v);}None=>{c.env_remove("POCOL_PEERS_MAX");}}c};
    for (args,env,want) in [(&["run","--peers-max","x"][..],None,"--peers-max x:"),(&["run","--peers-max","0"][..],None,"--peers-max 0: must be 1..=128"),
        (&["run","--peers-max","129"][..],None,"--peers-max 129: must be 1..=128"),(&["run"][..],Some("x"),"POCOL_PEERS_MAX x:"),
        (&["run"][..],Some("0"),"POCOL_PEERS_MAX 0: must be 1..=128"),(&["run"][..],Some("129"),"POCOL_PEERS_MAX 129: must be 1..=128"),
        (&["run","--peers-max","129"][..],Some("5"),"--peers-max 129:"),(&["status","--peers-max","0"][..],None,"--peers-max 0:")]{
        let o=cmd(args,env).output().unwrap();let err=text(&o.stderr);
        assert_eq!(o.status.code(),Some(1),"{args:?} {env:?}: {err}");
        assert!(err.contains(want),"{args:?} {env:?}: {err}");
    }
    // A valid, empty or (outside run, or under the flag) ignored value passes the limits; the command fails later, on the missing --network.
    for (args,env) in [(&["run"][..],"1"),(&["run"][..],"128"),(&["run"][..],""),(&["run"][..],"  "),(&["run","--peers-max","3"][..],"bad"),(&["status"][..],"bad")]{
        let o=cmd(args,Some(env)).output().unwrap();let err=text(&o.stderr);
        assert_eq!(o.status.code(),Some(1),"{args:?} {env:?}: {err}");
        assert!(err.contains("--network")&&!err.contains("peers-max")&&!err.contains("PEERS_MAX"),"{args:?} {env:?}: {err}");
    }
    let d=tmp("peers-max");let net=d.join("net");
    let o=pocold(&["init-devnet","--out",net.to_str().unwrap(),"--miners","a,b,c"]);assert!(o.status.success(),"{}",text(&o.stderr));
    let path=|p:PathBuf|p.to_str().unwrap().to_string();
    for (i,(flags,env,want)) in [(&[][..],None,32u64),(&[],Some(" 5 "),5),(&["--peers-max","7"],Some("5"),7),(&[],Some(" "),32),(&["--peers-max","128"],None,128)].into_iter().enumerate(){
        let data=path(d.join(format!("data{i}")));
        let rpc={let l=std::net::TcpListener::bind("127.0.0.1:0").unwrap();l.local_addr().unwrap()};
        let mut c=cmd(&[&["run","--network",&path(net.clone()),"--data",&data,"--rpc",&rpc.to_string()][..],flags].concat(),env).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        let t=std::time::Instant::now();let mut seen=None;
        while seen.is_none()&&t.elapsed()<std::time::Duration::from_secs(60){
            if let Some(s)=c.try_wait().unwrap(){panic!("run {flags:?} {env:?} exited with {s}")}
            seen=rpc_status(rpc);if seen.is_none(){std::thread::sleep(std::time::Duration::from_millis(50));}
        }
        let _=c.kill();let _=c.wait();
        let v=seen.unwrap_or_else(||panic!("run {flags:?} {env:?}: no pocol_status within 60 s"));
        assert_eq!(v["inboundMax"].as_u64(),Some(want),"run {flags:?} {env:?}");
    }
    let _=std::fs::remove_dir_all(&d);
}

/// Peer discovery's switches (VA-SPEC §1a, plan §7): `--no-discovery` and `--discover-local`, or for `run` (the only
/// command that opens the network) POCOL_DISCOVERY and POCOL_DISCOVER_LOCAL, each 0 or 1, when the flag is absent. A
/// bad value fails `run` (status 1) before anything runs, naming the variable; a flag wins over its variable; an empty
/// value counts as unset; `status` does not read the environment. The settings a running node took are read back from
/// its pocol_status.
#[test] fn discovery_settings_come_from_flags_or_the_environment(){
    const VARS:[&str;2]=["POCOL_DISCOVERY","POCOL_DISCOVER_LOCAL"];
    let cmd=|args:&[&str],env:[Option<&str>;2]|{let mut c=Command::new(env!("CARGO_BIN_EXE_pocold"));c.args(args);
        for (k,v) in VARS.iter().zip(env){match v{Some(v)=>{c.env(k,v);}None=>{c.env_remove(k);}}}c};
    for (args,env,want) in [(&["run"][..],[Some("x"),None],"POCOL_DISCOVERY x: expected 0 or 1"),(&["run"][..],[None,Some("2")],"POCOL_DISCOVER_LOCAL 2: expected 0 or 1"),
        (&["run"][..],[Some("true"),Some("0")],"POCOL_DISCOVERY true:"),(&["run","--no-discovery"][..],[Some("0"),Some("yes")],"POCOL_DISCOVER_LOCAL yes:")]{
        let o=cmd(args,env).output().unwrap();let err=text(&o.stderr);
        assert_eq!(o.status.code(),Some(1),"{args:?} {env:?}: {err}");
        assert!(err.contains(want),"{args:?} {env:?}: {err}");
    }
    // A flag, an empty value or (outside run) any value leaves the variable unread; the command fails later, on the missing --network.
    for (args,env) in [(&["run","--no-discovery","--discover-local"][..],[Some("x"),Some("2")]),(&["run"][..],[Some(""),Some("  ")]),(&["run"][..],[Some(" 1 "),Some("0")]),(&["status"][..],[Some("x"),Some("2")])]{
        let o=cmd(args,env).output().unwrap();let err=text(&o.stderr);
        assert_eq!(o.status.code(),Some(1),"{args:?} {env:?}: {err}");
        assert!(err.contains("--network")&&!err.contains("POCOL_DISCOVER"),"{args:?} {env:?}: {err}");
    }
    // What a node took: `run` from its flags and environment, `status` from its flags only.
    let d=tmp("discovery");let net=d.join("net");
    let o=pocold(&["init-devnet","--out",net.to_str().unwrap(),"--miners","a,b,c"]);assert!(o.status.success(),"{}",text(&o.stderr));
    let path=|p:PathBuf|p.to_str().unwrap().to_string();
    let took=|v:&serde_json::Value|(v["discovery"]["enabled"].as_bool(),v["discovery"]["allowLocal"].as_bool());
    for (i,(flags,env,want)) in [(&[][..],[None,None],(true,false)),(&[],[Some("0"),Some("1")],(false,true)),(&[],[Some(" 1 "),Some("  ")],(true,false)),
        (&["--no-discovery","--discover-local"],[Some("1"),Some("0")],(false,true))].into_iter().enumerate(){
        let data=path(d.join(format!("data{i}")));
        let st=cmd(&[&["status","--network",&path(net.clone()),"--data",&data][..],flags].concat(),[Some("0"),Some("1")]).output().unwrap();
        assert_eq!(st.status.code(),Some(0),"{}",text(&st.stderr));
        let flags_only=(!flags.contains(&"--no-discovery"),flags.contains(&"--discover-local"));
        assert_eq!(took(&serde_json::from_slice(&st.stdout).unwrap()),(Some(flags_only.0),Some(flags_only.1)),"status {flags:?} reads its flags, never the environment");
        let rpc={let l=std::net::TcpListener::bind("127.0.0.1:0").unwrap();l.local_addr().unwrap()};
        let mut c=cmd(&[&["run","--network",&path(net.clone()),"--data",&data,"--rpc",&rpc.to_string()][..],flags].concat(),env).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        let t=std::time::Instant::now();let mut seen=None;
        while seen.is_none()&&t.elapsed()<std::time::Duration::from_secs(60){
            if let Some(s)=c.try_wait().unwrap(){panic!("run {flags:?} {env:?} exited with {s}")}
            seen=rpc_status(rpc);if seen.is_none(){std::thread::sleep(std::time::Duration::from_millis(50));}
        }
        let _=c.kill();let _=c.wait();
        let v=seen.unwrap_or_else(||panic!("run {flags:?} {env:?}: no pocol_status within 60 s"));
        assert_eq!(took(&v),(Some(want.0),Some(want.1)),"run {flags:?} {env:?}");
    }
    let _=std::fs::remove_dir_all(&d);
}
/// Automatic outbound and seed settings (VA-SPEC §1a.7-§1a.9, plan §7): `--outbound N|auto` (0..8) or for `run`
/// POCOL_OUTBOUND when the flag is absent, `--seed` (at most 7, distinct, a usable address) and `--bootstrap` (at most
/// 16, ports >= 1024), neither with discovery off, and the 18 outbound places (network.md:157). A bad value fails `run`
/// (status 1) naming it, before the network is read; a good one passes the settings and `run` fails later, on the
/// missing --network. What `status` resolved is read back from `discovery.outbound.automatic`.
#[test] fn outbound_and_seed_settings_are_validated(){
    let cmd=|args:&[String],env:Option<&str>|{let mut c=Command::new(env!("CARGO_BIN_EXE_pocold"));c.args(args);
        match env{Some(v)=>{c.env("POCOL_OUTBOUND",v);}None=>{c.env_remove("POCOL_OUTBOUND");}}c.env_remove("POCOL_DISCOVERY");c.output().unwrap()};
    let v=|a:&[&str]|a.iter().map(|s|s.to_string()).collect::<Vec<_>>();
    let many=|flag:&str,n:usize,port:u16|(0..n).flat_map(|i|[flag.to_string(),format!("81.2.0.{}:{port}",i+1)]).collect::<Vec<_>>();
    let run=|rest:Vec<String>|[v(&["run"]),rest].concat();
    for (args,env,want) in [(run(v(&["--outbound","9"])),None,"--outbound 9: expected auto or 0..=8"),(run(v(&["--outbound","x"])),None,"--outbound x:"),
        (run(vec![]),Some("9"),"POCOL_OUTBOUND 9: expected auto or 0..=8"),(run(many("--seed",8,30300)),None,"--seed: at most 7"),
        (run(v(&["--seed","1.2.3.4:30300","--seed","1.2.3.4:30300"])),None,"--seed 1.2.3.4:30300: given twice"),
        (run(v(&["--seed","1.2.3.4:0"])),None,"--seed 1.2.3.4:0: not a usable address"),(run(v(&["--seed","0.0.0.0:30300"])),None,"--seed 0.0.0.0:30300: not a usable address"),
        (run(v(&["--seed","1.2.3.4:30300","--no-discovery"])),None,"--seed and --bootstrap need peer discovery"),
        (run(v(&["--bootstrap","1.2.3.4:30300","--no-discovery"])),None,"--seed and --bootstrap need peer discovery"),
        (run(v(&["--bootstrap","1.2.3.4:80"])),None,"--bootstrap 1.2.3.4:80: not a usable address"),(run(many("--bootstrap",17,30300)),None,"--bootstrap: at most 16"),
        (run([v(&["--outbound","4"]),many("--peer",14,30300)].concat()),None,"14 configured peers and 5 automatic outbound slots exceed 18"),
        (run(v(&["--outbound","1","--no-discovery"])),None,"needs peer discovery"),(v(&["status","--outbound","9"]),None,"--outbound 9:")]{
        let o=cmd(&args,env);let err=text(&o.stderr);
        assert_eq!(o.status.code(),Some(1),"{args:?} {env:?}: {err}");
        assert!(err.contains(want),"{args:?} {env:?}: {err}");
    }
    for (args,env) in [(run(v(&["--outbound","auto"])),None),(run(v(&["--outbound","0"])),None),(run(vec![]),Some(" 2 ")),(run(vec![]),Some(" ")),
        (run(v(&["--outbound","3"])),Some("bad")),(run([many("--seed",7,30300),many("--bootstrap",16,1024)].concat()),None),(run([v(&["--outbound","4"]),many("--peer",13,30300)].concat()),None)]{
        let o=cmd(&args,env);let err=text(&o.stderr);
        assert_eq!(o.status.code(),Some(1),"{args:?} {env:?}: {err}");
        assert!(err.contains("--network")&&!err.contains("outbound")&&!err.contains("OUTBOUND")&&!err.contains("seed")&&!err.contains("bootstrap"),"{args:?} {env:?}: {err}");
    }
    let d=tmp("outbound");let net=d.join("net");
    let o=pocold(&["init-devnet","--out",net.to_str().unwrap(),"--miners","a,b,c"]);assert!(o.status.success(),"{}",text(&o.stderr));
    for (i,(flag,want)) in [("2",2u64),("auto",2),("0",0)].into_iter().enumerate(){
        let data=d.join(format!("data{i}"));
        let st=cmd(&v(&["status","--network",net.to_str().unwrap(),"--data",data.to_str().unwrap(),"--outbound",flag]),Some("8"));assert_eq!(st.status.code(),Some(0),"{}",text(&st.stderr));let st:serde_json::Value=serde_json::from_slice(&st.stdout).unwrap();
        assert_eq!(st["discovery"]["outbound"]["automatic"].as_u64(),Some(want),"status --outbound {flag} (no listener; the variable is not read)");
    }
    let _=std::fs::remove_dir_all(&d);
}
/// The result of a parameterless RPC `method` from a node's RPC port, None until it answers.
fn rpc_call(rpc:std::net::SocketAddr,method:&str)->Option<serde_json::Value>{
    use std::io::{Read,Write};
    let body=format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":[]}}"#);
    let mut s=std::net::TcpStream::connect(rpc).ok()?;s.set_read_timeout(Some(std::time::Duration::from_secs(5))).ok()?;
    s.write_all(format!("POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).ok()?;
    let mut out=String::new();let _=s.read_to_string(&mut out);
    let v=serde_json::from_str::<serde_json::Value>(out.split("\r\n\r\n").nth(1)?).ok()?["result"].clone();(!v.is_null()).then_some(v)
}
/// pocol_status from a node's RPC port, None until it answers.
fn rpc_status(rpc:std::net::SocketAddr)->Option<serde_json::Value>{rpc_call(rpc,"pocol_status").filter(|v|v.is_object())}

/// D20: only `pocold run` catches SIGINT and SIGTERM; any other command still ends at once. `pocold status` here
/// blocks reading its genesis file, a FIFO: the writer's open returns once pocold opened it (the ordering barrier,
/// past main), then SIGTERM must kill it. With the handlers installed in main it was caught, the read went on, and
/// the command ran until the writer closed.
#[cfg(unix)]
#[test] fn pocold_status_still_dies_on_sigterm(){
    use std::os::unix::process::ExitStatusExt;
    let d=tmp("status-term");let net=d.join("net");std::fs::create_dir_all(&net).unwrap();
    let fifo=net.join("genesis.spec.hex");let c=std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();assert_eq!(unsafe{libc::mkfifo(c.as_ptr(),0o600)},0);
    let mut p=Command::new(env!("CARGO_BIN_EXE_pocold")).args(["status","--network",net.to_str().unwrap(),"--data",d.join("data").to_str().unwrap()])
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
    let w=std::fs::OpenOptions::new().write(true).open(&fifo).unwrap();
    assert_eq!(unsafe{libc::kill(p.id() as i32,libc::SIGTERM)},0);
    let t=std::time::Instant::now();
    let s=loop{if let Some(s)=p.try_wait().unwrap(){break s}if t.elapsed()>std::time::Duration::from_secs(10){drop(w);break p.wait().unwrap()}std::thread::sleep(std::time::Duration::from_millis(20));};
    assert_eq!((s.signal(),s.code()),(Some(libc::SIGTERM),None),"pocold status ends by SIGTERM");
    let _=std::fs::remove_dir_all(&d);
}
/// D20 (VA-SPEC §1a.6): `pocold run` stops cleanly on SIGTERM, as `systemctl stop` sends it: it leaves its run loop at the
/// next event boundary, saves the address book if it changed, prints its final status on stdout and exits 0. Without a
/// handler the signal killed it (no status, no save, exit by signal). (a) A listening node with no peers: a clean book
/// is not written, so only the exit and the status are expected. (b) A node with a `--peer` that answers: once its
/// peer's Hello verified (dirtied) the book, SIGTERM leaves `addrbook` in its data directory.
#[cfg(unix)]
#[test] fn pocold_run_stops_cleanly_on_sigterm(){
    use std::process::{Child,Stdio};
    let d=tmp("sigterm");let net=d.join("net");
    let o=pocold(&["init-devnet","--out",net.to_str().unwrap(),"--miners","a,b,c"]);assert!(o.status.success(),"{}",text(&o.stderr));
    let path=|p:&PathBuf|p.to_str().unwrap().to_string();
    // The node's ports stay held until right before it starts (tests/discovery.rs).
    let hold=||{let held=[std::net::TcpListener::bind("127.0.0.1:0").unwrap(),std::net::TcpListener::bind("127.0.0.1:0").unwrap()];let a=held.each_ref().map(|l|l.local_addr().unwrap());(held,a)};
    let start=|data:&PathBuf,extra:&[String]|->(Child,std::net::SocketAddr,std::net::SocketAddr){
        let (held,[p2p,rpc])=hold();
        let mut args=vec!["run".to_string(),"--network".into(),path(&net),"--data".into(),path(data),"--listen".into(),p2p.to_string(),"--rpc".into(),rpc.to_string()];args.extend(extra.iter().cloned());
        drop(held);
        let c=Command::new(env!("CARGO_BIN_EXE_pocold")).args(&args).env_remove("POCOL_DISCOVERY").stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();(c,p2p,rpc)
    };
    // Polls pocol_status until `ready` holds (the ordering barrier), within 60 s.
    let wait=|c:&mut Child,rpc,ready:&dyn Fn(&serde_json::Value)->bool|{let t=std::time::Instant::now();
        loop{if let Some(s)=c.try_wait().unwrap(){panic!("run exited early with {s}")}
            if rpc_status(rpc).is_some_and(|v|ready(&v)){return}
            assert!(t.elapsed()<std::time::Duration::from_secs(60),"not ready within 60 s");std::thread::sleep(std::time::Duration::from_millis(50));}};
    // SIGTERM, then the exit within 10 s: its status and the final status JSON it printed.
    let term=|mut c:Child|->(Option<i32>,serde_json::Value){
        assert_eq!(unsafe{libc::kill(c.id() as i32,libc::SIGTERM)},0);
        let t=std::time::Instant::now();
        let s=loop{if let Some(s)=c.try_wait().unwrap(){break s}if t.elapsed()>std::time::Duration::from_secs(10){let _=c.kill();panic!("no exit within 10 s of SIGTERM")}std::thread::sleep(std::time::Duration::from_millis(20));};
        let mut out=String::new();std::io::Read::read_to_string(c.stdout.as_mut().unwrap(),&mut out).unwrap();
        (s.code(),serde_json::from_str(out.trim()).unwrap_or_else(|e|panic!("no final status on stdout ({e}): {out:?}")))
    };
    // (a)
    let a=d.join("a");let (mut na,_,rpc_a)=start(&a,&[]);wait(&mut na,rpc_a,&|_|true);
    let (code,st)=term(na);
    assert_eq!(code,Some(0),"SIGTERM is a clean stop");assert!(st["discovery"].is_object(),"the final status: {st}");
    assert!(!a.join("addrbook").exists(),"a clean book is not written");
    // (b)
    let b=d.join("b");let (mut nb,p2p_b,rpc_b)=start(&b,&[]);wait(&mut nb,rpc_b,&|_|true);
    let c=d.join("c");let (mut nc,_,rpc_c)=start(&c,&["--peer".into(),p2p_b.to_string()]);
    wait(&mut nc,rpc_c,&|v|v["compatiblePeers"].as_u64()>=Some(1));
    let (code,st)=term(nc);
    assert_eq!((code,st["compatiblePeers"].as_u64()),(Some(0),Some(1)),"a clean stop with its peer: {st}");
    assert!(c.join("addrbook").exists(),"the book the peer's Hello changed is saved at the clean stop");
    let _=term(nb);
    let _=std::fs::remove_dir_all(&d);
}
/// PR7 (T17): `run` takes the A13 memory budget from `--memory-budget-bytes N`, or POCOL_MEMORY_BUDGET_BYTES when the
/// flag is absent (as `pocol start` does), and the eviction depth from `--evict-depth N`. A budget of 1 byte is refused
/// at open by the bound, by flag and by variable; a value that is not a number fails the command, an empty variable
/// too; a depth below the safe minimum is refused naming the term it fails (whole-state and store mode). Before PR7
/// `run` ignored both flags and the variable and ran a node.
#[test] fn memory_budget_and_evict_depth_come_from_the_flags_or_the_environment(){
    let d=tmp("budget");let net=d.join("net");
    let o=pocold(&["init-devnet","--out",net.to_str().unwrap(),"--miners","a,b,c"]);assert!(o.status.success(),"{}",text(&o.stderr));
    let run=|i:usize,flags:&[&str],env:Option<&str>|->(Option<i32>,String){
        let data=d.join(format!("data{i}"));let mut c=Command::new(env!("CARGO_BIN_EXE_pocold"));
        c.args([&["run","--network",net.to_str().unwrap(),"--data",data.to_str().unwrap()][..],flags].concat());
        match env{Some(v)=>{c.env("POCOL_MEMORY_BUDGET_BYTES",v);}None=>{c.env_remove("POCOL_MEMORY_BUDGET_BYTES");}}
        let mut c=c.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn().unwrap();let t=std::time::Instant::now();
        while c.try_wait().unwrap().is_none()&&t.elapsed()<std::time::Duration::from_secs(60){std::thread::sleep(std::time::Duration::from_millis(50));}
        let _=c.kill();let o=c.wait_with_output().unwrap();(o.status.code(),text(&o.stderr))};
    for (i,(flags,env,want)) in [(&["--memory-budget-bytes","1"][..],None,"exceeds the node memory budget 1 B"),(&[],Some("1"),"exceeds the node memory budget 1 B"),
        (&["--memory-budget-bytes","1"],Some("x"),"exceeds the node memory budget 1 B"),(&["--memory-budget-bytes","x"],None,"--memory-budget-bytes x:"),
        (&[],Some("x"),"POCOL_MEMORY_BUDGET_BYTES \"x\":"),(&[],Some(""),"POCOL_MEMORY_BUDGET_BYTES \"\":"),(&["--evict-depth","x"],None,"--evict-depth x:"),
        (&["--evict-depth","5"],None,"evict depth 5 is below 2·R_keep + E_win + 258 (4370)"),
        (&["--evict-depth","4370","--state-store"],None,"evict depth 4370 is below the store-mode anchor reach")].into_iter().enumerate(){
        let (code,err)=run(i,flags,env);
        assert_eq!(code,Some(1),"FAIL-ON-ORIGINAL: run {flags:?} {env:?}: {err}");assert!(err.contains(want),"run {flags:?} {env:?}: {err}");
    }
    let _=std::fs::remove_dir_all(&d);
}

/// V3-26 (owner decision 12, 2026-11-13): `--k-safe N` sets the depth of the RPC `safe` tag (local, never finality,
/// default 6) and `--k-alarm N` the depth from which a reorganization is counted (default 60); status reports both with
/// the persisted irreversibility floor (0 on a new data directory); a value that is not a number fails the command, and
/// so does a pair outside 1 <= k_safe <= k_alarm with k_safe < K_hist (32).
#[test] fn k_safe_comes_from_the_flag_and_status_reports_the_floor(){
    let d=tmp("ksafe");let net=d.join("net");let data=d.join("data");
    let o=pocold(&["init-devnet","--out",net.to_str().unwrap(),"--miners","a,b,c"]);assert!(o.status.success(),"{}",text(&o.stderr));
    let st=|extra:&[&str]|pocold(&[&["status","--network",net.to_str().unwrap(),"--data",data.to_str().unwrap()][..],extra].concat());
    let o=st(&["--k-safe","7"]);assert!(o.status.success(),"{}",text(&o.stderr));
    let v:serde_json::Value=serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!((v["retention"]["kSafe"].as_u64(),v["retention"]["kAlarm"].as_u64(),v["retention"]["finalized"].as_u64(),v["retention"]["finalityFileIgnored"].as_bool()),(Some(7),Some(60),Some(0),Some(false)));
    assert_eq!(v["retention"]["reorgsGeKAlarm"].as_u64(),Some(0));assert!(v["retention"].get("reorgsGeKSafe").is_none(),"renamed");
    let o=st(&[]);let v:serde_json::Value=serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!((v["retention"]["kSafe"].as_u64(),v["retention"]["kAlarm"].as_u64()),(Some(pocold::node::K_SAFE),Some(pocold::node::K_ALARM)));
    assert_eq!((pocold::node::K_SAFE,pocold::node::K_ALARM),(6,60));
    let o=st(&["--k-alarm","9","--k-safe","9"]);assert!(o.status.success(),"{}",text(&o.stderr));let v:serde_json::Value=serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!((v["retention"]["kSafe"].as_u64(),v["retention"]["kAlarm"].as_u64()),(Some(9),Some(9)));
    for (flags,want) in [(&["--k-safe","x"][..],"--k-safe x:"),(&["--k-alarm","x"][..],"--k-alarm x:"),(&["--k-safe","0"][..],"k_safe 0: the RPC safe depth must be at least 1"),
        (&["--k-safe","7","--k-alarm","6"][..],"k_safe 7 exceeds k_alarm 6"),(&["--k-alarm","5"][..],"k_safe 6 exceeds k_alarm 5"),
        (&["--k-safe","32","--k-alarm","100"][..],"k_safe 32 must be below K_hist 32"),(&["--k-safe","60"][..],"k_safe 60 must be below K_hist 32")]{
        let o=st(flags);assert_eq!(o.status.code(),Some(1),"{flags:?}");assert!(text(&o.stderr).contains(want),"{flags:?}: {}",text(&o.stderr));}
    // `run` also reads POCOL_K_SAFE and POCOL_K_ALARM when the flag is absent (as `pocol start` does): a value that is not
    // a number fails the command before the node opens; with the flag the variable is not read (the open then fails on
    // the 1-byte memory budget instead); a pair the open refuses fails before the budget is checked.
    let run=|flags:&[&str],env:&[(&str,&str)]|{let mut c=Command::new(env!("CARGO_BIN_EXE_pocold"));c.args([&["run","--network",net.to_str().unwrap(),"--data",d.join("run").to_str().unwrap(),"--memory-budget-bytes","1"][..],flags].concat());
        c.env_remove("POCOL_K_SAFE").env_remove("POCOL_K_ALARM");for (k,v) in env{c.env(k,v);}let o=c.output().unwrap();(o.status.code(),text(&o.stderr))};
    let budget="exceeds the node memory budget 1 B";
    let (code,err)=run(&[],&[("POCOL_K_SAFE","x")]);assert_eq!(code,Some(1));assert!(err.contains("POCOL_K_SAFE \"x\":"),"{err}");
    let (code,err)=run(&["--k-safe","7"],&[("POCOL_K_SAFE","x")]);assert_eq!(code,Some(1));assert!(err.contains(budget)&&!err.contains("POCOL_K_SAFE"),"{err}");
    let (code,err)=run(&[],&[("POCOL_K_SAFE","61")]);assert_eq!(code,Some(1));assert!(err.contains("k_safe 61 exceeds k_alarm 60"),"POCOL_K_SAFE alone is used: {err}");
    let (code,err)=run(&[],&[("POCOL_K_ALARM","5")]);assert_eq!(code,Some(1));assert!(err.contains("k_safe 6 exceeds k_alarm 5"),"POCOL_K_ALARM alone is used: {err}");
    let (code,err)=run(&[],&[("POCOL_K_ALARM","x")]);assert_eq!(code,Some(1));assert!(err.contains("POCOL_K_ALARM \"x\":"),"{err}");
    let (code,err)=run(&["--k-alarm","60"],&[("POCOL_K_ALARM","x")]);assert_eq!(code,Some(1));assert!(err.contains(budget)&&!err.contains("POCOL_K_ALARM"),"{err}");
    let (code,err)=run(&[],&[("POCOL_K_SAFE","8"),("POCOL_K_ALARM","7")]);assert_eq!(code,Some(1));assert!(err.contains("k_safe 8 exceeds k_alarm 7"),"the variables are used: {err}");
    let (code,err)=run(&["--k-alarm","8"],&[("POCOL_K_SAFE","8"),("POCOL_K_ALARM","7")]);assert_eq!(code,Some(1));assert!(err.contains(budget),"the flag wins over POCOL_K_ALARM: {err}");
    let (code,err)=run(&[],&[("POCOL_K_SAFE","40"),("POCOL_K_ALARM","60")]);assert_eq!(code,Some(1));assert!(err.contains("k_safe 40 must be below K_hist 32"),"{err}");
    let _=std::fs::remove_dir_all(&d);
}

/// V3-30: `--mine-threads N` (1..=64, default 1) and `--work-rpc` (off by default) come from the flags, status reports
/// them, and a thread count outside its bounds fails the command.
#[test] fn mine_threads_and_work_rpc_come_from_the_flags_and_are_reported(){
    let d=tmp("mine");let net=d.join("net");
    let o=pocold(&["init-devnet","--out",net.to_str().unwrap(),"--miners","a,b,c"]);assert!(o.status.success(),"{}",text(&o.stderr));
    let status=|i:usize,flags:&[&str]|->Output{let data=d.join(format!("s{i}"));
        Command::new(env!("CARGO_BIN_EXE_pocold")).args([&["status","--network",net.to_str().unwrap(),"--data",data.to_str().unwrap()][..],flags].concat()).output().unwrap()};
    let o=status(0,&[]);assert!(o.status.success(),"{}",text(&o.stderr));
    let v:serde_json::Value=serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["mining"]["threads"].as_u64(),Some(1),"the defaults: {}",v["mining"]);assert!(v["mining"]["workRpc"].is_null()&&v["mining"]["warning"].is_null(),"{}",v["mining"]);
    assert!(v["networkHashrateEst"].is_null(),"no block yet");
    let o=status(1,&["--mine-threads","8","--work-rpc","127.0.0.1:18547"]);assert!(o.status.success(),"{}",text(&o.stderr));
    let v:serde_json::Value=serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!((v["mining"]["threads"].as_u64(),v["mining"]["workRpc"].as_str()),(Some(8),Some("127.0.0.1:18547")),"{}",v["mining"]);
    // More threads than the host's cores is warned in status (the node still runs them).
    let cores=std::thread::available_parallelism().map_or(0,|n|n.get());assert_eq!(v["mining"]["cores"].as_u64(),Some(cores as u64));
    assert_eq!(v["mining"]["warning"].is_string(),cores<8,"{}",v["mining"]);
    // The work port takes a loopback address, never a bare flag or another interface.
    for (bad,want) in [(&["--work-rpc"][..],"--work-rpc needs ADDR"),(&["--work-rpc","0.0.0.0:8547"][..],"binds loopback only"),(&["--work-rpc","x"][..],"--work-rpc x:")]{
        let o=status(3,bad);assert_eq!(o.status.code(),Some(1),"{bad:?}");assert!(text(&o.stderr).contains(want),"{bad:?}: {}",text(&o.stderr));}
    for bad in ["0","65","x",""]{let o=status(2,&["--mine-threads",bad]);
        assert_eq!(o.status.code(),Some(1),"{bad}");assert!(text(&o.stderr).contains(&format!("--mine-threads {bad}:")),"{bad}: {}",text(&o.stderr));}
    let _=std::fs::remove_dir_all(&d);
}

/// V3-28 H1, OWNER-DECISIONS-2026-11-20 D4: launch approval and readiness are computed and reported with every reason
/// they are false (`launchBlockers`, the hard blockers) and, apart, what is technically open (`technicalReadiness`): by
/// `pocold build-info` and `pocol build-info` (the build alone), by `init-testnet` (the profile it admitted), by a running
/// node's pocol_status and by `pocold status` (the admission the node booted with), and by `pocol inspect` (the
/// launcher, which boots nothing). Today a generated devnet is not approved for the network's reasons (no release pin,
/// so no launch approval) and reports the open PLAN.md gates and its experimental-devnet admission (conditions, a simnet
/// profile) as pending; since Phase 6a the generated network is v3 from genesis, so "v3-inactive" is never among them.
/// The booted producers agree exactly on every readiness field, and the launcher agrees with them on the approval
/// reference and the technical readiness.
#[test] fn launch_readiness_is_computed_and_reported_with_its_blockers(){
    let ids=|v:&serde_json::Value,key:&str|->Vec<String>{
        assert_eq!((v["publicLaunchApproved"].as_bool(),v["publicLaunchReady"].as_bool()),(Some(false),Some(false)),"{v}");
        let list=|b:&serde_json::Value|->Vec<String>{
            let b=b.as_array().unwrap_or_else(||panic!("{key}: {v}"));
            assert!(b.iter().all(|x|x["id"].is_string()&&x["detail"].as_str().is_some_and(|d|!d.is_empty())),"{v}");
            b.iter().map(|x|x["id"].as_str().unwrap().to_string()).collect()};
        let hard=list(&v["launchBlockers"]);assert!(!hard.is_empty(),"not ready, so a blocker says why: {v}");
        let pending=list(&v["technicalReadiness"]["pending"]);
        assert_eq!(v["technicalReadiness"]["complete"].as_bool(),Some(pending.is_empty()),"{v}");
        if key=="launchBlockers"{hard}else{pending}};
    let has=|got:&[String],want:&[&str]|for w in want{assert!(got.iter().any(|g|g==w),"{w}: {got:?}")};
    let gates=["plan-gate-A1","plan-gate-Q1"];
    let fields=["publicLaunchApproved","launchApprovalReference","publicLaunchReady","launchBlockers","technicalReadiness","networkName","networkEnvironment","networkScope"];
    for bin in [env!("CARGO_BIN_EXE_pocold"),env!("CARGO_BIN_EXE_pocol")]{
        let o=Command::new(bin).arg("build-info").output().unwrap();assert!(o.status.success(),"{}",text(&o.stderr));
        let info:serde_json::Value=serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(info["scope"],"mainnet","build-info scope label (owner decision 7)");
        assert_eq!(info["version"],env!("CARGO_PKG_VERSION"),"build-info release version (owner decision 1)");
        let got=ids(&info,"launchBlockers");has(&got,&["no-network"]);
        has(&ids(&info,"technicalReadiness"),&gates);has(&ids(&info,"technicalReadiness"),&["no-network"]);
        assert!(!got.iter().any(|g|g=="v3-inactive"||g.starts_with("admission-")||g.starts_with("plan-gate-")),"the build alone has no network facts: {got:?}");
        assert!(info.get("v3Preview").is_none()&&!got.iter().any(|g|g=="spec-version"||g=="v3-preview-build"),"no preview build, spec 2 is the release: {got:?}");
        for k in ["launchApprovalReference","networkName","networkEnvironment","networkScope"]{assert!(info[k].is_null(),"{k}: {info}")}
    }
    let network=["network-not-release-pinned","launch-not-approved"];
    let admission=["admission-scope","admission-condition-calibration-synthetic","profile-kind"];
    let d=tmp("launch-ready");std::fs::create_dir_all(&d).unwrap();
    let miner=pocol_lp4_execution::devnet::miner_identity("launch-ready");
    let config=d.join("public.json");
    std::fs::write(&config,serde_json::json!({"chainId":777941,"genesisTime":1_800_000_000u64,"registrationPerBlock":1,"miners":[{"id":miner.id,"reward":miner.reward}],
        "accounts":[{"address":pocol_lp4_execution::devnet::account_key("launch-ready").address(),"wei":"1000000000000000000000"}]}).to_string()).unwrap();
    let out=d.join("testnet");
    let o=pocold(&["init-testnet","--config",config.to_str().unwrap(),"--out",out.to_str().unwrap()]);assert!(o.status.success(),"{}",text(&o.stderr));
    let summary:serde_json::Value=serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(summary["scope"],"experimental-devnet");
    assert_eq!((summary["networkScope"].as_str(),summary["networkEnvironment"].as_str()),(Some("experimental-devnet"),Some("devnet")));
    assert!(summary["networkName"].is_null()&&summary["launchApprovalReference"].is_null(),"{summary}");
    let got=ids(&summary,"launchBlockers");assert_eq!(got,network,"{summary}");
    let pending=ids(&summary,"technicalReadiness");has(&pending,&gates);has(&pending,&admission);
    assert!(!got.iter().chain(&pending).any(|g|g=="no-network"||g=="v3-inactive"),"{got:?}");
    // A running node answers pocol_status with the same computed fields; `pocold status` prints the same.
    let rpc={let l=std::net::TcpListener::bind("127.0.0.1:0").unwrap();l.local_addr().unwrap()};
    let data=d.join("data");
    let mut c=Command::new(env!("CARGO_BIN_EXE_pocold")).args(["run","--network",out.to_str().unwrap(),"--data",data.to_str().unwrap(),"--rpc",&rpc.to_string(),"--no-discovery"])
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
    let t=std::time::Instant::now();let mut seen=None;
    while seen.is_none()&&t.elapsed()<std::time::Duration::from_secs(60){
        if let Some(s)=c.try_wait().unwrap(){panic!("run exited with {s}")}
        seen=rpc_status(rpc);if seen.is_none(){std::thread::sleep(std::time::Duration::from_millis(50));}
    }
    // web3_clientVersion names the release version build-info reports (owner decision 1), not a stale copy.
    let client=rpc_call(rpc,"web3_clientVersion");
    let _=c.kill();let _=c.wait();
    let status=seen.expect("pocol_status within 60 s");
    assert_eq!(client,Some(serde_json::json!(format!("pocold/{}",env!("CARGO_PKG_VERSION")))),"web3_clientVersion");
    ids(&status,"launchBlockers");
    for k in fields{assert_eq!(status[k],summary[k],"{k}: the node reports what init-testnet reported for the same build and profile")}
    assert_eq!(status["admission"]["scope"],"experimental-devnet");
    let conditions:Vec<String>=status["admission"]["conditions"].as_array().unwrap().iter().map(|c|format!("admission-condition-{}",c["id"].as_str().unwrap())).collect();
    has(&ids(&status,"technicalReadiness"),&conditions.iter().map(String::as_str).collect::<Vec<_>>());
    let o=pocold(&["status","--network",out.to_str().unwrap(),"--data",data.to_str().unwrap()]);assert!(o.status.success(),"{}",text(&o.stderr));
    let offline:serde_json::Value=serde_json::from_slice(&o.stdout).unwrap();
    ids(&offline,"launchBlockers");
    for k in fields{assert_eq!(offline[k],status[k],"{k}")}
    // The launcher's description of the same network boots nothing: never approved, admission-not-booted, and the
    // same approval reference and technical readiness (devnet.json records the admission init-testnet made).
    let invitation=d.join("network.pocol.json");
    let o=Command::new(env!("CARGO_BIN_EXE_pocol")).args(["network","--from",out.to_str().unwrap(),"--seed","127.0.0.1:30300","--out",invitation.to_str().unwrap()]).output().unwrap();
    assert!(o.status.success(),"{}",text(&o.stderr));
    let o=Command::new(env!("CARGO_BIN_EXE_pocol")).args(["inspect","--network",invitation.to_str().unwrap()]).output().unwrap();
    assert!(o.status.success(),"{}",text(&o.stderr));
    let described:serde_json::Value=serde_json::from_slice(&o.stdout).unwrap();
    let hard=ids(&described,"launchBlockers");
    assert_eq!(hard,["network-not-release-pinned","launch-not-approved","admission-not-booted"],"{described}");
    for k in ["launchApprovalReference","technicalReadiness","networkName","networkEnvironment"]{assert_eq!(described[k],status[k],"{k}")}
    assert!(described["networkScope"].is_null(),"the launcher booted nothing");
    let _=std::fs::remove_dir_all(&d);
}
/// Phase 5a: init-devnet derives H_half from the chosen T_blk (four years of blocks, FRESH-NETWORK-CP row 52), as
/// init-testnet does; at the default T_blk 4 the genesis keeps its bytes.
#[test] fn init_devnet_scales_h_half_with_t_blk(){
    use pocol_lp4_execution::devnet::DevnetConfig;
    let h_half_at=|cfg:&DevnetConfig|{let mut b=cfg.clone();b.h_half^=1;cfg.cp().iter().zip(b.cp()).position(|(x,y)|*x!=y).unwrap()};
    let i=h_half_at(&DevnetConfig::new(1,1,&["a"]));
    let read=|tblk:Option<&str>|{let d=tmp(&format!("hhalf-{}",tblk.unwrap_or("default")));
        let mut a=vec!["init-devnet","--out",d.to_str().unwrap(),"--miners","a,b,c","--genesis-time","1700000000"];
        if let Some(t)=tblk{a.extend(["--t-blk",t]);}
        let o=pocold(&a);assert!(o.status.success(),"{}",text(&o.stderr));
        let hex=std::fs::read_to_string(d.join("genesis.spec.hex")).unwrap();
        let spec=pocold::genesis_spec::decode(&pocold::types::unhex(hex.trim()).unwrap()).unwrap();
        let _=std::fs::remove_dir_all(&d);spec.cp[i].to_u64().unwrap()};
    assert_eq!(read(None),31_557_600,"T_blk 4: four years of blocks, the earlier default");
    assert_eq!(read(Some("10")),12_623_040,"T_blk 10: four years of blocks, as FRESH-NETWORK-CP row 52");
}
/// `pocol hashrate` (the ceremony's -HashesPerSecond input, measured on each founder's device): it prints one JSON line
/// with this device's rate on the one miner thread `pocol start` and the wallet mine with, opens and creates no home
/// (HOME and LOCALAPPDATA point at an empty folder that stays empty), and refuses a bad --seconds or any other option.
#[test] fn pocol_hashrate_measures_this_device_and_writes_nothing(){
    let d=tmp("hashrate");std::fs::create_dir_all(&d).unwrap();
    let pocol=|args:&[&str]|Command::new(env!("CARGO_BIN_EXE_pocol")).args(args).env("HOME",&d).env("LOCALAPPDATA",&d).output().unwrap();
    let o=pocol(&["hashrate","--seconds","1"]);
    assert_eq!(o.status.code(),Some(0),"{}",text(&o.stderr));
    assert!(o.stderr.is_empty(),"{}",text(&o.stderr));
    let out=text(&o.stdout);assert_eq!(out.lines().count(),1,"{out}");
    let v:serde_json::Value=serde_json::from_str(out.trim()).unwrap_or_else(|e|panic!("JSON: {e}: {out}"));
    let rate=v["hashesPerSecond"].as_u64().unwrap_or(0);
    assert!(rate>=1&&rate<=(1u64<<53)-1,"in the ceremony's range 1..2^53-1: {v}");
    assert_eq!(v["threads"],1,"{v}");assert_eq!(v["seconds"],1,"{v}");
    assert!(v["hashes"].as_u64().unwrap_or(0)>=1&&v["elapsedMs"].is_u64(),"{v}");
    assert!(v["note"].as_str().is_some_and(|n|n.contains("sum of the four founders")),"{v}");
    assert_eq!(std::fs::read_dir(&d).unwrap().count(),0,"no home is created");
    for bad in [&["hashrate","--seconds","0"][..],&["hashrate","--seconds","601"],&["hashrate","--seconds","x"],&["hashrate","--seconds","-1"],
                &["hashrate","--seconds","1","--seconds","1"],&["hashrate","--home","h"],&["hashrate","--seconds"],&["hashrate","--network","n"]]{
        let o=pocol(bad);let err=text(&o.stderr);
        assert_eq!(o.status.code(),Some(1),"{bad:?}: {err}");
        assert!(err.starts_with("PoCol: ")&&o.stdout.is_empty(),"{bad:?}: {err} {}",text(&o.stdout));
    }
    assert_eq!(std::fs::read_dir(&d).unwrap().count(),0,"a refusal creates no home either");
    let _=std::fs::remove_dir_all(&d);
}
