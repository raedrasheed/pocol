// Stage 4 PR C1: the downloader's own tests (console; no WPF, no engine, no network beyond 127.0.0.1). On Windows they
// run the real publication into a private incoming/ (ACL, junction and rename-race checks) and real HTTPS through
// SChannel against a local TLS server; off Windows (Mono) the same logic runs against the portable publisher and the
// Windows-only parts are reported as not run. Test keys and certificates only, created here and removed after.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Net;
using System.Net.Security;
using System.Net.Sockets;
using System.Security.AccessControl;
using System.Security.Authentication;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Security.Principal;
using System.Text;
using System.Threading;

internal static class PresenceDownloaderTests {
 static int passed,skipped; static readonly List<string> notRun=new List<string>();
 static bool Windows{get{return Environment.OSVersion.Platform==PlatformID.Win32NT;}}
 static void Check(bool c,string m){if(!c)throw new Exception(m);}
 static void Ok(string name){passed++;Console.WriteLine("ok   "+name);}
 static void Skip(string name,string why){skipped++;notRun.Add(name+" ("+why+")");Console.WriteLine("SKIP "+name+": "+why);}

 sealed class TestClock : PresenceClock { public long WallOffset; public override long WallSeconds(){return base.WallSeconds()+WallOffset;} }
 sealed class FakeFetch : IPresenceFetch {
  public readonly List<string> Urls=new List<string>(); public readonly List<double> At=new List<double>();
  public Dictionary<string,byte[]> Bodies=new Dictionary<string,byte[]>(); public bool Block; public Action<string> OnFetch; public readonly Stopwatch W=Stopwatch.StartNew();
  public ManualResetEventSlim Entered=new ManualResetEventSlim(false);
  public byte[] Fetch(string url,CancellationToken c,double d,out string error){
   lock(Urls){Urls.Add(url);At.Add(W.Elapsed.TotalSeconds);}error="";Entered.Set();
   if(OnFetch!=null)OnFetch(url);
   if(Block){c.WaitHandle.WaitOne(TimeSpan.FromSeconds(30));error="cancelled";return null;}
   byte[] b;if(Bodies.TryGetValue(url,out b))return b;error="http-404";return null;
  }
 }
 const string U1="https://explorer.example.test/observers.pocol.json",U2="https://mirror.example.test/c/observers.json",U3="https://third.example.test/o.json";
 static string NewHome(string name){string d=Path.Combine(Path.GetTempPath(),"pocol-c1-"+name+"-"+Guid.NewGuid().ToString("N").Substring(0,8));Directory.CreateDirectory(d);return d;}
 /// incoming/ as the engine creates it: on Windows a protected DACL granting only this user, inherited by its files.
 static string PrivateIncoming(string home){
  string dir=Path.Combine(home,PresenceFiles.Incoming);
  if(Windows){var ds=new DirectorySecurity();ds.SetAccessRuleProtection(true,false);ds.AddAccessRule(new FileSystemAccessRule(WindowsIdentity.GetCurrent().User,FileSystemRights.FullControl,InheritanceFlags.ContainerInherit|InheritanceFlags.ObjectInherit,PropagationFlags.None,AccessControlType.Allow));Directory.CreateDirectory(dir,ds);}
  else Directory.CreateDirectory(dir);
  return dir;
 }
 static void Consent(string home,bool on){File.WriteAllText(Path.Combine(home,PresenceFiles.Consent),"{\"consent\":\""+(on?"on":"off")+"\",\"disclosureVersion\":1}\n");}
 static void Marker(string home,params string[] urls){var b=new StringBuilder("{\"configUrls\":[");for(int i=0;i<urls.Length;i++){if(i>0)b.Append(',');b.Append('"').Append(urls[i]).Append('"');}b.Append("],\"version\":1}");File.WriteAllText(Path.Combine(home,PresenceFiles.Marker),b.ToString());}
 static Dictionary<string,object> D(params object[] kv){var d=new Dictionary<string,object>();for(int i=0;i<kv.Length;i+=2)d[(string)kv[i]]=kv[i+1];return d;}
 /// A wallet status snapshot with the engine's presence gate open (the shape wallet.rs and checkin.rs emit).
 static Dictionary<string,object> Open(params string[] urls){
  var gate=D("eligible",true,"minerRole",true,"consent",true,"miningKeyArmed",true,"synced",true,"activity",true,"checkIn",true,"configFetch",true);
  var client=D("state","active","consent",true,"gate",gate,"configUrls",new List<object>(urls),"fetchWanted",true,"config",D("source","adopted","sequence",12,"notAfter",2000000000,"held",false));
  return D("type","status","appMode","miner","miningEnabled",true,"presence",D("consent",true,"disclosureVersion",1,"available",true,"client",client));
 }
 static Dictionary<string,object> Client(Dictionary<string,object> s){return (Dictionary<string,object>)((Dictionary<string,object>)s["presence"])["client"];}
 static PresenceTune Fast(){var t=new PresenceTune();t.StartMinSeconds=0;t.StartMaxSeconds=0;t.GapMinSeconds=0.05;t.GapMaxSeconds=0.1;t.StaleSeconds=5;t.RequestSeconds=3;t.WatchdogMilliseconds=50;return t;}
 static IPresenceIncoming Incoming(string home){string dir=Path.Combine(home,PresenceFiles.Incoming);return Windows?(IPresenceIncoming)new PresenceIncomingWindows(dir):new PresenceIncomingPortable(dir);}
 sealed class World {
  public string Home; public FakeFetch Fetch=new FakeFetch(); public TestClock Clock=new TestClock(); public PresenceTune Tune=Fast(); public PresenceDownloader Dl; public bool Alive=true;
  public World(string name,params string[] urls){Home=NewHome(name);PrivateIncoming(Home);Consent(Home,true);Marker(Home,urls);foreach(string u in urls)Fetch.Bodies[u]=Encoding.UTF8.GetBytes("{\"doc\":\""+u+"\"}");New();}
  public void New(){Dl=new PresenceDownloader(Home,Fetch,Incoming(Home),Clock,Tune,()=>Alive);}
  public void Snap(Dictionary<string,object> s){Dl.OnSnapshot(s);}
  public void Done(){Check(Dl.Join(20),"the pass did not end");}
  public string[] Published(string prefix){var o=new List<string>();foreach(string f in Directory.GetFiles(Path.Combine(Home,PresenceFiles.Incoming)))if(Path.GetFileName(f).StartsWith(prefix))o.Add(Path.GetFileName(f));o.Sort();return o.ToArray();}
  public string Schedule(){string p=Path.Combine(Home,PresenceFiles.Schedule);return File.Exists(p)?File.ReadAllText(p):null;}
 }

