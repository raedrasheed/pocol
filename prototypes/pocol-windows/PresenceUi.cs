// Stage 4 PR C1: location sharing in the Windows wallet (owner decisions C1 D1-D6). The engine is the authority on
// consent and on every security state: this UI asks, shows what the engine reports, and sends set_presence. It is
// shown only when the engine runs a presence client (status presence.available), which no current build does, so
// merging this changes nothing a user sees until the G3 release. Nothing here blocks mining, the wallet or sync.
using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using Microsoft.Win32;

internal sealed partial class Wallet {
 PresenceDownloader presenceDl;
 /// Test hooks (null in the app): the commands the wallet would write to the engine, and the answer to a question
 /// that would otherwise open a modal dialog.
 internal Action<string> commandSink; internal Action<string,Action<string>> presenceAskHook;
 /// The answer given in the role-switch dialog, sent once the engine confirms the miner role.
 string presenceAfterMode;
 /// What the last set_presence asked for ("on", "off" or null), to word its answer.
 /// What each set_presence still unanswered asked for ("on" or "off"), oldest first: the engine answers commands
 /// strictly in order, so each answer is the oldest's (bounded; cleared when the engine restarts).
 readonly List<string> presenceQueue=new List<string>();
 string PresenceFront{get{return presenceQueue.Count>0?presenceQueue[0]:null;}}
 string PresenceDequeue(){string f=PresenceFront;if(f!=null)presenceQueue.RemoveAt(0);return f;}
 void PresenceEnqueue(string v){if(presenceQueue.Count>=8)presenceQueue.RemoveAt(0);presenceQueue.Add(v);}
 /// The last withdrawal or consent outcome, kept on the card.
 string presenceOutcome="";
 /// The startup question was asked in this run (asked again at the next start while unanswered).
 bool presencePromptShown;
 /// PresenceAnswer(home), read again only after a set_presence answer or when the engine's reading of the consent
 /// changes (no file access on the UI thread at every status).
 string presenceAnswerCache; bool presenceConsentSeen;
 string PresenceAnswerCached(Dictionary<string,object> s){var p=PresenceOf(s);bool c=PF(p,"consent");if(presenceAnswerCache==null||c!=presenceConsentSeen){presenceAnswerCache=PresenceAnswer(home);presenceConsentSeen=c;}return presenceAnswerCache;}
 /// The SHA-256 of the last manual import submitted, until the engine reports its verdict.
 string presenceImportSha=""; long presenceImportAt;
 string presenceImportResult="";

 void PresenceInit(){
  presenceDl=PresenceDownloader.ForWindows(home,()=>{var e=engine;try{return e!=null&&!e.HasExited;}catch(Exception){return false;}});
 }

 /// Null-safe readers of the engine's status (a missing object reads as empty and false).
 static string PT(Dictionary<string,object> d,string k){return d==null?"":Text(d,k);}
 static bool PF(Dictionary<string,object> d,string k){return d!=null&&Flag(d,k);}
 static Dictionary<string,object> PresenceOf(Dictionary<string,object> s){return Child(s,"presence");}
 static Dictionary<string,object> PresenceClientOf(Dictionary<string,object> s){var p=PresenceOf(s);return p==null?null:Child(p,"client");}
 /// The engine runs a presence client (never in current builds: no compiled anchors before G3).
 static bool PresenceAvailable(Dictionary<string,object> s){var p=PresenceOf(s);return p!=null&&PF(p,"available")&&PresenceClientOf(s)!=null;}
 /// The disclosure version the engine asks consent for (0 when unknown).
 static int PresenceEngineVersion(Dictionary<string,object> s){var p=PresenceOf(s);int v;return p!=null&&int.TryParse(PT(p,"disclosureVersion"),out v)?v:0;}

