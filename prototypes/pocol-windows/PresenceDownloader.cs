// Stage 4 PR C1: the Windows HTTPS configuration downloader (VA-SPEC §8.10, §8.22 items 10-11; owner decisions
// 2026-12-05 B6 A6-A8 and C1 D3-D4). The engine (B6) decides when a refresh is wanted (the marker
// presence-fetch-wanted, written only while its gate holds) and is the only authority on configurations: it verifies
// and adopts what this downloader leaves in incoming/, and records the refresh itself. This file only downloads,
// and only while the engine's gate holds, checked again before every request, after every wait and before
// publication. It never treats an HTTP success as an adoption. No WPF here: the logic is also simulated off Windows.
using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Net;
using System.Net.Cache;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Web.Script.Serialization;
using Microsoft.Win32.SafeHandles;

/// The timing and size rules (the approved values; tests shorten the times).
internal sealed class PresenceTune {
 public const int MaxDocument=65536;
 public const int MaxUrls=4;
 /// D4: a snapshot older than this (monotonic) closes the gate.
 public double StaleSeconds=5;
 /// D4: hard deadline of one request, connection to last byte.
 public double RequestSeconds=60;
 /// D4: random gap between two URLs of one pass.
 public double GapMinSeconds=5, GapMaxSeconds=30;
 /// D3: random delay after the app starts before the first pass.
 public double StartMinSeconds=30, StartMaxSeconds=300;
 /// D3: waits after the k-th consecutive pass the engine did not end (1, 2, 4, 8, then 12 h), plus up to 10% jitter.
 public double[] BackoffHours={1,2,4,8,12};
 /// How often a running pass checks the snapshot's age (no timer runs while no pass does).
 public int WatchdogMilliseconds=250;
}

/// What the engine's status says about the download (strict: any missing or malformed field means closed).
internal sealed class PresenceGateView {
 public bool Open; public string Reason=""; public List<string> Urls=new List<string>(); public bool FetchWanted;
 static object Get(IDictionary<string,object> d,string k){object v;return d!=null&&d.TryGetValue(k,out v)?v:null;}
 static bool True(IDictionary<string,object> d,string k){object v=Get(d,k);return v is bool&&(bool)v;}
 /// The download gate from one wallet status snapshot: the app's role is miner with mining on, the engine runs a
 /// presence client whose gate (eligible, miner role, consent, key armed) holds and allows the configuration fetch,
 /// and its incoming directory is usable. `Urls` are the engine's authorized configuration URLs.
 public static PresenceGateView Of(IDictionary<string,object> status){
  var g=new PresenceGateView();
  try{
   if(status==null){g.Reason="no-status";return g;}
   if(!(Get(status,"appMode") is string)||(string)Get(status,"appMode")!="miner"){g.Reason="not-miner-role";return g;}
   if(!True(status,"miningEnabled")){g.Reason="mining-off";return g;}
   var p=Get(status,"presence") as IDictionary<string,object>;
   if(p==null||!True(p,"available")){g.Reason="unavailable";return g;}
   var c=Get(p,"client") as IDictionary<string,object>;
   if(c==null){g.Reason="unavailable";return g;}
   var gate=Get(c,"gate") as IDictionary<string,object>;
   if(gate==null){g.Reason="malformed";return g;}
   foreach(string k in new[]{"eligible","minerRole","consent","miningKeyArmed","activity","configFetch"})if(!True(gate,k)){g.Reason="gate-"+k;return g;}
   if(!(Get(c,"state") is string)||(string)Get(c,"state")!="active"){g.Reason="not-active";return g;}
   if(Get(c,"incoming")!=null){g.Reason="incoming-"+Convert.ToString(Get(c,"incoming"));return g;}
   var urls=Get(c,"configUrls") as IEnumerable;
   if(urls==null||urls is string){g.Reason="malformed";return g;}
   foreach(object u in urls){if(!(u is string)||!PresenceFiles.UrlOk((string)u)){g.Reason="bad-url";g.Urls.Clear();return g;}g.Urls.Add((string)u);}
   if(g.Urls.Count<1||g.Urls.Count>PresenceTune.MaxUrls){g.Reason="no-urls";g.Urls.Clear();return g;}
   object fw=Get(c,"fetchWanted");if(!(fw is bool)){g.Reason="malformed";g.Urls.Clear();return g;}
   g.FetchWanted=(bool)fw;g.Open=true;return g;
  }catch(Exception){var closed=new PresenceGateView();closed.Reason="malformed";return closed;}
 }
}

