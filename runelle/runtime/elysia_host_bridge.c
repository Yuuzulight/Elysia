#if defined(_WIN32)
#ifndef _CRT_SECURE_NO_WARNINGS
#define _CRT_SECURE_NO_WARNINGS
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <bcrypt.h>
#include <direct.h>
#include <errno.h>
#include <fcntl.h>
#include <io.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#ifndef S_ISREG
#define S_ISREG(m) (((m) & _S_IFMT) == _S_IFREG)
#endif
#ifndef S_ISDIR
#define S_ISDIR(m) (((m) & _S_IFMT) == _S_IFDIR)
#endif
#ifdef _MSC_VER
#pragma comment(lib, "ws2_32.lib")
#pragma comment(lib, "bcrypt.lib")
#endif
#else
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#else
#ifndef _DEFAULT_SOURCE
#define _DEFAULT_SOURCE
#endif
#define _POSIX_C_SOURCE 200809L
#endif
#include <arpa/inet.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#if defined(__linux__)
#include <sys/random.h>
#endif
#endif

#include "elysia.h"

/* ============================================================================
 * Elysia Portable C11 Host Bridge & C ABI Library (Runelle 1.1.0)
 *
 * Dual-mode compilation:
 *   - Default: exports Runelle Stage-4 `el_*` bridge helpers AND the public
 *     `elysia_*` C ABI from include/elysia.h.
 *   - -DELYSIA_FFI_STANDALONE: exports only the `elysia_*` C ABI for linking
 *     into external C/C++ callers via target/libelysia.a (zero r4_* / main).
 *
 * Every `el_*` function takes <= 8 int32_t arguments and returns int32_t.
 * Portable across Linux x64/ARM64, macOS ARM64/x64, and Windows x64 MSVC.
 * ============================================================================
 */

/* --- Exact IEEE 802.3 CRC32 (matches storage.rs::crc) --- */

static uint32_t g_crc_table[256];
static int g_crc_init = 0;

static void el_crc_ensure(void) {
    if (g_crc_init) return;
    for (uint32_t i = 0; i < 256U; i++) {
        uint32_t c = i;
        for (int j = 0; j < 8; j++) {
            uint32_t mask = (uint32_t)(0U - (c & 1U));
            c = (c >> 1) ^ (mask & 0xedb88320U);
        }
        g_crc_table[i] = c;
    }
    g_crc_init = 1;
}

static uint32_t el_raw_crc32(const uint8_t *data, size_t len) {
    el_crc_ensure();
    uint32_t c = 0xffffffffU;
    for (size_t i = 0; i < len; i++) {
        c = g_crc_table[(c ^ data[i]) & 0xffU] ^ (c >> 8);
    }
    return ~c;
}

/* --- Little-endian encoding helpers --- */

static uint32_t el_rd_u32(const uint8_t *p) {
    return (uint32_t)p[0] |
           ((uint32_t)p[1] << 8) |
           ((uint32_t)p[2] << 16) |
           ((uint32_t)p[3] << 24);
}

static void el_wr_u32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xffU);
    p[1] = (uint8_t)((v >> 8) & 0xffU);
    p[2] = (uint8_t)((v >> 16) & 0xffU);
    p[3] = (uint8_t)((v >> 24) & 0xffU);
}

static uint64_t el_rd_u64(const uint8_t *p) {
    return (uint64_t)el_rd_u32(p) | ((uint64_t)el_rd_u32(p + 4) << 32);
}

static void el_wr_u64(uint8_t *p, uint64_t v) {
    el_wr_u32(p, (uint32_t)(v & 0xffffffffULL));
    el_wr_u32(p + 4, (uint32_t)(v >> 32));
}

static void el_raw_bloom_bits(uint64_t k, uint8_t out16[16]) {
    uint8_t kb[8];
    el_wr_u64(kb, k);
    uint32_t h = el_raw_crc32(kb, 8U);
    uint32_t b1 = h & 127U;
    uint32_t b2 = (h >> 8) & 127U;
    memset(out16, 0, 16U);
    out16[b1 >> 3] |= (uint8_t)(1U << (b1 & 7U));
    out16[b2 >> 3] |= (uint8_t)(1U << (b2 & 7U));
}

/* --- Clocks & CSPRNG --- */

static uint64_t el_raw_now_unix_ms(void) {
#if defined(_WIN32)
    FILETIME ft;
    GetSystemTimeAsFileTime(&ft);
    ULARGE_INTEGER u;
    u.LowPart = ft.dwLowDateTime;
    u.HighPart = ft.dwHighDateTime;
    const uint64_t epoch_diff = 116444736000000000ULL;
    if (u.QuadPart < epoch_diff) return 0ULL;
    return (u.QuadPart - epoch_diff) / 10000ULL;
#else
    struct timespec ts;
    if (clock_gettime(CLOCK_REALTIME, &ts) != 0) return 0ULL;
    if (ts.tv_sec < 0) return 0ULL;
    return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)(ts.tv_nsec / 1000000L);
#endif
}

#ifndef ELYSIA_FFI_STANDALONE
static uint64_t el_raw_mono_ns(void) {
#if defined(_WIN32)
    static LARGE_INTEGER freq = {0};
    if (freq.QuadPart == 0) QueryPerformanceFrequency(&freq);
    LARGE_INTEGER now;
    QueryPerformanceCounter(&now);
    if (freq.QuadPart <= 0) return 0ULL;
    uint64_t q = (uint64_t)now.QuadPart;
    uint64_t f = (uint64_t)freq.QuadPart;
    return (q / f) * 1000000000ULL + ((q % f) * 1000000000ULL) / f;
#else
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0ULL;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
#endif
}