 /// What the files of this home record (read only; the engine decides what they mean): "on" (current version),
 /// "off" (any answer of off, or a withdrawal record), "renew" (on, for another disclosure version) or "none" (no
 /// answer, or an unreadable or malformed file, which is off and asks again; never read as on).
 static string PresenceAnswer(string home){
  if(PresenceFiles.Present(Path.Combine(home,PresenceFiles.Withdrawn)))return "off";
  byte[] raw=PresenceFiles.ReadSmall(Path.Combine(home,PresenceFiles.Consent),4096);if(raw==null)return "none";
  string s;try{s=new UTF8Encoding(false,true).GetString(raw);}catch(Exception){return "none";}
  var m=System.Text.RegularExpressions.Regex.Match(s,"^\\{\"consent\":\"(on|off)\",\"disclosureVersion\":([0-9]{1,9})\\}\\n?$");
  if(!m.Success)return "none";
  if(m.Groups[1].Value=="off")return "off";
  return int.Parse(m.Groups[2].Value)==PresenceText.DisclosureVersion?"on":"renew";
 }
 /// A switch to the miner role, or this start in it, needs an answer first.
 bool PresenceNeedsAnswer(Dictionary<string,object> s){
  if(!PresenceAvailable(s)||PresenceEngineVersion(s)!=PresenceText.DisclosureVersion)return false;
  string a=PresenceAnswerCached(s);return a=="none"||a=="renew";
 }

 /// The role-switch click: wallet only closes sharing first; Wallet and miner waits for an explicit answer when one
 /// is needed (cancel or close: the role does not change).
 void PresenceModeClick(bool miner){
  if(!miner){presenceDl.Close("wallet-only");presenceAfterMode=null;Command(ModeCommand(false));return;}
  presenceDl.Reopen();
  if(!PresenceNeedsAnswer(state)){Command(ModeCommand(true));return;}
  if(pending){Command(ModeCommand(true));return;}
  PresenceAsk("role",choice=>{if(choice==null){Message(PresenceText.S("ask.role"));return;}Command(ModeCommand(true));if(pending)presenceAfterMode=choice;});
 }
 /// The mining switch: off closes the downloader before the engine even hears of it.
 void PresenceMiningClick(bool on){if(on)presenceDl.Reopen();else presenceDl.Close("mining-off");}

 /// Sends set_presence at once, never queued behind another pending wallet command or a download (owner decision
 /// C1 D4): a withdrawal must not wait.
 void PresenceSend(bool on){
  // An answer was given in this run: no startup question after it, and a withdrawal drops a pending switch answer.
  presencePromptShown=true;presenceAfterMode=null;
  if(!on)presenceDl.Close("withdraw");else presenceDl.Reopen();
  string cmd=json.Serialize(Cmd("method","set_presence","consent",on,"disclosure_version",PresenceText.DisclosureVersion));
  if(commandSink!=null){PresenceEnqueue(on?"on":"off");commandSink(cmd);return;}
  if(engine==null||engine.HasExited){Message("Connect your wallet first.");return;}
  PresenceEnqueue(on?"on":"off");
  try{engine.StandardInput.WriteLine(cmd);engine.StandardInput.Flush();}
  catch(Exception e){Message(e.Message);}
 }

 /// Every status-like answer (status, mode, mining, presence): the downloader's gate, the card, the startup question,
 /// and the role-switch answer once the engine confirmed the miner role.
 void PresenceOnStatus(Dictionary<string,object> s,string type){
  presenceDl.OnSnapshot(s);
  if(type=="mode"){string after=presenceAfterMode;presenceAfterMode=null;if(after!=null&&MinerMode(s))PresenceSend(after=="on");}
  PresenceImportVerdict(s);
  PresenceRender(s);
  if(!presencePromptShown&&presenceAfterMode==null&&presenceQueue.Count==0&&MinerMode(s)&&PresenceNeedsAnswer(s)){
   presencePromptShown=true;string a=PresenceAnswerCached(s);
   window.Dispatcher.BeginInvoke(new Action(()=>PresenceAsk(a=="renew"?"renew":"startup",choice=>{if(choice!=null)PresenceSend(choice=="on");})));
  }
 }
 /// The engine's answer to set_presence (type presence, or error): D2's `withdrawal` field decides the wording, never
 /// the English text.
 bool PresenceAnswerFrom(Dictionary<string,object> d){
  string type=PT(d,"type");object w;bool hasField=d.TryGetValue("withdrawal",out w)&&w is string;
  if(type=="presence"||hasField)presenceAnswerCache=null;
  if(type=="presence"){
   string expect=PresenceDequeue();
   presenceOutcome=hasField?PresenceOutcomeText((string)w):expect=="on"?PresenceText.S("on.saved"):expect=="off"?PresenceText.S("off.unknown"):"";
   if(presenceOutcome.Length>0)Message(presenceOutcome);
   return true;
  }
  // An error is this command's only with D2's field, or for a consent with no other command outstanding (a
  // withdrawal's errors always carry the field).
  if(type=="error"&&(hasField||(PresenceFront=="on"&&!pending))){
   string expect=PresenceDequeue();
   presenceOutcome=hasField?PresenceOutcomeText((string)w):expect=="on"?PresenceText.S("on.failed")+PT(d,"message"):PresenceText.S("off.unknown");
   Message(presenceOutcome);PresenceRender(state);return true;
  }
  return false;
 }
 static string PresenceOutcomeText(string field){
  switch(field){case "saved":return PresenceText.S("off.saved");case "partly":return PresenceText.S("off.partly");case "unconfirmed":return PresenceText.S("off.unconfirmed");case "not-saved":return PresenceText.S("off.not-saved");default:return PresenceText.S("off.unknown");}
 }

