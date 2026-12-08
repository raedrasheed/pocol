#include <jni.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
extern char *pocol_mobile_identity(const char *);
extern char *pocol_mobile_import(const char *, const char *);
extern char *pocol_mobile_inspect_network(const char *);
extern char *pocol_mobile_upgrade(const char *, const char *);
extern char *pocol_mobile_inspect_upgrade(const char *, const char *);
extern char *pocol_mobile_run(const char *);
extern char *pocol_mobile_status(void);
extern char *pocol_mobile_command(const char *);
extern void pocol_mobile_stop(void);
extern void pocol_mobile_free(char *);
extern char *pocol_mobile_export_key(const char *, const uint8_t *, size_t);
extern char *pocol_mobile_inspect_key_backup(const char *, const uint8_t *, size_t, const uint8_t *, size_t);
extern char *pocol_mobile_import_key(const char *, const uint8_t *, size_t, const uint8_t *, size_t, const char *);

#define MAX_ARGUMENT_BYTES (1024u * 1024u)

static void argument_error(JNIEnv *env) {
    jclass type = (*env)->FindClass(env, "java/lang/IllegalArgumentException");
    if (type) {
        (*env)->ThrowNew(env, type, "Native argument must be non-null, bounded Unicode without NUL or unpaired surrogates");
        (*env)->DeleteLocalRef(env, type);
    }
}

/* GetStringUTFChars uses modified UTF-8 (CESU-8 for supplementary code points),
 * whereas Rust accepts standard UTF-8. Convert UTF-16 explicitly and refuse NUL
 * so a Java string can never become a truncated C path/command. */
static char *argument(JNIEnv *env, jstring value) {
    if (!value) { argument_error(env); return NULL; }
    jsize length = (*env)->GetStringLength(env, value);
    if ((size_t)length > MAX_ARGUMENT_BYTES) { argument_error(env); return NULL; }
    const jchar *units = (*env)->GetStringChars(env, value, NULL);
    if (!units) return NULL;
    size_t capacity = (size_t)length * 3;
    if (capacity > MAX_ARGUMENT_BYTES) capacity = MAX_ARGUMENT_BYTES;
    char *out = malloc(capacity + 1);
    if (!out) {
        (*env)->ReleaseStringChars(env, value, units);
        jclass type = (*env)->FindClass(env, "java/lang/OutOfMemoryError");
        if (type) {
            (*env)->ThrowNew(env, type, "Cannot allocate native argument");
            (*env)->DeleteLocalRef(env, type);
        }
        return NULL;
    }
    size_t at = 0;
    for (jsize i = 0; i < length; i++) {
        uint32_t cp = units[i];
        if (cp == 0) goto invalid;
        if (cp >= 0xd800 && cp <= 0xdbff) {
            if (++i >= length || units[i] < 0xdc00 || units[i] > 0xdfff) goto invalid;
            cp = 0x10000 + ((cp - 0xd800) << 10) + (units[i] - 0xdc00);
        } else if (cp >= 0xdc00 && cp <= 0xdfff) goto invalid;
        size_t width = cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
        if (at + width > capacity) goto invalid;
        if (width == 1) out[at++] = (char)cp;
        else if (width == 2) {
            out[at++] = (char)(0xc0 | (cp >> 6));
            out[at++] = (char)(0x80 | (cp & 0x3f));
        } else if (width == 3) {
            out[at++] = (char)(0xe0 | (cp >> 12));
            out[at++] = (char)(0x80 | ((cp >> 6) & 0x3f));
            out[at++] = (char)(0x80 | (cp & 0x3f));
        } else {
            out[at++] = (char)(0xf0 | (cp >> 18));
            out[at++] = (char)(0x80 | ((cp >> 12) & 0x3f));
            out[at++] = (char)(0x80 | ((cp >> 6) & 0x3f));
            out[at++] = (char)(0x80 | (cp & 0x3f));
        }
    }
    out[at] = 0;
    (*env)->ReleaseStringChars(env, value, units);
    return out;
invalid:
    free(out);
    (*env)->ReleaseStringChars(env, value, units);
    argument_error(env);
    return NULL;
}

