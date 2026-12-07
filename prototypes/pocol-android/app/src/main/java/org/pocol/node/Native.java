package org.pocol.node;
final class Native {
    static { System.loadLibrary("pocol_bridge"); }
    static native String identity(String home);
    static native String importNetwork(String home, String path);
    static native String inspectNetwork(String path);
    static native String upgradeNetwork(String home, String path);
    static native String inspectUpgrade(String home, String path);
    static native String run(String home);
    static native String status();
    static native String command(String json);
    static native void stop();
    /** Key backup (pocold keyfile::backup): passphrases and files cross as byte arrays the caller wipes. Only the
     *  backup's ciphertext comes back (`backup`, hex); the key itself never reaches Java. */
    static native String exportKey(String home, byte[] passphrase);
    static native String inspectKeyBackup(String home, byte[] backup, byte[] passphrase);
    static native String importKey(String home, byte[] backup, byte[] passphrase, String replace);
    /** Stage 4 PR C2 (A6): renames `from` to `to` inside the directory open as `dirfd`, never replacing an existing name
     *  (bridge.c: renameat2 RENAME_NOREPLACE where allowed and available, else a locked check and renameat). Returns 0 or
     *  an errno value (EEXIST: the name is taken). */
    static native int publishNoReplace(int dirfd, String from, String to, boolean renameat2);
    private Native() {}
}