static int el_raw_rand_bytes(uint8_t *out, size_t len) {
    if (len == 0) return 0;
#if defined(_WIN32)
    if (len > (size_t)ULONG_MAX) return -1;
    NTSTATUS st = BCryptGenRandom(NULL, (PUCHAR)out, (ULONG)len, BCRYPT_USE_SYSTEM_PREFERRED_RNG);
    return (st == 0) ? 0 : -1;
#elif defined(__APPLE__)
    arc4random_buf(out, len);
    return 0;
#elif defined(__linux__)
    size_t off = 0;
    while (off < len) {
        ssize_t n = getrandom(out + off, len - off, 0);
        if (n < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (n == 0) return -1;
        off += (size_t)n;
    }
    return 0;
#else
    int fd = open("/dev/urandom", O_RDONLY);
    if (fd < 0) return -1;
    size_t off = 0;
    while (off < len) {
        ssize_t n = read(fd, out + off, len - off);
        if (n < 0) {
            if (errno == EINTR) continue;
            close(fd);
            return -1;
        }
        if (n == 0) {
            close(fd);
            return -1;
        }
        off += (size_t)n;
    }
    close(fd);
    return 0;
#endif
}
#endif /* !ELYSIA_FFI_STANDALONE */

/* --- Portable Filesystem, Durability, Lockfiles & WAL --- */

static char *el_path_join(const char *dir, const char *name) {
    size_t dl = strlen(dir);
    size_t nl = strlen(name);
    int need_sep = (dl > 0 && dir[dl - 1] != '/' && dir[dl - 1] != '\\');
    char *out = (char *)malloc(dl + (size_t)need_sep + nl + 1U);
    if (!out) return NULL;
    memcpy(out, dir, dl);
    size_t pos = dl;
    if (need_sep) out[pos++] = '/';
    memcpy(out + pos, name, nl);
    out[pos + nl] = '\0';
    return out;
}

static int el_raw_mkdir_one(const char *p) {
#if defined(_WIN32)
    if (_mkdir(p) == 0 || errno == EEXIST) return 0;
    return -1;
#else
    if (mkdir(p, 0755) == 0) return 0;
    if (errno == EEXIST) {
        struct stat st;
        if (stat(p, &st) == 0 && S_ISDIR(st.st_mode)) return 0;
    }
    return -1;
#endif
}

static int el_raw_mkdir_p(const char *path) {
    if (!path || path[0] == '\0') return -1;
    size_t len = strlen(path);
    char *tmp = (char *)malloc(len + 1U);
    if (!tmp) return -1;
    memcpy(tmp, path, len + 1U);
    size_t start = 0;
#if defined(_WIN32)
    if (len >= 2 && tmp[1] == ':') start = 2;
#endif
    while (start < len && (tmp[start] == '/' || tmp[start] == '\\')) start++;
    for (size_t i = start; i <= len; i++) {
        if (tmp[i] == '/' || tmp[i] == '\\' || tmp[i] == '\0') {
            char saved = tmp[i];
            if (i > start) {
                tmp[i] = '\0';
                if (el_raw_mkdir_one(tmp) != 0) {
                    free(tmp);
                    return -1;
                }
            }
            tmp[i] = saved;
        }
    }
    free(tmp);
    return 0;
}

#if defined(_WIN32)
static int el_win32_errno(DWORD err) {
    switch (err) {
        case ERROR_FILE_NOT_FOUND:
        case ERROR_PATH_NOT_FOUND:
            return ENOENT;
        case ERROR_ACCESS_DENIED:
        case ERROR_SHARING_VIOLATION:
        case ERROR_LOCK_VIOLATION:
            return EACCES;
        case ERROR_ALREADY_EXISTS:
        case ERROR_FILE_EXISTS:
            return EEXIST;
        case ERROR_INVALID_HANDLE:
            return EBADF;
        case ERROR_DISK_FULL:
        case ERROR_HANDLE_DISK_FULL:
            return ENOSPC;
        default:
            return EIO;
    }
}
#endif

static int el_raw_dir_sync(const char *dir) {
    if (!dir || dir[0] == '\0') {
        errno = EINVAL;
        return -1;
    }
#if defined(_WIN32)
    HANDLE h = CreateFileA(
        dir,
        GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
        NULL);
    if (h == INVALID_HANDLE_VALUE) {
        errno = el_win32_errno(GetLastError());
        return -1;
    }
    int rc = 0;
    if (!FlushFileBuffers(h)) {
        DWORD err = GetLastError();
        /* Standard NTFS/FAT directory handles reject FlushFileBuffers without
         * write/volume privileges; MoveFileExA(..., MOVEFILE_WRITE_THROUGH)
         * provides the directory rename durability barrier on Windows. */
        if (err != ERROR_ACCESS_DENIED &&
            err != ERROR_INVALID_FUNCTION &&
            err != ERROR_INVALID_PARAMETER &&
            err != ERROR_INVALID_HANDLE) {
            errno = el_win32_errno(err);
            rc = -1;
        }
    }
    int saved = errno;
    CloseHandle(h);
    errno = saved;
    return rc;
#else
    int fd = open(dir, O_RDONLY | O_DIRECTORY);
    if (fd < 0) return -1;
    int rc = fsync(fd);
    int saved = errno;
    close(fd);
    errno = saved;
    return (rc == 0) ? 0 : -1;
#endif
}

static int el_raw_rename_atomic(const char *src, const char *dst) {
    if (!src || !dst || src[0] == '\0' || dst[0] == '\0') {
        errno = EINVAL;
        return -1;
    }
#if defined(_WIN32)
    const DWORD flags = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
    for (int attempt = 0; attempt < 4; attempt++) {
        if (MoveFileExA(src, dst, flags)) {
            return 0;
        }
        DWORD err = GetLastError();
        if (err == ERROR_SHARING_VIOLATION && attempt < 3) {
            Sleep(1U << attempt);
            continue;
        }
        errno = el_win32_errno(err);
        return -1;
    }
    errno = EIO;
    return -1;
#else
    return (rename(src, dst) == 0) ? 0 : -1;
#endif
}

static int el_raw_write_all_fd(int fd, const uint8_t *data, size_t len) {
    size_t off = 0;
    while (off < len) {
#if defined(_WIN32)
        unsigned int chunk = (len - off > 1U << 30) ? (1U << 30) : (unsigned int)(len - off);
        int n = _write(fd, data + off, chunk);
        if (n <= 0) return -1;
        off += (size_t)n;
#else
        ssize_t n = write(fd, data + off, len - off);
        if (n < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (n == 0) return -1;
        off += (size_t)n;
#endif
    }
    return 0;
}

static int el_raw_fsync_fd(int fd) {
    if (fd < 0) {
        errno = EBADF;
        return -1;
    }
#if defined(_WIN32)
    intptr_t osfh = _get_osfhandle(fd);
    if (osfh == -1 || (HANDLE)osfh == INVALID_HANDLE_VALUE) {
        errno = EBADF;
        return -1;
    }
    if (!FlushFileBuffers((HANDLE)osfh)) {
        errno = el_win32_errno(GetLastError());
        return -1;
    }
    return 0;
#else
    return (fsync(fd) == 0) ? 0 : -1;
#endif
}

static int el_raw_publish(const char *dir, const char *name, const uint8_t *data, size_t len,
                          const char *tmp_name, int excl) {
    if (len > 0 && !data) {
        errno = EINVAL;
        return -1;
    }
    char *tmp_path = el_path_join(dir, tmp_name);
    char *dst_path = el_path_join(dir, name);
    if (!tmp_path || !dst_path) {
        free(tmp_path);
        free(dst_path);
        return -1;
    }
    int flags;
    int fd;
#if defined(_WIN32)
    flags = _O_WRONLY | _O_CREAT | _O_BINARY | (excl ? _O_EXCL : _O_TRUNC);
    fd = _open(tmp_path, flags, _S_IREAD | _S_IWRITE);
#else
    flags = O_WRONLY | O_CREAT | (excl ? O_EXCL : O_TRUNC);
    fd = open(tmp_path, flags, 0644);
#endif
    if (fd < 0) {
        free(tmp_path);
        free(dst_path);
        return -1;
    }
    int ok = (el_raw_write_all_fd(fd, data, len) == 0 && el_raw_fsync_fd(fd) == 0);
    int saved = errno;
#if defined(_WIN32)
    if (_close(fd) != 0) {
        if (ok) saved = errno;
        ok = 0;
    }
#else
    if (close(fd) != 0) {
        if (ok) saved = errno;
        ok = 0;
    }
#endif
    if (!ok) {
#if defined(_WIN32)
        (void)_unlink(tmp_path);
#else
        (void)unlink(tmp_path);
#endif
        free(tmp_path);
        free(dst_path);
        errno = saved;
        return -1;
    }
    if (el_raw_rename_atomic(tmp_path, dst_path) != 0) {
        saved = errno;
#if defined(_WIN32)
        (void)_unlink(tmp_path);
#else
        (void)unlink(tmp_path);
#endif
        free(tmp_path);
        free(dst_path);
        errno = saved;
        return -1;
    }
    int rc = el_raw_dir_sync(dir);
    free(tmp_path);
    free(dst_path);
    return rc;
}

static int el_raw_read_file(const char *path, uint8_t **out_buf, size_t *out_len, int *not_found) {
    if (not_found) *not_found = 0;
    *out_buf = NULL;
    *out_len = 0;
#if defined(_WIN32)
    int fd = _open(path, _O_RDONLY | _O_BINARY);
#else
    int fd = open(path, O_RDONLY);
#endif
    if (fd < 0) {
        if (errno == ENOENT && not_found) *not_found = 1;
        return -1;
    }
    size_t cap = 4096U;
    struct stat st;
    if (fstat(fd, &st) == 0 && S_ISREG(st.st_mode) && st.st_size >= 0) {
        size_t sz = (size_t)st.st_size;
        if (sz > 64U * 1024U * 1024U) {
#if defined(_WIN32)
            _close(fd);
#else
            close(fd);
#endif
            return -1;
        }
        cap = (sz > 0) ? sz : 1U;
    } else if (fstat(fd, &st) == 0 && S_ISDIR(st.st_mode)) {
#if defined(_WIN32)
        _close(fd);
#else
        close(fd);
#endif
        return -1;
    }
    uint8_t *buf = (uint8_t *)malloc(cap);
    if (!buf) {
#if defined(_WIN32)
        _close(fd);
#else
        close(fd);
#endif
        return -1;
    }
    size_t len = 0;
    for (;;) {
        if (len == cap) {
            if (cap >= 64U * 1024U * 1024U) {
                free(buf);
#if defined(_WIN32)
                _close(fd);
#else
                close(fd);
#endif
                return -1;
            }
            size_t ncap = cap * 2U;
            if (ncap > 64U * 1024U * 1024U) ncap = 64U * 1024U * 1024U;
            uint8_t *nb = (uint8_t *)realloc(buf, ncap);
            if (!nb) {
                free(buf);
#if defined(_WIN32)
                _close(fd);
#else
                close(fd);
#endif
                return -1;
            }
            buf = nb;
            cap = ncap;
        }
#if defined(_WIN32)
        unsigned int want = (cap - len > 1U << 20) ? (1U << 20) : (unsigned int)(cap - len);
        int n = _read(fd, buf + len, want);
        if (n < 0) {
            free(buf);
            _close(fd);
            return -1;
        }
        if (n == 0) break;
        len += (size_t)n;
#else
        ssize_t n = read(fd, buf + len, cap - len);
        if (n < 0) {
            if (errno == EINTR) continue;
            free(buf);
            close(fd);
            return -1;
        }
        if (n == 0) break;
        len += (size_t)n;
#endif
    }
#if defined(_WIN32)
    _close(fd);
#else
    close(fd);
#endif
    *out_buf = buf;
    *out_len = len;
    return 0;
}

#ifndef ELYSIA_FFI_STANDALONE
static int el_raw_write_file(const char *path, const uint8_t *data, size_t len) {
#if defined(_WIN32)
    int fd = _open(path, _O_WRONLY | _O_CREAT | _O_TRUNC | _O_BINARY, _S_IREAD | _S_IWRITE);
#else
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0644);
#endif
    if (fd < 0) return -1;
    int ok = (el_raw_write_all_fd(fd, data, len) == 0);
#if defined(_WIN32)
    if (_close(fd) != 0) ok = 0;
#else
    if (close(fd) != 0) ok = 0;
#endif
    return ok ? 0 : -1;
}

static int el_raw_file_exists(const char *path) {
    struct stat st;
    return (stat(path, &st) == 0) ? 1 : 0;
}
#endif /* !ELYSIA_FFI_STANDALONE */

static int el_raw_file_is_empty(const char *path) {
    struct stat st;
    if (stat(path, &st) != 0) return 0;
#if defined(_WIN32)
    return ((st.st_mode & _S_IFREG) != 0 && st.st_size == 0) ? 1 : 0;
#else
    return (S_ISREG(st.st_mode) && st.st_size == 0) ? 1 : 0;
#endif
}

static int el_raw_file_remove(const char *path) {
#if defined(_WIN32)
    if (_unlink(path) == 0) return 0;
    return (_rmdir(path) == 0) ? 0 : -1;
#else
    if (unlink(path) == 0) return 0;
    if (errno == EISDIR) return (rmdir(path) == 0) ? 0 : -1;
    return -1;
#endif
}

#ifndef ELYSIA_FFI_STANDALONE
static int el_raw_rm_rf(const char *path) {
    if (!path || path[0] == '\0') return -1;
    if (strcmp(path, "/") == 0 || strcmp(path, ".") == 0 || strcmp(path, "..") == 0) return -1;
#if defined(_WIN32)
    DWORD attr = GetFileAttributesA(path);
    if (attr == INVALID_FILE_ATTRIBUTES) return 0;
    if (!(attr & FILE_ATTRIBUTE_DIRECTORY)) {
        return DeleteFileA(path) ? 0 : -1;
    }
    char *pattern = el_path_join(path, "*");
    if (!pattern) return -1;
    WIN32_FIND_DATAA ffd;
    HANDLE h = FindFirstFileA(pattern, &ffd);
    free(pattern);
    if (h != INVALID_HANDLE_VALUE) {
        do {
            if (strcmp(ffd.cFileName, ".") == 0 || strcmp(ffd.cFileName, "..") == 0) continue;
            char *child = el_path_join(path, ffd.cFileName);
            if (child) {
                (void)el_raw_rm_rf(child);
                free(child);
            }
        } while (FindNextFileA(h, &ffd));
        FindClose(h);
    }
    return RemoveDirectoryA(path) ? 0 : -1;
#else
    struct stat st;
    if (lstat(path, &st) != 0) return (errno == ENOENT) ? 0 : -1;
    if (!S_ISDIR(st.st_mode)) {
        return (unlink(path) == 0) ? 0 : -1;
    }
    DIR *d = opendir(path);
    if (!d) return -1;
    struct dirent *ent;
    int rc = 0;
    while ((ent = readdir(d)) != NULL) {
        if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) continue;
        char *child = el_path_join(path, ent->d_name);
        if (!child) {
            rc = -1;
            break;
        }
        if (el_raw_rm_rf(child) != 0) rc = -1;
        free(child);
    }
    closedir(d);
    if (rmdir(path) != 0) rc = -1;
    return rc;
#endif
}
#endif /* !ELYSIA_FFI_STANDALONE */

/* --- Exclusive Lock Table --- */

#define EL_MAX_LOCKS 512
#if defined(_WIN32)
static HANDLE g_locks[EL_MAX_LOCKS];
#else
static int g_locks[EL_MAX_LOCKS];
#endif
static uint8_t g_lock_used[EL_MAX_LOCKS];

static int el_raw_flock_open(const char *lock_path) {
    if (!lock_path || lock_path[0] == '\0') {
        errno = EINVAL;
        return -1;
    }
    int slot = -1;
    for (int i = 1; i < EL_MAX_LOCKS; i++) {
        if (!g_lock_used[i]) {
            slot = i;
            break;
        }
    }
    if (slot < 0) return -1;
#if defined(_WIN32)
    HANDLE h = CreateFileA(lock_path, GENERIC_READ | GENERIC_WRITE,
                           FILE_SHARE_READ | FILE_SHARE_WRITE,
                           NULL, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        errno = el_win32_errno(GetLastError());
        return -1;
    }
    OVERLAPPED ov;
    memset(&ov, 0, sizeof(ov));
    if (!LockFileEx(h, LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY, 0, 1, 0, &ov)) {
        DWORD err = GetLastError();
        CloseHandle(h);
        if (err == ERROR_LOCK_VIOLATION) {
            errno = EWOULDBLOCK;
            return 0;
        }
        errno = el_win32_errno(err);
        return -1;
    }
    g_locks[slot] = h;
    g_lock_used[slot] = 1;
    return slot;
#else
    int fd = open(lock_path, O_RDWR | O_CREAT, 0644);
    if (fd < 0) return -1;
    if (flock(fd, LOCK_EX | LOCK_NB) != 0) {
        int e = errno;
        close(fd);
        return (e == EWOULDBLOCK || e == EAGAIN) ? 0 : -1;
    }
    g_locks[slot] = fd;
    g_lock_used[slot] = 1;
    return slot;
#endif
}

