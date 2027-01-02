"""Exercise the real JNI marshaling on a host JVM with a fake Rust C ABI.

No Android device, blockchain, native key or network is involved. This verifies
the string boundary, not Android lifecycle or keystore behavior.
"""
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]

STUB = r'''
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static char *copy(const char *s) { size_t n=strlen(s)+1; char *p=malloc(n); if(p)memcpy(p,s,n); return p; }
char *pocol_mobile_identity(const char *s) {
    return copy(strcmp(s,"home/\xf0\x9f\x9a\x80")==0 || strcmp(s,"home")==0 ? "{}" : "{\"error\":\"not standard UTF-8\"}");
}
char *pocol_mobile_import(const char *h,const char *p) { (void)h;(void)p;return copy("{}"); }
char *pocol_mobile_inspect_network(const char *p) { (void)p;return copy("{}"); }
char *pocol_mobile_upgrade(const char *h,const char *p) { (void)h;(void)p;return copy("{}"); }
char *pocol_mobile_inspect_upgrade(const char *h,const char *p) {
    return copy(strcmp(h,"home")==0 && strcmp(p,"input")==0 ? "{\"change\":\"rebind\"}" : "{\"error\":\"arguments swapped\"}");
}
char *pocol_mobile_run(const char *h) { (void)h;return copy("{}"); }
char *pocol_mobile_status(void) { return copy("{\"name\":\"PoCol \xf0\x9f\x9a\x80\"}"); }
char *pocol_mobile_command(const char *s) { return copy(s); }
void pocol_mobile_stop(void) {}
void pocol_mobile_free(char *s) { free(s); }
/* Key backup: echo the received bytes as hex, so the harness checks the exact bytes and lengths. */
static void hex(char *out, const unsigned char *p, size_t n) { static const char d[]="0123456789abcdef"; for(size_t i=0;i<n;i++){out[2*i]=d[p[i]>>4];out[2*i+1]=d[p[i]&15];} out[2*n]=0; }
static char *echo(const char *h, const unsigned char *f, size_t fn, const unsigned char *p, size_t pn, const char *r) {
    if (!f || !p) return copy("{\"error\":\"null pointer\"}");
    size_t size = strlen(h) + strlen(r) + 2*fn + 2*pn + 64; char *out = malloc(size), *a = malloc(2*fn+1), *b = malloc(2*pn+1);
    if (!out || !a || !b) { free(out); free(a); free(b); return NULL; }
    hex(a, f, fn); hex(b, p, pn); snprintf(out, size, "{\"home\":\"%s\",\"file\":\"%s\",\"pass\":\"%s\",\"replace\":\"%s\"}", h, a, b, r);
    free(a); free(b); return out;
}
static const unsigned char none[1] = {0};
char *pocol_mobile_export_key(const char *h, const unsigned char *p, size_t n) { return echo(h, none, 0, p, n, ""); }
char *pocol_mobile_inspect_key_backup(const char *h, const unsigned char *f, size_t fn, const unsigned char *p, size_t pn) { return echo(h, f, fn, p, pn, ""); }
char *pocol_mobile_import_key(const char *h, const unsigned char *f, size_t fn, const unsigned char *p, size_t pn, const char *r) { return echo(h, f, fn, p, pn, r); }
'''

