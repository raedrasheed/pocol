package org.pocol.node;
/** User-facing texts for peer diagnostics, network upgrades (plan §5), key backup, the device role and the mining card and reviews. No Android types, so the host JVM test
 *  (deploy/standalone/test_android_jni.py) covers them; the Windows wallet shows the same texts. */
final class WalletText {
    static final String CONSENSUS_REFUSED="Peers use a different network configuration: apply the published network upgrade file (Settings → Upgrade) or update PoCol.";
    static final String LOOKING="Looking for peers. Your balance may be out of date.";
    /** While no peer is connected: consensus refusals, with the node's last reason (VA-SPEC §2.5, attack A2-6). */
    static String peerNote(long consensusRefused,String reason){
        if(consensusRefused>0)return reason==null||reason.isEmpty()?CONSENSUS_REFUSED:CONSENSUS_REFUSED+"\n"+reason;
        return LOOKING;
    }
    /** One line per fork entry an upgrade file appends. */
    static String activation(String version,String height){
        return "Consensus version "+version+" at block "+height;
    }
    /** The notice for an inspected file that is already applied ("none"), or after a saved rebind or activation. */
    static String outcome(String change){
        switch(change){
            case "none":return "Already applied";
            case "rebind":return "Release update: consensus rules and schedule unchanged — saved; you can connect now";
            default:return "Network upgrade saved. Connect your wallet when the coordinated release is ready.";
        }
    }
    /** Key backup (CRY-02): the same texts in both wallets. The format is pocold's keyfile::backup. */
    static final String BACKUP_INFO="Back up your key to an encrypted file. Anyone with the file and its passphrase controls your PCOL. Without a backup, a lost device, a reset or an uninstall loses the account for good.";
    static final String BACKUP_PASSPHRASE="Choose a passphrase of at least 12 characters that is not a repeated pattern, a sequence or a common password. It is never stored: if you forget it, the backup cannot be opened.";
    static final String BACKUP_STORE="Keep the file and the passphrase in different places. Never share either one, and never send them to anyone who asks.";
    static final String BACKUP_SAVED="Encrypted key backup saved. Keep it and its passphrase apart.";
    static final String RESTORE_REPLACE="Restoring replaces the account this wallet uses now. Its key file is kept in the wallet folder, but move its funds first if you have no backup of it.";
    static final String RESTORE_MINING="Stop mining on any other device that uses the restored key: two devices mining with one key can lose the bond.";
    static final String KEY_DISCONNECT="Disconnect the wallet before backing up or restoring its key.";
    static final String PASSPHRASE_MISMATCH="The passphrases differ. Nothing was saved.";
    /** The notice after a restore (`import-key`): the account is unchanged, or the wallet now uses `address`. */
    static String restored(boolean changed,String address){
        return changed?"Key restored. This wallet now uses account "+address+".":"This backup holds the account this wallet already uses.";
    }
    /** Activity rows: the engine's transaction kinds (a registration by replacement is a "registration"). */
    static String kindLabel(String kind){
        switch(kind){
            case "registration":return "Mining registration";
            case "rejoin":return "Mining rejoin · exit";
            case "reactivation":return "Mining reactivation";
            case "topup":return "Bond top-up";
            default:return "Sent PCOL";
        }
    }
    /** The mining card: blocks and bond, and on the v3 network the bond an accruing record still earns from its mining
     *  rewards (no deadline) and the reactivation clock (V3-09): the last reactivation, and the next allowed height only
     *  while it is still ahead (the engine leaves allowedFrom out once it has passed). Empty strings leave a line or part
     *  out. */
    static String minedText(String blocks,String bond,String bondHeld,String remaining,String lastAt,String allowedFrom){
        String text="Accepted blocks this session: "+blocks+"\nRegistration bond: "+bond+" PCOL";
        if(!remaining.isEmpty())text+="\nBond held: "+bondHeld+" PCOL · still to earn from mining: "+remaining+" PCOL";
        if(!lastAt.isEmpty())text+="\nLast reactivation: block "+lastAt+(allowedFrom.isEmpty()?"":" · next one allowed from block "+allowedFrom);
        return text;
    }
    /** The full set (v3 network: every seat taken). `refundAt` non-empty: this account is out of the active set while the set
     *  is full (replaced by a newcomer, or exited), so it cannot reactivate and waits for its bond refund (the engine's rejoin
     *  step "full"). Otherwise, for an identity without a record, whether a registration replaces an inactive member
     *  (seatsFull, removableSeats, registerReplaces). Empty when nothing applies. */
    static String seatText(boolean seatsFull,long removable,boolean replaces,boolean registered,String refundAt){
        if(!refundAt.isEmpty())return "Replaced or exited while every seat is taken: wait for the bond refund at block "+refundAt+", then register again.";
        if(!seatsFull||registered)return "";
        return replaces?"All seats are taken: a registration replaces an inactive member ("+removable+" can be replaced now). That member's bond is refunded and it may return."
            :"All seats are taken and every member mined or joined recently, so none can be replaced yet. Try again later.";
    }
    /** The review's amount row {label, value} for a quote of `kind`. A rejoin or reactivation moves no PCOL and keeps the
     *  bond locked (the Windows wallet's text). */
    static String[] amountRow(String kind,String amount){
        switch(kind){
            case "rejoin":case "reactivation":return new String[]{"Amount",amount+" PCOL · the bond stays locked"};
            case "registration":return new String[]{"Bond",amount+" PCOL"};
            case "topup":return new String[]{"Top-up",amount+" PCOL"};
            default:return new String[]{"Amount",amount+" PCOL"};
        }
    }
    /** The rejoin review's address label and transaction line (the Windows wallet's ReviewRejoin): the Registry receives
     *  the calls, and the quote's `transactions` is the most this wallet signs for it (the exit, if any, and the
     *  reactivation attempts). */
    static final String REGISTRY_LABEL="Registry";
    static String rejoinTransactions(String count){return "Transactions signed by this wallet: up to "+count;}
    /** A rejoin engine message (type "rejoin": the Scheduled answer to Confirm, and the Reactivating, Retrying, Rejoined and
     *  Stopped events of a running rejoin) as one notice; empty for any other message. */
    static String rejoinNotice(String type,String state,String message){
        if(!type.equals("rejoin"))return "";
        return state.isEmpty()?message:"Mining rejoin · "+state+": "+message;
    }
    /** FN-2b C4: what a registration by replacement states (the quote's replacing.victim, steps and note). */
    static java.util.List<String> replaceLines(String victim,String[] steps,String note){
        java.util.List<String> lines=new java.util.ArrayList<>();
        lines.add("Registration by replacement of "+victim);
        for(int i=0;i<steps.length;i++)lines.add((i+1)+". "+steps[i]);
        if(!note.isEmpty())lines.add(note);
        return lines;
    }
    /** The device role (owner decision of 2026-11-16), chosen in Settings: wallet only (the default) or wallet and miner.
     *  Both run the local node that validates blocks; only the miner role shows the Mining tab, and the engine refuses
     *  every mining action in wallet-only mode. Only the engine's appMode of miner counts: a missing or unknown value is
     *  wallet only. */
    static final String MODE_TITLE="Device role";
    static final String WALLET_ONLY="Wallet only";
    static final String WALLET_AND_MINER="Wallet and miner";
    static final String MODE_WALLET="Wallet only: this device runs its own local node, which validates every block and your balance, and it never mines.";
    static final String MODE_MINER="Wallet and miner: the Mining tab appears, and mining starts only when you turn it on there with an eligible registered account.";
    static final String MODE_SWITCH_BACK="Switching back to wallet only stops mining at once. You can change the role at any time.";
    static final String MODE_OFFLINE="Connect your wallet to change the device role.";
    static boolean minerMode(String appMode){return "miner".equals(appMode);}
    /** The role the activity keeps from the engine's appMode (a display-only copy; anything but miner is wallet). */
    static String storedMode(String appMode){return minerMode(appMode)?"miner":"wallet";}
    /** The tab to show: wallet only has no Mining tab, so it falls back to the Wallet tab. */
    static String visibleTab(String tab,boolean miner){return "Mining".equals(tab)&&!miner?"Wallet":tab;}
    /** The engine's roleWarning (a registered member that is wallet only earns no rewards and can be replaced), shown on
     *  the wallet card and the Settings role card, since wallet only has no Mining tab; nothing in the miner role. */
    static String roleWarning(boolean miner,String warning){return miner||warning==null?"":warning;}
    /** The navigation tabs: the Mining tab only for a miner. */
    static String[] navTabs(boolean miner){return miner?new String[]{"Wallet","Activity","Mining","Settings"}:new String[]{"Wallet","Activity","Settings"};}
    /** The wallet card's line while peers are connected. */
    static String walletNote(boolean miner,boolean miningOn){
        return miner?"Your device is validating blocks. Mining is "+(miningOn?"on.":"off."):"Your device is validating blocks. Wallet only: this device never mines.";
    }
    /** Wallet UX-01: a PCOL amount for display, the whole part grouped by thousands with commas (12,500.6987765896).
     *  Only the engine's canonical form (ASCII digits, optionally a point and 1 to 18 digits) is grouped, by string
     *  operations alone: every digit is kept (no float, rounding, truncation or exponent). Anything else ("—", an empty
     *  value) is shown as it is. */
    static String grouped(String amount){
        if(amount==null)return "";
        if(!amount.matches("[0-9]+(\\.[0-9]{1,18})?"))return amount;
        int dot=amount.indexOf('.');String whole=dot<0?amount:amount.substring(0,dot),rest=dot<0?"":amount.substring(dot);
        StringBuilder out=new StringBuilder(amount.length()+whole.length()/3);
        for(int i=0;i<whole.length();i++){if(i>0&&(whole.length()-i)%3==0)out.append(',');out.append(whole.charAt(i));}
        return out.append(rest).toString();
    }
    /** Owner decision 5.1 (2027-01), one number format on Android and Windows, whatever the device language:
     *  digits 0-9 only; the amount field and MAX take digits without thousands separators and '.' for decimals
     *  (1234567.5); balances, activity, reviews and confirmations show ',' between thousands and '.' for decimals
     *  (1,234,567.5 PCOL, `grouped`); up to 18 decimals, exact (string and BigInteger work only, no floating point).
     *  The field's text is the exact value the engine receives; nothing typed or pasted is converted. */
    static final java.math.BigInteger U256_MAX=java.math.BigInteger.ONE.shiftLeft(256).subtract(java.math.BigInteger.ONE);
    /** The engine's wallet::amount refuses a longer amount text (wallet.rs), so the field refuses it first, with its own
     *  correction. An amount without zeros at the start has at most 79 (60 whole digits, the point, 18 decimals). */
    static final int MAX_AMOUNT_CHARS=80;
    /** The canonical amount the engine receives for what was typed or pasted (only ASCII space, tab, CR and LF around it
     *  dropped), or null when `amountProblem` names a problem. */
    static String typedAmount(String typed){return amountProblem(typed)==null?trimmed(typed):null;}
    /** Why a typed or pasted amount is refused, or null when it is accepted: "empty", "comma" (any comma: "1,500" could
     *  mean 1500 or 1.5, so it is never read as either), "digits" (digits other than 0-9, such as Arabic-Indic ones),
     *  "decimals" (more than 18), "zero", "large" (more than the largest U256 in wei), "length" (more than
     *  MAX_AMOUNT_CHARS characters: only zeros at the start make an amount that long) or "format" (anything else: other
     *  separators, spaces inside, signs, exponents, a bare point). */
    static String amountProblem(String typed){
        String t=typed==null?"":trimmed(typed);
        if(t.isEmpty())return "empty";
        if(t.indexOf(',')>=0)return "comma";
        for(int i=0;i<t.length();i++){char c=t.charAt(i);if(Character.isDigit(c)&&(c<'0'||c>'9'))return "digits";}
        if(!t.matches("[0-9]+(\\.[0-9]+)?"))return "format";
        int dot=t.indexOf('.');if(dot>=0&&t.length()-dot-1>18)return "decimals";
        if((dot<0?t:t.substring(0,dot)).replaceFirst("^0+","").length()>60)return "large";
        java.math.BigInteger w=new java.math.BigInteger(weiDigits(t));
        if(w.signum()==0)return "zero";
        if(w.compareTo(U256_MAX)>0)return "large";
        return t.length()>MAX_AMOUNT_CHARS?"length":null;
    }
    /** While typing: the same problems, except none yet for an empty field, a zero (0, 0., 0.0: the digits may follow) or
     *  a number still waiting for its decimals (12.); Review reports those. */
    static String typingProblem(String typed){
        String p=amountProblem(typed);
        if(p==null||p.equals("empty")||p.equals("zero"))return null;
        return p.equals("format")&&trimmed(typed).matches("[0-9]+\\.")?null:p;
    }
    /** The exact value in wei of an accepted amount, as decimal digits (null when refused). */
    static String wei(String amount){return typedAmount(amount)==null?null:new java.math.BigInteger(weiDigits(trimmed(amount))).toString();}
    private static String weiDigits(String t){int dot=t.indexOf('.');String whole=dot<0?t:t.substring(0,dot),frac=dot<0?"":t.substring(dot+1);StringBuilder b=new StringBuilder(whole).append(frac);for(int i=frac.length();i<18;i++)b.append('0');return b.toString();}
    /** What MAX puts in the amount field for the engine's canonical `amount`: that amount unchanged (no grouping, in
     *  every language), so the same dialog's Review receives exactly it; null when it is not one the field accepts. */
    static String fieldAmount(String amount){return amount!=null&&amount.equals(typedAmount(amount))?amount:null;}
    /** Only space, tab, CR and LF around a typed or pasted amount are dropped, as on Windows (String.trim() would also
     *  drop other control characters, .NET Trim() other Unicode spaces such as U+00A0): anything else stays and is refused. */
    static String trimmed(String s){int a=0,b=s.length();while(a<b&&" \t\r\n".indexOf(s.charAt(a))>=0)a++;while(b>a&&" \t\r\n".indexOf(s.charAt(b-1))>=0)b--;return s.substring(a,b);}
    /** The correction shown for `problem` (amountProblem), in the UI language: English or Arabic. */
    static String amountMessage(String problem,boolean arabic){
        String[] m;
        switch(problem==null?"":problem){
            case "empty":m=new String[]{"Enter an amount.","أدخل المبلغ."};break;
            case "comma":m=new String[]{"Commas are not accepted in the amount: 1,500 could mean 1500 or 1.5. Type digits only, with a point for decimals, for example 1234567.5.","لا تُقبل الفواصل في المبلغ: قد تعني 1,500 إما 1500 أو 1.5. اكتب الأرقام فقط، مع نقطة للكسور العشرية، مثل 1234567.5."};break;
            case "digits":m=new String[]{"Use the digits 0123456789 only, with a point for decimals, for example 1234567.5.","استخدم الأرقام 0123456789 فقط، مع نقطة للكسور العشرية، مثل 1234567.5."};break;
            case "decimals":m=new String[]{"Use at most 18 decimal places.","استخدم 18 منزلة عشرية على الأكثر."};break;
            case "zero":m=new String[]{"Enter an amount greater than zero.","أدخل مبلغًا أكبر من الصفر."};break;
            case "large":m=new String[]{"This amount is too large.","هذا المبلغ كبير جدًا."};break;
            case "length":m=new String[]{"This amount has more than 80 characters. Remove the zeros at the start, for example 0001.5 is 1.5.","يزيد هذا المبلغ على 80 حرفًا. احذف الأصفار في بدايته، فمثلًا 0001.5 هو 1.5."};break;
            default:m=new String[]{"Enter the amount in digits with a point for decimals and no thousands separators, signs or spaces, for example 1234567.5.","أدخل المبلغ بالأرقام مع نقطة للكسور العشرية ودون فواصل للآلاف أو إشارات أو مسافات، مثل 1234567.5."};
        }
        return m[arabic?1:0];
    }
    /** The Send dialog's input rule under the amount, in the UI language. */
    static String inputRule(boolean arabic){return arabic?"اكتب الأرقام فقط، مع نقطة للكسور العشرية ودون فواصل للآلاف، مثل 1234567.5.":"Type digits only, with a point for decimals and no thousands separators, for example 1234567.5.";}
    /** The review's explanation of the displayed form, in the UI language. */
    static String formatNote(boolean arabic){return arabic?"في المبالغ المعروضة تفصل الفاصلة ',' بين الآلاف وتدل النقطة '.' على الكسور العشرية: 1,234,567.5 PCOL تعني 1234567.5 PCOL.":"In the amounts shown, ',' separates thousands and '.' marks decimals: 1,234,567.5 PCOL means 1234567.5 PCOL.";}
    /** A MAX answer whose amount and amountWei disagree fills nothing. */
    static String maxInconsistent(boolean arabic){return arabic?"أعطى MAX إجابة غير متسقة، لذا لم يُملأ أي شيء. أدخل المبلغ بنفسك.":"MAX gave an inconsistent answer, so nothing was filled in. Enter the amount yourself.";}
    /** Wallet UX-02: the Send dialog's MAX button. */
    static final String MAX_LABEL="MAX";
    static final String MAX_NOTE="MAX fills in your spendable balance less the maximum network fee, which stays reserved. You can still edit the amount; Review checks it again.";
    static final String MAX_UNAVAILABLE="Connect your wallet and enter a full 0x recipient address to use MAX.";
    static String maxFilled(String fee){return "Maximum fee reserved: "+grouped(fee)+" PCOL. Review checks the amount and fee again before signing.";}
    /** A full 0x address (the engine checks the rest: zero, reserved, contracts). */
    static boolean fullAddress(String to){return to!=null&&to.trim().matches("0x[0-9a-fA-F]{40}");}
    /** A role button's label: the selected role is marked. */
    static String modeButton(String label,boolean selected){return selected?"\u2713  "+label:label;}
    private WalletText(){}
}