/// Read-only checks of the engine's files, made by the app on its own (never instead of the engine's gate).
internal static class PresenceFiles {
 public const string Consent="presence.json",Withdrawn="presence-withdrawn",Marker="presence-fetch-wanted",Schedule="presence-download.json",Incoming="incoming";
 public const int DisclosureVersion=1;
 static readonly Regex Url=new Regex("^https://[A-Za-z0-9.-]{1,253}(/[A-Za-z0-9._~/-]*)?$",RegexOptions.CultureInvariant);
 /// VA-SPEC §8.4: https://host[/path], the path of A-Z a-z 0-9 . _ ~ / - with no //, no port, user, query or fragment, at most 200 characters.
 public static bool UrlOk(string u){if(u==null||u.Length>200||!Url.IsMatch(u))return false;string rest=u.Substring(8);int slash=rest.IndexOf('/');return slash<0||rest.Substring(slash).IndexOf("//",StringComparison.Ordinal)<0;}
 /// Exists in any form (a file, a directory, a link), or cannot be ruled out (any error but "not found").
 public static bool Present(string path){try{File.GetAttributes(path);return true;}catch(FileNotFoundException){return false;}catch(DirectoryNotFoundException){return false;}catch(Exception){return true;}}
 /// A regular file (no reparse point) of at most `max` bytes; null otherwise.
 public static byte[] ReadSmall(string path,int max){
  try{
   if((File.GetAttributes(path)&(FileAttributes.ReparsePoint|FileAttributes.Directory))!=0)return null;
   using(var f=new FileStream(path,FileMode.Open,FileAccess.Read,FileShare.ReadWrite|FileShare.Delete)){
    if(f.Length>max)return null;var buf=new byte[max+1];int n=0,r;while(n<buf.Length&&(r=f.Read(buf,n,buf.Length-n))>0)n+=r;if(n>max)return null;var o=new byte[n];Buffer.BlockCopy(buf,0,o,0,n);return o;
   }
  }catch(Exception){return null;}
 }
 /// The consent the app accepts on its own: exactly the bytes the engine writes for "on" at the current disclosure
 /// version, and no withdrawal record. Anything else (missing, malformed, obsolete, another version) is off.
 public static bool ConsentOn(string home){
  if(Present(Path.Combine(home,Withdrawn)))return false;
  byte[] raw=ReadSmall(Path.Combine(home,Consent),4096);if(raw==null)return false;
  string want="{\"consent\":\"on\",\"disclosureVersion\":"+DisclosureVersion+"}";string s;
  try{s=new UTF8Encoding(false,true).GetString(raw);}catch(Exception){return false;}
  return s==want||s==want+"\n";
 }
 /// The marker's URLs ({"version":1,"configUrls":[1-4 valid URLs]} and nothing else), or null.
 public static List<string> MarkerUrls(string home){
  byte[] raw=ReadSmall(Path.Combine(home,Marker),4096);if(raw==null)return null;
  try{
   var d=new JavaScriptSerializer().Deserialize<Dictionary<string,object>>(new UTF8Encoding(false,true).GetString(raw));
   if(d==null||d.Count!=2)return null;object v,u;
   if(!d.TryGetValue("version",out v)||!(v is int)||(int)v!=1||!d.TryGetValue("configUrls",out u))return null;
   var list=u as IEnumerable;if(list==null||u is string)return null;var o=new List<string>();
   foreach(object x in list){if(!(x is string)||!UrlOk((string)x)||o.Contains((string)x))return null;o.Add((string)x);}
   return o.Count>=1&&o.Count<=PresenceTune.MaxUrls?o:null;
  }catch(Exception){return null;}
 }
 public static bool SameSet(List<string> a,List<string> b){if(a==null||b==null||a.Count!=b.Count)return false;foreach(string x in a)if(!b.Contains(x))return false;return true;}
}

/// Wall and monotonic time (tests replace it).
internal class PresenceClock {
 readonly Stopwatch mono=Stopwatch.StartNew();
 public virtual long WallSeconds(){return (long)(DateTime.UtcNow-new DateTime(1970,1,1,0,0,0,DateTimeKind.Utc)).TotalSeconds;}
 public virtual double MonoSeconds(){return mono.Elapsed.TotalSeconds;}
 /// Waits `seconds`, or less when `cancel` is set; false when cancelled.
 public virtual bool Wait(double seconds,CancellationToken cancel){return !cancel.WaitHandle.WaitOne(TimeSpan.FromSeconds(Math.Max(0,seconds)));}
}

/// D3: presence-download.json, the next permitted automatic pass and the count of consecutive passes the engine did not
/// end. Private (the user's own engine home), bounded (256 bytes read), written atomically; only times and a count.
internal sealed class PresenceSchedule {
 public long Next; public int Failures;
 /// The file was corrupt or dated too far ahead: the corrected value must be written back (once), so that the wait
 /// it stands for ends.
 public bool Rewrite;
 static readonly Regex Form=new Regex("^\\{\"version\":1,\"next\":([0-9]{1,12}),\"failures\":([0-9])\\}\\n?$",RegexOptions.CultureInvariant);
 /// The stored schedule. A missing file: no constraint. A corrupt, unreadable or unsafe one: wait an hour (fewer
 /// fetches, never more). A next time further ahead than any wait this policy writes (the clock went back): that
 /// longest wait from now.
 public static PresenceSchedule Load(string path,long now,PresenceTune t,out bool missing){
  missing=!PresenceFiles.Present(path);var s=new PresenceSchedule();if(missing)return s;
  byte[] raw=PresenceFiles.ReadSmall(path,256);Match m=raw==null?Match.Empty:Form.Match(Encoding.ASCII.GetString(raw));
  if(!m.Success){s.Next=now+(long)(t.BackoffHours[0]*3600);s.Failures=1;s.Rewrite=true;return s;}
  s.Next=long.Parse(m.Groups[1].Value);s.Failures=Math.Min(int.Parse(m.Groups[2].Value),t.BackoffHours.Length);
  long longest=(long)(t.BackoffHours[t.BackoffHours.Length-1]*3600*1.1)+1;
  if(s.Next>now+longest){s.Next=now+longest;s.Rewrite=true;}
  return s;
 }
 public static string Text(long next,int failures){return "{\"version\":1,\"next\":"+next+",\"failures\":"+failures+"}\n";}
 [System.Runtime.InteropServices.DllImport("kernel32.dll",CharSet=System.Runtime.InteropServices.CharSet.Unicode,SetLastError=true)]
 static extern bool MoveFileExW(string from,string to,uint flags);
 /// The written temporary file over `path` in one step. On Windows MOVEFILE_WRITE_THROUGH returns only once the rename
 /// is on disk, so a reservation saved before a download survives a power loss; elsewhere (simulation) a plain replace.
 static void Commit(string tmp,string path){
  if(Environment.OSVersion.Platform==PlatformID.Win32NT){if(!MoveFileExW(tmp,path,0x1|0x8))throw new IOException("rename",System.Runtime.InteropServices.Marshal.GetLastWin32Error());return;}
  if(File.Exists(path))File.Replace(tmp,path,null,true);else File.Move(tmp,path);
 }
 /// Atomic replace (a temporary file written through, then renamed over the file); false when it could not be done.
 /// Callers serialize it (PresenceDownloader's schedule lock), so two saves never share the temporary file.
 public static bool Save(string path,long next,int failures){
  string tmp=path+".tmp";
  try{
   if(PresenceFiles.Present(tmp)){if((File.GetAttributes(tmp)&(FileAttributes.Directory|FileAttributes.ReparsePoint))!=0)return false;File.Delete(tmp);}
   byte[] b=Encoding.ASCII.GetBytes(Text(next,failures));
   using(var f=new FileStream(tmp,FileMode.CreateNew,FileAccess.Write,FileShare.None,4096,FileOptions.WriteThrough)){f.Write(b,0,b.Length);f.Flush(true);}
   if(PresenceFiles.Present(path)&&(File.GetAttributes(path)&(FileAttributes.Directory|FileAttributes.ReparsePoint))!=0){File.Delete(tmp);return false;}
   Commit(tmp,path);
   byte[] back=PresenceFiles.ReadSmall(path,256);return back!=null&&Encoding.ASCII.GetString(back)==Text(next,failures);
  }catch(Exception){try{if(File.Exists(tmp))File.Delete(tmp);}catch(Exception){}return false;}
 }
}