 static void ClosedGatesFetchNothing(){
  var w=new World("closed",U1);
  var cases=new List<KeyValuePair<string,Action<Dictionary<string,object>>>>();
  Action<string,Action<Dictionary<string,object>>> add=(n,a)=>cases.Add(new KeyValuePair<string,Action<Dictionary<string,object>>>(n,a));
  add("mining off",s=>s["miningEnabled"]=false);
  add("wallet only",s=>s["appMode"]="wallet");
  add("no appMode",s=>s.Remove("appMode"));
  add("client unavailable",s=>((Dictionary<string,object>)s["presence"])["available"]=false);
  add("client null",s=>((Dictionary<string,object>)s["presence"])["client"]=null);
  add("no presence",s=>s.Remove("presence"));
  foreach(string k in new[]{"eligible","minerRole","consent","miningKeyArmed","activity","configFetch"}){string key=k;add("gate "+key+" false",s=>((Dictionary<string,object>)Client(s)["gate"])[key]=false);add("gate "+key+" missing",s=>((Dictionary<string,object>)Client(s)["gate"]).Remove(key));add("gate "+key+" not a bool",s=>((Dictionary<string,object>)Client(s)["gate"])[key]="true");}
  add("state idle",s=>Client(s)["state"]="idle");
  add("incoming not private",s=>Client(s)["incoming"]="not-private");
  add("no urls",s=>Client(s)["configUrls"]=new List<object>());
  add("five urls",s=>Client(s)["configUrls"]=new List<object>{U1,U2,U3,"https://a.example.test","https://b.example.test"});
  add("http url",s=>Client(s)["configUrls"]=new List<object>{"http://explorer.example.test/x"});
  add("url with port",s=>Client(s)["configUrls"]=new List<object>{"https://explorer.example.test:8443/x"});
  add("url with query",s=>Client(s)["configUrls"]=new List<object>{"https://explorer.example.test/x?id=1"});
  add("fetchWanted missing",s=>Client(s).Remove("fetchWanted"));
  add("fetchWanted false",s=>Client(s)["fetchWanted"]=false);
  foreach(var c in cases){var s=Open(U1);c.Value(s);w.Snap(s);Check(!w.Dl.Running,"a pass started: "+c.Key);}
  w.Snap(null);Check(!w.Dl.Running,"null status");
  Thread.Sleep(100);
  Check(w.Fetch.Urls.Count==0&&w.Dl.Passes==0&&w.Schedule()==null,"something was fetched or scheduled with the gate closed");
  Ok("closed gates fetch nothing ("+cases.Count+" cases, mining off included)");
 }

 static void FilesMustAgree(){
  var cases=new List<KeyValuePair<string,Action<string>>>();
  Action<string,Action<string>> add=(n,a)=>cases.Add(new KeyValuePair<string,Action<string>>(n,a));
  add("no marker",h=>File.Delete(Path.Combine(h,PresenceFiles.Marker)));
  add("stale marker (other urls)",h=>Marker(h,U2));
  add("malformed marker",h=>File.WriteAllText(Path.Combine(h,PresenceFiles.Marker),"{\"version\":1,\"configUrls\":"));
  add("marker with an extra key",h=>File.WriteAllText(Path.Combine(h,PresenceFiles.Marker),"{\"version\":1,\"configUrls\":[\""+U1+"\"],\"x\":1}"));
  add("marker version 2",h=>File.WriteAllText(Path.Combine(h,PresenceFiles.Marker),"{\"version\":2,\"configUrls\":[\""+U1+"\"]}"));
  add("consent off",h=>Consent(h,false));
  add("no consent file",h=>File.Delete(Path.Combine(h,PresenceFiles.Consent)));
  add("withdrawal record",h=>File.WriteAllText(Path.Combine(h,PresenceFiles.Withdrawn),"{}"));
  add("withdrawal record as a directory",h=>Directory.CreateDirectory(Path.Combine(h,PresenceFiles.Withdrawn)));
  add("consent of another version",h=>File.WriteAllText(Path.Combine(h,PresenceFiles.Consent),"{\"consent\":\"on\",\"disclosureVersion\":2}\n"));
  add("consent with a BOM",h=>File.WriteAllBytes(Path.Combine(h,PresenceFiles.Consent),Encoding.UTF8.GetPreamble().Length>0?Concat(Encoding.UTF8.GetPreamble(),Encoding.ASCII.GetBytes("{\"consent\":\"on\",\"disclosureVersion\":1}\n")):new byte[0]));
  add("consent with duplicate keys",h=>File.WriteAllText(Path.Combine(h,PresenceFiles.Consent),"{\"consent\":\"off\",\"consent\":\"on\",\"disclosureVersion\":1}\n"));
  foreach(var c in cases){
   var w=new World("files",U1);c.Value(w.Home);w.Snap(Open(U1));w.Done();
   Check(w.Fetch.Urls.Count==0&&w.Schedule()==null,"fetched although "+c.Key);
  }
  Ok("the marker, the consent file and the withdrawal record are checked by the app too ("+cases.Count+" cases)");
 }
 static byte[] Concat(byte[] a,byte[] b){var o=new byte[a.Length+b.Length];Buffer.BlockCopy(a,0,o,0,a.Length);Buffer.BlockCopy(b,0,o,a.Length,b.Length);return o;}

