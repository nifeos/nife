/*
 * c_library_contract.c -- what nife's C library promises for the pieces fio 3.40 needed
 * (milestone 833 (the same storage benchmark on nife and Linux, by porting real fio)), for
 * the scanf family, seek and stat through a grant, the wall clock, `malloc`, a `double` through
 * `printf`'s varargs, and `errno` on a refused grant.
 *
 * Written for the purpose, so it fetches nothing. `cargo xtask test` builds it
 * (helpers/build-c-library-contract.sh) for the legs it boots, as milestone 869 (the C library's
 * headers cannot drift, and its contract is tested in nife) asks, and
 * system_tests/src/user/c_thread_tests.rs runs it on all three ISAs and reads its
 * transcript. Each check prints one line, `ok <name>` or `FAIL <name>: <why>`, and the last line is
 * `contract: <n> failed`. The test fails on any FAIL line and on a missing last line.
 *
 * The first include is stdlib.h on purpose: before 2026-10-12 (UTC) that header did not include
 * features.h, and a file that began with it failed to compile.
 *
 * Name: provisional, lane lane/fio-c-library-pieces, 2026-10-12 (UTC), for the file and the
 * program.
 */
#include <stdlib.h>

#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <libgen.h>
#include <limits.h>
#include <netdb.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/param.h>
#include <sys/resource.h>
#include <sys/select.h>
#include <sys/shm.h>
#include <sys/stat.h>
#include <sys/utsname.h>
#include <syslog.h>
#include <time.h>
#include <unistd.h>
#include <wchar.h>

/*
 * stdint.h's three derived minimums, checked where the program is compiled: clang predefines the
 * maximum of wchar_t, wint_t and sig_atomic_t but not the minimum, so stdint.h derives each, and a
 * wrong derivation fails the build on the ISA where it is wrong. wchar_t is unsigned on aarch64 and
 * wint_t on riscv64, so each branch is taken on some target. SIG_ATOMIC_MIN is checked only
 * against SIG_ATOMIC_MAX, not against sig_atomic_t: relibc declares that type long, wider than
 * the limits clang gives (vendor/README.md).
 */
#define STDINT_SAME_TYPE(value, type) _Generic((value), type: 1, default: 0)
_Static_assert(WCHAR_MIN == ((wchar_t)-1 < 0 ? -WCHAR_MAX - 1 : 0), "WCHAR_MIN is wchar_t's");
_Static_assert(STDINT_SAME_TYPE(WCHAR_MIN + 0, __typeof__((wchar_t)0 + 0)), "WCHAR_MIN's type");
_Static_assert(WINT_MIN == ((wint_t)-1 < 0 ? -WINT_MAX - 1 : 0), "WINT_MIN is wint_t's");
_Static_assert(STDINT_SAME_TYPE(WINT_MIN + 0, __typeof__((wint_t)0 + 0)), "WINT_MIN's type");
_Static_assert(SIG_ATOMIC_MIN == -SIG_ATOMIC_MAX - 1, "SIG_ATOMIC_MIN is two's complement");
_Static_assert(INT64_MIN == -INT64_MAX - 1 && UINT64_C(1) << 63 == (uint64_t)INT64_MAX + 1,
               "the 64-bit limits come from the compiler");

static int failed;

static void check(int good, const char *name, const char *why) {
    if (good) {
        printf("ok %s\n", name);
    } else {
        printf("FAIL %s: %s\n", name, why);
        failed++;
    }
}

static long long now_us(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (long long)t.tv_sec * 1000000 + t.tv_nsec / 1000;
}

/* basename and dirname change their argument, so each case gets its own copy. */
static int base_is(const char *path, const char *want) {
    char buf[64];
    strcpy(buf, path);
    return strcmp(basename(buf), want) == 0;
}

static int dir_is(const char *path, const char *want) {
    char buf[64];
    strcpy(buf, path);
    return strcmp(dirname(buf), want) == 0;
}