HARNESS = r'''
package org.pocol.node;
public final class JniBoundaryTest {
    static void equal(String a,String b) { if(!a.equals(b))throw new AssertionError("JNI changed the string: "+a+" != "+b); }
    static String hexOf(byte[] b) { StringBuilder s=new StringBuilder(); for(byte x:b)s.append(String.format("%02x",x&0xff)); return s.toString(); }
    static void bytesRejected(Runnable call) {
        try { call.run(); }
        catch(IllegalArgumentException expected) { if(!expected.getMessage().contains("4096 bytes"))throw new AssertionError(expected.getMessage()); return; }
        throw new AssertionError("JNI accepted a null or oversized byte argument");
    }
    static void rejected(String input) {
        try { Native.identity(input); }
        catch(IllegalArgumentException expected) { return; }
        throw new AssertionError("JNI accepted a null, NUL-containing or unpaired-surrogate argument");
    }
    public static void main(String[] args) {
        switch(args[0]) {
            case "ascii":
                equal(Native.identity("home"),"{}");equal(Native.importNetwork("home","input"),"{}");
                equal(Native.inspectNetwork("input"),"{}");equal(Native.upgradeNetwork("home","input"),"{}");
                equal(Native.inspectUpgrade("home","input"),"{\"change\":\"rebind\"}");
                equal(Native.run("home"),"{}");equal(Native.command("{}"),"{}");Native.stop();break;
            case "unicode-output":equal(Native.status(),"{\"name\":\"PoCol \uD83D\uDE80\"}");break;
            case "unicode-input":equal(Native.identity("home/\uD83D\uDE80"),"{}");break;
            case "unicode-boundaries":
                int[] points={1,0x7f,0x80,0x7ff,0x800,0xd7ff,0xe000,0xffff,0x10000,0x10ffff};
                for(int cp:points){String text=new String(Character.toChars(cp));equal(Native.command(text),text);}
                java.util.Random random=new java.util.Random(777900);
                for(int i=0;i<1000;i++){
                    int cp=1+random.nextInt(0x10ffff);
                    if(cp>=0xd800&&cp<=0xdfff)continue;
                    String text="prefix/"+new String(Character.toChars(cp))+"/suffix";
                    equal(Native.command(text),text);
                }
                break;
            case "wallet-text":
                equal(WalletText.peerNote(0,""),WalletText.LOOKING);equal(WalletText.peerNote(0,null),WalletText.LOOKING);
                equal(WalletText.peerNote(1,"peer seed-1: peer runs consensus rules 2"),WalletText.CONSENSUS_REFUSED+"\npeer seed-1: peer runs consensus rules 2");
                equal(WalletText.peerNote(2,""),WalletText.CONSENSUS_REFUSED);
                equal(WalletText.activation("2","1000"),"Consensus version 2 at block 1000");equal(WalletText.activation("3","20000"),"Consensus version 3 at block 20000");
                equal(WalletText.outcome("none"),"Already applied");
                equal(WalletText.outcome("rebind"),"Release update: consensus rules and schedule unchanged \u2014 saved; you can connect now");
                if(!WalletText.outcome("activation").contains("coordinated release"))throw new AssertionError("activation text");
                equal(WalletText.restored(true,"0x01"),"Key restored. This wallet now uses account 0x01.");
                equal(WalletText.restored(false,"0x01"),"This backup holds the account this wallet already uses.");
                // Mining texts (G3b' on the FN-2b rules): activity kinds, the bond still to earn and the reactivation clock,
                // the full set (registration by replacement, a member out of the set waiting for its refund) and rejoin notices.
                equal(WalletText.kindLabel("registration"),"Mining registration");equal(WalletText.kindLabel("topup"),"Bond top-up");equal(WalletText.kindLabel("transfer"),"Sent PCOL");
                equal(WalletText.kindLabel("rejoin"),"Mining rejoin \u00b7 exit");equal(WalletText.kindLabel("reactivation"),"Mining reactivation");equal(WalletText.kindLabel("contest"),"Sent PCOL");
                equal(WalletText.minedText("5","20","","","",""),"Accepted blocks this session: 5\nRegistration bond: 20 PCOL");
                equal(WalletText.minedText("5","20","4","16","120","320"),"Accepted blocks this session: 5\nRegistration bond: 20 PCOL\nBond held: 4 PCOL \u00b7 still to earn from mining: 16 PCOL\nLast reactivation: block 120 \u00b7 next one allowed from block 320");
                equal(WalletText.minedText("5","20","","","120",""),"Accepted blocks this session: 5\nRegistration bond: 20 PCOL\nLast reactivation: block 120");
                equal(WalletText.seatText(false,0,false,false,""),"");equal(WalletText.seatText(true,0,false,true,""),"");
                equal(WalletText.seatText(true,3,true,false,""),"All seats are taken: a registration replaces an inactive member (3 can be replaced now). That member's bond is refunded and it may return.");
                if(!WalletText.seatText(true,0,false,false,"").contains("none can be replaced yet"))throw new AssertionError("full set without a removable member");
                equal(WalletText.seatText(true,0,false,true,"140"),"Replaced or exited while every seat is taken: wait for the bond refund at block 140, then register again.");
                equal(String.join("|",WalletText.amountRow("rejoin","0")),"Amount|0 PCOL \u00b7 the bond stays locked");equal(String.join("|",WalletText.amountRow("reactivation","0")),"Amount|0 PCOL \u00b7 the bond stays locked");
                equal(String.join("|",WalletText.amountRow("registration","20")),"Bond|20 PCOL");equal(String.join("|",WalletText.amountRow("topup","5")),"Top-up|5 PCOL");equal(String.join("|",WalletText.amountRow("transfer","1")),"Amount|1 PCOL");
                equal(WalletText.rejoinNotice("rejoin","Stopped","The reactivation window passed."),"Mining rejoin \u00b7 Stopped: The reactivation window passed.");
                equal(WalletText.REGISTRY_LABEL,"Registry");equal(WalletText.rejoinTransactions("4"),"Transactions signed by this wallet: up to 4");
                equal(WalletText.rejoinNotice("rejoin","","x"),"x");equal(WalletText.rejoinNotice("status","Stopped","x"),"");
                equal(String.join("|",WalletText.replaceLines("0x02",new String[]{"a","b"},"n")),"Registration by replacement of 0x02|1. a|2. b|n");
                equal(String.join("|",WalletText.replaceLines("0x03",new String[0],"")),"Registration by replacement of 0x03");
                // The device role (owner decision of 2026-11-16): wallet only unless the engine says miner; the Mining tab
                // only for a miner; the wallet card never says mining is off on a device that never mines.
                if(WalletText.minerMode("")||WalletText.minerMode(null)||WalletText.minerMode("wallet")||WalletText.minerMode("Miner")||WalletText.minerMode("x")||!WalletText.minerMode("miner"))throw new AssertionError("minerMode");
                equal(String.join("|",WalletText.navTabs(false)),"Wallet|Activity|Settings");equal(String.join("|",WalletText.navTabs(true)),"Wallet|Activity|Mining|Settings");
                equal(WalletText.walletNote(false,false),"Your device is validating blocks. Wallet only: this device never mines.");equal(WalletText.walletNote(false,true),WalletText.walletNote(false,false));
                equal(WalletText.walletNote(true,true),"Your device is validating blocks. Mining is on.");equal(WalletText.walletNote(true,false),"Your device is validating blocks. Mining is off.");
                equal(WalletText.modeButton(WalletText.WALLET_ONLY,true),"\u2713  Wallet only");equal(WalletText.modeButton(WalletText.WALLET_AND_MINER,false),"Wallet and miner");
                equal(WalletText.MODE_TITLE,"Device role");
                if(!WalletText.MODE_WALLET.contains("validates every block")||!WalletText.MODE_WALLET.contains("never mines"))throw new AssertionError("wallet-only text");
                if(!WalletText.MODE_MINER.contains("Mining tab")||!WalletText.MODE_MINER.contains("only when you turn it on"))throw new AssertionError("miner text");
                if(!WalletText.MODE_SWITCH_BACK.contains("stops mining at once"))throw new AssertionError("switch-back text");
                if(!WalletText.MODE_OFFLINE.contains("Connect your wallet"))throw new AssertionError("offline text");
                // The role MainActivity keeps and the tab it shows (AndroidRoleWiring checks that it uses these helpers).
                equal(WalletText.storedMode("miner"),"miner");for(String m:new String[]{"","wallet","Miner","x"})equal(WalletText.storedMode(m),"wallet");equal(WalletText.storedMode(null),"wallet");
                equal(WalletText.visibleTab("Mining",false),"Wallet");equal(WalletText.visibleTab("Mining",true),"Mining");
                for(String t:new String[]{"Wallet","Activity","Settings"}){equal(WalletText.visibleTab(t,false),t);equal(WalletText.visibleTab(t,true),t);}
                // The engine's roleWarning reaches the wallet card and Settings only while wallet only.
                equal(WalletText.roleWarning(false,"registered"),"registered");equal(WalletText.roleWarning(true,"registered"),"");
                equal(WalletText.roleWarning(false,""),"");equal(WalletText.roleWarning(false,null),"");break;
            case "key-backup":
                // Passphrases cross as standard UTF-8 bytes built from char[] (never a String), files as raw bytes.
                char[] typed="p\u00e4ss \uD83D\uDE80 phrase".toCharArray();
                byte[] pass=KeyBackup.utf8(typed);
                if(!java.util.Arrays.equals(pass,"p\u00e4ss \uD83D\uDE80 phrase".getBytes(java.nio.charset.StandardCharsets.UTF_8)))throw new AssertionError("UTF-8 passphrase");
                String passHex=hexOf(pass);
                equal(Native.exportKey("home",pass),"{\"home\":\"home\",\"file\":\"\",\"pass\":\""+passHex+"\",\"replace\":\"\"}");
                byte[] file=new byte[98];for(int i=0;i<file.length;i++)file[i]=(byte)(i*7);
                equal(Native.inspectKeyBackup("home",file,pass),"{\"home\":\"home\",\"file\":\""+hexOf(file)+"\",\"pass\":\""+passHex+"\",\"replace\":\"\"}");
                equal(Native.importKey("home",file,pass,"0xabc"),"{\"home\":\"home\",\"file\":\""+hexOf(file)+"\",\"pass\":\""+passHex+"\",\"replace\":\"0xabc\"}");
                equal(Native.exportKey("home",new byte[0]),"{\"home\":\"home\",\"file\":\"\",\"pass\":\"\",\"replace\":\"\"}");
                byte[] maxFile=new byte[4096];
                if(!Native.inspectKeyBackup("home",maxFile,pass).contains(hexOf(maxFile)))throw new AssertionError("4096-byte file");
                bytesRejected(()->Native.exportKey("home",null));
                bytesRejected(()->Native.inspectKeyBackup("home",new byte[4097],pass));
                bytesRejected(()->Native.importKey("home",file,null,""));
                // The Java helpers: surrogates, bounds, characters, hex, wiping.
                if(KeyBackup.utf8(new char[]{'a','\uD800'})!=null||KeyBackup.utf8(new char[]{'\uDC00'})!=null)throw new AssertionError("unpaired surrogate");
                char[] longest=new char[1024];java.util.Arrays.fill(longest,'a');if(KeyBackup.utf8(longest).length!=1024)throw new AssertionError("1024 bytes");
                char[] tooLong=new char[1025];java.util.Arrays.fill(tooLong,'a');if(KeyBackup.utf8(tooLong)!=null)throw new AssertionError("over 1024 bytes");
                char[] wide=new char[342];java.util.Arrays.fill(wide,'\u0800');if(KeyBackup.utf8(wide)!=null)throw new AssertionError("over 1024 UTF-8 bytes");
                if(KeyBackup.characters("\uD83D\uDE80abc".toCharArray())!=4)throw new AssertionError("code points");
                if(!java.util.Arrays.equals(KeyBackup.fromHex("0x00ff10"),new byte[]{0,(byte)0xff,0x10})||KeyBackup.fromHex("0x0")!=null||KeyBackup.fromHex("zz")!=null)throw new AssertionError("hex");
                KeyBackup.wipe(typed);KeyBackup.wipe(pass);for(char c:typed)if(c!=0)throw new AssertionError("wipe chars");for(byte b:pass)if(b!=0)throw new AssertionError("wipe bytes");
                if(!KeyBackup.same("abc".toCharArray(),"abc".toCharArray())||KeyBackup.same("abc".toCharArray(),"abd".toCharArray()))throw new AssertionError("same");
                break;
            case "nul":rejected("home\0other");break;
            case "surrogate":rejected("home\uD800");break;
            case "amounts":
                // Wallet UX-01: grouping for display keeps every digit (no float, rounding, truncation or exponent).
                String[][] grouped={{"0","0"},{"999","999"},{"1000","1,000"},{"12500.6987765896","12,500.6987765896"},
                    {"1000000.123456789012345678","1,000,000.123456789012345678"},{"0.000000000000000001","0.000000000000000001"},
                    {"1000000000","1,000,000,000"},{"100.100000000000000000","100.100000000000000000"},
                    {"115792089237316195423570985008687907853269984665640564039457.584007913129639935","115,792,089,237,316,195,423,570,985,008,687,907,853,269,984,665,640,564,039,457.584007913129639935"}};
                for(String[] g:grouped)equal(WalletText.grouped(g[0]),g[1]);
                for(String other:new String[]{"—","","1e5","-1","1.0000000000000000001","١٢٣"})equal(WalletText.grouped(other),other);
                equal(WalletText.grouped(null),"");
                // Owner decision 5.1 (2027-01): the field takes only digits with '.' for decimals, in every language; this
                // replaces the earlier rule that also took the strict comma-grouped form ("1,000.5" read as 1000.5) outside
                // comma-decimal locales, since "1,500" can mean 1500 or 1.5. A grouped value is refused, never converted.
                for(String[] g:grouped){if(g[0].equals("0")?WalletText.typedAmount(g[0])!=null:!g[0].equals(WalletText.typedAmount(g[0])))throw new AssertionError("canonical "+g[0]);if(g[1].contains(",")&&WalletText.typedAmount(g[1])!=null)throw new AssertionError("a grouped amount was converted: "+g[1]);}
                String big="115792089237316195423570985008687907853269984665640564039457.584007913129639935";
                // {typed or pasted, the problem (null: accepted), the exact wei when accepted}
                String[][] rule={
                    {"1234567.5",null,"1234567500000000000000000"},{"0.000000000000000001",null,"1"},{"1",null,"1000000000000000000"},
                    {"0.123456789012345678",null,"123456789012345678"},{"007",null,"7000000000000000000"},{" 1000.5\t",null,"1000500000000000000000"},
                    {"\r\n1000\n",null,"1000000000000000000000"},{big,null,WalletText.U256_MAX.toString()},
                    {"1,500","comma",null},{"1,000.5","comma",null},{"1.000,5","comma",null},{"0,001","comma",null},{"1,00","comma",null},{",100","comma",null},{"100,","comma",null},{"1,234,567.5","comma",null},
                    {"١٢٣","digits",null},{"١٢٣٫٥","digits",null},{"۱۲۳","digits",null},{"１２３","digits",null},
                    {"1٫5","format",null},{"1 000","format",null},{"1'000","format",null},{"+1","format",null},{"-1","format",null},{".5","format",null},{"1.","format",null},
                    {"1e3","format",null},{"0x10","format",null},{"1.2.3","format",null},{"\u00a01000.5","format",null},{"1000.5\u00a0","format",null},{"\u20071000","format",null},
                    {"\u000b1000","format",null},{"1000\f","format",null},{"\u00001000","format",null},{"\u30001000","format",null},{"1000\n5","format",null},{"NaN","format",null},
                    {"1.1234567890123456789","decimals",null},{"0.0000000000000000001","decimals",null},
                    {"0","zero",null},{"0.0","zero",null},{"000","zero",null},{"0.000000000000000000","zero",null},
                    {"","empty",null},{"   ","empty",null},
                    {"115792089237316195423570985008687907853269984665640564039457.584007913129639936","large",null},{"1"+"0".repeat(60),"large",null},{"9".repeat(10000),"large",null},
                    // The engine's wallet::amount refuses text longer than 80 characters (wallet.rs), and only zeros at the
                    // start make an amount that long (60 whole digits, the point and 18 decimals are 79): refused here too,
                    // with its own correction, before anything is sent. 80 characters are accepted by both.
                    {"0".repeat(79)+"1",null,"1000000000000000000"},{"0"+big,null,WalletText.U256_MAX.toString()},
                    {"0".repeat(80)+"1","length",null},{"00"+big,"length",null},{"0".repeat(81),"zero",null}};
                for(java.util.Locale l:new java.util.Locale[]{java.util.Locale.US,java.util.Locale.GERMANY,java.util.Locale.FRANCE,new java.util.Locale("ar"),new java.util.Locale("ar","EG"),new java.util.Locale("fa","IR"),new java.util.Locale("hi","IN")}){
                    java.util.Locale.setDefault(l);
                    for(String[] r:rule){
                        String why=WalletText.amountProblem(r[0]);
                        if(r[1]==null?why!=null:!r[1].equals(why))throw new AssertionError(l+": "+r[0]+" -> "+why+", not "+r[1]);
                        String canonical=WalletText.typedAmount(r[0]),w=WalletText.wei(r[0]);
                        if(r[1]==null){equal(canonical,WalletText.trimmed(r[0]));equal(w,r[2]);}
                        else if(canonical!=null||w!=null)throw new AssertionError("refused but read: "+r[0]);
                    }
                }
                if(WalletText.amountProblem(null)!=null&&!"empty".equals(WalletText.amountProblem(null)))throw new AssertionError("null");
                if(WalletText.typedAmount(null)!=null||WalletText.wei(null)!=null)throw new AssertionError("null accepted");
                // MAX: the engine's canonical amount goes into the field unchanged, whatever the language, and that is what
                // Review reads: field = typedAmount(field), and its wei is the answer's amountWei.
                String[][] max={{"999","999000000000000000000"},{"1000","1000000000000000000000"},{"12500.5","12500500000000000000000"},
                    {"1234566.123456789012345678","1234566123456789012345678"},{"0.000000000000000001","1"},{big,WalletText.U256_MAX.toString()}};
                for(java.util.Locale l:new java.util.Locale[]{java.util.Locale.US,java.util.Locale.GERMANY,java.util.Locale.FRANCE,new java.util.Locale("ar")}){
                    java.util.Locale.setDefault(l);
                    for(String[] x:max){String field=WalletText.fieldAmount(x[0]);equal(field,x[0]);equal(WalletText.typedAmount(field),x[0]);equal(WalletText.wei(field),x[1]);}
                }
                java.util.Locale.setDefault(java.util.Locale.US);
                for(String bad:new String[]{"1,000"," 1","1.","0","1e3",null})if(WalletText.fieldAmount(bad)!=null)throw new AssertionError("MAX would fill "+bad);
                // While typing: no correction yet for what can still become an amount.
                for(String wait:new String[]{"","0","0.","0.0","12.","12"})if(WalletText.typingProblem(wait)!=null)throw new AssertionError("typing "+wait+": "+WalletText.typingProblem(wait));
                equal(WalletText.typingProblem("1,"),"comma");equal(WalletText.typingProblem("1a"),"format");equal(WalletText.typingProblem("٥"),"digits");equal(WalletText.typingProblem("1.0000000000000000001"),"decimals");
                // The corrections and the review's explanation, in English and Arabic.
                java.util.Set<String> seen=new java.util.HashSet<>();
                for(String p:new String[]{"empty","comma","digits","decimals","zero","large","length","format"})for(boolean ar:new boolean[]{false,true}){
                    String m=WalletText.amountMessage(p,ar);if(!seen.add(m))throw new AssertionError("repeated message "+m);
                    if(ar!=m.codePoints().anyMatch(c->c>=0x0600&&c<=0x06ff))throw new AssertionError("not in the UI language: "+m);
                }
                for(boolean ar:new boolean[]{false,true}){
                    if(!WalletText.amountMessage("comma",ar).contains("1,500")||!WalletText.amountMessage("comma",ar).contains("1234567.5"))throw new AssertionError("comma correction");
                    if(!WalletText.formatNote(ar).contains("1,234,567.5 PCOL")||!WalletText.formatNote(ar).contains("1234567.5 PCOL")||!WalletText.formatNote(ar).contains("','")||!WalletText.formatNote(ar).contains("'.'"))throw new AssertionError("format note");
                    if(!WalletText.inputRule(ar).contains("1234567.5")||WalletText.inputRule(ar).contains("1,"))throw new AssertionError("input rule");
                    if(!WalletText.amountMessage("length",ar).contains("80")||!WalletText.amountMessage("length",ar).contains("0001.5"))throw new AssertionError("length correction");
                }
                equal(WalletText.typingProblem("0".repeat(80)+"1"),"length");
                if(WalletText.MAX_AMOUNT_CHARS!=80)throw new AssertionError("the engine's limit");
                equal(WalletText.maxFilled("0.0000577775625"),"Maximum fee reserved: 0.0000577775625 PCOL. Review checks the amount and fee again before signing.");
                equal(WalletText.maxFilled("1234.5"),"Maximum fee reserved: 1,234.5 PCOL. Review checks the amount and fee again before signing.");
                if(!WalletText.fullAddress("0x"+"aB".repeat(20))||WalletText.fullAddress("0x"+"a".repeat(39))||WalletText.fullAddress("0x"+"g".repeat(40))||WalletText.fullAddress(null))throw new AssertionError("address");
                break;
            case "send-max":
                // Wallet UX-02: which MAX answer may fill the Send dialog.
                SendMax m=new SendMax();String to="0x"+"ab".repeat(20);
                m.request(to,"",to);m.accepted(7,"A");
                if(!m.answers(7)||!m.unchanged(to,"",to,to.toUpperCase().replace("0X","0x")))throw new AssertionError("the current answer");
                if(m.answers(7))throw new AssertionError("an answer is used once");
                // A newer press: the older answer (whenever it arrives) is stale.
                m.request(to,"",to);m.request(to,"",to);m.accepted(8,"A");m.accepted(9,"A");
                if(m.answers(8))throw new AssertionError("an older MAX answer filled the dialog");
                if(!m.answers(9))throw new AssertionError("the newest MAX answer");
                // Edited fields, another account, another recipient in the answer.
                m.request(to,"5",to);m.accepted(10,"A");
                if(m.unchanged(to,"6",to,to)||m.unchanged("0x"+"cd".repeat(20),"5",to,to)||m.unchanged(to,"5","0x"+"ef".repeat(20),to)||m.unchanged(to,"5",to,"0x"+"cd".repeat(20))||m.unchanged(to,"5",to,null))throw new AssertionError("a changed dialog");
                // Closed or reopened dialog, an engine refusal, a press never sent.
                m.request(to,"",to);m.accepted(11,"A");m.invalidate();if(m.answers(11)||m.waiting())throw new AssertionError("a closed dialog");
                m.request(to,"",to);if(!m.refused()||m.waiting())throw new AssertionError("a refused MAX");
                m.request(to,"",to);m.notSent();if(m.waiting())throw new AssertionError("a MAX never sent");
                m.request(to,"",to);m.accepted(12,"A");if(!m.answers(12))throw new AssertionError("ids still map after a refusal");
                if(m.answers(99))throw new AssertionError("an unknown id");
                // Bounded.
                for(int i=0;i<1000;i++){m.request(to,"",to);m.accepted(100+i,"A");}if(!m.answers(1099))throw new AssertionError("bounded but current");
                // A press the service never accepted (it went away): reset, and the next press maps to its own id.
                m.request(to,"",to);m.reset();m.request(to,"",to);m.accepted(2000,"A");if(!m.answers(2000))throw new AssertionError("after a reset");
                // Ids of an earlier engine run are forgotten when the run changes (they can repeat).
                m.request(to,"",to);m.accepted(3000,"A");m.request(to,"",to);m.accepted(3000,"B");if(!m.answers(3000))throw new AssertionError("the new run's id");
                m.request(to,"",to);m.accepted(3001,"B");m.invalidate();m.request(to,"",to);m.accepted(1,"C");if(m.answers(3001))throw new AssertionError("an old run's id");
                break;
            case "null":rejected(null);break;
            case "size-bound":
                String limit="a".repeat(1024*1024);
                equal(Native.command(limit),limit);
                rejected(limit+"a");
                rejected("\u0800".repeat(1024*1024/3+1));break;
            default:throw new AssertionError("unknown case");
        }
        System.out.println("PASS "+args[0]);
    }
}
'''