 static void AllUrlsRandomOrderAndGaps(){
  var w=new World("all",U1,U2,U3);
  string scheduleAtFirstFetch=null;w.Fetch.OnFetch=u=>{if(scheduleAtFirstFetch==null)scheduleAtFirstFetch=w.Schedule();};
  w.Snap(Open(U1,U2,U3));w.Done();
  Check(w.Fetch.Urls.Count==3&&new HashSet<string>(w.Fetch.Urls).Count==3,"not every URL fetched: "+string.Join(",",w.Fetch.Urls));
  Check(scheduleAtFirstFetch!=null&&scheduleAtFirstFetch.Contains("\"failures\":1"),"the schedule was not saved before the first request: "+scheduleAtFirstFetch);
  for(int i=1;i<3;i++){double gap=w.Fetch.At[i]-w.Fetch.At[i-1];Check(gap>=w.Tune.GapMinSeconds*0.9&&gap<=w.Tune.GapMaxSeconds+1,"gap "+gap);}
  var pub=w.Published("observers.");Check(pub.Length==3&&pub[0]=="observers.1.json"&&pub[2]=="observers.3.json","published: "+string.Join(",",pub));
  Check(w.Dl.Published==3&&w.Dl.BytesIn>0&&w.Dl.Requests==3,"counters");
  Check(w.Published(PresenceIncomingWindows.TempPrefix).Length==0,"a temporary file was left");
  // Random order: over 20 passes with two URLs, both orders.
  var seen=new HashSet<string>();
  for(int k=0;k<20&&seen.Count<2;k++){var v=new World("order",U1,U2);v.Tune.GapMinSeconds=0;v.Tune.GapMaxSeconds=0;v.New();v.Snap(Open(U1,U2));v.Done();seen.Add(string.Join(" ",v.Fetch.Urls));}
  Check(seen.Count==2,"the order never changed");
  Ok("every authorized URL, in random order, with random gaps; the schedule saved before the first request; published as observers.<n>.json");
 }

 static void ScheduleBoundsRetriesAcrossRestarts(){
  var w=new World("sched",U1);
  w.Fetch.Bodies.Clear();// every response refused: the engine never ends the pass (marker stays)
  w.Snap(Open(U1));w.Done();Check(w.Fetch.Urls.Count==1,"first pass");
  long now=w.Clock.WallSeconds();var s=w.Schedule();bool m;var sc=PresenceSchedule.Load(Path.Combine(w.Home,PresenceFiles.Schedule),now,w.Tune,out m);
  Check(sc.Failures==1&&sc.Next>=now+3600&&sc.Next<=now+3960+5,"1 h after the first failure: "+s);
  // Persistent marker, repeated status: no second pass in this run.
  for(int i=0;i<50;i++)w.Snap(Open(U1));Thread.Sleep(100);w.Done();
  Check(w.Fetch.Urls.Count==1,"a persistent marker or status polling caused a download");
  // A restart (a new downloader) before the next permitted time: nothing.
  w.New();w.Snap(Open(U1));w.Done();Check(w.Fetch.Urls.Count==1,"a restart bypassed the wait");
  // After the wait (the clock moved on): 2 h, 4, 8, 12, 12. Each step moves the clock past the longest wait the
  // last pass can have set (12 h plus up to 10% jitter = 13.2 h), as the Android test does. A 13 h step fell inside
  // a 12 h wait whose jitter drew more than 1 h (1 run in 6): the next pass was then rightly skipped, and the check failed.
  double[] want={2,4,8,12,12};
  for(int k=0;k<want.Length;k++){
   w.Clock.WallOffset+=14*3600;w.New();w.Snap(Open(U1));w.Done();now=w.Clock.WallSeconds();
   sc=PresenceSchedule.Load(Path.Combine(w.Home,PresenceFiles.Schedule),now,w.Tune,out m);
   Check(sc.Next>=now+want[k]*3600&&sc.Next<=now+want[k]*3600*1.1+5,"wait "+want[k]+" h: "+w.Schedule());
  }
  Check(w.Fetch.Urls.Count==6,"one request per permitted pass: "+w.Fetch.Urls.Count);
  // The engine no longer wants a refresh (it adopted one): the count starts again.
  var idle=Open(U1);Client(idle)["fetchWanted"]=false;w.Snap(idle);Thread.Sleep(300);
  sc=PresenceSchedule.Load(Path.Combine(w.Home,PresenceFiles.Schedule),w.Clock.WallSeconds(),w.Tune,out m);
  Check(sc.Failures==0&&sc.Next<=w.Clock.WallSeconds(),"not reset after the engine withdrew the marker: "+w.Schedule());
  Ok("D3 backoff 1, 2, 4, 8, 12 h with jitter, persisted before the request, honoured across restarts, reset only by the engine");
 }

