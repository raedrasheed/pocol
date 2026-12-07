/* Stage 4 PR C2 (owner decision C2 A6): the bridge's no-replace publication (pocol_publish_noreplace in
 * prototypes/pocol-android/app/src/main/cpp/bridge.c) on the host, built and run by test_android_presence.py:
 * both paths (renameat2 RENAME_NOREPLACE, and the locked check and renameat used below API 30), collisions, a link at
 * the target name, invalid names, and many processes publishing at once. HOST (glibc, Linux); the emulator job runs the
 * same code under Android's SELinux and seccomp. Usage: test_android_publish <empty work directory>. */
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

int pocol_publish_noreplace(int dirfd, const char *from, const char *to, int allow_renameat2);
__attribute__((unused)) static int failures;
#define CHECK(c, ...) do { if (!(c)) { failures++; printf("FAIL "); printf(__VA_ARGS__); printf("\n"); } } while (0)

__attribute__((unused)) static int fresh(const char *root, const char *name) {
    char p[4096]; snprintf(p, sizeof p, "%s/%s", root, name);
    if (mkdir(p, 0700) != 0) { perror(p); exit(2); }
    return open(p, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
}
__attribute__((unused)) static void put(int dir, const char *name, const char *text) {
    int f = openat(dir, name, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600);
    if (f < 0) { perror(name); exit(2); }
    if (write(f, text, strlen(text)) != (ssize_t)strlen(text)) exit(2);
    close(f);
}
__attribute__((unused)) static int read_is(int dir, const char *name, const char *text) {
    char b[256] = {0}; int f = openat(dir, name, O_RDONLY | O_NOFOLLOW | O_CLOEXEC); if (f < 0) return 0;
    ssize_t n = read(f, b, sizeof b - 1); close(f); return n >= 0 && strcmp(b, text) == 0;
}
__attribute__((unused)) static int count(int dir, const char *prefix) {
    int d = dup(dir); DIR *it = fdopendir(d); struct dirent *e; int n = 0;
    rewinddir(it);
    while ((e = readdir(it))) if (strncmp(e->d_name, prefix, strlen(prefix)) == 0) n++;
    closedir(it); return n;
}
/* Publishes `tmp` under prefix<n> for the first free n, as OsIncoming does. */
__attribute__((unused)) static int publish_next(int dir, const char *tmp, int allow) {
    char name[64];
    for (int n = 1; n < 100000; n++) {
        snprintf(name, sizeof name, "observers.%d.json", n);
        int e = pocol_publish_noreplace(dir, tmp, name, allow);
        if (e == 0) return n;
        if (e != EEXIST) return -e;
    }
    return -EEXIST;
}
__attribute__((unused)) static void paths(const char *root, const char *label, int allow) {
    char sub[64]; snprintf(sub, sizeof sub, "paths-%s", label);
    int d = fresh(root, sub);
    put(d, ".pocol-dl-a.tmp", "first");
    CHECK(pocol_publish_noreplace(d, ".pocol-dl-a.tmp", "observers.1.json", allow) == 0, "%s: a free name", label);
    CHECK(read_is(d, "observers.1.json", "first") && faccessat(d, ".pocol-dl-a.tmp", F_OK, AT_SYMLINK_NOFOLLOW) != 0, "%s: moved", label);
    put(d, ".pocol-dl-b.tmp", "second");
    CHECK(pocol_publish_noreplace(d, ".pocol-dl-b.tmp", "observers.1.json", allow) == EEXIST, "%s: a taken name", label);
    CHECK(read_is(d, "observers.1.json", "first") && read_is(d, ".pocol-dl-b.tmp", "second"), "%s: the existing file was replaced", label);
    CHECK(symlinkat("/nonexistent-target", d, "observers.2.json") == 0, "symlink");
    CHECK(pocol_publish_noreplace(d, ".pocol-dl-b.tmp", "observers.2.json", allow) == EEXIST, "%s: a dangling link at the name", label);
    char t[16] = {0}; CHECK(readlinkat(d, "observers.2.json", t, sizeof t - 1) > 0, "%s: the link was replaced", label);
    CHECK(pocol_publish_noreplace(d, ".pocol-dl-b.tmp", "observers.3.json", allow) == 0 && read_is(d, "observers.3.json", "second"), "%s: the next name", label);
    const char *bad[] = {"a/b", "..", ".", "", "../observers.9.json"};
    for (unsigned i = 0; i < sizeof bad / sizeof *bad; i++) CHECK(pocol_publish_noreplace(d, "x", bad[i], allow) == EINVAL && pocol_publish_noreplace(d, bad[i], "x", allow) == EINVAL, "%s: name '%s' accepted", label, bad[i]);
    int f = openat(d, "observers.1.json", O_RDONLY | O_CLOEXEC);
    CHECK(pocol_publish_noreplace(f, "observers.1.json", "x", allow) == ENOTDIR, "%s: a file descriptor that is not a directory", label);
    CHECK(pocol_publish_noreplace(-1, "a", "b", allow) == EINVAL, "%s: no descriptor", label);
    close(f); close(d);
    printf("ok   %s path: free name, taken name and dangling link refused (nothing replaced), next index, invalid names\n", label);
}
/* `procs` processes each publish `each` documents with distinct contents into one directory at once. Each process
 * reports how many publications it saw succeed, through a pipe; `*bad` counts the processes that failed (an error, not a
 * replaced name). Returns how many successful publications are missing from the directory (replaced by another one), so
 * a failed publisher is never counted as a lost document (review C2). */
__attribute__((unused)) static int contend(const char *root, const char *label, int allow, int procs, int each, int *bad) {
    int d = fresh(root, label);
    char dir[4096]; snprintf(dir, sizeof dir, "%s/%s", root, label);
    int report[2]; if (pipe(report) != 0) { perror("pipe"); exit(2); }
    for (int p = 0; p < procs; p++) {
        pid_t c = fork();
        if (c < 0) { perror("fork"); exit(2); }
        if (c == 0) {
            close(report[0]);
            /* Each publisher opens the directory itself, as OsIncoming does for every publication: flock locks belong
             * to the open file description, which a forked descriptor would share. */
            close(d);
            int ok = 0, failed = 0;
            d = open(dir, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
            if (d < 0) failed = 1;
            for (int i = 0; !failed && i < each; i++) {
                char tmp[64], text[64]; snprintf(tmp, sizeof tmp, ".pocol-dl-%d-%d.tmp", p, i); snprintf(text, sizeof text, "%d-%d", p, i);
                put(d, tmp, text);
                if (publish_next(d, tmp, allow) > 0) ok++; else failed = 1;
            }
            /* One small write: atomic on a pipe. */
            if (write(report[1], &ok, sizeof ok) != (ssize_t)sizeof ok) _exit(5);
            _exit(failed ? 3 : 0);
        }
    }
    close(report[1]);
    int status, succeeded = 0, n;
    *bad = 0;
    while (wait(&status) > 0) if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) (*bad)++;
    while (read(report[0], &n, sizeof n) == (ssize_t)sizeof n) succeeded += n;
    close(report[0]);
    int published = count(d, "observers.");
    close(d);
    if (*bad) printf("     %s: %d publisher process(es) failed\n", label, *bad);
    return succeeded - published;
}

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    const char *root = argv[1];
#ifdef POCOL_PUBLISH_TEST_NO_LOCK
    int bad, lost = contend(root, "no-lock", 0, 8, 40, &bad);
    printf("measure host: WITHOUT the lock (and a 500 us window), 8 processes x 40 documents: %d lost to a replaced name, %d publisher(s) failed\n", lost, bad);
    return lost > 0 && bad == 0 ? 0 : 1; /* the race this lock prevents must be visible here, or the test proves nothing */
#else
    paths(root, "renameat2", 1);
    paths(root, "locked", 0);
    int abad, bbad, a = contend(root, "contend-renameat2", 1, 8, 40, &abad), b = contend(root, "contend-locked", 0, 8, 40, &bbad);
    CHECK(a == 0 && b == 0 && abad == 0 && bbad == 0, "under contention: renameat2 %d lost, %d failed; locked %d lost, %d failed", a, abad, b, bbad);
    printf("ok   8 processes x 40 documents at once: none lost on either path (the locked path with a 500 us window between check and rename)\n");
    if (failures) { printf("FAIL %d\n", failures); return 1; }
    printf("PASS native publication\n");
    return 0;
#endif
}