static int el_raw_flock_close(int slot) {
    if (slot <= 0 || slot >= EL_MAX_LOCKS || !g_lock_used[slot]) return -1;
    int rc = 0;
#if defined(_WIN32)
    if (g_locks[slot] == NULL || g_locks[slot] == INVALID_HANDLE_VALUE) {
        g_locks[slot] = NULL;
        g_lock_used[slot] = 0;
        errno = EBADF;
        return -1;
    }
    OVERLAPPED ov;
    memset(&ov, 0, sizeof(ov));
    if (!UnlockFileEx(g_locks[slot], 0, 1, 0, &ov)) {
        errno = el_win32_errno(GetLastError());
        rc = -1;
    }
    if (!CloseHandle(g_locks[slot])) {
        if (rc == 0) errno = el_win32_errno(GetLastError());
        rc = -1;
    }
    g_locks[slot] = NULL;
#else
    (void)flock(g_locks[slot], LOCK_UN);
    if (close(g_locks[slot]) != 0) rc = -1;
    g_locks[slot] = -1;
#endif
    g_lock_used[slot] = 0;
    return rc;
}

/* --- Append/Sync WAL FD Table --- */

#define EL_MAX_WALS 512
static int g_wals[EL_MAX_WALS];
static uint8_t g_wal_used[EL_MAX_WALS];

static int el_raw_wal_open(const char *path, int do_trunc, uint64_t trunc_len) {
    if (!path || path[0] == '\0') {
        errno = EINVAL;
        return -1;
    }
    int slot = -1;
    for (int i = 1; i < EL_MAX_WALS; i++) {
        if (!g_wal_used[i]) {
            slot = i;
            break;
        }
    }
    if (slot < 0) return -1;
#if defined(_WIN32)
    if (do_trunc && trunc_len > (uint64_t)INT64_MAX) {
        errno = EINVAL;
        return -1;
    }
    int fd = _open(path, _O_RDWR | _O_BINARY, _S_IREAD | _S_IWRITE);
    if (fd < 0) return -1;
    if (do_trunc) {
        errno_t te = _chsize_s(fd, (__int64)trunc_len);
        if (te != 0) {
            _close(fd);
            errno = te;
            return -1;
        }
        if (el_raw_fsync_fd(fd) != 0) {
            int saved = errno;
            _close(fd);
            errno = saved;
            return -1;
        }
    }
    if (_lseeki64(fd, 0, SEEK_END) < 0) {
        int saved = errno;
        _close(fd);
        errno = saved;
        return -1;
    }
#else
    if (do_trunc && ((off_t)trunc_len < 0 || (uint64_t)(off_t)trunc_len != trunc_len)) {
        errno = EINVAL;
        return -1;
    }
    int fd = open(path, O_RDWR, 0644);
    if (fd < 0) return -1;
    if (do_trunc) {
        if (ftruncate(fd, (off_t)trunc_len) != 0 || el_raw_fsync_fd(fd) != 0) {
            int saved = errno;
            close(fd);
            errno = saved;
            return -1;
        }
    }
    if (lseek(fd, 0, SEEK_END) < 0) {
        int saved = errno;
        close(fd);
        errno = saved;
        return -1;
    }
#endif
    g_wals[slot] = fd;
    g_wal_used[slot] = 1;
    return slot;
}

static int el_raw_wal_append_sync(int slot, const uint8_t *data, size_t len) {
    if (slot <= 0 || slot >= EL_MAX_WALS || !g_wal_used[slot]) return -1;
    int fd = g_wals[slot];
    if (el_raw_write_all_fd(fd, data, len) != 0) return -1;
    return el_raw_fsync_fd(fd);
}

static int el_raw_wal_close(int slot) {
    if (slot <= 0 || slot >= EL_MAX_WALS || !g_wal_used[slot]) return -1;
#if defined(_WIN32)
    int rc = _close(g_wals[slot]);
#else
    int rc = close(g_wals[slot]);
#endif
    g_wals[slot] = -1;
    g_wal_used[slot] = 0;
    return (rc == 0) ? 0 : -1;
}

/* --- Framed record & SSTable helpers for the C ABI --- */

static uint8_t *el_raw_frame(const uint8_t *data, size_t len, size_t *out_len) {
    if (len > (size_t)UINT32_MAX) return NULL;
    size_t total = 12U + len;
    uint8_t *b = (uint8_t *)malloc(total);
    if (!b) return NULL;
    el_wr_u32(b, (uint32_t)len);
    el_wr_u32(b + 4, el_raw_crc32(b, 4U));
    if (len > 0) memcpy(b + 8, data, len);
    el_wr_u32(b + 8 + len, el_raw_crc32(data, len));
    *out_len = total;
    return b;
}

static int el_raw_scan_frames(const uint8_t *b, size_t len,
                              const uint8_t ***out_ptrs, size_t **out_lens,
                              size_t *out_count, size_t *out_end) {
    size_t cap = 16U;
    size_t cnt = 0;
    const uint8_t **ptrs = (const uint8_t **)malloc(cap * sizeof(*ptrs));
    size_t *lens = (size_t *)malloc(cap * sizeof(*lens));
    if (!ptrs || !lens) {
        free(ptrs);
        free(lens);
        return -1;
    }
    size_t off = 0;
    while (len - off >= 8U) {
        if (el_raw_crc32(b + off, 4U) != el_rd_u32(b + off + 4U)) {
            free(ptrs);
            free(lens);
            return -1;
        }
        size_t n = (size_t)el_rd_u32(b + off);
        if (len - off - 8U < n || len - off - 8U - n < 4U) break;
        const uint8_t *row = b + off + 8U;
        if (el_raw_crc32(row, n) != el_rd_u32(row + n)) {
            free(ptrs);
            free(lens);
            return -1;
        }
        if (cnt == cap) {
            cap *= 2U;
            const uint8_t **np = (const uint8_t **)realloc(ptrs, cap * sizeof(*np));
            size_t *nl = (size_t *)realloc(lens, cap * sizeof(*nl));
            if (!np || !nl) {
                free(np ? np : ptrs);
                free(nl ? nl : lens);
                return -1;
            }
            ptrs = np;
            lens = nl;
        }
        ptrs[cnt] = row;
        lens[cnt] = n;
        cnt++;
        off += 12U + n;
    }
    *out_ptrs = ptrs;
    *out_lens = lens;
    *out_count = cnt;
    *out_end = off;
    return 0;
}

static int el_raw_unpack_one(const uint8_t *b, size_t len, const uint8_t **out_ptr, size_t *out_len) {
    const uint8_t **ptrs = NULL;
    size_t *lens = NULL;
    size_t cnt = 0, end = 0;
    if (el_raw_scan_frames(b, len, &ptrs, &lens, &cnt, &end) != 0) return -1;
    int ok = (cnt == 1 && end == len);
    if (ok) {
        *out_ptr = ptrs[0];
        *out_len = lens[0];
    }
    free(ptrs);
    free(lens);
    return ok ? 0 : -1;
}

/* --- C ABI Implementation (include/elysia.h) --- */

typedef struct {
    uint64_t key;
    uint64_t clk_ms;
    uint64_t clk_ctr;
    uint64_t device;
    uint64_t value;
    uint8_t deleted;
} el_sync_entry;

typedef struct {
    el_sync_entry *items;
    size_t len;
    size_t cap;
} el_sync_map;

static int el_smap_bsearch(const el_sync_map *m, uint64_t key, size_t *out_idx) {
    size_t lo = 0, hi = m->len;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2U;
        if (m->items[mid].key < key) lo = mid + 1U;
        else if (m->items[mid].key > key) hi = mid;
        else {
            *out_idx = mid;
            return 1;
        }
    }
    *out_idx = lo;
    return 0;
}

static int el_smap_put(el_sync_map *m, const el_sync_entry *e) {
    size_t idx = 0;
    if (el_smap_bsearch(m, e->key, &idx)) {
        m->items[idx] = *e;
        return 0;
    }
    if (m->len == m->cap) {
        size_t ncap = (m->cap == 0) ? 16U : m->cap * 2U;
        el_sync_entry *ni = (el_sync_entry *)realloc(m->items, ncap * sizeof(*ni));
        if (!ni) return -1;
        m->items = ni;
        m->cap = ncap;
    }
    if (idx < m->len) {
        memmove(m->items + idx + 1U, m->items + idx, (m->len - idx) * sizeof(*m->items));
    }
    m->items[idx] = *e;
    m->len++;
    return 0;
}

static void el_smap_free(el_sync_map *m) {
    free(m->items);
    m->items = NULL;
    m->len = 0;
    m->cap = 0;
}

typedef struct {
    uint8_t level;
    uint64_t id;
} el_run_ref;

typedef struct {
    uint64_t key;
    uint64_t value;
    uint8_t has_val;
} el_kv_entry;

typedef struct {
    el_kv_entry *items;
    size_t len;
    size_t cap;
} el_kv_map;

static int el_kvmap_bsearch(const el_kv_map *m, uint64_t key, size_t *out_idx) {
    size_t lo = 0, hi = m->len;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2U;
        if (m->items[mid].key < key) lo = mid + 1U;
        else if (m->items[mid].key > key) hi = mid;
        else {
            *out_idx = mid;
            return 1;
        }
    }
    *out_idx = lo;
    return 0;
}

static int el_kvmap_put(el_kv_map *m, uint64_t key, uint8_t has_val, uint64_t val) {
    size_t idx = 0;
    if (el_kvmap_bsearch(m, key, &idx)) {
        m->items[idx].has_val = has_val;
        m->items[idx].value = val;
        return 0;
    }
    if (m->len == m->cap) {
        size_t ncap = (m->cap == 0) ? 16U : m->cap * 2U;
        el_kv_entry *ni = (el_kv_entry *)realloc(m->items, ncap * sizeof(*ni));
        if (!ni) return -1;
        m->items = ni;
        m->cap = ncap;
    }
    if (idx < m->len) {
        memmove(m->items + idx + 1U, m->items + idx, (m->len - idx) * sizeof(*m->items));
    }
    m->items[idx].key = key;
    m->items[idx].has_val = has_val;
    m->items[idx].value = val;
    m->len++;
    return 0;
}

static void el_kvmap_free(el_kv_map *m) {
    free(m->items);
    m->items = NULL;
    m->len = 0;
    m->cap = 0;
}

