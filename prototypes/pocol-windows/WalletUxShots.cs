using System;
using System.Collections.Generic;
using System.IO;
using System.Reflection;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Threading;

// Wallet UX before/after evidence (screenshots only; WalletUiTests holds the assertions): the same screens of whichever
// Wallet.cs this is compiled with (the pull request's base, or this commit), driven only through members both have
// (Response, Page, Send and the test command sink), so the two sets compare directly. No engine is launched, no key is
// made and nothing is sent: commands go to the sink.
internal static class WalletUxShots {
 const BindingFlags Private=BindingFlags.Instance|BindingFlags.NonPublic;
 static object w; static Window window; static string dir,prefix;
 static Dictionary<string,object> D(params object[] kv){var d=new Dictionary<string,object>();for(int i=0;i<kv.Length;i+=2)d[(string)kv[i]]=kv[i+1];return d;}
 static void Call(string n,params object[] a){typeof(Wallet).GetMethod(n,Private).Invoke(w,a);}
 static void Pump(){window.Dispatcher.Invoke(new Action(()=>{}),DispatcherPriority.Background);}
 static void Shot(FrameworkElement e,string name){
  e.UpdateLayout();
  var bmp=new RenderTargetBitmap((int)Math.Ceiling(e.ActualWidth),(int)Math.Ceiling(e.ActualHeight),96,96,PixelFormats.Pbgra32);bmp.Render(e);
  var png=new PngBitmapEncoder();png.Frames.Add(BitmapFrame.Create(bmp));
  using(var f=File.Create(Path.Combine(dir,prefix+"-"+name+".png")))png.Save(f);
  Console.WriteLine("screenshot "+prefix+"-"+name+".png "+bmp.PixelWidth+"x"+bmp.PixelHeight);
 }
 static T First<T>(DependencyObject root) where T:class{
  foreach(object c in LogicalTreeHelper.GetChildren(root)){var t=c as T;if(t!=null)return t;var d=c as DependencyObject;if(d!=null){var f=First<T>(d);if(f!=null)return f;}}
  return null;
 }
 /// Runs `open`, which shows a modal window titled `title`, and screenshots that window from inside its modal loop (after
 /// typing `type` into its first text box), then closes it. Bounded: about 10 s.
 static void Modal(Action open,string title,string type,string name){
  bool shot=false;int tries=0;var timer=new DispatcherTimer{Interval=TimeSpan.FromMilliseconds(400)};
  timer.Tick+=(s,e)=>{
   tries++;
   foreach(Window x in Application.Current.Windows){
    if(x==window||x.Title!=title||!x.IsVisible)continue;
    timer.Stop();if(type!=null){var box=First<TextBox>(x);if(box!=null)box.Text=type;}
    Shot((FrameworkElement)x.Content,name);shot=true;x.Close();return;
   }
   if(tries>25){timer.Stop();foreach(Window x in Application.Current.Windows)if(x!=window)x.Close();}
  };
  timer.Start();open();timer.Stop();
  if(!shot)throw new Exception("no "+title+" window to screenshot");
 }
 [STAThread] static int Main(string[] args){
  try{
   dir=args[0];prefix=args[1];Directory.CreateDirectory(dir);
   var app=new Application{ShutdownMode=ShutdownMode.OnExplicitShutdown};
   w=Activator.CreateInstance(typeof(Wallet),true);window=(Window)typeof(Wallet).GetField("window",Private).GetValue(w);
   typeof(Wallet).GetField("commandSink",Private).SetValue(w,new Action<string>(c=>{}));
   var json=new JavaScriptSerializer();
   string to="0xabababababababababababababababababababab",me="0x1111111111111111111111111111111111111111";
   var activity=new object[]{D("hash","0x"+new string('1',64),"kind","transfer","amount","12500.6987765896","state","Pending")};
   string status=json.Serialize(D("type","status","address",me,"balance","1234567.123456789012345678","height",120,"chainId",31337,"peers",3,"appMode","miner","miningEnabled",false,
    "miningEligible",false,"miningState","","blocksMined",4,"bond","1000","bondHeld","1000.5","bondRemaining","12500.6987765896","lifetime",D("continuous",true),"activity",activity));
   window.Show();Call("Response",status);Pump();
   Call("Page","Wallet");Pump();Shot((FrameworkElement)window.Content,"balance");
   Call("Page","Activity");Pump();Shot((FrameworkElement)window.Content,"activity");
   Call("Page","Mining");Pump();Shot((FrameworkElement)window.Content,"mining");
   Call("Page","Wallet");Pump();
   Modal(()=>Call("Send"),"Send PCOL",to,"send-open");
   string quote=json.Serialize(D("type","quote","quoteId","0xq1","kind","transfer","to",to,"from",me,"amount","1000.5","maximumFee","0.0000577775625","maximumTotal","1000.5000577775625","chainId",31337,"expiresInSeconds",60));
   Modal(()=>Call("Response",quote),"Review transaction",null,"review");
   window.Close();app.Shutdown();
   Console.WriteLine("SHOTS "+prefix+" taken");return 0;
  }catch(Exception e){Console.WriteLine("SHOTS "+prefix+" failed: "+e.GetBaseException().Message);return 1;}
 }
}
