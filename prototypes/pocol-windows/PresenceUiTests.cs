// Stage 4 PR C1: the location-sharing UI through the real WPF window (WalletUiTests runs it after its own checks).
// No engine, network or key: status snapshots go through Response, the commands the wallet would send are captured,
// and the engine home is a temporary folder. It also renders the EN and AR screenshots at 1440 and 860 px.
using System;
using System.Collections.Generic;
using System.IO;
using System.Reflection;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Threading;

internal static class PresenceUiTests {
 const BindingFlags Private=BindingFlags.Instance|BindingFlags.NonPublic,Static=BindingFlags.Static|BindingFlags.NonPublic;
 static readonly JavaScriptSerializer Json=new JavaScriptSerializer();
 static Wallet w; static Window window; static readonly List<string> sent=new List<string>(); static readonly List<string> asked=new List<string>(); static string answer;
 static void Check(bool c,string m){if(!c)throw new Exception("presence UI: "+m);}
 static void Set(string n,object v){typeof(Wallet).GetField(n,Private).SetValue(w,v);}
 static T Get<T>(string n){return (T)typeof(Wallet).GetField(n,Private).GetValue(w);}
 static object Call(string n,params object[] a){return typeof(Wallet).GetMethod(n,Private).Invoke(w,a);}
 static object CallStatic(string n,params object[] a){return typeof(Wallet).GetMethod(n,Static).Invoke(null,a);}
 static void Pump(){window.Dispatcher.Invoke(new Action(()=>{}),DispatcherPriority.Background);}
 static void Response(object v){Call("Response",Json.Serialize(v));Pump();}
 static Dictionary<string,object> D(params object[] kv){var d=new Dictionary<string,object>();for(int i=0;i<kv.Length;i+=2)d[(string)kv[i]]=kv[i+1];return d;}
 /// The wallet's status as wallet.rs emits it, with B6's presence part (no address, ticket or key in it).
 static Dictionary<string,object> Status(string mode,bool mining,bool available,bool consent,bool armed,bool eligible,string reason,bool fetchWanted){
  bool active=available&&mode=="miner"&&consent&&armed&&eligible;
  var gate=D("eligible",eligible,"minerRole",mode=="miner","consent",consent&&armed&&mode=="miner","miningKeyArmed",armed,"synced",true,"headAgeSec",4,"beaconAtHead",true,"signedInWindow",true,"configUnexpired",true,"activity",active,"checkIn",active,"configFetch",active);
  var client=D("state",active?"active":"idle","reason",reason,"consent",consent&&armed,"disclosureVersion",1,"gate",gate,"config",D("source","adopted","sequence",12,"notAfter",1900000000,"held",false),
   "sticky",new object[0],"failover",new object[0],"fetchWanted",fetchWanted,"configUrls",new object[]{"https://explorer.example.test/observers.pocol.json"},"withdrawalRecorded",false,"observers",D(),"lastOutcome","","counters",D());
  return D("type","status","address","0x"+new string('1',40),"balance","1","height",100,"peers",3,"appMode",mode,"miningEnabled",mining,"miningEligible",eligible,"miningState","","blocksMined",0,"bond","0","lifetime",D("continuous",true),"activity",new object[0],
   "presence",D("consent",consent,"disclosureVersion",1,"available",available,"client",available?(object)client:null));
 }
 static Dictionary<string,object> Client(Dictionary<string,object> s){return (Dictionary<string,object>)((Dictionary<string,object>)s["presence"])["client"];}
 static Border Card{get{return (Border)window.FindName("PresenceCard");}}
 static StackPanel Panel{get{return (StackPanel)window.FindName("PresencePanel");}}
 static List<FrameworkElement> All(object root){var o=new List<FrameworkElement>();var d=root as DependencyObject;if(d==null)return o;foreach(object c in LogicalTreeHelper.GetChildren(d)){var fe=c as FrameworkElement;if(fe!=null){o.Add(fe);o.AddRange(All(fe));}}return o;}
 static string Line(string tag){foreach(var e in All(Panel)){var t=e as TextBlock;if(t!=null&&Equals(t.Tag,tag))return t.Text;}return null;}
 static Button Btn(object root,string tag){foreach(var e in All(root)){var b=e as Button;if(b!=null&&Equals(b.Tag,tag))return b;}return null;}
 static void Click(Button b,string what){Check(b!=null,"missing button "+what);b.RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Primitives.ButtonBase.ClickEvent));Pump();}
 static string Last{get{return sent.Count==0?"":sent[sent.Count-1];}}
 const string On="{\"method\":\"set_presence\",\"consent\":true,\"disclosure_version\":1}",Off="{\"method\":\"set_presence\",\"consent\":false,\"disclosure_version\":1}";
 const string ToMiner="{\"method\":\"set_mode\",\"mode\":\"miner\"}",ToWallet="{\"method\":\"set_mode\",\"mode\":\"wallet\"}";
 static string NewHome(){
  string d=Path.Combine(Path.GetTempPath(),"pocol-c1-ui-"+Guid.NewGuid().ToString("N").Substring(0,8));Directory.CreateDirectory(d);
  var ds=new DirectorySecurity();ds.SetAccessRuleProtection(true,false);
  ds.AddAccessRule(new FileSystemAccessRule(WindowsIdentity.GetCurrent().User,FileSystemRights.FullControl,InheritanceFlags.ContainerInherit|InheritanceFlags.ObjectInherit,PropagationFlags.None,AccessControlType.Allow));
  Directory.CreateDirectory(Path.Combine(d,"incoming"),ds);return d;
 }
 sealed class FakeFetch : IPresenceFetch { public int Count; public byte[] Fetch(string u,CancellationToken c,double d,out string e){Interlocked.Increment(ref Count);e="";return Encoding.UTF8.GetBytes("{}");} }
 static string home; static FakeFetch fetch;
 static void Fresh(){
  home=NewHome();typeof(Wallet).GetField("home",Private).SetValue(w,home);
  fetch=new FakeFetch();var tune=new PresenceTune{StartMinSeconds=0,StartMaxSeconds=0,GapMinSeconds=0,GapMaxSeconds=0,WatchdogMilliseconds=50};
  Set("presenceDl",new PresenceDownloader(home,fetch,new PresenceIncomingWindows(Path.Combine(home,"incoming")),new PresenceClock(),tune,()=>true));
  Set("presencePromptShown",false);Set("presenceAnswerCache",null);Set("presenceOutcome","");Get<List<string>>("presenceQueue").Clear();Set("presenceAfterMode",null);Set("pending",false);
  sent.Clear();asked.Clear();
 }
 static void Expect(string v){var q=Get<List<string>>("presenceQueue");q.Clear();q.Add(v);}
 static void WriteConsent(string text){File.WriteAllText(Path.Combine(home,"presence.json"),text);Set("presenceAnswerCache",null);}

 public static void Run(object wallet,Window win,string shots){
  w=(Wallet)wallet;window=win;PresenceText.Lang="en";
  // Dialogs are owned by the main window, which WPF requires to have been shown.
  window.Show();Pump();
  w.commandSink=c=>sent.Add(c);w.presenceAskHook=(m,done)=>{asked.Add(m);done(answer);};
  var radioMiner=(RadioButton)window.FindName("ModeMiner");var radioWallet=(RadioButton)window.FindName("ModeWallet");
  Action clickMiner=()=>{radioMiner.IsEnabled=true;radioMiner.RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Primitives.ButtonBase.ClickEvent));Pump();};
  Action clickWallet=()=>{radioWallet.IsEnabled=true;radioWallet.RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Primitives.ButtonBase.ClickEvent));Pump();};

  // 1. No presence client (every current build): nothing new is shown, nothing is asked, nothing is fetched.
  Fresh();
  Response(Status("wallet",false,false,false,false,false,"no-consent",false));
  Check(Card.Visibility==Visibility.Collapsed,"the card is visible without a presence client");
  clickMiner();Check(asked.Count==0&&Last==ToMiner,"the role switch asked about sharing without a presence client: "+Last);
  Set("pending",false);
  Response(Status("miner",true,false,true,true,true,"checking-in",true));Check(asked.Count==0&&Card.Visibility==Visibility.Collapsed,"a miner without a client was asked or shown the card");

  // 2. A new installation, consent absent: Wallet and miner cannot complete without an explicit answer.
  Fresh();Response(Status("wallet",false,true,false,false,false,"not-miner-role",false));
  Check(Card.Visibility==Visibility.Visible,"the card is hidden with a presence client");
  Check(Line("saved")=="Saved choice: Not answered (off)"&&Line("effective")=="Sharing now: No","new installation: "+Line("saved")+" / "+Line("effective"));
  answer=null;clickMiner();
  Check(asked.Count==1&&asked[0]=="role"&&sent.Count==0,"a cancelled consent dialog still switched the role: "+string.Join(",",sent));
  answer="on";clickMiner();Check(sent.Count==1&&sent[0]==ToMiner,"the role switch was not sent after Share: "+string.Join(",",sent));
  Check(Get<string>("presenceAfterMode")=="on","the answer waits for the engine's mode answer");
  var mode=Status("miner",false,true,false,false,false,"mining-key-not-armed",false);mode["type"]="mode";Response(mode);
  Check(Last==On&&asked.Count==2&&asked[1]=="role"&&sent.Count==2,"consent was not sent once the role was saved, or the user was asked twice: "+string.Join(",",asked)+" / "+string.Join(",",sent));
  // Explicit Off at the switch: the role changes, sharing is recorded off.
  Fresh();Response(Status("wallet",false,true,false,false,false,"not-miner-role",false));
  answer="off";clickMiner();mode=Status("miner",false,true,false,false,false,"mining-key-not-armed",false);mode["type"]="mode";Response(mode);
  Check(sent.Count==2&&sent[0]==ToMiner&&sent[1]==Off,"Don't share: "+string.Join(",",sent));
  // A role switch the engine refused: no consent is sent.
  Fresh();Response(Status("wallet",false,true,false,false,false,"not-miner-role",false));answer="on";clickMiner();
  mode=Status("wallet",false,true,false,false,false,"not-miner-role",false);mode["type"]="mode";Response(mode);
  Check(sent.Count==1&&sent[0]==ToMiner,"consent sent although the engine kept wallet only");
  // A switch the engine refused with an error: the answer is dropped, never sent by a later mode answer.
  Fresh();Response(Status("wallet",false,true,false,false,false,"not-miner-role",false));answer="on";clickMiner();
  Response(D("type","error","message","The device role could not be saved"));Check(Get<string>("presenceAfterMode")==null,"a failed switch kept its consent answer");
  // A later miner role (switched some other way) asks again explicitly instead of reusing the dropped answer.
  answer=null;Set("pending",false);mode=Status("miner",false,true,false,false,false,"mining-key-not-armed",false);mode["type"]="mode";Response(mode);
  Check(sent.Count==1&&asked.Count==2&&asked[1]=="startup","a consent answer was sent after its role switch failed: "+string.Join(",",sent)+" / "+string.Join(",",asked));
  // Wallet only closes the downloader before the command.
  Fresh();WriteConsent("{\"consent\":\"on\",\"disclosureVersion\":1}\n");Response(Status("miner",true,true,true,true,true,"checking-in",false));clickWallet();
  Check(Last==ToWallet&&!Get<PresenceDownloader>("presenceDl").GateOpen(),"wallet only did not close the gate first");

  // 3. An existing miner after the update, no answer: asked once, Decide later sends nothing; an earlier answer of
  // off, a withdrawal record or a current consent asks nothing; an obsolete consent asks again (renew).
  Fresh();answer=null;Response(Status("miner",true,true,false,true,true,"no-consent",false));
  Check(asked.Count==1&&asked[0]=="startup"&&sent.Count==0,"existing miner: "+string.Join(",",asked)+" sent "+sent.Count);
  Response(Status("miner",true,true,false,true,true,"no-consent",false));Check(asked.Count==1,"asked twice in one run");
  foreach(var pre in new[]{"{\"consent\":\"off\",\"disclosureVersion\":1}\n","{\"consent\":\"on\",\"disclosureVersion\":1}\n"}){
   Fresh();WriteConsent(pre);Response(Status("miner",true,true,pre.Contains("\"on\""),true,true,"no-consent",false));Check(asked.Count==0,"asked although answered: "+pre);
  }
  Fresh();File.WriteAllText(Path.Combine(home,"presence-withdrawn"),"{}");Response(Status("miner",true,true,false,true,true,"withdrawn",false));Check(asked.Count==0,"asked although a withdrawal is recorded");
  Fresh();WriteConsent("{\"consent\":\"on\",\"disclosureVersion\":2}\n");answer="on";Response(Status("miner",true,true,false,true,true,"no-consent",false));
  Check(asked.Count==1&&asked[0]=="renew"&&Last==On,"a consent for another disclosure version was not asked again");
  // Malformed, missing or obsolete consent data is never a yes.
  Fresh();
  foreach(var bad in new[]{"","garbage","{\"consent\":\"on\"}","{\"consent\":\"on\",\"disclosureVersion\":1,\"x\":1}","\uFEFF{\"consent\":\"on\",\"disclosureVersion\":1}","{\"consent\":\"ON\",\"disclosureVersion\":1}","{\"consent\":true,\"disclosureVersion\":1}"}){
   File.WriteAllText(Path.Combine(home,"presence.json"),bad);string a=(string)CallStatic("PresenceAnswer",home);Check(a=="none","malformed consent read as "+a+": "+bad);
  }
  WriteConsent("{\"consent\":\"on\",\"disclosureVersion\":1}\n");File.WriteAllText(Path.Combine(home,"presence-withdrawn"),"{}");
  Check((string)CallStatic("PresenceAnswer",home)=="off","a withdrawal record did not win over the consent file");

  // 4. Mining off with consent on: nothing effective, nothing fetched (the engine's gate is closed).
  Fresh();WriteConsent("{\"consent\":\"on\",\"disclosureVersion\":1}\n");File.WriteAllText(Path.Combine(home,"presence-fetch-wanted"),"{\"configUrls\":[\"https://explorer.example.test/observers.pocol.json\"],\"version\":1}");
  for(int i=0;i<5;i++)Response(Status("miner",false,true,true,false,true,"mining-key-not-armed",true));
  Thread.Sleep(200);Check(fetch.Count==0,"fetched with mining off");
  Check(Line("saved")=="Saved choice: On"&&Line("effective")=="Sharing now: No"&&Line("reason").StartsWith("Mining is off"),"mining off: "+Line("saved")+" / "+Line("effective")+" / "+Line("reason"));
  // Mining on: the gate opens and the downloader fetches (once, schedule saved first).
  Response(Status("miner",true,true,true,true,true,"checking-in",true));
  var dl=Get<PresenceDownloader>("presenceDl");Check(dl.Join(10)&&fetch.Count==1&&File.Exists(Path.Combine(home,"presence-download.json")),"no download with the gate open: "+fetch.Count+" "+dl.LastError);
  Check(Line("effective")=="Sharing now: Yes, the node may check in"&&Line("checkin").EndsWith("none accepted yet in this run"),"effective vs actual: "+Line("effective")+" / "+Line("checkin"));
  // The mining switch off closes the downloader before the engine answers.
  ((CheckBox)window.FindName("MiningToggle")).IsEnabled=true;Set("pending",false);
  ((CheckBox)window.FindName("MiningToggle")).IsChecked=false;((CheckBox)window.FindName("MiningToggle")).RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Primitives.ButtonBase.ClickEvent));Pump();
  Check(!dl.GateOpen(),"turning mining off did not close the download gate at once");
  // An accepted check-in is what shows sharing happened.
  var checkedIn=Status("miner",true,true,true,true,true,"checking-in",false);Client(checkedIn)["observers"]=D("obs-1",D("lastOk",1900000000L,"lastFail",null,"lastCode","accepted","ticket",true));
  dl.Reopen();Response(checkedIn);Check(Line("checkin")=="Check-ins: last accepted at 2030-03-17 17:46 UTC","check-in: "+Line("checkin"));

  // 5. Withdrawal outcomes from D2's field, never from the English text; a withdrawal is never queued.
  Fresh();WriteConsent("{\"consent\":\"on\",\"disclosureVersion\":1}\n");Response(Status("miner",true,true,true,true,true,"checking-in",false));
  Set("pending",true);Click(Btn(Panel,"off"),"turn off");Check(Last==Off,"a withdrawal waited behind a pending command");
  var reply=Status("miner",true,true,false,true,true,"withdrawn",false);reply["type"]="presence";reply["withdrawal"]="saved";Response(reply);
  Check(Line("outcome")==PresenceText.S("off.saved"),"saved: "+Line("outcome"));
  foreach(var o in new[]{"partly","unconfirmed","not-saved"}){
   Expect("off");object r;
   if(o=="partly"){var p=Status("miner",true,true,false,true,true,"withdrawn",false);p["type"]="presence";p["withdrawal"]=o;r=p;}else r=D("type","error","withdrawal",o,"message","Location sharing is off now (English detail).");
   Response(r);Check(Line("outcome")==PresenceText.S("off."+o),o+": "+Line("outcome"));
  }
  Check(PresenceText.S("off.unconfirmed").Contains("restart")&&PresenceText.S("off.not-saved").Contains("this run only")&&!PresenceText.S("off.not-saved").Contains("saved.")&&PresenceText.S("off.partly").Contains("after a restart"),"outcome texts");
  // An error of another command, without the field, is not taken for the withdrawal.
  Expect("off");Set("presenceOutcome","");Set("pending",true);Response(D("type","error","message","Please wait"));
  Check(Get<string>("presenceOutcome")=="","another command's error was read as a withdrawal outcome");
  // Rapid On/Off: the engine answers in order, and each answer is worded for the command it answers.
  foreach(var order in new[]{new[]{true,false},new[]{false,true}}){
   Fresh();WriteConsent("{\"consent\":\"on\",\"disclosureVersion\":1}\n");Set("pending",true);
   foreach(bool v in order)Call("PresenceSend",v);
   Check(sent.Count==2&&sent[0]==(order[0]?On:Off)&&sent[1]==(order[1]?On:Off),"rapid commands were not both sent at once");
   foreach(bool v in order){var rep=Status("miner",true,true,v,true,true,v?"checking-in":"withdrawn",false);rep["type"]="presence";if(!v)rep["withdrawal"]="saved";Response(rep);
    Check(Get<string>("presenceOutcome")==PresenceText.S(v?"on.saved":"off.saved"),"rapid "+(order[0]?"on/off":"off/on")+": the answer to "+(v?"on":"off")+" read as "+Get<string>("presenceOutcome"));}
   Check(Get<List<string>>("presenceQueue").Count==0&&asked.Count==0,"answers left unmatched, or a question asked");
   // The downloader follows the last answer: closed after a final Off, open only with a final On and an open snapshot.
   Check(Get<PresenceDownloader>("presenceDl").GateOpen()==order[1],"the download gate does not follow the last answer");
  }
  // Later consent after a saved withdrawal: Turn on is offered and sends consent.
  Fresh();File.WriteAllText(Path.Combine(home,"presence-withdrawn"),"{}");Response(Status("miner",true,true,false,true,true,"withdrawn",false));answer="on";Click(Btn(Panel,"on"),"turn on");
  Check(asked.Count==1&&asked[0]=="settings"&&Last==On,"turning on again: "+Last);
  var on=Status("miner",true,true,true,true,true,"checking-in",false);on["type"]="presence";Response(on);Check(Line("outcome")==PresenceText.S("on.saved"),"consent saved: "+Line("outcome"));
  // A disclosure version the app does not present: no Turn on, no consent ever sent.
  Fresh();var newer=Status("miner",true,true,false,true,true,"no-consent",false);((Dictionary<string,object>)newer["presence"])["disclosureVersion"]=2;Response(newer);
  Check(Btn(Panel,"on")==null&&Line("version")!=null&&asked.Count==0,"another disclosure version was offered");

  // 6. The consent dialog: two equal choices, none default, closing is never yes; EN and AR, right to left.
  Fresh();string got="unset";var dlg=w.PresenceAskWindow("role",r=>got=r);dlg.Show();Pump();
  var share=Btn(dlg.Content,"on");var dont=Btn(dlg.Content,"off");
  Check(share!=null&&dont!=null&&!share.IsDefault&&!dont.IsDefault&&share.Style==dont.Style,"the two answers are not equal");
  dlg.Close();Pump();Check(got==null,"closing the dialog was taken as an answer: "+got);
  dlg=w.PresenceAskWindow("startup",r=>got=r);dlg.Show();Pump();Click(Btn(dlg.Content,"on"),"share");Check(got=="on","Share");
  dlg=w.PresenceAskWindow("role",r=>got=r);dlg.Show();Pump();Click(Btn(dlg.Content,"lang"),"lang");
  Check(PresenceText.Arabic&&((ScrollViewer)dlg.Content).Content is Border&&All(dlg.Content).Exists(e=>e is StackPanel&&((StackPanel)e).FlowDirection==FlowDirection.RightToLeft),"Arabic is not right to left");
  Check(All(dlg.Content).Exists(e=>e is TextBlock&&((TextBlock)e).Text==PresenceText.Disclosure()[1]),"the Arabic disclosure is not shown");
  if(shots!=null)Shot(dlg,Path.Combine(shots,"presence-consent-ar.png"));
  Click(Btn(dlg.Content,"lang"),"lang");if(shots!=null)Shot(dlg,Path.Combine(shots,"presence-consent-en.png"));
  dlg.Close();Pump();PresenceText.Lang="en";
  foreach(var kv in PresenceText.All())Check(kv.Value.Length==2&&kv.Value[0].Length>0&&kv.Value[1].Length>0,"missing text "+kv.Key);

  // 7. Manual import review: the exact bytes' SHA-256, unverified claims labelled, the engine's verdict by hash.
  Fresh();WriteConsent("{\"consent\":\"on\",\"disclosureVersion\":1}\n");var doc=Encoding.UTF8.GetBytes("{\"statement\":{\"sequence\":13,\"issuedAt\":1890000000,\"notAfter\":1900000000},\"signatures\":[]}");
  string sha;using(var h=SHA256.Create()){var b=new StringBuilder();foreach(byte x in h.ComputeHash(doc))b.Append(x.ToString("x2"));sha=b.ToString();}
  Check((string)CallStatic("PresenceSha256",doc)==sha,"SHA-256");
  bool applied=false;var review=w.PresenceReviewWindow("observers.json",doc,sha,ok=>applied=ok);review.Show();Pump();
  Check(All(review.Content).Exists(e=>e is TextBox&&((TextBox)e).Text==sha),"the SHA-256 is not shown");
  Check(All(review.Content).Exists(e=>e is TextBlock&&((TextBlock)e).Text.StartsWith("NOT VERIFIED")),"unverified claims are not labelled");
  if(shots!=null)Shot(review,Path.Combine(shots,"presence-import-review-en.png"));
  Click(Btn(review.Content,"apply"),"apply");Check(applied,"apply");
  Set("presenceImportSha",sha);Set("presenceImportAt",0L);var verdict=Status("miner",true,true,true,true,true,"checking-in",false);Client(verdict)["manualImport"]=D("sha256",sha,"result","import-held","at",1);
  Response(verdict);Check(Get<string>("presenceImportResult")==PresenceText.S("import.held"),"held verdict: "+Get<string>("presenceImportResult"));
  // A verdict older than the submission (the same bytes imported earlier) is not this submission's.
  Set("presenceImportSha",sha);Set("presenceImportAt",5L);Set("presenceImportResult","");Client(verdict)["manualImport"]=D("sha256",sha,"result","import-held","at",4);Response(verdict);
  Check(Get<string>("presenceImportResult")=="","an earlier verdict for the same bytes was shown");
  Client(verdict)["manualImport"]=D("sha256",sha,"result","adopted","at",6);Response(verdict);
  Check(Get<string>("presenceImportResult")==PresenceText.F("import.adopted","12"),"adopted verdict: "+Get<string>("presenceImportResult"));
  Set("presenceImportSha","00");Set("presenceImportResult","");Response(verdict);Check(Get<string>("presenceImportResult")=="","a verdict for other bytes was shown");
  // Import is offered only while sharing is active.
  Response(Status("miner",false,true,true,false,true,"mining-key-not-armed",false));Check(!Btn(Panel,"import").IsEnabled&&Line("import-when")!=null,"import offered with mining off");

  double savedWidth=window.Width;
  // 8. Screenshots of the Settings card, EN and AR, at 1440 and 860 px (the minimum width kept).
  if(shots!=null){
   Fresh();WriteConsent("{\"consent\":\"on\",\"disclosureVersion\":1}\n");answer=null;Get<PresenceDownloader>("presenceDl").Close("screenshot");
   var s=Status("miner",true,true,true,true,true,"checking-in",false);Client(s)["observers"]=D("obs-1",D("lastOk",1900000000L,"lastFail",null,"lastCode","accepted","ticket",true));
   Call("Page","Settings");window.Show();
   foreach(string lang in new[]{"en","ar"})foreach(int width in new[]{1440,860}){
    PresenceText.Lang=lang;Response(s);Pump();
    // Laid out at exactly this width (a hosted runner's small desktop would cap the window itself), tall enough for
    // the whole Settings page, and checked.
    var content=(FrameworkElement)window.Content;content.Measure(new Size(width,2600));content.Arrange(new Rect(0,0,width,2600));
    Check(Math.Abs(content.ActualWidth-width)<0.5&&window.MinWidth<=860,"rendered at "+content.ActualWidth+" px, not "+width);
    ShotAt(content,width,2600,Path.Combine(shots,"presence-settings-"+lang+"-"+width+".png"));content.InvalidateMeasure();
   }
   PresenceText.Lang="en";window.Width=savedWidth;
  }
  w.commandSink=null;w.presenceAskHook=null;Set("pending",false);
  try{Directory.Delete(home,true);}catch(Exception){}
 }
 static void ShotAt(FrameworkElement e,int width,int height,string path){
  var bmp=new RenderTargetBitmap(width,height,96,96,PixelFormats.Pbgra32);bmp.Render(e);
  var png=new PngBitmapEncoder();png.Frames.Add(BitmapFrame.Create(bmp));using(var f=File.Create(path))png.Save(f);
 }
 static void Shot(Window win,string path){
  win.UpdateLayout();var content=(FrameworkElement)win.Content;
  var bmp=new RenderTargetBitmap((int)Math.Ceiling(content.ActualWidth),(int)Math.Ceiling(content.ActualHeight),96,96,PixelFormats.Pbgra32);bmp.Render(content);
  var png=new PngBitmapEncoder();png.Frames.Add(BitmapFrame.Create(bmp));using(var f=File.Create(path))png.Save(f);
 }
}
