#include "wasmd.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if defined(__cplusplus)
static_assert(sizeof(wasmd_val_t) == 16, "value ABI size");
static_assert(offsetof(wasmd_val_t, bits) == 8, "value ABI offset");
#else
_Static_assert(sizeof(wasmd_val_t) == 16, "value ABI size");
_Static_assert(offsetof(wasmd_val_t, bits) == 8, "value ABI offset");
#endif
static void check(wasmd_status_t status) {
    if (status != WASMD_OK) {
        uint8_t error[256] = {0}; size_t size = 0;
        (void)wasmd_v1_last_error_message(error, sizeof(error), &size);
        fprintf(stderr, "wasmd C error %u: %s\n", (unsigned)status, (char*)error);
        exit(1);
    }
}
/* (module (func (export "answer") (result i32) i32.const 42)) */
static const uint8_t wasm[] = {
    0,97,115,109,1,0,0,0, 1,5,1,96,0,1,127, 3,2,1,0,
    7,10,1,6,97,110,115,119,101,114,0,0, 10,6,1,4,0,65,42,11
};
int main(void) {
    wasmd_handle_t engine=0, module=0, store=0, instance=0;
    wasmd_val_t result = {0,0,0}; size_t count = 0;
    if ((wasmd_v1_abi_version() >> 16) != (WASMD_ABI_V1 >> 16) || wasmd_v1_abi_version() < WASMD_ABI_V1) return 2;
    check(wasmd_v1_engine_new(WASMD_BACKEND_INTERPRETER, &engine));
    check(wasmd_v1_module_compile(engine, wasm, sizeof(wasm), &module));
    check(wasmd_v1_store_new(engine, 1000, &store));
    check(wasmd_v1_instance_new(module, store, &instance));
    /* Children retain required Rust ownership, not C pointers into parent handles. */
    check(wasmd_v1_handle_delete(module)); check(wasmd_v1_handle_delete(engine));
    if (wasmd_v1_instance_call(instance, store, (const uint8_t*)"answer", 6,
        NULL, 0, NULL, 0, &count) != WASMD_ERROR_BUFFER || count != 1) return 3;
    check(wasmd_v1_instance_call(instance, store, (const uint8_t*)"answer", 6,
        NULL, 0, &result, 1, &count));
    if (count != 1 || result.tag != WASMD_I32 || result.reserved != 0 || result.bits != 42) return 4;
    printf("wasmd C ABI v1: answer=%u\n", (unsigned)result.bits);
    check(wasmd_v1_handle_delete(instance)); check(wasmd_v1_handle_delete(store));
    if (wasmd_v1_handle_delete(instance) != WASMD_ERROR_HANDLE) return 5;
    check(wasmd_v1_handle_delete(0));
    return 0;
}