/* Key backup arguments (a passphrase or a backup file) cross as byte arrays: copied into a buffer that is wiped
 * before it is freed, so no passphrase becomes a Java String or a NUL-terminated C string. */
#define MAX_BYTES_ARGUMENT 4096u

static void bytes_error(JNIEnv *env) {
    jclass type = (*env)->FindClass(env, "java/lang/IllegalArgumentException");
    if (type) {
        (*env)->ThrowNew(env, type, "Native byte argument must be non-null and at most 4096 bytes");
        (*env)->DeleteLocalRef(env, type);
    }
}

static uint8_t *byte_argument(JNIEnv *env, jbyteArray value, size_t *length) {
    if (!value) { bytes_error(env); return NULL; }
    jsize count = (*env)->GetArrayLength(env, value);
    if (count < 0 || (size_t)count > MAX_BYTES_ARGUMENT) { bytes_error(env); return NULL; }
    /* One spare byte, so an empty array still gives Rust a non-null pointer. */
    uint8_t *out = malloc((size_t)count + 1);
    if (!out) {
        jclass type = (*env)->FindClass(env, "java/lang/OutOfMemoryError");
        if (type) {
            (*env)->ThrowNew(env, type, "Cannot allocate native argument");
            (*env)->DeleteLocalRef(env, type);
        }
        return NULL;
    }
    (*env)->GetByteArrayRegion(env, value, 0, count, (jbyte *)out);
    if ((*env)->ExceptionCheck(env)) { free(out); return NULL; }
    *length = (size_t)count;
    return out;
}

static void wipe_free(uint8_t *value, size_t length) {
    if (!value) return;
    volatile uint8_t *p = value;
    for (size_t i = 0; i < length; i++) p[i] = 0;
    free(value);
}

