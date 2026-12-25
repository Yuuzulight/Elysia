#include "elysia.h"
#include <assert.h>

int main(int argc, char **argv) {
    elysia_db *db = NULL;
    elysia_buffer rows = {NULL, 0};
    uint64_t value = 0;
    assert(argc == 2);
    assert(elysia_open(NULL, 1, &db) == ELYSIA_INVALID);
    assert(elysia_close(NULL) == ELYSIA_INVALID);
    assert(elysia_buffer_free(NULL) == ELYSIA_INVALID);
    assert(elysia_open(argv[1], 1, &db) == ELYSIA_OK);
    assert(elysia_get(db, 1, NULL) == ELYSIA_INVALID);
    assert(elysia_put(db, 2, 22) == ELYSIA_OK);
    assert(elysia_put(db, 1, 11) == ELYSIA_OK);
    assert(elysia_get(db, 2, &value) == ELYSIA_OK && value == 22);
    assert(elysia_scan(db, 2, 1, &rows) == ELYSIA_INVALID);
    assert(elysia_scan(db, 1, 2, &rows) == ELYSIA_OK);
    assert(rows.len == 2 && rows.data != NULL);
    assert(rows.data[0].key == 1 && rows.data[0].value == 11);
    assert(rows.data[1].key == 2 && rows.data[1].value == 22);
    assert(elysia_buffer_free(&rows) == ELYSIA_OK);
    assert(rows.data == NULL && rows.len == 0);
    assert(elysia_delete(db, 1) == ELYSIA_OK);
    assert(elysia_get(db, 1, &value) == ELYSIA_MISSING);
    assert(elysia_close(db) == ELYSIA_OK);
    return 0;
}