struct elysia_db {
    char *dir;
    uint64_t id;
    uint64_t gen;
    uint64_t wal_id_num;
    int lock_slot;
    int wal_slot;
    el_kv_map store_rows;
    el_sync_map sync_rows;
    int failed;
};

static int el_parse_exact_u64_str(const char *s, uint64_t *out) {
    if (!s || s[0] == '\0') return 0;
    uint64_t v = 0;
    for (size_t i = 0; s[i] != '\0'; i++) {
        if (s[i] < '0' || s[i] > '9') return 0;
        uint64_t d = (uint64_t)(s[i] - '0');
        if (v > (UINT64_MAX - d) / 10ULL) return 0;
        v = v * 10ULL + d;
    }
    char chk[32];
    snprintf(chk, sizeof(chk), "%llu", (unsigned long long)v);
    if (strcmp(chk, s) != 0) return 0;
    *out = v;
    return 1;
}

static int el_cabi_is_stale(const char *name, uint64_t gen, uint64_t wal,
                            const el_run_ref *runs, size_t nruns) {
    if (strcmp(name, "PENDING") == 0) return 1;
    uint64_t id = 0;
    if (strncmp(name, "MANIFEST-", 9) == 0 && el_parse_exact_u64_str(name + 9, &id)) {
        return id != gen;
    }
    size_t len = strlen(name);
    if (len > 4 && strcmp(name + len - 4, ".wal") == 0) {
        char tmp[64];
        if (len - 4 < sizeof(tmp)) {
            memcpy(tmp, name, len - 4);
            tmp[len - 4] = '\0';
            if (el_parse_exact_u64_str(tmp, &id)) return id != wal;
        }
    }
    if (len > 4 && strcmp(name + len - 4, ".sst") == 0) {
        char tmp[64];
        if (len - 4 < sizeof(tmp)) {
            memcpy(tmp, name, len - 4);
            tmp[len - 4] = '\0';
            if (el_parse_exact_u64_str(tmp, &id)) {
                for (size_t i = 0; i < nruns; i++) {
                    if (runs[i].id == id) return 0;
                }
                return 1;
            }
        }
    }
    return 0;
}

static void el_cabi_cleanup(const char *dir, uint64_t gen, uint64_t wal,
                            const el_run_ref *runs, size_t nruns) {
#if defined(_WIN32)
    char *pat = el_path_join(dir, "*");
    if (!pat) return;
    WIN32_FIND_DATAA ffd;
    HANDLE h = FindFirstFileA(pat, &ffd);
    free(pat);
    if (h == INVALID_HANDLE_VALUE) return;
    do {
        if (el_cabi_is_stale(ffd.cFileName, gen, wal, runs, nruns)) {
            char *p = el_path_join(dir, ffd.cFileName);
            if (p) {
                (void)el_raw_file_remove(p);
                free(p);
            }
        }
    } while (FindNextFileA(h, &ffd));
    FindClose(h);
#else
    DIR *d = opendir(dir);
    if (!d) return;
    struct dirent *ent;
    while ((ent = readdir(d)) != NULL) {
        if (el_cabi_is_stale(ent->d_name, gen, wal, runs, nruns)) {
            char *p = el_path_join(dir, ent->d_name);
            if (p) {
                (void)el_raw_file_remove(p);
                free(p);
            }
        }
    }
    closedir(d);
#endif
}

static int el_cabi_check_fresh_dir(const char *dir) {
#if defined(_WIN32)
    char *pat = el_path_join(dir, "*");
    if (!pat) return -1;
    WIN32_FIND_DATAA ffd;
    HANDLE h = FindFirstFileA(pat, &ffd);
    free(pat);
    if (h == INVALID_HANDLE_VALUE) return -1;
    int ok = 1;
    do {
        const char *n = ffd.cFileName;
        if (strcmp(n, ".") == 0 || strcmp(n, "..") == 0) continue;
        if (strcmp(n, "LOCK") == 0 || strcmp(n, "PENDING") == 0 || strcmp(n, "MANIFEST-1") == 0) continue;
        if (strcmp(n, "1.wal") == 0) {
            char *p = el_path_join(dir, n);
            int empty = p ? el_raw_file_is_empty(p) : 0;
            free(p);
            if (empty) continue;
        }
        ok = 0;
        break;
    } while (FindNextFileA(h, &ffd));
    FindClose(h);
    return ok ? 0 : -1;
#else
    DIR *d = opendir(dir);
    if (!d) return -1;
    struct dirent *ent;
    int ok = 1;
    while ((ent = readdir(d)) != NULL) {
        const char *n = ent->d_name;
        if (strcmp(n, ".") == 0 || strcmp(n, "..") == 0) continue;
        if (strcmp(n, "LOCK") == 0 || strcmp(n, "PENDING") == 0 || strcmp(n, "MANIFEST-1") == 0) continue;
        if (strcmp(n, "1.wal") == 0) {
            char *p = el_path_join(dir, n);
            int empty = p ? el_raw_file_is_empty(p) : 0;
            free(p);
            if (empty) continue;
        }
        ok = 0;
        break;
    }
    closedir(d);
    return ok ? 0 : -1;
#endif
}

static int el_cabi_parse_sst(const uint8_t *bytes, size_t len, el_kv_map *dst) {
    const uint8_t **blocks = NULL;
    size_t *blens = NULL;
    size_t nblocks = 0, end = 0;
    if (el_raw_scan_frames(bytes, len, &blocks, &blens, &nblocks, &end) != 0) return -1;
    if (end != len || nblocks < 3) {
        free(blocks);
        free(blens);
        return -1;
    }
    size_t ndata = nblocks - 3;
    const uint8_t *bloom = blocks[ndata];
    size_t bloom_len = blens[ndata];
    const uint8_t *index = blocks[ndata + 1];
    size_t index_len = blens[ndata + 1];
    const uint8_t *footer = blocks[ndata + 2];
    size_t footer_len = blens[ndata + 2];
    if (bloom_len != 16 || footer_len != 8 || memcmp(footer, "ELYSST01", 8) != 0 ||
        index_len != 16U * ndata) {
        free(blocks);
        free(blens);
        return -1;
    }
    uint8_t calc_bloom[16];
    memset(calc_bloom, 0, 16);
    uint64_t offset = 0;
    int has_prev = 0;
    uint64_t prev_k = 0;
    el_kv_map tmp = {0};
    for (size_t i = 0; i < ndata; i++) {
        const uint8_t **rows = NULL;
        size_t *rlens = NULL;
        size_t nrows = 0, rend = 0;
        if (el_raw_scan_frames(blocks[i], blens[i], &rows, &rlens, &nrows, &rend) != 0 ||
            rend != blens[i] || nrows == 0 || nrows > 64 ||
            el_rd_u64(index + i * 16U + 8U) != offset) {
            free(rows);
            free(rlens);
            el_kvmap_free(&tmp);
            free(blocks);
            free(blens);
            return -1;
        }
        offset += (uint64_t)blens[i] + 12ULL;
        for (size_t j = 0; j < nrows; j++) {
            if (rlens[j] != 8 && rlens[j] != 16) {
                free(rows);
                free(rlens);
                el_kvmap_free(&tmp);
                free(blocks);
                free(blens);
                return -1;
            }
            uint64_t k = el_rd_u64(rows[j]);
            uint8_t hv = (rlens[j] == 16) ? 1 : 0;
            uint64_t v = hv ? el_rd_u64(rows[j] + 8) : 0;
            if ((j == 0 && el_rd_u64(index + i * 16U) != k) || (has_prev && prev_k >= k)) {
                free(rows);
                free(rlens);
                el_kvmap_free(&tmp);
                free(blocks);
                free(blens);
                return -1;
            }
            has_prev = 1;
            prev_k = k;
            uint8_t kb[16];
            el_raw_bloom_bits(k, kb);
            for (int z = 0; z < 16; z++) calc_bloom[z] |= kb[z];
            if (el_kvmap_put(&tmp, k, hv, v) != 0) {
                free(rows);
                free(rlens);
                el_kvmap_free(&tmp);
                free(blocks);
                free(blens);
                return -1;
            }
        }
        free(rows);
        free(rlens);
    }
    if (memcmp(calc_bloom, bloom, 16) != 0) {
        el_kvmap_free(&tmp);
        free(blocks);
        free(blens);
        return -1;
    }
    for (size_t i = 0; i < tmp.len; i++) {
        if (el_kvmap_put(dst, tmp.items[i].key, tmp.items[i].has_val, tmp.items[i].value) != 0) {
            el_kvmap_free(&tmp);
            free(blocks);
            free(blens);
            return -1;
        }
    }
    el_kvmap_free(&tmp);
    free(blocks);
    free(blens);
    return 0;
}

static int el_cabi_wal_write(elysia_db *db, uint64_t k, uint8_t has_val, uint64_t v) {
    uint8_t rec[16];
    el_wr_u64(rec, k);
    size_t rlen = 8U;
    if (has_val) {
        el_wr_u64(rec + 8, v);
        rlen = 16U;
    }
    size_t flen = 0;
    uint8_t *fr = el_raw_frame(rec, rlen, &flen);
    if (!fr) return -1;
    int rc = el_raw_wal_append_sync(db->wal_slot, fr, flen);
    free(fr);
    if (rc != 0) return -1;
    return el_kvmap_put(&db->store_rows, k, has_val, v);
}

static int el_cabi_snapshot_sync(elysia_db *db, const el_sync_map *m) {
    const size_t max_rows = (8U * 1024U * 1024U) / 41U;
    if (m->len > max_rows) return -1;
    size_t raw_len = 8U + m->len * 41U;
    uint8_t *raw = (uint8_t *)malloc(raw_len);
    if (!raw) return -1;
    el_wr_u64(raw, db->id);
    for (size_t i = 0; i < m->len; i++) {
        uint8_t *p = raw + 8U + i * 41U;
        el_wr_u64(p, m->items[i].key);
        el_wr_u64(p + 8, m->items[i].clk_ms);
        el_wr_u64(p + 16, m->items[i].clk_ctr);
        el_wr_u64(p + 24, m->items[i].device);
        p[32] = m->items[i].deleted ? 1U : 0U;
        el_wr_u64(p + 33, m->items[i].value);
    }
    size_t flen = 0;
    uint8_t *fr = el_raw_frame(raw, raw_len, &flen);
    free(raw);
    if (!fr) return -1;
    int rc = el_raw_publish(db->dir, "SYNC", fr, flen, "PENDING", 1);
    free(fr);
    return rc;
}