static jstring result(JNIEnv *env, char *value) {
    if (!value) return NULL;
    jstring out = NULL, encoding = NULL;
    jbyteArray bytes = NULL;
    jclass type = NULL;
    size_t length = strlen(value);
    if (length > INT_MAX) { argument_error(env); goto done; }
    bytes = (*env)->NewByteArray(env, (jsize)length);
    if (!bytes) goto done;
    (*env)->SetByteArrayRegion(env, bytes, 0, (jsize)length, (const jbyte *)value);
    if ((*env)->ExceptionCheck(env)) goto done;
    type = (*env)->FindClass(env, "java/lang/String");
    if (!type) goto done;
    jmethodID constructor = (*env)->GetMethodID(env, type, "<init>", "([BLjava/lang/String;)V");
    if (!constructor) goto done;
    /* Only this fixed ASCII charset name uses modified UTF-8. Rust JSON bytes
     * go through the standard UTF-8 constructor, never through NewStringUTF. */
    encoding = (*env)->NewStringUTF(env, "UTF-8");
    if (!encoding) goto done;
    out = (jstring)(*env)->NewObject(env, type, constructor, bytes, encoding);
done:
    if (encoding) (*env)->DeleteLocalRef(env, encoding);
    if (type) (*env)->DeleteLocalRef(env, type);
    if (bytes) (*env)->DeleteLocalRef(env, bytes);
    pocol_mobile_free(value);
    return out;
}
JNIEXPORT jstring JNICALL Java_org_pocol_node_Native_identity(JNIEnv *env, jclass cls, jstring home) {
    (void)cls;
    char *h = argument(env, home);
    if (!h) return NULL;
    char *out = pocol_mobile_identity(h);
    free(h);
    return result(env, out);
}
JNIEXPORT jstring JNICALL Java_org_pocol_node_Native_importNetwork(JNIEnv *env, jclass cls, jstring home, jstring path) {
    (void)cls;
    char *h = argument(env, home);
    if (!h) return NULL;
    char *p = argument(env, path);
    if (!p) { free(h); return NULL; }
    char *out = pocol_mobile_import(h, p);
    free(p);
    free(h);
    return result(env, out);
}
JNIEXPORT jstring JNICALL Java_org_pocol_node_Native_run(JNIEnv *env, jclass cls, jstring home) {
    (void)cls;
    char *h = argument(env, home);
    if (!h) return NULL;
    char *out = pocol_mobile_run(h);
    free(h);
    return result(env, out);
}
JNIEXPORT jstring JNICALL Java_org_pocol_node_Native_inspectNetwork(JNIEnv *env, jclass cls, jstring path) {
    (void)cls;
    char *p = argument(env, path);
    if (!p) return NULL;
    char *out = pocol_mobile_inspect_network(p);
    free(p);
    return result(env, out);
}
JNIEXPORT jstring JNICALL Java_org_pocol_node_Native_upgradeNetwork(JNIEnv *env, jclass cls, jstring home, jstring path) {
    (void)cls;
    char *h = argument(env, home);
    if (!h) return NULL;
    char *p = argument(env, path);
    if (!p) { free(h); return NULL; }
    char *out = pocol_mobile_upgrade(h, p);
    free(p);
    free(h);
    return result(env, out);
}
/* The read-only dry run of an upgrade (change none, rebind or activation) shown before the user confirms it. */
JNIEXPORT jstring JNICALL Java_org_pocol_node_Native_inspectUpgrade(JNIEnv *env, jclass cls, jstring home, jstring path) {
    (void)cls;
    char *h = argument(env, home);
    if (!h) return NULL;
    char *p = argument(env, path);
    if (!p) { free(h); return NULL; }
    char *out = pocol_mobile_inspect_upgrade(h, p);
    free(p);
    free(h);
    return result(env, out);
}
JNIEXPORT jstring JNICALL Java_org_pocol_node_Native_status(JNIEnv *env, jclass cls) { (void)cls; return result(env, pocol_mobile_status()); }
JNIEXPORT void JNICALL Java_org_pocol_node_Native_stop(JNIEnv *env, jclass cls) { (void)env; (void)cls; pocol_mobile_stop(); }
JNIEXPORT jstring JNICALL Java_org_pocol_node_Native_command(JNIEnv *env, jclass cls, jstring command) {
    (void)cls; char *s=argument(env,command); if(!s)return NULL;
    char *out=pocol_mobile_command(s);free(s);return result(env,out);
}
JNIEXPORT jstring JNICALL Java_org_pocol_node_Native_exportKey(JNIEnv *env, jclass cls, jstring home, jbyteArray passphrase) {
    (void)cls;
    char *h = argument(env, home);
    if (!h) return NULL;
    size_t pass_length = 0;
    uint8_t *pass = byte_argument(env, passphrase, &pass_length);
    if (!pass) { free(h); return NULL; }
    char *out = pocol_mobile_export_key(h, pass, pass_length);
    wipe_free(pass, pass_length);
    free(h);
    return result(env, out);
}
JNIEXPORT jstring JNICALL Java_org_pocol_node_Native_inspectKeyBackup(JNIEnv *env, jclass cls, jstring home, jbyteArray backup, jbyteArray passphrase) {
    (void)cls;
    char *h = argument(env, home);
    if (!h) return NULL;
    size_t file_length = 0, pass_length = 0;
    uint8_t *file = byte_argument(env, backup, &file_length);
    if (!file) { free(h); return NULL; }
    uint8_t *pass = byte_argument(env, passphrase, &pass_length);
    if (!pass) { wipe_free(file, file_length); free(h); return NULL; }
    char *out = pocol_mobile_inspect_key_backup(h, file, file_length, pass, pass_length);
    wipe_free(pass, pass_length);
    wipe_free(file, file_length);
    free(h);
    return result(env, out);
}
/* `replace` is "" or the current address the user confirmed replacing. */
JNIEXPORT jstring JNICALL Java_org_pocol_node_Native_importKey(JNIEnv *env, jclass cls, jstring home, jbyteArray backup, jbyteArray passphrase, jstring replace) {
    (void)cls;
    char *h = argument(env, home);
    if (!h) return NULL;
    char *r = argument(env, replace);
    if (!r) { free(h); return NULL; }
    size_t file_length = 0, pass_length = 0;
    uint8_t *file = byte_argument(env, backup, &file_length);
    if (!file) { free(r); free(h); return NULL; }
    uint8_t *pass = byte_argument(env, passphrase, &pass_length);
    if (!pass) { wipe_free(file, file_length); free(r); free(h); return NULL; }
    char *out = pocol_mobile_import_key(h, file, file_length, pass, pass_length, r);
    wipe_free(pass, pass_length);
    wipe_free(file, file_length);
    free(r);
    free(h);
    return result(env, out);
}

