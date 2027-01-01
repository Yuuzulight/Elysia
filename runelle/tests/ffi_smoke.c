#if defined(_WIN32)
#ifndef _CRT_SECURE_NO_WARNINGS
#define _CRT_SECURE_NO_WARNINGS
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <process.h>
#else
#define _POSIX_C_SOURCE 200809L
#include <unistd.h>
#endif
#include "elysia.h"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
static void cleanup_dir(const char *dir) {
    char pattern[512];
    int n = snprintf(pattern, sizeof(pattern), "%s\\*", dir);
    if (n <= 0 || (size_t)n >= sizeof(pattern)) return;
    WIN32_FIND_DATAA fd;
    HANDLE h = FindFirstFileA(pattern, &fd);
    if (h != INVALID_HANDLE_VALUE) {
        do {
            if (strcmp(fd.cFileName, ".") == 0 || strcmp(fd.cFileName, "..") == 0) continue;
            char child[512];
            int cn = snprintf(child, sizeof(child), "%s\\%s", dir, fd.cFileName);
            if (cn <= 0 || (size_t)cn >= sizeof(child)) continue;
            if (fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) {
                cleanup_dir(child);
            } else {
                DeleteFileA(child);
            }
        } while (FindNextFileA(h, &fd));
        FindClose(h);
    }
    RemoveDirectoryA(dir);
}
#else
static void cleanup_dir(const char *dir) {
    char cmd[512];
    int n = snprintf(cmd, sizeof(cmd), "rm -rf '%s'", dir);
    if (n > 0 && (size_t)n < sizeof(cmd)) {
        int rc = system(cmd);
        (void)rc;
    }
}
#endif

int main(void) {
    char dir[256];
#if defined(_WIN32)
    const char *tmp = getenv("TEMP");
    if (!tmp || !tmp[0]) tmp = ".";
    snprintf(dir, sizeof(dir), "%s\\elysia-ffi-smoke-%d", tmp, _getpid());
#else
    snprintf(dir, sizeof(dir), "/tmp/elysia-ffi-smoke-%ld", (long)getpid());
#endif
    cleanup_dir(dir);

    elysia_db *db = NULL;
    elysia_db *db2 = NULL;
    uint64_t val = 0;
    elysia_buffer buf = {NULL, 0};

    /* Invalid argument boundary checks matching elysia-ffi/src/lib.rs */
    assert(elysia_open(NULL, 1, &db) == ELYSIA_INVALID);
    assert(elysia_open(dir, 1, NULL) == ELYSIA_INVALID);
    assert(elysia_open("", 1, &db) == ELYSIA_INVALID);
    assert(elysia_close(NULL) == ELYSIA_INVALID);
    assert(elysia_put(NULL, 1, 2) == ELYSIA_INVALID);
    assert(elysia_delete(NULL, 1) == ELYSIA_INVALID);
    assert(elysia_buffer_free(NULL) == ELYSIA_INVALID);

    /* Open fresh store */
    assert(elysia_open(dir, 1, &db) == ELYSIA_OK);
    assert(db != NULL);
    /* Non-null *out rejected */
    assert(elysia_open(dir, 1, &db) == ELYSIA_INVALID);
    /* Exclusive lock prevents concurrent second open */
    assert(elysia_open(dir, 1, &db2) == ELYSIA_IO);
    assert(db2 == NULL);

    /* Get missing & invalid output pointer */
    assert(elysia_get(db, 1, NULL) == ELYSIA_INVALID);
    assert(elysia_get(db, 1, &val) == ELYSIA_MISSING);

    /* Put UINT64_MAX and regular key */
    assert(elysia_put(db, UINT64_MAX, 9ULL) == ELYSIA_OK);
    assert(elysia_put(db, 1ULL, 42ULL) == ELYSIA_OK);
    assert(elysia_put(db, 10ULL, 100ULL) == ELYSIA_OK);
    assert(elysia_close(db) == ELYSIA_OK);
    db = NULL;

    /* Wrong device id fails closed */
    assert(elysia_open(dir, 2, &db) == ELYSIA_IO);
    assert(db == NULL);

    /* Reopen and verify persistence */
    assert(elysia_open(dir, 1, &db) == ELYSIA_OK);
    assert(elysia_get(db, 1ULL, &val) == ELYSIA_OK && val == 42ULL);
    assert(elysia_get(db, UINT64_MAX, &val) == ELYSIA_OK && val == 9ULL);

    /* Scan bounds & buffer ownership rules */
    assert(elysia_scan(db, 2ULL, 1ULL, &buf) == ELYSIA_INVALID);
    assert(elysia_scan(db, 1ULL, UINT64_MAX, &buf) == ELYSIA_OK);
    assert(buf.len == 3);
    assert(buf.data[0].key == 1ULL && buf.data[0].value == 42ULL);
    assert(buf.data[1].key == 10ULL && buf.data[1].value == 100ULL);
    assert(buf.data[2].key == UINT64_MAX && buf.data[2].value == 9ULL);
    /* Non-empty out buffer rejected */
    assert(elysia_scan(db, 1ULL, 1ULL, &buf) == ELYSIA_INVALID);

    /* Delete survives close & buffer outlives db handle */
    assert(elysia_delete(db, 1ULL) == ELYSIA_OK);
    assert(elysia_get(db, 1ULL, &val) == ELYSIA_MISSING);
    assert(elysia_close(db) == ELYSIA_OK);
    assert(buf.len == 3 && buf.data[0].key == 1ULL);
    assert(elysia_buffer_free(&buf) == ELYSIA_OK);
    assert(buf.data == NULL && buf.len == 0);
    assert(elysia_buffer_free(&buf) == ELYSIA_OK);

    /* Mismatched buffer state rejected */
    elysia_buffer bad = {NULL, 1};
    assert(elysia_buffer_free(&bad) == ELYSIA_INVALID);

    /* Reopen after delete confirms tombstone persisted */
    db = NULL;
    assert(elysia_open(dir, 1, &db) == ELYSIA_OK);
    assert(elysia_get(db, 1ULL, &val) == ELYSIA_MISSING);
    assert(elysia_get(db, 10ULL, &val) == ELYSIA_OK && val == 100ULL);
    assert(elysia_close(db) == ELYSIA_OK);

    cleanup_dir(dir);
    printf("ffi_smoke PASS\n");
    return 0;
}