 // -------------------------------------------------------------------------------------------------------------
 // The Settings card.
 // -------------------------------------------------------------------------------------------------------------
 TextBlock PresenceLine(string text,double size,string tag){var t=Label(text,size);t.Tag=tag;return t;}
 Button PresenceButton(string text,string tag,bool secondary,Action click){var b=Btn(text);b.Tag=tag;if(secondary)b.Style=(Style)window.FindResource("Secondary");b.Click+=(s,e)=>click();return b;}
 static string PresenceReason(Dictionary<string,object> c){
  if(PT(c,"state")=="failed")return PresenceText.S("r.failed");
  string r=PT(c,"reason");string k="r."+r;string v=PresenceText.S(k);return v==k?PresenceText.S("r.other"):v;
 }
 void PresenceRender(Dictionary<string,object> s){
  var card=Get<Border>("PresenceCard");var panel=Get<StackPanel>("PresencePanel");if(card==null||panel==null)return;
  if(!PresenceAvailable(s)){card.Visibility=Visibility.Collapsed;panel.Children.Clear();return;}
  card.Visibility=Visibility.Visible;panel.Children.Clear();
  panel.FlowDirection=PresenceText.Arabic?FlowDirection.RightToLeft:FlowDirection.LeftToRight;
  var c=PresenceClientOf(s);var p=PresenceOf(s);
  var head=new DockPanel();var title=Label(PresenceText.S("title"),20);head.Children.Add(PresenceButton(PresenceText.S("lang"),"lang",true,()=>{PresenceText.Lang=PresenceText.Arabic?"en":"ar";PresenceRender(state);}));
  DockPanel.SetDock(head.Children[0],Dock.Right);head.Children.Add(title);panel.Children.Add(head);
  panel.Children.Add(PresenceLine(PresenceText.S("intro"),14,"intro"));
  int engineVersion=PresenceEngineVersion(s);bool versionOk=engineVersion==PresenceText.DisclosureVersion;
  if(!versionOk)panel.Children.Add(PresenceLine(PresenceText.F("version",PresenceText.DisclosureVersion,engineVersion),14,"version"));
  // Persisted (the engine's reading of the files), effective (the gate), and actual check-ins: three different things.
  string answer=PresenceAnswerCached(s);bool savedOn=PF(p,"consent");
  panel.Children.Add(PresenceLine(PresenceText.S("saved")+(savedOn?PresenceText.S("saved.on"):answer=="none"?PresenceText.S("saved.none"):PresenceText.S("saved.off")),16,"saved"));
  var gate=Child(c,"gate");bool active=PT(c,"state")=="active"&&gate!=null&&PF(gate,"activity");
  panel.Children.Add(PresenceLine(PresenceText.S("effective")+(active?PresenceText.S("effective.yes"):PresenceText.S("effective.no")),16,"effective"));
  panel.Children.Add(PresenceLine(PresenceReason(c),14,"reason"));
  long lastOk=0;var obs=Child(c,"observers");if(obs!=null)foreach(var kv in obs){var o=kv.Value as Dictionary<string,object>;long t;if(o!=null&&long.TryParse(PT(o,"lastOk"),out t)&&t>lastOk)lastOk=t;}
  panel.Children.Add(PresenceLine(PresenceText.S("checkin")+(lastOk>0?PresenceText.S("checkin.last")+PresenceText.When(lastOk):PresenceText.S("checkin.none")),14,"checkin"));
  panel.Children.Add(PresenceLine(PresenceText.S("checkin.note"),13,"checkin-note"));
  var cfg=Child(c,"config");string src=PT(cfg,"source");long notAfter;long.TryParse(PT(cfg,"notAfter"),out notAfter);
  string cfgText=src=="adopted"?PresenceText.F("config.adopted",PT(cfg,"sequence"),PresenceText.When(notAfter)):src=="expired"?PresenceText.F("config.expired",PT(cfg,"sequence"),PresenceText.When(notAfter)):src=="bootstrap"?PresenceText.S("config.bootstrap"):PresenceText.S("config.none");
  panel.Children.Add(PresenceLine(PresenceText.S("config")+cfgText,14,"config"));
  if(PF(cfg,"held"))panel.Children.Add(PresenceLine(PresenceText.S("config.held"),13,"held"));
  string dl=presenceDl.Suspended?"suspended":presenceDl.State;
  panel.Children.Add(PresenceLine(PresenceText.S("download")+PresenceText.S("download."+(Array.IndexOf(new[]{"idle","waiting","downloading","cancelled","suspended"},dl)>=0?dl:"idle")),14,"download"));
  string inc=PT(c,"incoming");if(inc.Length>0)panel.Children.Add(PresenceLine(PresenceText.S("incoming."+inc),14,"incoming"));
  if(PF(c,"withdrawalRecorded"))panel.Children.Add(PresenceLine(PresenceText.S("off.recorded"),13,"recorded"));
  if(presenceOutcome.Length>0)panel.Children.Add(PresenceLine(presenceOutcome,14,"outcome"));
  if(presenceImportResult.Length>0)panel.Children.Add(PresenceLine(presenceImportResult,14,"import-result"));
  var buttons=new WrapPanel();
  if(versionOk&&!savedOn)buttons.Children.Add(PresenceButton(PresenceText.S("turn-on"),"on",false,()=>PresenceAsk("settings",choice=>{if(choice!=null)PresenceSend(choice=="on");})));
  // Turning off is always offered while anything could still share or a record could be missing: never hidden.
  buttons.Children.Add(PresenceButton(PresenceText.S("turn-off"),"off",true,()=>PresenceSend(false)));
  buttons.Children.Add(PresenceButton(PresenceText.S("show"),"read",true,()=>PresenceAsk("read",null)));
  var import=PresenceButton(PresenceText.S("import"),"import",true,PresenceImport);import.IsEnabled=presenceDl.GateOpen();buttons.Children.Add(import);
  panel.Children.Add(buttons);
  if(!import.IsEnabled)panel.Children.Add(PresenceLine(PresenceText.S("import.when"),13,"import-when"));
  panel.Children.Add(PresenceLine(PresenceText.S("never"),12,"never"));
 }