 static void ScheduleFileSafety(){
  // Corrupt: an hour's wait, written back once (no fetch now).
  var w=new World("corrupt",U1);File.WriteAllText(Path.Combine(w.Home,PresenceFiles.Schedule),"garbage");
  w.Snap(Open(U1));w.Done();long now=w.Clock.WallSeconds();
  Check(w.Fetch.Urls.Count==0,"fetched with a corrupt schedule");
  bool m;var sc=PresenceSchedule.Load(Path.Combine(w.Home,PresenceFiles.Schedule),now,w.Tune,out m);
  Check(!sc.Rewrite&&sc.Failures==1&&sc.Next>=now+3590&&sc.Next<=now+3610,"corrupt file not replaced by an hour's wait: "+w.Schedule());
  // Dated far ahead (the clock went back): clamped to the longest wait, written back, no fetch.
  w=new World("future",U1);File.WriteAllText(Path.Combine(w.Home,PresenceFiles.Schedule),PresenceSchedule.Text(w.Clock.WallSeconds()+30*86400,3));
  w.Snap(Open(U1));w.Done();now=w.Clock.WallSeconds();sc=PresenceSchedule.Load(Path.Combine(w.Home,PresenceFiles.Schedule),now,w.Tune,out m);
  Check(w.Fetch.Urls.Count==0&&sc.Next<=now+(long)(12*3600*1.1)+2&&sc.Next>now+12*3600,"future-dated schedule: "+w.Schedule());
  // Cannot be saved (a directory in its place): automatic downloading suspended, nothing fetched.
  w=new World("unsaved",U1);Directory.CreateDirectory(Path.Combine(w.Home,PresenceFiles.Schedule));
  w.Snap(Open(U1));w.Done();Check(w.Fetch.Urls.Count==0&&w.Dl.Suspended,"fetched although the schedule could not be saved");
  w.Snap(Open(U1));w.Done();Check(w.Fetch.Urls.Count==0,"retried while suspended");
  // Oversized or malformed numbers.
  foreach(string bad in new[]{"{\"version\":1,\"next\":12345678901234,\"failures\":1}\n","{\"version\":1,\"next\":-5,\"failures\":1}","{\"version\":1,\"next\":5,\"failures\":9}x"}){
   w=new World("bad",U1);File.WriteAllText(Path.Combine(w.Home,PresenceFiles.Schedule),bad);w.Snap(Open(U1));w.Done();Check(w.Fetch.Urls.Count==0,"fetched with schedule "+bad);
  }
  Ok("D3 schedule file: corrupt, future-dated (clock rollback) and unwritable cases fail toward fewer downloads; unwritable suspends");
 }

 /// A reset the engine asked for before a pass reserved its time never undoes that reservation; concurrent resets
 /// never corrupt the file; a crash between writing and renaming leaves the previous schedule in force (no request
 /// was made, since the reservation is saved first) and the leftover temporary file is never read.
 static void ScheduleRaces(){
  var w=new World("race",U1);w.Fetch.Bodies.Clear();
  long before=w.Dl.Reservations;
  w.Snap(Open(U1));w.Done();Check(w.Fetch.Urls.Count==1&&w.Dl.Reservations==before+1,"first pass");
  string reserved=w.Schedule();
  // The engine had said "nothing wanted" before the pass reserved: that reset is stale.
  w.Dl.ResetFailures(before);Check(w.Schedule()==reserved,"a stale reset undid the reservation: "+w.Schedule());
  // Many resets at once for the current state: one consistent result, no leftover temporary file.
  var threads=new List<Thread>();long now=w.Dl.Reservations;
  for(int i=0;i<16;i++){var t=new Thread(()=>w.Dl.ResetFailures(now));threads.Add(t);t.Start();}
  foreach(var t in threads)t.Join();
  bool m;var sc=PresenceSchedule.Load(Path.Combine(w.Home,PresenceFiles.Schedule),w.Clock.WallSeconds(),w.Tune,out m);
  Check(!m&&!sc.Rewrite&&sc.Failures==0&&!File.Exists(Path.Combine(w.Home,PresenceFiles.Schedule+".tmp")),"concurrent resets: "+w.Schedule());
  // A reset while a pass runs waits for the pass and then finds a newer reservation.
  var v=new World("race2",U1);v.Fetch.Block=true;long g=v.Dl.Reservations;v.Snap(Open(U1));Check(v.Fetch.Entered.Wait(5000),"no request");
  v.Dl.ResetFailures(g);v.Dl.Close("test");v.Done();
  sc=PresenceSchedule.Load(Path.Combine(v.Home,PresenceFiles.Schedule),v.Clock.WallSeconds(),v.Tune,out m);
  Check(sc.Failures==1&&sc.Next>v.Clock.WallSeconds(),"a reset during a pass undid its reservation: "+v.Schedule());
  // Crash between writing the temporary file and renaming it: the earlier schedule holds, the leftover is cleared.
  var c=new World("crash",U1);c.Fetch.Bodies.Clear();
  long t0=c.Clock.WallSeconds();File.WriteAllText(Path.Combine(c.Home,PresenceFiles.Schedule),PresenceSchedule.Text(t0+3600,2));
  File.WriteAllText(Path.Combine(c.Home,PresenceFiles.Schedule+".tmp"),PresenceSchedule.Text(0,0));
  c.Snap(Open(U1));c.Done();Check(c.Fetch.Urls.Count==0,"a leftover temporary file was read as a schedule");
  c.Clock.WallOffset+=3700;c.New();c.Snap(Open(U1));c.Done();
  sc=PresenceSchedule.Load(Path.Combine(c.Home,PresenceFiles.Schedule),c.Clock.WallSeconds(),c.Tune,out m);
  Check(c.Fetch.Urls.Count==1&&sc.Failures==3&&!File.Exists(Path.Combine(c.Home,PresenceFiles.Schedule+".tmp")),"after the earlier wait: "+c.Schedule());
  Ok("schedule races: a stale or concurrent reset never undoes a reservation; a crash before the rename keeps the earlier schedule");
 }