static int el_cabi_commit_one(elysia_db *db, uint64_t k, uint8_t deleted, uint64_t v) {
    if (db->failed) return ELYSIA_IO;
    uint64_t hi_ms = 0, hi_ctr = 0;
    for (size_t i = 0; i < db->sync_rows.len; i++) {
        uint64_t cm = db->sync_rows.items[i].clk_ms;
        uint64_t cc = db->sync_rows.items[i].clk_ctr;
        if (cm > hi_ms || (cm == hi_ms && cc > hi_ctr)) {
            hi_ms = cm;
            hi_ctr = cc;
        }
    }
    uint64_t now_ms = el_raw_now_unix_ms();
    uint64_t next_ms = hi_ms, next_ctr = hi_ctr;
    if (now_ms > hi_ms) {
        next_ms = now_ms;
        next_ctr = 0;
    } else {
        if (hi_ctr == UINT64_MAX) return ELYSIA_IO;
        next_ctr = hi_ctr + 1ULL;
    }
    el_sync_map next = {0};
    if (db->sync_rows.len > 0) {
        next.items = (el_sync_entry *)malloc(db->sync_rows.cap * sizeof(*next.items));
        if (!next.items) return ELYSIA_IO;
        memcpy(next.items, db->sync_rows.items, db->sync_rows.len * sizeof(*next.items));
        next.len = db->sync_rows.len;
        next.cap = db->sync_rows.cap;
    }
    el_sync_entry e;
    e.key = k;
    e.clk_ms = next_ms;
    e.clk_ctr = next_ctr;
    e.device = db->id;
    e.deleted = deleted;
    e.value = deleted ? 0ULL : v;
    if (el_smap_put(&next, &e) != 0) {
        el_smap_free(&next);
        return ELYSIA_IO;
    }
    db->failed = 1;
    if (el_cabi_snapshot_sync(db, &next) != 0 ||
        el_cabi_wal_write(db, k, deleted ? 0U : 1U, e.value) != 0) {
        el_smap_free(&next);
        return ELYSIA_IO;
    }
    el_smap_free(&db->sync_rows);
    db->sync_rows = next;
    db->failed = 0;
    return ELYSIA_OK;
}

int32_t elysia_open(const char *path, uint64_t device, elysia_db **out) {
    if (!out || !path || *out != NULL || path[0] == '\0') return ELYSIA_INVALID;
    if (el_raw_mkdir_p(path) != 0) return ELYSIA_IO;
    elysia_db *db = (elysia_db *)calloc(1, sizeof(*db));
    if (!db) return ELYSIA_IO;
    db->lock_slot = -1;
    db->wal_slot = -1;
    db->id = device;
    db->dir = (char *)malloc(strlen(path) + 1U);
    if (!db->dir) {
        free(db);
        return ELYSIA_IO;
    }
    strcpy(db->dir, path);
    char *lock_path = el_path_join(db->dir, "LOCK");
    if (!lock_path) {
        free(db->dir);
        free(db);
        return ELYSIA_IO;
    }
    db->lock_slot = el_raw_flock_open(lock_path);
    free(lock_path);
    if (db->lock_slot <= 0) {
        free(db->dir);
        free(db);
        return ELYSIA_IO;
    }

    el_run_ref *runs = NULL;
    size_t nruns = 0;
    char *cur_path = el_path_join(db->dir, "CURRENT");
    uint8_t *cur_raw = NULL;
    size_t cur_len = 0;
    int nf = 0;
    if (!cur_path) goto fail_io;
    if (el_raw_read_file(cur_path, &cur_raw, &cur_len, &nf) != 0) {
        free(cur_path);
        cur_path = NULL;
        if (!nf) goto fail_io;
        if (el_cabi_check_fresh_dir(db->dir) != 0) goto fail_io;
        db->gen = 1;
        db->wal_id_num = 1;
        el_cabi_cleanup(db->dir, 1, 1, NULL, 0);
        if (el_raw_publish(db->dir, "1.wal", NULL, 0, "PENDING", 1) != 0) goto fail_io;
        uint8_t man[24];
        memcpy(man, "ELYMAN01", 8);
        el_wr_u64(man + 8, 1);
        el_wr_u64(man + 16, 1);
        size_t mflen = 0, cflen = 0;
        uint8_t *mfr = el_raw_frame(man, 24, &mflen);
        uint8_t gbuf[8];
        el_wr_u64(gbuf, 1);
        uint8_t *cfr = el_raw_frame(gbuf, 8, &cflen);
        int ok = mfr && cfr &&
                 el_raw_publish(db->dir, "MANIFEST-1", mfr, mflen, "PENDING", 1) == 0 &&
                 el_raw_publish(db->dir, "CURRENT", cfr, cflen, "PENDING", 1) == 0;
        free(mfr);
        free(cfr);
        if (!ok) goto fail_io;
    } else {
        free(cur_path);
        cur_path = NULL;
        const uint8_t *gen_p = NULL;
        size_t gen_l = 0;
        if (el_raw_unpack_one(cur_raw, cur_len, &gen_p, &gen_l) != 0 || gen_l != 8) {
            free(cur_raw);
            goto fail_io;
        }
        uint64_t gen = el_rd_u64(gen_p);
        free(cur_raw);
        cur_raw = NULL;
        char mname[64];
        snprintf(mname, sizeof(mname), "MANIFEST-%llu", (unsigned long long)gen);
        char *mpath = el_path_join(db->dir, mname);
        uint8_t *mraw = NULL;
        size_t mlen = 0;
        if (!mpath || el_raw_read_file(mpath, &mraw, &mlen, NULL) != 0) {
            free(mpath);
            goto fail_io;
        }
        free(mpath);
        const uint8_t *mp = NULL;
        size_t mpl = 0;
        if (el_raw_unpack_one(mraw, mlen, &mp, &mpl) != 0 || mpl < 24 ||
            memcmp(mp, "ELYMAN01", 8) != 0 || el_rd_u64(mp + 8) != gen ||
            (mpl - 24) % 9 != 0) {
            free(mraw);
            goto fail_io;
        }
        uint64_t wal = el_rd_u64(mp + 16);
        if (wal == 0 || wal > gen) {
            free(mraw);
            goto fail_io;
        }
        nruns = (mpl - 24) / 9;
        if (nruns > 0) {
            runs = (el_run_ref *)malloc(nruns * sizeof(*runs));
            if (!runs) {
                free(mraw);
                goto fail_io;
            }
        }
        uint8_t prev_lvl = 2;
        for (size_t i = 0; i < nruns; i++) {
            uint8_t lvl = mp[24 + i * 9];
            uint64_t id = el_rd_u64(mp + 24 + i * 9 + 1);
            if (lvl > prev_lvl || id == 0 || id > gen) {
                free(mraw);
                goto fail_io;
            }
            for (size_t j = 0; j < i; j++) {
                if (runs[j].id == id) {
                    free(mraw);
                    goto fail_io;
                }
            }
            prev_lvl = lvl;
            runs[i].level = lvl;
            runs[i].id = id;
        }
        free(mraw);
        db->gen = gen;
        db->wal_id_num = wal;
    }

    for (size_t i = 0; i < nruns; i++) {
        char sname[64];
        snprintf(sname, sizeof(sname), "%llu.sst", (unsigned long long)runs[i].id);
        char *spath = el_path_join(db->dir, sname);
        uint8_t *sraw = NULL;
        size_t slen = 0;
        if (!spath || el_raw_read_file(spath, &sraw, &slen, NULL) != 0) {
            free(spath);
            goto fail_io;
        }
        free(spath);
        int prc = el_cabi_parse_sst(sraw, slen, &db->store_rows);
        free(sraw);
        if (prc != 0) goto fail_io;
    }

    {
        char wname[64];
        snprintf(wname, sizeof(wname), "%llu.wal", (unsigned long long)db->wal_id_num);
        char *wpath = el_path_join(db->dir, wname);
        uint8_t *wraw = NULL;
        size_t wlen = 0;
        if (!wpath || el_raw_read_file(wpath, &wraw, &wlen, NULL) != 0) {
            free(wpath);
            goto fail_io;
        }
        const uint8_t **rows = NULL;
        size_t *rlens = NULL;
        size_t nrows = 0, wend = 0;
        if (el_raw_scan_frames(wraw, wlen, &rows, &rlens, &nrows, &wend) != 0) {
            free(wraw);
            free(wpath);
            goto fail_io;
        }
        for (size_t i = 0; i < nrows; i++) {
            if (rlens[i] != 8 && rlens[i] != 16) {
                free(rows);
                free(rlens);
                free(wraw);
                free(wpath);
                goto fail_io;
            }
            uint64_t k = el_rd_u64(rows[i]);
            uint8_t hv = (rlens[i] == 16) ? 1 : 0;
            uint64_t v = hv ? el_rd_u64(rows[i] + 8) : 0;
            if (el_kvmap_put(&db->store_rows, k, hv, v) != 0) {
                free(rows);
                free(rlens);
                free(wraw);
                free(wpath);
                goto fail_io;
            }
        }
        free(rows);
        free(rlens);
        free(wraw);
        db->wal_slot = el_raw_wal_open(wpath, wend < wlen, (uint64_t)wend);
        free(wpath);
        if (db->wal_slot <= 0) goto fail_io;
    }

    el_cabi_cleanup(db->dir, db->gen, db->wal_id_num, runs, nruns);
    free(runs);
    runs = NULL;

    /* Load or initialize SYNC snapshot (matches Peer::open). */
    {
        char *spath = el_path_join(db->dir, "SYNC");
        uint8_t *sraw = NULL;
        size_t slen = 0;
        int snf = 0;
        if (!spath) goto fail_io;
        if (el_raw_read_file(spath, &sraw, &slen, &snf) == 0) {
            free(spath);
            const uint8_t *sp = NULL;
            size_t spl = 0;
            if (el_raw_unpack_one(sraw, slen, &sp, &spl) != 0 || spl < 8 ||
                el_rd_u64(sp) != db->id || ((spl - 8) % 41) != 0) {
                free(sraw);
                goto fail_io;
            }
            size_t n = (spl - 8) / 41;
            for (size_t i = 0; i < n; i++) {
                const uint8_t *p = sp + 8 + i * 41;
                el_sync_entry e;
                e.key = el_rd_u64(p);
                e.clk_ms = el_rd_u64(p + 8);
                e.clk_ctr = el_rd_u64(p + 16);
                e.device = el_rd_u64(p + 24);
                if (p[32] > 1) {
                    free(sraw);
                    goto fail_io;
                }
                e.deleted = p[32];
                e.value = el_rd_u64(p + 33);
                size_t dummy = 0;
                if (el_smap_bsearch(&db->sync_rows, e.key, &dummy) ||
                    el_smap_put(&db->sync_rows, &e) != 0) {
                    free(sraw);
                    goto fail_io;
                }
            }
            free(sraw);
            for (size_t i = 0; i < db->sync_rows.len; i++) {
                const el_sync_entry *e = &db->sync_rows.items[i];
                uint8_t want_hv = e->deleted ? 0 : 1;
                size_t idx = 0;
                int found = el_kvmap_bsearch(&db->store_rows, e->key, &idx);
                int same = (found && db->store_rows.items[idx].has_val == want_hv &&
                            (!want_hv || db->store_rows.items[idx].value == e->value)) ||
                           (!found && !want_hv);
                if (!same) {
                    if (el_cabi_wal_write(db, e->key, want_hv, e->value) != 0) goto fail_io;
                }
            }
        } else {
            free(spath);
            if (!snf) goto fail_io;
            for (size_t i = 0; i < db->store_rows.len; i++) {
                if (db->store_rows.items[i].has_val) {
                    el_sync_entry e;
                    e.key = db->store_rows.items[i].key;
                    e.clk_ms = 0;
                    e.clk_ctr = 0;
                    e.device = db->id;
                    e.deleted = 0;
                    e.value = db->store_rows.items[i].value;
                    if (el_smap_put(&db->sync_rows, &e) != 0) goto fail_io;
                }
            }
            if (el_cabi_snapshot_sync(db, &db->sync_rows) != 0) goto fail_io;
        }
    }

    *out = db;
    return ELYSIA_OK;

fail_io:
    free(cur_path);
    free(runs);
    (void)elysia_close(db);
    return ELYSIA_IO;
}

