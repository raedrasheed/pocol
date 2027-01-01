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

// Wallet UX-01 and UX-02 on the actual WPF window (run from WalletUiTests): grouped amounts with every digit, strict
// pasted input, and the Send window's MAX: the max_send command, which answer may fill the amount (the latest press of
// the open window, unchanged recipient, amount, account and engine), and Review sending the canonical amount for the
// explicit confirmation. No engine is launched: commands go to the wallet's test sink and answers through Response.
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
 static Dictionary<string,object> MaxReply(string to,string amount){return D("type","max_send","to",to,"amount",amount,"amountWei","0","maximumFee","0.0000577775625","balance","1234567.123456789012345678","basisHeight",120);}
 static List<FrameworkElement> All(object root){var o=new List<FrameworkElement>();var d=root as DependencyObject;if(d==null)return o;foreach(object c in LogicalTreeHelper.GetChildren(d)){var fe=c as FrameworkElement;if(fe!=null){o.Add(fe);o.AddRange(All(fe));}}return o;}
 static T Tagged<T>(object root,string tag) where T:FrameworkElement{foreach(var e in All(root)){var t=e as T;if(t!=null&&Equals(t.Tag,tag))return t;}return null;}
 static bool Shows(object root,string text){foreach(var e in All(root)){var t=e as TextBlock;if(t!=null&&t.Text==text)return true;}return false;}
 static void Click(Button b){Check(b!=null,"missing button");b.RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Primitives.ButtonBase.ClickEvent));Pump();}
 static string Last{get{return sent.Count==0?"":sent[sent.Count-1];}}
 static void Shot(FrameworkElement content,string path){
  if(path==null)return;content.UpdateLayout();
  var bmp=new RenderTargetBitmap((int)Math.Ceiling(content.ActualWidth),(int)Math.Ceiling(content.ActualHeight),96,96,PixelFormats.Pbgra32);bmp.Render(content);
  var png=new PngBitmapEncoder();png.Frames.Add(BitmapFrame.Create(bmp));using(var f=File.Create(path))png.Save(f);
  Console.WriteLine("screenshot "+Path.GetFileName(path)+" "+bmp.PixelWidth+"x"+bmp.PixelHeight);
 }
 static void Amounts(){
  string[][] grouped={new[]{"0","0"},new[]{"999","999"},new[]{"1000","1,000"},new[]{"12500.6987765896","12,500.6987765896"},
   new[]{"1000000.123456789012345678","1,000,000.123456789012345678"},new[]{"0.000000000000000001","0.000000000000000001"},new[]{"100.100000000000000000","100.100000000000000000"},
   new[]{"115792089237316195423570985008687907853269984665640564039457.584007913129639935","115,792,089,237,316,195,423,570,985,008,687,907,853,269,984,665,640,564,039,457.584007913129639935"}};
  foreach(var g in grouped){Check(Wallet.Group(g[0])==g[1],"grouped "+g[0]+": "+Wallet.Group(g[0]));Check(Wallet.Typed(g[1])==g[0]&&Wallet.Typed(g[0])==g[0],"round trip "+g[1]);}
  foreach(string other in new[]{"—","","1e5","-1","1.0000000000000000001","١٢٣","1\n"})Check(Wallet.Group(other)==other,"not an amount: "+other);
  Check(Wallet.Group(null)=="","null");
  Check(Wallet.Typed("  1,000.5 ")=="1000.5"&&Wallet.Typed("12,345,678")=="12345678","grouped input");
  foreach(string bad in new[]{"1,00","1.000,5","0,001","1,0000","10,00,000","1 000","1'000","+1","-1",".5","1.","1,000.","1e3","0x10","1,000.1234567890123456789","1.2.3",",100","100,","1,,000","١٢٣","","1000\n5"})
   Check(Wallet.Typed(bad)==null,"accepted "+bad);
  Check(Wallet.Typed(null)==null,"null input");
  Check(Wallet.Typed("1000.5",true)=="1000.5"&&Wallet.Typed("1,500",true)==null&&Wallet.Typed("1,000.5",true)==null&&Wallet.Typed("1,500",false)=="1500","a comma-decimal culture takes no comma");
  // UX-02: what MAX writes into the box passes the same window's Review unchanged, in both kinds of culture.
  foreach(string x in new[]{"999","1000","12500.5","1234566.123456789012345678","0.000000000000000001","115792089237316195423570985008687907853269984665640564039457.584007913129639935"})
   foreach(bool cd in new[]{false,true})Check(Wallet.Typed(Wallet.MaxField(x,cd),cd)==x,"MAX fill "+x+" (commaDecimal "+cd+"): "+Wallet.MaxField(x,cd));
  Check(Wallet.MaxField("1234566.5",false)=="1,234,566.5"&&Wallet.MaxField("1234566.5",true)=="1234566.5","MAX fill form");
  // The same trimming as Android: only space, tab, CR and LF around the amount; other whitespace is refused.
  Check(Wallet.Typed(" 1000.5\t")=="1000.5"&&Wallet.Typed("\r\n1,000\n")=="1000","ASCII whitespace around an amount");
  foreach(string bad in new[]{"\u00a01000.5","1000.5\u00a0","\u20071,000","\u000b1000","1000\f","\u00001000","\u30001000"})
   Check(Wallet.Typed(bad)==null,"accepted whitespace U+"+((int)bad[0]).ToString("X4")+"/U+"+((int)bad[bad.Length-1]).ToString("X4"));
  Check(Wallet.MaxFilled("1234.5")=="Maximum fee reserved: 1,234.5 PCOL. Review checks the amount and fee again before signing.","max filled");
  Check(Wallet.FullAddress(R1)&&!Wallet.FullAddress("0x123")&&!Wallet.FullAddress("0x"+Repeat("g",40))&&!Wallet.FullAddress(R1+"\n0")&&!Wallet.FullAddress(null),"address");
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
  Check(amount.Text=="1,234,566.123456789012345678","MAX did not fill the amount: "+amount.Text);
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
  // UX-01 input: an ambiguous grouping is refused in the window; a grouped amount goes canonical to Review.
  n=sent.Count;amount2.Text="1,00";Pump();Click(review2);
  Check(sent.Count==n&&send2.IsVisible&&note2.Text==Wallet.AmountFormat,"an ambiguous amount was not refused");
  amount2.Text="1,000.5";Pump();Click(review2);
  Check(sent.Count==n+1&&Last=="{\"method\":\"quote_send\",\"to\":\""+R2+"\",\"amount\":\"1000.5\"}"&&!send2.IsVisible,"Review command: "+Last);
  Set("pending",false);
  // Wallet UX-02 review (2027-01): where the culture writes decimals with a comma, Review takes no comma, so MAX fills the
  // canonical digits there and Review sends them unchanged (it was grouped, and refused by the same window).
  var culture=System.Threading.Thread.CurrentThread.CurrentCulture;
  try{
   System.Threading.Thread.CurrentThread.CurrentCulture=new System.Globalization.CultureInfo("de-DE");
   var send3=w.SendWindow();send3.Show();Pump();
   var to3=Tagged<TextBox>(send3,"send-to");var amount3=Tagged<TextBox>(send3,"send-amount");var max3=Tagged<Button>(send3,"send-max");var review3=Tagged<Button>(send3,"send-review");
   to3.Text=R2;Pump();Click(max3);Response(MaxReply(R2,"1234566.123456789012345678"));
   Check(amount3.Text=="1234566.123456789012345678","MAX in a comma-decimal culture: "+amount3.Text);
   n=sent.Count;Click(review3);
   Check(sent.Count==n+1&&Last=="{\"method\":\"quote_send\",\"to\":\""+R2+"\",\"amount\":\"1234566.123456789012345678\"}"&&!send3.IsVisible,"Review after MAX in a comma-decimal culture: "+Last);
   Set("pending",false);
  }finally{System.Threading.Thread.CurrentThread.CurrentCulture=culture;}
  // The review shows every amount grouped and waits for the explicit confirmation.
  var q=D("type","quote","quoteId","0xq1","kind","transfer","to",R2,"from",Me,"amount","1000.5","maximumFee","0.0000577775625","maximumTotal","1000.5000577775625","chainId",31337,"expiresInSeconds",60);
  bool confirmed=false;var rv=w.ReviewWindow(q,()=>confirmed=true);rv.Show();Pump();
  foreach(string shown in new[]{"Amount: 1,000.5 PCOL","Maximum fee: 0.0000577775625 PCOL","Maximum total: 1,000.5000577775625 PCOL"})Check(Shows(rv,shown),"review does not show "+shown);
  var confirm=Tagged<Button>(rv,"review-confirm");Check(confirm!=null&&(string)confirm.Content=="Confirm & sign"&&!confirmed,"the explicit confirmation");
  foreach(string c in sent)Check(!c.Contains("\"confirm\""),"confirmed without the user");
  Shot((FrameworkElement)rv.Content,shots==null?null:Path.Combine(shots,"wallet-ux-review.png"));
  rv.Close();Pump();
  w.commandSink=null;Set("pending",false);
  Console.WriteLine("ok   wallet UX: grouped amounts (balance, activity, mining card, review), strict pasted amounts, MAX beside the amount (max_send, the reserved fee, stale answers dropped), Review canonical and explicitly confirmed");
 }
}