static void check_libgen(void) {
    check(base_is("/usr/lib/", "lib") && base_is("usr", "usr") && base_is("/", "/")
              && base_is("", "."),
          "basename", "a final component was wrong");
    check(dir_is("/usr/lib", "/usr") && dir_is("usr", ".") && dir_is("/", "/")
              && dir_is("/usr/", "/"),
          "dirname", "a parent was wrong");
}

static void check_rusage(void) {
    struct rusage ru;
    memset(&ru, 0xa5, sizeof ru);
    int self = getrusage(RUSAGE_SELF, &ru);
    /* nife accounts no CPU time to a process (c_library/README.md BUGS), so it is zero, not
     * elapsed time passed off as CPU time. */
    check(self == 0 && ru.ru_utime.tv_sec == 0 && ru.ru_utime.tv_usec == 0
              && ru.ru_stime.tv_sec == 0 && ru.ru_maxrss == 0 && ru.ru_nvcsw == 0,
          "getrusage(RUSAGE_SELF)", "did not answer zeros");
    check(getrusage(RUSAGE_THREAD, &ru) == 0 && getrusage(RUSAGE_CHILDREN, &ru) == 0,
          "getrusage(RUSAGE_THREAD, RUSAGE_CHILDREN)", "refused");
    errno = 0;
    check(getrusage(42, &ru) == -1 && errno == EINVAL, "getrusage(42)", "was not EINVAL");
    errno = 0;
    check(getpriority(PRIO_PROCESS, 0) == 0 && errno == 0 && nice(0) == 0,
          "getpriority and nice", "nice value was not 0");
}

/* fio's helper thread waits in select on a pipe its main thread writes. */
static int pipe_fds[2];

static void *write_later(void *arg) {
    (void)arg;
    struct timespec t = {0, 20 * 1000 * 1000};
    nanosleep(&t, NULL);
    write(pipe_fds[1], "x", 1);
    return NULL;
}

static void check_select(void) {
    if (pipe(pipe_fds) != 0) {
        check(0, "select", "pipe failed");
        return;
    }
    fd_set r, w;

    /* Nothing to read: a 500 us timeout must wait it out and report nothing. Rounded to poll's
     * milliseconds it would not wait at all. */
    FD_ZERO(&r);
    FD_SET(pipe_fds[0], &r);
    struct timeval tv = {0, 500};
    long long t0 = now_us();
    int n = select(pipe_fds[0] + 1, &r, NULL, NULL, &tv);
    long long waited = now_us() - t0;
    check(n == 0 && !FD_ISSET(pipe_fds[0], &r) && waited >= 500, "select times out",
          "returned early or reported a descriptor");

    /* The write end is writable at once. */
    FD_ZERO(&w);
    FD_SET(pipe_fds[1], &w);
    struct timeval zero = {0, 0};
    n = select(pipe_fds[1] + 1, NULL, &w, NULL, &zero);
    check(n == 1 && FD_ISSET(pipe_fds[1], &w), "select sees a writable pipe", "it did not");

    /* Another thread's write wakes a select with no timeout. */
    pthread_t t;
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setstacksize(&attr, 64 * 1024);
    if (pthread_create(&t, &attr, write_later, NULL) != 0) {
        check(0, "select is woken by another thread", "pthread_create failed");
    } else {
        FD_ZERO(&r);
        FD_SET(pipe_fds[0], &r);
        n = select(pipe_fds[0] + 1, &r, NULL, NULL, NULL);
        pthread_join(t, NULL);
        check(n == 1 && FD_ISSET(pipe_fds[0], &r), "select is woken by another thread",
              "it was not");
    }

    /* A descriptor that is not open is EBADF, and too many is EINVAL. */
    FD_ZERO(&r);
    FD_SET(200, &r);
    errno = 0;
    check(select(201, &r, NULL, NULL, &zero) == -1 && errno == EBADF, "select on a closed fd",
          "was not EBADF");
    errno = 0;
    check(select(FD_SETSIZE + 1, NULL, NULL, NULL, &zero) == -1 && errno == EINVAL,
          "select past FD_SETSIZE", "was not EINVAL");
    close(pipe_fds[0]);
    close(pipe_fds[1]);
}