int32_t elysia_close(elysia_db *db) {
    if (!db) return ELYSIA_INVALID;
    if (db->wal_slot > 0) (void)el_raw_wal_close(db->wal_slot);
    if (db->lock_slot > 0) (void)el_raw_flock_close(db->lock_slot);
    el_kvmap_free(&db->store_rows);
    el_smap_free(&db->sync_rows);
    free(db->dir);
    free(db);
    return ELYSIA_OK;
}

int32_t elysia_get(elysia_db *db, uint64_t key, uint64_t *out) {
    if (!db || !out) return ELYSIA_INVALID;
    size_t idx = 0;
    if (!el_kvmap_bsearch(&db->store_rows, key, &idx) || !db->store_rows.items[idx].has_val) {
        return ELYSIA_MISSING;
    }
    *out = db->store_rows.items[idx].value;
    return ELYSIA_OK;
}

int32_t elysia_put(elysia_db *db, uint64_t key, uint64_t value) {
    if (!db) return ELYSIA_INVALID;
    return el_cabi_commit_one(db, key, 0U, value);
}

int32_t elysia_delete(elysia_db *db, uint64_t key) {
    if (!db) return ELYSIA_INVALID;
    return el_cabi_commit_one(db, key, 1U, 0ULL);
}

int32_t elysia_scan(elysia_db *db, uint64_t first, uint64_t last, elysia_buffer *out) {
    if (!db || !out || first > last || out->data != NULL || out->len != 0) {
        return ELYSIA_INVALID;
    }
    size_t count = 0;
    for (size_t i = 0; i < db->sync_rows.len; i++) {
        const el_sync_entry *e = &db->sync_rows.items[i];
        if (!e->deleted && e->key >= first && e->key <= last) count++;
    }
    if (count == 0) return ELYSIA_OK;
    elysia_row *rows = (elysia_row *)malloc(count * sizeof(*rows));
    if (!rows) return ELYSIA_IO;
    size_t w = 0;
    for (size_t i = 0; i < db->sync_rows.len; i++) {
        const el_sync_entry *e = &db->sync_rows.items[i];
        if (!e->deleted && e->key >= first && e->key <= last) {
            rows[w].key = e->key;
            rows[w].value = e->value;
            w++;
        }
    }
    out->data = rows;
    out->len = count;
    return ELYSIA_OK;
}

int32_t elysia_buffer_free(elysia_buffer *buffer) {
    if (!buffer) return ELYSIA_INVALID;
    if ((buffer->data == NULL) != (buffer->len == 0)) return ELYSIA_INVALID;
    if (buffer->len != 0) {
        free((void *)buffer->data);
    }
    buffer->data = NULL;
    buffer->len = 0;
    return ELYSIA_OK;
}

/* ============================================================================
 * Runelle Stage-4 Host Bridge (`el_*`)
 * ============================================================================
 */
#ifndef ELYSIA_FFI_STANDALONE

extern int32_t r4_alloc(int32_t bytes);
extern int32_t r4_free(int32_t h);
extern int32_t r4_len(int32_t h);
extern int32_t r4_get8(int32_t h, int32_t idx);
extern int32_t r4_set8(int32_t h, int32_t idx, int32_t v);
extern int32_t r4_get32(int32_t h, int32_t idx);
extern int32_t r4_set32(int32_t h, int32_t idx, int32_t v);

static char *el_h_cstr(int32_t h) {
    if (h <= 0) return NULL;
    int32_t n = r4_len(h);
    if (n < 0) return NULL;
    char *s = (char *)malloc((size_t)n + 1U);
    if (!s) return NULL;
    for (int32_t i = 0; i < n; i++) {
        uint8_t b = (uint8_t)(r4_get8(h, i) & 0xff);
        if (b == 0U) {
            free(s);
            return NULL;
        }
        s[i] = (char)b;
    }
    s[n] = '\0';
    return s;
}

static uint8_t *el_h_bytes(int32_t h, size_t *out_len) {
    if (h <= 0) {
        *out_len = 0;
        return NULL;
    }
    int32_t n = r4_len(h);
    if (n < 0) {
        *out_len = 0;
        return NULL;
    }
    size_t un = (size_t)n;
    *out_len = un;
    if (un == 0) return NULL;
    uint8_t *b = (uint8_t *)malloc(un);
    if (!b) return NULL;
    size_t words = un / 4U;
    for (size_t i = 0; i < words; i++) {
        el_wr_u32(b + i * 4U, (uint32_t)r4_get32(h, (int32_t)i));
    }
    for (size_t i = words * 4U; i < un; i++) {
        b[i] = (uint8_t)(r4_get8(h, (int32_t)i) & 0xff);
    }
    return b;
}

static int32_t el_h_make(const uint8_t *data, size_t len) {
    if (len > (size_t)INT32_MAX) return -1;
    int32_t h = r4_alloc((int32_t)len);
    size_t words = len / 4U;
    for (size_t i = 0; i < words; i++) {
        (void)r4_set32(h, (int32_t)i, (int32_t)el_rd_u32(data + i * 4U));
    }
    for (size_t i = words * 4U; i < len; i++) {
        (void)r4_set8(h, (int32_t)i, (int32_t)data[i]);
    }
    return h;
}

static uint64_t el_h_rd_u64_at(int32_t h, int32_t off) {
    uint8_t b[8];
    for (int i = 0; i < 8; i++) b[i] = (uint8_t)(r4_get8(h, off + i) & 0xff);
    return el_rd_u64(b);
}

static void el_h_wr_u64_at(int32_t h, int32_t off, uint64_t v) {
    uint8_t b[8];
    el_wr_u64(b, v);
    for (int i = 0; i < 8; i++) (void)r4_set8(h, off + i, (int32_t)b[i]);
}

/* --- CRC32 & Bloom --- */

int32_t el_crc32_slice(int32_t data_h, int32_t off, int32_t len) {
    if (data_h <= 0 || off < 0 || len < 0) return 0;
    int32_t total = r4_len(data_h);
    if (off > total || len > total - off) return 0;
    if (len == 0) return (int32_t)el_raw_crc32(NULL, 0U);
    uint8_t stack_buf[512];
    uint8_t *buf = ((size_t)len <= sizeof(stack_buf)) ? stack_buf : (uint8_t *)malloc((size_t)len);
    if (!buf) return 0;
    for (int32_t i = 0; i < len; i++) {
        buf[i] = (uint8_t)(r4_get8(data_h, off + i) & 0xff);
    }
    uint32_t c = el_raw_crc32(buf, (size_t)len);
    if (buf != stack_buf) free(buf);
    return (int32_t)c;
}

int32_t el_crc32(int32_t data_h) {
    if (data_h <= 0) return 0;
    return el_crc32_slice(data_h, 0, r4_len(data_h));
}

int32_t el_bloom_bits_at(int32_t key_h, int32_t key_off, int32_t out_h, int32_t out_off) {
    uint64_t k = el_h_rd_u64_at(key_h, key_off);
    uint8_t b[16];
    el_raw_bloom_bits(k, b);
    for (int i = 0; i < 16; i++) (void)r4_set8(out_h, out_off + i, (int32_t)b[i]);
    return 0;
}

int32_t el_bloom_test_at(int32_t bloom_h, int32_t bloom_off, int32_t key_h, int32_t key_off) {
    uint64_t k = el_h_rd_u64_at(key_h, key_off);
    uint8_t kb[16];
    el_raw_bloom_bits(k, kb);
    for (int i = 0; i < 16; i++) {
        uint8_t have = (uint8_t)(r4_get8(bloom_h, bloom_off + i) & 0xff);
        if ((have & kb[i]) != kb[i]) return 0;
    }
    return 1;
}

/* --- Unsigned 64-bit Handle Helpers --- */

int32_t el_u64_parse(int32_t str_h, int32_t out_h) {
    char *s = el_h_cstr(str_h);
    if (!s) return 0;
    uint64_t v = 0;
    int ok = el_parse_exact_u64_str(s, &v);
    free(s);
    if (!ok) return 0;
    el_h_wr_u64_at(out_h, 0, v);
    return 1;
}

int32_t el_u64_to_str_at(int32_t buf_h, int32_t off) {
    uint64_t v = el_h_rd_u64_at(buf_h, off);
    char tmp[32];
    int n = snprintf(tmp, sizeof(tmp), "%llu", (unsigned long long)v);
    if (n < 0) return -1;
    return el_h_make((const uint8_t *)tmp, (size_t)n);
}

int32_t el_u64_cmp_at(int32_t a_h, int32_t a_off, int32_t b_h, int32_t b_off) {
    uint64_t a = el_h_rd_u64_at(a_h, a_off);
    uint64_t b = el_h_rd_u64_at(b_h, b_off);
    if (a < b) return -1;
    if (a > b) return 1;
    return 0;
}

int32_t el_u64_inc_at(int32_t buf_h, int32_t off) {
    uint64_t v = el_h_rd_u64_at(buf_h, off);
    if (v == UINT64_MAX) return 1;
    el_h_wr_u64_at(buf_h, off, v + 1ULL);
    return 0;
}

int32_t el_u64_is_max_at(int32_t buf_h, int32_t off) {
    return (el_h_rd_u64_at(buf_h, off) == UINT64_MAX) ? 1 : 0;
}

int32_t el_u64_is_zero_at(int32_t buf_h, int32_t off) {
    return (el_h_rd_u64_at(buf_h, off) == 0ULL) ? 1 : 0;
}

int32_t el_u64_mod_i32(int32_t buf_h, int32_t off, int32_t m) {
    if (m <= 0) return 0;
    uint64_t v = el_h_rd_u64_at(buf_h, off);
    return (int32_t)(v % (uint64_t)(uint32_t)m);
}

int32_t el_u64_lcg_next(int32_t seed_h, int32_t off) {
    uint64_t s = el_h_rd_u64_at(seed_h, off);
    s = s * 6364136223846793005ULL + 1ULL;
    el_h_wr_u64_at(seed_h, off, s);
    return (int32_t)(s >> 32);
}

int32_t el_u64_lcg_mod(int32_t seed_h, int32_t off, int32_t m) {
    uint64_t s = el_h_rd_u64_at(seed_h, off);
    s = s * 6364136223846793005ULL + 1ULL;
    el_h_wr_u64_at(seed_h, off, s);
    if (m <= 0) return 0;
    uint32_t hi = (uint32_t)(s >> 32);
    return (int32_t)(hi % (uint32_t)m);
}

