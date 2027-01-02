using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Threading;

// Wallet UX-01 and UX-02 on the actual WPF window (run from WalletUiTests): grouped amounts with every digit, the one
// input rule of owner decision 5.1 (2027-01: digits and '.' in the box and from MAX in every culture, a comma refused
// with the correction, never converted), and the Send window's MAX: the max_send command, which answer may fill the
// amount (the latest press of the open window, unchanged recipient, amount, account and engine; the answer's exact wei),
// and Review sending exactly the box for the explicit confirmation, in English, Arabic, German and French, right to
// left, and with the language changed before the answer. No engine is launched: commands go to the wallet's test sink
// and answers through Response.
internal static class WalletUxTests {
 const BindingFlags Private=BindingFlags.Instance|BindingFlags.NonPublic;
 static readonly JavaScriptSerializer Json=new JavaScriptSerializer();
 static Wallet w; static Window window; static readonly List<string> sent=new List<string>();
 const string Me="0x1111111111111111111111111111111111111111",Other="0x2222222222222222222222222222222222222222";
 static readonly string R1="0x"+Repeat("ab",20),R2="0x"+Repeat("cd",20);
 static string Repeat(string s,int n){var b=new System.Text.StringBuilder();for(int i=0;i<n;i++)b.Append(s);return b.ToString();}
 static void Check(bool c,string m){if(!c)throw new Exception("wallet UX: "+m);}
 static void Set(string n,object v){typeof(Wallet).GetField(n,Private).SetValue(w,v);}
 static T Get<T>(string n){return (T)typeof(Wallet).GetField(n,Private).GetValue(w);}
 static object Call(string n,params object[] a){return typeof(Wallet).GetMethod(n,Private).Invoke(w,a);}
 static void Pump(){window.Dispatcher.Invoke(new Action(()=>{}),DispatcherPriority.Background);}
 static void Response(object v){Call("Response",Json.Serialize(v));Pump();}
 static Dictionary<string,object> D(params object[] kv){var d=new Dictionary<string,object>();for(int i=0;i<kv.Length;i+=2)d[(string)kv[i]]=kv[i+1];return d;}
 static Dictionary<string,object> Status(string address){
  return D("type","status","address",address,"balance","1234567.123456789012345678","height",120,"chainId",31337,"peers",3,"appMode","miner","miningEnabled",false,"miningEligible",false,
   "miningState","","blocksMined",4,"bond","1000","bondHeld","1000.5","bondRemaining","12500.6987765896","lifetime",D("continuous",true),
   "activity",new object[]{D("hash","0x"+Repeat("12",32),"kind","transfer","amount","12500.6987765896","state","Pending")});
 }
 static Dictionary<string,object> MaxReply(string to,string amount){return D("type","max_send","to",to,"amount",amount,"amountWei",WeiOf(amount),"maximumFee","0.0000577775625","balance","1234567.123456789012345678","basisHeight",120);}
 // The exact wei of a canonical PCOL amount, computed here apart from the wallet's own helpers (string work, no float).
 internal static string WeiOf(string coins){int dot=coins.IndexOf('.');string whole=dot<0?coins:coins.Substring(0,dot),frac=dot<0?"":coins.Substring(dot+1);string w=(whole+frac.PadRight(18,'0')).TrimStart('0');return w.Length==0?"0":w;}
 // A transfer quote for `amount`: the maximum fee 0.0000577775625 and their exact sum (both in wei, then back).
 static Dictionary<string,object> QuoteReply(string to,string amount,string total){return D("type","quote","quoteId","0xq1","kind","transfer","to",to,"from",Me,"amount",amount,"maximumFee","0.0000577775625","maximumTotal",total,"chainId",31337,"expiresInSeconds",60);}
 static List<FrameworkElement> All(object root){var o=new List<FrameworkElement>();var d=root as DependencyObject;if(d==null)return o;foreach(object c in LogicalTreeHelper.GetChildren(d)){var fe=c as FrameworkElement;if(fe!=null){o.Add(fe);o.AddRange(All(fe));}}return o;}
 static T Tagged<T>(object root,string tag) where T:FrameworkElement{foreach(var e in All(root)){var t=e as T;if(t!=null&&Equals(t.Tag,tag))return t;}return null;}
 static bool Shows(object root,string text){foreach(var e in All(root)){var t=e as TextBlock;if(t!=null&&t.Text==text)return true;}return false;}
 static void Click(Button b){Check(b!=null,"missing button");b.RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Primitives.ButtonBase.ClickEvent));Pump();}
 static string Last{get{return sent.Count==0?"":sent[sent.Count-1];}}
 static void Shot(FrameworkElement content,string path){Shot(content,path,96);}
 // Rendered from the WPF visual tree (RenderTargetBitmap), at `dpi` (144: a 150 % display scale), and said so.
 static void Shot(FrameworkElement content,string path,double dpi){
  if(path==null)return;content.UpdateLayout();
  var bmp=new RenderTargetBitmap((int)Math.Ceiling(content.ActualWidth*dpi/96),(int)Math.Ceiling(content.ActualHeight*dpi/96),dpi,dpi,PixelFormats.Pbgra32);bmp.Render(content);
  var png=new PngBitmapEncoder();png.Frames.Add(BitmapFrame.Create(bmp));using(var f=File.Create(path))png.Save(f);
  Console.WriteLine("screenshot "+Path.GetFileName(path)+" "+bmp.PixelWidth+"x"+bmp.PixelHeight+" rendered from the WPF visual tree at "+dpi+" dpi");
 }
 static void Amounts(){
  // Wallet UX-01: grouping for display keeps every digit (no float, rounding, truncation or exponent).
  string[][] grouped={new[]{"0","0"},new[]{"999","999"},new[]{"1000","1,000"},new[]{"12500.6987765896","12,500.6987765896"},
   new[]{"1000000.123456789012345678","1,000,000.123456789012345678"},new[]{"0.000000000000000001","0.000000000000000001"},new[]{"100.100000000000000000","100.100000000000000000"},
   new[]{"115792089237316195423570985008687907853269984665640564039457.584007913129639935","115,792,089,237,316,195,423,570,985,008,687,907,853,269,984,665,640,564,039,457.584007913129639935"}};
  foreach(var g in grouped)Check(Wallet.Group(g[0])==g[1],"grouped "+g[0]+": "+Wallet.Group(g[0]));
  foreach(string other in new[]{"—","","1e5","-1","1.0000000000000000001","١٢٣","1\n"})Check(Wallet.Group(other)==other,"not an amount: "+other);
  Check(Wallet.Group(null)=="","null");
  // Owner decision 5.1 (2027-01): the box takes only digits with '.' for decimals, in every culture; this replaces the
  // earlier rule that also took the strict comma-grouped form ("1,000.5" read as 1000.5) outside comma-decimal
  // cultures, since "1,500" can mean 1500 or 1.5. A grouped value is refused, never converted.
  foreach(var g in grouped){Check(Wallet.Typed(g[0])==(g[0]=="0"?null:g[0]),"canonical "+g[0]);if(g[1].Contains(","))Check(Wallet.Typed(g[1])==null,"a grouped amount was converted: "+g[1]);}
  string big="115792089237316195423570985008687907853269984665640564039457.584007913129639935";
  // {typed or pasted, the problem (null: accepted), the exact wei when accepted}: the Android host test's vectors.
  string[][] rule={
   new[]{"1234567.5",null,"1234567500000000000000000"},new[]{"0.000000000000000001",null,"1"},new[]{"1",null,"1000000000000000000"},
   new[]{"0.123456789012345678",null,"123456789012345678"},new[]{"007",null,"7000000000000000000"},new[]{" 1000.5\t",null,"1000500000000000000000"},
   new[]{"\r\n1000\n",null,"1000000000000000000000"},new[]{big,null,Wallet.U256MaxWei},
   new[]{"1,500","comma",null},new[]{"1,000.5","comma",null},new[]{"1.000,5","comma",null},new[]{"0,001","comma",null},new[]{"1,00","comma",null},new[]{",100","comma",null},new[]{"100,","comma",null},new[]{"1,234,567.5","comma",null},
   new[]{"١٢٣","digits",null},new[]{"١٢٣٫٥","digits",null},new[]{"۱۲۳","digits",null},new[]{"１２３","digits",null},
   new[]{"1٫5","format",null},new[]{"1 000","format",null},new[]{"1'000","format",null},new[]{"+1","format",null},new[]{"-1","format",null},new[]{".5","format",null},new[]{"1.","format",null},
   new[]{"1e3","format",null},new[]{"0x10","format",null},new[]{"1.2.3","format",null},new[]{"\u00a01000.5","format",null},new[]{"1000.5\u00a0","format",null},new[]{"\u20071000","format",null},
   new[]{"\u000b1000","format",null},new[]{"1000\f","format",null},new[]{"\u00001000","format",null},new[]{"\u30001000","format",null},new[]{"1000\n5","format",null},new[]{"NaN","format",null},
   new[]{"1.1234567890123456789","decimals",null},new[]{"0.0000000000000000001","decimals",null},
   new[]{"0","zero",null},new[]{"0.0","zero",null},new[]{"000","zero",null},new[]{"0.000000000000000000","zero",null},
   new[]{"","empty",null},new[]{"   ","empty",null},
   new[]{"115792089237316195423570985008687907853269984665640564039457.584007913129639936","large",null},new[]{"1"+new string('0',60),"large",null},new[]{new string('9',10000),"large",null},
   // The engine's wallet::amount refuses text longer than 80 characters (wallet.rs), and only zeros at the start make an
   // amount that long: refused here too, with its own correction, before anything is sent. 80 characters are accepted.
   new[]{new string('0',79)+"1",null,"1000000000000000000"},new[]{"0"+big,null,Wallet.U256MaxWei},
   new[]{new string('0',80)+"1","length",null},new[]{"00"+big,"length",null},new[]{new string('0',81),"zero",null}};
  var culture=System.Threading.Thread.CurrentThread.CurrentCulture;
  try{
   foreach(string c in new[]{"en-US","de-DE","fr-FR","ar-SA","ar-EG","fa-IR","hi-IN"}){
    System.Threading.Thread.CurrentThread.CurrentCulture=new System.Globalization.CultureInfo(c);
    foreach(var r in rule){
     string why=Wallet.AmountProblem(r[0]);Check(why==r[1],c+": "+r[0]+" -> "+(why??"accepted")+", not "+(r[1]??"accepted"));
     if(r[1]==null)Check(Wallet.Typed(r[0])==Wallet.Trimmed(r[0])&&Wallet.Wei(r[0])==r[2]&&WeiOf(Wallet.Typed(r[0]))==r[2],c+": wei of "+r[0]+": "+Wallet.Wei(r[0]));
     else Check(Wallet.Typed(r[0])==null&&Wallet.Wei(r[0])==null,"refused but read: "+r[0]);
    }
    // MAX: the engine's canonical amount goes into the box unchanged, and that is what Review reads, with its exact wei.
    foreach(string x in new[]{"999","1000","12500.5","1234566.123456789012345678","0.000000000000000001",big})
     Check(Wallet.FieldAmount(x)==x&&Wallet.Typed(Wallet.FieldAmount(x))==x&&Wallet.Wei(x)==WeiOf(x),c+": MAX fill "+x);
   }
  }finally{System.Threading.Thread.CurrentThread.CurrentCulture=culture;}
  Check(Wallet.AmountProblem(null)=="empty"&&Wallet.Typed(null)==null&&Wallet.Wei(null)==null,"null");
  foreach(string bad in new[]{"1,000"," 1","1.","0","1e3",null})Check(Wallet.FieldAmount(bad)==null,"MAX would fill "+bad);
  foreach(string wait in new[]{"","0","0.","0.0","12.","12"})Check(Wallet.TypingProblem(wait)==null,"typing "+wait);
  Check(Wallet.TypingProblem("1,")=="comma"&&Wallet.TypingProblem("1a")=="format"&&Wallet.TypingProblem("٥")=="digits"&&Wallet.TypingProblem("1.0000000000000000001")=="decimals","typing problems");
  // The corrections and the review's explanation, in English and Arabic.
  var seen=new HashSet<string>();
  foreach(string pr in new[]{"empty","comma","digits","decimals","zero","large","length","format"})foreach(bool ar in new[]{false,true}){
   string m=Wallet.AmountMessage(pr,ar);Check(seen.Add(m),"repeated message "+m);
   bool arabic=false;foreach(char ch in m)if(ch>='\u0600'&&ch<='\u06ff')arabic=true;Check(arabic==ar,"not in the UI language: "+m);
  }
  foreach(bool ar in new[]{false,true}){
   Check(Wallet.AmountMessage("comma",ar).Contains("1,500")&&Wallet.AmountMessage("comma",ar).Contains("1234567.5"),"comma correction");
   Check(Wallet.FormatNote(ar).Contains("1,234,567.5 PCOL")&&Wallet.FormatNote(ar).Contains("1234567.5 PCOL")&&Wallet.FormatNote(ar).Contains("','")&&Wallet.FormatNote(ar).Contains("'.'"),"format note");
   Check(Wallet.InputRule(ar).Contains("1234567.5")&&!Wallet.InputRule(ar).Contains("1,"),"input rule");
   Check(Wallet.AmountMessage("length",ar).Contains("80")&&Wallet.AmountMessage("length",ar).Contains("0001.5"),"length correction");
  }
  Check(Wallet.TypingProblem(new string('0',80)+"1")=="length"&&Wallet.MaxAmountChars==80,"the engine's length limit");
  // A paste with a line break (WPF's single-line box would keep only its first line): {box, selection start, selection
  // length, pasted, the text the box then holds (null: unchanged), the correction (null: none)}. Without a line break
  // WPF pastes the text unchanged and the rule checks it while typing (null, null).
  string[][] pastes={
   new[]{"","0","0","1000\r\n5",null,"format"},new[]{"","0","0","1000\n5",null,"format"},new[]{"","0","0","1,000\n5",null,"comma"},
   new[]{"99","0","2","\u000b1000",null,"format"},new[]{"","0","0","1000\u2028",null,"format"},new[]{"12","2","0","\n3",null,"format"},
   new[]{"","0","0","\r\n1000\n","1000",null},new[]{"12","2","0","3\r\n","123",null},new[]{"5","0","1","0.5\n","0.5",null},
   new[]{"1","1","0"," 2\n","1 2",null},new[]{"","0","0","\r\n","",null},
   new[]{"","0","0","1000",null,null},new[]{"","0","0","1,234,566.5",null,null},new[]{"7","1","0","",null,null}};
  foreach(var x in pastes){
   string problem,kept=Wallet.Pasted(x[0],int.Parse(x[1]),int.Parse(x[2]),x[3],false,out problem);
   Check(kept==x[4]&&problem==x[5],"paste "+x[3].Replace("\r","\\r").Replace("\n","\\n")+" into '"+x[0]+"': "+(kept??"unchanged")+" / "+(problem??"no correction"));
  }
  string dropped;Check(Wallet.Pasted("",0,0,"1000\r\n5",true,out dropped)==null&&dropped=="format","a dropped text with a line break");
  Check(Wallet.Pasted("",0,0,"1000",true,out dropped)==null&&dropped==null,"a dropped line");
  Check(Wallet.MaxFilled("1234.5")=="Maximum fee reserved: 1,234.5 PCOL. Review checks the amount and fee again before signing.","max filled");
  Check(Wallet.FullAddress(R1)&&!Wallet.FullAddress("0x123")&&!Wallet.FullAddress("0x"+Repeat("g",40))&&!Wallet.FullAddress(R1+"\n0")&&!Wallet.FullAddress(null),"address");
 }
 static void Culture(string tag){
  PresenceText.Lang=tag=="ar"?"ar":"en";
  var c=new System.Globalization.CultureInfo(tag=="ar"?"ar-SA":tag=="de"?"de-DE":tag=="fr"?"fr-FR":"en-US");
  System.Threading.Thread.CurrentThread.CurrentCulture=c;System.Threading.Thread.CurrentThread.CurrentUICulture=c;
 }
 // Owner decision 5.1 on the real window, for each culture (the UI language and the culture together; the wallet reads
 // neither for an amount): a pasted or typed comma refused with the correction in the UI language, the text unchanged
 // and nothing sent; MAX fills the engine's canonical amount, the answer's exact wei, which Review sends unchanged; the
 // review shows it grouped with the explanation of ',' and '.' (Arabic right to left, the amount box left to right).
 // Screenshots wallet-ux-max-field-<tag> and wallet-ux-review-<tag>, in Arabic and German also narrow (360 px) and at
 // 144 dpi (150 % scale), and the Arabic window forced right to left.
 static void NumberFormat(string shots){
  var culture=System.Threading.Thread.CurrentThread.CurrentCulture;var ui=System.Threading.Thread.CurrentThread.CurrentUICulture;string lang=PresenceText.Lang;
  string big="1234566.123456789012345678",bigWei="1234566123456789012345678",total="1234566.123514566574845678";
  Func<string,string> at=name=>shots==null?null:Path.Combine(shots,name+".png");
  try{
   foreach(string tag in new[]{"en","ar","de","fr"}){
    Culture(tag);bool ar=tag=="ar";
    var send=w.SendWindow();send.Show();Pump();
    var to=Tagged<TextBox>(send,"send-to");var amount=Tagged<TextBox>(send,"send-amount");var max=Tagged<Button>(send,"send-max");var note=Tagged<TextBlock>(send,"send-note");
    var error=Tagged<TextBlock>(send,"send-error");var rule=Tagged<TextBlock>(send,"send-rule");var review=Tagged<Button>(send,"send-review");
    Check(error!=null&&rule!=null&&rule.Text==Wallet.InputRule(ar)&&rule.FlowDirection==(ar?FlowDirection.RightToLeft:FlowDirection.LeftToRight),tag+": the input rule");
    Check(amount.FlowDirection==FlowDirection.LeftToRight&&NumberSubstitution.GetSubstitution(amount)==NumberSubstitutionMethod.European,tag+": the amount box direction and digits");
    // Pasted: refused with the correction, the text as pasted, nothing sent.
    int n=sent.Count;bool pasted=false;
    try{Clipboard.SetText("1,234,566.5");amount.Text="";amount.Focus();amount.Paste();Pump();pasted=amount.Text.Length>0;}catch(Exception){}
    // A runner without a clipboard: the same edit a paste makes (the selection replaced at once), said in the output.
    if(!pasted){Console.WriteLine("note wallet UX "+tag+": the clipboard is unavailable here; the pasted text is inserted as one edit instead");amount.SelectAll();amount.SelectedText="1,234,566.5";Pump();}
    Check(amount.Text=="1,234,566.5"&&error.Text==Wallet.AmountMessage("comma",ar)&&error.Visibility==Visibility.Visible&&error.FlowDirection==(ar?FlowDirection.RightToLeft:FlowDirection.LeftToRight),tag+": a pasted grouped amount: "+amount.Text+" / "+error.Text);
    Click(review);Check(sent.Count==n&&send.IsVisible&&amount.Text=="1,234,566.5",tag+": a grouped amount reached Review");
    // Two lines pasted ("1000", "5"): WPF's single-line box would keep only "1000", a different amount, silently. The
    // whole paste is refused with the correction instead, and the box keeps what it held. A line with its line breaks
    // around it is the amount itself.
    foreach(var lines in new[]{new[]{"1000\r\n5","format"},new[]{"\r\n1000\n",null}}){
     amount.Text="7";amount.SelectAll();Pump();
     bool viaClipboard=false;
     try{Clipboard.SetText(lines[0]);amount.Focus();amount.SelectAll();amount.Paste();Pump();viaClipboard=true;}catch(Exception){}
     if(!viaClipboard){
      // A runner without a clipboard: the paste event WPF raises with the pasted data, on the real box; what WPF would do
      // with a paste that is not cancelled is not reached here, said in the output.
      Console.WriteLine("note wallet UX "+tag+": the clipboard is unavailable here; the paste event is raised on the box instead");
      var paste=new DataObjectPastingEventArgs(new DataObject(DataFormats.UnicodeText,lines[0]),false,DataFormats.UnicodeText);
      amount.RaiseEvent(paste);Pump();Check(paste.CommandCancelled,tag+": a paste with a line break was not checked whole");
     }
     string shown=lines[1]==null?"1000":"7";
     Check(amount.Text==shown&&(lines[1]==null?error.Visibility==Visibility.Collapsed:error.Text==Wallet.AmountMessage(lines[1],ar)&&error.Visibility==Visibility.Visible),tag+": pasted "+lines[0].Replace("\r","\\r").Replace("\n","\\n")+": '"+amount.Text+"' / "+error.Text);
     if(lines[1]!=null)Check(amount.Text!="1000"&&sent.Count==n,tag+": two pasted lines became 1000");
    }
    // Typed, key by key: the same rule.
    amount.Text="";foreach(char c in "1500,5")amount.AppendText(c.ToString());Pump();
    Check(error.Text==Wallet.AmountMessage("comma",ar),tag+": a typed comma: "+error.Text);
    amount.Text="١٢٣";Pump();Check(error.Text==Wallet.AmountMessage("digits",ar)&&amount.Text=="١٢٣",tag+": other digits");
    // Longer than the engine takes (81 characters, 1 PCOL after 80 zeros): the correction, and Review sends nothing.
    amount.Text=new string('0',80)+"1";Pump();n=sent.Count;Click(review);
    Check(error.Text==Wallet.AmountMessage("length",ar)&&sent.Count==n&&send.IsVisible,tag+": 81 characters: "+error.Text);
    amount.Text="";to.Text=R2;Pump();Check(error.Visibility==Visibility.Collapsed,tag+": a correction for an empty box");
    // MAX: the canonical amount, the answer's exact wei.
    n=sent.Count;Click(max);Check(sent.Count==n+1&&Last=="{\"method\":\"max_send\",\"to\":\""+R2+"\"}",tag+": MAX command "+Last);
    Response(MaxReply(R2,big));
    Check(amount.Text==big&&WeiOf(amount.Text)==bigWei&&Wallet.Wei(amount.Text)==bigWei&&note.Text==Wallet.MaxFilled("0.0000577775625")&&!Get<bool>("pending"),tag+": MAX filled "+amount.Text);
    Shot((FrameworkElement)send.Content,at("wallet-ux-max-field-"+tag));
    if(ar||tag=="de"){
     // Another window width and a 150 % scale.
     double width=send.Width;send.Width=360;Pump();Shot((FrameworkElement)send.Content,at("wallet-ux-max-field-"+tag+"-narrow"));send.Width=width;Pump();
     Shot((FrameworkElement)send.Content,at("wallet-ux-max-field-"+tag+"-150"),144);
    }
    if(ar){
     // Right to left forced on the whole window: the amount still reads left to right, unchanged.
     send.FlowDirection=FlowDirection.RightToLeft;Pump();
     Check(amount.FlowDirection==FlowDirection.LeftToRight&&amount.Text==big,"RTL: the amount box");
     Shot((FrameworkElement)send.Content,at("wallet-ux-max-field-ar-rtl"));send.FlowDirection=FlowDirection.LeftToRight;Pump();
    }
    // Review sends exactly the box; the review shows it grouped, with the fee, the total and the explanation.
    n=sent.Count;Click(review);
    Check(sent.Count==n+1&&Last=="{\"method\":\"quote_send\",\"to\":\""+R2+"\",\"amount\":\""+big+"\"}"&&!send.IsVisible,tag+": Review command "+Last);
    Set("pending",false);
    bool confirmed=false;var rv=w.ReviewWindow(QuoteReply(R2,big,total),()=>confirmed=true);rv.Show();Pump();
    Check(WeiOf(total)=="1234566123514566574845678","the fixture total");
    foreach(string shown in new[]{"Amount: 1,234,566.123456789012345678 PCOL","Maximum fee: 0.0000577775625 PCOL","Maximum total: 1,234,566.123514566574845678 PCOL"})Check(Shows(rv,shown),tag+": the review does not show "+shown);
    var format=Tagged<TextBlock>(rv,"review-format");
    Check(format!=null&&format.Text==Wallet.FormatNote(ar)&&format.FlowDirection==(ar?FlowDirection.RightToLeft:FlowDirection.LeftToRight)&&!confirmed,tag+": the review's explanation");
    foreach(string c in sent)Check(!c.Contains("\"confirm\""),tag+": confirmed without the user");
    Shot((FrameworkElement)rv.Content,at("wallet-ux-review-"+tag));
    if(ar||tag=="de"){double width=rv.Width;rv.Width=360;Pump();Shot((FrameworkElement)rv.Content,at("wallet-ux-review-"+tag+"-narrow"));rv.Width=width;Pump();Shot((FrameworkElement)rv.Content,at("wallet-ux-review-"+tag+"-150"),144);}
    rv.Close();Pump();
   }
   // The culture changes between the MAX press and its answer: the box still gets the canonical amount and Review sends
   // it unchanged (English to Arabic, then Arabic to German).
   foreach(var change in new[]{new[]{"en","ar"},new[]{"ar","de"}}){
    Culture(change[0]);
    var send=w.SendWindow();send.Show();Pump();
    var to=Tagged<TextBox>(send,"send-to");var amount=Tagged<TextBox>(send,"send-amount");var max=Tagged<Button>(send,"send-max");var review=Tagged<Button>(send,"send-review");
    var rule=Tagged<TextBlock>(send,"send-rule");bool now=change[1]=="ar";var dir=now?FlowDirection.RightToLeft:FlowDirection.LeftToRight;
    to.Text=R2;Pump();Click(max);Culture(change[1]);Response(MaxReply(R2,"0.000000000000000001"));
    Check(amount.Text=="0.000000000000000001",change[0]+" to "+change[1]+": MAX filled "+amount.Text);
    Check(rule.Text==Wallet.InputRule(now)&&rule.FlowDirection==dir,change[0]+" to "+change[1]+": the input rule after the fill: "+rule.Text+" "+rule.FlowDirection);
    int n=sent.Count;Click(review);
    Check(sent.Count==n+1&&Last=="{\"method\":\"quote_send\",\"to\":\""+R2+"\",\"amount\":\"0.000000000000000001\"}"&&WeiOf("0.000000000000000001")=="1",change[0]+" to "+change[1]+": Review "+Last);
    Set("pending",false);
   }
   // The language changes while Send is open (the presence prompt has its own language button), then a comma is typed:
   // the correction, the input rule and the direction of both are in the new language, never mixed with the old one.
   foreach(var change in new[]{new[]{"en","ar"},new[]{"ar","en"}}){
    Culture(change[0]);bool now=change[1]=="ar";var dir=now?FlowDirection.RightToLeft:FlowDirection.LeftToRight;
    var send=w.SendWindow();send.Show();Pump();
    var amount=Tagged<TextBox>(send,"send-amount");var error=Tagged<TextBlock>(send,"send-error");var rule=Tagged<TextBlock>(send,"send-rule");
    Check(rule.Text==Wallet.InputRule(!now),change[0]+": the input rule when opened");
    Culture(change[1]);amount.Text="";foreach(char c in "1,5")amount.AppendText(c.ToString());Pump();
    Check(error.Text==Wallet.AmountMessage("comma",now)&&error.Visibility==Visibility.Visible&&error.FlowDirection==dir,change[0]+" to "+change[1]+": the correction "+error.Text+" "+error.FlowDirection);
    Check(rule.Text==Wallet.InputRule(now)&&rule.FlowDirection==dir,change[0]+" to "+change[1]+": the input rule "+rule.Text+" "+rule.FlowDirection);
    send.Close();Pump();
   }
  }finally{System.Threading.Thread.CurrentThread.CurrentCulture=culture;System.Threading.Thread.CurrentThread.CurrentUICulture=ui;PresenceText.Lang=lang;}
 }
 internal static void Run(object wallet,Window main,string shots){
  w=(Wallet)wallet;window=main;
  Amounts();
  sent.Clear();w.commandSink=c=>sent.Add(c);Set("pending",false);
  window.Show();Pump();
  // UX-01 on the screens: balance, activity, mining card.
  Response(Status(Me));
  Check(((TextBlock)window.FindName("Balance")).Text=="1,234,567.123456789012345678","balance: "+((TextBlock)window.FindName("Balance")).Text);
  string mined=((TextBlock)window.FindName("Mined")).Text;
  Check(mined.Contains("Registration bond: 1,000 PCOL")&&mined.Contains("Bond held: 1,000.5 PCOL · still to earn from mining: 12,500.6987765896 PCOL"),"mining card: "+mined);
  Call("Page","Wallet");Pump();Shot((FrameworkElement)window.Content,shots==null?null:Path.Combine(shots,"wallet-ux-balance.png"));
  Call("Page","Activity");Pump();
  Check(Shows(window.FindName("ActivityList"),"12,500.6987765896 PCOL"),"activity amount not grouped");
  Shot((FrameworkElement)window.Content,shots==null?null:Path.Combine(shots,"wallet-ux-activity.png"));
  Call("Page","Wallet");Pump();
  // UX-02: the Send window, MAX beside the amount.
  var send=w.SendWindow();send.Show();Pump();
  var to=Tagged<TextBox>(send,"send-to");var amount=Tagged<TextBox>(send,"send-amount");var max=Tagged<Button>(send,"send-max");var note=Tagged<TextBlock>(send,"send-note");var review=Tagged<Button>(send,"send-review");
  Check(to!=null&&amount!=null&&max!=null&&note!=null&&review!=null,"Send window controls");
  Check((string)max.Content=="MAX"&&note.Text==Wallet.MaxNote,"MAX and its explanation");
  Check(!max.IsEnabled,"MAX enabled without a recipient");
  send.UpdateLayout();
  Point a0=amount.TranslatePoint(new Point(0,0),send),m0=max.TranslatePoint(new Point(0,0),send);
  Check(m0.X>=a0.X+amount.ActualWidth&&Math.Abs((m0.Y+max.ActualHeight/2)-(a0.Y+amount.ActualHeight/2))<=2&&max.ActualHeight>=amount.ActualHeight-1,"MAX is not directly beside the amount: "+m0+" "+a0);
  to.Text="0x123";Pump();Check(!max.IsEnabled,"MAX enabled for a partial address");
  to.Text=R1;Pump();Check(max.IsEnabled,"MAX disabled for a full address");
  int n=sent.Count;Click(max);
  Check(sent.Count==n+1&&Last=="{\"method\":\"max_send\",\"to\":\""+R1+"\"}","MAX command: "+Last);
  Response(MaxReply(R1,"1234566.123456789012345678"));
  // Owner decision 5.1 (2027-01) changed this check: the canonical amount, the answer's exact wei, in every culture (the
  // earlier test expected the grouped "1,234,566.123456789012345678" in the box).
  Check(amount.Text=="1234566.123456789012345678"&&WeiOf(amount.Text)=="1234566123456789012345678","MAX did not fill the canonical amount: "+amount.Text);
  Check(note.Text==Wallet.MaxFilled("0.0000577775625")&&!Get<bool>("pending"),"the reserved fee: "+note.Text);
  Shot((FrameworkElement)send.Content,shots==null?null:Path.Combine(shots,"wallet-ux-send-max.png"));
  amount.Text="10";Pump();Check(amount.Text=="10","not editable after MAX");
  // The recipient changed while MAX was in flight.
  Click(max);to.Text=R2;Pump();Response(MaxReply(R1,"5"));
  Check(amount.Text=="10"&&!Get<bool>("pending"),"a MAX answer for another recipient filled the amount");
  // The amount edited while in flight.
  Click(max);amount.Text="11";Pump();Response(MaxReply(R2,"5"));
  Check(amount.Text=="11","a MAX answer overwrote a manual edit");
  // A second MAX while one is in flight is not sent (one request at a time: the answer stays the latest press's).
  n=sent.Count;Click(max);Click(max);
  Check(sent.Count==n+1&&note.Text=="Please wait for the previous request.","a second MAX in flight: "+note.Text);
  Response(MaxReply(R2,"7"));Check(amount.Text=="7","the MAX answer: "+amount.Text);
  // An answer whose amount and amountWei disagree fills nothing and says so.
  Click(max);var odd=MaxReply(R2,"9");odd["amountWei"]="9";Response(odd);
  Check(amount.Text=="7"&&note.Text==Wallet.MaxInconsistent(PresenceText.Arabic),"an inconsistent MAX answer: "+amount.Text+" / "+note.Text);
  // Insufficient funds: the engine's reason in the window.
  Click(max);Response(D("type","error","message","Not enough PCOL to send: the maximum network fee (0.0000577775625 PCOL) uses all of the spendable balance (0.00005 PCOL)"));
  Check(note.Text.StartsWith("Not enough PCOL to send")&&amount.Text=="7"&&!Get<bool>("pending"),"insufficient funds: "+note.Text);
  // Another account (a status between the press and the answer): dropped.
  Click(max);Response(Status(Other));Response(MaxReply(R2,"9"));
  Check(amount.Text=="7","a MAX answer for another account filled the amount");
  Response(Status(Me));
  // Another engine session: dropped.
  Click(max);Set("engine",new Process());Response(MaxReply(R2,"9"));Set("engine",null);
  Check(amount.Text=="7"&&!Get<bool>("pending"),"a MAX answer from another engine session filled the amount");
  // No engine: MAX disabled.
  // (the enable check runs on a recipient change and when the engine starts or exits: sendRefresh)
  w.commandSink=null;Get<Action>("sendRefresh")();Pump();Check(!max.IsEnabled,"MAX enabled without the engine");
  w.commandSink=c=>sent.Add(c);Get<Action>("sendRefresh")();Pump();Check(max.IsEnabled,"MAX after reconnecting");
  // Closed, then reopened: the old window's answer never reaches the new one.
  Click(max);send.Close();Pump();
  var send2=w.SendWindow();send2.Show();Pump();
  var to2=Tagged<TextBox>(send2,"send-to");var amount2=Tagged<TextBox>(send2,"send-amount");var note2=Tagged<TextBlock>(send2,"send-note");var review2=Tagged<Button>(send2,"send-review");
  to2.Text=R2;Pump();Response(MaxReply(R2,"9"));
  Check(amount2.Text==""&&!Get<bool>("pending"),"a closed window's MAX answer filled the new one: "+amount2.Text);
  // Input (owner decision 5.1, 2027-01): a comma is refused with the correction, never converted; before the decision a
  // strictly grouped "1,000.5" was read as 1000.5 (the earlier test sent it), now it is refused too.
  var error2=Tagged<TextBlock>(send2,"send-error");Check(error2!=null,"no correction view");
  n=sent.Count;
  foreach(string comma in new[]{"1,00","1,000.5"}){
   amount2.Text=comma;Pump();Click(review2);
   Check(sent.Count==n&&send2.IsVisible&&amount2.Text==comma&&error2.Text==Wallet.AmountMessage("comma",PresenceText.Arabic)&&error2.Visibility==Visibility.Visible,"a comma amount was not refused: "+comma);
  }
  amount2.Text="1000.5";Pump();Check(error2.Visibility==Visibility.Collapsed,"a correction stayed for a valid amount");
  Click(review2);
  Check(sent.Count==n+1&&Last=="{\"method\":\"quote_send\",\"to\":\""+R2+"\",\"amount\":\"1000.5\"}"&&!send2.IsVisible,"Review command: "+Last);
  Set("pending",false);
  // Owner decision 5.1 (2027-01): the same amounts in English, Arabic, German and French, right to left, a language change
  // before the answer, two window widths and a 150 % scale (this replaces the comma-decimal culture check of the review).
  NumberFormat(shots);
  // The review shows every amount grouped and waits for the explicit confirmation.
  var q=D("type","quote","quoteId","0xq1","kind","transfer","to",R2,"from",Me,"amount","1000.5","maximumFee","0.0000577775625","maximumTotal","1000.5000577775625","chainId",31337,"expiresInSeconds",60);
  bool confirmed=false;var rv=w.ReviewWindow(q,()=>confirmed=true);rv.Show();Pump();
  foreach(string shown in new[]{"Amount: 1,000.5 PCOL","Maximum fee: 0.0000577775625 PCOL","Maximum total: 1,000.5000577775625 PCOL"})Check(Shows(rv,shown),"review does not show "+shown);
  var confirm=Tagged<Button>(rv,"review-confirm");Check(confirm!=null&&(string)confirm.Content=="Confirm & sign"&&!confirmed,"the explicit confirmation");
  foreach(string c in sent)Check(!c.Contains("\"confirm\""),"confirmed without the user");
  Shot((FrameworkElement)rv.Content,shots==null?null:Path.Combine(shots,"wallet-ux-review.png"));
  rv.Close();Pump();
  Check(NumberSubstitution.GetSubstitution(window)==NumberSubstitutionMethod.European&&NumberSubstitution.GetSubstitution(rv)==NumberSubstitutionMethod.European,"digits 0-9 in every window");
  w.commandSink=null;Set("pending",false);
  Console.WriteLine("ok   wallet UX: grouped amounts (balance, activity, mining card, review), strict pasted amounts, MAX beside the amount (max_send, the reserved fee, stale answers dropped), Review canonical and explicitly confirmed");
 }
}