static void check_sync_write(void) {
    const char *path = "contract-osync";
    int fd = open(path, O_CREAT | O_TRUNC | O_WRONLY | O_SYNC, 0600);
    int wrote = fd >= 0 ? (int)write(fd, "durable", 7) : -1;
    if (fd >= 0) close(fd);
    char back[8] = {0};
    fd = open(path, O_RDONLY);
    int got = fd >= 0 ? (int)read(fd, back, 7) : -1;
    if (fd >= 0) close(fd);
    unlink(path);
    check(O_SYNC != 0 && O_DSYNC != 0 && wrote == 7 && got == 7 && strcmp(back, "durable") == 0,
          "O_SYNC write", "the write did not read back");
    check(POSIX_MADV_DONTNEED == 4, "POSIX_MADV_DONTNEED", "is not Linux's 4");
}

/* The release is the Moho interface version, its breaking part and its additions part. */
static void check_uname(void) {
    struct utsname names;
    int got = uname(&names);
    check(got == 0 && strcmp(names.sysname, "Moho") == 0, "uname's system name", "is not Moho");
    char *dot = names.release, *end = names.release;
    if (got == 0) {
        strtoul(names.release, &dot, 10);
        if (*dot == '.') strtoul(dot + 1, &end, 10);
    }
    check(dot != names.release && end > dot + 1 && *end == 0,
          "uname's release", "is not breaking.additions");
    /* The C library's version alone: a program without the kernel's text names no kernel
       (nifeos/record:design/roadmap/1121-moho-rename-plan.md, "What `uname` reports"). */
    const char *v = names.version;
    size_t name = strlen("c_library ");
    check(got == 0 && strncmp(v, "c_library ", name) == 0 && v[name] != 0
              && strspn(v + name, "0123456789.") == strlen(v + name),
          "uname's version", "is not the C library's version alone");
}

static void check_refusals(void) {
    check(dlopen("engine.so", RTLD_LAZY) == NULL && dlerror() != NULL && dlerror() == NULL,
          "dlopen refuses, dlerror says why once", "it did not");
    errno = 0;
    check(shmget(IPC_PRIVATE, 4096, IPC_CREAT | 0600) == -1 && errno == ENOSYS,
          "shmget is ENOSYS", "it was not");
    struct addrinfo *res = (struct addrinfo *)1;
    check(getaddrinfo("localhost", "8765", NULL, &res) == EAI_SYSTEM && res == NULL
              && errno == ENOSYS && gai_strerror(EAI_SYSTEM) != NULL,
          "getaddrinfo is EAI_SYSTEM", "it was not");
    /* LOG_PERROR copies to standard error, which the test does not read; it must not trap. */
    openlog("contract", LOG_PERROR, LOG_USER);
    syslog(LOG_INFO, "syslog reaches standard error (%d)", 42);
    closelog();
    check(1, "syslog with LOG_PERROR", "");
}

/* The line of a group's first failed expectation, 0 when none has failed. */
static int scan_bad;

#define SCAN(cond) \
    do { \
        if (!(cond) && scan_bad == 0) scan_bad = __LINE__; \
    } while (0)

static void scan_group(const char *name) {
    char why[40];
    snprintf(why, sizeof why, "the expectation on line %d", scan_bad);
    check(scan_bad == 0, name, why);
    scan_bad = 0;
}

/*
 * What a scan does where its input ends (ISO C, the fscanf function). A conversion that ends at the
 * end of the input succeeds, and the next one that needs a character is an input failure, which
 * answers EOF only when no conversion has completed. Input that is there but wrong is a matching
 * failure, which answers the count and leaves the first wrong character unread.
 */