/* Stage 4 PR C2 (owner decision C2 A6, 2026-12-07): publication of a written temporary file under its final name in the
 * engine's private incoming/ directory, never replacing an existing name. Android forbids hard links to apps (SELinux),
 * so the name is taken by a rename, descriptor-relative on the caller's pinned directory descriptor:
 * - renameat2(RENAME_NOREPLACE) when `allow_renameat2` (the caller passes it only on API 30 and later) and the C library
 *   exports renameat2: its presence is checked with dlsym, never by issuing the system call, so a seccomp policy that
 *   would refuse an unknown call is never reached (bionic exports it from API 30, where its seccomp policy allows it);
 * - otherwise, and when the filesystem does not support the flag: an exclusive flock on the directory, a check that
 *   the name is free (no link followed), and renameat. Every creator of these names (the app's automatic downloads and
 *   manual imports, both through this function; the engine only reads and removes them) holds that lock, so no other
 *   creation can come between the check and the rename: the exclusive-writer invariant.
 * Both names must be plain file names. `dirfd` must come from the caller's own open of the directory (flock locks
 * belong to the open file description: a descriptor shared with another publisher would share its lock); OsIncoming
 * opens the directory for every publication. Returns 0, or an errno value (EEXIST: the name is taken). */
#ifndef RENAME_NOREPLACE
#define RENAME_NOREPLACE (1u << 0)
#endif
typedef int (*renameat2_fn)(int, const char *, int, const char *, unsigned int);
static int plain_name(const char *n) {
    size_t length = strlen(n);
    return length > 0 && length <= 255 && strcmp(n, ".") != 0 && strcmp(n, "..") != 0 && strchr(n, '/') == NULL;
}
int pocol_publish_noreplace(int dirfd, const char *from, const char *to, int allow_renameat2) {
    if (dirfd < 0 || !from || !to || !plain_name(from) || !plain_name(to)) return EINVAL;
    struct stat d;
    if (fstat(dirfd, &d) != 0) return errno;
    if (!S_ISDIR(d.st_mode)) return ENOTDIR;
    if (allow_renameat2) {
        renameat2_fn call;
        void *symbol = dlsym(RTLD_DEFAULT, "renameat2");
        memcpy(&call, &symbol, sizeof call);
        if (call) {
            if (call(dirfd, from, dirfd, to, RENAME_NOREPLACE) == 0) return 0;
            int e = errno;
            if (e != EINVAL && e != ENOSYS) return e;
            /* The filesystem or kernel does not support the flag: the locked path below. */
        }
    }
#ifndef POCOL_PUBLISH_TEST_NO_LOCK /* host race test only: shows the lock is what keeps the check and the rename together */
    if (flock(dirfd, LOCK_EX) != 0) return errno;
#endif
    int result;
    struct stat target;
    if (fstatat(dirfd, to, &target, AT_SYMLINK_NOFOLLOW) == 0) result = EEXIST;
    else if (errno != ENOENT) result = errno;
    else {
#ifdef POCOL_PUBLISH_TEST_DELAY_US /* host race test only: widens the window between the check and the rename */
        usleep(POCOL_PUBLISH_TEST_DELAY_US);
#endif
        result = renameat(dirfd, from, dirfd, to) == 0 ? 0 : errno;
    }
#ifndef POCOL_PUBLISH_TEST_NO_LOCK
    flock(dirfd, LOCK_UN);
#endif
    return result;
}
JNIEXPORT jint JNICALL Java_org_pocol_node_Native_publishNoReplace(JNIEnv *env, jclass cls, jint dirfd, jstring from, jstring to, jboolean renameat2) {
    (void)cls;
    char *f = argument(env, from);
    if (!f) return EINVAL;
    char *t = argument(env, to);
    if (!t) { free(f); return EINVAL; }
    int out = pocol_publish_noreplace((int)dirfd, f, t, renameat2 == JNI_TRUE);
    free(t);
    free(f);
    return (jint)out;
}