 // -------------------------------------------------------------------------------------------------------------
 // The consent question: explicit, nothing preselected (two equal buttons, no default), closing never turns it on.
 // -------------------------------------------------------------------------------------------------------------
 /// Modes: "role" (switch to Wallet and miner; closing cancels the switch), "startup" (an existing miner after the
 /// update; Decide later), "renew" (another disclosure version), "settings" (Turn on), "read" (the disclosure only).
 /// `done` gets "on", "off" or null (closed, cancelled, decided later), exactly once.
 internal Window PresenceAskWindow(string mode,Action<string> done){
  var body=new StackPanel();Window dialog=null;string result=null;bool sent=false;
  Action<string> finish=r=>{result=r;if(dialog!=null)dialog.Close();};
  Action build=null;
  build=()=>{
   body.Children.Clear();body.FlowDirection=PresenceText.Arabic?FlowDirection.RightToLeft:FlowDirection.LeftToRight;
   var lang=Btn(PresenceText.S("lang"));lang.Tag="lang";lang.Style=(Style)window.FindResource("Secondary");lang.HorizontalAlignment=HorizontalAlignment.Right;lang.Click+=(s,e)=>{PresenceText.Lang=PresenceText.Arabic?"en":"ar";build();if(dialog!=null)dialog.Title=PresenceText.S("ask.title");};body.Children.Add(lang);
   body.Children.Add(Label(PresenceText.S(mode=="read"?"title":"ask.title"),24));
   string context=mode=="role"?"ask.role":mode=="startup"?"ask.startup":mode=="renew"?"ask.renew":"";
   if(context.Length>0)body.Children.Add(Label(PresenceText.S(context),14));
   foreach(string para in PresenceText.Disclosure())body.Children.Add(Label(para,14));
   if(mode=="read"){var close=Btn(PresenceText.S("ask.cancel"));close.Tag="close";close.Style=(Style)window.FindResource("Secondary");close.Click+=(s,e)=>finish(null);body.Children.Add(close);return;}
   body.Children.Add(Label(PresenceText.S("ask.none"),13));
   var choices=new WrapPanel();
   foreach(var c in new[]{new[]{"on","ask.share"},new[]{"off","ask.dont"}}){string v=c[0];var b=Btn(PresenceText.S(c[1]));b.Tag=v;b.Style=(Style)window.FindResource("Secondary");b.IsDefault=false;b.Click+=(s,e)=>finish(v);choices.Children.Add(b);}
   string other=mode=="startup"||mode=="renew"?"ask.later":"ask.cancel";
   var o=Btn(PresenceText.S(other));o.Tag="later";o.Style=(Style)window.FindResource("Secondary");o.IsCancel=true;o.Click+=(s,e)=>finish(null);choices.Children.Add(o);
   body.Children.Add(choices);
  };
  build();
  dialog=Dialog(PresenceText.S("ask.title"),body);dialog.Width=640;
  dialog.Closed+=(s,e)=>{if(!sent){sent=true;if(done!=null)done(result);}};
  return dialog;
 }
 void PresenceAsk(string mode,Action<string> done){if(presenceAskHook!=null){presenceAskHook(mode,done);return;}PresenceAskWindow(mode,done).ShowDialog();}