static void check_scanf(void) {
    unsigned u, v;
    int d, e, n;
    char c, s[16], w[16];

    c = '?';
    SCAN(sscanf("2.0", "%u.%u%c", &u, &v, &c) == 2 && u == 2 && v == 0 && c == '?');
    SCAN(sscanf("2.0x", "%u.%u%c", &u, &v, &c) == 3 && c == 'x');
    SCAN(sscanf("12", "%d%d", &d, &e) == 1 && d == 12);
    SCAN(sscanf("12", "%u%s", &u, s) == 1 && u == 12);
    SCAN(sscanf("1f", "%x%[f]", &u, s) == 1 && u == 0x1f);
    SCAN(sscanf("17", "%o%1d", &u, &d) == 1 && u == 017);
    SCAN(sscanf("12", "%d2", &d) == 1 && d == 12);
    SCAN(sscanf("12", "%d %d", &d, &e) == 1 && sscanf("12 ", "%d %c", &d, &c) == 1);
    /* The character that ends a number is the next conversion's. */
    SCAN(sscanf("78", "%o%d", &u, &d) == 2 && u == 7 && d == 8);
    SCAN(sscanf("1g", "%x%c", &u, &c) == 2 && u == 1 && c == 'g');
    scan_group("sscanf: a number at the end of input");

    d = e = -1;
    SCAN(sscanf("", "%d", &d) == EOF && sscanf("  ", "%d", &d) == EOF);
    SCAN(sscanf("", "%c", &c) == EOF && sscanf("", "%s", s) == EOF && sscanf(" ", "%s", s) == EOF);
    SCAN(sscanf("", "%[a]", s) == EOF && sscanf("", "a") == EOF && sscanf("", "%%") == EOF);
    SCAN(sscanf("", " ") == 0 && sscanf("", "") == 0 && sscanf("x", "%d", &d) == 0);
    SCAN(sscanf("7", "%*d%d", &d) == 0 && sscanf("a", "a%d", &d) == EOF);
    SCAN(sscanf("5%", "%d%%%d", &d, &e) == 1 && d == 5 && e == -1);
    scan_group("sscanf: EOF only before the first conversion");

    /* %n counts what was consumed, needs no input, and runs at the end of input. */
    n = -1;
    SCAN(sscanf("12", "%d%n", &d, &n) == 1 && n == 2);
    SCAN(sscanf("12 x", "%d%n", &d, &n) == 1 && n == 2);
    SCAN(sscanf("12  ", "%d %n", &d, &n) == 1 && n == 4);
    SCAN(sscanf("ab", "%s%n", s, &n) == 1 && n == 2);
    SCAN(sscanf("ab", "%c%n", &c, &n) == 1 && n == 1);
    SCAN(sscanf("abc", "%[ab]%n", s, &n) == 1 && n == 2);
    SCAN(sscanf("a", "%c%n", &c, &n) == 1 && n == 1);
    SCAN(sscanf("", "%n", &n) == 0 && n == 0);
    signed char narrow[2] = {-1, -1};
    long long wide = -1;
    SCAN(sscanf("ab", "%s%hhn%lln", s, &narrow[0], &wide) == 1 && narrow[0] == 2
         && narrow[1] == -1 && wide == 2);
    SCAN(sscanf("ab", "%[ab", s) <= 0);
    scan_group("sscanf: %n counts what was consumed");

    /* %c, %s and %[ where the input ends. */
    SCAN(sscanf("ab", "%c%c%c", &s[0], &s[1], &s[2]) == 2 && s[0] == 'a' && s[1] == 'b');
    SCAN(sscanf("ab", "%s%c", s, &c) == 1 && strcmp(s, "ab") == 0);
    SCAN(sscanf("ab", "%[a-z]%c", s, &c) == 1 && strcmp(s, "ab") == 0);
    SCAN(sscanf("1", "%[a-z]%d", s, &d) == 0 && sscanf("1a", "%*[a-z]%d", &d) == 0);
    SCAN(sscanf("\xc3\xa0", "%s", s) == 1 && strcmp(s, "\xc3\xa0") == 0);
    SCAN(sscanf("1\n\t2", "%d\n%d%c", &d, &e, &c) == 2 && d == 1 && e == 2);
    SCAN(sscanf("ab", "%3c", s) == 0);
    scan_group("sscanf: %c, %s and %[ at the end of input");

    /* A width stops a conversion without taking the character after it. */
    SCAN(sscanf("1234", "%2d%d%c", &d, &e, &c) == 2 && d == 12 && e == 34);
    SCAN(sscanf("12", "%2d%c", &d, &c) == 1 && d == 12);
    SCAN(sscanf("12", "%5d%c", &d, &c) == 1 && d == 12);
    SCAN(sscanf("abcd", "%2s%c%n", s, &c, &n) == 2 && strcmp(s, "ab") == 0 && c == 'c' && n == 3);
    SCAN(sscanf("12abcd", "%d%2s%c", &d, s, &c) == 3 && strcmp(s, "ab") == 0 && c == 'c');
    SCAN(sscanf("abcd", "%2c%2c%c", s, w, &c) == 2 && memcmp(s, "ab", 2) == 0
         && memcmp(w, "cd", 2) == 0);
    SCAN(sscanf("abab", "%3[ab]%[ab]%c", s, w, &c) == 2 && strcmp(s, "aba") == 0
         && strcmp(w, "b") == 0);
    SCAN(sscanf("-12", "%2d%d", &d, &e) == 2 && d == -1 && e == 2);
    scan_group("sscanf: widths");

    /* A sign alone is a prefix of a number and not one, so it is a matching failure. */
    SCAN(sscanf("-12", "%d", &d) == 1 && d == -12 && sscanf("+7", "%i", &d) == 1 && d == 7);
    SCAN(sscanf("-1", "%u", &u) == 1 && u == UINT_MAX);
    SCAN(sscanf("-2147483648", "%d", &d) == 1 && d == INT_MIN);
    SCAN(sscanf("-", "%d", &d) == 0 && sscanf("+", "%u", &u) == 0 && sscanf("-", "%x", &u) == 0);
    SCAN(sscanf("3-", "%d%d", &d, &e) == 1 && sscanf("3 -x", "%d%d", &d, &e) == 1);
    SCAN(sscanf("-5", "%1d", &d) == 0 && sscanf("--5", "%d", &d) == 0);
    scan_group("sscanf: signs");

    /* So is "0x" with no digit after it: ISO C takes the longest prefix of a number as the input
     * item, and fails when that prefix is not a number. */
    SCAN(sscanf("0x1f", "%x", &u) == 1 && u == 0x1f && sscanf("-0X1f", "%i", &d) == 1
         && d == -0x1f);
    SCAN(sscanf("0x", "%x", &u) == 0 && sscanf("0x", "%i", &d) == 0 && sscanf("0xg", "%x", &u) == 0);
    SCAN(sscanf("0x1", "%2x", &u) == 0 && sscanf("0x1", "%1x%c", &u, &c) == 2 && u == 0 && c == 'x');
    SCAN(sscanf("0", "%x%c", &u, &c) == 1 && u == 0 && sscanf("0", "%i%c", &d, &c) == 1 && d == 0);
    SCAN(sscanf("017", "%i", &d) == 1 && d == 017 && sscanf("09", "%i%c", &d, &c) == 2 && d == 0
         && c == '9');
    SCAN(sscanf("0x1", "%d%c", &d, &c) == 2 && d == 0 && c == 'x');
    SCAN(sscanf("00x1", "%x%c", &u, &c) == 2 && u == 0 && c == 'x');
    scan_group("sscanf: 0x at the end of input");

    float f, g;
    SCAN(sscanf("2.5", "%f%c", &f, &c) == 1 && f == 2.5f);
    SCAN(sscanf("-.5 7", "%f%f%f", &f, &g, &f) == 2 && g == 7.0f);
    SCAN(sscanf(".", "%f", &f) == 0 && sscanf("3 .", "%d%f", &d, &f) == 1);
    scan_group("sscanf: %f at the end of input");
}