/// One HTTPS download (tests may substitute a fake). Returns the body, or null with `error` set.
internal interface IPresenceFetch { byte[] Fetch(string url,CancellationToken cancel,double deadlineSeconds,out string error); }

/// Where downloaded and imported documents go (incoming/). `stillOpen` is asked last, just before the rename.
internal interface IPresenceIncoming { bool Publish(byte[] doc,string prefix,Func<bool> stillOpen,out string name,out string error); }

/// D4: HttpWebRequest over the Windows TLS stack (SChannel), TLS 1.2 or later, normal certificate validation (no
/// callback is ever installed, and none may be), no redirects, no cookies or credentials, fixed User-Agent, a hard
/// deadline and a 65,536-byte limit read as the body arrives (Content-Length or not).
internal sealed class PresenceHttps : IPresenceFetch {
 static readonly object Once=new object(); static bool tlsSet;
 static void Tls(){
  lock(Once){
   if(tlsSet)return;
   // TLS 1.3 (12288) where this Windows offers it, never below TLS 1.2.
   try{ServicePointManager.SecurityProtocol=SecurityProtocolType.Tls12|(SecurityProtocolType)12288;}
   catch(NotSupportedException){ServicePointManager.SecurityProtocol=SecurityProtocolType.Tls12;}
   tlsSet=true;
  }
 }
 public static string Protocols(){Tls();return ServicePointManager.SecurityProtocol.ToString();}
 public byte[] Fetch(string url,CancellationToken cancel,double deadlineSeconds,out string error){
  error="";
  if(!PresenceFiles.UrlOk(url)){error="bad-url";return null;}
  Uri uri;try{uri=new Uri(url,UriKind.Absolute);}catch(Exception){error="bad-url";return null;}
  return FetchUri(uri,cancel,deadlineSeconds,out error);
 }
 /// The request itself, for a URL that passed the policy above (tests call it for a local https://localhost:port
 /// server; TLS validation is the same).
 public static byte[] FetchUri(Uri uri,CancellationToken cancel,double deadlineSeconds,out string error){
  error="";Tls();
  // Normal validation only: refuse to run at all if anything in the process installed a custom check.
  if(ServicePointManager.ServerCertificateValidationCallback!=null){error="validation-overridden";return null;}
  if((ServicePointManager.SecurityProtocol&(SecurityProtocolType.Ssl3|SecurityProtocolType.Tls|SecurityProtocolType.Tls11))!=0){error="weak-tls";return null;}
  HttpWebRequest req;
  try{req=(HttpWebRequest)WebRequest.Create(uri);}catch(Exception){error="bad-url";return null;}
  if(req.RequestUri.Scheme!=Uri.UriSchemeHttps){error="not-https";return null;}
  req.Method="GET";req.AllowAutoRedirect=false;req.UserAgent="PoCol";req.Accept="application/json";
  req.CookieContainer=null;req.UseDefaultCredentials=false;req.Credentials=null;req.PreAuthenticate=false;
  req.AutomaticDecompression=DecompressionMethods.None;req.KeepAlive=false;req.Pipelined=false;
  req.CachePolicy=new HttpRequestCachePolicy(HttpRequestCacheLevel.NoCacheNoStore);
  int ms=(int)Math.Max(1000,deadlineSeconds*1000);req.Timeout=ms;req.ReadWriteTimeout=ms;
  var watch=Stopwatch.StartNew();
  // The hard deadline and the gate both abort the request wherever it is (DNS, TLS, headers, body).
  using(var deadline=new Timer(_=>{try{req.Abort();}catch(Exception){}},null,ms,Timeout.Infinite))
  using(cancel.Register(()=>{try{req.Abort();}catch(Exception){}})){
   HttpWebResponse resp=null;
   try{
    if(cancel.IsCancellationRequested){error="cancelled";return null;}
    try{resp=(HttpWebResponse)req.GetResponse();}
    catch(WebException e){
     if(cancel.IsCancellationRequested){error="cancelled";return null;}
     if(watch.Elapsed.TotalMilliseconds>=ms){error="deadline";return null;}
     var r=e.Response as HttpWebResponse;if(r!=null){error="http-"+(int)r.StatusCode;r.Close();return null;}
     error=e.Status==WebExceptionStatus.TrustFailure?"certificate":e.Status==WebExceptionStatus.SecureChannelFailure?"tls":e.Status==WebExceptionStatus.NameResolutionFailure?"dns":"network";
     return null;
    }
    if((int)resp.StatusCode!=200){error=(int)resp.StatusCode>=300&&(int)resp.StatusCode<400?"redirect":"http-"+(int)resp.StatusCode;return null;}
    if(resp.ContentLength>PresenceTune.MaxDocument){error="too-large";return null;}
    using(Stream s=resp.GetResponseStream()){
     byte[] body=ReadBounded(s,PresenceTune.MaxDocument,cancel,out error);
     if(body==null&&cancel.IsCancellationRequested)error="cancelled";
     else if(body==null&&watch.Elapsed.TotalMilliseconds>=ms)error="deadline";
     return body;
    }
   }catch(Exception){error=cancel.IsCancellationRequested?"cancelled":watch.Elapsed.TotalMilliseconds>=ms?"deadline":"network";return null;}
   finally{if(resp!=null)resp.Close();}
  }
 }
 /// At most `max` bytes: reading stops at max + 1, and a body that long is refused (chunked or not).
 public static byte[] ReadBounded(Stream s,int max,CancellationToken cancel,out string error){
  error="";var buf=new byte[max+1];int n=0,r;
  while(n<buf.Length){if(cancel.IsCancellationRequested){error="cancelled";return null;}r=s.Read(buf,n,buf.Length-n);if(r<=0)break;n+=r;}
  if(n>max){error="too-large";return null;}
  var o=new byte[n];Buffer.BlockCopy(buf,0,o,0,n);return o;
 }
}