int32_t el_u64_fnv_mix_at(int32_t h_buf, int32_t h_off, int32_t x_buf, int32_t x_off) {
    uint64_t h = el_h_rd_u64_at(h_buf, h_off);
    uint64_t x = el_h_rd_u64_at(x_buf, x_off);
    uint8_t xb[8];
    el_wr_u64(xb, x);
    for (int i = 0; i < 8; i++) {
        h = (h ^ (uint64_t)xb[i]) * 1099511628211ULL;
    }
    el_h_wr_u64_at(h_buf, h_off, h);
    return 0;
}

int32_t el_u64_mul_add_i32(int32_t out_h, int32_t out_off, int32_t a, int32_t mul, int32_t add) {
    uint64_t v = (uint64_t)(uint32_t)a * (uint64_t)(uint32_t)mul + (uint64_t)(uint32_t)add;
    el_h_wr_u64_at(out_h, out_off, v);
    return 0;
}

/* Binary search fixed-stride table sorted by leading LE uint64_t key.
 * Returns index >= 0 if found, or -(insert_pos + 1) if absent. */
int32_t el_buf_bsearch_u64(int32_t buf_h, int32_t count, int32_t stride,
                           int32_t key_h, int32_t key_off) {
    uint64_t target = el_h_rd_u64_at(key_h, key_off);
    int32_t lo = 0;
    int32_t hi = count;
    while (lo < hi) {
        int32_t mid = lo + ((hi - lo) >> 1);
        uint64_t mk = el_h_rd_u64_at(buf_h, mid * stride);
        if (mk < target) lo = mid + 1;
        else if (mk > target) hi = mid;
        else return mid;
    }
    return -(lo + 1);
}

static int el_i32_cmp(const void *a, const void *b) {
    int32_t x = *(const int32_t *)a;
    int32_t y = *(const int32_t *)b;
    return (x > y) - (x < y);
}

int32_t el_sort_i32_buf(int32_t buf_h, int32_t count) {
    if (count <= 1) return 0;
    int32_t *arr = (int32_t *)malloc((size_t)count * sizeof(*arr));
    if (!arr) return -1;
    for (int32_t i = 0; i < count; i++) arr[i] = r4_get32(buf_h, i);
    qsort(arr, (size_t)count, sizeof(*arr), el_i32_cmp);
    for (int32_t i = 0; i < count; i++) (void)r4_set32(buf_h, i, arr[i]);
    free(arr);
    return 0;
}

/* --- Clocks, Env, CSPRNG, Temp, PID --- */

int32_t el_now_unix_ms_at(int32_t out_h, int32_t off) {
    el_h_wr_u64_at(out_h, off, el_raw_now_unix_ms());
    return 0;
}

int32_t el_mono_ns_at(int32_t out_h, int32_t off) {
    el_h_wr_u64_at(out_h, off, el_raw_mono_ns());
    return 0;
}

int32_t el_mono_diff_ns(int32_t a_h, int32_t a_off, int32_t b_h, int32_t b_off) {
    uint64_t a = el_h_rd_u64_at(a_h, a_off);
    uint64_t b = el_h_rd_u64_at(b_h, b_off);
    if (b <= a) return 0;
    uint64_t d = b - a;
    if (d > (uint64_t)INT32_MAX) return INT32_MAX;
    return (int32_t)d;
}

int32_t el_mono_diff_ms(int32_t a_h, int32_t a_off, int32_t b_h, int32_t b_off) {
    uint64_t a = el_h_rd_u64_at(a_h, a_off);
    uint64_t b = el_h_rd_u64_at(b_h, b_off);
    if (b <= a) return 0;
    uint64_t ms = (b - a) / 1000000ULL;
    if (ms > (uint64_t)INT32_MAX) return INT32_MAX;
    return (int32_t)ms;
}

int32_t el_rand_bytes(int32_t out_h, int32_t off, int32_t len) {
    if (out_h <= 0 || off < 0 || len < 0) return -1;
    int32_t total = r4_len(out_h);
    if (off > total || len > total - off) return -1;
    if (len == 0) return 0;
    uint8_t *tmp = (uint8_t *)malloc((size_t)len);
    if (!tmp) return -1;
    int rc = el_raw_rand_bytes(tmp, (size_t)len);
    if (rc == 0) {
        for (int32_t i = 0; i < len; i++) (void)r4_set8(out_h, off + i, (int32_t)tmp[i]);
    }
    free(tmp);
    return rc;
}

int32_t el_env_get(int32_t name_h) {
    char *name = el_h_cstr(name_h);
    if (!name) return -1;
    const char *v = getenv(name);
    free(name);
    if (!v) return -1;
    return el_h_make((const uint8_t *)v, strlen(v));
}

int32_t el_temp_dir(void) {
#if defined(_WIN32)
    char buf[MAX_PATH + 1];
    DWORD n = GetTempPathA((DWORD)sizeof(buf), buf);
    if (n > 0 && n < sizeof(buf)) {
        return el_h_make((const uint8_t *)buf, (size_t)n);
    }
    return el_h_make((const uint8_t *)".", 1U);
#else
    const char *t = getenv("TMPDIR");
    if (!t || t[0] == '\0') t = "/tmp";
    return el_h_make((const uint8_t *)t, strlen(t));
#endif
}

int32_t el_pid(void) {
#if defined(_WIN32)
    return (int32_t)GetCurrentProcessId();
#else
    return (int32_t)getpid();
#endif
}

/* --- Filesystem & Lockfile Bridge --- */

int32_t el_mkdir_p(int32_t path_h) {
    char *p = el_h_cstr(path_h);
    if (!p) return -1;
    int rc = el_raw_mkdir_p(p);
    free(p);
    return rc;
}

/* Returns byte handle >= 1, -2 if ENOENT, -1 on other error. */
int32_t el_file_read(int32_t path_h) {
    char *p = el_h_cstr(path_h);
    if (!p) return -1;
    uint8_t *buf = NULL;
    size_t len = 0;
    int nf = 0;
    int rc = el_raw_read_file(p, &buf, &len, &nf);
    free(p);
    if (rc != 0) return nf ? -2 : -1;
    int32_t h = el_h_make(buf, len);
    free(buf);
    return h;
}

int32_t el_file_write(int32_t path_h, int32_t data_h) {
    char *p = el_h_cstr(path_h);
    if (!p) return -1;
    size_t len = 0;
    uint8_t *data = el_h_bytes(data_h, &len);
    int rc = el_raw_write_file(p, data, len);
    free(data);
    free(p);
    return rc;
}

int32_t el_file_exists(int32_t path_h) {
    char *p = el_h_cstr(path_h);
    if (!p) return 0;
    int ok = el_raw_file_exists(p);
    free(p);
    return ok;
}

int32_t el_file_is_empty(int32_t path_h) {
    char *p = el_h_cstr(path_h);
    if (!p) return 0;
    int ok = el_raw_file_is_empty(p);
    free(p);
    return ok;
}

int32_t el_file_remove(int32_t path_h) {
    char *p = el_h_cstr(path_h);
    if (!p) return -1;
    int rc = el_raw_file_remove(p);
    free(p);
    return rc;
}

int32_t el_rm_rf(int32_t path_h) {
    char *p = el_h_cstr(path_h);
    if (!p) return -1;
    int rc = el_raw_rm_rf(p);
    free(p);
    return rc;
}

int32_t el_list_dir(int32_t dir_h) {
    char *dir = el_h_cstr(dir_h);
    if (!dir) return -1;
    size_t cap = 256U, len = 0;
    char *out = (char *)malloc(cap);
    if (!out) {
        free(dir);
        return -1;
    }
#if defined(_WIN32)
    char *pat = el_path_join(dir, "*");
    free(dir);
    if (!pat) {
        free(out);
        return -1;
    }
    WIN32_FIND_DATAA ffd;
    HANDLE h = FindFirstFileA(pat, &ffd);
    free(pat);
    if (h == INVALID_HANDLE_VALUE) {
        free(out);
        return -1;
    }
    do {
        if (strcmp(ffd.cFileName, ".") == 0 || strcmp(ffd.cFileName, "..") == 0) continue;
        size_t nl = strlen(ffd.cFileName);
        if (len + nl + 2U > cap) {
            cap = (cap * 2U > len + nl + 2U) ? cap * 2U : len + nl + 2U;
            char *no = (char *)realloc(out, cap);
            if (!no) {
                FindClose(h);
                free(out);
                return -1;
            }
            out = no;
        }
        memcpy(out + len, ffd.cFileName, nl);
        len += nl;
        out[len++] = '\n';
    } while (FindNextFileA(h, &ffd));
    FindClose(h);
#else
    DIR *d = opendir(dir);
    free(dir);
    if (!d) {
        free(out);
        return -1;
    }
    struct dirent *ent;
    while ((ent = readdir(d)) != NULL) {
        if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) continue;
        size_t nl = strlen(ent->d_name);
        if (len + nl + 2U > cap) {
            cap = (cap * 2U > len + nl + 2U) ? cap * 2U : len + nl + 2U;
            char *no = (char *)realloc(out, cap);
            if (!no) {
                closedir(d);
                free(out);
                return -1;
            }
            out = no;
        }
        memcpy(out + len, ent->d_name, nl);
        len += nl;
        out[len++] = '\n';
    }
    closedir(d);
#endif
    int32_t res = el_h_make((const uint8_t *)out, len);
    free(out);
    return res;
}

int32_t el_publish_atomic(int32_t dir_h, int32_t name_h, int32_t data_h,
                          int32_t tmp_name_h, int32_t excl) {
    char *dir = el_h_cstr(dir_h);
    char *name = el_h_cstr(name_h);
    char *tmp_name = el_h_cstr(tmp_name_h);
    if (!dir || !name || !tmp_name) {
        free(dir);
        free(name);
        free(tmp_name);
        return -1;
    }
    size_t len = 0;
    uint8_t *data = el_h_bytes(data_h, &len);
    int rc = el_raw_publish(dir, name, data, len, tmp_name, excl != 0);
    free(data);
    free(dir);
    free(name);
    free(tmp_name);
    return rc;
}

int32_t el_flock_try(int32_t path_h) {
    char *p = el_h_cstr(path_h);
    if (!p) return -1;
    int rc = el_raw_flock_open(p);
    free(p);
    return (int32_t)rc;
}

int32_t el_flock_close(int32_t lock_id) {
    return (int32_t)el_raw_flock_close((int)lock_id);
}

int32_t el_wal_open(int32_t path_h, int32_t trunc_len) {
    char *p = el_h_cstr(path_h);
    if (!p) return -1;
    int rc = el_raw_wal_open(p, trunc_len >= 0, (trunc_len >= 0) ? (uint64_t)(uint32_t)trunc_len : 0ULL);
    free(p);
    return (int32_t)rc;
}

int32_t el_wal_append_sync(int32_t wal_id, int32_t data_h) {
    size_t len = 0;
    uint8_t *data = el_h_bytes(data_h, &len);
    int rc = el_raw_wal_append_sync((int)wal_id, data, len);
    free(data);
    return (int32_t)rc;
}

int32_t el_wal_close(int32_t wal_id) {
    return (int32_t)el_raw_wal_close((int)wal_id);
}