/* A scan of a stream leaves it at the first character it did not consume, on a pipe as on a file,
 * and leaves the end-of-file indicator set only where it read the end. */
static void check_fscanf(void) {
    const char *path = "fscanf-contract";
    int d = 0;
    char c = 0, s[8] = {0};
    FILE *file = fopen(path, "w");
    if (file != NULL) {
        fputs("12abcd:34", file);
        fclose(file);
    }
    file = fopen(path, "r");
    if (file == NULL) {
        SCAN(0);
    } else {
        SCAN(fscanf(file, "%d", &d) == 1 && d == 12 && ftell(file) == 2);
        SCAN(fscanf(file, "%c", &c) == 1 && c == 'a' && ftell(file) == 3);
        SCAN(fscanf(file, "%2c", s) == 1 && memcmp(s, "bc", 2) == 0 && fgetc(file) == 'd');
        SCAN(fscanf(file, ":") == 0 && ftell(file) == 7);
        SCAN(fscanf(file, "%1d", &d) == 1 && d == 3 && !feof(file));
        SCAN(fscanf(file, "%d%c", &d, &c) == 1 && d == 4 && feof(file));
        SCAN(fscanf(file, "%d", &d) == EOF);
        fclose(file);
    }
    /* The character after the number is there for every way of reading a stream. */
    file = fopen(path, "w");
    if (file != NULL) {
        fputs("1\n2\n3\nend\n", file);
        fclose(file);
    }
    file = fopen(path, "r");
    if (file == NULL) {
        SCAN(0);
    } else {
        char *line = NULL;
        size_t size = 0;
        SCAN(fscanf(file, "%d", &d) == 1 && d == 1);
        SCAN(getline(&line, &size, file) == 1 && strcmp(line, "\n") == 0);
        SCAN(fscanf(file, "%d", &d) == 1 && d == 2);
        SCAN(fgets(s, sizeof s, file) == s && strcmp(s, "\n") == 0);
        SCAN(fscanf(file, "%d", &d) == 1 && d == 3);
        SCAN(fread(s, 1, 4, file) == 4 && memcmp(s, "\nend", 4) == 0);
        free(line);
        fclose(file);
    }
    unlink(path);
    scan_group("fscanf: a file is left after what was consumed");

    int fds[2];
    if (pipe(fds) != 0) {
        SCAN(0);
    } else {
        SCAN(write(fds[1], "56,7", 4) == 4);
        close(fds[1]);
        file = fdopen(fds[0], "r");
        SCAN(file != NULL && fscanf(file, "%d", &d) == 1 && d == 56 && fgetc(file) == ',');
        SCAN(file != NULL && fscanf(file, "%d%c", &d, &c) == 1 && d == 7 && feof(file));
        if (file != NULL) fclose(file);
    }
    scan_group("fscanf: a pipe is left after what was consumed");
}