/// D4, A7: publication into the engine's incoming/ on Windows. The directory must already exist (the engine creates it
/// private), be a plain directory (no reparse point) and carry a protected DACL whose allowing entries all name this
/// user (the engine's own rule, presence::winacl). It is opened once and pinned: the handle denies delete sharing, so
/// the directory cannot be renamed, deleted or swapped for a junction while a document is written. The document is
/// written to a new private temporary file (create-new, no reparse point followed, written through), whose final
/// path is checked to lie in the pinned directory; it is renamed by handle within that directory, never over an
/// existing name. A closed gate before the rename deletes it. Only this app's own temporary files are ever cleaned up.
internal sealed class PresenceIncomingWindows : IPresenceIncoming {
 readonly string dir;
 public PresenceIncomingWindows(string incomingDir){dir=incomingDir;}
 public const string TempPrefix=".pocol-dl-";
 const uint FILE_LIST_DIRECTORY=0x1,READ_CONTROL=0x20000,GENERIC_WRITE=0x40000000,DELETE=0x10000,SYNCHRONIZE=0x100000,FILE_READ_ATTRIBUTES=0x80;
 const uint SHARE_READ=1,SHARE_WRITE=2,OPEN_EXISTING=3,CREATE_NEW=1;
 const uint FLAG_BACKUP_SEMANTICS=0x02000000,FLAG_OPEN_REPARSE_POINT=0x00200000,FLAG_WRITE_THROUGH=0x80000000,ATTR_NORMAL=0x80;
 const uint ATTR_DIRECTORY=0x10,ATTR_REPARSE=0x400;
 [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)] static extern SafeFileHandle CreateFileW(string name,uint access,uint share,IntPtr sa,uint disposition,uint flags,IntPtr template);
 [DllImport("kernel32.dll",SetLastError=true)] static extern bool GetFileInformationByHandleEx(SafeFileHandle h,int cls,out FileAttributeTagInfo info,uint size);
 [DllImport("kernel32.dll",SetLastError=true)] static extern bool SetFileInformationByHandle(SafeFileHandle h,int cls,IntPtr info,uint size);
 [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)] static extern uint GetFinalPathNameByHandleW(SafeFileHandle h,StringBuilder path,uint len,uint flags);
 [DllImport("advapi32.dll",SetLastError=true)] static extern uint GetSecurityInfo(SafeFileHandle h,int type,uint info,IntPtr owner,IntPtr group,IntPtr dacl,IntPtr sacl,out IntPtr sd);
 [DllImport("advapi32.dll")] static extern uint GetSecurityDescriptorLength(IntPtr sd);
 [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
 [StructLayout(LayoutKind.Sequential)] struct FileAttributeTagInfo { public uint FileAttributes; public uint ReparseTag; }
 const int FileAttributeTagInfoClass=9,FileRenameInfoClass=3,FileDispositionInfoClass=4;

 static string FinalPath(SafeFileHandle h){var b=new StringBuilder(1024);uint n=GetFinalPathNameByHandleW(h,b,(uint)b.Capacity,0);return n==0||n>=b.Capacity?null:b.ToString();}
 static bool PlainDirectory(SafeFileHandle h){FileAttributeTagInfo i;if(!GetFileInformationByHandleEx(h,FileAttributeTagInfoClass,out i,(uint)Marshal.SizeOf(typeof(FileAttributeTagInfo))))return false;return (i.FileAttributes&ATTR_DIRECTORY)!=0&&(i.FileAttributes&ATTR_REPARSE)==0;}
 static bool PlainFile(SafeFileHandle h){FileAttributeTagInfo i;if(!GetFileInformationByHandleEx(h,FileAttributeTagInfoClass,out i,(uint)Marshal.SizeOf(typeof(FileAttributeTagInfo))))return false;return (i.FileAttributes&(ATTR_DIRECTORY|ATTR_REPARSE))==0;}
 /// The engine's rule (winacl::check_private): a DACL present and protected, 1-64 entries, every allowing entry this user.
 public static bool PrivateDacl(SafeFileHandle h,out string why){
  why="";IntPtr sd;
  if(GetSecurityInfo(h,1,4,IntPtr.Zero,IntPtr.Zero,IntPtr.Zero,IntPtr.Zero,out sd)!=0){why="dacl-unreadable";return false;}
  try{
   var bytes=new byte[GetSecurityDescriptorLength(sd)];Marshal.Copy(sd,bytes,0,bytes.Length);
   var raw=new RawSecurityDescriptor(bytes,0);
   if((raw.ControlFlags&ControlFlags.DiscretionaryAclPresent)==0||raw.DiscretionaryAcl==null){why="no-dacl";return false;}
   if((raw.ControlFlags&ControlFlags.DiscretionaryAclProtected)==0){why="dacl-not-protected";return false;}
   if(raw.DiscretionaryAcl.Count<1||raw.DiscretionaryAcl.Count>64){why="dacl-size";return false;}
   SecurityIdentifier me=WindowsIdentity.GetCurrent().User;
   foreach(GenericAce ace in raw.DiscretionaryAcl){
    var known=ace as KnownAce;if(known==null){why="dacl-entry";return false;}
    if(ace.AceType==AceType.AccessAllowed){if(!known.SecurityIdentifier.Equals(me)){why="dacl-other-account";return false;}}
    else if(ace.AceType!=AceType.AccessDenied){why="dacl-entry";return false;}
   }
   return true;
  }catch(Exception){why="dacl-unreadable";return false;}
  finally{LocalFree(sd);}
 }
 static bool SetDelete(SafeFileHandle h){IntPtr p=Marshal.AllocHGlobal(4);try{Marshal.WriteInt32(p,1);return SetFileInformationByHandle(h,FileDispositionInfoClass,p,4);}finally{Marshal.FreeHGlobal(p);}}
 /// FILE_RENAME_INFO on x64: ReplaceIfExists (4 bytes with padding to 8), RootDirectory (8), FileNameLength (4), FileName.
 /// `fullPath` is the pinned directory's final path plus the new name (a bare name would be resolved against the
 /// process's current directory, not the file's).
 static bool RenameInPlace(SafeFileHandle h,string fullPath){
  byte[] name=Encoding.Unicode.GetBytes(fullPath);int size=20+name.Length+2;IntPtr p=Marshal.AllocHGlobal(size);
  try{
   for(int i=0;i<size;i++)Marshal.WriteByte(p,i,0);
   Marshal.WriteInt32(p,0,0);Marshal.WriteIntPtr(p,8,IntPtr.Zero);Marshal.WriteInt32(p,16,name.Length);Marshal.Copy(name,0,new IntPtr(p.ToInt64()+20),name.Length);
   return SetFileInformationByHandle(h,FileRenameInfoClass,p,(uint)size);
  }finally{Marshal.FreeHGlobal(p);}
 }
 /// Test hook: called with the pinned directory's path between writing the temporary file and renaming it.
 public Action<string> BeforeRename;
 public bool Publish(byte[] doc,string prefix,Func<bool> stillOpen,out string name,out string error){
  name="";error="";
  if(doc==null||doc.Length>PresenceTune.MaxDocument){error="too-large";return false;}
  using(SafeFileHandle d=CreateFileW(dir,FILE_LIST_DIRECTORY|READ_CONTROL|FILE_READ_ATTRIBUTES|SYNCHRONIZE,SHARE_READ|SHARE_WRITE,IntPtr.Zero,OPEN_EXISTING,FLAG_BACKUP_SEMANTICS|FLAG_OPEN_REPARSE_POINT,IntPtr.Zero)){
   if(d.IsInvalid){error="incoming-missing";return false;}
   if(!PlainDirectory(d)){error="incoming-not-plain";return false;}
   string why;if(!PrivateDacl(d,out why)){error="incoming-"+why;return false;}
   string root=FinalPath(d);if(root==null){error="incoming-path";return false;}
   Cleanup(d);
   long n=NextIndex(prefix);if(n<0){error="incoming-full";return false;}
   string tmpName=TempPrefix+Hex(8)+".tmp";
   using(SafeFileHandle f=CreateFileW(Path.Combine(dir,tmpName),GENERIC_WRITE|DELETE|FILE_READ_ATTRIBUTES|SYNCHRONIZE,0,IntPtr.Zero,CREATE_NEW,ATTR_NORMAL|FLAG_WRITE_THROUGH|FLAG_OPEN_REPARSE_POINT,IntPtr.Zero)){
    if(f.IsInvalid){error="temp-create";return false;}
    bool done=false;
    try{
     string fp=FinalPath(f);
     if(fp==null||!string.Equals(fp,root+"\\"+tmpName,StringComparison.OrdinalIgnoreCase)||!PlainFile(f)){error="temp-path";return false;}
     using(var fs=new FileStream(new SafeFileHandle(f.DangerousGetHandle(),false),FileAccess.Write)){fs.Write(doc,0,doc.Length);fs.Flush(true);}
     if(BeforeRename!=null)BeforeRename(root);
     // Last: the gate and the directory again, on the pinned handle.
     if(!PlainDirectory(d)||!PrivateDacl(d,out why)){error="incoming-changed";return false;}
     if(stillOpen!=null&&!stillOpen()){error="gate-closed";return false;}
     for(int k=0;k<8&&!done;k++,n++){
      if(n>99999999){error="incoming-full";return false;}
      string target=prefix+n+".json";
      if(RenameInPlace(f,root+"\\"+target)){
       // The renamed file must be where it was meant to go (the directory is pinned; this checks the call itself).
       string after=FinalPath(f);
       if(after==null||!string.Equals(after,root+"\\"+target,StringComparison.OrdinalIgnoreCase)){error="rename-path";return false;}
       name=target;done=true;
      }
      else if(Marshal.GetLastWin32Error()!=183&&Marshal.GetLastWin32Error()!=80){error="rename";return false;}
     }
     if(!done)error="rename";
     return done;
    }finally{if(!done)SetDelete(f);}
   }
  }
 }
 static string Hex(int bytes){var b=new byte[bytes];using(var r=RandomNumberGenerator.Create())r.GetBytes(b);var s=new StringBuilder();foreach(byte x in b)s.Append(x.ToString("x2"));return s.ToString();}
 /// The next free index for `prefix` (one past the highest found among at most 256 entries), or -1.
 long NextIndex(string prefix){
  long max=0;int seen=0;
  foreach(string p in Directory.EnumerateFileSystemEntries(dir)){if(++seen>256)break;long k=Index(Path.GetFileName(p),prefix);if(k>max)max=k;}
  return max+1>99999999?-1:max+1;
 }
 public static long Index(string name,string prefix){
  if(name==null||!name.StartsWith(prefix,StringComparison.Ordinal)||!name.EndsWith(".json",StringComparison.Ordinal))return -1;
  string n=name.Substring(prefix.Length,name.Length-prefix.Length-5);
  if(n.Length<1||n.Length>8||(n.Length>1&&n[0]=='0'))return -1;foreach(char c in n)if(c<'0'||c>'9')return -1;return long.Parse(n);
 }
 /// At most 16 of this app's own stale temporary files (regular files only), never anything else.
 void Cleanup(SafeFileHandle d){
  int k=0;
  foreach(string p in Directory.EnumerateFiles(dir,TempPrefix+"*.tmp")){
   if(++k>16)break;
   try{if((File.GetAttributes(p)&(FileAttributes.ReparsePoint|FileAttributes.Directory))==0&&Path.GetFileName(p).StartsWith(TempPrefix,StringComparison.Ordinal))File.Delete(p);}catch(Exception){}
  }
 }
}