/* --- Numeric IPv4 / Loopback TCP Bridge --- */

#define EL_MAX_SOCKS 512
#if defined(_WIN32)
typedef SOCKET el_sock_t;
#define EL_BAD_SOCK INVALID_SOCKET
static int g_wsa_ready = 0;
static void el_net_init(void) {
    if (!g_wsa_ready) {
        WSADATA wd;
        if (WSAStartup(MAKEWORD(2, 2), &wd) == 0) g_wsa_ready = 1;
    }
}
static void el_sock_close_raw(el_sock_t s) { closesocket(s); }
#else
typedef int el_sock_t;
#define EL_BAD_SOCK (-1)
static void el_net_init(void) {}
static void el_sock_close_raw(el_sock_t s) { close(s); }
#endif

static el_sock_t g_el_socks[EL_MAX_SOCKS];
static uint8_t g_el_sock_used[EL_MAX_SOCKS];

static int el_sock_alloc(el_sock_t s) {
    for (int i = 1; i < EL_MAX_SOCKS; i++) {
        if (!g_el_sock_used[i]) {
            g_el_socks[i] = s;
            g_el_sock_used[i] = 1;
            return i;
        }
    }
    return -1;
}

static el_sock_t el_sock_get(int id) {
    if (id <= 0 || id >= EL_MAX_SOCKS || !g_el_sock_used[id]) return EL_BAD_SOCK;
    return g_el_socks[id];
}

static void el_sock_set_timeouts(el_sock_t s, int timeout_ms) {
#if defined(_WIN32)
    DWORD tv = (DWORD)(timeout_ms > 0 ? timeout_ms : 15000);
    (void)setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, (const char *)&tv, (int)sizeof(tv));
    (void)setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, (const char *)&tv, (int)sizeof(tv));
    BOOL nodelay = 1;
    (void)setsockopt(s, IPPROTO_TCP, TCP_NODELAY, (const char *)&nodelay, (int)sizeof(nodelay));
#else
    struct timeval tv;
    int ms = (timeout_ms > 0) ? timeout_ms : 15000;
    tv.tv_sec = ms / 1000;
    tv.tv_usec = (ms % 1000) * 1000;
    (void)setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
    (void)setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));
    int nodelay = 1;
    (void)setsockopt(s, IPPROTO_TCP, TCP_NODELAY, &nodelay, sizeof(nodelay));
#endif
}

static int el_parse_ipv4_port(const char *s, struct sockaddr_in *out) {
    const char *colon = strrchr(s, ':');
    if (!colon || colon == s || colon[1] == '\0') return -1;
    size_t hlen = (size_t)(colon - s);
    if (hlen >= 64) return -1;
    char host[64];
    memcpy(host, s, hlen);
    host[hlen] = '\0';
    uint64_t port = 0;
    if (!el_parse_exact_u64_str(colon + 1, &port) || port > 65535ULL) return -1;
    memset(out, 0, sizeof(*out));
    out->sin_family = AF_INET;
    out->sin_port = htons((uint16_t)port);
    if (inet_pton(AF_INET, host, &out->sin_addr) != 1) return -1;
    return 0;
}

int32_t el_tcp_listen_addr(int32_t addr_h) {
    el_net_init();
    char *addr = el_h_cstr(addr_h);
    if (!addr) return -1;
    struct sockaddr_in sa;
    int ok = (el_parse_ipv4_port(addr, &sa) == 0);
    free(addr);
    if (!ok) return -1;
    el_sock_t s = socket(AF_INET, SOCK_STREAM, 0);
    if (s == EL_BAD_SOCK) return -1;
    int yes = 1;
    (void)setsockopt(s, SOL_SOCKET, SO_REUSEADDR, (const char *)&yes, sizeof(yes));
    if (bind(s, (struct sockaddr *)&sa, sizeof(sa)) != 0 || listen(s, 8) != 0) {
        el_sock_close_raw(s);
        return -1;
    }
    int id = el_sock_alloc(s);
    if (id < 0) {
        el_sock_close_raw(s);
        return -1;
    }
    return (int32_t)id;
}

int32_t el_tcp_local_port(int32_t sock_id) {
    el_sock_t s = el_sock_get((int)sock_id);
    if (s == EL_BAD_SOCK) return -1;
    struct sockaddr_in sa;
    socklen_t slen = (socklen_t)sizeof(sa);
    if (getsockname(s, (struct sockaddr *)&sa, &slen) != 0) return -1;
    return (int32_t)ntohs(sa.sin_port);
}

int32_t el_tcp_accept(int32_t listen_id) {
    el_sock_t ls = el_sock_get((int)listen_id);
    if (ls == EL_BAD_SOCK) return -1;
    el_sock_t cs = accept(ls, NULL, NULL);
    if (cs == EL_BAD_SOCK) return -1;
    el_sock_set_timeouts(cs, 15000);
    int id = el_sock_alloc(cs);
    if (id < 0) {
        el_sock_close_raw(cs);
        return -1;
    }
    return (int32_t)id;
}

int32_t el_tcp_connect_addr(int32_t addr_h, int32_t timeout_ms) {
    el_net_init();
    char *addr = el_h_cstr(addr_h);
    if (!addr) return -1;
    struct sockaddr_in sa;
    int ok = (el_parse_ipv4_port(addr, &sa) == 0);
    free(addr);
    if (!ok) return -1;
    el_sock_t s = socket(AF_INET, SOCK_STREAM, 0);
    if (s == EL_BAD_SOCK) return -1;
#if defined(_WIN32)
    u_long nb = 1;
    ioctlsocket(s, FIONBIO, &nb);
    int crc = connect(s, (struct sockaddr *)&sa, sizeof(sa));
    if (crc != 0) {
        int err = WSAGetLastError();
        if (err != WSAEWOULDBLOCK && err != WSAEINPROGRESS) {
            el_sock_close_raw(s);
            return -1;
        }
        fd_set wfds;
        FD_ZERO(&wfds);
        FD_SET(s, &wfds);
        struct timeval tv;
        int ms = (timeout_ms > 0) ? timeout_ms : 15000;
        tv.tv_sec = ms / 1000;
        tv.tv_usec = (ms % 1000) * 1000;
        if (select(0, NULL, &wfds, NULL, &tv) <= 0) {
            el_sock_close_raw(s);
            return -1;
        }
        int so_err = 0;
        int so_len = (int)sizeof(so_err);
        if (getsockopt(s, SOL_SOCKET, SO_ERROR, (char *)&so_err, &so_len) != 0 || so_err != 0) {
            el_sock_close_raw(s);
            return -1;
        }
    }
    nb = 0;
    ioctlsocket(s, FIONBIO, &nb);
#else
    int fl = fcntl(s, F_GETFL, 0);
    if (fl < 0 || fcntl(s, F_SETFL, fl | O_NONBLOCK) != 0) {
        el_sock_close_raw(s);
        return -1;
    }
    int crc = connect(s, (struct sockaddr *)&sa, sizeof(sa));
    if (crc != 0) {
        if (errno != EINPROGRESS) {
            el_sock_close_raw(s);
            return -1;
        }
        struct pollfd pfd;
        pfd.fd = s;
        pfd.events = POLLOUT;
        pfd.revents = 0;
        int ms = (timeout_ms > 0) ? timeout_ms : 15000;
        int prc = poll(&pfd, 1, ms);
        if (prc <= 0) {
            el_sock_close_raw(s);
            return -1;
        }
        int so_err = 0;
        socklen_t so_len = (socklen_t)sizeof(so_err);
        if (getsockopt(s, SOL_SOCKET, SO_ERROR, &so_err, &so_len) != 0 || so_err != 0) {
            el_sock_close_raw(s);
            return -1;
        }
    }
    if (fcntl(s, F_SETFL, fl) != 0) {
        el_sock_close_raw(s);
        return -1;
    }
#endif
    el_sock_set_timeouts(s, timeout_ms > 0 ? timeout_ms : 15000);
    int id = el_sock_alloc(s);
    if (id < 0) {
        el_sock_close_raw(s);
        return -1;
    }
    return (int32_t)id;
}

int32_t el_tcp_write_all(int32_t sock_id, int32_t data_h) {
    el_sock_t s = el_sock_get((int)sock_id);
    if (s == EL_BAD_SOCK || data_h <= 0) return -1;
    size_t len = 0;
    uint8_t *data = el_h_bytes(data_h, &len);
    size_t off = 0;
    while (off < len) {
#if defined(_WIN32)
        int chunk = (len - off > 1U << 20) ? (1 << 20) : (int)(len - off);
        int n = send(s, (const char *)(data + off), chunk, 0);
        if (n <= 0) {
            free(data);
            return -1;
        }
        off += (size_t)n;
#else
        int flags = 0;
#ifdef MSG_NOSIGNAL
        flags = MSG_NOSIGNAL;
#endif
        ssize_t n = send(s, data + off, len - off, flags);
        if (n < 0) {
            if (errno == EINTR) continue;
            free(data);
            return -1;
        }
        if (n == 0) {
            free(data);
            return -1;
        }
        off += (size_t)n;
#endif
    }
    free(data);
    return 0;
}

int32_t el_tcp_read_exact(int32_t sock_id, int32_t nbytes) {
    el_sock_t s = el_sock_get((int)sock_id);
    if (s == EL_BAD_SOCK || nbytes < 0 || nbytes > 16 * 1024 * 1024) return -1;
    if (nbytes == 0) return r4_alloc(0);
    uint8_t *buf = (uint8_t *)malloc((size_t)nbytes);
    if (!buf) return -1;
    size_t off = 0;
    size_t total = (size_t)nbytes;
    while (off < total) {
#if defined(_WIN32)
        int chunk = (total - off > 1U << 20) ? (1 << 20) : (int)(total - off);
        int n = recv(s, (char *)(buf + off), chunk, 0);
        if (n <= 0) {
            free(buf);
            return -1;
        }
        off += (size_t)n;
#else
        ssize_t n = recv(s, buf + off, total - off, 0);
        if (n < 0) {
            if (errno == EINTR) continue;
            free(buf);
            return -1;
        }
        if (n == 0) {
            free(buf);
            return -1;
        }
        off += (size_t)n;
#endif
    }
    int32_t h = el_h_make(buf, total);
    free(buf);
    return h;
}

int32_t el_tcp_shutdown_write(int32_t sock_id) {
    el_sock_t s = el_sock_get((int)sock_id);
    if (s == EL_BAD_SOCK) return -1;
#if defined(_WIN32)
    return shutdown(s, SD_SEND) == 0 ? 0 : -1;
#else
    return shutdown(s, SHUT_WR) == 0 ? 0 : -1;
#endif
}

int32_t el_tcp_close(int32_t sock_id) {
    if (sock_id <= 0 || sock_id >= EL_MAX_SOCKS || !g_el_sock_used[sock_id]) return -1;
    el_sock_close_raw(g_el_socks[sock_id]);
    g_el_socks[sock_id] = EL_BAD_SOCK;
    g_el_sock_used[sock_id] = 0;
    return 0;
}

#endif /* !ELYSIA_FFI_STANDALONE */