 static void CancellationAndLatency(){
  var lat=new List<double>();
  // The engine reports the gate closed (eligibility lost, key disarmed): the request in flight is aborted.
  foreach(string k in new[]{"eligible","miningKeyArmed","consent"}){
   var w=new World("cancel",U1);w.Fetch.Block=true;w.Snap(Open(U1));Check(w.Fetch.Entered.Wait(5000),"no request");
   var closed=Open(U1);((Dictionary<string,object>)Client(closed)["gate"])[k]=false;w.Snap(closed);w.Done();
   Check(w.Dl.Cancelled==1&&w.Published("observers.").Length==0,"not cancelled on "+k);lat.Add(w.Dl.LastCancelSeconds);
  }
  // The user withdraws (or turns mining off): cancelled before the command reaches the engine.
  var u=new World("withdraw",U1);u.Fetch.Block=true;u.Snap(Open(U1));Check(u.Fetch.Entered.Wait(5000),"no request");
  u.Dl.Close("withdraw");u.Done();Check(u.Dl.Cancelled==1,"withdrawal did not cancel");lat.Add(u.Dl.LastCancelSeconds);
  // The engine exits.
  var e=new World("exit",U1);e.Fetch.Block=true;e.Snap(Open(U1));Check(e.Fetch.Entered.Wait(5000),"no request");
  e.Alive=false;var watch=Stopwatch.StartNew();e.Done();Check(e.Dl.Cancelled==1&&watch.Elapsed.TotalSeconds<1,"engine exit not noticed by the watchdog");lat.Add(watch.Elapsed.TotalSeconds);
  // No new snapshot at all: the last one goes stale (monotonic) and the request is aborted.
  var st=new World("stale",U1);st.Tune.StaleSeconds=0.5;st.New();st.Fetch.Block=true;st.Snap(Open(U1));Check(st.Fetch.Entered.Wait(5000),"no request");
  watch=Stopwatch.StartNew();st.Done();double t=watch.Elapsed.TotalSeconds;
  Check(st.Dl.Cancelled==1&&t<1.5,"stale snapshot not cancelled in time: "+t);
  // A pass after a cancellation needs a new open snapshot (and, after Close, the user's Reopen).
  u.Fetch.Block=false;u.Snap(Open(U1));u.Done();Check(u.Fetch.Urls.Count==1,"a closed downloader reopened by itself");
  lat.Sort();
  Console.WriteLine("measure cancellation latency (s) after the app learns of the change: min "+lat[0].ToString("F3")+" max "+lat[lat.Count-1].ToString("F3")+" (watchdog period "+Fast().WatchdogMilliseconds+" ms in tests, 250 ms in the app)");
  Console.WriteLine("measure stale-snapshot abort: "+t.ToString("F3")+" s for a 0.5 s limit (the app uses 5 s)");
  Ok("cancellation: gate closed by the engine, withdrawal, engine exit, stale snapshot (no new status)");
 }

 static void NoPublicationAfterTheGateCloses(){
  // Consent withdrawn while the response arrives: not published, no temporary file left.
  var w=new World("late",U1);w.Fetch.OnFetch=u=>File.WriteAllText(Path.Combine(w.Home,PresenceFiles.Withdrawn),"{}");
  w.Snap(Open(U1));w.Done();
  Check(w.Published("observers.").Length==0&&w.Published(PresenceIncomingWindows.TempPrefix).Length==0,"published after the withdrawal");
  // The engine's URL list changed during the pass.
  var v=new World("urls",U1,U2);v.Tune.GapMinSeconds=0.3;v.Tune.GapMaxSeconds=0.3;v.New();v.Fetch.OnFetch=u=>{if(v.Fetch.Urls.Count==1)v.Snap(Open(U3));};
  v.Snap(Open(U1,U2));v.Done();Check(v.Fetch.Urls.Count==1,"a URL no longer authorized was fetched");
  Ok("nothing is published or fetched once consent is withdrawn or the authorized URLs change");
 }

 static void Responses(){
  var w=new World("resp",U1,U2,U3);
  w.Fetch.Bodies[U1]=new byte[PresenceTune.MaxDocument+1];w.Fetch.Bodies[U2]=new byte[0];w.Fetch.Bodies[U3]=new byte[PresenceTune.MaxDocument];
  w.Snap(Open(U1,U2,U3));w.Done();
  var pub=w.Published("observers.");Check(pub.Length==1&&new FileInfo(Path.Combine(w.Home,"incoming",pub[0])).Length==PresenceTune.MaxDocument,"size limits: "+string.Join(",",pub));
  string e;
  Check(PresenceHttps.ReadBounded(new MemoryStream(new byte[65536]),65536,CancellationToken.None,out e).Length==65536,"65,536 bytes refused");
  Check(PresenceHttps.ReadBounded(new MemoryStream(new byte[65537]),65536,CancellationToken.None,out e)==null&&e=="too-large","65,537 bytes accepted");
  Check(PresenceHttps.ReadBounded(new Trickle(200000),65536,CancellationToken.None,out e)==null&&e=="too-large","an unbounded stream accepted");
  Check(new PresenceHttps().Fetch("http://explorer.example.test/x",CancellationToken.None,1,out e)==null&&e=="bad-url","plain HTTP");
  Check(new PresenceHttps().Fetch("https://explorer.example.test:444/x",CancellationToken.None,1,out e)==null&&e=="bad-url","a port");
  Ok("responses: over 65,536 bytes (with or without a length) and empty bodies refused; non-HTTPS and ported URLs refused before any connection");
 }
 sealed class Trickle : Stream { long left; public Trickle(long n){left=n;} public override int Read(byte[] b,int o,int c){int n=(int)Math.Min(Math.Min(c,1000),left);left-=n;return n;}
  public override bool CanRead{get{return true;}} public override bool CanSeek{get{return false;}} public override bool CanWrite{get{return false;}} public override long Length{get{throw new NotSupportedException();}}
  public override long Position{get{return 0;}set{}} public override void Flush(){} public override long Seek(long a,SeekOrigin b){throw new NotSupportedException();} public override void SetLength(long v){} public override void Write(byte[] b,int o,int c){} }