/// Simulation only (tests off Windows): the same naming and no-overwrite rules, path based, without the Windows ACL
/// and handle pinning. Never used by the app.
internal sealed class PresenceIncomingPortable : IPresenceIncoming {
 readonly string dir; public PresenceIncomingPortable(string d){dir=d;}
 public bool Publish(byte[] doc,string prefix,Func<bool> stillOpen,out string name,out string error){
  name="";error="";
  if(doc==null||doc.Length>PresenceTune.MaxDocument){error="too-large";return false;}
  if(!Directory.Exists(dir)||(File.GetAttributes(dir)&FileAttributes.ReparsePoint)!=0){error="incoming-missing";return false;}
  string tmp=Path.Combine(dir,PresenceIncomingWindows.TempPrefix+Guid.NewGuid().ToString("N").Substring(0,16)+".tmp");
  using(var f=new FileStream(tmp,FileMode.CreateNew,FileAccess.Write)){f.Write(doc,0,doc.Length);f.Flush(true);}
  if(stillOpen!=null&&!stillOpen()){File.Delete(tmp);error="gate-closed";return false;}
  long max=0;foreach(string p in Directory.EnumerateFileSystemEntries(dir)){long k=PresenceIncomingWindows.Index(Path.GetFileName(p),prefix);if(k>max)max=k;}
  for(long n=max+1;n<max+9;n++){string t=Path.Combine(dir,prefix+n+".json");if(PresenceFiles.Present(t))continue;try{File.Move(tmp,t);name=prefix+n+".json";return true;}catch(IOException){}}
  File.Delete(tmp);error="rename";return false;
 }
}