static void check_seek_and_stat(void) {
    const char *path = "contract-seek";
    int fd = open(path, O_CREAT | O_TRUNC | O_RDWR, 0600);
    if (fd < 0) {
        check(0, "seek through a grant", "open failed");
        check(0, "seek before the start", "open failed");
        check(0, "stat through a grant", "open failed");
        check(0, "fstat through a grant", "open failed");
        return;
    }
    int wrote = write(fd, "0123456789", 10) == 10;
    char buf[4] = {0};
    int good = wrote && lseek(fd, 4, SEEK_SET) == 4 && read(fd, buf, 1) == 1 && buf[0] == '4'
               && lseek(fd, 0, SEEK_END) == 10 && lseek(fd, -2, SEEK_CUR) == 8
               && read(fd, buf, 2) == 2 && memcmp(buf, "89", 2) == 0;
    check(good, "seek through a grant", "a seek or read answered wrong");
    errno = 0;
    check(lseek(fd, -1, SEEK_SET) == -1 && errno == EINVAL, "seek before the start",
          "was not EINVAL");
    struct stat st;
    memset(&st, 0, sizeof st);
    check(stat(path, &st) == 0 && S_ISREG(st.st_mode) && st.st_size == 10,
          "stat through a grant", "the file was not a 10-byte regular file");
    memset(&st, 0, sizeof st);
    check(fstat(fd, &st) == 0 && S_ISREG(st.st_mode) && st.st_size == 10,
          "fstat through a grant", "the file was not a 10-byte regular file");
    close(fd);
    unlink(path);
}