 static void ManualImport(){
  var w=new World("import",U1);string e;var doc=Encoding.UTF8.GetBytes("{\"signed\":\"document\"}");
  Check(!w.Dl.Import(doc,out e)&&e=="gate-closed","imported without an open gate");
  var s=Open(U1);Client(s)["fetchWanted"]=false;w.Snap(s);
  Check(w.Dl.Import(doc,out e),"import refused: "+e);
  var pub=w.Published("import.");Check(pub.Length==1&&pub[0]=="import.1.json","import file: "+string.Join(",",pub));
  CheckBytes(File.ReadAllBytes(Path.Combine(w.Home,"incoming",pub[0])),doc,"the imported bytes changed");
  Check(w.Published("observers.").Length==0,"an import was published as a download");
  Check(!w.Dl.Import(new byte[PresenceTune.MaxDocument+1],out e)&&e=="size","an oversized import");
  Consent(w.Home,false);Check(!w.Dl.Import(doc,out e),"imported with consent off on disk");
  Ok("manual import: only while the gate holds, exact bytes, as import.<n>.json (never as a download)");
 }
 static void CheckBytes(byte[] a,byte[] b,string m){Check(a.Length==b.Length,m);for(int i=0;i<a.Length;i++)Check(a[i]==b[i],m);}

 // ---------------------------------------------------------------------------------------------------------------
 // Windows only: the incoming directory's ACL, junctions, the rename race.
 // ---------------------------------------------------------------------------------------------------------------
 static void WindowsIncomingSafety(){
  if(!Windows){Skip("Windows incoming ACL, junction and rename race","not Windows: these run on the windows-2022 runner only");return;}
  var doc=Encoding.UTF8.GetBytes("{}");string name,e;
  // Missing: never created by the app.
  string h=NewHome("acl");var p=new PresenceIncomingWindows(Path.Combine(h,"incoming"));
  Check(!p.Publish(doc,"observers.",null,out name,out e)&&e=="incoming-missing"&&!Directory.Exists(Path.Combine(h,"incoming")),"missing incoming: "+e);
  // Inherited (not protected) DACL.
  Directory.CreateDirectory(Path.Combine(h,"incoming"));
  Check(!p.Publish(doc,"observers.",null,out name,out e)&&e.StartsWith("incoming-dacl"),"an inherited DACL was accepted: "+e);
  Directory.Delete(Path.Combine(h,"incoming"));
  // Protected but granting Everyone.
  var ds=new DirectorySecurity();ds.SetAccessRuleProtection(true,false);
  ds.AddAccessRule(new FileSystemAccessRule(WindowsIdentity.GetCurrent().User,FileSystemRights.FullControl,InheritanceFlags.ContainerInherit|InheritanceFlags.ObjectInherit,PropagationFlags.None,AccessControlType.Allow));
  ds.AddAccessRule(new FileSystemAccessRule(new SecurityIdentifier(WellKnownSidType.WorldSid,null),FileSystemRights.Read,AccessControlType.Allow));
  Directory.CreateDirectory(Path.Combine(h,"incoming"),ds);
  Check(!p.Publish(doc,"observers.",null,out name,out e)&&e=="incoming-dacl-other-account","Everyone was accepted: "+e);
  // A junction to a private directory elsewhere.
  string h2=NewHome("junction");string target=PrivateIncoming(h2);
  RunCmd("mklink /J \""+Path.Combine(h2,"incoming-link")+"\" \""+target+"\"");
  var j=new PresenceIncomingWindows(Path.Combine(h2,"incoming-link"));
  Check(!j.Publish(doc,"observers.",null,out name,out e)&&e=="incoming-not-plain"&&Directory.GetFiles(target).Length==0,"published through a junction: "+e);
  // The pinned directory cannot be swapped between the write and the rename.
  string h3=NewHome("race");string inc=PrivateIncoming(h3);var r=new PresenceIncomingWindows(inc);bool moved=true;
  r.BeforeRename=root=>{try{Directory.Move(inc,inc+"-moved");}catch(IOException){moved=false;}catch(UnauthorizedAccessException){moved=false;}};
  Check(r.Publish(doc,"observers.",null,out name,out e)&&!moved&&File.Exists(Path.Combine(inc,"observers.1.json")),"the directory moved under the writer: "+e+" moved="+moved);
  // Existing names are never replaced; stale temporary files of this app are cleaned, nothing else.
  File.WriteAllText(Path.Combine(inc,"observers.7.json"),"keep");File.WriteAllText(Path.Combine(inc,PresenceIncomingWindows.TempPrefix+"old.tmp"),"stale");File.WriteAllText(Path.Combine(inc,"notes.tmp"),"keep");
  r.BeforeRename=null;Check(r.Publish(doc,"observers.",null,out name,out e)&&name=="observers.8.json","next index: "+name+" "+e);
  Check(File.ReadAllText(Path.Combine(inc,"observers.7.json"))=="keep"&&File.Exists(Path.Combine(inc,"notes.tmp"))&&!File.Exists(Path.Combine(inc,PresenceIncomingWindows.TempPrefix+"old.tmp")),"cleanup touched the wrong files");
  // A gate that closes just before the rename: nothing published, nothing left.
  Check(!r.Publish(doc,"observers.",()=>false,out name,out e)&&e=="gate-closed"&&Directory.GetFiles(inc,PresenceIncomingWindows.TempPrefix+"*").Length==0,"published after the gate closed");
  // The published file inherits the private DACL.
  var fs=File.GetAccessControl(Path.Combine(inc,"observers.8.json"));
  foreach(FileSystemAccessRule rule in fs.GetAccessRules(true,true,typeof(SecurityIdentifier)))Check(rule.AccessControlType!=AccessControlType.Allow||rule.IdentityReference.Equals(WindowsIdentity.GetCurrent().User),"the file grants another account: "+rule.IdentityReference);
  Ok("Windows incoming/: missing, inherited or shared DACLs and junctions refused; pinned against a swap; no overwrite; own temporary files only; private file ACL");
 }
 static void RunCmd(string args){var p=Process.Start(new ProcessStartInfo("cmd.exe","/c "+args){UseShellExecute=false,CreateNoWindow=true,RedirectStandardOutput=true});p.StandardOutput.ReadToEnd();p.WaitForExit();Check(p.ExitCode==0,"cmd failed: "+args);}