/// The downloader: driven by the engine's status snapshots (no timer of its own while idle), one pass at a time on a
/// background thread, cancelled at once when the gate closes, the snapshot goes stale, the engine exits or the user
/// withdraws, turns mining off or switches to wallet only.
internal sealed class PresenceDownloader {
 readonly string home; readonly IPresenceFetch fetch; readonly IPresenceIncoming incoming; readonly PresenceClock clock; readonly PresenceTune tune; readonly Func<bool> engineAlive;
 readonly object sync=new object();
 PresenceGateView last=new PresenceGateView(); double lastAt=double.NegativeInfinity; bool closedByUser; double startAfter; double monoNext;
 CancellationTokenSource running; double closedAt=-1;
 /// The failure count last read or written (-1: not known yet), so that an idle, open gate costs no file access.
 int knownFailures=-1;
 /// Every read and write of presence-download.json, so that a pass's read, check and reservation are one step and no
 /// reset can interleave with it.
 readonly object scheduleLock=new object();
 /// Reservations made so far: a reset requested before the latest one is stale and must not undo it.
 long reservations; int resetQueued;
 readonly RandomNumberGenerator rng=RandomNumberGenerator.Create();
 // Measurements (VA-SPEC §8.22, C1): passes, requests, bytes, outcomes, the latest cancellation latency, watchdog wake-ups.
 public long Passes,Requests,BytesIn,Published,Rejected,Cancelled,WatchdogTicks,Skipped; public double LastCancelSeconds=-1; public string LastError="",State="idle";
 public bool Suspended;
 public PresenceDownloader(string home,IPresenceFetch fetch,IPresenceIncoming incoming,PresenceClock clock,PresenceTune tune,Func<bool> engineAlive){
  this.home=home;this.fetch=fetch;this.incoming=incoming;this.clock=clock;this.tune=tune;this.engineAlive=engineAlive;
  startAfter=clock.MonoSeconds()+tune.StartMinSeconds+Rand()*(tune.StartMaxSeconds-tune.StartMinSeconds);monoNext=startAfter;
 }
 /// Production wiring.
 public static PresenceDownloader ForWindows(string home,Func<bool> engineAlive){return new PresenceDownloader(home,new PresenceHttps(),new PresenceIncomingWindows(Path.Combine(home,PresenceFiles.Incoming)),new PresenceClock(),new PresenceTune(),engineAlive);}
 double Rand(){var b=new byte[8];lock(rng)rng.GetBytes(b);return (BitConverter.ToUInt64(b,0)>>11)*(1.0/(1UL<<53));}