 // -------------------------------------------------------------------------------------------------------------
 // Manual import (owner decision C1 D1): review, then the exact reviewed bytes go to the engine, which decides.
 // -------------------------------------------------------------------------------------------------------------
 static string PresenceSha256(byte[] b){using(var h=SHA256.Create()){var o=new StringBuilder();foreach(byte x in h.ComputeHash(b))o.Append(x.ToString("x2"));return o.ToString();}}
 /// What the file claims (sequence, issuedAt, notAfter), for the review only: never trusted, labelled unverified.
 static string PresenceClaims(byte[] doc){
  try{
   var d=new JavaScriptSerializer{MaxJsonLength=262144}.Deserialize<Dictionary<string,object>>(Encoding.UTF8.GetString(doc));
   var st=Child(d,"statement")??d;long seq,iss,na;
   if(long.TryParse(PT(st,"sequence"),out seq)&&long.TryParse(PT(st,"issuedAt"),out iss)&&long.TryParse(PT(st,"notAfter"),out na)&&iss>=0&&na>=0&&iss<4102444800&&na<4102444800)
    return PresenceText.F("review.claims",seq,PresenceText.When(iss),PresenceText.When(na));
  }catch(Exception){}
  return PresenceText.S("review.noclaims");
 }
 internal Window PresenceReviewWindow(string fileName,byte[] doc,string sha,Action<bool> done){
  var body=new StackPanel{FlowDirection=PresenceText.Arabic?FlowDirection.RightToLeft:FlowDirection.LeftToRight};
  body.Children.Add(Label(PresenceText.S("review.title"),24));
  body.Children.Add(Label(PresenceText.S("review.file")+fileName,14));
  body.Children.Add(Label(PresenceText.F("review.size",doc.Length),14));
  body.Children.Add(Label(PresenceText.S("review.sha"),13));
  var shaBox=new TextBox{Text=sha,IsReadOnly=true,FontSize=13,FontFamily=new FontFamily("Consolas"),TextWrapping=TextWrapping.Wrap,FlowDirection=FlowDirection.LeftToRight,Tag="sha"};body.Children.Add(shaBox);
  var warn=Label(PresenceText.S("review.unverified"),14);warn.Foreground=Brush("#F5B94A");body.Children.Add(warn);
  var claims=Label(PresenceClaims(doc),14);claims.Tag="claims";body.Children.Add(claims);
  body.Children.Add(Label(PresenceText.S("review.how"),13));
  bool ok=false;Window dialog=null;
  var apply=Btn(PresenceText.S("review.apply"));apply.Tag="apply";apply.Click+=(s,e)=>{ok=true;dialog.Close();};
  var cancel=Btn(PresenceText.S("ask.cancel"));cancel.Tag="cancel";cancel.Style=(Style)window.FindResource("Secondary");cancel.IsCancel=true;cancel.Click+=(s,e)=>dialog.Close();
  var row=new WrapPanel();row.Children.Add(apply);row.Children.Add(cancel);body.Children.Add(row);
  dialog=Dialog(PresenceText.S("review.title"),body);dialog.Width=640;dialog.Closed+=(s,e)=>done(ok);
  return dialog;
 }
 void PresenceImport(){
  if(!presenceDl.GateOpen()){Message(PresenceText.S("import.when"));return;}
  var pick=new OpenFileDialog{Filter="PoCol observer list (*.json)|*.json",CheckFileExists=true};if(pick.ShowDialog(window)!=true)return;
  byte[] doc;
  try{using(var f=File.OpenRead(pick.FileName)){if(f.Length>PresenceTune.MaxDocument){Message(PresenceText.S("import.big"));return;}doc=new byte[f.Length];int n=0,r;while(n<doc.Length&&(r=f.Read(doc,n,doc.Length-n))>0)n+=r;if(n!=doc.Length||f.ReadByte()!=-1){Message(PresenceText.S("import.big"));return;}}}
  catch(Exception e){Message(e.Message);return;}
  string sha=PresenceSha256(doc);
  PresenceReviewWindow(Path.GetFileName(pick.FileName),doc,sha,ok=>{if(ok)PresenceSubmit(doc,sha);}).ShowDialog();
 }
 /// The reviewed bytes, unchanged, written off the UI thread.
 void PresenceSubmit(byte[] doc,string sha){
  long at=(long)(DateTime.UtcNow-new DateTime(1970,1,1,0,0,0,DateTimeKind.Utc)).TotalSeconds;
  Task.Run(()=>{try{string err;bool ok=presenceDl.Import(doc,out err);return ok?"":err;}catch(Exception e){return "internal:"+e.GetType().Name;}}).ContinueWith(t=>{
   string r=t.IsFaulted||t.IsCanceled?"internal":t.Result;
   if(r==""){presenceImportSha=sha;presenceImportAt=at;presenceImportResult=PresenceText.F("import.sent",sha);}else presenceImportResult=PresenceText.S("import.notsent")+r;
   Message(presenceImportResult);PresenceRender(state);
  },System.Threading.Tasks.TaskScheduler.FromCurrentSynchronizationContext());
 }
 /// The engine's verdict on the import submitted (matched by the SHA-256 of the exact bytes).
 void PresenceImportVerdict(Dictionary<string,object> s){
  if(presenceImportSha.Length==0)return;var c=PresenceClientOf(s);var mi=c==null?null:Child(c,"manualImport");
  // This submission's verdict only: the same bytes, judged at or after the time they were submitted (an earlier
  // verdict for the same file stays in status until the engine reads the new one).
  long at;if(mi==null||PT(mi,"sha256")!=presenceImportSha||!long.TryParse(PT(mi,"at"),out at)||at<presenceImportAt)return;
  string r=PT(mi,"result");presenceImportSha="";
  presenceImportResult=r=="adopted"?PresenceText.F("import.adopted",PT(Child(c,"config"),"sequence")):r=="import-held"?PresenceText.S("import.held"):PresenceText.F("import.refused",r);
  Message(presenceImportResult);
 }
}