static void check_wall_clock(void) {
    time_t t1 = time(NULL);
    struct timespec rt;
    memset(&rt, 0, sizeof rt);
    int got = clock_gettime(CLOCK_REALTIME, &rt);
    long long diff = (long long)t1 - (long long)rt.tv_sec;
    if (diff < 0) diff = -diff;
    check(t1 >= 1767225600 && t1 < 4102444800 && got == 0 && rt.tv_sec >= 1767225600
              && rt.tv_sec < 4102444800 && rt.tv_nsec >= 0 && rt.tv_nsec <= 999999999
              && diff <= 2,
          "wall clock", "not in 2026-2100, or time and clock_gettime disagree");
    time_t t2 = 0;
    int wrote = time(&t2) == t2;
    time_t t3 = time(NULL);
    long long diff2 = (long long)t2 - (long long)t3;
    if (diff2 < 0) diff2 = -diff2;
    check(wrote && diff2 <= 2, "time writes its argument",
          "it did not write t2 or it disagreed");
}

static void check_malloc(void) {
    unsigned char *p = malloc(64);
    int ok = p != NULL && (uintptr_t)p % 16 == 0;
    if (p != NULL) memset(p, 0x5a, 64);
    unsigned char *q = ok ? realloc(p, 256) : NULL;
    ok = ok && q != NULL && (uintptr_t)q % 16 == 0 && q[0] == 0x5a && q[63] == 0x5a;
    check(ok, "malloc and realloc", "NULL, misaligned, or lost its bytes");
    if (q != NULL) {
        free(q);
    } else {
        free(p);
    }
    unsigned char *z = calloc(32, 4);
    int zero = z != NULL;
    if (z != NULL) {
        for (size_t i = 0; i < 128; i++) {
            if (z[i] != 0) zero = 0;
        }
    }
    check(zero, "calloc zeroes", "NULL or not all zero");
    free(z);
}

static void check_printf_double(void) {
    char buf[32] = {0};
    int n = snprintf(buf, sizeof buf, "%.2f %.3f", 1.5, -2.625);
    check(n == 11 && strcmp(buf, "1.50 -2.625") == 0, "printf double through varargs",
          "the formatted doubles were wrong");
}

static void check_refused_grant(void) {
    errno = 0;
    check(mkdir("contract-refused", 0700) == -1 && errno == EACCES,
          "refused grant: mkdir without DESCEND", "it was not EACCES");
    errno = 0;
    check(open("../contract-escape", O_CREAT | O_WRONLY, 0600) == -1 && errno == ENAMETOOLONG,
          "refused grant: leaving the grant", "it was not ENAMETOOLONG");
}

int main(void) {
    check_scanf();
    check_fscanf();
    check_libgen();
    check_rusage();
    check_select();
    check_sync_write();
    check_uname();
    check_refusals();
    check_seek_and_stat();
    check_wall_clock();
    check_malloc();
    check_printf_double();
    check_refused_grant();
    printf("contract: %d failed\n", failed);
    return failed != 0;
}