 /// Every wallet status snapshot (UI thread; cheap: no file or network work here).
 public void OnSnapshot(IDictionary<string,object> status){
  var g=PresenceGateView.Of(status);bool start=false,reset=false;
  lock(sync){
   last=g;lastAt=clock.MonoSeconds();
   if(!g.Open){CloseLocked("gate:"+g.Reason);return;}
   if(closedByUser)return;
   if(!g.FetchWanted){reset=true;}
   else if(running==null&&!Suspended&&clock.MonoSeconds()>=monoNext)start=true;
  }
  if(reset&&Volatile.Read(ref knownFailures)!=0&&Interlocked.CompareExchange(ref resetQueued,1,0)==0){
   long gen=Interlocked.Read(ref reservations);
   ThreadPool.QueueUserWorkItem(_=>{try{ResetFailures(gen);}finally{Volatile.Write(ref resetQueued,0);}});
  }
  if(start)Start();
 }
 /// The user withdrew, turned mining off or chose wallet only (called before the command is sent), or the engine
 /// exited: cancel now; nothing starts again until the engine reports an open gate after `Reopen`.
 public void Close(string why){lock(sync){closedByUser=true;CloseLocked(why);}}
 /// A later snapshot may open the gate again (the user consented or turned mining on again).
 public void Reopen(){lock(sync){closedByUser=false;}}
 void CloseLocked(string why){
  last=new PresenceGateView();last.Reason=why;
  if(running!=null&&!running.IsCancellationRequested){closedAt=clock.MonoSeconds();running.Cancel();}
 }
 /// The gate as it stands now: an open, fresh (monotonic) snapshot, a live engine, the user's choice not withdrawn.
 public bool GateOpen(){
  lock(sync){
   if(closedByUser||!last.Open)return false;
   if(clock.MonoSeconds()-lastAt>tune.StaleSeconds)return false;
  }
  return engineAlive==null||engineAlive();
 }
 /// The gate and the engine's files together, as checked before each request, after each wait and before
 /// publication: a fresh open snapshot, the consent file on (no withdrawal record), and the pass's URLs still the
 /// engine's authorized ones; at the start of a pass, the marker too.
 bool StillOpen(List<string> urls,bool marker=true){
  if(!GateOpen())return false;
  List<string> snap;lock(sync)snap=new List<string>(last.Urls);
  if(!PresenceFiles.ConsentOn(home)||!PresenceFiles.SameSet(urls,snap))return false;
  if(!marker)return true;
  var m=PresenceFiles.MarkerUrls(home);
  return m!=null&&PresenceFiles.SameSet(m,snap);
 }
 /// The engine no longer wants a refresh (it adopted one, or none is due): the next wanted refresh starts afresh.
 /// `gen` is the reservation count when the engine said so; a pass that reserved since (or is running) wins.
 internal void ResetFailures(long gen){
  try{
   lock(scheduleLock){
    if(Interlocked.Read(ref reservations)!=gen||Running)return;
    string path=Path.Combine(home,PresenceFiles.Schedule);bool missing;
    var s=PresenceSchedule.Load(path,clock.WallSeconds(),tune,out missing);
    if(missing||s.Failures==0){Volatile.Write(ref knownFailures,0);return;}
    if(GateOpen()&&!s.Rewrite&&PresenceSchedule.Save(path,Math.Min(s.Next,clock.WallSeconds()),0))Volatile.Write(ref knownFailures,0);
   }
  }catch(Exception){}
 }
 internal long Reservations{get{return Interlocked.Read(ref reservations);}}
 void Start(){
  var cts=new CancellationTokenSource();
  lock(sync){if(running!=null)return;running=cts;closedAt=-1;}
  var t=new Thread(()=>Run(cts)){IsBackground=true,Name="presence-download"};
  t.Start();
 }
 /// The persisted wait after `failures` consecutive passes the engine did not end.
 double Backoff(int failures){double h=tune.BackoffHours[Math.Min(Math.Max(failures,1),tune.BackoffHours.Length)-1];return h*3600*(1+0.1*Rand());}
 void Run(CancellationTokenSource cts){
  CancellationToken ct=cts.Token;
  Timer watchdog=null;
  try{
   // D4: a pass is cancelled when the last valid snapshot grows older than the limit, even if no new one arrives.
   // A late tick (after the pass ended) finds `running` no longer this pass and does nothing; the token source is
   // disposed only after the timer has stopped (below).
   watchdog=new Timer(_=>{
    try{Interlocked.Increment(ref WatchdogTicks);if(!GateOpen()){lock(sync){if(running==cts&&!cts.IsCancellationRequested){closedAt=clock.MonoSeconds();cts.Cancel();}}}}
    catch(Exception){}
   },null,tune.WatchdogMilliseconds,tune.WatchdogMilliseconds);
   // The marker (the engine wants a refresh) starts a pass; it lists the same URLs as the engine's status.
   var urls=PresenceFiles.MarkerUrls(home);
   if(urls==null||!StillOpen(urls)){Interlocked.Increment(ref Skipped);State="idle";return;}
   // D3: the schedule, persisted before any network activity; no safe persistence suspends automatic downloads.
   string path=Path.Combine(home,PresenceFiles.Schedule);double wait;
   lock(scheduleLock){
    bool missing;long now=clock.WallSeconds();
    var s=PresenceSchedule.Load(path,now,tune,out missing);
    if(s.Rewrite&&!PresenceSchedule.Save(path,s.Next,s.Failures)){Suspended=true;State="suspended";LastError="schedule-not-saved";return;}
    if(!missing&&now<s.Next){lock(sync)monoNext=Math.Max(monoNext,clock.MonoSeconds()+Math.Min(s.Next-now,3600));Interlocked.Increment(ref Skipped);State="waiting";return;}
    int failures=Math.Min(s.Failures+1,tune.BackoffHours.Length);wait=Backoff(failures);
    Interlocked.Increment(ref reservations);
    if(!PresenceSchedule.Save(path,now+(long)Math.Ceiling(wait),failures)){Suspended=true;State="suspended";LastError="schedule-not-saved";return;}
    Volatile.Write(ref knownFailures,failures);
   }
   lock(sync)monoNext=clock.MonoSeconds()+wait;
   Interlocked.Increment(ref Passes);State="downloading";
   // Every authorized URL, in random order, with a random gap between two.
   var order=new List<string>(urls);for(int i=order.Count-1;i>0;i--){int j=(int)(Rand()*(i+1));if(j>i)j=i;string x=order[i];order[i]=order[j];order[j]=x;}
   for(int i=0;i<order.Count;i++){
    if(i>0&&!clock.Wait(tune.GapMinSeconds+Rand()*(tune.GapMaxSeconds-tune.GapMinSeconds),ct))break;
    // Every URL of the pass is fetched while the engine's gate holds, even after the engine adopted one file and
    // removed the marker (a valid but older answer from one host must not end the attempt).
    if(ct.IsCancellationRequested||!StillOpen(urls,false))break;
    Interlocked.Increment(ref Requests);string err;
    byte[] body=fetch.Fetch(order[i],ct,tune.RequestSeconds,out err);
    if(ct.IsCancellationRequested)break;
    if(body==null||body.Length==0||body.Length>PresenceTune.MaxDocument){Interlocked.Increment(ref Rejected);LastError=body!=null&&body.Length==0?"empty":err;continue;}
    Interlocked.Add(ref BytesIn,body.Length);
    // Never an adoption: the engine's B3 worker decides. Published only while the gate still holds.
    string name,perr;
    if(incoming.Publish(body,"observers.",()=>!ct.IsCancellationRequested&&StillOpen(urls,false),out name,out perr))Interlocked.Increment(ref Published);
    else{Interlocked.Increment(ref Rejected);LastError=perr;}
   }
   if(ct.IsCancellationRequested){Interlocked.Increment(ref Cancelled);State="cancelled";}else State="idle";
  }catch(Exception e){LastError="internal:"+e.GetType().Name;State="idle";}
  finally{
   // Until the timer's last callback has returned (no lock is held here, so this cannot deadlock); only then may the
   // event and the token source go.
   if(watchdog!=null){using(var stopped=new ManualResetEvent(false)){if(watchdog.Dispose(stopped))stopped.WaitOne();}}
   lock(sync){if(closedAt>=0)LastCancelSeconds=clock.MonoSeconds()-closedAt;if(running==cts)running=null;}
   cts.Dispose();
  }
 }
 public bool Running{get{lock(sync)return running!=null;}}
 /// Waits for a running pass to end (tests and app shutdown), at most `seconds`.
 public bool Join(double seconds){var w=Stopwatch.StartNew();while(Running){if(w.Elapsed.TotalSeconds>seconds)return false;Thread.Sleep(5);}return true;}
 /// Manual import (owner decision C1 D1): the exact bytes the user reviewed, as incoming/import.<n>.json, only while
 /// the gate holds (the engine reads incoming/ only then). The engine's worker verifies it, refuses it while
 /// configurations are held, and never treats it as a refresh or as the end of a hold.
 public bool Import(byte[] doc,out string error){
  error="";string name;
  if(doc==null||doc.Length==0||doc.Length>PresenceTune.MaxDocument){error="size";return false;}
  if(!GateOpen()||!PresenceFiles.ConsentOn(home)){error="gate-closed";return false;}
  return incoming.Publish(doc,"import.",()=>GateOpen()&&PresenceFiles.ConsentOn(home),out name,out error);
 }
}
