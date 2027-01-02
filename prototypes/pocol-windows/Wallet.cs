using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using Microsoft.Win32;

[assembly: AssemblyVersion("0.5.0.0")]
[assembly: AssemblyFileVersion("0.5.0.0")]

internal sealed partial class Wallet {
 readonly Window window; readonly JavaScriptSerializer json=new JavaScriptSerializer { MaxJsonLength=1048576 };
 readonly string folder=AppDomain.CurrentDomain.BaseDirectory;
 readonly string home=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"PoCol");
 Process engine; string address="",lastError="",lastSubmitted=""; bool updating,closing,pending,networkActionPending; Dictionary<string,object> state=new Dictionary<string,object>();
 T Get<T>(string name) where T:class { return window.FindName(name) as T; }
 static string Text(Dictionary<string,object> d,string key){object v;return d.TryGetValue(key,out v)&&v!=null?Convert.ToString(v,System.Globalization.CultureInfo.InvariantCulture):"";}
 static bool Flag(Dictionary<string,object> d,string key){object v;return d.TryGetValue(key,out v)&&v is bool&&(bool)v;}
 static Dictionary<string,object> Cmd(params object[] pairs){var d=new Dictionary<string,object>();for(int i=0;i<pairs.Length;i+=2)d[(string)pairs[i]]=pairs[i+1];return d;}
 void Message(string text){lastSubmitted="";Get<TextBlock>("Message").Text=text;}
 void Hook(string name,Action action){Get<Button>(name).Click+=(s,e)=>action();}
 Wallet(){using(var stream=Assembly.GetExecutingAssembly().GetManifestResourceStream("Wallet.xaml"))window=(Window)XamlReader.Load(stream);
  // Owner decision 5.1 (2027-01): digits 0-9 in every language (no digit shapes from the culture), in every window.
  NumberSubstitution.SetSubstitution(window,NumberSubstitutionMethod.European);
  window.Width=Math.Min(window.Width,Math.Max(window.MinWidth,SystemParameters.WorkArea.Width-32));window.Height=Math.Min(window.Height,Math.Max(window.MinHeight,SystemParameters.WorkArea.Height-32));
  var logo=ImageResource("pocol-logo.png");var icon=ImageResource("pocol-icon.png");
  Get<Image>("BrandLogo").Source=logo;Get<Image>("AssetIcon").Source=icon;Get<Image>("BalanceMark").Source=icon;window.Icon=icon;
  Get<TextBlock>("Connection").ToolTip="Direct connections from this device, not the total number of nodes or miners.";
  foreach(string page in new[]{"Wallet","Activity","Mining","Settings"}){string p=page;Hook("Nav"+p,()=>Page(p));}
  Hook("ManageMining",()=>Page("Mining"));Hook("Connect",Start);Hook("Send",Send);Hook("Receive",Receive);Hook("CopyAddress",Copy);Hook("Import",Import);Hook("Disconnect",()=>Stop());Hook("Register",()=>Command(Cmd("method","quote_register")));Hook("Rejoin",()=>Command(Cmd("method","quote_rejoin")));Hook("TopUp",()=>Command(Cmd("method","quote_top_up")));
  Hook("Upgrade",Upgrade);Hook("BackupKey",BackupKey);Hook("RestoreKey",RestoreKey);Get<TextBlock>("BackupInfo").Text=BackupInfo+"\n"+BackupStore;
  // The device role (Settings): the click is undone until the engine's "mode" answer, as the mining toggle's is.
  Get<TextBlock>("ModeInfo").Text=ModeWalletText+"\n"+ModeMinerText+"\n"+ModeSwitchBack;Get<TextBlock>("ModeOffline").Text=ModeOffline;Get<RadioButton>("ModeWallet").Content=WalletOnly;Get<RadioButton>("ModeMiner").Content=WalletAndMiner;
  foreach(string name in new[]{"ModeWallet","ModeMiner"}){bool miner=name=="ModeMiner";Get<RadioButton>(name).Click+=(s,e)=>{if(updating)return;updating=true;ShowMode();updating=false;if(SendMode(miner,state))PresenceModeClick(miner);};}
  Get<CheckBox>("MiningToggle").Click+=(s,e)=>{if(updating)return;bool on=Get<CheckBox>("MiningToggle").IsChecked==true;updating=true;Get<CheckBox>("MiningToggle").IsChecked=Flag(state,"miningEnabled");updating=false;PresenceMiningClick(on);Command(Cmd("method","mining","enabled",on));};
  // Stage 4 PR C1: location sharing (hidden unless the engine runs a presence client).
  PresenceInit();
  window.Closing+=async(s,e)=>{if(networkActionPending){e.Cancel=true;Message("Finish the network upgrade before closing the wallet.");return;}presenceDl.Close("closing");if(closing||engine==null||engine.HasExited)return;e.Cancel=true;closing=true;await Stop();window.Close();};
  Page("Wallet");
 }
 static ImageSource ImageResource(string name){using(var stream=Assembly.GetExecutingAssembly().GetManifestResourceStream(name)){if(stream==null)throw new InvalidOperationException("The wallet brand resource is missing: "+name);var bitmap=new BitmapImage();bitmap.BeginInit();bitmap.CacheOption=BitmapCacheOption.OnLoad;bitmap.StreamSource=stream;bitmap.EndInit();bitmap.Freeze();return bitmap;}}
 static SolidColorBrush Brush(string value){return new SolidColorBrush((Color)ColorConverter.ConvertFromString(value));}
 void Page(string page){foreach(string p in new[]{"Wallet","Activity","Mining","Settings"}){bool selected=p==page;Get<StackPanel>(p+"Page").Visibility=selected?Visibility.Visible:Visibility.Collapsed;var button=Get<Button>("Nav"+p);button.Background=Brush(selected?"#0C2233":"#00000000");button.Foreground=Brush(selected?"#73D2FA":"#A1B1C3");button.BorderBrush=Brush(selected?"#214158":"#00000000");}Get<TextBlock>("PageTitle").Text=page;}
 async Task<string> Run(string args){var p=new Process { StartInfo=Info(args) };p.Start();Task<string> stdout=p.StandardOutput.ReadToEndAsync(),stderr=p.StandardError.ReadToEndAsync();await Task.Run(()=>p.WaitForExit());string output=await stdout,error=await stderr;int code=p.ExitCode;p.Dispose();if(code!=0)throw new Exception(error);return output;}
 ProcessStartInfo Info(string args){return new ProcessStartInfo(Path.Combine(folder,"pocol.exe"),args){UseShellExecute=false,CreateNoWindow=true,RedirectStandardInput=true,RedirectStandardOutput=true,RedirectStandardError=true,StandardOutputEncoding=Encoding.UTF8,StandardErrorEncoding=Encoding.UTF8,WorkingDirectory=folder};}
 string HomeArgs(){return " --home \""+home+"\"";}
 async void Initialize(){try{string raw=await Run("identity"+HomeArgs());var d=json.Deserialize<Dictionary<string,object>>(raw);address=Text(d,"address");Get<TextBox>("Address").Text=address;Get<TextBlock>("ShortAddress").Text=address.Length==42?address.Substring(0,8)+"…"+address.Substring(36):address;if(File.Exists(Path.Combine(home,"network.pocol.json"))||File.Exists(Path.Combine(folder,"network.pocol.json")))Start();else Message("Import the shared network file in Settings to connect.");}catch(Exception e){Message(e.Message);}}
 async void Start(){if(networkActionPending){Message("Finish the network upgrade before connecting.");return;}if(engine!=null&&!engine.HasExited)return;pending=false;lastError="";Get<Button>("Connect").IsEnabled=false;Get<TextBlock>("Connection").Text="Preparing local validation…";
  try{engine=new Process {StartInfo=Info("wallet"+HomeArgs()),EnableRaisingEvents=true};Process current=engine;presenceDl.Reopen();presenceQueue.Clear();presenceAfterMode=null;maxInFlight=0;maxCurrent=0;
   // Wallet UX-02: a line from an engine that has since been replaced is dropped (its answers belong to that session).
   current.OutputDataReceived+=(s,e)=>{if(e.Data!=null)window.Dispatcher.BeginInvoke(new Action(()=>{if(engine==current)Response(e.Data);}));};
   current.ErrorDataReceived+=(s,e)=>{if(e.Data!=null)lastError=e.Data.Length>1000?e.Data.Substring(0,1000):e.Data;};
   current.Exited+=(s,e)=>{presenceDl.Close("engine-exited");window.Dispatcher.BeginInvoke(new Action(()=>{if(engine!=current)return;Get<Button>("Connect").IsEnabled=true;Get<TextBlock>("Connection").Text="Wallet offline · balances unavailable";Get<TextBlock>("Balance").Text="—";Get<CheckBox>("MiningToggle").IsEnabled=false;Get<RadioButton>("ModeWallet").IsEnabled=false;Get<RadioButton>("ModeMiner").IsEnabled=false;Get<TextBlock>("ModeOffline").Visibility=Visibility.Visible;Get<TextBlock>("RoleWarning").Visibility=Visibility.Collapsed;Get<TextBlock>("ModeWarning").Visibility=Visibility.Collapsed;pending=false;maxInFlight=0;maxCurrent=0;if(sendRefresh!=null)sendRefresh();Message(lastError);PresenceRender(new Dictionary<string,object>());}));};
   current.Start();current.BeginOutputReadLine();current.BeginErrorReadLine();if(sendRefresh!=null)sendRefresh();await Task.Yield();
  }catch(Exception e){Get<Button>("Connect").IsEnabled=true;Message(e.Message);}}
 async Task Stop(){if(engine==null||engine.HasExited)return;Process current=engine;try{current.StandardInput.WriteLine("{\"method\":\"stop\"}");current.StandardInput.Flush();if(await Task.WhenAny(Task.Run(()=>current.WaitForExit()),Task.Delay(10000))!=null&&!current.HasExited)current.Kill();}catch(Exception e){Message(e.Message);}}
 void Command(Dictionary<string,object> command){if(commandSink!=null){if(pending){Message("Please wait for the previous request.");return;}commandSink(json.Serialize(command));pending=true;return;}if(engine==null||engine.HasExited){Message("Connect your wallet first.");return;}if(pending){Message("Please wait for the previous request.");return;}try{engine.StandardInput.WriteLine(json.Serialize(command));engine.StandardInput.Flush();pending=true;}catch(Exception e){pending=false;Message(e.Message);}}
 void Response(string raw){try{var d=json.Deserialize<Dictionary<string,object>>(raw);string type=Text(d,"type");if(type=="status"||type=="mining"||type=="mode"||type=="presence"){if(type!="status"&&type!="presence")pending=false;state=d;Update();if(type=="presence")PresenceAnswerFrom(d);PresenceOnStatus(d,type);return;}if(type=="")return;if(type=="error"&&PresenceAnswerFrom(d))return;
   // Wallet UX-02: the engine answers commands in order and this window sends one at a time, so the answer while a MAX
   // is in flight is that MAX's (a max_send or its error); a max_send no MAX waits for fills nothing.
   if((type=="max_send"||type=="error")&&maxInFlight!=0){int seq=maxInFlight;maxInFlight=0;pending=false;MaxAnswer(seq,d,type);return;}
   if(type=="max_send"){pending=false;return;}
   if(type=="error")presenceAfterMode=null;pending=false;if(type=="error")Message(Text(d,"message"));else if(type=="quote")Review(d);else if(type=="rejoin")Message(Text(d,"message"));else if(type=="submitted"){Message("Transaction submitted. Waiting for inclusion: "+Text(d,"hash"));lastSubmitted=Text(d,"hash");if(!Flag(d,"historySaved"))MessageBox.Show(window,"The transaction was relayed, but its local history could not be saved. Keep this hash: "+Text(d,"hash"),"History not saved");}else Message(type);}catch(Exception){Message("Could not read a wallet response.");}}
 void Update(){address=Text(state,"address");Get<TextBox>("Address").Text=address;Get<TextBlock>("Balance").Text=Group(Text(state,"balance"));Get<TextBlock>("Connection").Text=Text(state,"peers")+" direct peers · Block "+Text(state,"height")+" · Network "+Text(state,"chainId");bool miner=MinerMode(state);Get<TextBlock>("WalletNote").Text=Text(state,"peers")=="0"?PeerNote(state):WalletNote(miner,Flag(state,"miningEnabled"));Get<TextBlock>("MiningState").Text=Text(state,"miningState");Get<TextBlock>("Mined").Text=MinedText(state);updating=true;Get<CheckBox>("MiningToggle").IsChecked=Flag(state,"miningEnabled");Get<CheckBox>("MiningToggle").IsEnabled=Flag(state,"miningEligible")||Flag(state,"miningEnabled");updating=false;Get<Button>("Rejoin").Visibility=Flag(state,"rejoinAvailable")?Visibility.Visible:Visibility.Collapsed;Get<Button>("TopUp").Visibility=Flag(state,"topUpAvailable")?Visibility.Visible:Visibility.Collapsed;
  // Wallet only (the default, also for a missing appMode) has no Mining tab and leaves the Mining page.
  Get<Button>("NavMining").Visibility=miner?Visibility.Visible:Visibility.Collapsed;Get<Button>("ManageMining").Visibility=miner?Visibility.Visible:Visibility.Collapsed;
  if(!miner&&Get<StackPanel>("MiningPage").Visibility==Visibility.Visible)Page("Wallet");
  // A registered member that is wallet only: the engine's warning on the wallet card and the Settings role card.
  string warning=RoleWarning(miner,Text(state,"roleWarning"));foreach(string name in new[]{"RoleWarning","ModeWarning"}){var t=Get<TextBlock>(name);t.Text=warning;t.Visibility=warning==""?Visibility.Collapsed:Visibility.Visible;}
  bool running=engine!=null&&!engine.HasExited;updating=true;ShowMode();Get<RadioButton>("ModeWallet").IsEnabled=running;Get<RadioButton>("ModeMiner").IsEnabled=running;updating=false;Get<TextBlock>("ModeOffline").Visibility=running?Visibility.Collapsed:Visibility.Visible;
  ShowNetwork(state);
  object lifetime;if(state.TryGetValue("lifetime",out lifetime)&&lifetime is Dictionary<string,object>){var life=(Dictionary<string,object>)lifetime;Get<TextBlock>("Lifetime").Text=Flag(life,"continuous")?"Continuous network · no scheduled closing block or expiry date":"Final block: "+Text(life,"finalHeight");}
  var list=Get<StackPanel>("ActivityList");list.Children.Clear();
  foreach(var a in Activities(state)){
   string status=Text(a,"state"),hash=Text(a,"hash");
   string detail=status+(a.ContainsKey("confirmations")?" · "+Text(a,"confirmations")+" confirmations":"");
   var panel=new StackPanel();
   string kind=Text(a,"kind");panel.Children.Add(Label(KindLabel(kind),18));
   panel.Children.Add(Label(Group(Text(a,"amount"))+" PCOL",24));
   panel.Children.Add(Label(detail,14));
   panel.Children.Add(new TextBox{Text=hash,IsReadOnly=true,FontSize=11,BorderThickness=new Thickness(0),Margin=new Thickness(0,8,0,0)});
   list.Children.Add(new Border{Style=(Style)window.FindResource("Card"),Child=panel});
   if(hash==lastSubmitted){
    // Follow the current canonical receipt; inclusion is not irreversible finality.
    string summary=status=="Included"?"Transaction included":status=="Reverted"?"Transaction reverted":status=="Pending"?"Transaction pending":"Transaction unconfirmed";
    Get<TextBlock>("Message").Text=summary+(a.ContainsKey("confirmations")?" · "+Text(a,"confirmations")+" confirmations":"")+": "+hash;
   }
  }
  if(list.Children.Count==0){list.Children.Add(Label("A fresh start",24));list.Children.Add(Label("Your transfers and registrations will appear here.",14));}
 }
 // The device role (owner decision of 2026-11-16), the Android wallet's WalletText texts: wallet only (the default: the
 // local node validates and never mines) or wallet and miner. Only the engine's appMode of miner counts.
 const string WalletOnly="Wallet only",WalletAndMiner="Wallet and miner";
 const string ModeWalletText="Wallet only: this device runs its own local node, which validates every block and your balance, and it never mines.";
 const string ModeMinerText="Wallet and miner: the Mining tab appears, and mining starts only when you turn it on there with an eligible registered account.";
 const string ModeSwitchBack="Switching back to wallet only stops mining at once. You can change the role at any time.";
 const string ModeOffline="Connect your wallet to change the device role.";
 static bool MinerMode(Dictionary<string,object> s){return Text(s,"appMode")=="miner";}
 static string RoleWarning(bool miner,string warning){return miner||warning==null?"":warning;}
 // A choice is sent when it differs from the engine's role, or repeats a role the engine reports unsaved (appModeSaved
 // false), so a failed save can be retried. A snapshot without the field counts as saved.
 static bool SendMode(bool miner,Dictionary<string,object> s){object v;bool unsaved=s.TryGetValue("appModeSaved",out v)&&v is bool&&!(bool)v;return miner!=MinerMode(s)||unsaved;}
 static Dictionary<string,object> ModeCommand(bool miner){return Cmd("method","set_mode","mode",miner?"miner":"wallet");}
 static string WalletNote(bool miner,bool miningOn){return miner?"Your device is validating blocks. Mining is "+(miningOn?"on.":"off."):"Your device is validating blocks. Wallet only: this device never mines.";}
 void ShowMode(){bool miner=MinerMode(state);Get<RadioButton>("ModeWallet").IsChecked=!miner;Get<RadioButton>("ModeMiner").IsChecked=miner;}
 // While no peer is connected, say why peers were refused (VA-SPEC §2.5, plan §5); the Android wallet shows the same texts.
 static string PeerNote(Dictionary<string,object> s){
  object value;var refused=s.TryGetValue("incompatiblePeers",out value)?value as Dictionary<string,object>:null;
  long consensus;long.TryParse(refused==null?"":Text(refused,"consensus"),out consensus);
  if(consensus>0){string why=Text(s,"lastIncompatibleReason");return "Peers use a different network configuration: apply the published network upgrade file (Settings → Upgrade) or update PoCol."+(why.Length==0?"":"\n"+why);}
  return "Looking for peers. Your balance may be out of date.";
 }
 // One line per fork entry an inspected upgrade file appends (`pocol inspect-upgrade`).
 static List<string> UpgradeLines(Dictionary<string,object> preview){
  var lines=new List<string>();object value;if(!preview.TryGetValue("appended",out value))return lines;var entries=value as IList;if(entries==null)return lines;
  foreach(object entry in entries){var pair=entry as IList;if(pair==null||pair.Count!=2)continue;string v=Convert.ToString(pair[0],System.Globalization.CultureInfo.InvariantCulture),h=Convert.ToString(pair[1],System.Globalization.CultureInfo.InvariantCulture);lines.Add("Consensus version "+v+" at block "+h);}
  return lines;
 }
 // The notice for a file already applied (none), or after a saved rebind or activation. Only an activation needs the coordinated release.
 static string UpgradeOutcome(string change){return change=="none"?"Already applied":change=="rebind"?"Release update: consensus rules and schedule unchanged — saved; you can connect now":"Network upgrade saved. Connect your wallet when the coordinated release is ready.";}
 void ShowNetwork(Dictionary<string,object> info){string name=Text(info,"networkName");Get<TextBlock>("NetworkName").Text="●  "+(name.Length==0?"PoCol network":name);}
 // JavaScriptSerializer's untyped nested JSON arrays can be ArrayList, not object[].
 static IEnumerable<Dictionary<string,object>> Activities(Dictionary<string,object> snapshot){
  object value;if(!snapshot.TryGetValue("activity",out value))yield break;
  var entries=value as IList;if(entries==null)yield break;
  foreach(object entry in entries){var item=entry as Dictionary<string,object>;if(item!=null)yield return item;}
 }

 TextBlock Label(string text,double size){return new TextBlock{Text=text,FontSize=size,FontWeight=size>=18?FontWeights.SemiBold:FontWeights.Normal,TextWrapping=TextWrapping.Wrap,LineHeight=size*1.5,Margin=new Thickness(0,4,0,8),Foreground=Brush(size<17?"#A1B1C3":"#F4F8FB")};}
 Window Dialog(string title,StackPanel body){var w=NewDialog(title,body);NumberSubstitution.SetSubstitution(w,NumberSubstitutionMethod.European);return w;}
 Window NewDialog(string title,StackPanel body){return new Window{Title=title,Owner=window,Icon=window.Icon,WindowStartupLocation=WindowStartupLocation.CenterOwner,Width=520,MaxHeight=Math.Max(400,SystemParameters.WorkArea.Height-80),SizeToContent=SizeToContent.Height,ResizeMode=ResizeMode.NoResize,Background=Brush("#0B1623"),Foreground=Brush("#F4F8FB"),FontFamily=new FontFamily("Segoe UI"),FontSize=14,Resources=window.Resources,UseLayoutRounding=true,Content=new ScrollViewer{VerticalScrollBarVisibility=ScrollBarVisibility.Auto,HorizontalScrollBarVisibility=ScrollBarVisibility.Disabled,Content=new Border{Padding=new Thickness(28),Child=body}}};}
 Button Btn(string title){return new Button{Content=title,Style=(Style)window.FindResource(typeof(Button)),Margin=new Thickness(0,12,0,0)};}
 void Send(){SendWindow().ShowDialog();}
 // Wallet UX-01: amounts a person reads are grouped by thousands with commas, every digit kept (the Android WalletText
 // helpers, the same rules and texts). Only the engine's canonical form is grouped; anything else is shown as it is.
 internal static string Group(string amount){
  if(amount==null)return "";
  if(!Regex.IsMatch(amount,"^(?:"+"[0-9]+(\\.[0-9]{1,18})?"+")\\z",RegexOptions.CultureInvariant))return amount;
  int dot=amount.IndexOf('.');string whole=dot<0?amount:amount.Substring(0,dot),rest=dot<0?"":amount.Substring(dot);
  var o=new StringBuilder(amount.Length+whole.Length/3);
  for(int i=0;i<whole.Length;i++){if(i>0&&(whole.Length-i)%3==0)o.Append(',');o.Append(whole[i]);}
  return o.Append(rest).ToString();
 }
 // Owner decision 5.1 (2027-01), one number format on Windows and Android (WalletText), whatever the culture: digits
 // 0-9 only; the amount box and MAX take digits without thousands separators and '.' for decimals (1234567.5); balances,
 // activity, reviews and confirmations show ',' between thousands and '.' for decimals (1,234,567.5 PCOL, Group); up to
 // 18 decimals, exact (string work only, no floating point). The box's text is the exact value the engine receives;
 // nothing typed or pasted is converted.
 internal const string U256MaxWei="115792089237316195423570985008687907853269984665640564039457584007913129639935";
 // The engine's wallet::amount refuses a longer amount text (wallet.rs), so the box refuses it first, with its own
 // correction. An amount without zeros at the start has at most 79 (60 whole digits, the point, 18 decimals).
 internal const int MaxAmountChars=80;
 // The canonical amount the engine receives for what was typed or pasted, or null when AmountProblem names a problem.
 internal static string Typed(string typed){return AmountProblem(typed)==null?Trimmed(typed):null;}
 // Only space, tab, CR and LF around it are dropped, as on Android (Trim() would also drop U+00A0 and other spaces).
 internal static string Trimmed(string s){return s.Trim(' ','\t','\r','\n');}
 // Why a typed or pasted amount is refused, or null: "empty", "comma" (any comma: "1,500" could mean 1500 or 1.5, so it
 // is never read as either), "digits" (digits other than 0-9), "decimals" (more than 18), "zero", "large" (more than the
 // largest U256 in wei), "length" (more than MaxAmountChars characters: only zeros at the start make an amount that long)
 // or "format" (other separators, spaces inside, signs, exponents, a bare point).
 internal static string AmountProblem(string typed){
  string t=typed==null?"":Trimmed(typed);
  if(t.Length==0)return "empty";
  if(t.IndexOf(',')>=0)return "comma";
  foreach(char c in t)if(char.IsDigit(c)&&(c<'0'||c>'9'))return "digits";
  if(!Regex.IsMatch(t,"^(?:"+"[0-9]+(\\.[0-9]+)?"+")\\z",RegexOptions.CultureInvariant))return "format";
  int dot=t.IndexOf('.');if(dot>=0&&t.Length-dot-1>18)return "decimals";
  string w=WeiDigits(t).TrimStart('0');
  if(w.Length==0)return "zero";
  if(w.Length>U256MaxWei.Length||(w.Length==U256MaxWei.Length&&string.CompareOrdinal(w,U256MaxWei)>0))return "large";
  return t.Length>MaxAmountChars?"length":null;
 }
 // While typing: the same problems, except none yet for an empty box, a zero (0, 0., 0.0: digits may follow) or a number
 // still waiting for its decimals (12.); Review reports those.
 internal static string TypingProblem(string typed){
  string p=AmountProblem(typed);
  if(p==null||p=="empty"||p=="zero")return null;
  return p=="format"&&Regex.IsMatch(Trimmed(typed),"^[0-9]+\\.\\z",RegexOptions.CultureInvariant)?null:p;
 }
 // The exact value in wei of an accepted amount, as decimal digits (null when refused).
 internal static string Wei(string amount){if(Typed(amount)==null)return null;string w=WeiDigits(Trimmed(amount)).TrimStart('0');return w.Length==0?"0":w;}
 static string WeiDigits(string t){int dot=t.IndexOf('.');string whole=dot<0?t:t.Substring(0,dot),frac=dot<0?"":t.Substring(dot+1);return whole+frac+new string('0',Math.Max(0,18-frac.Length));}
 // What MAX puts in the amount box for the engine's canonical amount: that amount unchanged (no grouping, in every
 // culture), so the same window's Review receives exactly it; null when it is not one the box accepts.
 internal static string FieldAmount(string amount){return amount!=null&&amount==Typed(amount)?amount:null;}
 // WPF keeps only the text before the first line break of a paste into a single-line box (its paste filter stops at CR,
 // LF, VT, FF, NEL, LS or PS), which would turn two pasted lines "1000" and "5" into 1000 silently. So a paste with a
 // line break is checked whole, as Android keeps it: the box's text with `pasted` in place of the selection. When line
 // breaks remain inside it, the paste is refused with `problem` and the box keeps its text (null). Otherwise the box gets
 // that text without what surrounds the amount (the same amount; the rule then checks it). A drop has no known position,
 // so a dropped text with a line break is refused. Without a line break: null and no problem, WPF pastes it unchanged.
 internal static readonly char[] LineBreaks={'\r','\n','\v','\f','\u0085','\u2028','\u2029'};
 internal static string Pasted(string box,int start,int length,string pasted,bool drop,out string problem){
  problem=null;
  if(pasted==null||pasted.IndexOfAny(LineBreaks)<0)return null;
  if(drop){problem=AmountProblem(pasted)??"format";return null;}
  string whole=box.Substring(0,start)+pasted+box.Substring(start+length),kept=Trimmed(whole);
  if(kept.IndexOfAny(LineBreaks)<0)return kept;
  problem=AmountProblem(whole)??"format";return null;
 }
 // The correction shown for a problem (AmountProblem), in the UI language: English or Arabic (the Android texts).
 internal static string AmountMessage(string problem,bool arabic){
  string[] m;
  switch(problem??""){
   case "empty":m=new[]{"Enter an amount.","أدخل المبلغ."};break;
   case "comma":m=new[]{"Commas are not accepted in the amount: 1,500 could mean 1500 or 1.5. Type digits only, with a point for decimals, for example 1234567.5.","لا تُقبل الفواصل في المبلغ: قد تعني 1,500 إما 1500 أو 1.5. اكتب الأرقام فقط، مع نقطة للكسور العشرية، مثل 1234567.5."};break;
   case "digits":m=new[]{"Use the digits 0123456789 only, with a point for decimals, for example 1234567.5.","استخدم الأرقام 0123456789 فقط، مع نقطة للكسور العشرية، مثل 1234567.5."};break;
   case "decimals":m=new[]{"Use at most 18 decimal places.","استخدم 18 منزلة عشرية على الأكثر."};break;
   case "zero":m=new[]{"Enter an amount greater than zero.","أدخل مبلغًا أكبر من الصفر."};break;
   case "large":m=new[]{"This amount is too large.","هذا المبلغ كبير جدًا."};break;
   case "length":m=new[]{"This amount has more than 80 characters. Remove the zeros at the start, for example 0001.5 is 1.5.","يزيد هذا المبلغ على 80 حرفًا. احذف الأصفار في بدايته، فمثلًا 0001.5 هو 1.5."};break;
   default:m=new[]{"Enter the amount in digits with a point for decimals and no thousands separators, signs or spaces, for example 1234567.5.","أدخل المبلغ بالأرقام مع نقطة للكسور العشرية ودون فواصل للآلاف أو إشارات أو مسافات، مثل 1234567.5."};break;
  }
  return m[arabic?1:0];
 }
 // The Send window's input rule under the amount, and the review's explanation of the displayed form, in the UI language.
 internal static string InputRule(bool arabic){return arabic?"اكتب الأرقام فقط، مع نقطة للكسور العشرية ودون فواصل للآلاف، مثل 1234567.5.":"Type digits only, with a point for decimals and no thousands separators, for example 1234567.5.";}
 internal static string FormatNote(bool arabic){return arabic?"في المبالغ المعروضة تفصل الفاصلة ',' بين الآلاف وتدل النقطة '.' على الكسور العشرية: 1,234,567.5 PCOL تعني 1234567.5 PCOL.":"In the amounts shown, ',' separates thousands and '.' marks decimals: 1,234,567.5 PCOL means 1234567.5 PCOL.";}
 // A MAX answer whose amount and amountWei disagree fills nothing.
 internal static string MaxInconsistent(bool arabic){return arabic?"أعطى MAX إجابة غير متسقة، لذا لم يُملأ أي شيء. أدخل المبلغ بنفسك.":"MAX gave an inconsistent answer, so nothing was filled in. Enter the amount yourself.";}
 internal static bool FullAddress(string to){return to!=null&&Regex.IsMatch(to.Trim(),"^(?:"+"0x[0-9a-fA-F]{40}"+")\\z",RegexOptions.CultureInvariant);}
 internal const string MaxLabel="MAX";
 internal const string MaxNote="MAX fills in your spendable balance less the maximum network fee, which stays reserved. You can still edit the amount; Review checks it again.";
 internal const string MaxUnavailable="Connect your wallet and enter a full 0x recipient address to use MAX.";
 internal static string MaxFilled(string fee){return "Maximum fee reserved: "+Group(fee)+" PCOL. Review checks the amount and fee again before signing.";}
 // Wallet UX-02: the open Send window, and which MAX answer may still fill it. A MAX press records the recipient, the
 // amount text, the account and the engine process; the answer fills the amount only for the latest press of the window
 // still open, when none of them changed. Closing the window, editing a field, another press, an engine restart or
 // another account make it stale.
 Window sendWindow;TextBox sendTo,sendAmount;TextBlock sendNote,sendError;Button sendMaxButton;Action sendRefresh;
 int maxSeq,maxCurrent,maxInFlight;string maxTo="",maxAmount="",maxAccount="";Process maxEngine;bool filling;
 bool EngineRunning(){return commandSink!=null||(engine!=null&&!engine.HasExited);}
 internal Window SendWindow(){
  if(sendWindow!=null){var old=sendWindow;sendWindow=null;old.Close();}
  maxCurrent=0;
  var body=new StackPanel();body.Children.Add(Label("Send PCOL",27));body.Children.Add(Label("Recipient address",13));
  var to=new TextBox{Tag="send-to"};AutomationProperties.SetName(to,"Recipient address");body.Children.Add(to);
  body.Children.Add(Label("Amount in PCOL",13));
  var row=new Grid{Margin=new Thickness(0,8,0,18)};row.ColumnDefinitions.Add(new ColumnDefinition{Width=new GridLength(1,GridUnitType.Star)});row.ColumnDefinitions.Add(new ColumnDefinition{Width=GridLength.Auto});
  // Left to right in every flow direction: the digits and '.' as typed.
  var amount=new TextBox{Tag="send-amount",Margin=new Thickness(0),FlowDirection=FlowDirection.LeftToRight};AutomationProperties.SetName(amount,"Amount in PCOL");row.Children.Add(amount);
  var max=new Button{Content=MaxLabel,Tag="send-max",Style=(Style)window.FindResource("Secondary"),Margin=new Thickness(10,0,0,0),MinWidth=76,Padding=new Thickness(16,0,16,0),VerticalAlignment=VerticalAlignment.Stretch};
  AutomationProperties.SetName(max,"MAX: fill in the largest amount you can send");Grid.SetColumn(max,1);row.Children.Add(max);body.Children.Add(row);
  // The input rule and, for what is in the box now, its correction, in the UI language (Arabic right to left).
  bool arabic=PresenceText.Arabic;var dir=arabic?FlowDirection.RightToLeft:FlowDirection.LeftToRight;
  var rule=Label(InputRule(arabic),13);rule.Tag="send-rule";rule.FlowDirection=dir;body.Children.Add(rule);
  var error=Label("",14);error.Tag="send-error";error.FlowDirection=dir;error.FontWeight=FontWeights.SemiBold;error.Foreground=Brush("#F4F8FB");error.Visibility=Visibility.Collapsed;body.Children.Add(error);
  var note=Label(MaxNote,13);note.Tag="send-note";body.Children.Add(note);
  body.Children.Add(Label("Review the recipient, amount and maximum fee before signing.",13));
  var review=Btn("Review transfer");review.Tag="send-review";body.Children.Add(review);var dialog=Dialog("Send PCOL",body);
  Action enable=()=>{max.IsEnabled=EngineRunning()&&FullAddress(to.Text);};
  // The same rule while typing and after a paste (both change the text): the correction, never a change to the text.
  to.TextChanged+=(s,e)=>{if(!filling)maxCurrent=0;enable();};amount.TextChanged+=(s,e)=>{if(!filling)maxCurrent=0;ShowAmountProblem(rule,error,TypingProblem(amount.Text));};
  // A paste (or a drop) with a line break, which WPF would cut to its first line: checked whole instead (Pasted).
  DataObject.AddPastingHandler(amount,(s,e)=>{
   var data=e.SourceDataObject;string pasted=data!=null&&data.GetDataPresent(DataFormats.UnicodeText,true)?data.GetData(DataFormats.UnicodeText,true) as string:null;
   string problem,kept=Pasted(amount.Text,amount.SelectionStart,amount.SelectionLength,pasted,e.IsDragDrop,out problem);
   if(kept==null&&problem==null)return;
   e.CancelCommand();
   if(problem!=null){ShowAmountProblem(rule,error,problem);return;}
   amount.Text=kept;amount.CaretIndex=kept.Length;
  });
  max.Click+=(s,e)=>{
   string recipient=to.Text.Trim();
   if(!EngineRunning()||!FullAddress(recipient)){note.Text=MaxUnavailable;return;}
   if(pending){note.Text="Please wait for the previous request.";return;}
   maxSeq++;int seq=maxSeq;maxTo=recipient;maxAmount=amount.Text;maxAccount=address;maxEngine=engine;
   Command(Cmd("method","max_send","to",recipient));
   if(pending){maxCurrent=seq;maxInFlight=seq;}
  };
  review.Click+=(s,e)=>{
   // One rule in every culture (owner decision 5.1): the box's text is sent as it is, or refused with the reason.
   string problem=AmountProblem(amount.Text);if(problem!=null){ShowAmountProblem(rule,error,problem);return;}
   bool before=pending;Command(Cmd("method","quote_send","to",to.Text.Trim(),"amount",Typed(amount.Text)));
   // Not sent (no engine, or a request still pending): the reason in the window too, which stays open.
   if(pending&&!before)dialog.Close();else note.Text=Get<TextBlock>("Message").Text;};
  dialog.Closed+=(s,e)=>{if(sendWindow==dialog){sendWindow=null;sendTo=null;sendAmount=null;sendNote=null;sendError=null;sendMaxButton=null;sendRefresh=null;maxCurrent=0;}};
  sendWindow=dialog;sendTo=to;sendAmount=amount;sendNote=note;sendError=error;sendMaxButton=max;sendRefresh=enable;enable();
  return dialog;
 }
 void MaxAnswer(int seq,Dictionary<string,object> d,string type){
  if(seq!=maxCurrent||sendWindow==null||!sendWindow.IsVisible)return;
  maxCurrent=0;
  if(type=="error"){sendNote.Text=Text(d,"message");return;}
  if(sendTo.Text.Trim()!=maxTo||sendAmount.Text!=maxAmount||address!=maxAccount||engine!=maxEngine||!string.Equals(Text(d,"to"),maxTo,StringComparison.OrdinalIgnoreCase))return;
  // Owner decision 5.1: the engine's canonical amount, unchanged in every culture (no grouping), and only when it is the
  // answer's exact wei: what the box shows is what Review sends.
  string field=FieldAmount(Text(d,"amount"));
  if(field==null||Wei(field)!=Text(d,"amountWei")){sendNote.Text=MaxInconsistent(PresenceText.Arabic);return;}
  filling=true;try{sendAmount.Text=field;sendAmount.CaretIndex=sendAmount.Text.Length;}finally{filling=false;}
  sendNote.Text=MaxFilled(Text(d,"maximumFee"));
 }
 // The correction for a problem under the amount (collapsed when there is none), in the UI language. The language can
 // change while Send is open (the presence prompt's language button), so the input rule and the direction of both
 // follow the current language each time too: the window never mixes two languages or directions.
 static void ShowAmountProblem(TextBlock rule,TextBlock error,string problem){
  bool arabic=PresenceText.Arabic;var dir=arabic?FlowDirection.RightToLeft:FlowDirection.LeftToRight;
  rule.Text=InputRule(arabic);rule.FlowDirection=dir;error.FlowDirection=dir;
  if(problem==null){error.Text="";error.Visibility=Visibility.Collapsed;return;}
  error.Text=AmountMessage(problem,arabic);error.Visibility=Visibility.Visible;
 }
 // Owner decision 5.1: the review's explanation of ',' and '.', in the UI language (Arabic right to left).
 TextBlock FormatLabel(){var t=Label(FormatNote(PresenceText.Arabic),13);t.Tag="review-format";t.FlowDirection=PresenceText.Arabic?FlowDirection.RightToLeft:FlowDirection.LeftToRight;return t;}
 // Activity rows: the engine's transaction kinds (a registration by replacement is a "registration").
 static string KindLabel(string kind){return kind=="registration"?"Mining registration":kind=="rejoin"?"Mining rejoin · exit":kind=="reactivation"?"Mining reactivation":kind=="topup"?"Bond top-up":"Sent PCOL";}
 static IEnumerable<string> Strings(Dictionary<string,object> d,string key){object v;if(!d.TryGetValue(key,out v)||!(v is IEnumerable)||v is string)yield break;foreach(object item in (IEnumerable)v)if(item is string)yield return (string)item;}
 static Dictionary<string,object> Child(Dictionary<string,object> d,string key){object v;return d.TryGetValue(key,out v)?v as Dictionary<string,object>:null;}
 // The mining card's lines (Android WalletText.minedText and seatText): blocks and bond; on the v3 network the bond an
 // accruing record still earns from its mining rewards (no deadline), the reactivation clock (V3-09), and the full set.
 static string MinedText(Dictionary<string,object> s){
  string text="Accepted blocks this session: "+Text(s,"blocksMined")+"\nRegistration bond: "+Group(Text(s,"bond"))+" PCOL";
  if(Text(s,"bondRemaining").Length>0)text+="\nBond held: "+Group(Text(s,"bondHeld"))+" PCOL · still to earn from mining: "+Group(Text(s,"bondRemaining"))+" PCOL";
  var react=Child(s,"reactivation");
  // The next allowed height only while it is still ahead: the engine leaves allowedFrom out once it has passed.
  if(react!=null&&Text(react,"lastAt").Length>0)text+="\nLast reactivation: block "+Text(react,"lastAt")+(Text(react,"allowedFrom").Length>0?" · next one allowed from block "+Text(react,"allowedFrom"):"");
  string seats=SeatText(s);if(seats.Length>0)text+="\n"+seats;
  return text;
 }
 // FN-2b C4, the full set (v3 network: every seat taken). The rejoin step "full": this account is out of the active set while
 // the set is full (replaced by a newcomer, or exited), so it cannot reactivate and waits for its bond refund. Otherwise,
 // for an identity without a record, whether a registration replaces an inactive member (seatsFull, removableSeats,
 // registerReplaces). Empty when nothing applies.
 static string SeatText(Dictionary<string,object> s){
  var step=Child(s,"rejoin");
  if(step!=null&&Text(step,"step")=="full")return "Replaced or exited while every seat is taken: wait for the bond refund at block "+Text(step,"refundAt")+", then register again.";
  if(!Flag(s,"seatsFull")||Flag(s,"registered"))return "";
  return Flag(s,"registerReplaces")?"All seats are taken: a registration replaces an inactive member ("+Text(s,"removableSeats")+" can be replaced now). That member's bond is refunded and it may return."
   :"All seats are taken and every member mined or joined recently, so none can be replaced yet. Try again later.";
 }
 // FN-2b C4: what a registration by replacement states (the quote's replacing.victim, steps and note); empty otherwise.
 static List<string> ReplaceLines(Dictionary<string,object> q){
  var lines=new List<string>();var replacing=Child(q,"replacing");if(replacing==null)return lines;
  lines.Add("Registration by replacement of "+Text(replacing,"victim"));
  int i=1;foreach(string step in Strings(q,"steps")){lines.Add(i+". "+step);i++;}
  if(Text(q,"note").Length>0)lines.Add(Text(q,"note"));
  return lines;
 }
 void Review(Dictionary<string,object> q){string kind=Text(q,"kind");if(kind=="rejoin"||kind=="reactivation"){ReviewRejoin(q);return;}bool confirmed=false;ReviewWindow(q,()=>confirmed=true).ShowDialog();if(!confirmed)Command(Cmd("method","cancel"));}
 // The transfer, registration and top-up review (built apart from Review so the UI tests can open it without a modal
 // loop): every amount grouped (Wallet UX-01); only the explicit Confirm & sign sends confirm.
 internal Window ReviewWindow(Dictionary<string,object> q,Action confirmed){string kind=Text(q,"kind");var body=new StackPanel();bool reg=kind=="registration",top=kind=="topup";var replace=reg?ReplaceLines(q):new List<string>();body.Children.Add(Label(reg?(replace.Count>0?"Review registration by replacement":"Review registration"):top?"Review bond top-up":"Review transfer",26));
  foreach(string line in replace)body.Children.Add(Label(line,14));body.Children.Add(Label("Network "+Text(q,"chainId"),13));body.Children.Add(Label("To",13));body.Children.Add(new TextBox{Text=Text(q,"to"),IsReadOnly=true,FontSize=13});body.Children.Add(Label((reg?"Bond now: ":top?"Top-up: ":"Amount: ")+Group(Text(q,"amount"))+" PCOL",19));
  if(reg&&Flag(q,"probation"))body.Children.Add(Label("The rest of the "+Group(Text(q,"bondTarget"))+" PCOL bond is earned from your mining rewards. You can top it up any time.",13));
  if(top)body.Children.Add(Label("Bond held now: "+Group(Text(q,"bondHeld"))+" of "+Group(Text(q,"bondTarget"))+" PCOL. If rewards fill part of it first, the extra top-up returns to you.",13));
  if(top&&Text(q,"note").Length>0)body.Children.Add(Label(Text(q,"note"),13));body.Children.Add(Label("Maximum fee: "+Group(Text(q,"maximumFee"))+" PCOL",14));body.Children.Add(Label("Maximum total: "+Group(Text(q,"maximumTotal"))+" PCOL",17));body.Children.Add(FormatLabel());body.Children.Add(Label("Review expires in 60 seconds. Actual fees can be lower.",13));var button=Btn("Confirm & sign");button.Tag="review-confirm";body.Children.Add(button);var dialog=Dialog("Review transaction",body);button.Click+=(s,e)=>{confirmed();Command(Cmd("method","confirm","quote_id",Text(q,"quoteId")));dialog.Close();};return dialog;}
 void ReviewRejoin(Dictionary<string,object> q){var body=new StackPanel();body.Children.Add(Label(Text(q,"kind")=="rejoin"?"Review mining rejoin":"Review mining reactivation",26));body.Children.Add(Label("Network "+Text(q,"chainId"),13));body.Children.Add(Label("Registry",13));body.Children.Add(new TextBox{Text=Text(q,"to"),IsReadOnly=true,FontSize=13});
  object steps;if(q.TryGetValue("steps",out steps)&&steps is IEnumerable&&!(steps is string)){int i=1;foreach(object step in (IEnumerable)steps){if(step is string){body.Children.Add(Label(i+". "+(string)step,14));i++;}}}
  body.Children.Add(Label("Transactions signed by this wallet: up to "+Text(q,"transactions"),14));body.Children.Add(Label("Amount: 0 PCOL · the bond stays locked",17));body.Children.Add(Label("Maximum fees: "+Group(Text(q,"maximumFee"))+" PCOL",17));body.Children.Add(FormatLabel());body.Children.Add(Label("Review expires in 60 seconds. Actual fees can be lower.",13));
  var button=Btn("Confirm & start rejoin");body.Children.Add(button);var dialog=Dialog("Review mining rejoin",body);bool confirmed=false;button.Click+=(s,e)=>{confirmed=true;Command(Cmd("method","confirm","quote_id",Text(q,"quoteId")));dialog.Close();};dialog.ShowDialog();if(!confirmed)Command(Cmd("method","cancel"));}
 void Receive(){var body=new StackPanel();body.Children.Add(Label("Receive PCOL",27));body.Children.Add(Label("Use this address on the same PoCol network only.",14));body.Children.Add(new TextBox{Text=address,IsReadOnly=true,FontSize=14,TextWrapping=TextWrapping.Wrap});var copy=Btn("Copy public address");copy.Click+=(s,e)=>Copy();body.Children.Add(copy);Dialog("Receive PCOL",body).ShowDialog();}
 void Copy(){try{Clipboard.SetText(address);Message("Public address copied.");}catch(Exception e){Message(e.Message);}}
 async void Import(){if(networkActionPending){Message("Finish the network upgrade first.");return;}if(engine!=null&&!engine.HasExited){Message("Disconnect the wallet before importing a network.");return;}var pick=new OpenFileDialog{Filter="PoCol network (*.json)|*.json",CheckFileExists=true};if(pick.ShowDialog(window)!=true)return;try{await Run("import"+HomeArgs()+" --network \""+pick.FileName+"\"");Message("Network imported.");Start();}catch(Exception e){Message(e.Message);}}
 async void Upgrade(){
  if(networkActionPending){Message("Finish the current network upgrade first.");return;}
  if(engine!=null&&!engine.HasExited){Message("Disconnect the wallet before upgrading its network.");return;}
  if(!File.Exists(Path.Combine(home,"network.pocol.json"))){Message("Import a network before upgrading it.");return;}
  var pick=new OpenFileDialog{Title="Select the shared network upgrade file",Filter="PoCol network (*.json)|*.json",CheckFileExists=true};if(pick.ShowDialog(window)!=true)return;
  string incoming=null;networkActionPending=true;Get<Button>("Connect").IsEnabled=false;
  try{
   // Inspect and apply the same bounded public-file snapshot shown for confirmation.
   incoming=Path.GetTempFileName();
   using(var source=File.OpenRead(pick.FileName))using(var target=File.Open(incoming,FileMode.Truncate,FileAccess.Write,FileShare.None)){
    var buffer=new byte[8192];int count,total=0;while((count=source.Read(buffer,0,buffer.Length))!=0){total+=count;if(total>1048576)throw new InvalidOperationException("Network file exceeds 1 MiB.");target.Write(buffer,0,count);}target.Flush(true);
   }
   string networkArg=" --network \""+incoming+"\"";
   // A read-only dry run against this home: none, a rebind to a new release of the same rules, or appended fork entries.
   var preview=json.Deserialize<Dictionary<string,object>>(await Run("inspect-upgrade"+HomeArgs()+networkArg));
   string change=Text(preview,"change");if(change=="none"){Message(UpgradeOutcome(change));return;}
   var body=new StackPanel();body.Children.Add(Label(change=="rebind"?"Release update":"Upgrade existing network",26));
   string name=Text(preview,"networkName");body.Children.Add(Label(name.Length==0?"PoCol network":name,19));
   body.Children.Add(Label("Chain ID: "+Text(preview,"chainId"),14));foreach(string line in UpgradeLines(preview))body.Children.Add(Label(line,18));
   body.Children.Add(Label("Genesis hash",13));body.Children.Add(new TextBox{Text=Text(preview,"genesisHash"),IsReadOnly=true,FontSize=12,TextWrapping=TextWrapping.Wrap});
   body.Children.Add(Label(change=="rebind"?"This release runs the same consensus rules and fork schedule. Saving the new file changes no rule. Your account, encrypted key and stored chain stay in the same Windows profile.":"Use the shared upgrade file supplied for this network. The node checks it against your existing network and stored blocks. Your account, encrypted key and stored chain stay in the same Windows profile.",14));
   bool confirmed=false;var confirm=Btn("Confirm network upgrade");body.Children.Add(confirm);var cancel=Btn("Cancel");body.Children.Add(cancel);var dialog=Dialog("Review network upgrade",body);
   confirm.Click+=(s,e)=>{confirmed=true;dialog.Close();};cancel.Click+=(s,e)=>dialog.Close();dialog.ShowDialog();if(!confirmed)return;
   var result=json.Deserialize<Dictionary<string,object>>(await Run("upgrade"+HomeArgs()+networkArg));ShowNetwork(result);
   Message(UpgradeOutcome(change));
  }catch(Exception e){Message(e.Message);}
  finally{if(incoming!=null)try{File.Delete(incoming);}catch(IOException){}catch(UnauthorizedAccessException){}networkActionPending=false;Get<Button>("Connect").IsEnabled=true;}
 }
 // Key backup (CRY-02): pocol export-key / inspect-key-backup / import-key, the format of the Android wallet
 // (pocold keyfile::backup). The passphrase goes to pocol.exe as UTF-8 on stdin, never on the command line. It never
 // becomes a .NET string: PasswordBox.SecurePassword is copied out of unmanaged memory into a char[] and encoded into a
 // byte[], and every copy is zeroed after use. Best effort: the PasswordBox and the input method keep their own copies.
 const string BackupInfo="Back up your key to an encrypted file. Anyone with the file and its passphrase controls your PCOL. Without a backup, a lost device, a reset or an uninstall loses the account for good.";
 const string BackupPassphrase="Choose a passphrase of at least 12 characters that is not a repeated pattern, a sequence or a common password. It is never stored: if you forget it, the backup cannot be opened.";
 const string BackupStore="Keep the file and the passphrase in different places. Never share either one, and never send them to anyone who asks.";
 const string BackupSaved="Encrypted key backup saved. Keep it and its passphrase apart.";
 const string RestoreReplace="Restoring replaces the account this wallet uses now. Its key file is kept in the wallet folder, but move its funds first if you have no backup of it.";
 const string RestoreMining="Stop mining on any other device that uses the restored key: two devices mining with one key can lose the bond.";
 const string KeyDisconnect="Disconnect the wallet before backing up or restoring its key.";
 const string PassphraseMismatch="The passphrases differ. Nothing was saved.";
 static string Restored(bool changed,string account){return changed?"Key restored. This wallet now uses account "+account+".":"This backup holds the account this wallet already uses.";}
 bool keyActionPending;
 static byte[] Utf8(System.Security.SecureString secret){
  IntPtr raw=IntPtr.Zero;char[] chars=new char[secret.Length];
  try{
   raw=System.Runtime.InteropServices.Marshal.SecureStringToGlobalAllocUnicode(secret);
   for(int i=0;i<chars.Length;i++)chars[i]=(char)System.Runtime.InteropServices.Marshal.ReadInt16(raw,2*i);
   return new UTF8Encoding(false,true).GetBytes(chars);
  }finally{Array.Clear(chars,0,chars.Length);if(raw!=IntPtr.Zero)System.Runtime.InteropServices.Marshal.ZeroFreeGlobalAllocUnicode(raw);}
 }
 // The box's passphrase as UTF-8; an unpaired surrogate throws ArgumentException (EncoderFallbackException).
 static byte[] Passphrase(PasswordBox box){using(System.Security.SecureString s=box.SecurePassword)return Utf8(s);}
 static bool Same(byte[] a,byte[] b){if(a.Length!=b.Length)return false;int d=0;for(int i=0;i<a.Length;i++)d|=a[i]^b[i];return d==0;}
 static void Wipe(byte[] b){if(b!=null)Array.Clear(b,0,b.Length);}
 // `times` stdin lines of the passphrase, each ended by a line feed.
 static byte[] Lines(byte[] pass,int times){var lines=new byte[(pass.Length+1)*times];for(int t=0;t<times;t++){Buffer.BlockCopy(pass,0,lines,t*(pass.Length+1),pass.Length);lines[t*(pass.Length+1)+pass.Length]=(byte)'\n';}return lines;}
 [System.Runtime.InteropServices.DllImport("user32.dll")] static extern bool SetWindowDisplayAffinity(IntPtr window,uint affinity);
 // The counterpart of Android's FLAG_SECURE: Windows 10 2004 and later leave the window out of screenshots and screen
 // recordings (WDA_EXCLUDEFROMCAPTURE); older versions show it black instead (WDA_MONITOR).
 static void Protect(Window dialog){dialog.SourceInitialized+=(s,e)=>{try{IntPtr h=new System.Windows.Interop.WindowInteropHelper(dialog).Handle;if(!SetWindowDisplayAffinity(h,0x11))SetWindowDisplayAffinity(h,0x01);}catch(Exception){}};}
 async Task<string> RunWithInput(string args,byte[] input){
  var p=new Process { StartInfo=Info(args) };
  try{
   p.Start();Task<string> stdout=p.StandardOutput.ReadToEndAsync(),stderr=p.StandardError.ReadToEndAsync();
   // pocol.exe can exit before it reads stdin (an existing --out file, a locked home). The pipe is closed then, and
   // pocol's own message on stderr is the error to show, not "The pipe has been ended".
   try{p.StandardInput.BaseStream.Write(input,0,input.Length);p.StandardInput.BaseStream.Flush();}catch(IOException){}
   try{p.StandardInput.Close();}catch(IOException){}
   await Task.Run(()=>p.WaitForExit());string output=await stdout,error=(await stderr).Trim();
   if(p.ExitCode!=0)throw new Exception(error.Length>0?error:"pocol.exe exited with code "+p.ExitCode);
   return output;
  }finally{p.Dispose();}
 }
 bool KeyActionAllowed(){if(engine!=null&&!engine.HasExited){Message(KeyDisconnect);return false;}if(keyActionPending||networkActionPending){Message("Finish the current action first.");return false;}return true;}
 async void BackupKey(){
  if(!KeyActionAllowed())return;
  var body=new StackPanel();body.Children.Add(Label("Back up your key",26));body.Children.Add(Label(BackupInfo,14));body.Children.Add(Label(BackupPassphrase,13));body.Children.Add(Label(BackupStore,13));
  body.Children.Add(Label("Backup passphrase",13));var first=new PasswordBox();body.Children.Add(first);body.Children.Add(Label("Repeat the passphrase",13));var second=new PasswordBox();body.Children.Add(second);
  var ok=Btn("Encrypt backup");body.Children.Add(ok);var dialog=Dialog("Back up your key",body);Protect(dialog);byte[] passphrase=null;
  ok.Click+=(s,e)=>{
   byte[] a=null,b=null;
   try{a=Passphrase(first);b=Passphrase(second);}catch(ArgumentException){Wipe(a);Wipe(b);Message("This passphrase cannot be used; choose another one.");return;}
   if(!Same(a,b)){Wipe(a);Wipe(b);Message(PassphraseMismatch);return;}
   Wipe(b);Wipe(passphrase);passphrase=a;dialog.Close();
  };
  dialog.ShowDialog();first.Clear();second.Clear();if(passphrase==null)return;
  byte[] input=null;
  try{
   var save=new SaveFileDialog{Title="Save the encrypted key backup",Filter="PoCol key backup (*.pocol-backup)|*.pocol-backup",FileName="pocol-key-"+(address.Length>=10?address.Substring(0,10):"wallet")+".pocol-backup",OverwritePrompt=false};
   if(save.ShowDialog(window)!=true)return;
   keyActionPending=true;Get<Button>("Connect").IsEnabled=false;Message("Encrypting your key backup…");
   input=Lines(passphrase,2);
   await RunWithInput("export-key"+HomeArgs()+" --out \""+save.FileName+"\"",input);Message(BackupSaved);
  }
  catch(Exception e){Message(e.Message);}
  finally{Wipe(passphrase);Wipe(input);keyActionPending=false;Get<Button>("Connect").IsEnabled=true;}
 }
 async void RestoreKey(){
  if(!KeyActionAllowed())return;
  var pick=new OpenFileDialog{Title="Select an encrypted key backup",Filter="PoCol key backup (*.pocol-backup)|*.pocol-backup|All files (*.*)|*.*",CheckFileExists=true};if(pick.ShowDialog(window)!=true)return;
  var body=new StackPanel();body.Children.Add(Label("Restore key from backup",26));body.Children.Add(Label("Enter the passphrase chosen when this backup was made.",14));
  body.Children.Add(Label("Backup passphrase",13));var box=new PasswordBox();body.Children.Add(box);var open=Btn("Open backup");body.Children.Add(open);var dialog=Dialog("Restore key from backup",body);Protect(dialog);byte[] passphrase=null;
  open.Click+=(s,e)=>{
   byte[] p=null;
   try{p=Passphrase(box);}catch(ArgumentException){Message("This passphrase cannot be used.");return;}
   if(p.Length==0){Wipe(p);return;}
   Wipe(passphrase);passphrase=p;dialog.Close();
  };
  dialog.ShowDialog();box.Clear();if(passphrase==null)return;
  string backup=" --backup \""+pick.FileName+"\"";
  byte[] input=Lines(passphrase,1);
  keyActionPending=true;Get<Button>("Connect").IsEnabled=false;Message("Opening backup…");
  try{
   var preview=json.Deserialize<Dictionary<string,object>>(await RunWithInput("inspect-key-backup"+HomeArgs()+backup,input));
   string current=Text(preview,"current"),replace="";
   if(Flag(preview,"replaces")){
    var review=new StackPanel();review.Children.Add(Label("Replace this wallet's account?",26));
    review.Children.Add(Label("Current account",13));review.Children.Add(new TextBox{Text=current,IsReadOnly=true,FontSize=13,FontFamily=new FontFamily("Consolas")});
    review.Children.Add(Label("Restored account",13));review.Children.Add(new TextBox{Text=Text(preview,"address"),IsReadOnly=true,FontSize=13,FontFamily=new FontFamily("Consolas")});
    review.Children.Add(Label(RestoreReplace,13));review.Children.Add(Label(RestoreMining,13));
    bool confirmed=false;var confirm=Btn("Replace account");review.Children.Add(confirm);var cancel=Btn("Cancel");review.Children.Add(cancel);var reviewDialog=Dialog("Replace this wallet's account?",review);Protect(reviewDialog);
    confirm.Click+=(s,e)=>{confirmed=true;reviewDialog.Close();};cancel.Click+=(s,e)=>reviewDialog.Close();reviewDialog.ShowDialog();
    if(!confirmed){Message("Restore cancelled. Nothing changed.");return;}
    // The address the user confirmed (0x and 40 hex digits from pocol itself) is the only value put on the command line.
    if(current.Length!=42||!current.StartsWith("0x")){Message("Unexpected current account.");return;}
    replace=" --replace "+current;
   }
   var result=json.Deserialize<Dictionary<string,object>>(await RunWithInput("import-key"+HomeArgs()+backup+replace,input));
   address=Text(result,"address");Get<TextBox>("Address").Text=address;Get<TextBlock>("ShortAddress").Text=address.Length==42?address.Substring(0,8)+"…"+address.Substring(36):address;
   Message(Restored(Flag(result,"changed"),address));
  }catch(Exception e){Message(e.Message);}
  finally{Wipe(passphrase);Wipe(input);keyActionPending=false;Get<Button>("Connect").IsEnabled=true;}
 }
 [STAThread] static void Main(string[] args){var app=new Application();var wallet=new Wallet();if(args.Length==2&&args[0]=="--preview"){wallet.window.Show();wallet.window.UpdateLayout();wallet.Get<TextBlock>("Message").Text="Design preview · no account balance or live connection";wallet.window.UpdateLayout();var bitmap=new RenderTargetBitmap((int)wallet.window.ActualWidth,(int)wallet.window.ActualHeight,96,96,PixelFormats.Pbgra32);bitmap.Render(wallet.window);var encoder=new PngBitmapEncoder();encoder.Frames.Add(BitmapFrame.Create(bitmap));using(var file=File.Create(args[1]))encoder.Save(file);wallet.window.Close();return;}wallet.window.Loaded+=(s,e)=>wallet.Initialize();app.Run(wallet.window);}
}