class AndroidJniStrings(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        configured = os.environ.get('POCOL_TEST_JAVA_HOME')
        javac = Path(configured) / 'bin/javac' if configured else shutil.which('javac')
        cc = shutil.which('cc')
        if not javac or not Path(javac).is_file() or not cc:
            raise unittest.SkipTest('Host JDK and C compiler required; set POCOL_TEST_JAVA_HOME')
        cls.jdk = Path(javac).resolve().parents[1]
        if not (cls.jdk / 'include/jni.h').is_file(): raise unittest.SkipTest('JDK JNI headers required')
        cls.temporary = tempfile.TemporaryDirectory(prefix='pocol-jni-test-')
        cls.addClassCleanup(cls.temporary.cleanup)
        cls.work = Path(cls.temporary.name)
        (cls.work / 'stub.c').write_text(STUB)
        (cls.work / 'JniBoundaryTest.java').write_text(HARNESS)
        source = ROOT / 'prototypes/pocol-android/app/src/main'
        subprocess.run([cc, '-shared', '-fPIC', '-Wall', '-Wextra', '-Werror',
            '-I'+str(cls.jdk/'include'), '-I'+str(cls.jdk/'include/linux'),
            str(source/'cpp/bridge.c'), str(cls.work/'stub.c'), '-o', str(cls.work/'libpocol_bridge.so')], check=True)
        subprocess.run([str(javac), '-encoding', 'UTF-8', '-d', str(cls.work),
            str(source/'java/org/pocol/node/Native.java'), str(source/'java/org/pocol/node/WalletText.java'),
            str(source/'java/org/pocol/node/KeyBackup.java'), str(source/'java/org/pocol/node/SendMax.java'),
            str(cls.work/'JniBoundaryTest.java')], check=True)

    def check(self, name):
        p = subprocess.run([str(self.jdk/'bin/java'), '-Xcheck:jni', '-Xmx64m',
            '-XX:ErrorFile='+str(self.work/'hs_err_pid%p.log'),
            '-Djava.library.path='+str(self.work), '-cp', str(self.work),
            'org.pocol.node.JniBoundaryTest', name], cwd=self.work, capture_output=True, text=True,
            encoding='utf-8', errors='replace', timeout=10)
        self.assertEqual(p.returncode, 0, p.stdout+p.stderr)
        self.assertIn('PASS '+name, p.stdout)

    def test_ascii_calls_keep_their_existing_contract(self): self.check('ascii')
    def test_standard_utf8_output_preserves_supplementary_characters(self): self.check('unicode-output')
    def test_java_argument_is_standard_utf8_for_rust(self): self.check('unicode-input')
    def test_utf8_width_boundaries_and_seeded_scalar_roundtrips(self): self.check('unicode-boundaries')
    def test_embedded_nul_cannot_truncate_a_native_argument(self): self.check('nul')
    def test_unpaired_surrogate_is_rejected(self): self.check('surrogate')
    def test_null_argument_raises_java_exception(self): self.check('null')
    def test_native_arguments_are_bounded_by_utf8_bytes(self): self.check('size-bound')
    def test_peer_diagnostics_and_upgrade_texts_follow_the_status_and_the_dry_run(self): self.check('wallet-text')
    def test_key_backup_bytes_cross_exactly_and_are_bounded(self): self.check('key-backup')
    def test_amounts_are_grouped_and_parsed_exactly(self): self.check('amounts')
    def test_only_the_open_dialogs_latest_max_answer_fills_it(self): self.check('send-max')


class AndroidBackupRules(unittest.TestCase):
    def test_no_app_data_leaves_through_cloud_backup_or_device_transfer(self):
        # allowBackup="false" stops cloud backup only. On Android 12+ device-to-device transfer reads
        # dataExtractionRules and would otherwise copy the raw key file to a new phone: one key on two devices.
        import xml.etree.ElementTree as ET
        android = '{http://schemas.android.com/apk/res/android}'
        main = ROOT / 'prototypes/pocol-android/app/src/main'
        app = ET.parse(main / 'AndroidManifest.xml').getroot().find('application')
        self.assertEqual(app.get(android + 'allowBackup'), 'false')
        self.assertEqual(app.get(android + 'fullBackupContent'), 'false', 'Android 8 to 11')
        self.assertEqual(app.get(android + 'dataExtractionRules'), '@xml/data_extraction_rules')
        rules = ET.parse(main / 'res/xml/data_extraction_rules.xml').getroot()
        domains = {'root', 'file', 'database', 'sharedpref', 'external',
                   'device_root', 'device_file', 'device_database', 'device_sharedpref'}
        for section in ('cloud-backup', 'device-transfer'):
            part = rules.find(section)
            self.assertIsNotNone(part, section)
            self.assertEqual(part.findall('include'), [], section)
            excluded = {e.get('domain') for e in part.findall('exclude') if e.get('path') == '.'}
            self.assertEqual(excluded, domains, section)


class AndroidRoleWiring(unittest.TestCase):
    """MainActivity needs the Android SDK, so no host test runs it. This pins, in its source, the role wiring the
    wallet-text case tests through the WalletText helpers: a wallet-only phone must never show the Mining tab."""
    @classmethod
    def setUpClass(cls):
        cls.src = (ROOT / 'prototypes/pocol-android/app/src/main/java/org/pocol/node/MainActivity.java').read_text(encoding='utf-8')

    def method(self, name):
        # Package-private since Stage 4 PR C2 for update (the emulator tests drive the real Settings screen).
        found = re.search(r'\n    (?:private )?void '+name+r'\(', self.src)
        start = found.start()+1
        end = self.src.find('\n    private ', start+1)
        return self.src[start:end]

    def test_the_cached_role_defaults_to_wallet_only(self):
        defaults = re.findall(r'getString\("appMode","([^"]*)"\)', self.src)
        self.assertEqual(defaults, [''], 'one cached role, defaulting to not miner')
        self.assertIn('private String appMode="";', self.src)
        self.assertIn('private boolean miner(){return WalletText.minerMode(appMode);}', self.src)

    def test_max_fills_the_canonical_amount_review_sends(self):
        # Owner decision 5.1 (2027-01), replacing the comma-decimal locale rule of the 2027-01 review (MAX filled the
        # grouped form, or the digits where the locale writes decimals with a comma): MAX fills the engine's canonical
        # amount unchanged in every language, only when it is the answer's exact wei, and Review sends what the field
        # holds by the one rule (WalletText.fieldAmount/wei/amountProblem, tested in 'amounts'). No locale is read.
        answer = self.src[self.src.index('private void maxAnswer('):]
        answer = answer[:answer.index('\n    private ')]
        self.assertIn('String field=WalletText.fieldAmount(Json.str(a.response,"amount"));', answer)
        self.assertIn('WalletText.wei(field).equals(Json.str(a.response,"amountWei"))', answer)
        self.assertIn('sendAmount.setText(field);', answer)
        self.assertNotIn('grouped(', answer)
        send = self.src[self.src.index('    private void send(){'):self.src.index('    private void maxAnswer(')]
        self.assertIn('String typed=amount.getText().toString(),problem=WalletText.amountProblem(typed);', send)
        self.assertIn('"amount",WalletText.typedAmount(typed)),"general"', send)
        for locale in ('Locale.getDefault', 'DecimalFormatSymbols', 'commaDecimal', 'maxField', 'NumberFormat'):
            self.assertNotIn(locale, self.src, 'no locale-dependent amount rule')

    def test_the_tabs_follow_the_role(self):
        render = self.method('render')
        self.assertIn('tab=WalletText.visibleTab(tab,miner());', render)
        self.assertLess(render.index('WalletText.visibleTab'), render.index('wallet();'), 'the tab is fixed before it is built')
        self.assertIn('String[] names=WalletText.navTabs(miner());', render)
        self.assertNotRegex(self.src, r'"Mining"\s*,\s*"Settings"', 'no fixed tab list with Mining')
        self.assertEqual(len(re.findall(r'\bmining\(\);', self.src)), 1, 'the Mining tab is built from the tab switch only')
        self.assertIn('else if(tab.equals("Mining")) mining();', render)

    def test_manage_mining_only_for_a_miner(self):
        self.assertEqual(self.src.count('"Manage mining"'), 1)
        self.assertIn('else if(miner())button(status,"Manage mining"', self.method('wallet'))

    def test_the_engine_role_is_cached_and_re_rendered(self):
        update = self.method('update')
        self.assertIn('String mode=WalletText.storedMode(v.optString("appMode"));', update)
        self.assertIn('if(!mode.equals(appMode)){appMode=mode;getPreferences(MODE_PRIVATE).edit().putString("appMode",mode).apply();render();}', update)
        self.assertIn('if(service==null||!snapshot.has("appMode")){notice(WalletText.MODE_OFFLINE);return;}', self.method('setMode'))
        # A repeated choice is skipped only while the engine reports the role saved, so a failed save can be retried.
        self.assertIn('if(mode.equals(appMode)&&snapshot.optBoolean("appModeSaved",true))return;', self.method('setMode'))

    def test_the_registered_warning_is_shown_outside_the_mining_tab(self):
        self.assertIn('walletWarning=warning(status);', self.method('wallet'))
        self.assertIn('modeWarning=warning(role);', self.method('settings'))
        show = self.method('showSnapshot')
        self.assertIn('WalletText.roleWarning(miner(),snapshot.optString("roleWarning"))', show)
        self.assertIn('for(TextView w:new TextView[]{walletWarning,modeWarning})if(w!=null){w.setText(roleWarning);w.setVisibility(roleWarning.isEmpty()?View.GONE:View.VISIBLE);}', show)
        self.assertLess(show.index('roleWarning'), show.index('if(service==null){headerStatus'), 'set before the offline return')
        self.assertIn('walletWarning=null;modeWarning=null;', self.method('render'))

    def test_the_send_rule_and_correction_follow_the_current_language(self):
        # Owner decision 5.1, the language changed while Send is open (the presence prompt has a language button): each
        # correction also sets the input rule and the direction of both views from the current UI language, so the
        # dialog never mixes an Arabic correction with an English rule or a left-to-right layout (emulator numberFormat).
        show = self.method('showAmountProblem')
        self.assertIn('boolean arabic=PresenceText.arabic();', show)
        self.assertIn('rule.setText(WalletText.inputRule(arabic));rule.setLayoutDirection(dir);error.setLayoutDirection(dir);', show)
        self.assertIn('WalletText.amountMessage(problem,arabic)', show)
        send = self.src[self.src.index('    private void send(){'):self.src.index('    private void maxAnswer(')]
        self.assertEqual(send.count('showAmountProblem(rule,error,'), 2, 'while typing and at Review')


class WalletTexts(unittest.TestCase):
    def test_the_windows_wallet_shows_the_android_texts(self):
        # Plan §5: both wallets tell a lagging node the same thing.
        java = (ROOT / 'prototypes/pocol-android/app/src/main/java/org/pocol/node/WalletText.java').read_text(encoding='utf-8')
        windows = (ROOT / 'prototypes/pocol-windows/Wallet.cs').read_text(encoding='utf-8')
        texts = [s for s in re.findall(r'"((?:[^"\\]|\\.)*)"', java) if len(s) > 12]
        self.assertGreaterEqual(len(texts), 7)
        for text in texts:
            self.assertIn(text, windows)

    def test_the_windows_send_window_checks_pastes_whole_and_follows_the_language(self):
        # WPF keeps only the first line of a paste into a single-line box; the amount box's paste handler checks the
        # whole pasted text instead (Wallet.Pasted, tested in WalletUxTests.Amounts and NumberFormat).
        windows = (ROOT / 'prototypes/pocol-windows/Wallet.cs').read_text(encoding='utf-8')
        send = windows[windows.index(' internal Window SendWindow(){'):windows.index(' void MaxAnswer(')]
        self.assertIn('DataObject.AddPastingHandler(amount,', send)
        self.assertIn('Pasted(amount.Text,amount.SelectionStart,amount.SelectionLength,', send)
        self.assertIn('e.CancelCommand();', send)
        show = windows[windows.index(' static void ShowAmountProblem('):]
        show = show[:show.index('\n }\n')]
        self.assertIn('bool arabic=PresenceText.Arabic;', show)
        self.assertIn('rule.Text=InputRule(arabic);rule.FlowDirection=dir;error.FlowDirection=dir;', show)
        self.assertEqual(send.count('ShowAmountProblem(rule,error,'), 3, 'while typing, at Review and for a refused paste')


if __name__ == '__main__': unittest.main()