 // ---------------------------------------------------------------------------------------------------------------
 // Real HTTPS against a local TLS server (127.0.0.1): the platform TLS stack, untrusted certificates, redirects,
 // size limits, the deadline and the request's headers.
 // ---------------------------------------------------------------------------------------------------------------
 sealed class TlsServer : IDisposable {
  readonly TcpListener l; readonly X509Certificate2 cert; public readonly int Port; public readonly List<string> Requests=new List<string>(); volatile bool stop;
  public TlsServer(X509Certificate2 c){cert=c;l=new TcpListener(IPAddress.Loopback,0);l.Start();Port=((IPEndPoint)l.LocalEndpoint).Port;new Thread(Loop){IsBackground=true}.Start();}
  void Loop(){while(!stop){TcpClient c;try{c=l.AcceptTcpClient();}catch(Exception){return;}new Thread(()=>Serve(c)){IsBackground=true}.Start();}}
  void Serve(TcpClient c){
   try{using(c)using(var s=new SslStream(c.GetStream(),false)){
    s.AuthenticateAsServer(cert,false,SslProtocols.Tls12,false);
    var head=new StringBuilder();var b=new byte[1];while(head.Length<8192&&!head.ToString().EndsWith("\r\n\r\n")){if(s.Read(b,0,1)<1)return;head.Append((char)b[0]);}
    string req=head.ToString();lock(Requests)Requests.Add(req);string path=req.Split(' ')[1];
    Action<string,byte[]> send=(h,body)=>{var hb=Encoding.ASCII.GetBytes(h);s.Write(hb,0,hb.Length);if(body!=null)s.Write(body,0,body.Length);s.Flush();};
    if(path=="/ok")send("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n",Encoding.ASCII.GetBytes("{}"));
    else if(path=="/cookie")send("HTTP/1.1 200 OK\r\nSet-Cookie: track=1; Path=/\r\nContent-Length: 2\r\nConnection: close\r\n\r\n",Encoding.ASCII.GetBytes("{}"));
    else if(path=="/redirect")send("HTTP/1.1 302 Found\r\nLocation: https://localhost:"+Port+"/ok\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",null);
    else if(path=="/insecure")send("HTTP/1.1 301 Moved\r\nLocation: http://localhost:"+Port+"/ok\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",null);
    else if(path=="/big")send("HTTP/1.1 200 OK\r\nContent-Length: 70000\r\nConnection: close\r\n\r\n",new byte[70000]);
    else if(path=="/chunked"||path=="/exact"){int total=path=="/exact"?65536:70000;send("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",null);for(int left=total;left>0;left-=4096){int n=Math.Min(4096,left);send(n.ToString("x")+"\r\n",new byte[n]);send("\r\n",null);}send("0\r\n\r\n",null);}
    else if(path=="/slow")Thread.Sleep(10000);
    else send("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",null);
   }}catch(Exception){}
  }
  public void Dispose(){stop=true;try{l.Stop();}catch(Exception){}}
 }
 static X509Certificate2 SelfSigned(){
  using(var rsa=RSA.Create(2048)){
   var req=new CertificateRequest("CN=localhost",rsa,HashAlgorithmName.SHA256,RSASignaturePadding.Pkcs1);
   var san=new SubjectAlternativeNameBuilder();san.AddDnsName("localhost");req.CertificateExtensions.Add(san.Build());
   req.CertificateExtensions.Add(new X509EnhancedKeyUsageExtension(new OidCollection{new Oid("1.3.6.1.5.5.7.3.1")},false));
   var c=req.CreateSelfSigned(DateTimeOffset.UtcNow.AddDays(-1),DateTimeOffset.UtcNow.AddDays(2));
   return new X509Certificate2(c.Export(X509ContentType.Pfx,""),"",X509KeyStorageFlags.Exportable|X509KeyStorageFlags.UserKeySet);
  }
 }
 static byte[] Get(TlsServer s,string path,double deadline,out string e){return PresenceHttps.FetchUri(new Uri("https://localhost:"+s.Port+path),CancellationToken.None,deadline,out e);}
 static void Https(){
  X509Certificate2 cert;
  try{cert=SelfSigned();}catch(Exception x){Skip("HTTPS against a local TLS server","cannot create a test certificate here: "+x.GetType().Name);return;}
  using(var s=new TlsServer(cert)){
   string e;
   // Normal validation: a certificate nobody trusts is refused.
   Check(Get(s,"/ok",10,out e)==null&&(e=="certificate"||e=="tls"||e=="network"),"an untrusted certificate was accepted: "+e);
   Ok("HTTPS: an untrusted (self-signed) certificate is refused ("+e+"); protocols "+PresenceHttps.Protocols());
   bool trust=Windows&&Environment.GetEnvironmentVariable("POCOL_TEST_TRUST_ROOT")=="1";
   if(!trust){Skip("HTTPS success, redirect, size, cookie and deadline cases","they need a trusted test root (Windows runner with POCOL_TEST_TRUST_ROOT=1)");return;}
   var store=new X509Store(StoreName.Root,StoreLocation.LocalMachine);
   try{store.Open(OpenFlags.ReadWrite);store.Add(new X509Certificate2(cert.Export(X509ContentType.Cert)));}
   catch(Exception x){Skip("HTTPS success, redirect, size, cookie and deadline cases","cannot add a test root: "+x.GetType().Name);return;}
   try{
    var ok=Get(s,"/ok",10,out e);Check(ok!=null&&Encoding.ASCII.GetString(ok)=="{}","a trusted response was refused: "+e);
    Check(Get(s,"/redirect",10,out e)==null&&e=="redirect","a redirect was followed: "+e);
    Check(Get(s,"/insecure",10,out e)==null&&e=="redirect","an insecure redirect was followed: "+e);
    Check(Get(s,"/big",10,out e)==null&&e=="too-large","Content-Length 70000 accepted: "+e);
    Check(Get(s,"/chunked",10,out e)==null&&e=="too-large","an oversized chunked body accepted: "+e);
    Check(Get(s,"/exact",10,out e)!=null,"65,536 chunked bytes refused: "+e);
    Check(Get(s,"/404",10,out e)==null&&e=="http-404","404: "+e);
    Check(Get(s,"/cookie",10,out e)!=null&&Get(s,"/ok",10,out e)!=null,"cookie fetches");
    var w=Stopwatch.StartNew();Check(Get(s,"/slow",2,out e)==null&&e=="deadline"&&w.Elapsed.TotalSeconds<4,"deadline: "+e+" "+w.Elapsed.TotalSeconds);
    var cts=new CancellationTokenSource();w=Stopwatch.StartNew();ThreadPool.QueueUserWorkItem(_=>{Thread.Sleep(300);cts.Cancel();});
    Check(PresenceHttps.FetchUri(new Uri("https://localhost:"+s.Port+"/slow"),cts.Token,30,out e)==null&&e=="cancelled"&&w.Elapsed.TotalSeconds<2,"cancel: "+e+" "+w.Elapsed.TotalSeconds);
    Console.WriteLine("measure real request cancellation: "+(w.Elapsed.TotalSeconds-0.3).ToString("F3")+" s after the cancel");
    lock(s.Requests)foreach(string r in s.Requests){
     string low=r.ToLowerInvariant();
     Check(r.Contains("\r\nUser-Agent: PoCol\r\n"),"User-Agent: "+r);
     Check(!low.Contains("\r\ncookie:")&&!low.Contains("\r\nauthorization:")&&!low.Contains("\r\nreferer:")&&!low.Contains("accept-encoding"),"a header that must not be sent: "+r);
    }
    Ok("HTTPS through the platform TLS: success, 3xx refused (no redirect followed), 70,000 bytes refused with or without a length, the deadline, cancellation; only User-Agent PoCol, no cookie, credentials or referer");
   }finally{try{store.Remove(new X509Certificate2(cert.Export(X509ContentType.Cert)));store.Close();}catch(Exception){}}
  }
 }

