#ifndef ELYSIA_H
#define ELYSIA_H
#include <stdint.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct elysia_db elysia_db;
typedef struct { uint64_t key, value; } elysia_row;
typedef struct { const elysia_row *data; size_t len; } elysia_buffer;
enum { ELYSIA_OK=0, ELYSIA_MISSING=1, ELYSIA_INVALID=2, ELYSIA_IO=3, ELYSIA_PANIC=4 };
/* UTF-8 directory, permanent device ID. Initialize *out to NULL.
   Serialize calls. Close once, including after IO or PANIC before reopening.
   All non-null pointers must be valid, aligned and non-overlapping. */
int32_t elysia_open(const char *path, uint64_t device, elysia_db **out);
int32_t elysia_close(elysia_db *db);
int32_t elysia_get(elysia_db *db, uint64_t key, uint64_t *out);
int32_t elysia_put(elysia_db *db, uint64_t key, uint64_t value);
int32_t elysia_delete(elysia_db *db, uint64_t key);
/* Inclusive bounds. Initialize out to {NULL,0}. Do not copy ownership,
   alter fields or free data directly. Free resets the buffer to empty. */
int32_t elysia_scan(elysia_db *db, uint64_t first, uint64_t last, elysia_buffer *out);
int32_t elysia_buffer_free(elysia_buffer *buffer);
#ifdef __cplusplus
}
#endif
#endif
