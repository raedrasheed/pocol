package org.pocol.node;

/** Wallet UX-02: which `max_send` answer may still fill the Send dialog (main thread only; no Android types, so the
 *  host JVM test covers it). Each MAX press is a request token; the service accepts each MAX command with a request id
 *  in the order sent (C2: one service thread), so ids map to tokens. An answer fills the dialog only when it answers
 *  the latest MAX of the dialog still open, and the recipient, the amount text and the account are those of that press
 *  (and the answer is for that recipient). Closing the dialog, editing either field, another press, an engine restart
 *  (the C2 run: answered as restarted) or another account make every outstanding answer stale. */
final class SendMax {
    static final int MAX_KEPT=32;
    private long next=1,current;
    private String to="",amount="",account="",run="";
    private final java.util.ArrayDeque<Long> unaccepted=new java.util.ArrayDeque<>();
    private final java.util.LinkedHashMap<Long,Long> byId=new java.util.LinkedHashMap<>();
    /** MAX pressed in the open dialog: its recipient and amount text and the account now. */
    long request(String to,String amount,String account){
        current=next++;this.to=to;this.amount=amount;this.account=account;unaccepted.add(current);
        while(unaccepted.size()>MAX_KEPT)unaccepted.poll();
        return current;
    }
    /** The press just recorded was not handed to the service (none connected, a request still pending). */
    void notSent(){Long t=unaccepted.pollLast();if(t!=null&&t==current)current=0;}
    /** The service accepted the oldest unaccepted MAX command with request id `id` in engine run `run` (ids of an
     *  earlier run can repeat, so they are forgotten when the run changes). */
    void accepted(long id,String run){
        if(!this.run.equals(run)){byId.clear();this.run=run==null?"":run;}
        Long t=unaccepted.poll();if(t!=null&&id>0){byId.put(id,t);while(byId.size()>MAX_KEPT)byId.remove(byId.keySet().iterator().next());}
    }
    /** The service went away: commands it never accepted will not be, and nothing outstanding fills the dialog. */
    void reset(){current=0;unaccepted.clear();byId.clear();}
    /** The service refused the oldest unaccepted MAX command at once: whether it was the dialog's current one (which then
     *  waits for nothing). */
    boolean refused(){Long t=unaccepted.poll();boolean mine=t!=null&&t==current;if(mine)current=0;return mine;}
    /** The dialog closed, a field was edited, the account or engine changed: no outstanding answer fills it. */
    void invalidate(){current=0;}
    boolean waiting(){return current!=0;}
    /** The answer to request `id` arrived: whether it is the dialog's current request (which then waits for nothing). */
    boolean answers(long id){Long t=byId.remove(id);boolean mine=t!=null&&t==current;if(mine)current=0;return mine;}
    /** The dialog still shows what MAX was pressed for, and the answer is for that recipient. */
    boolean unchanged(String to,String amount,String account,String answerTo){
        return this.to.equals(to)&&this.amount.equals(amount)&&this.account.equals(account)&&answerTo!=null&&answerTo.equalsIgnoreCase(to);
    }
}