 [STAThread] static int Main(string[] args){
  var cpu=Process.GetCurrentProcess().TotalProcessorTime;var wall=Stopwatch.StartNew();
  try{
   Console.WriteLine("PoCol presence downloader tests on "+(Windows?"Windows (real publication and TLS)":"a non-Windows runtime (SIMULATED: portable publisher; Windows ACL, junction and SChannel cases not run)"));
   ClosedGatesFetchNothing();FilesMustAgree();AllUrlsRandomOrderAndGaps();ScheduleBoundsRetriesAcrossRestarts();ScheduleFileSafety();ScheduleRaces();
   CancellationAndLatency();NoPublicationAfterTheGateCloses();Responses();ManualImport();WindowsIncomingSafety();Https();
   var p=Process.GetCurrentProcess();
   Console.WriteLine("measure cpu "+(p.TotalProcessorTime-cpu).TotalMilliseconds.ToString("F0")+" ms over "+wall.Elapsed.TotalSeconds.ToString("F1")+" s; managed heap "+(GC.GetTotalMemory(true)/1024)+" KiB; private bytes "+(p.PrivateMemorySize64/1024)+" KiB");
   Console.WriteLine("PASS "+passed+" presence downloader checks"+(skipped>0?"; NOT RUN: "+string.Join("; ",notRun):""));
   return 0;
  }catch(Exception e){Console.WriteLine("FAIL "+e.GetBaseException().Message+"\n"+e.StackTrace);return 1;}
 }
}
